//! Loading a web page for the embedder: one navigation, then its stylesheets.
//!
//! This is the door the browser binary uses to reach the network. It owns no
//! sockets and no policy of its own: every request goes through
//! [`SecureFetcher::fetch`], so partitioning, HSTS, CSP, mixed content, CORS,
//! referrer policy, SRI and redirect rules are the ones already wired there.
//! `px-shell` calls this module and never opens a connection itself (the symbol
//! audit forbids network calls outside `px-net` and `px-update`).
//!
//! # State
//!
//! A [`WebSession`] lives as long as the window. It holds what loads leave for
//! each other: the cookie jar, the open connections and what was fetched before, all
//! filed by partition, so a site finds its own on the next page and no site finds
//! another's. All
//! of it is in memory and gone when the browser closes. A [`Loader`] is one page
//! load over that session; its subresource methods take `&self`, so several can be
//! fetched at once.
//!
//! # What is not here
//!
//! Frames are not fetched (the engine cannot use them), so the embedder never asks for
//! them. HTTP/2 is not implemented
//! (ADR 015). A loader blocks the thread it is called on, in-process; the
//! content/network process split is Phase 19.

use std::borrow::Cow;
use std::io::Write;
use std::sync::{Arc, Mutex, PoisonError};

use px_websec::coop;
use px_websec::cors::{CredentialsMode, RequestMode, Tainting};
use px_websec::csp::SandboxAllow;
use px_websec::mixed::ContextNode;
use px_websec::origin::{Origin as WOrigin, Url as WUrl};
use px_websec::referrer::ReferrerPolicy;

pub use crate::cache::CacheMode;
use crate::data_url::{self, DataUrl};
use crate::doors::Asks;
use crate::fetch::FetchError;
use px_block::known::Known;

use crate::hsts::PreloadList;
use crate::live::{self, Live};
use crate::partition::{Origin, PartitionKey};
use crate::psl::PublicSuffixList;
use crate::safer;
use crate::save::Taker;
pub use crate::secure::RedirectMode;
use crate::secure::{
    Destination, DocumentFacts, FetchContext, FetchOutcome, Keep, Led, ResponseView, SecureFetcher,
    State, ViolationKind,
};
use crate::sock::Mouth;
use crate::talk::{Here, Wire};
use crate::transport::{Cancel, Connections};
pub use px_block::standin::stand_in;
pub use px_websec::reference::resolve;
use px_websec::reference::starts_with_scheme;

/// The largest stylesheet the loader hands back.
pub const MAX_STYLESHEET_BYTES: usize = 16 << 20;

/// The largest image body the loader hands back (compressed bytes; the decoder
/// has its own pixel and memory caps).
pub const MAX_IMAGE_BYTES: usize = 32 << 20;

/// The largest web font body the loader hands back (the container as sent,
/// compressed for WOFF/WOFF2; the font reader has its own caps on what it
/// unwraps).
pub const MAX_FONT_BYTES: usize = 8 << 20;

/// The largest script the loader hands back.
pub const MAX_SCRIPT_BYTES: usize = 32 << 20;

/// What kind of picture a body is, by its first bytes (never by its name or by
/// the server's say-so alone).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageKind {
    Png,
    Gif,
    Jpeg,
    Bmp,
    Ico,
    Webp,
    /// Static SVG, drawn by `px-image` (ADR 049): rendered, never scripted,
    /// and it loads nothing.
    Svg,
}

/// Whether `body` starts like an SVG document: after a BOM and white space a
/// `<`, and `<svg` within the first 4 KiB (past an XML declaration, comments
/// or a doctype). HTML pages do not match: they would need `<svg` before any
/// other markup, and they are refused by [`FetchedImage`] callers' kind check
/// anyway.
fn looks_like_svg(body: &[u8]) -> bool {
    let b = body.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(body);
    let Some(start) = b.iter().position(|c| !c.is_ascii_whitespace()) else {
        return false;
    };
    let b = b.get(start..).unwrap_or_default();
    if !b.starts_with(b"<") {
        return false;
    }
    let head = b.get(..b.len().min(4096)).unwrap_or(b);
    let lower: Vec<u8> = head.iter().map(u8::to_ascii_lowercase).collect();
    !lower.starts_with(b"<!doctype html")
        && !lower.starts_with(b"<html")
        && lower.windows(4).any(|w| w == b"<svg")
}

/// Sniff an image signature. `None` for anything else, HTML included: an
/// unknown body is refused, not guessed at. SVG is recognised by its text.
#[must_use]
pub fn sniff_image(body: &[u8]) -> Option<ImageKind> {
    if body.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some(ImageKind::Png)
    } else if body.starts_with(b"GIF87a") || body.starts_with(b"GIF89a") {
        Some(ImageKind::Gif)
    } else if body.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(ImageKind::Jpeg)
    } else if body.starts_with(b"BM") {
        Some(ImageKind::Bmp)
    } else if body.starts_with(&[0, 0, 1, 0]) {
        Some(ImageKind::Ico)
    } else if body.starts_with(b"RIFF") && body.get(8..12) == Some(b"WEBP".as_slice()) {
        Some(ImageKind::Webp)
    } else if looks_like_svg(body) {
        Some(ImageKind::Svg)
    } else {
        None
    }
}

/// A browsing session: the lists every load needs, parsed once, and what the loads
/// leave for each other (cookies and open connections, by partition, in memory).
pub struct WebSession {
    psl: &'static PublicSuffixList,
    preload: PreloadList,
    state: Arc<State>,
}

/// Why a load did not produce a page. Every variant has calm wording in
/// [`LoadError::reason`]; none blames the visitor or the site.
#[derive(Debug)]
pub enum LoadError {
    /// The address is not an http(s) URL this browser can fetch.
    BadAddress,
    /// The bundled data (public suffix list, HSTS list) did not load.
    Setup,
    /// It is there to follow the reader, so the page does without (ADR 058).
    Tracker,
    /// A security rule stopped the request or the response.
    Blocked {
        /// Which enforcement point stopped it.
        point: String,
        /// Its short description.
        detail: String,
        /// The class of rule, in plain words.
        kind: &'static str,
    },
    /// The site led from `https` to an address that is not encrypted: this one, or none when
    /// what the reader entered would have gone along (ADR 108).
    LeadsToPlain(Option<String>),
    /// The network or the TLS session failed.
    Network(FetchError),
    /// No response and no recorded reason: treated as a failed fetch.
    NoResponse,
}

impl LoadError {
    /// A short, calm explanation for the error page.
    #[must_use]
    pub fn reason(&self) -> String {
        match self {
            Self::BadAddress => {
                "This address is not one the browser can open. Web addresses start with https://."
                    .to_string()
            }
            Self::Setup => "The browser's built-in security lists could not be read.".to_string(),
            Self::Tracker => "This part of a page is there to follow you, so it was not loaded.".to_string(),
            Self::Blocked { kind, detail, .. } => format!(
                "A {kind} rule stopped this page from loading ({detail}). Nothing from the page was run."
            ),
            Self::LeadsToPlain(None) => {
                "The site wanted what you entered sent on to an address that is not encrypted, where others could read it. It was not sent there."
                    .to_string()
            }
            Self::LeadsToPlain(Some(_)) => {
                "The site and the one it leads to send each other round in a circle.".to_string()
            }
            Self::Network(e) => match e {
                FetchError::Connect(_) => {
                    "The site could not be reached. It may be offline, or the address may have a typing slip."
                        .to_string()
                }
                FetchError::Tls(_) | FetchError::Unknown(_) => {
                    "A private, verified connection to the site could not be set up, so the page was not opened."
                        .to_string()
                }
                FetchError::Protocol(_) | FetchError::Encoding(_) => {
                    "The site replied in a way this browser does not accept.".to_string()
                }
                FetchError::Io(_) | FetchError::Untouched => "The connection ended before the page arrived.".to_string(),
                FetchError::Reader(why) => (*why).to_string(),
                FetchError::Save(e) => format!("The file could not be saved ({e})."),
                FetchError::BadRequest(_) => "The address could not be turned into a request."
                    .to_string(),
                FetchError::NotHere => "It is not here.".to_string(),
                FetchError::TooNear => {
                    "This goes to a device on your own network, and a website may not send it anything. You can open its address yourself."
                        .to_string()
                }
                FetchError::Cancelled => "Loading this page was stopped.".to_string(),
                FetchError::PlaintextToPreloadedHost => {
                    "This site only accepts secure connections.".to_string()
                }
            },
            Self::NoResponse => "The site did not return a page.".to_string(),
        }
    }
}

