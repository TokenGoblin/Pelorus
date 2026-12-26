//! Loading an `http(s)` page for a tab, through `px-net`.
//!
//! The shell never opens a socket: [`Net::serve`] asks `px_net::browse` for the
//! navigation, hands over what answered, and then fetches what the page says it needs.
//! Every one of those requests passes the checks wired into `px-net`'s secure fetch
//! (partitioned state, HSTS, CSP, mixed content, CORS, referrer policy, redirect rules),
//! with the facts of the document that the *network* answered with. The page's own
//! process only says what it wants; it is believed about nothing. A failure of any kind
//! becomes the built-in error page, in calm words.
//!
//! These calls block the thread they are made on; [`crate::loads`] gives each page one of
//! its own. What a page needs is fetched at the same time, but for
//! more than [`AT_ONCE`] from a server that takes one after another.

use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::Scope;

use px_ipc::page::{
    Fetch, FetchCache, FetchCredentials, FetchMode, FetchRedirect, FetchReferrer, Head,
    HeaderLines, Need, NeedId, ReadAs, Seen, Shown, UrlText, Word,
};
use px_net::browse::{
    self, Ask, CacheMode, Coming, Document, Fetched, LoadError, Loader, RedirectMode, Referrer,
    ScriptAs, ScriptAsk, ScriptFetch, Source, WebSession,
};
use px_net::disposition::{Disposition, file_name};
use px_net::fetch::FetchError;
use px_net::live::{Begun, Live};
use px_net::partition::PartitionKey;
use px_net::save::Taker;
use px_net::secure::Keep;
use px_net::sock::{Kind, Mouth};
use px_net::talk::Wire;
use px_net::transport::Cancel;
use px_store::places::{Bookmarks, History, Tabs};
use px_store::profile::{Profile, ProfileError, Search, Settings};
use px_websec::cors::{CredentialsMode, Header, RequestMode, Tainting};
use px_websec::referrer::ReferrerPolicy;

use crate::arrive::Arrived;
use crate::loads::{How, Step, Tell};
use crate::saving::{Basket, shown_as, why_not};

/// How many of the things one page needs are fetched from one server at the same time, if
/// it takes one after another: what browsers have settled on over HTTP/1.1.
pub const AT_ONCE: usize = 6;

/// How many of them altogether.
pub const ALL_AT_ONCE: usize = 24;

/// How many of either pictures leave to what the page cannot go on without.
const LEFT_BY_PICTURES: usize = 2;

/// The shell's handle on the network: the browsing session, begun on first use and
/// shared by every load.
///
/// The default one reads what servers write in this process, which is for tests; the
/// browser says [`Net::over`] who does.
#[derive(Default)]
pub struct Net {
    wire: Option<Arc<dyn Wire>>,
    session: OnceLock<Result<WebSession, ()>>,
    /// That of the tabs that programs open. It has nothing of the other and is kept nowhere.
    apart: OnceLock<Result<WebSession, ()>>,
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

pub(crate) fn failed(url: &str, reason: &str) -> Arrived {
    Arrived::failed(&px_pages::error_page(url, reason))
}

/// Something a page wants of whoever loaded it.
pub enum Want {
    /// Something it needs, with the number the answer is to have, and the whole body of
    /// what a script asks for, which may be longer than what it says itself.
    Need(NeedId, Need, Vec<u8>, Option<ReferrerPolicy>),
    /// It does not need that any more.
    Forget(NeedId),
    /// To say something to a server that it talks with, and whether the message ends with it.
    Say(NeedId, (Word, bool, Vec<u8>)),
    /// To set a cookie, as one of its scripts did.
    Cookie(String),
    /// To know that everything before this has been seen to.
    Turn(Sender<()>),
}

/// What a page wants, as it says it. The other end is gone once the page is.
pub type Wants = Receiver<Want>;

impl Net {
    /// Fetch what `ask` asks for, until `cancel` says to stop, and then what the page that
    /// comes needs, for as long as it may need anything. What is not a page is saved, if
    /// there is somewhere to.
    pub fn serve(&self, ask: &Ask, how: How, cancel: &Cancel, tell: &Tell, wants: &Wants) {
        let Some(session) = self.session_for(how) else {
            tell(Step::Page(Box::new(failed(
                &ask.url,
                &LoadError::Setup.reason(),
            ))));
            return;
        };
        std::thread::scope(|s| {
            let (say, begins) = std::sync::mpsc::channel();
            let going = s.spawn(move || {
                let mut loader = self.loader(session, cancel);
                let step = self.navigate(&mut loader, ask, how, (tell, say));
                session.save_cookies();
                let is_page = matches!(&step, Step::Page(a) if !a.failed);
                tell(step);
                is_page.then_some(loader)
            });
            // A page that is on its way needs things before all of it is here.
            let loader = match begins.recv() {
                Ok(source) => {
                    let mut loader = self.loader(session, cancel);
                    loader.stand_in(&source);
                    session.save_cookies();
                    Some(loader)
                }
                Err(_) => going.join().ok().flatten(),
            };
            if let Some(loader) = loader {
                answer_wants(&loader, session, cancel, tell, wants);
                session.save_cookies();
            }
        });
    }

