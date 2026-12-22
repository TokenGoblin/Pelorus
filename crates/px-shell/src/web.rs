//! Loading an `http(s)` page for a tab, through `px-net`.
//!
//! The shell never opens a socket: [`Net::load`] asks `px_net::browse` for the
//! navigation and then for each stylesheet the page links, and every one of
//! those requests passes the checks wired into `px-net`'s secure fetch
//! (partitioned state, HSTS, CSP, mixed content, CORS, referrer policy,
//! redirect rules). Pictures (see [`crate::images`]) and web fonts (see
//! [`crate::fonts`]) are fetched too. What the engine cannot use yet (scripts,
//! frames) is never requested and never run. A failure of any kind becomes
//! the built-in error page, in calm words.
//!
//! These calls block the thread they are made on; [`crate::loads`] gives each page
//! one of its own. Stylesheets and pictures are fetched [`AT_ONCE`] at a time. The
//! content/network process split is Phase 19.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use px_css::import::import_urls;
use px_net::browse::{Ask, Document, LoadError, WebSession};
use px_net::disposition::{Disposition, file_name};
use px_net::save::Taker;
use px_net::secure::Keep;
use px_net::transport::Cancel;
use px_store::places::{Bookmarks, History};
use px_store::profile::{Profile, ProfileError, Settings};

use crate::decode::decode_html;
use crate::images;
use crate::loads::{Step, Tell};
use crate::nav::Loaded;
use crate::page::{Resources, base_href, font_plan, image_plan, subresource_plan};
use crate::saving::{Basket, Shown, shown_as, why_not};

/// The most stylesheets fetched for one page, imported ones included.
const MAX_SHEETS: usize = 32;

/// How many stylesheets or pictures of one page are fetched at the same time: what
/// browsers have settled on per site over HTTP/1.1.
pub const AT_ONCE: usize = 6;

/// `work` over `items`, at most [`AT_ONCE`] at a time, answers in the order of the
/// items.
fn all_at_once<T: Send>(items: &[String], work: impl Fn(&str) -> T + Sync) -> Vec<T> {
    let next = AtomicUsize::new(0);
    let done: Vec<Mutex<Option<T>>> = items.iter().map(|_| Mutex::new(None)).collect();
    let take = || {
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            let (Some(item), Some(slot)) = (items.get(i), done.get(i)) else {
                return;
            };
            let answer = work(item);
            *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(answer);
        }
    };
    std::thread::scope(|s| {
        // This thread is one of them, so a single item starts no thread at all.
        for _ in 1..items.len().min(AT_ONCE) {
            s.spawn(take);
        }
        take();
    });
    done.into_iter()
        .filter_map(|slot| slot.into_inner().unwrap_or_else(PoisonError::into_inner))
        .collect()
}

/// The shell's handle on the network: the browsing session, begun on first use and
/// shared by every load.
#[derive(Default)]
pub struct Net {
    session: OnceLock<Result<WebSession, ()>>,
    /// Opened with the session, or when the reader looks at the settings.
    profile: OnceLock<Result<Arc<Profile>, &'static str>>,
    /// The directory the profile is in. Without one nothing is remembered once the
    /// window closes.
    profile_root: Option<PathBuf>,
    /// The folder that files are saved in. Without one none is.
    downloads: Option<PathBuf>,
    /// Test-only: send every connection to this address (a local server) while
    /// the URLs keep their site names. Behind the `testing` feature, which no
    /// shipping build enables.
    #[cfg(feature = "testing")]
    pub connect_to: Option<std::net::SocketAddr>,
}