/// A fetched navigation target.
#[derive(Debug)]
pub struct Document {
    /// The URL after redirects and upgrades.
    pub url: String,
    /// HTTP status of the final response.
    pub status: u16,
    /// `Content-Type` header value, if any.
    pub content_type: Option<String>,
    /// The response body, undecoded.
    pub body: Vec<u8>,
    /// The site asked for nothing of this page to be kept (`Cache-Control: no-store`).
    pub no_store: bool,
    /// It is the answer to a form's body, and not a page that answer led on to.
    pub posted: bool,
    /// The answer went to the [`Ask::taker`], whole.
    pub taken: bool,
    /// The server asks who the reader is, and whether it was told and did not take it
    /// ([`WebSession::let_in`]).
    pub asks: Option<Asks>,
    /// What comes after the `#` of the address that it ended at, which is not in
    /// [`Document::url`]. Signing in by way of somebody else hands over what it has there.
    pub fragment: Option<String>,
    /// Its `Refresh` header: where it leads by itself after a while.
    pub leads_on: Option<String>,
    /// What its links and forms go out with.
    pub source: Arc<Source>,
}

/// A document as the starting point of the next navigation: its address and the rules
/// its site gave it. Only [`Loader::navigate_to`] reads it.
#[derive(Debug)]
pub struct Source {
    url: String,
    facts: Option<DocumentFacts>,
    /// The documents it is in, when it is in a frame, nearest first.
    within: Vec<Arc<Source>>,
    /// What a `<meta name=referrer>` in it says.
    said: Mutex<Option<ReferrerPolicy>>,
    /// Where on its own site it says it is by now (`history.pushState`).
    now: Mutex<Option<WUrl>>,
}

impl Source {
    /// The address of the page, or of the one that it is written in.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    /// It says itself how much of its address goes along with what it asks for.
    pub fn refer(&self, policy: ReferrerPolicy) {
        *self.said.lock().unwrap_or_else(PoisonError::into_inner) = Some(policy);
    }

    /// It is at another address of its own site now, and says so to whoever may hear where it is.
    pub fn is_at(&self, url: &str) {
        let own = |u: &WUrl| {
            self.node()
                .is_some_and(|n| n.origin == WOrigin::from_url(u))
        };
        let now = WUrl::parse(url).filter(own);
        *self.now.lock().unwrap_or_else(PoisonError::into_inner) = now;
    }

    fn referrer_policy(&self) -> Option<ReferrerPolicy> {
        let said = *self.said.lock().unwrap_or_else(PoisonError::into_inner);
        said.or_else(|| self.facts.as_ref()?.referrer_policy)
    }

    /// Whether the page came over a connection that nobody on the way could change.
    #[must_use]
    pub fn is_secure(&self) -> bool {
        self.url.starts_with("https:")
    }

    /// The origin its scripts are of; `None` when that is nobody's but the page's own, as
    /// it is in a sandbox.
    #[must_use]
    pub fn origin(&self) -> Option<String> {
        let origin = &self.facts.as_ref()?.origin;
        (!origin.is_opaque()).then(|| origin.serialize())
    }

    /// Whether a sandbox leaves it this.
    fn allows(&self, what: SandboxAllow) -> bool {
        let sandbox = self.facts.as_ref().and_then(|f| f.sandbox);
        sandbox.is_none_or(|s| s.allows(what))
    }

    /// Whether it may send the page it is in somewhere else. `by_reader` when the reader
    /// has just done something in it that can mean that.
    ///
    /// Without a sandbox it may only then, which is stricter than HTML and what other
    /// browsers do to frames of other sites: an advertisement does not take the page away.
    #[must_use]
    pub fn may_move_the_page(&self, by_reader: bool) -> bool {
        let sandbox = self.facts.as_ref().and_then(|f| f.sandbox);
        let own = self.within.last().is_some_and(|top| {
            let origin = self.origin();
            origin.is_some() && origin == top.origin()
        });
        match sandbox {
            None => by_reader || own,
            Some(s) if s.allows(SandboxAllow::TopNavigation) => by_reader || own,
            Some(s) => by_reader && s.allows(SandboxAllow::TopNavigationByUserActivation),
        }
    }

    /// Whether it may open pages beside the one it is in.
    #[must_use]
    pub fn may_open(&self) -> bool {
        self.allows(SandboxAllow::Popups)
    }

    /// Whether the reader may save files from it.
    #[must_use]
    pub fn may_save(&self) -> bool {
        self.allows(SandboxAllow::Downloads)
    }

    /// Whether the scripts of a page that this one opened may still reach it, and it that
    /// (HTML, "cross-origin opener policies"): neither has asked to be apart from others.
    #[must_use]
    pub fn may_reach(&self, opened: &Source) -> bool {
        let state = |s: &Source, new: bool| {
            let policy = s.facts.as_ref().map(|f| f.opener_policy.value);
            Some(coop::CoopState {
                value: policy.unwrap_or(coop::Coop::UnsafeNone),
                origin: s.facts.as_ref()?.origin.clone(),
                initial_about_blank: new,
            })
        };
        let (Some(by), Some(of)) = (state(self, true), state(opened, false)) else {
            return false;
        };
        !coop::needs_group_switch(&by, &of, true)
    }

    /// The empty document that its scripts have opened a window for. It is of this origin, with
    /// the same rules, and keeps what it keeps where this one does.
    #[must_use]
    pub fn emptied(&self) -> Arc<Source> {
        Arc::new(Source {
            url: self.url.clone(),
            facts: self.facts.clone(),
            within: self.within.clone(),
            said: Mutex::default(),
            now: Mutex::default(),
        })
    }

    /// The address of the page at the top.
    fn top(&self) -> &str {
        self.within.last().map_or(&self.url, |t| &t.url)
    }

    fn node(&self) -> Option<ContextNode> {
        let url = WUrl::parse(&self.url)?;
        let origin = self.facts.as_ref().map(|f| f.origin.clone());
        Some(ContextNode {
            origin: origin.unwrap_or_else(|| WOrigin::from_url(&url)),
            url,
        })
    }

    /// A request that this document makes, by what it is and what it is in.
    fn context(&self, destination: Destination) -> Option<FetchContext> {
        let mut ctx = FetchContext::top_level_document(&self.url, destination)?;
        let nodes: Option<Vec<ContextNode>> = self.within.iter().map(|s| s.node()).collect();
        ctx = ctx.inside(nodes?);
        ctx.document.document = self.node()?;
        let now = self.now.lock().unwrap_or_else(PoisonError::into_inner);
        ctx.referrer.clone_from(&now);
        drop(now);
        if let Some(f) = &self.facts {
            ctx.initiator = f.origin.clone();
            ctx.csp = f.csp.clone();
            ctx.embedder_policy = f.embedder_policy.value;
            ctx.place = f.place;
        }
        ctx.document_referrer_policy = self.referrer_policy();
        Some(ctx)
    }
}

/// A form's body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Post {
    pub content_type: String,
    pub body: Vec<u8>,
}

/// A place in a document for another one.
#[derive(Debug, Clone)]
pub struct Frame {
    /// The document it is in.
    pub of: Arc<Source>,
    /// Its `sandbox` attribute.
    pub sandbox: Option<String>,
    /// Its `referrerpolicy` attribute.
    pub referrer_policy: Option<ReferrerPolicy>,
}

impl Frame {
    /// How many documents there are around it.
    #[must_use]
    pub fn depth(&self) -> usize {
        self.of.within.len() + 1
    }

    fn within(&self) -> Vec<Arc<Source>> {
        let around = self.of.within.iter().cloned();
        std::iter::once(Arc::clone(&self.of))
            .chain(around)
            .collect()
    }