    /// Answer for the document `source`, which was not fetched by itself, for as long as it
    /// may need anything.
    pub fn stand_in(
        &self,
        source: &Arc<Source>,
        how: How,
        cancel: &Cancel,
        tell: &Tell,
        wants: &Wants,
    ) {
        if let Some(session) = self.session_for(how) {
            let mut loader = self.loader(session, cancel);
            loader.stand_in(source);
            answer_wants(&loader, session, cancel, tell, wants);
            session.save_cookies();
        }
    }

    fn session_for(&self, how: How) -> Option<&WebSession> {
        let session = if how.apart {
            self.apart.get_or_init(|| self.begin(true))
        } else {
            self.session.get_or_init(|| self.begin(false))
        };
        session.as_ref().ok()
    }

    /// Those that there are.
    fn sessions(&self) -> impl Iterator<Item = &WebSession> {
        let all = [self.session.get(), self.apart.get()];
        all.into_iter().flatten().filter_map(|s| s.as_ref().ok())
    }

    fn loader<'a>(&self, session: &'a WebSession, cancel: &Cancel) -> Loader<'a> {
        let mut loader = session.loader();
        loader.stop_with(cancel.clone());
        #[cfg(feature = "testing")]
        if let Some(addr) = self.connect_to {
            loader.connect_to(addr);
        }
        loader
    }

    /// Fetch the page at `url` and nothing around it, for tests.
    #[must_use]
    pub fn load(&self, url: &str) -> Option<Arrived> {
        let page: Arc<Mutex<Option<Arrived>>> = Arc::default();
        let out = Arc::clone(&page);
        let tell: Tell = Arc::new(move |step| {
            if let Step::Page(a) = step {
                *out.lock().unwrap_or_else(PoisonError::into_inner) = Some(*a);
            }
        });
        let (_, wants) = std::sync::mpsc::sync_channel(0);
        let ask = Ask::for_url(url);
        self.serve(&ask, How::default(), &Cancel::default(), &tell, &wants);
        page.lock().unwrap_or_else(PoisonError::into_inner).take()
    }

    /// One for which `wire` reads what servers write.
    #[must_use]
    pub fn over(wire: Arc<dyn Wire>) -> Net {
        Net {
            wire: Some(wire),
            ..Net::default()
        }
    }

    /// The folder that files are saved in.
    pub(crate) fn downloads(&self) -> Option<&Path> {
        self.downloads.as_deref()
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

    /// See [`Settings::same_search`].
    pub fn set_same_search(&self, on: bool) -> Result<(), &'static str> {
        let profile = self.profile().as_ref().map_err(|e| *e)?;
        profile.set_same_search(on).map_err(|e| not_set(&e))
    }

    /// Who is asked about words without a question, if that is what the reader wants.
    pub fn searches_with(&self) -> Option<Search> {
        self.settings().ok().filter(|s| s.same_search)?.search
    }

    /// The reader has picked who to ask.
    pub fn picked_search(&self, who: Search) {
        if let Ok(p) = self.profile() {
            p.picked_search(who);
        }
    }

    /// Have the window light from now on, or dark.
    pub fn set_light(&self, on: bool) -> Result<(), &'static str> {
        let profile = self.profile().as_ref().map_err(|e| *e)?;
        profile.set_light(on).map_err(|e| not_set(&e))
    }

    /// Whether nothing is kept of this window once it is closed, whatever is chosen elsewhere.
    pub fn is_private(&self) -> bool {
        self.profile_root.is_none()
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

    /// As [`Net::set_remember_sites`], for the tabs that are open.
    pub fn set_keep_tabs(&self, on: bool) -> Result<(), &'static str> {
        let profile = self.profile().as_ref().map_err(|e| *e)?;
        profile.set_keep_tabs(on).map_err(|e| not_set(&e))
    }

    /// The tabs of the last time, by window.
    pub(crate) fn tabs(&self) -> Vec<Tabs> {
        let profile = self.profile().as_ref();
        profile.map(|p| p.tabs()).unwrap_or_default()
    }

    /// Keep them, if any are to be. A full disk keeps what it had.
    pub(crate) fn save_tabs(&self, all: &[Tabs]) {
        if let Ok(p) = self.profile() {
            let _ = p.save_tabs(all);
        }
    }

    /// Have pages do without what is there to follow the reader, or have everything.
    pub fn set_block_trackers(&self, on: bool) -> Result<(), &'static str> {
        let profile = self.profile().as_ref().map_err(|e| *e)?;
        let done = profile.set_block_trackers(on);
        for s in self.sessions() {
            s.set_blocking(profile.settings().block_trackers);
        }
        done.map_err(|e| not_set(&e))
    }

    /// Let programs use the browser, or no longer, as far as the profile goes.
    #[cfg(feature = "mcp")]
    pub(crate) fn set_let_programs(&self, on: bool) -> Result<(), &'static str> {
        let profile = self.profile().as_ref().map_err(|e| *e)?;
        profile.set_let_programs(on).map_err(|e| not_set(&e))
    }

    /// Note down what a program did, for the reader.
    #[cfg(feature = "mcp")]
    pub(crate) fn note_program(&self, what: &str) {
        if let Ok(p) = self.profile() {
            // A full disk is no reason to stop the reader's work.
            let _ = p.note_program(what);
        }
    }

    /// Whether pages do without it, as far as the reader has said. A window with no
    /// profile has the private side of everything.
    pub fn blocks_trackers(&self) -> bool {
        self.settings().map_or(true, |s| s.block_trackers)
    }

    /// Whether an `http` address is asked for over `https` whatever happens.
    pub(crate) fn is_always_safe(&self, url: &str) -> bool {
        self.sessions().any(|s| s.is_always_safe(url))
    }

    /// Have the server at `url` told this name and password, until the window closes. The tabs of
    /// programs have nothing of it.
    pub(crate) fn let_in(&self, url: &str, name: &str, password: &str) {
        if let Some(Ok(s)) = self.session.get() {
            s.let_in(url, name, password);
        }
    }

    /// The reader has done something on the site at `url`, so that what it wants to be kept may
    /// be, if anything is.
    pub fn used(&self, url: &str) {
        for s in self.sessions() {
            s.used(url);
        }
    }

    /// Whether the site at `url` may have everything until the window closes.
    pub fn is_spared(&self, url: &str) -> bool {
        self.sessions().any(|s| s.is_spared(url))
    }

    /// Let it, or no longer.
    pub fn spare(&self, url: &str, everything: bool) {
        for s in self.sessions() {
            s.spare(url, everything);
        }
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

    fn begin(&self, apart: bool) -> Result<WebSession, ()> {
        let session = match &self.wire {
            Some(wire) => WebSession::over(Arc::clone(wire)),
            None => WebSession::new(),
        };
        let session = session.map_err(|_| ())?;
        session.set_blocking(self.blocks_trackers());
        // A profile that cannot be used, or that another window has, is no reason not
        // to open the page.
        if !apart
            && let Ok(p) = self.profile()
            && p.settings().remember_sites
        {
            session.set_keep(Some(Arc::clone(p) as Arc<dyn Keep>));
        }
        Ok(session)
    }

    /// The address without encryption of a site that the reader asked for and that turns away or
    /// lets nobody in at the other. A certificate that is wrong is no reason to go there.
    fn may_be_plain(&self, ask: &Ask, why: &LoadError) -> Option<String> {
        use std::io::ErrorKind::{ConnectionRefused, ConnectionReset, TimedOut};
        let LoadError::Network(FetchError::Connect(e)) = why else {
            return None;
        };
        let silent = matches!(e.kind(), ConnectionRefused | ConnectionReset | TimedOut);
        let by_reader = ask.from.is_none() && ask.frame.is_none() && ask.post.is_none();
        let plain = px_net::browse::without_encryption(&ask.url)?;
        (silent && by_reader && !self.is_always_safe(&plain)).then_some(plain)
    }

    /// `say` is told who the page is if it begins before it ends.
    fn navigate(
        &self,
        loader: &mut Loader<'_>,
        ask: &Ask,
        how: How,
        (tell, say): (&Tell, Sender<Arc<Source>>),
    ) -> Step {
        let url = ask.url.as_str();
        let begun = Arc::new(AtomicBool::new(false));
        // What is in a frame puts nothing in the reader's folder.
        let saves = ask.frame.is_none() && how.saves;
        let folder = self.downloads.as_deref().filter(|_| saves);
        let basket = folder.map(|folder| {
            let from_safe = ask.from.as_ref().is_some_and(|f| f.is_secure());
            let (tell, begun) = (Arc::clone(tell), Arc::clone(&begun));
            Arc::new(Basket::new(folder, from_safe, move |saving| {
                begun.store(true, Ordering::Relaxed);
                tell(Step::Saving(saving));
            }))
        });
        let coming = Arc::new(Arriving {
            tell: Arc::clone(tell),
            say: Mutex::new(Some(say)),
            begun: Arc::default(),
        });
        let ask = Ask {
            taker: basket.clone().map(|b| b as Arc<dyn Taker>),
            coming: Some(Arc::clone(&coming) as Arc<dyn Coming>),
            ..ask.clone()
        };
        let doc = loader.navigate_to(&ask);
        if coming.begun.load(Ordering::Relaxed) {
            // What there is of it if the connection broke.
            return Step::Body(Vec::new(), true);
        }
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
            Err(LoadError::Tracker) if ask.frame.is_some() => {
                // An empty frame, and not a note about it: it was nothing for the reader.
                tell(Step::Tracker);
                return Step::Nothing;
            }
            Err(e) => {
                let page = match self.may_be_plain(&ask, &e) {
                    Some(plain) => px_pages::error_page_with_plain(url, &e.reason(), &plain),
                    None => px_pages::error_page(url, &e.reason()),
                };
                return Step::Page(Box::new(Arrived::failed(&page)));
            }
        };
        if matches!(doc.status, 204 | 205) {
            return Step::Nothing;
        }
        let Some(shown) = shown_as(doc.content_type.as_deref()) else {
            if ask.frame.is_some() {
                let kind = doc.content_type.as_deref();
                let name = file_name(&Disposition::default(), &doc.url, kind);
                let page = px_pages::file_in_frame(&name, &doc.url);
                return Step::Page(Box::new(Arrived::failed(&page)));
            }
            let other = doc.content_type.unwrap_or_default();
            return Step::Page(Box::new(failed(
                &doc.url,
                &format!("This kind of content ({other}) cannot be shown."),
            )));
        };
        // In a frame it is still a page of its site, whose scripts look for it there, and one
        // that leads on by itself needs to say no more.
        if doc.body.is_empty() && ask.frame.is_none() && doc.leads_on.is_none() {
            let reason = if doc.status >= 400 {
                format!("The site answered with status {} and no page.", doc.status)
            } else {
                "The site sent an empty page.".to_string()
            };
            return Step::Page(Box::new(Arrived {
                asks: doc.asks,
                ..failed(&doc.url, &reason)
            }));
        }
        // A file in a tab is called by the last part of its address.
        let name = match shown {
            Shown::Page | Shown::Work { .. } => String::new(),
            Shown::Text | Shown::Picture => file_name(&Disposition::default(), &doc.url, None),
        };
        Step::Page(Box::new(Arrived::web(doc, shown, &name)))
    }
}

