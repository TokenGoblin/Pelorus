//! Loading an `http(s)` page for a tab, through `px-net`.
//!
//! The shell never opens a socket: [`Net::load`] asks `px_net::browse` for the
//! navigation and then for each stylesheet the page links, and every one of
//! those requests passes the checks wired into `px-net`'s secure fetch
//! (partitioned state, HSTS, CSP, mixed content, CORS, referrer policy,
//! redirect rules). Pictures are fetched too (see [`crate::images`]). What the
//! engine cannot use yet (scripts, fonts, frames, forms) is never requested and
//! never run. A failure of any kind
//! becomes the built-in error page, in calm words.
//!
//! This runs on the UI thread and blocks while it waits; the content/network
//! process split and a non-blocking load are Phase 19.

use std::collections::{HashMap, HashSet, VecDeque};

use px_css::import::import_urls;
use px_net::browse::{LoadError, WebSession};

use crate::decode::decode_html;
use crate::images;
use crate::nav::Loaded;
use crate::page::{Resources, base_href, image_plan, subresource_plan};

/// The most stylesheets fetched for one page, imported ones included.
const MAX_SHEETS: usize = 32;

/// The shell's handle on the network: the parsed lists, built on first use.
#[derive(Default)]
pub struct Net {
    session: Option<Result<WebSession, ()>>,
    /// Test-only: send every connection to this address (a local server) while
    /// the URLs keep their site names. Behind the `testing` feature, which no
    /// shipping build enables.
    #[cfg(feature = "testing")]
    pub connect_to: Option<std::net::SocketAddr>,
}

fn failed(url: &str, reason: &str) -> Loaded {
    Loaded {
        source: px_pages::error_page(url, reason),
        res: Resources::default(),
        failed: true,
        final_url: None,
    }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

impl Net {
    /// Fetch and prepare the page at `url`.
    pub fn load(&mut self, url: &str) -> Loaded {
        let session = self
            .session
            .get_or_insert_with(|| WebSession::new().map_err(|_| ()));
        let Ok(session) = session else {
            return failed(url, &LoadError::Setup.reason());
        };
        let mut loader = session.loader();
        #[cfg(feature = "testing")]
        if let Some(addr) = self.connect_to {
            loader.connect_to(addr);
        }
        let doc = match loader.navigate(url) {
            Ok(d) => d,
            Err(e) => return failed(url, &e.reason()),
        };
        let ct = doc.content_type.clone();
        let kind = ct.as_deref().map(|c| {
            c.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        });
        let source = match kind.as_deref() {
            None | Some("" | "text/html" | "application/xhtml+xml") => {
                decode_html(&doc.body, ct.as_deref())
            }
            Some("text/plain") => format!(
                "<!doctype html><body><pre>{}</pre>",
                escape(&decode_html(&doc.body, ct.as_deref()))
            ),
            Some(other) => {
                return failed(
                    &doc.url,
                    &format!("This kind of content ({other}) cannot be shown yet."),
                );
            }
        };
        if doc.body.is_empty() {
            let reason = if doc.status >= 400 {
                format!("The site answered with status {} and no page.", doc.status)
            } else {
                "The site sent an empty page.".to_string()
            };
            return failed(&doc.url, &reason);
        }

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
        // What to fetch, in the order it is found: the page's own sheets, then
        // what they import, and so on down.
        let mut wanted: VecDeque<String> = links.iter().filter_map(|h| res.sheet_key(h)).collect();
        for text in styles {
            if loader.allows_inline_style(&text) {
                wanted.extend(import_urls(&text, &res.sheet_base(None)));
            } else {
                res.blocked_inline.insert(text);
            }
        }
        let mut asked = HashSet::new();
        while let Some(url) = wanted.pop_front() {
            if asked.len() >= MAX_SHEETS {
                break;
            }
            if !asked.insert(url.clone()) {
                continue;
            }
            // A stylesheet that cannot be fetched is skipped: the page still
            // shows, without it.
            if let Ok(bytes) = loader.stylesheet(&url) {
                let css = decode_html(&bytes, None);
                // A server that answers a stylesheet request with a page is
                // not sending a stylesheet.
                if !css.trim_start().starts_with('<') {
                    wanted.extend(import_urls(&css, &url));
                    res.fetched.insert(url, css);
                }
            }
        }
        // Pictures: each is a `Destination::Image` fetch through the same secure
        // path as the stylesheets (CSP `img-src`, mixed content, referrer
        // policy). One that is refused, fails, is not a decodable picture or
        // would push the page past its decoded-bytes budget is skipped, and
        // layout shows the `alt` text.
        let mut total = 0usize;
        for key in image_plan(&source, &res) {
            let Ok(fetched) = loader.image(&key) else {
                continue;
            };
            if let Some((img, vector)) = images::decode_with_vector(&fetched.body) {
                total += img.rgba.len();
                if total > images::MAX_TOTAL_BYTES {
                    break;
                }
                if let Some(v) = vector {
                    res.vectors.insert(key.clone(), v);
                }
                res.images.insert(key, img);
            }
        }
        // Web fonts: `@font-face` sources, CORS-mode fetches, bounded in time.
        crate::fonts::load_web(&mut loader, &source, &mut res);
        Loaded {
            source,
            res,
            failed: false,
            final_url: Some(doc.url),
        }
    }
}