    /// The document that is written in the frame itself (`srcdoc`), or that is empty. It is
    /// of the origin of the document it is in and has its rules, but for the sandbox.
    #[must_use]
    pub fn written(&self) -> Arc<Source> {
        let mut facts = self.of.facts.clone();
        if let Some(f) = &mut facts {
            crate::secure::confine(&mut f.csp, self.sandbox.as_deref(), None);
            f.sandbox = f.csp.sandbox_flags();
            f.referrer_policy = self.of.referrer_policy();
            f.origin = px_websec::frame::sandboxed_origin(f.sandbox, &f.origin);
        }
        Arc::new(Source {
            url: self.of.url.clone(),
            facts,
            within: self.within(),
            said: Mutex::default(),
            now: Mutex::default(),
        })
    }
}

/// Somebody who shows a page while it comes.
pub trait Coming: Send + Sync {
    /// It begins, and this is what is known of it but for its body, which goes where this says as
    /// it comes. `None` to have it once it is whole and not before. Whoever navigated is told as
    /// ever once all of it is here.
    fn begins(&self, page: Document) -> Option<Box<dyn Write + Send>>;
}

impl std::fmt::Debug for dyn Coming {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Coming")
    }
}

/// [`Coming`], as the request of a page has it.
struct Begins {
    by: Arc<dyn Coming>,
    /// What it is in, if it is for a frame.
    within: Vec<Arc<Source>>,
}

impl live::Page for Begins {
    fn begins(&self, view: ResponseView, facts: DocumentFacts) -> Option<Box<dyn Write + Send>> {
        let body = Vec::new();
        self.by
            .begins(document(view, body, Some(facts), self.within.clone()))
    }
}

/// A page being asked for.
#[derive(Debug, Clone, Default)]
pub struct Ask {
    /// An absolute http(s) address.
    pub url: String,
    /// What to send it.
    pub post: Option<Arc<Post>>,
    /// The page whose link or form this is; `None` when the person at the browser asked.
    pub from: Option<Arc<Source>>,
    /// It is a form being sent, and not a link.
    pub form: bool,
    /// The reader did something in that page that can mean it.
    pub acted: bool,
    /// The link is for saving what is there, under this name if it is not empty.
    pub named: Option<String>,
    /// The reader has said that it is to be saved, from wherever it is.
    pub saves: bool,
    /// The frame it is for, if it is for one.
    pub frame: Option<Frame>,
    /// What the link says about how much of the page's address goes along.
    pub refers: Option<ReferrerPolicy>,
    /// Who may take the answer to save it. One that is taken comes back with no body and
    /// [`Document::taken`].
    pub taker: Option<Arc<dyn Taker>>,
    /// Who shows it while it comes.
    pub coming: Option<Arc<dyn Coming>>,
    /// The reader wants it as it is now: the server is asked, however good what is here
    /// already may be.
    pub anew: bool,
    /// The reader wrote the address out, or was there before: an `http` one is asked for as
    /// it is, and not over `https` first (ADR 105).
    pub as_it_is: bool,
}

impl Ask {
    /// The page at `url`, asked for by the person at the browser.
    #[must_use]
    pub fn for_url(url: &str) -> Ask {
        Ask {
            url: url.to_string(),
            ..Ask::default()
        }
    }
}

/// What a script is to be.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScriptAs {
    #[default]
    Classic,
    Module,
    /// A module of data.
    Json,
    /// A worker, whatever kind of script it is. It is of the document's own origin.
    Worker,
}

/// A script that passed the loader's checks.
#[derive(Debug)]
pub struct FetchedScript {
    /// Where it was in the end.
    pub url: String,
    /// It is of the document's own origin or is shared with it, so the scripts there may know
    /// what is wrong with it.
    pub own: bool,
    pub body: Vec<u8>,
}

/// A stylesheet that passed the loader's checks.
#[derive(Debug)]
pub struct FetchedSheet {
    /// Where it was in the end, which is what the addresses in it are relative to.
    pub url: String,
    /// It is of the document's own origin, or is shared with it, so the scripts there may
    /// read it.
    pub own: bool,
    pub body: Vec<u8>,
}

/// A script that a page asks for, with what its element says about it.
#[derive(Debug, Clone, Default)]
pub struct ScriptAsk<'a> {
    pub src: &'a str,
    pub nonce: Option<&'a str>,
    pub integrity: &'a str,
    /// `crossorigin`: whether with cookies.
    pub cors: Option<bool>,
    /// It was in the markup.
    pub parsed: bool,
    pub read_as: ScriptAs,
    /// `referrerpolicy`.
    pub refers: Option<ReferrerPolicy>,
}

/// What the element of a picture or a stylesheet says about how it is asked for.
#[derive(Debug, Clone, Copy, Default)]
pub struct As {
    /// `referrerpolicy`.
    pub refers: Option<ReferrerPolicy>,
    /// `crossorigin`: whether with cookies.
    pub cors: Option<bool>,
}

impl As {
    fn say(self, ctx: &mut FetchContext) {
        ctx.request_referrer_policy = self.refers;
        if let Some(with_cookies) = self.cors {
            ctx.mode = RequestMode::Cors;
            ctx.credentials = if with_cookies {
                CredentialsMode::Include
            } else {
                CredentialsMode::SameOrigin
            };
        }
    }
}

/// An image body that passed the loader's checks.
#[derive(Debug)]
pub struct FetchedImage {
    /// The URL after redirects.
    pub url: String,
    /// The document's own origin served it, or shares it, so the scripts there may read its
    /// pixels.
    pub own: bool,
    /// What its first bytes say it is.
    pub kind: ImageKind,
    /// The undecoded bytes, at most [`MAX_IMAGE_BYTES`].
    pub body: Vec<u8>,
}

/// A font body that passed the loader's checks.
#[derive(Debug)]
pub struct FetchedFont {
    /// The URL after redirects.
    pub url: String,
    /// The undecoded container (sfnt, WOFF or WOFF2), at most
    /// [`MAX_FONT_BYTES`]. Whether it is a font is the font reader's decision.
    pub body: Vec<u8>,
}

impl WebSession {
    /// Parse the bundled public suffix and HSTS preload lists.
    pub fn new() -> Result<Self, LoadError> {
        Self::over(Arc::new(Here::default()))
    }

    /// As [`WebSession::new`], with what servers write read by `wire`.
    pub fn over(wire: Arc<dyn Wire>) -> Result<Self, LoadError> {
        let psl = PublicSuffixList::shipped().ok_or(LoadError::Setup)?;
        let preload = PreloadList::shipped();
        let state = Arc::new(State::new(Connections::over(wire)));
        state.set_blocking(Some(Known::built_in()));
        Ok(Self {
            psl,
            preload,
            state,
        })
    }

    /// Have pages do without what follows the reader, which is so from the start, or have
    /// everything.
    pub fn set_blocking(&self, on: bool) {
        self.state.set_blocking(on.then(Known::built_in));
    }

    /// The site of an address, by which [`WebSession::spare`] goes.
    fn site_of(&self, url: &str) -> Option<String> {
        let host = px_websec::origin::Url::parse(url)?.host()?.serialize();
        Some(crate::secure::site_of(self.psl, &host))
    }

    /// Let the site at `url` have everything until this session ends, or no longer.
    pub fn spare(&self, url: &str, everything: bool) {
        if let Some(site) = self.site_of(url) {
            self.state.spare(&site, everything);
        }
    }

    /// Have this name and password go with what the pages of the site at `url` ask of that
    /// server, until this session ends or the server does not take them (ADR 109).
    pub fn let_in(&self, url: &str, name: &str, password: &str) {
        let key = px_websec::origin::Url::parse(url).and_then(|u| {
            let host = u.host()?.serialize();
            let origin = Origin::new(u.scheme(), &host, u.effective_port()?)?;
            PartitionKey::new(self.psl, &host, origin)
        });
        if let Some(key) = key {
            self.state.let_in(&key, name, password);
        }
    }

    /// The reader has done something on the site at `url` ([`State::used`]).
    pub fn used(&self, url: &str) {
        if let Some(site) = self.site_of(url) {
            self.state.used(&site);
        }
    }

    /// Whether the site at `url` may have everything.
    #[must_use]
    pub fn is_spared(&self, url: &str) -> bool {
        self.site_of(url).is_some_and(|s| self.state.is_spared(&s))
    }

    /// Have cookies kept by `keep` from one session to the next, or by nobody (see
    /// [`State::set_keep`]).
    pub fn set_keep(&self, keep: Option<Arc<dyn Keep>>) {
        self.state.set_keep(self.psl, keep);
    }