/// Hands a page over while it comes.
struct Arriving {
    tell: Tell,
    /// Who waits for its beginning.
    say: Mutex<Option<Sender<Arc<Source>>>>,
    /// It was handed over.
    begun: Arc<AtomicBool>,
}

/// Where the body of one goes. The page is said to be there with the first of it: one without
/// any gets a note in its place.
struct Showing {
    page: Option<(Box<Arrived>, Sender<Arc<Source>>)>,
    tell: Tell,
    begun: Arc<AtomicBool>,
}

impl Coming for Arriving {
    fn begins(&self, page: Document) -> Option<Box<dyn Write + Send>> {
        let shown = shown_as(page.content_type.as_deref());
        if !matches!(shown, Some(Shown::Page)) {
            return None;
        }
        let page = Box::new(Arrived::web(page, Shown::Page, ""));
        Some(Box::new(Showing {
            page: Some((page, lock(&self.say).take()?)),
            tell: Arc::clone(&self.tell),
            begun: Arc::clone(&self.begun),
        }))
    }
}

impl Write for Showing {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let step = match self.page.take() {
            Some((mut page, say)) if !bytes.is_empty() => {
                self.begun.store(true, Ordering::Relaxed);
                if let Some(source) = &page.from {
                    // An error here means that nobody waits any more.
                    let _ = say.send(Arc::clone(source));
                }
                page.body = bytes.to_vec();
                page.more = true;
                Step::Page(page)
            }
            none => {
                self.page = none;
                Step::Body(bytes.to_vec(), false)
            }
        };
        (self.tell)(step);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// What waits to be fetched for a page, and what is on its way.
#[derive(Default)]
struct Queue {
    waiting: VecDeque<(Wanted, Option<PartitionKey>)>,
    /// How many threads there are.
    threads: usize,
    /// How many requests go to each server that is asked anything.
    asked: HashMap<PartitionKey, usize>,
}

/// Fetches what a page needs as it asks, for as long as it is there: [`AT_ONCE`] at a time
/// from a server, more from one that takes many at once, and [`ALL_AT_ONCE`] of them all.
struct Fetching<'a> {
    loader: &'a Loader<'a>,
    session: &'a WebSession,
    cancel: &'a Cancel,
    tell: &'a Tell,
    queue: Mutex<Queue>,
    /// Those that can be given up by themselves.
    given: Mutex<HashMap<NeedId, (Cancel, Arc<Mouth>)>>,
    /// Those that go on hold up nobody else.
    streams: Arc<AtomicUsize>,
    /// What the page's scripts have been told of its cookies, if they asked.
    told: Mutex<Option<String>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The address of something that is fetched.
fn address(need: &Need) -> Option<&str> {
    match need {
        Need::Sheet(url, _)
        | Need::Picture(url, _)
        | Need::Font(url)
        | Need::Script { url, .. } => Some(url.as_str()),
        Need::Fetch(f) => Some(f.url.as_str()),
        // A talk has a connection of its own; the others are questions.
        Need::Talk { .. } | Need::Policy | Need::Cookies | Need::Kept | Need::Base(_) => None,
    }
}

type Job = (Wanted, Option<PartitionKey>);

impl Fetching<'_> {
    /// The first that waits and whose server is not busy enough.
    fn take(&self, q: &mut Queue) -> Option<Job> {
        let more = self.streams.load(Ordering::Relaxed);
        let is_picture = |((_, need, ..), _): &Job| matches!(need, Need::Picture(..));
        let goes = |job: &Job| {
            let ((_, need, ..), lane) = job;
            let left = if is_picture(job) { LEFT_BY_PICTURES } else { 0 };
            if left > 0 && q.threads + left >= ALL_AT_ONCE + more {
                return false;
            }
            let Some(key) = lane else { return true };
            let busy = q.asked.get(key).copied().unwrap_or(0);
            let many = || self.loader.lane(address(need)?).map(|l| l.1);
            busy + left < AT_ONCE + more || many() == Some(true)
        };
        // Pictures come last: a page can be read and used without them.
        let waits = || q.waiting.iter().enumerate();
        let first = waits().find(|(_, j)| !is_picture(j) && goes(j));
        let (at, _) = first.or_else(|| waits().find(|(_, j)| goes(j)))?;
        let job = q.waiting.remove(at)?;
        if let Some(key) = &job.1 {
            *q.asked.entry(key.clone()).or_default() += 1;
        }
        Some(job)
    }