pub(crate) fn failed(url: &str, reason: &str) -> Loaded {
    Loaded {
        failed: true,
        ..Loaded::plain(px_pages::error_page(url, reason))
    }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

impl Net {
    /// Fetch and prepare the page at `url`.
    pub fn load(&self, url: &str) -> Loaded {
        let quiet: Tell = Arc::new(|_| {});
        match self.ask_in_steps(&Ask::for_url(url), &Cancel::default(), &quiet) {
            Step::Page(page) | Step::Done(page) => page,
            _ => failed(url, "This is not a page."),
        }
    }

    /// Fetch and prepare what `ask` asks for, until `cancel` says to stop. A page that
    /// has pictures or fonts is given to `tell` without them as soon as it can be read,
    /// and returned with them. What is not a page is saved, if there is somewhere to.
    pub fn ask_in_steps(&self, ask: &Ask, cancel: &Cancel, tell: &Tell) -> Step {
        let url = ask.url.as_str();
        let Ok(session) = self.session.get_or_init(|| self.begin()) else {
            return Step::Done(failed(url, &LoadError::Setup.reason()));
        };
        let end = self.load_with(session, ask, cancel, tell);
        session.save_cookies();
        end
    }

    /// Save files in `folder` from here on.
    #[must_use]
    pub fn with_downloads(mut self, folder: Option<PathBuf>) -> Net {
        self.downloads = folder;
        self
    }

    /// Everything remembered under `root` (see `px_store::profile`) from here on.
    #[must_use]
    pub fn with_profile(mut self, root: PathBuf) -> Net {
        self.profile_root = Some(root);
        self
    }

    /// Keep what is still to be kept, before the window goes.
    pub fn finish(&self) {
        if let Some(Ok(session)) = self.session.get() {
            session.save_cookies();
        }
    }

    /// The profile, or why this window has none.
    fn profile(&self) -> &Result<Arc<Profile>, &'static str> {
        self.profile.get_or_init(|| {
            let root = self.profile_root.as_deref();
            match root.map(Profile::open) {
                None => Err(px_brand::ui::SETTINGS_PRIVATE),
                Some(Ok(p)) => Ok(Arc::new(p)),
                Some(Err(ProfileError::InUse)) => Err(px_brand::ui::SETTINGS_ELSEWHERE),
                Some(Err(_)) => Err(px_brand::ui::SETTINGS_UNREADABLE),
            }
        })
    }

    /// What the reader has chosen, or why it cannot be changed here.
    pub fn settings(&self) -> Result<Settings, &'static str> {
        self.profile()
            .as_ref()
            .map(|p| p.settings())
            .map_err(|e| *e)
    }

    /// As [`Net::set_remember_sites`], for where the reader has been.
    pub fn set_keep_history(&self, on: bool) -> Result<(), &'static str> {
        let profile = self.profile().as_ref().map_err(|e| *e)?;
        profile.set_keep_history(on).map_err(|e| not_set(&e))
    }

    /// The reader's bookmarks, or why there are none to be had here.
    pub(crate) fn bookmarks(&self) -> Result<Bookmarks, &'static str> {
        let profile = self.profile().as_ref().map_err(|e| no_bookmarks(e))?;
        profile
            .bookmarks()
            .map_err(|_| px_brand::ui::BOOKMARKS_UNREADABLE)
    }

    pub(crate) fn save_bookmarks(&self, all: &Bookmarks) -> Result<(), &'static str> {
        let profile = self.profile().as_ref().map_err(|e| no_bookmarks(e))?;
        profile.save_bookmarks(all).map_err(|e| match e {
            ProfileError::InUse => px_brand::ui::BOOKMARKS_ELSEWHERE,
            _ => px_brand::ui::BOOKMARKS_NOT_SAVED,
        })
    }

    /// What is kept of where the reader has been.
    pub(crate) fn history(&self) -> History {
        let profile = self.profile().as_ref();
        profile.map(|p| p.history()).unwrap_or_default()
    }

    /// Keep it, if any is to be. A full disk keeps what it had.
    pub(crate) fn save_history(&self, all: &History) {
        if let Ok(p) = self.profile() {
            let _ = p.save_history(all);
        }
    }

    /// Have sites remembered from here on, or forget them all now. An error is in words
    /// for the reader.
    pub fn set_remember_sites(&self, on: bool) -> Result<(), &'static str> {
        let profile = self.profile().as_ref().map_err(|e| *e)?;
        let session = self.session.get().and_then(|s| s.as_ref().ok());
        // Off: nothing writes to the files any more before they are deleted.
        if let Some(s) = session.filter(|_| !on) {
            s.set_keep(None);
        }
        let done = profile.set_remember_sites(on);
        let remembers = profile.settings().remember_sites;
        if let Some(s) = session.filter(|_| remembers) {
            s.set_keep(Some(Arc::clone(profile) as Arc<dyn Keep>));
            s.save_cookies();
        }
        done.map_err(|e| not_set(&e))
    }

    fn begin(&self) -> Result<WebSession, ()> {
        let session = WebSession::new().map_err(|_| ())?;
        // A profile that cannot be used, or that another window has, is no reason not
        // to open the page.
        if let Ok(p) = self.profile()
            && p.settings().remember_sites
        {
            session.set_keep(Some(Arc::clone(p) as Arc<dyn Keep>));
        }
        Ok(session)
    }

    fn load_with(&self, session: &WebSession, ask: &Ask, cancel: &Cancel, tell: &Tell) -> Step {
        let url = ask.url.as_str();
        let mut loader = session.loader();
        loader.stop_with(cancel.clone());
        #[cfg(feature = "testing")]
        if let Some(addr) = self.connect_to {
            loader.connect_to(addr);
        }
        let begun = Arc::new(AtomicBool::new(false));
        let basket = self.downloads.as_deref().map(|folder| {
            let from_safe = ask.from.as_ref().is_some_and(|f| f.is_secure());
            let (tell, begun) = (Arc::clone(tell), Arc::clone(&begun));
            Arc::new(Basket::new(folder, from_safe, move |saving| {
                begun.store(true, Ordering::Relaxed);
                tell(Step::Saving(saving));
            }))
        });
        let ask = Ask {
            taker: basket.clone().map(|b| b as Arc<dyn Taker>),
            ..ask.clone()
        };
        let doc = loader.navigate_to(&ask);
        if begun.load(Ordering::Relaxed) {
            // Whole only if every check after the last byte let it be.
            let part = basket.and_then(|b| b.part());
            return Step::Saved(match (doc, part) {
                (Ok(d), Some(part)) if d.taken => Ok(part),
                (Err(e), _) => Err(why_not(&e)),
                _ => Err(px_brand::ui::SAVE_FAILED),
            });
        }
        let doc = match doc {
            Ok(d) => d,
            Err(e) => return Step::Done(failed(url, &e.reason())),
        };
        let ct = doc.content_type.clone();
        let Some(kind) = shown_as(ct.as_deref()) else {
            let other = ct.unwrap_or_default();
            return Step::Done(failed(
                &doc.url,
                &format!("This kind of content ({other}) cannot be shown."),
            ));
        };
        if matches!(doc.status, 204 | 205) {
            return Step::Nothing;
        }
        if doc.body.is_empty() {
            let reason = if doc.status >= 400 {
                format!("The site answered with status {} and no page.", doc.status)
            } else {
                "The site sent an empty page.".to_string()
            };
            return Step::Done(failed(&doc.url, &reason));
        }
        let source = match kind {
            Shown::Page => decode_html(&doc.body, ct.as_deref()),
            Shown::Text => format!(
                "<!doctype html><title>{}</title><body><pre>{}</pre>",
                escape(&last_name(&doc.url)),
                escape(&decode_html(&doc.body, ct.as_deref()))
            ),
            Shown::Picture => return Step::Done(picture_page(doc)),
        };

        let (links, styles) = subresource_plan(&source);
        let mut res = Resources {
            base: base_href(&source)
                .and_then(|h| loader.document_base(&h))
                .or_else(|| Some(doc.url.clone())),
            fetched: HashMap::new(),
            blocked_inline: HashSet::new(),
            file: None,
            images: HashMap::new(),
            vectors: HashMap::new(),
            fonts: Default::default(),
        };
        // The page's own sheets, then what they import, and so on down, a level at a
        // time.
        let mut wave: Vec<String> = links.iter().filter_map(|h| res.sheet_key(h)).collect();
        for text in styles {
            if loader.allows_inline_style(&text) {
                wave.extend(import_urls(&text, &res.sheet_base(None)));
            } else {
                res.blocked_inline.insert(text);
            }
        }
        let mut asked: HashSet<String> = HashSet::new();
        loop {
            let left = MAX_SHEETS.saturating_sub(asked.len());
            wave.retain(|url| asked.insert(url.clone()));
            wave.truncate(left);
            if wave.is_empty() {
                break;
            }
            let bodies = all_at_once(&wave, |url| loader.stylesheet(url).ok());
            let mut below = Vec::new();
            for (url, body) in wave.into_iter().zip(bodies) {
                // A stylesheet that cannot be fetched is skipped: the page still
                // shows, without it.
                let Some(css) = body.map(|b| decode_html(&b, None)) else {
                    continue;
                };
                // A server that answers a stylesheet request with a page is not
                // sending a stylesheet.
                if !css.trim_start().starts_with('<') {
                    below.extend(import_urls(&css, &url));
                    res.fetched.insert(url, css);
                }
            }
            wave = below;
        }

        // The page can be read from here on. What follows only adds to it.
        let pictures = image_plan(&source, &res);
        let mut page = Loaded {
            source,
            res,
            failed: false,
            final_url: Some(doc.url),
            from: Some(doc.source),
            no_store: doc.no_store,
            posted: doc.posted,
        };
        if !pictures.is_empty() || !font_plan(&page.source, &page.res).is_empty() {
            tell(Step::Page(page.clone()));
        }
        let (source, res) = (&page.source, &mut page.res);

        // Pictures: each is a `Destination::Image` fetch through the same secure
        // path as the stylesheets (CSP `img-src`, mixed content, referrer
        // policy). One that is refused, fails, is not a decodable picture or
        // would push the page past its decoded-bytes budget is skipped, and
        // layout shows the `alt` text.
        let decoded = AtomicUsize::new(0);
        let drawn = all_at_once(&pictures, |key| {
            if decoded.load(Ordering::Relaxed) > images::MAX_TOTAL_BYTES {
                return None;
            }
            let picture = images::decode_with_vector(&loader.image(key).ok()?.body)?;
            decoded.fetch_add(picture.0.rgba.len(), Ordering::Relaxed);
            Some(picture)
        });
        let mut total = 0usize;
        for (key, picture) in pictures.into_iter().zip(drawn) {
            let Some((img, vector)) = picture else {
                continue;
            };
            total += img.rgba.len();
            if total > images::MAX_TOTAL_BYTES {
                break;
            }
            if let Some(v) = vector {
                res.vectors.insert(key.clone(), v);
            }
            res.images.insert(key, img);
        }
        // Web fonts: `@font-face` sources, CORS-mode fetches, bounded in time.
        crate::fonts::load_web(&loader, source, res);
        Step::Done(page)
    }
}