    /// Have cookies that changed kept, if anything keeps them. A load does not: ask
    /// for it when one ends.
    pub fn save_cookies(&self) {
        self.state.save_cookies(self.psl);
    }

    /// A loader for one page.
    #[must_use]
    pub fn loader(&self) -> Loader<'_> {
        Loader {
            fetcher: SecureFetcher::with_state(
                self.psl,
                Some(&self.preload),
                Arc::clone(&self.state),
            ),
            document: None,
        }
    }

    /// Whether an `http` address is asked for over `https` whatever happens, as its host is
    /// known to want.
    #[must_use]
    pub fn is_always_safe(&self, url: &str) -> bool {
        let host = WUrl::parse(url).and_then(|u| Some(u.host()?.serialize()));
        host.is_some_and(|h| self.preload.requires_https(&h))
    }

    /// What the session remembers.
    #[must_use]
    pub fn state(&self) -> &State {
        &self.state
    }
}

/// Where a request of a script's says it comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Referrer {
    /// Its document, as far as the policies have it.
    Document,
    Nobody,
    /// Another address of the document's origin. One of any other is not believed.
    Address(String),
}

/// The address without encryption of what is at an `https` one, if that says no port.
#[must_use]
pub fn without_encryption(url: &str) -> Option<String> {
    let parsed = WUrl::parse(url).filter(|u| u.effective_port() == Some(443))?;
    (parsed.scheme() == "https").then(|| url.replacen("https:", "http:", 1))
}

/// What a script asks for, in its own words.
#[derive(Clone, Debug)]
pub struct ScriptFetch<'a> {
    pub method: &'a str,
    /// Absolute.
    pub url: &'a str,
    pub headers: Vec<px_websec::cors::Header>,
    pub body: &'a [u8],
    pub mode: RequestMode,
    pub credentials: CredentialsMode,
    pub redirect: RedirectMode,
    /// Who reads an answer that goes on while it comes.
    pub live: Option<Arc<dyn Live>>,
    pub referrer: Referrer,
    pub referrer_policy: Option<ReferrerPolicy>,
    pub integrity: &'a str,
    /// The script is told how the sending goes, so another site is asked first.
    pub watched: bool,
    pub cache: CacheMode,
}

/// How much of an answer a script may see.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen {
    /// Its own site's.
    Own,
    /// What another site shares.
    Shared,
    /// That there was one.
    Nothing,
    /// That it was to look elsewhere.
    Elsewhere,
}

/// What a script may know of an answer, and nothing else.
#[derive(Clone, Debug)]
pub struct Fetched {
    pub seen: Seen,
    pub status: u16,
    pub url: String,
    pub redirected: bool,
    pub headers: Vec<px_websec::cors::Header>,
    pub body: Vec<u8>,
    /// It went to [`ScriptFetch::live`] as it came.
    pub went: bool,
}

impl Fetched {
    fn nothing() -> Fetched {
        Fetched {
            seen: Seen::Nothing,
            status: 0,
            url: String::new(),
            redirected: false,
            headers: Vec::new(),
            body: Vec::new(),
            went: false,
        }
    }
}

/// One page load: a navigation and the subresources it asks for.
pub struct Loader<'a> {
    fetcher: SecureFetcher<'a>,
    document: Option<Arc<Source>>,
}

/// Whether two addresses differ in the place on the page at most.
fn same_page(a: &str, b: &str) -> bool {
    let bare = |url| WUrl::parse(url).map(|u| u.serialize(true));
    bare(a).is_some_and(|a| Some(a) == bare(b))
}

fn blocked(out: &FetchOutcome) -> Option<LoadError> {
    let v = out.enforced().next()?;
    if v.kind == ViolationKind::Tracker {
        return Some(LoadError::Tracker);
    }
    let kind = match &v.kind {
        ViolationKind::Csp => "content security",
        ViolationKind::MixedContent => "mixed-content",
        ViolationKind::Cors(_) | ViolationKind::Preflight(_) => "cross-origin",
        ViolationKind::Redirect(_) => "redirect",
        ViolationKind::Sri(_) => "integrity",
        ViolationKind::Corp => "cross-origin resource",
        _ => "security",
    };
    Some(LoadError::Blocked {
        point: v.point.to_string(),
        detail: v.detail.clone(),
        kind,
    })
}

fn failure(out: FetchOutcome) -> LoadError {
    match out.leads {
        Some(Led::To(url)) => return LoadError::LeadsToPlain(Some(url.serialize(false))),
        Some(Led::WithABody) => return LoadError::LeadsToPlain(None),
        None => {}
    }
    if let Some(b) = blocked(&out) {
        return b;
    }
    match out.error {
        Some(e) => LoadError::Network(e),
        None => LoadError::NoResponse,
    }
}

/// A page from what answered.
fn document(
    resp: ResponseView,
    body: Vec<u8>,
    facts: Option<DocumentFacts>,
    within: Vec<Arc<Source>>,
) -> Document {
    let url = resp.url.serialize(true);
    let said = |name: &str| {
        let mut all = resp.headers.iter();
        let found = all.find(|h| h.name.eq_ignore_ascii_case(name));
        found.map(|h| String::from_utf8_lossy(&h.value).into_owned())
    };
    let no_store = resp.headers.iter().any(|h| {
        h.name.eq_ignore_ascii_case("cache-control")
            && String::from_utf8_lossy(&h.value)
                .to_ascii_lowercase()
                .split(',')
                .any(|d| d.trim() == "no-store")
    });
    Document {
        status: resp.status,
        content_type: said_type(&resp.headers),
        body,
        no_store,
        posted: resp.method == "POST",
        taken: false,
        asks: None,
        fragment: resp.url.fragment().map(str::to_owned),
        leads_on: said("refresh"),
        source: Arc::new(Source {
            url: url.clone(),
            facts,
            within,
            said: Mutex::default(),
            now: Mutex::default(),
        }),
        url,
    }
}