    /// Something else that is needed.
    fn add<'s>(&'s self, s: &'s Scope<'s, '_>, want: Wanted) {
        let lane = address(&want.1).and_then(|a| self.loader.lane(a));
        let job = (want, lane.map(|l| l.0));
        lock(&self.queue).waiting.push_back(job);
        self.grow(s);
    }

    /// As many threads as there is something to do for.
    fn grow<'s>(&'s self, s: &'s Scope<'s, '_>) {
        loop {
            let mut q = lock(&self.queue);
            if q.threads >= ALL_AT_ONCE + self.streams.load(Ordering::Relaxed) {
                return;
            }
            let Some(job) = self.take(&mut q) else {
                return;
            };
            q.threads += 1;
            drop(q);
            s.spawn(move || self.work(s, job));
        }
    }

    fn work<'s>(&'s self, s: &'s Scope<'s, '_>, mut job: Job) {
        loop {
            let (want, lane) = job;
            self.fetch(&want);
            let mut q = lock(&self.queue);
            if let Some(key) = lane {
                let left = q.asked.get(&key).copied().unwrap_or(0).saturating_sub(1);
                if left == 0 {
                    q.asked.remove(&key);
                } else {
                    q.asked.insert(key, left);
                }
            }
            let Some(next) = self.take(&mut q) else {
                q.threads -= 1;
                if q.threads == 0 {
                    // Nothing is on its way: a good time to keep what came of it.
                    drop(q);
                    self.session.save_cookies();
                }
                return;
            };
            drop(q);
            // By now it may be known that a server takes more.
            self.grow(s);
            job = next;
        }
    }

    fn fetch(&self, (need, what, body, refers): &Wanted) {
        let need = *need;
        let own = lock(&self.given).get(&need).cloned();
        let room = self.streams.load(Ordering::Relaxed) < MOST_LIVE;
        let live = room.then(|| -> Arc<dyn Live> {
            Arc::new(Telling {
                need,
                tell: Arc::clone(self.tell),
                all: Arc::clone(&self.streams),
            })
        });
        let (cancel, mouth) = own
            .as_ref()
            .map_or((self.cancel, None), |o| (&o.0, Some(&o.1)));
        let (head, bytes) = match answer(self.loader, (what, body, *refers), cancel, live, mouth) {
            Ok((head, bytes)) => (head, Some(bytes)),
            Err(LoadError::Tracker) => {
                (self.tell)(Step::Tracker);
                // It was not asked for, and the page may wait for what it would do.
                let ours = match what {
                    Need::Script { url, read_as, .. } if *read_as == ReadAs::Script => {
                        px_net::browse::stand_in(url.as_str())
                    }
                    _ => None,
                };
                (None, ours.map(|text| text.as_bytes().to_vec()))
            }
            Err(_) => (None, None),
        };
        if own.is_some() {
            lock(&self.given).remove(&need);
        }
        if let (Need::Base(_), Some(url)) = (what, &bytes) {
            (self.tell)(Step::Base(String::from_utf8_lossy(url).into_owned()));
        }
        // Any answer may have changed them.
        self.tell_cookies();
        (self.tell)(Step::Got { need, head, bytes });
    }

    fn tell_cookies(&self) {
        let mut told = lock(&self.told);
        if let Some(old) = &mut *told {
            let new = self.loader.script_cookies();
            if *old != new {
                old.clone_from(&new);
                (self.tell)(Step::Cookies(new));
            }
        }
    }

    /// What the page wants, but for something that is to be fetched, which is handed back.
    fn heed(&self, want: Want) -> Option<Wanted> {
        match want {
            // Here and now: a script may wait for them.
            Want::Need(need, Need::Cookies, ..) => {
                let all = self.loader.script_cookies();
                let bytes = Some(all.clone().into_bytes());
                *lock(&self.told) = Some(all);
                (self.tell)(Step::Got {
                    need,
                    head: None,
                    bytes,
                });
            }
            Want::Need(need, what, body, refers) => {
                if matches!(what, Need::Fetch(_) | Need::Talk { .. }) {
                    let given = (self.cancel.within(), Arc::default());
                    lock(&self.given).insert(need, given);
                }
                return Some((need, what, body, refers));
            }
            Want::Forget(need) => {
                if let Some((c, _)) = lock(&self.given).get(&need) {
                    c.cancel();
                }
            }
            Want::Say(need, (word, last, bytes)) => {
                if let Some((c, mouth)) = lock(&self.given).get(&need) {
                    let kind = match word {
                        Word::Text => Kind::Text,
                        Word::Binary => Kind::Binary,
                        Word::More => Kind::More,
                        Word::Close => Kind::Close,
                        Word::Pong => Kind::Pong,
                    };
                    mouth.say(kind, last, &bytes, c);
                }
            }
            Want::Cookie(cookie) => {
                // In order with the others, and before anything asked for later.
                self.loader.set_script_cookie(&cookie);
                self.tell_cookies();
            }
            Want::Turn(done) => {
                let _ = done.send(());
            }
        }
        None
    }
}