/// Why a setting is not what the reader asked for, in words.
fn not_set(e: &ProfileError) -> &'static str {
    match e {
        ProfileError::Left(_) => px_brand::ui::SETTINGS_NOT_DELETED,
        ProfileError::InUse => px_brand::ui::SETTINGS_ELSEWHERE,
        _ => px_brand::ui::SETTINGS_NOT_SAVED,
    }
}

/// Why a window with no profile, for the reason `why`, has no bookmarks.
fn no_bookmarks(why: &'static str) -> &'static str {
    match why {
        px_brand::ui::SETTINGS_PRIVATE => px_brand::ui::BOOKMARKS_PRIVATE,
        px_brand::ui::SETTINGS_ELSEWHERE => px_brand::ui::BOOKMARKS_ELSEWHERE,
        _ => px_brand::ui::BOOKMARKS_UNREADABLE,
    }
}

/// The last part of an address, which is what a file in a tab is called.
fn last_name(url: &str) -> String {
    file_name(&Disposition::default(), url, None)
}

/// A page with nothing on it but the picture that was asked for.
fn picture_page(doc: Document) -> Loaded {
    let Some((image, vector)) = images::decode_with_vector(&doc.body) else {
        return failed(&doc.url, "This picture could not be read.");
    };
    let mut res = Resources {
        base: Some(doc.url.clone()),
        ..Resources::default()
    };
    if let Some(v) = vector {
        res.vectors.insert(doc.url.clone(), v);
    }
    let (name, w, h) = (last_name(&doc.url), image.width, image.height);
    res.images.insert(doc.url.clone(), image);
    let source = format!(
        "<!doctype html><title>{} ({w} \u{d7} {h})</title>\
         <body style=\"margin: 0\"><img alt=\"\" style=\"display: block; max-width: 100%; \
         margin: 0 auto\" src=\"{}\">",
        escape(&name),
        escape(&doc.url).replace('"', "&quot;"),
    );
    Loaded {
        source,
        res,
        failed: false,
        final_url: Some(doc.url),
        from: Some(doc.source),
        no_store: doc.no_store,
        posted: doc.posted,
    }
}