impl Loader<'_> {
    /// Stop this load, and whatever it is waiting for, when `cancel` says so.
    pub fn stop_with(&mut self, cancel: Cancel) {
        self.fetcher.cancel = cancel;
    }

    /// Test-only: send every connection of this loader to `addr`, as if that were on the
    /// internet, or with `None` to where it really goes.
    #[cfg(feature = "testing")]
    pub fn connect_to(&mut self, addr: impl Into<Option<std::net::SocketAddr>>) {
        self.fetcher.connect_to = addr.into();
    }

    /// Test-only: what hosts are another name for.
    #[cfg(feature = "testing")]
    pub fn tell_names(&mut self, names: fn(&str) -> Vec<String>) {
        self.fetcher.told_names = Some(names);
    }

    /// Navigate to `url` (an absolute http(s) URL): the browser-initiated
    /// top-level fetch, no referrer.
    pub fn navigate(&mut self, url: &str) -> Result<Document, LoadError> {
        self.navigate_to(&Ask::for_url(url))
    }

    /// Navigate as a link or a form of another page does: with its `Referer` and
    /// `Origin` as its policy has them, the cookies `SameSite` lets through from there,
    /// and, for a form, its `form-action`. An ask with no page behind it is
    /// [`Loader::navigate`].
    ///
    /// A page that is asked for at an `http` address is asked for over `https` first (see
    /// [`crate::safer`]), and so is one that an `https` site leads to (ADR 108).
    pub fn navigate_to(&mut self, ask: &Ask) -> Result<Document, LoadError> {
        let mut came = self.go_safely(ask);
        for _ in 0..safer::LED {
            let Err(LoadError::LeadsToPlain(Some(url))) = &came else {
                break;
            };
            let next = Ask {
                url: url.clone(),
                post: None,
                as_it_is: false,
                ..ask.clone()
            };
            came = self.go_safely(&next);
        }
        came
    }

    fn go_safely(&mut self, ask: &Ask) -> Result<Document, LoadError> {
        let (state, psl) = self.fetcher.known();
        let Some((url, host)) = safer::instead(ask, state, psl) else {
            return self.go_to(ask);
        };
        let begun = ask.taker.clone().map(|t| Arc::new(safer::Seen::new(t)));
        let shows = ask.coming.clone().map(|c| Arc::new(safer::Seen::new(c)));
        let first = Ask {
            url,
            taker: begun.clone().map(|b| b as Arc<dyn Taker>),
            coming: shows.clone().map(|b| b as Arc<dyn Coming>),
            ..ask.clone()
        };
        self.fetcher.hurry = Some(safer::PATIENCE);
        let came = self.go_to(&first);
        self.fetcher.hurry = None;
        if begun.is_some_and(|b| b.has_begun()) || shows.is_some_and(|b| b.has_begun()) {
            return came;
        }
        match &came {
            Err(LoadError::Network(why)) if safer::is_not_there(why) => {
                self.fetcher.known().0.note_plain(&host);
            }
            // It is there, and has something else at this address, or nothing.
            Ok(doc) if doc.status >= 400 => {}
            // It is there, and says to come this way.
            Err(LoadError::LeadsToPlain(Some(to))) if same_page(to, &ask.url) => {}
            _ => return came,
        }
        self.go_to(ask)
    }

    fn go_to(&mut self, ask: &Ask) -> Result<Document, LoadError> {
        let url = ask.url.as_str();
        let of = ask.from.as_ref().map_or(url, |f| f.url.as_str());
        let mut ctx = FetchContext::top_level_document(of, Destination::Navigation)
            .ok_or(LoadError::BadAddress)?;
        if let Some(from) = &ask.from {
            ctx = from
                .context(Destination::Navigation)
                .ok_or(LoadError::BadAddress)?;
            // What it asks of what is in it, it asks of nothing that takes its place.
            ctx.embedder_policy = px_websec::coop::Coep::UnsafeNone;
        }
        if let Some(frame) = &ask.frame {
            // Whoever sends it somewhere, what may be in it is for the document it is in to
            // say, and for those around that.
            let around = frame.of.context(Destination::Iframe);
            let around = around.ok_or(LoadError::BadAddress)?;
            ctx.destination = Destination::Iframe;
            ctx.top_level = around.top_level;
            ctx.document = around.document;
            ctx.embedder_policy = around.embedder_policy;
            ctx.frame_csp = Some(around.csp);
            ctx.iframe_sandbox.clone_from(&frame.sandbox);
            ctx.outer_sandbox = frame.of.facts.as_ref().and_then(|f| f.sandbox);
            ctx.request_referrer_policy = frame.referrer_policy;
        }
        ctx.request_referrer_policy = ask.refers.or(ctx.request_referrer_policy);
        match &ask.from {
            Some(_) => {
                (ctx.form, ctx.acted) = (ask.form, ask.acted);
                ctx.named.clone_from(&ask.named);
                ctx.saves = ask.saves;
            }
            None => {
                ctx.by_user = true;
                ctx.document_referrer_policy = Some(ReferrerPolicy::NoReferrer);
            }
        }
        // Whatever the site, it is asked as a page of its own is.
        ctx.credentials = CredentialsMode::Include;
        if let Some(post) = &ask.post {
            ctx.method = "POST".to_string();
            ctx.body.clone_from(&post.body);
            ctx.headers.push(px_websec::cors::Header::new(
                "Content-Type",
                &post.content_type,
            ));
        }
        ctx.taker.clone_from(&ask.taker);
        let within = ask.frame.as_ref().map(Frame::within).unwrap_or_default();
        ctx.page = ask.coming.clone().map(|by| {
            let within = within.clone();
            Arc::new(Begins { by, within }) as Arc<dyn live::Page>
        });
        if ask.anew {
            ctx.cache = CacheMode::NoCache;
        }
        let mut out = self.fetcher.fetch(&ctx, url);
        let Some(resp) = out.response.take() else {
            return Err(failure(out));
        };
        let body = resp.embedder_body().to_vec();
        let page = document(resp, body, out.document.take(), within);
        self.document = Some(Arc::clone(&page.source));
        Ok(Document {
            taken: out.taken,
            asks: out.asks,
            ..page
        })
    }

    /// Go on as the document `source`, which was not fetched by itself
    /// ([`Frame::written`]).
    pub fn stand_in(&mut self, source: &Arc<Source>) {
        self.document = Some(Arc::clone(source));
    }

    /// The document's Content-Security-Policy, one enforced policy to a line, for what
    /// the document has in itself and no request is made for. `None` when there is no
    /// document whose policy that could be.
    #[must_use]
    pub fn policy(&self) -> Option<String> {
        use px_websec::csp::Disposition;
        let facts = self.document.as_ref()?.facts.as_ref()?;
        let enforced = facts.csp.policies().iter();
        let enforced = enforced.filter(|p| p.disposition() == Disposition::Enforce);
        Some(
            enforced
                .map(|p| p.serialize().replace(['\r', '\n'], " "))
                .collect::<Vec<_>>()
                .join("\n"),
        )
    }

    /// The addresses of the page and of the document, when that has cookies: one in a
    /// sandbox that takes its origin away has none.
    fn cookie_url(&self) -> Option<(WUrl, WUrl)> {
        let doc = self.document.as_ref()?;
        let sandbox = doc.facts.as_ref()?.sandbox;
        if sandbox.is_some_and(|s| s.forces_opaque_origin()) {
            return None;
        }
        Some((WUrl::parse(doc.top())?, WUrl::parse(&doc.url)?))
    }

    /// Which connections something that the document needs goes over, and whether they take
    /// many requests at once ([`SecureFetcher::lane`]).
    #[must_use]
    pub fn lane(&self, href: &str) -> Option<(PartitionKey, bool)> {
        let doc = self.document.as_ref()?;
        let url = WUrl::parse(&resolve(&doc.url, href)?)?;
        self.fetcher.lane(&WUrl::parse(doc.top())?, &url)
    }

    /// The cookies a script of the document may see.
    #[must_use]
    pub fn script_cookies(&self) -> String {
        let url = self.cookie_url();
        url.map_or_else(String::new, |(top, own)| {
            self.fetcher.script_cookies(&top, &own)
        })
    }

    /// Set a cookie as a script of the document does.
    pub fn set_script_cookie(&self, text: &str) {
        if let Some((top, own)) = self.cookie_url() {
            self.fetcher.set_script_cookie(&top, &own, text);
        }
    }

    /// Fetch a script for the current document (HTML, "fetch a classic script" and "fetch
    /// a single module script").
    ///
    /// It runs the path of every subresource, `script-src` with the element's nonce and
    /// `integrity` included. A script of another origin may be run and not read, but it is
    /// read by the process that runs it, so what is plainly no script (a page, some data)
    /// is not handed to it. A module of another origin has to be shared by it.
    pub fn script(&self, ask: &ScriptAsk<'_>) -> Result<FetchedScript, LoadError> {
        let doc = self.document.as_ref().ok_or(LoadError::BadAddress)?;
        let target = resolve(&doc.url, ask.src).ok_or(LoadError::BadAddress)?;
        let destination = match ask.read_as {
            ScriptAs::Json => Destination::Fetch,
            ScriptAs::Worker => Destination::Worker,
            _ => Destination::Script,
        };
        let mut ctx = doc.context(destination).ok_or(LoadError::BadAddress)?;
        ctx.nonce = ask.nonce.map(str::to_string);
        ctx.parser_inserted = ask.parsed;
        ctx.integrity = (!ask.integrity.is_empty()).then(|| ask.integrity.to_string());
        let module = matches!(ask.read_as, ScriptAs::Module | ScriptAs::Json);
        if ask.read_as == ScriptAs::Worker {
            ctx.mode = RequestMode::SameOrigin;
        }
        let how = As {
            refers: ask.refers,
            cors: ask.cors.or(module.then_some(false)),
        };
        how.say(&mut ctx);
        let mut out = self.fetcher.fetch(&ctx, &target);
        let Some(resp) = out.response.take() else {
            return Err(failure(out));
        };
        if !(200..300).contains(&resp.embedder_status()) {
            return Err(LoadError::NoResponse);
        }
        let same = WUrl::parse(&doc.url)
            .is_some_and(|d| WOrigin::from_url(&d) == WOrigin::from_url(&resp.url));
        let body = resp.embedder_body();
        let headers = resp.embedder_headers();
        let fits = match ask.read_as {
            ScriptAs::Classic => may_be_script(headers, body, same || ask.cors.is_some()),
            ScriptAs::Module => is_script_type(&type_of(headers)),
            ScriptAs::Worker => same && is_script_type(&type_of(headers)),
            ScriptAs::Json => is_json_type(&type_of(headers)),
        };
        if body.len() > MAX_SCRIPT_BYTES || !fits {
            return Err(LoadError::NoResponse);
        }
        Ok(FetchedScript {
            url: resp.url.serialize(true),
            own: same || how.cors.is_some(),
            body: body.to_vec(),
        })
    }

    /// Fetch what a script of the document asks for (Fetch, `fetch()` and
    /// `XMLHttpRequest`).
    ///
    /// The document's origin and policies are those that the network knows, whatever the
    /// process that asks says of itself, and so is what it is told: an answer that another
    /// site does not share is not handed over, not even its length.
    pub fn fetch(&self, ask: &ScriptFetch<'_>, cancel: &Cancel) -> Result<Fetched, LoadError> {
        let doc = self.document.as_ref().ok_or(LoadError::BadAddress)?;
        // One in a sandbox is of no site, and asks everybody as a stranger.
        let ctx = doc.facts.is_some().then(|| doc.context(Destination::Fetch));
        let mut ctx = ctx.flatten().ok_or(LoadError::BadAddress)?;
        ctx.request_referrer_policy = ask.referrer_policy;
        match &ask.referrer {
            Referrer::Document => {}
            Referrer::Nobody => ctx.request_referrer_policy = Some(ReferrerPolicy::NoReferrer),
            Referrer::Address(a) => ctx.referrer = WUrl::parse(a),
        }
        ctx.mode = match ask.mode {
            RequestMode::Navigate => return Err(LoadError::BadAddress),
            mode => mode,
        };
        ctx.credentials = ask.credentials;
        ctx.method = ask.method.to_string();
        ctx.headers.clone_from(&ask.headers);
        ctx.body = ask.body.to_vec();
        ctx.use_cors_preflight = ask.watched;
        ctx.cache = ask.cache;
        ctx.redirect = ask.redirect;
        ctx.integrity = (!ask.integrity.is_empty()).then(|| ask.integrity.to_string());
        ctx.cancel = Some(cancel.clone());
        ctx.live.clone_from(&ask.live);
        let quiet = |h: &px_websec::cors::Header| {
            px_websec::cors::is_safelisted_request_header(&h.name, &h.value)
        };
        let plain = px_websec::cors::is_safelisted_method(&ask.method.to_ascii_uppercase());
        if ctx.mode == RequestMode::NoCors
            && !(plain && ctx.headers.iter().all(quiet) && ask.redirect == RedirectMode::Follow)
        {
            // Nobody but a script that has got out of its place says the first, and what
            // the last would tell is not for one that is to learn nothing.
            return Err(LoadError::BadAddress);
        }
        let mut out = self.fetcher.fetch(&ctx, ask.url);
        if out.elsewhere {
            return Ok(Fetched {
                seen: Seen::Elsewhere,
                url: ask.url.to_owned(),
                ..Fetched::nothing()
            });
        }
        let redirected = out.urls.len() > 1;
        let Some(resp) = out.response.take() else {
            return Err(failure(out));
        };
        let seen = match resp.tainting {
            Tainting::Basic => Seen::Own,
            Tainting::Cors => Seen::Shared,
            Tainting::Opaque => return Ok(Fetched::nothing()),
        };
        Ok(Fetched {
            seen,
            status: resp.status,
            url: resp.url.serialize(true),
            redirected,
            body: resp.script_body().unwrap_or_default().to_vec(),
            headers: resp.headers,
            went: out.taken,
        })
    }

    /// Talk with the server at `url`, a `ws` or `wss` address, about one of `protocols`:
    /// what `mouth` has is sent, and what comes goes to `ear`, from the beginning until one
    /// of them is done. The document's policy decides, as for anything it asks for.
    pub fn talk(
        &self,
        url: &str,
        protocols: &str,
        mouth: &Arc<Mouth>,
        ear: Arc<dyn Live>,
        cancel: &Cancel,
    ) -> Result<(), LoadError> {
        let doc = self.document.as_ref().ok_or(LoadError::BadAddress)?;
        let ctx = doc
            .facts
            .is_some()
            .then(|| doc.context(Destination::WebSocket));
        let mut ctx = ctx.flatten().ok_or(LoadError::BadAddress)?;
        let url = match (url.strip_prefix("ws://"), url.strip_prefix("wss://")) {
            (Some(rest), _) => format!("http://{rest}"),
            (_, Some(rest)) => format!("https://{rest}"),
            _ => return Err(LoadError::BadAddress),
        };
        ctx.request_referrer_policy = Some(ReferrerPolicy::NoReferrer);
        ctx.credentials = CredentialsMode::Include;
        ctx.redirect = RedirectMode::Error;
        ctx.cancel = Some(cancel.clone());
        ctx.live = Some(ear);
        ctx.talk = Some((Arc::clone(mouth), protocols.to_owned()));
        let out = self.fetcher.fetch(&ctx, &url);
        if out.taken { Ok(()) } else { Err(failure(out)) }
    }

    /// The document's base URL when its first `<base href>` says `href` (HTML
    /// "set the frozen base URL"): `href` against the document's own URL, or
    /// that URL when the result is not an http(s) address or the document's
    /// `base-uri` policy refuses it. `None` when there is no document.
    #[must_use]
    pub fn document_base(&self, href: &str) -> Option<String> {
        let doc = self.document.as_ref()?;
        let allowed = |url: &String| {
            let (Some(facts), Some(cu)) = (&doc.facts, px_websec::csp::CspUrl::parse(url)) else {
                return false;
            };
            let me = crate::secure::csp_origin_of(&facts.origin);
            !facts.csp.check_base_uri(&cu, &me).is_blocked()
        };
        Some(
            resolve(&doc.url, href)
                .filter(allowed)
                .unwrap_or_else(|| doc.url.clone()),
        )
    }

    /// Decode a `data:` subresource of the current document. Nothing is
    /// requested, so no referrer, cookie or partition is involved, but the
    /// document's CSP still decides: `img-src 'self'` refuses an inline picture
    /// exactly as it refuses one from another host.
    fn inline_resource(
        &self,
        destination: Destination,
        url: &str,
        max_body: usize,
    ) -> Result<DataUrl, LoadError> {
        let doc = self.document.as_ref().ok_or(LoadError::BadAddress)?;
        let ctx = doc.context(destination).ok_or(LoadError::BadAddress)?;
        if let Some(directive) = self.fetcher.data_url_blocked_by(&ctx) {
            return Err(LoadError::Blocked {
                point: directive.to_string(),
                detail: format!("blocked by {directive}"),
                kind: "content security",
            });
        }
        data_url::decode(url, max_body).ok_or(LoadError::BadAddress)
    }

    /// Fetch a stylesheet for the current document. `href` is resolved against
    /// the document's URL. The request carries the document's CSP and
    /// referrer policy; the body has at most
    /// [`MAX_STYLESHEET_BYTES`]. A `data:` sheet must say `text/css`, and so must one
    /// from another origin if it says anything: whoever reads the result may not be
    /// trusted with another site's page.
    pub fn stylesheet(&self, href: &str) -> Result<FetchedSheet, LoadError> {
        self.stylesheet_as(href, As::default())
    }

    /// The same with what the link says of it.
    pub fn stylesheet_as(&self, href: &str, how: As) -> Result<FetchedSheet, LoadError> {
        if data_url::is_data_url(href) {
            let d = self.inline_resource(Destination::Style, href, MAX_STYLESHEET_BYTES)?;
            if d.essence != "text/css" {
                return Err(LoadError::NoResponse);
            }
            return Ok(FetchedSheet {
                url: href.to_owned(),
                own: true,
                body: d.body,
            });
        }
        let doc = self.document.as_ref().ok_or(LoadError::BadAddress)?;
        let target = resolve(&doc.url, href).ok_or(LoadError::BadAddress)?;
        let ctx = doc.context(Destination::Style);
        let mut ctx = ctx.ok_or(LoadError::BadAddress)?;
        how.say(&mut ctx);
        let mut out = self.fetcher.fetch(&ctx, &target);
        let Some(resp) = out.response.take() else {
            return Err(failure(out));
        };
        if !(200..300).contains(&resp.embedder_status()) {
            return Err(LoadError::NoResponse);
        }
        let same = WUrl::parse(&doc.url)
            .is_some_and(|d| WOrigin::from_url(&d) == WOrigin::from_url(&resp.url));
        if !same && !says_css(resp.embedder_headers()) {
            return Err(LoadError::NoResponse);
        }
        let body = resp.embedder_body();
        if body.len() > MAX_STYLESHEET_BYTES {
            return Err(LoadError::NoResponse);
        }
        Ok(FetchedSheet {
            url: resp.url.serialize(true),
            // A document in a sandbox is of no origin, wherever it came from.
            own: same && doc.origin().is_some() || resp.tainting == Tainting::Cors,
            body: body.to_vec(),
        })
    }

    /// Fetch a web font for the current document (`@font-face` `src: url()`).
    /// `src` is resolved against the document's URL.
    ///
    /// A font load is a **CORS-mode** request (CSS Fonts 4 section 4.3, Fetch's
    /// `font` destination): a cross-origin font is used only if the server
    /// answers with an `Access-Control-Allow-Origin` that admits this document,
    /// and the credentials mode is `same-origin`. It otherwise runs the same
    /// secure path as every subresource: the partitioned client state, HSTS,
    /// the document's CSP (`font-src`), mixed-content blocking, referrer policy
    /// and the redirect rules. Only a 2xx body of at most [`MAX_FONT_BYTES`] is
    /// returned.
    ///
    /// A `data:` font is decoded in place, under the same `font-src` and size cap.
    pub fn font(&self, src: &str) -> Result<FetchedFont, LoadError> {
        if data_url::is_data_url(src) {
            let d = self.inline_resource(Destination::Font, src, MAX_FONT_BYTES)?;
            if d.body.is_empty() {
                return Err(LoadError::NoResponse);
            }
            return Ok(FetchedFont {
                url: "data:".to_string(),
                body: d.body,
            });
        }
        let doc = self.document.as_ref().ok_or(LoadError::BadAddress)?;
        let target = resolve(&doc.url, src).ok_or(LoadError::BadAddress)?;
        let mut ctx = doc
            .context(Destination::Font)
            .ok_or(LoadError::BadAddress)?;
        ctx.mode = RequestMode::Cors;
        ctx.credentials = CredentialsMode::SameOrigin;
        let mut out = self.fetcher.fetch(&ctx, &target);
        let Some(resp) = out.response.take() else {
            return Err(failure(out));
        };
        if !(200..300).contains(&resp.embedder_status()) {
            return Err(LoadError::NoResponse);
        }
        let body = resp.embedder_body();
        if body.is_empty() || body.len() > MAX_FONT_BYTES {
            return Err(LoadError::NoResponse);
        }
        Ok(FetchedFont {
            url: resp.url.serialize(true),
            body: body.to_vec(),
        })
    }

    /// Fetch an image for the current document (`<img>`, `<source>`,
    /// `background-image`). `src` is resolved against the document's URL and the
    /// request is a [`Destination::Image`] one, so it runs the same secure path
    /// as every other subresource: the partitioned client state, HSTS, the
    /// document's CSP (`img-src`), mixed-content blocking (an `http:` image on
    /// an `https:` page is upgraded or refused by the fetcher), the document's
    /// referrer policy, and the redirect rules.
    ///
    /// A body is returned only when it is a picture: at most [`MAX_IMAGE_BYTES`] that start with
    /// a signature [`sniff_image`] knows. What the server calls it counts only where that is short
    /// enough to be something else, and SVG is markup. Shops keep pictures where everything is
    /// `binary/octet-stream`, and show one that says "no picture" with a status of 404.
    /// Anything else (HTML, JSON, an unknown signature) is refused with
    /// [`LoadError::NoResponse`], so nothing of another site's pages comes this way.
    ///
    /// A `data:` picture is decoded in place, under the same `img-src` and size
    /// cap, by [`inline_image`].
    pub fn image(&self, src: &str) -> Result<FetchedImage, LoadError> {
        self.image_as(src, As::default())
    }

    /// The same with what the element says of it.
    pub fn image_as(&self, src: &str, how: As) -> Result<FetchedImage, LoadError> {
        if data_url::is_data_url(src) {
            let d = self.inline_resource(Destination::Image, src, MAX_IMAGE_BYTES)?;
            return checked_inline_image(d).ok_or(LoadError::NoResponse);
        }
        let doc = self.document.as_ref().ok_or(LoadError::BadAddress)?;
        let target = resolve(&doc.url, src).ok_or(LoadError::BadAddress)?;
        let ctx = doc.context(Destination::Image);
        let mut ctx = ctx.ok_or(LoadError::BadAddress)?;
        how.say(&mut ctx);
        let mut out = self.fetcher.fetch(&ctx, &target);
        let Some(resp) = out.response.take() else {
            return Err(failure(out));
        };
        let body = resp.embedder_body();
        if body.len() > MAX_IMAGE_BYTES {
            return Err(LoadError::NoResponse);
        }
        let Some(kind) = sniff_image(body) else {
            return Err(LoadError::NoResponse);
        };
        // These begin as nothing else does. The others are taken where the server says so, or
        // says nothing.
        let is_sure = matches!(
            kind,
            ImageKind::Png | ImageKind::Gif | ImageKind::Jpeg | ImageKind::Webp
        );
        let said = type_of(&resp.headers);
        let says_so = said.starts_with("image/")
            || matches!(
                said.as_str(),
                "" | "application/octet-stream" | "binary/octet-stream"
            );
        if !is_sure && !says_so {
            return Err(LoadError::NoResponse);
        }
        let own = doc
            .origin()
            .is_some_and(|o| o == WOrigin::from_url(&resp.url).serialize());
        let own = own || resp.tainting == Tainting::Cors;
        Ok(FetchedImage {
            url: resp.url.serialize(true),
            own,
            kind,
            body: body.to_vec(),
        })
    }
}