/// See [`Fetching`].
fn answer_wants(
    loader: &Loader<'_>,
    session: &WebSession,
    cancel: &Cancel,
    tell: &Tell,
    wants: &Wants,
) {
    let all = Fetching {
        loader,
        session,
        cancel,
        tell,
        queue: Mutex::default(),
        given: Mutex::default(),
        streams: Arc::default(),
        told: Mutex::default(),
    };
    std::thread::scope(|s| {
        for want in wants {
            if let Some(want) = all.heed(want) {
                all.add(s, want);
            }
        }
    });
}

/// What the document of `loader` may have of what it asks for: the bytes, or an error for a
/// no. An address is fetched under the document's policy whatever the page's
/// process thinks of it, and what comes back is what it was asked as, or nothing.
fn answer(
    loader: &Loader<'_>,
    (need, body, refers): (&Need, &[u8], Option<ReferrerPolicy>),
    cancel: &Cancel,
    live: Option<Arc<dyn Live>>,
    mouth: Option<&Arc<Mouth>>,
) -> Result<(Option<Box<Head>>, Vec<u8>), LoadError> {
    if let Need::Fetch(f) = need {
        let got = loader.fetch(&asked(f, body, live), cancel)?;
        if got.went {
            return Ok((None, Vec::new()));
        }
        return Ok((Some(Box::new(head_of(&got))), got.body));
    }
    if let Need::Talk { url, protocols } = need {
        let (Some(ear), Some(mouth)) = (live, mouth) else {
            return Err(LoadError::NoResponse);
        };
        loader.talk(url.as_str(), protocols.as_str(), mouth, ear, cancel)?;
        return Ok((None, Vec::new()));
    }
    if let Need::Script {
        url,
        nonce,
        integrity,
        cors,
        parsed,
        read_as,
    } = need
    {
        let got = loader.script(&ScriptAsk {
            src: url.as_str(),
            nonce: nonce.as_ref().map(px_ipc::script::BoundedStr::as_str),
            integrity: integrity.as_str(),
            cors: *cors,
            parsed: *parsed,
            read_as: match read_as {
                ReadAs::Script => ScriptAs::Classic,
                ReadAs::Module => ScriptAs::Module,
                ReadAs::Json => ScriptAs::Json,
                ReadAs::Work => ScriptAs::Worker,
            },
            refers,
        })?;
        let named = *read_as != ReadAs::Work;
        let head = named.then(|| Box::new(plain_head(got.own, got.url)));
        return Ok((head, got.body));
    }
    if let Need::Sheet(url, cors) = need {
        let how = px_net::browse::As {
            refers,
            cors: *cors,
        };
        let got = loader.stylesheet_as(url.as_str(), how)?;
        return Ok((Some(Box::new(plain_head(got.own, got.url))), got.body));
    }
    if let Need::Picture(url, cors) = need {
        let how = px_net::browse::As {
            refers,
            cors: *cors,
        };
        let got = loader.image_as(url.as_str(), how)?;
        return Ok((Some(Box::new(plain_head(got.own, got.url))), got.body));
    }
    let bytes = match need {
        Need::Font(url) => Ok(loader.font(url.as_str())?.body),
        Need::Policy => loader
            .policy()
            .map(String::into_bytes)
            .ok_or(LoadError::NoResponse),
        Need::Base(href) => loader
            .document_base(href.as_str())
            .map(String::into_bytes)
            .ok_or(LoadError::NoResponse),
        // The window has the one, and the other is answered before it comes here.
        Need::Kept | Need::Cookies => Err(LoadError::NoResponse),
        Need::Fetch(_)
        | Need::Talk { .. }
        | Need::Script { .. }
        | Need::Sheet(..)
        | Need::Picture(..) => Err(LoadError::NoResponse),
    };
    Ok((None, bytes?))
}

/// Where something was in the end, and whether the document's scripts may read it.
fn plain_head(own: bool, url: String) -> Head {
    Head {
        seen: if own { Seen::Own } else { Seen::Nothing },
        status: 200,
        url: UrlText::truncated(url),
        redirected: false,
        goes_on: false,
        headers: HeaderLines::default(),
    }
}

/// Something a page needs, with its number and the body of what a script sends.
type Wanted = (NeedId, Need, Vec<u8>, Option<ReferrerPolicy>);

/// What a script asks for, as the network is asked.
fn asked<'a>(f: &'a Fetch, body: &'a [u8], live: Option<Arc<dyn Live>>) -> ScriptFetch<'a> {
    let headers = f.headers.headers().into_iter();
    ScriptFetch {
        method: f.method.as_str(),
        url: f.url.as_str(),
        headers: headers
            .map(|(name, value)| Header { name, value })
            .collect(),
        body,
        mode: match f.mode {
            FetchMode::SameOrigin => RequestMode::SameOrigin,
            FetchMode::NoCors => RequestMode::NoCors,
            FetchMode::Cors => RequestMode::Cors,
        },
        credentials: match f.credentials {
            FetchCredentials::Omit => CredentialsMode::Omit,
            FetchCredentials::SameOrigin => CredentialsMode::SameOrigin,
            FetchCredentials::Include => CredentialsMode::Include,
        },
        live: live.filter(|_| f.live),
        redirect: match f.redirect {
            FetchRedirect::Follow => RedirectMode::Follow,
            FetchRedirect::Error => RedirectMode::Error,
            FetchRedirect::Manual => RedirectMode::Manual,
        },
        referrer: match &f.referrer {
            FetchReferrer::Page => Referrer::Document,
            FetchReferrer::Nobody => Referrer::Nobody,
            FetchReferrer::Address(a) => Referrer::Address(a.as_str().to_string()),
        },
        referrer_policy: ReferrerPolicy::from_token(f.policy.as_str()),
        integrity: f.integrity.as_str(),
        watched: f.watched,
        cache: match f.cache {
            FetchCache::Default => CacheMode::Default,
            FetchCache::NoStore => CacheMode::NoStore,
            FetchCache::Reload => CacheMode::Reload,
            FetchCache::NoCache => CacheMode::NoCache,
            FetchCache::ForceCache => CacheMode::ForceCache,
            FetchCache::OnlyIfCached => CacheMode::OnlyIfCached,
        },
    }
}