/// The picture in a `data:` URL, for a page that has no document policy to ask (a
/// local file, a built-in page). A web page's go through [`Loader::image`],
/// which asks its Content-Security-Policy first.
#[must_use]
pub fn inline_image(url: &str) -> Option<FetchedImage> {
    checked_inline_image(data_url::decode(url, MAX_IMAGE_BYTES)?)
}

/// The bytes decide what a raster picture is, whatever type the address claims.
/// SVG is markup and has no signature to go by, so it is taken only when the
/// address says `image/svg+xml`, as MIME Sniffing requires.
fn checked_inline_image(d: DataUrl) -> Option<FetchedImage> {
    let kind = sniff_image(&d.body)?;
    if kind == ImageKind::Svg && d.essence != "image/svg+xml" {
        return None;
    }
    Some(FetchedImage {
        url: "data:".to_string(),
        own: true,
        kind,
        body: d.body,
    })
}

/// The `Content-Type` that counts (Fetch, "extract a MIME type"): the last that is one, with
/// the character set of the one before it where the two are the same but for that. Some
/// servers and what stands before them each say it.
pub(crate) fn last_type<'a>(values: impl Iterator<Item = Cow<'a, str>>) -> Option<String> {
    let mut all = Vec::new();
    for value in values {
        all.extend(value.split(',').map(|v| v.trim().to_owned()));
    }
    let kind = |t: &str| {
        t.split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase()
    };
    let mut found: Option<&String> = None;
    for t in &all {
        let k = kind(t);
        if !k.contains('/') || k == "*/*" {
            continue;
        }
        let same = found.is_some_and(|f| kind(f) == k);
        let has_set = t.to_ascii_lowercase().contains("charset");
        if !same || has_set {
            found = Some(t);
        }
    }
    found.or(all.first()).cloned()
}