/// What a script is told of an answer before its body. Headers that are too long for that
/// are left out, the last first.
fn head_of(got: &Fetched) -> Head {
    let headers = lines_of(&got.headers);
    Head {
        seen: match got.seen {
            browse::Seen::Own => Seen::Own,
            browse::Seen::Shared => Seen::Shared,
            browse::Seen::Nothing => Seen::Nothing,
            browse::Seen::Elsewhere => Seen::Elsewhere,
        },
        status: got.status,
        url: UrlText::truncated(got.url.clone()),
        redirected: got.redirected,
        headers,
        goes_on: false,
    }
}

fn lines_of(all: &[Header]) -> HeaderLines {
    let all = all.iter();
    let mut headers: Vec<(String, Vec<u8>)> =
        all.map(|h| (h.name.clone(), h.value.clone())).collect();
    loop {
        match HeaderLines::of(&headers) {
            Some(h) => return h,
            None => {
                headers.pop();
            }
        }
    }
}

/// Most answers of one page that go on at a time.
const MOST_LIVE: usize = 12;

/// Hands a page what a server says while it says it.
struct Telling {
    need: NeedId,
    tell: Tell,
    /// How many there are.
    all: Arc<AtomicUsize>,
}

/// Where one of those goes. It ends when the answer does.
struct Pieces {
    need: NeedId,
    tell: Tell,
    all: Arc<AtomicUsize>,
}

impl Live for Telling {
    fn begins(&self, b: Begun) -> Box<dyn Write + Send> {
        self.all.fetch_add(1, Ordering::Relaxed);
        let head = Head {
            seen: match b.tainting {
                Tainting::Basic => Seen::Own,
                Tainting::Cors => Seen::Shared,
                Tainting::Opaque => Seen::Nothing,
            },
            status: b.status,
            url: UrlText::truncated(b.url),
            redirected: b.redirected,
            headers: lines_of(&b.headers),
            goes_on: true,
        };
        (self.tell)(Step::Goes {
            need: self.need,
            head: Some(Box::new(head)),
            bytes: Vec::new(),
        });
        Box::new(Pieces {
            need: self.need,
            tell: Arc::clone(&self.tell),
            all: Arc::clone(&self.all),
        })
    }
}

impl Write for Pieces {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        (self.tell)(Step::Goes {
            need: self.need,
            head: None,
            bytes: bytes.to_vec(),
        });
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Drop for Pieces {
    fn drop(&mut self) {
        self.all.fetch_sub(1, Ordering::Relaxed);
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