fn said_type(headers: &[px_websec::cors::Header]) -> Option<String> {
    let all = headers.iter();
    let all = all.filter(|h| h.name.eq_ignore_ascii_case("content-type"));
    last_type(all.map(|h| String::from_utf8_lossy(&h.value)))
}

/// The type an answer says it is of, without what follows it.
fn type_of(headers: &[px_websec::cors::Header]) -> String {
    let said = said_type(headers).unwrap_or_default().to_ascii_lowercase();
    said.split(';').next().unwrap_or("").trim().to_owned()
}

fn is_script_type(kind: &str) -> bool {
    kind.ends_with("javascript")
        || kind.ends_with("ecmascript")
        || kind.ends_with("jscript")
        || kind.ends_with("livescript")
        || kind.starts_with("text/javascript1.")
}

fn is_json_type(kind: &str) -> bool {
    kind.ends_with("+json") || matches!(kind, "application/json" | "text/json")
}

/// Whether an answer may be run: never a picture, a sound, a film or a table (Fetch,
/// "should response to request be blocked due to its MIME type"), nothing but a script
/// where the server says to take it at its word (`nosniff`), and from another site
/// (`open` says it is not) nothing that is a page or data.
fn may_be_script(headers: &[px_websec::cors::Header], body: &[u8], open: bool) -> bool {
    let said = |name: &str| {
        let found = headers.iter().find(|h| h.name.eq_ignore_ascii_case(name));
        found.map(|h| {
            String::from_utf8_lossy(&h.value)
                .trim()
                .to_ascii_lowercase()
        })
    };
    let kind = type_of(headers);
    let kind = kind.as_str();
    let family = kind.split('/').next().unwrap_or("");
    if matches!(family, "image" | "audio" | "video") || kind == "text/csv" {
        return false;
    }
    let is_script = is_script_type(kind);
    if said("x-content-type-options").is_some_and(|v| v.starts_with("nosniff")) && !is_script {
        return false;
    }
    if open || is_script {
        return true;
    }
    // Many are called pages or data by who serves them, so what begins as neither is run, as
    // elsewhere.
    let data = kind == "text/html" || kind.ends_with("json") || kind.ends_with("xml");
    let body = body.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(body);
    let body = body.trim_ascii_start();
    match body.first() {
        Some(b'<') => false,
        _ if !data => true,
        None | Some(b'{' | b'[' | b'"' | b')' | b'-' | b'0'..=b'9') => false,
        // What data begins with so that it does not run.
        _ => ![&b"for"[..], b"while", b"true", b"false", b"null"]
            .iter()
            .any(|w| body.starts_with(w)),
    }
}

/// Whether an answer calls itself a stylesheet, or nothing at all.
fn says_css(headers: &[px_websec::cors::Header]) -> bool {
    matches!(type_of(headers).as_str(), "" | "text/css")
}

// -- typed addresses ---------------------------------------------------------

/// An absolute http(s) URL from user-typed text: adds `https://` to a bare
/// host. `None` if the result is not a fetchable address.
#[must_use]
pub fn address_from_text(text: &str) -> Option<String> {
    let t = text.trim();
    let full = if starts_with_scheme(t) {
        t.to_string()
    } else {
        format!("https://{t}")
    };
    let u = WUrl::parse(&full)?;
    if !matches!(u.scheme(), "http" | "https") || u.has_credentials() {
        return None;
    }
    Some(u.serialize(false))
}

#[cfg(test)]
mod tests {
    use super::*;

    const B: &str = "https://example.com/a/b/c.html?x=1";

    #[test]
    fn references_resolve() {
        let r = |x: &str| resolve(B, x);
        assert_eq!(r("d.css").as_deref(), Some("https://example.com/a/b/d.css"));
        assert_eq!(
            r("../d.css").as_deref(),
            Some("https://example.com/a/d.css")
        );
        assert_eq!(
            r("../../../d.css").as_deref(),
            Some("https://example.com/d.css")
        );
        assert_eq!(r("/d.css").as_deref(), Some("https://example.com/d.css"));
        assert_eq!(r("//other.org/x").as_deref(), Some("https://other.org/x"));
        assert_eq!(
            r("http://other.org/x").as_deref(),
            Some("http://other.org/x")
        );
        assert_eq!(
            r("?y=2").as_deref(),
            Some("https://example.com/a/b/c.html?y=2")
        );
        assert_eq!(
            r("#top").as_deref(),
            Some("https://example.com/a/b/c.html?x=1#top")
        );
        assert_eq!(r("./").as_deref(), Some("https://example.com/a/b/"));
        assert_eq!(
            r("d e.css").as_deref(),
            Some("https://example.com/a/b/d%20e.css")
        );
        assert_eq!(r("javascript:alert(1)"), None);
        assert_eq!(r("mailto:a@b.c"), None);
        assert_eq!(r("data:text/css,a{}"), None);
    }

    #[test]
    fn typed_addresses() {
        assert_eq!(
            address_from_text("example.com").as_deref(),
            Some("https://example.com/")
        );
        assert_eq!(
            address_from_text(" http://example.org/x ").as_deref(),
            Some("http://example.org/x")
        );
        assert_eq!(address_from_text("ftp://example.org/x"), None);
        assert_eq!(address_from_text("https://u:p@example.org/"), None);
    }

    fn typed(values: &[&str]) -> Vec<px_websec::cors::Header> {
        let one = |v: &&str| px_websec::cors::Header {
            name: "Content-Type".into(),
            value: v.as_bytes().to_vec(),
        };
        values.iter().map(one).collect()
    }

    #[test]
    fn the_last_type_that_is_one_counts() {
        for (said, meant) in [
            (&["text/plain", "Text/HTML"][..], Some("Text/HTML")),
            (
                &["text/html;charset=x", "text/html"],
                Some("text/html;charset=x"),
            ),
            (
                &["text/html;charset=x", "text/html;charset=y"],
                Some("text/html;charset=y"),
            ),
            (&["text/html", "*/*", "utf-8"], Some("text/html")),
            (&["text/css, text/html"], Some("text/html")),
            (&["utf-8"], Some("utf-8")),
            (&[], None),
        ] {
            assert_eq!(said_type(&typed(said)).as_deref(), meant, "{said:?}");
        }
    }

    #[test]
    fn a_script_of_another_site_may_be_called_anything_but_not_be_a_page_or_data() {
        for (kind, body, runs) in [
            ("text/javascript", "<", true),
            ("text/html", "/**/shop({\"a\":1})", true),
            ("application/json", " jsonp_1([1])", true),
            ("application/json", "{\"a\":1}", false),
            ("application/json", "[1]", false),
            ("application/json", "\u{feff}\"x\"", false),
            ("application/json", "for(;;);{\"a\":1}", false),
            ("application/json", ")]}'\n[1]", false),
            ("text/html", "\n<!doctype html>", false),
            ("text/html", "", false),
            ("text/plain", "<p>", false),
            ("text/plain", "var a", true),
            ("image/png", "var a", false),
            ("", "var a", true),
        ] {
            let said = may_be_script(&typed(&[kind]), body.as_bytes(), false);
            assert_eq!(said, runs, "{kind} {body}");
        }
    }

    #[test]
    fn image_signatures_are_sniffed_and_everything_else_is_not() {
        let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0];
        assert_eq!(sniff_image(&png), Some(ImageKind::Png));
        assert_eq!(sniff_image(b"GIF89a\x01\x00"), Some(ImageKind::Gif));
        assert_eq!(sniff_image(b"GIF87a"), Some(ImageKind::Gif));
        assert_eq!(
            sniff_image(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some(ImageKind::Jpeg)
        );
        assert_eq!(sniff_image(b"BM\x00\x00"), Some(ImageKind::Bmp));
        assert_eq!(sniff_image(&[0, 0, 1, 0, 1, 0]), Some(ImageKind::Ico));
        assert_eq!(
            sniff_image(b"RIFF\x00\x00\x00\x00WEBPVP8 "),
            Some(ImageKind::Webp)
        );
        // SVG is recognised by its text, after a declaration or comments too.
        for svg in [
            &b"<svg xmlns='http://www.w3.org/2000/svg'/>"[..],
            b"<?xml version='1.0'?><svg/>",
            b"\xEF\xBB\xBF  \n<!-- c --><svg/>",
        ] {
            assert_eq!(sniff_image(svg), Some(ImageKind::Svg), "{svg:?}");
        }
        // Documents, scripts, truncations and the empty body are not pictures.
        for not in [
            &b"<html>"[..],
            b"<!DOCTYPE html><html><body><svg></svg></body></html>",
            b"<html><svg/></html>",
            b"<p>no svg element here</p>",
            b"GIF8",
            b"\x89PNG",
            b"RIFF\x00\x00\x00\x00WAVEfmt ",
            b"",
        ] {
            assert_eq!(sniff_image(not), None, "{not:?}");
        }
    }

    #[test]
    fn lists_parse() {
        assert!(WebSession::new().is_ok());
    }
}
