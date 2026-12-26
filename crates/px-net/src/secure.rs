//! The fetch path with the web security model wired in (Phase 12).
//!
//! [`SecureFetcher::fetch`] is the one place where a request and its response
//! are *decided*: same-origin, CORS, mixed content, CSP, referrer, CORP/COEP,
//! SRI, framing, redirects. Every decision is made by calling `px-websec`;
//! nothing here re-derives a policy. `px-websec` supplies verdicts as pure
//! functions, and this module is what makes them reachable ("a check that
//! exists but is not reached is not a check").
//!
//! # What the caller supplies, and what it cannot
//!
//! [`FetchContext`] is **data from the caller**: the initiator's origin, the
//! top-level origin, the destination, the CSP of the requesting document and
//! so on. None of it is ever read from the response. In production the caller
//! is the content process's network client, and the broker fills the
//! identity-bearing fields from the connection (CLAUDE.md: authority comes
//! from the channel, never from the message); this module treats the context
//! as already authenticated and is not a way to authenticate it.
//!
//! # Order of enforcement
//!
//! For every hop (the first request and each redirect target) the request side
//! runs in this order, and any step may end the fetch:
//!
//! ```text
//!  0  syntax      scheme is http(s); author method/headers not forbidden
//!  1  HSTS        preload upgrade  http -> https           (this module)
//!  2  CSP         upgrade-insecure-requests upgrade        (csp)
//!  3  mixed       check_request: Allow | Upgrade | Block   (mixed)
//!  4  CSP         block-all-mixed-content                  (csp)
//!  5  CSP         check_request on the destination's directive;
//!                 report-only policies are recorded, never block
//!    trackers    what is there to follow the reader is not asked for (ADR 058)
//!  6  CORS        taint(): basic | cors | opaque, or deny  (cors)
//!  7  CORS        classify(); preflight (cache keyed by partition) if needed
//!  8  headers     Origin, Referer (referrer; to another site no more than the
//!                 origin), Cookie (SameSite via
//!                 cross_site_for_cookies)
//!  9  transport   one request, never following a redirect, to nowhere nearer to the
//!                 reader than the document came from (ADR 061)
//! ```
//!
//! HSTS runs before the mixed-content check on purpose: a host that must be
//! reached over https is upgraded to https, and an upgraded request is then
//! not mixed content. Running it after would block a request that is about to
//! become secure, and would let the *blocking* decision depend on whether the
//! host happened to be preloaded. Both orders are fail-safe (nothing plaintext
//! leaves for a preloaded host either way: the transport is also handed the
//! preload list); this one is the one browsers observably implement.
//! `tests/secure_fetch.rs` pins it.
//!
//! The response side then runs, on the *final* response only (a redirect
//! response is checked for CORS and then followed):
//!
//! ```text
//!  r0 mixed       check_response on the final URL
//!  r1 CORS        validate_response (tainting == cors)
//!  r2 CORP/COEP   coep_check_response (opaque) / corp_check (subframe)
//!  r3 SRI         parse + verify the body (fail closed on parse error)
//!  r4 framing     X-Frame-Options and csp frame-ancestors, combined
//!  r5 filter      filter_response: basic / cors / opaque, Expose-Headers
//! ```
//!
//! # Redirects
//!
//! `redirect::Chain` still owns following: hop cap, loop detection, the
//! https-to-http refusal and `Location` resolution. This module runs steps
//! 0 to 9 again for every hop, applies the Fetch rules for the *origin-tainted*
//! flag (a cross-origin redirect from a cross-origin response makes later hops
//! carry `Origin: null`), drops `Authorization` on a cross-origin hop, and
//! turns `POST` into `GET` where Fetch says so.
//!
//! # Fail closed
//!
//! Anything that cannot be completed denies: an unparsable URL, a header value
//! that is not UTF-8, a CSP header that does not parse (the document gets
//! `Policy::deny_all` from `PolicySet::from_headers_fail_closed`), an SRI
//! attribute over its bounds, a transport error. A denied fetch has no
//! [`FetchOutcome::response`].

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use px_websec::cors::{self, CredentialsMode, RequestMode, Tainting};
use px_websec::csp::{self, CspUrl, PolicySet};
use px_websec::origin::{self as wsorigin, Host, Origin as WOrigin, Url as WUrl};
use px_websec::referrer::{self, ReferrerPolicy};
use px_websec::{coop, frame, mixed, sri};

use crate::alias::{self, Aliases, Behind};
use crate::cache::{Cache, CacheMode, Found, Manner};
use crate::coding;
use crate::cookie::{Asker, Cookie, Jar};
use crate::doors::{Asks, Doors};
use crate::fetch::{FetchError, RequestSpec, Response};
use crate::hsts::PreloadList;
use crate::partition::{Origin as NetOrigin, PartitionKey};
use crate::place::Place;
use crate::psl::PublicSuffixList;
use crate::redirect::{Chain, RefusedRedirect};
use px_block::filter::ResourceType;
use px_block::known::Known;

use crate::http1::ResponseHead;
use crate::live::{self, Begun, Ear, Live};
use crate::save::{Take, Taker};
use crate::sock::{Knock, Mouth};
use crate::transport::{Cancel, Connections, Early};

/// Maximum bytes of `Referer`-bearing or otherwise caller-supplied header
/// value accepted by [`FetchContext::headers`]; larger is denied.
pub const MAX_AUTHOR_HEADER_BYTES: usize = 8 * 1024;

/// What the request is for: Fetch's *destination*, folded with the initiator
/// kind. It selects the mixed-content category and the CSP directive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    /// Top-level navigation. No mixed-content or CSP request check (neither
    /// applies to a top-level navigation); referrer and cookies do.
    Navigation,
    /// `<iframe>`/`<frame>` navigation: `frame-src`, framing checks.
    Iframe,
    /// `<script>`.
    Script,
    /// Stylesheet.
    Style,
    /// Image.
    Image,
    /// Web font.
    Font,
    /// `fetch()`/XHR.
    Fetch,
    /// `EventSource`.
    EventSource,
    /// `WebSocket`, whose address is an `http` or `https` one here.
    WebSocket,
    /// `sendBeacon`.
    Beacon,
    /// `<audio>`.
    Audio,
    /// `<video>`.
    Video,
    /// `<track>`.
    Track,
    /// `<object>`.
    Object,
    /// `<embed>`.
    Embed,
    /// Dedicated worker script.
    Worker,
    /// Shared worker script.
    SharedWorker,
    /// Service worker script.
    ServiceWorker,
    /// Web app manifest.
    Manifest,
    /// `<link rel=prefetch>`.
    Prefetch,
}

pub use px_websec::names::{ACCEPT_LANGUAGE, USER_AGENT};

impl Destination {
    /// The `Accept` header for a request without one of its own (Fetch, "fetch",
    /// step 12).
    #[must_use]
    pub fn accept(self) -> &'static str {
        match self {
            Destination::Navigation | Destination::Iframe | Destination::Prefetch => {
                "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8"
            }
            Destination::Image => "image/webp,image/png,image/svg+xml,image/*;q=0.8,*/*;q=0.5",
            Destination::Style => "text/css,*/*;q=0.1",
            _ => "*/*",
        }
    }
    /// Every destination, for exhaustive tests.
    pub const ALL: [Destination; 20] = [
        Destination::Navigation,
        Destination::Iframe,
        Destination::Script,
        Destination::Style,
        Destination::Image,
        Destination::Font,
        Destination::Fetch,
        Destination::EventSource,
        Destination::WebSocket,
        Destination::Beacon,
        Destination::Audio,
        Destination::Video,
        Destination::Track,
        Destination::Object,
        Destination::Embed,
        Destination::Worker,
        Destination::SharedWorker,
        Destination::ServiceWorker,
        Destination::Manifest,
        Destination::Prefetch,
    ];

    /// The CSP request kind, or `None` where CSP does not govern the request.
    pub fn csp_kind(self) -> Option<csp::RequestKind> {
        use csp::RequestKind as K;
        Some(match self {
            Self::Navigation => return None,
            Self::Iframe => K::Iframe,
            Self::Script => K::Script,
            Self::Style => K::Style,
            Self::Image => K::Image,
            Self::Font => K::Font,
            Self::Fetch => K::Fetch,
            Self::EventSource => K::EventSource,
            Self::WebSocket => K::WebSocket,
            Self::Beacon => K::Beacon,
            Self::Audio => K::Audio,
            Self::Video => K::Video,
            Self::Track => K::Track,
            Self::Object => K::Object,
            Self::Embed => K::Embed,
            Self::Worker => K::Worker,
            Self::SharedWorker => K::SharedWorker,
            Self::ServiceWorker => K::ServiceWorker,
            Self::Manifest => K::Manifest,
            Self::Prefetch => K::Prefetch,
        })
    }

    /// The mixed-content request kind, or `None` for a top-level navigation
    /// (MC2 leaves those to the UI).
    pub fn mixed_kind(self) -> Option<mixed::RequestKind> {
        use mixed::RequestKind as K;
        Some(match self {
            Self::Navigation => return None,
            Self::Iframe => K::Subframe,
            Self::Script => K::Script,
            Self::Style => K::Style,
            Self::Image => K::Image,
            Self::Font => K::Font,
            Self::Fetch | Self::EventSource => K::Fetch,
            Self::WebSocket => K::WebSocket,
            Self::Beacon => K::Beacon,
            Self::Audio => K::Audio,
            Self::Video => K::Video,
            Self::Track => K::Track,
            Self::Object | Self::Embed => K::Object,
            Self::Worker | Self::SharedWorker => K::Worker,
            Self::ServiceWorker => K::ServiceWorker,
            Self::Manifest => K::Manifest,
            Self::Prefetch => K::Prefetch,
        })
    }

    /// What the rules about trackers call it.
    fn block_type(self) -> ResourceType {
        match self {
            Self::Navigation => ResourceType::Document,
            Self::Iframe | Self::Object | Self::Embed => ResourceType::Subdocument,
            Self::Script | Self::Worker | Self::SharedWorker | Self::ServiceWorker => {
                ResourceType::Script
            }
            Self::Style => ResourceType::Stylesheet,
            Self::Image => ResourceType::Image,
            Self::Font => ResourceType::Font,
            Self::Fetch | Self::EventSource | Self::WebSocket => ResourceType::XmlHttpRequest,
            Self::Beacon => ResourceType::Ping,
            Self::Audio | Self::Video | Self::Track => ResourceType::Media,
            Self::Manifest | Self::Prefetch => ResourceType::Other,
        }
    }

    pub(crate) fn is_navigation(self) -> bool {
        matches!(self, Self::Navigation | Self::Iframe)
    }
}

/// Fetch's *redirect mode*.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RedirectMode {
    /// Go there.
    #[default]
    Follow,
    /// That is an error.
    Error,
    /// Stop, and say no more than that ([`FetchOutcome::elsewhere`]).
    Manual,
}

/// Everything the checks need, as data supplied by the caller. See the module
/// documentation for why none of it may come from a response.
#[derive(Debug, Clone)]
pub struct FetchContext {
    /// The requesting document's origin: the request's *origin* in Fetch
    /// terms, and what `Origin:` and CORS compare against.
    pub initiator: WOrigin,
    /// The top-level document's origin: the site-for-cookies, and the source
    /// of the partition key's top-level host.
    pub top_level: WOrigin,
    /// The requesting document's URL: the referrer source.
    pub document_url: WUrl,
    /// The requesting document and its ancestors, for mixed content,
    /// secure-context and framing checks.
    pub document: mixed::Context,
    /// What is being fetched.
    pub destination: Destination,
    /// Request mode.
    pub mode: RequestMode,
    /// Credentials mode.
    pub credentials: CredentialsMode,
    /// Method (normalised by the fetch).
    pub method: String,
    /// Author-supplied request headers (what script set).
    pub headers: Vec<cors::Header>,
    /// Request body.
    pub body: Vec<u8>,
    /// Fetch's use-CORS-preflight flag.
    pub use_cors_preflight: bool,
    /// The request's own referrer policy (`referrerpolicy` attribute).
    pub request_referrer_policy: Option<ReferrerPolicy>,
    /// The document's referrer policy.
    pub document_referrer_policy: Option<ReferrerPolicy>,
    /// The requesting document's CSP.
    pub csp: PolicySet,
    /// The requesting document's enforced COEP.
    pub embedder_policy: coop::Coep,
    /// Where the requesting document came from. It reaches nothing nearer to the reader
    /// (ADR 061), but by a link.
    pub place: Place,
    /// The `integrity` attribute, verbatim.
    pub integrity: Option<String>,
    /// The element's `nonce`.
    pub nonce: Option<String>,
    /// Whether the HTML parser created the element (`'strict-dynamic'`).
    pub parser_inserted: bool,
    /// For an `<iframe>`: its `sandbox` attribute.
    pub iframe_sandbox: Option<String>,
    /// For an `<iframe>`: the flags of the document it is in, which hold for it too.
    pub outer_sandbox: Option<csp::SandboxFlags>,
    /// For an `<iframe>` that another document than the one it is in sends somewhere: the
    /// policy of the one it is in, which says what may be in it.
    pub frame_csp: Option<PolicySet>,
    /// A navigation the person at the browser asked for, by address or by going back.
    /// It comes from no site.
    pub by_user: bool,
    /// A navigation that a page makes because of something the reader did in it.
    pub acted: bool,
    /// A navigation of a link that is for saving what is there (`download`), under this
    /// name if it is not empty. It goes for what is of the page's own origin only.
    pub named: Option<String>,
    /// The reader has said that it is to be saved, from wherever it is.
    pub saves: bool,
    /// A navigation that sends a form: the document's `form-action` decides where to,
    /// and its sandbox whether at all.
    pub form: bool,
    /// What to do when the answer is to look elsewhere (Fetch, "redirect mode").
    pub redirect: RedirectMode,
    /// Another address of the document's site that it says it comes from, in place of its
    /// own.
    pub referrer: Option<WUrl>,
    /// Whether this one is still wanted, where it can be given up by itself.
    pub cancel: Option<Cancel>,
    /// For a navigation: who may take the answer to save it.
    pub taker: Option<Arc<dyn Taker>>,
    /// Who reads an answer that goes on while it comes.
    pub live: Option<Arc<dyn Live>>,
    /// For a navigation: who shows a page while it comes.
    pub(crate) page: Option<Arc<dyn live::Page>>,
    /// For a `WebSocket`: what the page says on it, and what it would talk about.
    pub talk: Option<(Arc<Mouth>, String)>,
    /// Whether what the site was answered before will do.
    pub cache: CacheMode,
}

impl std::fmt::Debug for dyn Taker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Taker")
    }
}

impl FetchContext {
    /// The address that a `Referer` is made of. Another than the document's is one of the
    /// same origin, or it is not believed.
    fn referrer_url(&self) -> &WUrl {
        let own = WOrigin::from_url(&self.document_url);
        let said = self.referrer.as_ref();
        said.filter(|r| WOrigin::from_url(r).same_origin(&own))
            .unwrap_or(&self.document_url)
    }

    /// Whose `'self'` it is in the policy that says what may be fetched. The origin of the
    /// address, whatever a sandbox makes of the document's own.
    fn policy_origin(&self) -> px_websec::csp::Origin {
        let url = match self.destination {
            Destination::Iframe => &self.document.document.url,
            _ => &self.document_url,
        };
        csp_origin_of(&WOrigin::from_url(url))
    }

    /// Have the request made by a document that is in others, nearest first.
    #[must_use]
    pub fn inside(mut self, others: Vec<mixed::ContextNode>) -> Self {
        if let Some(top) = others.last() {
            self.top_level = WOrigin::from_url(&top.url);
        }
        self.document.ancestors = others;
        self
    }

    /// A top-level document at `document_url` making a `destination` request
    /// with the defaults a plain element load would have: `no-cors` for
    /// subresources, `cors` for `fetch()`, `navigate` for navigations;
    /// credentials `same-origin`; no CSP.
    ///
    /// `None` if the URL is not http(s).
    pub fn top_level_document(document_url: &str, destination: Destination) -> Option<Self> {
        let url = WUrl::parse(document_url)?;
        if !matches!(url.scheme(), "http" | "https") {
            return None;
        }
        let origin = WOrigin::from_url(&url);
        let node = mixed::ContextNode {
            url: url.clone(),
            origin: origin.clone(),
        };
        let place = Place::of_host(url.host().map(|h| h.serialize()).as_deref().unwrap_or(""));
        let mode = match destination {
            Destination::Navigation | Destination::Iframe => RequestMode::Navigate,
            Destination::Fetch
            | Destination::EventSource
            | Destination::WebSocket
            | Destination::Beacon => RequestMode::Cors,
            _ => RequestMode::NoCors,
        };
        Some(Self {
            initiator: origin.clone(),
            top_level: origin,
            document_url: url,
            document: mixed::Context {
                document: node,
                ancestors: Vec::new(),
            },
            destination,
            mode,
            credentials: CredentialsMode::SameOrigin,
            method: "GET".to_string(),
            headers: Vec::new(),
            body: Vec::new(),
            use_cors_preflight: false,
            request_referrer_policy: None,
            document_referrer_policy: None,
            csp: PolicySet::new(),
            embedder_policy: coop::Coep::UnsafeNone,
            place,
            integrity: None,
            nonce: None,
            parser_inserted: false,
            iframe_sandbox: None,
            outer_sandbox: None,
            frame_csp: None,
            by_user: false,
            acted: false,
            named: None,
            saves: false,
            form: false,
            redirect: RedirectMode::Follow,
            referrer: None,
            cancel: None,
            taker: None,
            live: None,
            page: None,
            talk: None,
            cache: CacheMode::Default,
        })
    }
}

/// What kind of decision refused (or flagged) the fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViolationKind {
    /// The request itself was malformed or forbidden (URL, scheme, method,
    /// header, no partition key).
    Request,
    /// Mixed content.
    MixedContent,
    /// CSP, enforced or report-only.
    Csp,
    /// The CORS check of the actual response (or a redirect response).
    Cors(cors::CorsError),
    /// The CORS preflight.
    Preflight(cors::CorsError),
    /// `Cross-Origin-Resource-Policy` / COEP.
    Corp,
    /// Subresource Integrity.
    Sri(sri::SriError),
    /// `X-Frame-Options`.
    FrameOptions,
    /// CSP `frame-ancestors`.
    FrameAncestors,
    /// A redirect that was refused.
    Redirect(RefusedRedirect),
    /// The response was not something the checks could evaluate.
    MalformedResponse,
    /// It is there to follow the reader (ADR 058).
    Tracker,
}

/// One refusal, or one report-only observation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    /// The px-websec enforcement point that produced the verdict (or the
    /// px-net step, for `Request`/`Redirect`).
    pub point: &'static str,
    /// What kind.
    pub kind: ViolationKind,
    /// `false` for a report-only observation: recorded, did not block.
    pub enforced: bool,
    /// The URL concerned, serialised without its fragment.
    pub url: String,
    /// Free text for the log.
    pub detail: String,
}

/// A response body that script may or may not read.
#[derive(Debug, Clone)]
pub struct ResponseView {
    /// The final URL.
    pub url: WUrl,
    /// Status as script sees it: 0 for an opaque response.
    pub status: u16,
    /// Headers as script sees them (Fetch response filtering applied).
    pub headers: Vec<cors::Header>,
    /// The tainting the response carries.
    pub tainting: Tainting,
    /// The method of the request it answers: the last one, after redirects.
    pub method: String,
    body: Vec<u8>,
    /// Status and headers as they came.
    answered: (u16, Vec<cors::Header>),
}

impl ResponseView {
    /// Whether the response is opaque.
    pub fn is_opaque(&self) -> bool {
        self.tainting == Tainting::Opaque
    }

    /// The body as script may read it: `None` when opaque.
    pub fn script_body(&self) -> Option<&[u8]> {
        if self.is_opaque() {
            None
        } else {
            Some(&self.body)
        }
    }

    /// The body as the embedder (image decoder, script executor, stylesheet
    /// parser) may use it. For an opaque response this is the only way to get
    /// the bytes, and it is not exposed to script.
    pub fn embedder_body(&self) -> &[u8] {
        &self.body
    }

    /// The status, for the embedder: an opaque response has one for nobody else.
    pub fn embedder_status(&self) -> u16 {
        self.answered.0
    }

    /// The headers, for the embedder, as [`ResponseView::embedder_status`].
    pub fn embedder_headers(&self) -> &[cors::Header] {
        &self.answered.1
    }
}

/// What a navigation response establishes for the new document.
#[derive(Debug, Clone)]
pub struct DocumentFacts {
    /// The new document's origin (sandbox applied).
    pub origin: WOrigin,
    /// Its CSP (fail-closed parse of the response headers).
    pub csp: PolicySet,
    /// Its `Referrer-Policy`.
    pub referrer_policy: Option<ReferrerPolicy>,
    /// Its COEP.
    pub embedder_policy: coop::EmbedderPolicy,
    /// Its COOP.
    pub opener_policy: coop::OpenerPolicy,
    /// The sandbox flags it runs under (iframe attribute and CSP `sandbox`).
    pub sandbox: Option<csp::SandboxFlags>,
    /// Where it came from.
    pub place: Place,
}

/// The result of a fetch.
#[derive(Debug)]
pub struct FetchOutcome {
    /// The response, if every check passed. `None` means denied (see
    /// `violations`) or failed (see `error`).
    pub response: Option<ResponseView>,
    /// Enforced refusals and report-only observations, in the order found.
    pub violations: Vec<Violation>,
    /// The URL as first requested, if mixed-content, HSTS or CSP upgraded it.
    pub upgraded_from: Option<WUrl>,
    /// Every URL requested, in order, ending with the last attempted.
    pub urls: Vec<WUrl>,
    /// Tainting of the last hop, if one was computed.
    pub tainting: Option<Tainting>,
    /// Preflight requests actually sent.
    pub preflights_sent: usize,
    /// Preflights skipped because the cache covered the request.
    pub preflight_cache_hits: usize,
    /// The body went, whole, to what [`FetchContext::taker`] gave for it.
    pub taken: bool,
    /// The answer was a redirect, which the request asked not to be taken along.
    pub elsewhere: bool,
    /// For a page that an `https` site leads to an `http` address for (ADR 108). That was not
    /// asked for.
    pub leads: Option<Led>,
    /// Where the last answer came from.
    pub place: Place,
    /// For a navigation: what the response establishes for the new document.
    pub document: Option<DocumentFacts>,
    /// For a page: the server asks for a name and a password.
    pub asks: Option<Asks>,
    /// A transport failure, if that is why there is no response.
    pub error: Option<FetchError>,
}

impl FetchOutcome {
    fn new() -> Self {
        Self {
            response: None,
            violations: Vec::new(),
            upgraded_from: None,
            urls: Vec::new(),
            tainting: None,
            preflights_sent: 0,
            preflight_cache_hits: 0,
            taken: false,
            elsewhere: false,
            leads: None,
            place: Place::default(),
            document: None,
            asks: None,
            error: None,
        }
    }

    /// Whether a response is available.
    pub fn allowed(&self) -> bool {
        self.response.is_some()
    }

    /// The violations that blocked.
    pub fn enforced(&self) -> impl Iterator<Item = &Violation> {
        self.violations.iter().filter(|v| v.enforced)
    }

    fn deny(
        &mut self,
        point: &'static str,
        kind: ViolationKind,
        url: &WUrl,
        detail: impl Into<String>,
    ) {
        self.violations.push(Violation {
            point,
            kind,
            enforced: true,
            url: url.serialize(true),
            detail: detail.into(),
        });
    }
}

/// What a browsing session remembers between requests, all of it in memory and all
/// of it filed by partition: cookies, preflight grants and open connections.
///
/// Shared by every load of the session, on whatever thread it runs, so each part
/// has a lock of its own that is held for one lookup or one store and never while
/// the network is waited for.
#[derive(Debug)]
pub struct State {
    preflight_cache: Mutex<cors::PreflightCache>,
    jar: Mutex<Jar>,
    /// What was fetched before.
    cache: Mutex<Cache>,
    keep: Mutex<Option<Arc<dyn Keep>>>,
    /// Taken only by who holds the jar.
    kept: Mutex<Kept>,
    saving: Mutex<()>,
    connections: Connections,
    blocking: Mutex<Blocking>,
    /// Names and passwords that servers asked for by themselves.
    doors: Mutex<Doors>,
    /// Hosts that were asked over `https` and are only there over `http`.
    plain: Mutex<BTreeSet<String>>,
    /// What hosts of a site are only another name for.
    aliases: Aliases,
    started: Instant,
}

/// How many hosts are remembered to have no `https`.
const MAX_PLAIN: usize = 1000;
/// In how many parts a file may come that keeps breaking off.
const MOST_PARTS: usize = 100;
/// How many seconds to wait before asking for the rest of it, each time that nothing more came.
const PAUSES: [u64; 7] = [1, 2, 4, 8, 15, 30, 60];

/// What pages are to do without, and which may have it all the same.
#[derive(Debug, Default)]
struct Blocking {
    known: Option<Arc<Known>>,
    /// Sites the reader lets have everything, for this session.
    spared: BTreeSet<String>,
}

/// Where cookies are between sessions. `px-net` touches no file: whoever owns the
/// profile implements this.
pub trait Keep: Send + Sync + std::fmt::Debug {
    /// Put what is kept for the partition `key` is in into `jar`, by way of
    /// [`Jar::store`], so that it is held to today's rules.
    fn load(&self, psl: &PublicSuffixList, key: &PartitionKey, jar: &mut Jar);
    /// Keep `cookies`, all there are in that partition, or as many of them as there is
    /// reason to, in place of what was kept.
    fn save(&self, psl: &PublicSuffixList, key: &PartitionKey, cookies: &[Cookie]);
}

/// What has passed between the jar and its [`Keep`], by top-level site.
#[derive(Debug, Default)]
struct Kept {
    loaded: BTreeSet<String>,
    changed: BTreeMap<String, PartitionKey>,
    /// Those that the reader has done something on, now or when something of them was kept. Of
    /// others nothing is kept: a site that only sends the reader on is one of them.
    used: BTreeSet<String>,
}

impl Default for State {
    fn default() -> Self {
        Self::new(Connections::new())
    }
}

/// The value behind `lock`. A thread that panicked while it held one did so between
/// whole operations on it, so what is there is still usable.
fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

impl State {
    /// Nothing remembered yet, with requests sent over `connections`.
    #[must_use]
    pub fn new(connections: Connections) -> Self {
        Self {
            preflight_cache: Mutex::new(cors::PreflightCache::new()),
            jar: Mutex::new(Jar::new()),
            cache: Mutex::default(),
            keep: Mutex::default(),
            kept: Mutex::default(),
            saving: Mutex::default(),
            connections,
            blocking: Mutex::default(),
            doors: Mutex::default(),
            plain: Mutex::default(),
            aliases: Aliases::default(),
            started: Instant::now(),
        }
    }

    /// Have pages do without what `known` knows, or with `None` have everything.
    pub fn set_blocking(&self, known: Option<Arc<Known>>) {
        held(&self.blocking).known = known;
    }

    /// Let the pages of `site` have everything until the session ends, or no longer.
    pub fn spare(&self, site: &str, everything: bool) {
        let mut b = held(&self.blocking);
        if everything {
            b.spared.insert(site.to_string());
        } else {
            b.spared.remove(site);
        }
    }

    /// Whether the pages of `site` may have everything.
    #[must_use]
    pub fn is_spared(&self, site: &str) -> bool {
        held(&self.blocking).spared.contains(site)
    }

    /// The rules for the pages of `site`, if there are any.
    fn rules_for(&self, site: &str) -> Option<Arc<Known>> {
        let b = held(&self.blocking);
        let known = b.known.as_ref()?;
        (!b.spared.contains(site)).then(|| Arc::clone(known))
    }

    /// Have this name and password go to the origin of `key` from now on.
    pub fn let_in(&self, key: &PartitionKey, name: &str, password: &str) {
        held(&self.doors).open(key, name, password);
    }

    /// Whether `host` is known not to be there over `https`.
    pub(crate) fn is_plain(&self, host: &str) -> bool {
        held(&self.plain).contains(host)
    }

    /// `host` did not answer over `https`. It is not asked that way again in this session.
    pub(crate) fn note_plain(&self, host: &str) {
        let mut all = held(&self.plain);
        if all.len() >= MAX_PLAIN {
            all.clear();
        }
        all.insert(host.to_string());
    }

    /// How many answers are put away, and how many bytes they take.
    #[must_use]
    pub fn cached(&self) -> (usize, usize) {
        let c = held(&self.cache);
        (c.len(), c.bytes())
    }

    /// Have cookies kept by `keep` from one session to the next, those that are here
    /// already included (ADR 054). With `None` nothing is kept from here on and every
    /// cookie is forgotten now.
    pub fn set_keep(&self, psl: &PublicSuffixList, keep: Option<Arc<dyn Keep>>) {
        // Whoever is writing finishes first, and nobody begins until this is done.
        let _turn = held(&self.saving);
        let mut jar = self.jar();
        let mut kept = held(&self.kept);
        *kept = Kept {
            used: std::mem::take(&mut kept.used),
            ..Kept::default()
        };
        if keep.is_some() {
            for site in jar.sites() {
                let home = NetOrigin::new("https", site, 443)
                    .and_then(|o| PartitionKey::new(psl, site, o));
                if let Some(home) = home {
                    kept.changed.insert(site.to_string(), home);
                }
            }
        } else {
            *jar = Jar::new();
            // A validator tells a server who it is as well as a cookie does.
            held(&self.cache).clear();
            self.aliases.clear();
        }
        *held(&self.keep) = keep;
    }

    fn keep(&self) -> Option<Arc<dyn Keep>> {
        held(&self.keep).clone()
    }

    /// The jar, holding what was kept for the partition `key` is in.
    fn jar_for(&self, psl: &PublicSuffixList, key: &PartitionKey) -> MutexGuard<'_, Jar> {
        let mut jar = self.jar();
        if let Some(keep) = self.keep()
            && held(&self.kept)
                .loaded
                .insert(key.top_level_site().to_string())
        {
            keep.load(psl, key, &mut jar);
            if !jar.partition(key).is_empty() {
                let site = key.top_level_site().to_string();
                held(&self.kept).used.insert(site);
            }
        }
        jar
    }

    /// The reader has done something on this site, so it may be known to them the next time.
    pub fn used(&self, site: &str) {
        let mut kept = held(&self.kept);
        if !kept.used.contains(site) {
            kept.used.insert(site.to_string());
        }
    }

    /// Put a response's cookie in the jar. A refused one is dropped.
    fn set_cookie(&self, psl: &PublicSuffixList, key: &PartitionKey, path: &str, line: &str) {
        self.put_cookie(psl, key, |jar| jar.store_at(psl, key, path, line));
    }

    fn put_cookie(
        &self,
        psl: &PublicSuffixList,
        key: &PartitionKey,
        put: impl FnOnce(&mut Jar) -> Result<(), crate::cookie::Rejected>,
    ) {
        let mut jar = self.jar_for(psl, key);
        if put(&mut jar).is_ok() && self.keep().is_some() {
            held(&self.kept)
                .changed
                .insert(key.top_level_site().to_string(), key.clone());
        }
    }

    /// Have the cookies that changed since the last call kept, if anything keeps
    /// them.
    pub fn save_cookies(&self, psl: &PublicSuffixList) {
        // One at a time, so that an older set never lands on a newer one; and not
        // with the jar held, because a disk is slow and every request wants the jar.
        let _turn = held(&self.saving);
        let Some(keep) = self.keep() else { return };
        let changed: Vec<(PartitionKey, Vec<Cookie>)> = {
            let jar = self.jar();
            let mut kept = held(&self.kept);
            let changed = std::mem::take(&mut kept.changed);
            let (now, later): (BTreeMap<_, _>, _) = {
                let all = changed.into_iter();
                all.partition(|(site, _)| kept.used.contains(site))
            };
            kept.changed = later;
            drop(kept);
            let all = now.into_values();
            all.map(|key| {
                let cookies = jar.partition(&key).to_vec();
                (key, cookies)
            })
            .collect()
        };
        for (key, cookies) in &changed {
            keep.save(psl, key, cookies);
        }
    }

    /// The cookie jar. Requests attach cookies from it when credentials mode
    /// allows, and responses' `Set-Cookie` are stored into it.
    pub fn jar(&self) -> MutexGuard<'_, Jar> {
        held(&self.jar)
    }

    /// The open connections.
    #[must_use]
    pub fn connections(&self) -> &Connections {
        &self.connections
    }
}

/// The fetch path with every policy wired in, over a session's [`State`].
pub struct SecureFetcher<'a> {
    psl: &'a PublicSuffixList,
    preload: Option<&'a PreloadList>,
    state: Arc<State>,
    /// Whether what this fetcher loads is still wanted.
    pub cancel: Cancel,
    /// How long a server that says nothing yet is waited for, when that is less than usual.
    pub(crate) hurry: Option<Duration>,
    /// Test-only: connect every request here instead of resolving its host.
    #[cfg(feature = "testing")]
    pub connect_to: Option<std::net::SocketAddr>,
    /// Test-only: what a host is another name for, while `connect_to` says where all of them are.
    #[cfg(feature = "testing")]
    pub told_names: Option<fn(&str) -> Vec<String>>,
}

/// State carried between hops of one fetch.
struct HopState {
    url: WUrl,
    method: String,
    headers: Vec<cors::Header>,
    body: Vec<u8>,
    /// `Some` once a cross-origin redirect tainted the origin.
    tainted_origin: Option<WOrigin>,
    redirect_count: u32,
    /// A `Referrer-Policy` set by a redirect response.
    redirect_referrer_policy: Option<ReferrerPolicy>,
}

enum HopResult {
    Denied,
    Redirect { to: WUrl, status: u16 },
    Final,
}

/// The site a host is of, by which the reader lets one have everything: what it is
/// registered as, or for one that is not registered itself.
pub(crate) fn site_of(psl: &PublicSuffixList, host: &str) -> String {
    psl.registrable_domain(host)
        .unwrap_or_else(|| host.to_string())
}

pub(crate) fn csp_origin_of(origin: &WOrigin) -> csp::Origin {
    csp::Origin::from_url_str(&origin.serialize())
}

fn net_origin(url: &WUrl) -> Option<NetOrigin> {
    let host = url.host()?.serialize();
    NetOrigin::new(url.scheme(), &host, url.effective_port()?)
}

/// Whether what is asked of `url` travels where others can change it.
fn is_exposed(url: &WUrl) -> bool {
    !mixed::is_url_potentially_trustworthy(url)
}

/// Where a page was led to from `https`, over `http`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Led {
    /// Nothing but the question for that page would go there.
    To(WUrl),
    /// What was sent would have gone along.
    WithABody,
}

/// 301 and 302 turn `POST` into `GET`, and 303 turns everything but `GET` and `HEAD` into it:
/// the body goes no further.
fn turns_to_get(method: &str, status: u16) -> bool {
    (matches!(status, 301 | 302) && method == "POST")
        || (status == 303 && !matches!(method, "GET" | "HEAD"))
}

fn is_redirect_status(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

fn header_lines<'h>(headers: &'h [cors::Header], name: &str) -> Vec<&'h [u8]> {
    headers
        .iter()
        .filter(|h| h.name.eq_ignore_ascii_case(name))
        .map(|h| h.value.as_slice())
        .collect()
}

/// How a server wants to be told who asks.
fn ways_in(head: &ResponseHead) -> Vec<&str> {
    let all = head.headers.iter();
    all.filter(|h| h.name.eq_ignore_ascii_case("www-authenticate"))
        .map(|h| h.value.as_str())
        .collect()
}

fn header_strs<'h>(headers: &'h [cors::Header], name: &str) -> Option<Vec<&'h str>> {
    header_lines(headers, name)
        .into_iter()
        .map(|b| std::str::from_utf8(b).ok())
        .collect()
}

impl<'a> SecureFetcher<'a> {
    /// A fetcher using `psl` for sites and partitions and, optionally, an
    /// HSTS preload list, that remembers nothing from before and keeps nothing for
    /// after.
    pub fn new(psl: &'a PublicSuffixList, preload: Option<&'a PreloadList>) -> Self {
        Self::with_state(psl, preload, Arc::default())
    }

    /// As [`SecureFetcher::new`], over a session's own state.
    pub fn with_state(
        psl: &'a PublicSuffixList,
        preload: Option<&'a PreloadList>,
        state: Arc<State>,
    ) -> Self {
        Self {
            psl,
            preload,
            state,
            cancel: Cancel::default(),
            hurry: None,
            #[cfg(feature = "testing")]
            connect_to: None,
            #[cfg(feature = "testing")]
            told_names: None,
        }
    }

    /// What the session remembers, and the list of what is registered as what.
    pub(crate) fn known(&self) -> (&State, &PublicSuffixList) {
        (&self.state, self.psl)
    }

    fn now(&self) -> u64 {
        self.state.started.elapsed().as_secs()
    }

    /// The session's cookie jar.
    pub fn jar(&self) -> MutexGuard<'_, Jar> {
        self.state.jar()
    }

    /// Drop every cached preflight (e.g. when storage is cleared).
    pub fn forget_preflights_for(&self, key: &PartitionKey) {
        held(&self.state.preflight_cache).forget_partition(&key.to_string());
    }

    /// Number of cached preflight entries.
    pub fn preflight_cache_len(&self) -> usize {
        held(&self.state.preflight_cache).len()
    }

    /// Fetch `url` as described by `ctx`, running every check.
    pub fn fetch(&self, ctx: &FetchContext, url: &str) -> FetchOutcome {
        let mut out = FetchOutcome::new();
        let Some(start) = WUrl::parse(url) else {
            out.violations.push(Violation {
                point: "net::parse_url",
                kind: ViolationKind::Request,
                enforced: true,
                url: String::new(),
                detail: "the URL does not parse".to_string(),
            });
            return out;
        };

        let method = cors::normalize_method(&ctx.method);
        if cors::is_forbidden_method(&method) {
            out.deny(
                "cors::forbidden_method",
                ViolationKind::Request,
                &start,
                format!("method {method} is forbidden"),
            );
            return out;
        }
        for h in &ctx.headers {
            if h.value.len() > MAX_AUTHOR_HEADER_BYTES
                || cors::is_forbidden_request_header(&h.name, &h.value)
            {
                out.deny(
                    "cors::forbidden_request_header",
                    ViolationKind::Request,
                    &start,
                    format!("header {} is forbidden or oversized", h.name),
                );
                return out;
            }
        }

        let mut chain = Chain::new();
        let from = (!ctx.by_user).then_some(&ctx.initiator);
        let mut state = HopState {
            url: self.unmarked(ctx, &method, from, start),
            method,
            headers: ctx.headers.clone(),
            body: ctx.body.clone(),
            tainted_origin: None,
            redirect_count: 0,
            redirect_referrer_policy: None,
        };
        loop {
            out.urls.push(state.url.clone());
            match self.hop(ctx, &mut state, &mut chain, &mut out) {
                HopResult::Denied | HopResult::Final => return out,
                HopResult::Redirect { to, status } => {
                    let from = WOrigin::from_url(&state.url);
                    // It goes along unless the answer has another (Fetch, "location URL").
                    let along = state.url.fragment().filter(|_| to.fragment().is_none());
                    let with = along.map(|f| format!("{}#{f}", to.serialize(true)));
                    let to = with.and_then(|w| WUrl::parse(&w)).unwrap_or(to);
                    Self::advance(ctx, &mut state, to, status);
                    let to = state.url.clone();
                    state.url = self.unmarked(ctx, &state.method, Some(&from), to);
                }
            }
        }
    }

    /// The rules for what `page` asks for, if there are any.
    fn rules(&self, page: &WOrigin) -> Option<Arc<Known>> {
        let host = page.host()?.serialize();
        self.state.rules_for(&site_of(self.psl, &host))
    }

    /// Whether what is at `url` is there to follow the reader: by its address, or by whose
    /// host it is where the site only gave that a name of its own (ADR 133).
    fn follows(&self, rules: &Known, ctx: &FetchContext, url: &WUrl) -> bool {
        let (page, kind) = (&ctx.top_level, ctx.destination.block_type());
        if rules.refuses(page, url, kind, self.psl) {
            return true;
        }
        let Some((site, host)) = self.own_host_apart(page, url) else {
            return false;
        };
        let behind = self.state.aliases.of(&site, &host, |open| {
            // A test that says where to connect has names that nobody else knows.
            #[cfg(feature = "testing")]
            if self.connect_to.is_some() {
                let told = self.told_names.map(|told| told(&host)).unwrap_or_default();
                return Behind::Names(told.into());
            }
            alias::from_the_system(&host, open)
        });
        match behind {
            Behind::Names(names) => rules.refuses_behind(page, url, kind, &names, self.psl),
            Behind::NoAnswer => false,
            Behind::Unclear => true,
        }
    }

    /// The site and the host of `url` when it is of the site of `page` and not the host that the
    /// page is on. Another site's is judged by the name it goes by, and the page's own is the
    /// site. Names that no name server is to be asked for have none (RFC 6761, 6762, 7686).
    fn own_host_apart(&self, page: &WOrigin, url: &WUrl) -> Option<(String, String)> {
        let name = |h: &Host| {
            let name = matches!(h, Host::Domain(_)).then(|| h.serialize())?;
            Some(name.strip_suffix('.').unwrap_or(&name).to_string())
        };
        let (here, there) = (page.host().and_then(name)?, url.host().and_then(name)?);
        let site = self.psl.registrable_domain(&there)?;
        let last = there.rsplit('.').next().unwrap_or_default();
        let is_private = ["localhost", "local", "onion", "invalid"].contains(&last);
        let is_apart = here != there && there != site && !is_private;
        (is_apart && self.psl.registrable_domain(&here)? == site).then_some((site, there))
    }

    /// Where a navigation goes, without what was put in the address to follow the reader
    /// from one site to the next, and past an address that only counts who goes there (ADR
    /// 117). Within a site its links are its own affair, and so is everything that a form
    /// sends.
    fn unmarked(
        &self,
        ctx: &FetchContext,
        method: &str,
        from: Option<&WOrigin>,
        mut url: WUrl,
    ) -> WUrl {
        if ctx.destination != Destination::Navigation || ctx.form || method != "GET" {
            return url;
        }
        // Those that count are often of the site that the link is on.
        let lets = |of: &WOrigin| self.rules(of).is_none() && of.host().is_some();
        let to = WOrigin::from_url(&url);
        if !from.is_some_and(lets)
            && let Some(rules) = self.rules(&to)
            && let Some(beyond) = rules.beyond(&url)
        {
            url = beyond;
        }
        let to = WOrigin::from_url(&url);
        if from.is_some_and(|f| wsorigin::schemelessly_same_site(f, &to, self.psl)) {
            return url;
        }
        let rules = self.rules(&to);
        rules.and_then(|r| r.unmarked(&url)).unwrap_or(url)
    }

    /// The referrer policy for a request to `url`.
    fn referrer_policy(&self, ctx: &FetchContext, state: &HopState, url: &WUrl) -> ReferrerPolicy {
        let policy = state.redirect_referrer_policy.unwrap_or_else(|| {
            referrer::effective_policy(ctx.request_referrer_policy, ctx.document_referrer_policy)
        });
        match self.rules(&ctx.top_level) {
            Some(r) => r.referrer_policy(&ctx.initiator, url, policy, self.psl),
            None => policy,
        }
    }

    /// Apply the Fetch rules for following a redirect to `to`.
    fn advance(ctx: &FetchContext, state: &mut HopState, to: WUrl, status: u16) {
        let from_origin = WOrigin::from_url(&state.url);
        let to_origin = WOrigin::from_url(&to);
        // Fetch "HTTP-redirect fetch": tainted-origin flag.
        if !to_origin.same_origin(&from_origin)
            && !ctx.initiator.same_origin(&from_origin)
            && state.tainted_origin.is_none()
        {
            state.tainted_origin = Some(WOrigin::new_opaque());
        }
        if turns_to_get(&state.method, status) {
            state.method = "GET".to_string();
            state.body.clear();
            state.headers.retain(|h| {
                let n = h.name.to_ascii_lowercase();
                !(n.starts_with("content-") || n == "origin")
            });
        }
        // Credentials-like author headers do not cross origins.
        if !to_origin.same_origin(&from_origin) {
            state
                .headers
                .retain(|h| !h.name.eq_ignore_ascii_case("authorization"));
        }
        state.url = to;
        state.redirect_count = state.redirect_count.saturating_add(1);
    }

    /// One request/response, up to (not including) following a redirect.
    fn hop(
        &self,
        ctx: &FetchContext,
        state: &mut HopState,
        chain: &mut Chain,
        out: &mut FetchOutcome,
    ) -> HopResult {
        let original = state.url.clone();
        let mut url = state.url.clone();

        // 0. syntax.
        if !matches!(url.scheme(), "http" | "https") || url.has_credentials() {
            out.deny(
                "net::scheme",
                ViolationKind::Request,
                &url,
                "only credential-free http(s) URLs are fetched",
            );
            return HopResult::Denied;
        }
        // A navigation makes the site it goes to the top-level one, redirects included:
        // what `accounts.example` sets on the way to `example` is not `example`'s.
        let own;
        let top_level = if ctx.destination == Destination::Navigation {
            own = WOrigin::from_url(&url);
            &own
        } else {
            &ctx.top_level
        };
        let Some(top_host) = top_level.host().map(|h| h.serialize()) else {
            out.deny(
                "net::partition",
                ViolationKind::Request,
                &url,
                "the top-level origin has no host",
            );
            return HopResult::Denied;
        };

        let upgrade = |url: &mut WUrl, out: &mut FetchOutcome| {
            if let Some(u) = url.upgraded_to_https() {
                if out.upgraded_from.is_none() {
                    out.upgraded_from = Some(original.clone());
                }
                *url = u;
            }
        };

        // 1. HSTS preload.
        if url.scheme() == "http"
            && let Some(list) = self.preload
            && let Some(host) = url.host()
            && list.requires_https(&host.serialize())
        {
            upgrade(&mut url, out);
        }

        // 2. CSP upgrade-insecure-requests.
        if url.scheme() == "http"
            && let Some(cu) = CspUrl::parse(&url.serialize(true))
        {
            let uctx = if ctx.destination.is_navigation() {
                if WOrigin::from_url(&url).same_origin(&ctx.initiator) {
                    csp::UpgradeContext::SameOriginNavigation
                } else {
                    csp::UpgradeContext::CrossOriginNavigation
                }
            } else {
                csp::UpgradeContext::Subresource
            };
            if ctx.csp.upgrade_insecure_url(&cu, uctx).is_some() {
                upgrade(&mut url, out);
            }
        }

        // 3. mixed content.
        if let Some(kind) = ctx.destination.mixed_kind() {
            match mixed::check_request(&ctx.document, kind, &url) {
                mixed::Verdict::Allow => {}
                mixed::Verdict::Upgrade(u) => {
                    if out.upgraded_from.is_none() {
                        out.upgraded_from = Some(original.clone());
                    }
                    url = u;
                }
                mixed::Verdict::Block => {
                    out.deny(
                        "mixed::check_request",
                        ViolationKind::MixedContent,
                        &url,
                        "blocked as mixed content",
                    );
                    return HopResult::Denied;
                }
            }
        }

        // From here the URL is the one that will actually be requested.
        state.url = url.clone();
        if let Some(last) = out.urls.last_mut() {
            *last = url.clone();
        }

        // 4 and 5. CSP.
        if let Some(blocked) = self.check_csp(ctx, state, &url, out) {
            return blocked;
        }

        // Trackers, wherever in a chain of redirects they are.
        if ctx.destination != Destination::Navigation
            && let Some(rules) = self.rules(&ctx.top_level)
            && self.follows(&rules, ctx, &url)
        {
            out.deny(
                "block::known",
                ViolationKind::Tracker,
                &url,
                "it is there to follow the reader",
            );
            return HopResult::Denied;
        }

        // Partition key for the (possibly upgraded) destination.
        let Some(dest_origin) = net_origin(&url) else {
            out.deny(
                "net::partition",
                ViolationKind::Request,
                &url,
                "the destination is not representable as a partition origin",
            );
            return HopResult::Denied;
        };
        let Some(key) = PartitionKey::new(self.psl, &top_host, dest_origin) else {
            out.deny(
                "net::partition",
                ViolationKind::Request,
                &url,
                "the top-level host is malformed",
            );
            return HopResult::Denied;
        };

        // 6. CORS tainting.
        let request_origin = state
            .tainted_origin
            .clone()
            .unwrap_or_else(|| ctx.initiator.clone());
        let creq = cors::CorsRequest {
            method: state.method.clone(),
            url: url.clone(),
            origin: request_origin,
            headers: state.headers.clone(),
            credentials: ctx.credentials,
            mode: ctx.mode,
            use_cors_preflight_flag: ctx.use_cors_preflight,
            origin_tainted: state.tainted_origin.is_some(),
        };
        let taint = match cors::taint(&creq) {
            Ok(t) => t,
            Err(e) => {
                out.deny(
                    "cors::taint",
                    ViolationKind::Cors(e.clone()),
                    &url,
                    format!("{e:?}"),
                );
                return HopResult::Denied;
            }
        };
        out.tainting = Some(taint);

        // 7. preflight.
        if taint == Tainting::Cors
            && ctx.mode == RequestMode::Cors
            && matches!(cors::classify(&creq), cors::Classification::Preflighted(_))
        {
            let partition = key.to_string();
            let now = self.now();
            if held(&self.state.preflight_cache).covers(&partition, &creq, now) {
                out.preflight_cache_hits += 1;
            } else if let Some(denied) = self.preflight(ctx, state, &creq, &key, &partition, out) {
                return denied;
            }
        }

        // 8. headers: author headers, Origin, Referer, Cookie.
        let mut wire: Vec<(String, String)> = Vec::new();
        for h in &state.headers {
            let Ok(value) = String::from_utf8(h.value.clone()) else {
                out.deny(
                    "net::header_encoding",
                    ViolationKind::Request,
                    &url,
                    "a request header value is not UTF-8",
                );
                return HopResult::Denied;
            };
            wire.push((h.name.clone(), value));
        }
        let policy = self.referrer_policy(ctx, state, &url);
        // Whoever is talked to is always told by whom (WebSockets, "establish a connection").
        let named = if ctx.talk.is_some() {
            Tainting::Cors
        } else {
            taint
        };
        if let Some(o) = cors::origin_header_value(&creq, named, policy) {
            wire.push(("Origin".to_string(), o));
        }
        if let Some(r) = referrer::compute(Some(ctx.referrer_url()), policy, &url) {
            wire.push(("Referer".to_string(), r));
        }
        let send_credentials = ctx.credentials == CredentialsMode::Include
            || (ctx.credentials == CredentialsMode::SameOrigin && taint == Tainting::Basic);
        let target = target_of(&url);
        // What the server made up that it is told again, if it hears who asks from here.
        let mut nonce = None;
        if send_credentials {
            let from = Self::comes_from(self.psl, ctx, &state.method, &url);
            // Bound here so that the jar is free again before the request goes out.
            let line = {
                let jar = self.state.jar_for(self.psl, &key);
                jar.cookies_for(&key, url.path(), from)
                    .iter()
                    .map(|c| c.pair())
                    .collect::<Vec<_>>()
                    .join("; ")
            };
            if !line.is_empty() {
                wire.push(("Cookie".to_string(), line));
            }
            // What a script says there itself goes before (Fetch, "HTTP-network-or-cache").
            let said = wire
                .iter()
                .any(|(n, _)| n.eq_ignore_ascii_case("authorization"));
            let pass = (!said)
                .then(|| held(&self.state.doors).pass(&key, &state.method, &target))
                .flatten();
            if let Some(pass) = pass {
                wire.push(("Authorization".to_string(), pass.value));
                nonce = pass.nonce;
            }
        }

        // 9. transport.
        if !wire.iter().any(|(n, _)| n.eq_ignore_ascii_case("accept")) {
            wire.push(("Accept".to_string(), ctx.destination.accept().to_string()));
        }
        wire.extend(crate::metadata::headers(ctx, ctx.mode, &out.urls, self.psl));
        if let Some((mouth, protocols)) = &ctx.talk {
            return self.talk(ctx, state, (&url, &key), wire, (mouth, protocols), out);
        }
        let mut spec = self.spec(ctx, state, &target, wire);
        if let Some(by) = &ctx.taker
            && ctx.destination == Destination::Navigation
        {
            let from = |u: &WUrl| WOrigin::from_url(u).same_origin(&ctx.initiator);
            spec.take = Some(Take {
                named: (ctx.named.clone()).filter(|_| ctx.saves || out.urls.iter().all(from)),
                url: url.serialize(true),
                plaintext: out.urls.iter().any(is_exposed),
                by: Arc::clone(by),
                half: Arc::default(),
            });
        }
        let manner = Manner {
            shared: taint == Tainting::Cors,
            known: send_credentials,
        };
        let to_cors = |head: &ResponseHead| -> Vec<cors::Header> {
            let all = head.headers.iter();
            all.map(|h| cors::Header::new(&h.name, &h.value)).collect()
        };
        let set_cookies = |headers: &[cors::Header]| {
            for line in header_strs(headers, "set-cookie").unwrap_or_default() {
                // A rejected cookie is dropped, never an error for the fetch.
                self.state.set_cookie(self.psl, &key, url.path(), line);
            }
        };
        let redirected = out.urls.len() > 1;
        // Whether the cookies that it brings are kept already: by the end of a page its scripts
        // may have changed them.
        let kept = Cell::new(false);
        let early = |head: &ResponseHead, place: Place| -> Option<Ear> {
            if let Some(to) = &ctx.page
                && live::is_page(head)
            {
                let cresp = cors::CorsResponse {
                    status: head.status,
                    headers: to_cors(head),
                };
                // What is refused here is refused below, and said there.
                let mut said = FetchOutcome::new();
                said.place = place;
                let facts = self
                    .may_see(ctx, &creq, taint, &cresp, &mut said)
                    .then(|| self.navigation(ctx, &url, &cresp.headers, &mut said))?
                    .ok()?;
                if send_credentials {
                    set_cookies(&cresp.headers);
                    kept.set(true);
                }
                let view = view_of(&creq, taint, cresp, Vec::new());
                return to.begins(view, facts).map(Ear::Also);
            }
            let to = ctx
                .live
                .as_ref()
                .filter(|_| live::goes_on(&state.method, head))?;
            if ctx.integrity.is_some() || taint == Tainting::Opaque {
                return None;
            }
            // It may have to be asked once more.
            if head.status == 401 && nonce.is_some() {
                return None;
            }
            let cresp = cors::CorsResponse {
                status: head.status,
                headers: to_cors(head),
            };
            // What is refused here is refused below, and said there.
            if !self.may_see(ctx, &creq, taint, &cresp, &mut FetchOutcome::new()) {
                return Some(Ear::All(Box::new(live::Nowhere)));
            }
            if send_credentials {
                set_cookies(&cresp.headers);
                kept.set(true);
            }
            let filtered = cors::filter_response(&creq, taint, &cresp);
            Some(Ear::All(to.begins(Begun {
                tainting: taint,
                status: filtered.status,
                url: url.serialize(true),
                redirected,
                headers: filtered.headers,
            })))
        };
        let mut answered = self.answer(ctx, &key, &spec, manner, &early);
        if let (Ok(r), Some(used)) = (&answered, &nonce)
            && r.head.status == 401
        {
            let mut doors = held(&self.state.doors);
            let new = doors.renew(&key, used, &ways_in(&r.head));
            let pass = new.then(|| doors.pass(&key, &state.method, &target));
            drop(doors);
            if let Some(pass) = pass.flatten() {
                for h in &mut spec.headers {
                    if h.0 == "Authorization" {
                        h.1.clone_from(&pass.value);
                    }
                }
                answered = self.answer(ctx, &key, &spec, manner, &early);
            }
        }
        let answered = answered.or_else(|e| self.go_on(&key, &spec, e));
        let response = match answered {
            Ok(r) => r,
            Err(e) => {
                out.error = Some(e);
                return HopResult::Denied;
            }
        };
        out.taken = response.taken;
        out.place = response.place;
        let status = response.head.status;
        let headers = to_cors(&response.head);
        if send_credentials && !kept.get() {
            set_cookies(&headers);
        }
        let cresp = cors::CorsResponse {
            status,
            headers: headers.clone(),
        };

        // A redirect: CORS-check the redirect response, then follow.
        if is_redirect_status(status)
            && let Some(location) = response.head.header("location")
        {
            if taint == Tainting::Cors
                && let Err(e) = cors::validate_response(&creq, taint, &cresp)
            {
                out.deny(
                    "cors::validate_response",
                    ViolationKind::Cors(e.clone()),
                    &url,
                    format!("redirect response: {e:?}"),
                );
                return HopResult::Denied;
            }
            match ctx.redirect {
                RedirectMode::Follow => {}
                RedirectMode::Error => {
                    out.deny(
                        "fetch::redirect_mode",
                        ViolationKind::Redirect(RefusedRedirect::Unresolvable("not wanted")),
                        &url,
                        "the request does not follow redirects",
                    );
                    return HopResult::Denied;
                }
                RedirectMode::Manual => {
                    out.elsewhere = true;
                    return HopResult::Final;
                }
            }
            if let Some(p) = header_strs(&headers, "referrer-policy")
                .and_then(|v| v.last().copied().and_then(referrer::parse_header))
            {
                state.redirect_referrer_policy = Some(p);
            }
            // Against the address that sent it, as any reference is (RFC 9110 10.2.2).
            let location = crate::browse::resolve(&url.serialize(true), location)
                .unwrap_or_else(|| location.to_string());
            let next_host = WUrl::parse(&location)
                .filter(|_| ctx.destination == Destination::Navigation)
                .and_then(|u| u.host().map(|h| h.serialize()));
            let hop = match chain.follow(
                self.psl,
                None,
                next_host.as_deref().unwrap_or(&top_host),
                key.origin(),
                &location,
            ) {
                Ok(h) => h,
                Err(e) => {
                    if e == RefusedRedirect::Downgrade && ctx.destination == Destination::Navigation
                    {
                        let bare = state.method == "GET" || turns_to_get(&state.method, status);
                        let to = WUrl::parse(&location).filter(|_| bare);
                        out.leads = Some(to.map_or(Led::WithABody, Led::To));
                    }
                    out.deny(
                        "net::redirect",
                        ViolationKind::Redirect(e.clone()),
                        &url,
                        e.to_string(),
                    );
                    return HopResult::Denied;
                }
            };
            let next = format!(
                "{}://{}:{}{}",
                hop.key.origin().scheme(),
                hop.key.origin().host(),
                hop.key.origin().port(),
                hop.path
            );
            let Some(next) = WUrl::parse(&next) else {
                out.deny(
                    "net::redirect",
                    ViolationKind::Redirect(RefusedRedirect::Unresolvable("unparsable")),
                    &url,
                    "the redirect target does not parse",
                );
                return HopResult::Denied;
            };
            return HopResult::Redirect { to: next, status };
        }

        if response.head.status == 401 && ctx.destination == Destination::Navigation {
            out.asks = held(&self.state.doors).shut(&key, &ways_in(&response.head));
        }

        // Response-side checks on the final response, which are about the body
        // the server meant and not the form it travelled in.
        self.finish(ctx, &creq, taint, cresp, response.body, out)
    }

    /// Open a `WebSocket`, and see it through to its end.
    fn talk(
        &self,
        ctx: &FetchContext,
        state: &HopState,
        (url, key): (&WUrl, &PartitionKey),
        mut wire: Vec<(String, String)>,
        (mouth, protocols): (&Arc<Mouth>, &str),
        out: &mut FetchOutcome,
    ) -> HopResult {
        let result = Knock::new(protocols).and_then(|knock| {
            wire.extend(knock.headers());
            // It is packed by an extension, and none is asked for.
            wire.push(("Accept-Encoding".to_owned(), "identity".to_owned()));
            let mut spec = self.spec(ctx, state, &target_of(url), wire);
            spec.talk = Some(Arc::clone(mouth));
            let early = |head: &ResponseHead, _: Place| {
                let about = knock.answered(head)?;
                for line in head.headers.iter().filter(|h| h.name == "set-cookie") {
                    self.state
                        .set_cookie(self.psl, key, url.path(), &line.value);
                }
                let about = (!about.is_empty())
                    .then(|| cors::Header::new("sec-websocket-protocol", &about));
                Some(Ear::All(ctx.live.as_ref()?.begins(Begun {
                    tainting: Tainting::Basic,
                    status: head.status,
                    url: url.serialize(true),
                    redirected: false,
                    headers: about.into_iter().collect(),
                })))
            };
            let all = &self.state.connections;
            all.request_early(key, &spec, self.preload, Some(&early))
        });
        match result {
            Ok(response) => {
                out.taken = response.taken;
                HopResult::Final
            }
            Err(e) => {
                out.error = Some(e);
                HopResult::Denied
            }
        }
    }

    /// Ask for the rest of a file that broke off on its way to the disk, for as long as more
    /// of it comes: a connection that is gone for a moment need not cost all of it. With
    /// nothing more to be had it is what broke it off (`cut`) that is said.
    fn go_on(
        &self,
        key: &PartitionKey,
        spec: &RequestSpec,
        cut: FetchError,
    ) -> Result<Response, FetchError> {
        let broke = matches!(cut, FetchError::Io(_) | FetchError::Protocol(_));
        let take = spec.take.as_ref();
        let Some(take) = take.filter(|_| broke && spec.method == "GET") else {
            return Err(cut);
        };
        let (mut had, mut tries) = (0, 0);
        for _ in 0..MOST_PARTS {
            let Some(rest) = take.rest() else { break };
            if rest.got > had {
                (had, tries) = (rest.got, 0);
            }
            let Some(pause) = PAUSES.get(tries) else {
                break;
            };
            tries += 1;
            let since = Instant::now();
            while since.elapsed() < Duration::from_secs(*pause) {
                spec.cancel.check()?;
                std::thread::sleep(Duration::from_millis(20));
            }
            let mut more = spec.clone();
            more.headers.retain(|(n, _)| {
                let of_it = ["range", "if-range", "accept-encoding"];
                !of_it.iter().any(|o| n.eq_ignore_ascii_case(o))
            });
            more.headers.extend([
                ("Range".to_owned(), format!("bytes={}-", rest.got)),
                ("If-Range".to_owned(), rest.mark),
                ("Accept-Encoding".to_owned(), "identity".to_owned()),
            ]);
            let all = &self.state.connections;
            match all.request_early(key, &more, self.preload, None) {
                Ok(mut r) if r.taken => {
                    let Some(head) = take.whole() else { break };
                    r.head = head;
                    return Ok(r);
                }
                Ok(r) if r.head.status >= 500 || r.head.status == 429 => {}
                Err(FetchError::Cancelled) => return Err(FetchError::Cancelled),
                Err(FetchError::Save(e)) if e.kind() != std::io::ErrorKind::BrokenPipe => {
                    return Err(FetchError::Save(e));
                }
                // It is another one by now, or is not to be had in parts.
                Ok(_) | Err(FetchError::Save(_)) => break,
                Err(_) => {}
            }
        }
        Err(cut)
    }

    /// The answer to `spec`: one that is here already, if it will do, or else the
    /// server's.
    fn answer(
        &self,
        ctx: &FetchContext,
        key: &PartitionKey,
        spec: &RequestSpec,
        manner: Manner,
        early: &Early<'_>,
    ) -> Result<Response, FetchError> {
        let ask = |s: &RequestSpec| {
            let all = &self.state.connections;
            all.request_early(key, s, self.preload, Some(early))
        };
        let page = ctx.destination.is_navigation();
        // Bound here so that the cache is free again before the request goes out.
        let found = held(&self.state.cache).find(key, spec, manner, ctx.cache, page);
        let question = match found {
            Found::Good(r) => return Ok(r),
            _ if ctx.cache == CacheMode::OnlyIfCached => return Err(FetchError::NotHere),
            Found::Nothing => None,
            Found::Ask(q) => Some(q),
        };
        let response = if let Some(question) = question {
            let mut asking = spec.clone();
            asking.headers.extend(question);
            let answer = ask(&asking)?;
            if answer.head.status == 304 {
                let old = held(&self.state.cache).still(key, spec, manner, &answer.head);
                if let Some(mut old) = old {
                    // What it says to the reader's browser it says now.
                    let said = answer.head.headers.into_iter();
                    let said = said.filter(|h| h.name == "set-cookie");
                    old.head.headers.extend(said);
                    return Ok(old);
                }
                ask(spec)?
            } else {
                answer
            }
        } else {
            ask(spec)?
        };
        let mut cache = held(&self.state.cache);
        if matches!(spec.method.as_str(), "GET" | "HEAD" | "OPTIONS") {
            cache.put(key, spec, manner, ctx.cache, &response);
        } else if (200..400).contains(&response.head.status) {
            cache.changed(key, spec);
        }
        drop(cache);
        Ok(response)
    }

    /// Where a request comes from, as the cookies of the site it goes to see it.
    fn comes_from(psl: &PublicSuffixList, ctx: &FetchContext, method: &str, url: &WUrl) -> Asker {
        let to = WOrigin::from_url(url);
        let nav = ctx.destination == Destination::Navigation;
        if nav && ctx.by_user {
            return Asker::SameSite;
        }
        let same = |from: &WOrigin| !wsorigin::cross_site_for_cookies(from, &to, psl);
        // In a frame, everyone around it has to be of that site too (RFC 6265bis 5.2.1).
        let around = || {
            let chain = std::iter::once(&ctx.document.document).chain(&ctx.document.ancestors);
            let framed = !ctx.document.ancestors.is_empty();
            same(&ctx.top_level) && (!framed || chain.clone().all(|n| same(&n.origin)))
        };
        // Whoever has a page or a frame go somewhere is asking too.
        let goes = ctx.destination.is_navigation();
        if (!goes || same(&ctx.initiator)) && (nav || around()) {
            Asker::SameSite
        } else if nav && matches!(method, "GET" | "HEAD") {
            Asker::Link
        } else if nav {
            Asker::Form
        } else {
            Asker::Elsewhere
        }
    }

    /// The nearest place a request may go to. Following a link is the reader's doing, and
    /// asks nothing of whoever is there but its page. A form tells it something.
    fn reach(ctx: &FetchContext, method: &str) -> Place {
        let link = ctx.destination == Destination::Navigation && matches!(method, "GET" | "HEAD");
        if link || ctx.by_user {
            Place::Computer
        } else {
            ctx.place
        }
    }

    /// The request as the transport sends it, with the headers that are the same
    /// on every request from everyone (ADR 053).
    fn spec(
        &self,
        ctx: &FetchContext,
        state: &HopState,
        target: &str,
        mut headers: Vec<(String, String)>,
    ) -> RequestSpec {
        for (name, value) in [
            ("User-Agent", USER_AGENT),
            ("Accept-Language", ACCEPT_LANGUAGE),
            ("Accept-Encoding", coding::ACCEPT_ENCODING),
        ] {
            if !headers.iter().any(|(n, _)| n.eq_ignore_ascii_case(name)) {
                headers.push((name.to_string(), value.to_string()));
            }
        }
        RequestSpec {
            method: state.method.clone(),
            path: target.to_string(),
            headers,
            body: state.body.clone(),
            cancel: ctx.cancel.as_ref().unwrap_or(&self.cancel).clone(),
            take: None,
            talk: None,
            nearest: Self::reach(ctx, &state.method),
            hurry: self.hurry,
            #[cfg(feature = "testing")]
            connect_to: self.connect_to,
        }
    }

    /// Which connections a request for `url` goes over, from a page of `top`'s, and whether
    /// they take many at once. What follows from it is only how many are asked for.
    #[must_use]
    pub fn lane(&self, top: &WUrl, url: &WUrl) -> Option<(PartitionKey, bool)> {
        let key = self.cookie_place(top, url)?;
        let many = self.state.connections.takes_many(&key);
        Some((key, many))
    }

    /// The shelf that the cookies of the document at `url` are on, in a page of `top`'s.
    fn cookie_place(&self, top: &WUrl, url: &WUrl) -> Option<PartitionKey> {
        let host = top.host()?.serialize();
        PartitionKey::new(self.psl, &host, net_origin(url)?)
    }

    /// The cookies that a script of the document at `url` may see, in a page of `top`'s.
    #[must_use]
    pub fn script_cookies(&self, top: &WUrl, url: &WUrl) -> String {
        self.cookie_place(top, url).map_or_else(String::new, |key| {
            let jar = self.state.jar_for(self.psl, &key);
            jar.for_script(&key, url.path())
        })
    }

    /// Set a cookie as a script of the document at `url` does. A refused one is dropped.
    pub fn set_script_cookie(&self, top: &WUrl, url: &WUrl, text: &str) {
        if let Some(key) = self.cookie_place(top, url) {
            self.state.put_cookie(self.psl, &key, |jar| {
                jar.store_from_script(self.psl, &key, url.path(), text)
            });
        }
    }

    /// The directive that stops `ctx`'s document from using a `data:` URL for
    /// `ctx`'s destination, if one does. The fetch directives apply to `data:`
    /// though nothing is sent; only its scheme can match a source, so the
    /// address itself is not needed. Fails closed: a destination with no fetch
    /// directive is refused.
    pub fn data_url_blocked_by(&self, ctx: &FetchContext) -> Option<&'static str> {
        let (Some(url), Some(kind)) = (CspUrl::parse("data:,"), ctx.destination.csp_kind()) else {
            return Some("default-src");
        };
        let opts = csp::RequestOptions {
            nonce: ctx.nonce.as_deref(),
            integrity: &[],
            parser_inserted: ctx.parser_inserted,
            redirect_count: 0,
        };
        let verdict = ctx
            .csp
            .check_request(kind, &url, &ctx.policy_origin(), &opts);
        verdict.blocked.map(|(_, b)| b.violated_directive)
    }

    /// CSP blocking and report-only recording, then block-all-mixed-content.
    /// `Some` means the fetch is over.
    fn check_csp(
        &self,
        ctx: &FetchContext,
        state: &HopState,
        url: &WUrl,
        out: &mut FetchOutcome,
    ) -> Option<HopResult> {
        let mut address = url.serialize(true);
        if ctx.destination == Destination::WebSocket {
            // By the name that a policy has for it: `http` is `ws` and `https` is `wss`.
            address.replace_range(..4, "ws");
        }
        let Some(cu) = CspUrl::parse(&address) else {
            out.deny(
                "csp::parse_url",
                ViolationKind::Csp,
                url,
                "the URL cannot be expressed to the CSP engine",
            );
            return Some(HopResult::Denied);
        };
        let chain_nodes: Vec<mixed::ContextNode> = std::iter::once(ctx.document.document.clone())
            .chain(ctx.document.ancestors.iter().cloned())
            .collect();
        let secure = coop::is_secure_context(&chain_nodes);
        let verdict = ctx.csp.check_mixed_content(&cu, secure);
        if verdict.is_blocked() {
            out.deny(
                "csp::block-all-mixed-content",
                ViolationKind::Csp,
                url,
                "block-all-mixed-content",
            );
            return Some(HopResult::Denied);
        }
        if ctx.form {
            let origin = csp_origin_of(&WOrigin::from_url(&ctx.document_url));
            let verdict = ctx
                .csp
                .check_form_action(&cu, &origin, state.redirect_count);
            let shut = ctx
                .csp
                .sandbox_flags()
                .is_some_and(|f| !f.allows(csp::SandboxAllow::Forms));
            if verdict.is_blocked() || shut {
                let by = if shut { "sandbox" } else { "form-action" };
                out.deny(by, ViolationKind::Csp, url, format!("blocked by {by}"));
                return Some(HopResult::Denied);
            }
        }
        let kind = ctx.destination.csp_kind()?;
        let opts = csp::RequestOptions {
            nonce: ctx.nonce.as_deref(),
            integrity: &[],
            parser_inserted: ctx.parser_inserted,
            redirect_count: state.redirect_count,
        };
        let policy = ctx.frame_csp.as_ref().unwrap_or(&ctx.csp);
        let verdict = policy.check_request(kind, &cu, &ctx.policy_origin(), &opts);
        for (_, b) in &verdict.reports {
            out.violations.push(Violation {
                point: b.effective_directive,
                kind: ViolationKind::Csp,
                enforced: false,
                url: url.serialize(true),
                detail: format!("report-only: {}", b.violated_directive),
            });
        }
        if let Some((_, b)) = verdict.blocked {
            out.deny(
                b.effective_directive,
                ViolationKind::Csp,
                url,
                format!("blocked by {}", b.violated_directive),
            );
            return Some(HopResult::Denied);
        }
        None
    }

    /// Send the CORS-preflight through the same transport and validate it.
    fn preflight(
        &self,
        ctx: &FetchContext,
        state: &HopState,
        creq: &cors::CorsRequest,
        key: &PartitionKey,
        partition: &str,
        out: &mut FetchOutcome,
    ) -> Option<HopResult> {
        let pre = cors::preflight_request(creq);
        let mut wire: Vec<(String, String)> = Vec::new();
        for h in &pre.headers {
            wire.push((
                h.name.clone(),
                String::from_utf8_lossy(&h.value).into_owned(),
            ));
        }
        wire.push(("Origin".to_string(), pre.origin_header.clone()));
        let policy = self.referrer_policy(ctx, state, &creq.url);
        if let Some(r) = referrer::compute(Some(ctx.referrer_url()), policy, &creq.url) {
            wire.push(("Referer".to_string(), r));
        }
        wire.extend(crate::metadata::headers(
            ctx,
            RequestMode::Cors,
            &out.urls,
            self.psl,
        ));
        let probe = HopState {
            url: creq.url.clone(),
            method: pre.method.clone(),
            headers: Vec::new(),
            body: Vec::new(),
            tainted_origin: None,
            redirect_count: 0,
            redirect_referrer_policy: None,
        };
        let spec = self.spec(ctx, &probe, &target_of(&creq.url), wire);
        out.preflights_sent += 1;
        let response = match self.state.connections.request(key, &spec, self.preload) {
            Ok(r) => r,
            Err(e) => {
                out.error = Some(e);
                return Some(HopResult::Denied);
            }
        };
        // A redirect to a preflight is a network error (Fetch), so a 3xx
        // reaches validate_preflight as a non-2xx status and fails there.
        let cresp = cors::CorsResponse {
            status: response.head.status,
            headers: response
                .head
                .headers
                .iter()
                .map(|h| cors::Header::new(&h.name, &h.value))
                .collect(),
        };
        match cors::validate_preflight(creq, &cresp) {
            Ok(grant) => {
                let now = self.now();
                held(&self.state.preflight_cache).store(partition, creq, &grant, now);
                None
            }
            Err(e) => {
                out.deny(
                    "cors::validate_preflight",
                    ViolationKind::Preflight(e.clone()),
                    &creq.url,
                    format!("{e:?}"),
                );
                Some(HopResult::Denied)
            }
        }
    }

    fn finish(
        &self,
        ctx: &FetchContext,
        creq: &cors::CorsRequest,
        taint: Tainting,
        cresp: cors::CorsResponse,
        body: Vec<u8>,
        out: &mut FetchOutcome,
    ) -> HopResult {
        let url = &creq.url;
        if !self.may_see(ctx, creq, taint, &cresp, out) {
            return HopResult::Denied;
        }
        // r3. SRI.
        if let Some(attr) = &ctx.integrity {
            match sri::parse(attr) {
                Err(e) => {
                    out.deny(
                        "sri::parse",
                        ViolationKind::Sri(e),
                        url,
                        "integrity too large",
                    );
                    return HopResult::Denied;
                }
                Ok(md) if md.needs_check() => {
                    if let Err(e) = sri::verify(&md, taint, &body) {
                        out.deny("sri::verify", ViolationKind::Sri(e), url, format!("{e:?}"));
                        return HopResult::Denied;
                    }
                }
                Ok(_) => {}
            }
        }
        // r4. framing and the new document's facts.
        if ctx.destination.is_navigation() {
            match self.navigation(ctx, url, &cresp.headers, out) {
                Ok(facts) => out.document = Some(facts),
                Err(()) => return HopResult::Denied,
            }
        }
        // r5. filter.
        out.response = Some(view_of(creq, taint, cresp, body));
        HopResult::Final
    }

    /// Whether the page may have the answer to `creq` that begins with `cresp`, as far as
    /// that says. What is wrong with it is in `out`.
    fn may_see(
        &self,
        ctx: &FetchContext,
        creq: &cors::CorsRequest,
        taint: Tainting,
        cresp: &cors::CorsResponse,
        out: &mut FetchOutcome,
    ) -> bool {
        let url = &creq.url;
        // r0. mixed content on the final URL.
        if ctx.destination.mixed_kind().is_some()
            && mixed::check_response(&ctx.document, url) == mixed::Verdict::Block
        {
            out.deny(
                "mixed::check_response",
                ViolationKind::MixedContent,
                url,
                "the final response is mixed content",
            );
            return false;
        }
        // r1. CORS.
        if let Err(e) = cors::validate_response(creq, taint, cresp) {
            out.deny(
                "cors::validate_response",
                ViolationKind::Cors(e.clone()),
                url,
                format!("{e:?}"),
            );
            return false;
        }
        // r2. CORP / COEP.
        let corp_lines = header_strs(&cresp.headers, "cross-origin-resource-policy");
        let Some(corp_lines) = corp_lines else {
            out.deny(
                "coop::parse_corp",
                ViolationKind::Corp,
                url,
                "Cross-Origin-Resource-Policy is not text",
            );
            return false;
        };
        let corp = coop::parse_corp(&corp_lines);
        let cr = coop::CorpResponse {
            url,
            corp,
            request_includes_credentials: ctx.credentials == CredentialsMode::Include,
        };
        let verdict = if ctx.destination == Destination::Iframe {
            coop::corp_check(&ctx.initiator, ctx.embedder_policy, &cr, true, self.psl)
        } else {
            coop::coep_check_response(&ctx.initiator, ctx.embedder_policy, taint, &cr, self.psl)
        };
        if verdict == coop::CorpVerdict::Blocked {
            out.deny(
                "coop::corp_check",
                ViolationKind::Corp,
                url,
                "blocked by Cross-Origin-Resource-Policy or COEP",
            );
            return false;
        }
        true
    }

    /// Framing checks (subframes only) and the new document's policies.
    fn navigation(
        &self,
        ctx: &FetchContext,
        url: &WUrl,
        headers: &[cors::Header],
        out: &mut FetchOutcome,
    ) -> Result<DocumentFacts, ()> {
        let enforce = header_lines(headers, "content-security-policy");
        let report_only = header_lines(headers, "content-security-policy-report-only");
        let mut policies = PolicySet::from_headers_fail_closed(&enforce, &report_only);
        let resp_origin = WOrigin::from_url(url);

        if ctx.destination == Destination::Iframe {
            let ancestors: Vec<&mixed::ContextNode> = std::iter::once(&ctx.document.document)
                .chain(ctx.document.ancestors.iter())
                .collect();
            let Some(cu) = CspUrl::parse(&url.serialize(true)) else {
                out.deny(
                    "csp::frame-ancestors",
                    ViolationKind::FrameAncestors,
                    url,
                    "the response URL cannot be expressed to the CSP engine",
                );
                return Err(());
            };
            let mut anc_urls = Vec::new();
            for a in &ancestors {
                match CspUrl::parse(&a.url.serialize(true)) {
                    Some(u) => anc_urls.push(u),
                    None => {
                        out.deny(
                            "csp::frame-ancestors",
                            ViolationKind::FrameAncestors,
                            url,
                            "an ancestor URL cannot be expressed to the CSP engine",
                        );
                        return Err(());
                    }
                }
            }
            let present = policies.policies().iter().any(|p| {
                p.disposition() == csp::Disposition::Enforce
                    && p.source() == csp::PolicySource::Header
                    && p.has("frame-ancestors")
            });
            let fa = if !present {
                frame::FrameAncestors::Absent
            } else if policies.check_frame_ancestors(&cu, &anc_urls).is_blocked() {
                frame::FrameAncestors::Blocked
            } else {
                frame::FrameAncestors::Allowed
            };
            let Some(xfo_lines) = header_strs(headers, "x-frame-options") else {
                out.deny(
                    "frame::xfo",
                    ViolationKind::FrameOptions,
                    url,
                    "X-Frame-Options is not text",
                );
                return Err(());
            };
            let anc_origins: Vec<WOrigin> = ancestors.iter().map(|a| a.origin.clone()).collect();
            let xfo = frame::check_xfo(&xfo_lines, &resp_origin, &anc_origins);
            if !frame::embedding_allowed(fa, xfo) {
                let (point, kind) = if fa == frame::FrameAncestors::Blocked {
                    ("csp::frame-ancestors", ViolationKind::FrameAncestors)
                } else {
                    ("frame::xfo", ViolationKind::FrameOptions)
                };
                out.deny(point, kind, url, "embedding refused");
                return Err(());
            }
        }

        let referrer_policy = header_strs(headers, "referrer-policy")
            .and_then(|v| v.last().copied().and_then(referrer::parse_header));
        let coep_header = header_strs(headers, "cross-origin-embedder-policy");
        let coop_header = header_strs(headers, "cross-origin-opener-policy");
        // Duplicated COEP/COOP are not a Structured Field item: ignore them,
        // which is the spec's failure value (unsafe-none).
        let one = |v: Option<Vec<&str>>| match v {
            Some(l) if l.len() == 1 => l.first().copied().map(str::to_string),
            _ => None,
        };
        let embedder_policy = coop::parse_coep(one(coep_header).as_deref());
        let opener_policy = coop::parse_coop(one(coop_header).as_deref(), embedder_policy.value);
        // A nested document under a COEP parent must itself opt in (HTML
        // "check a navigation response's adherence to its embedder policy").
        if ctx.destination == Destination::Iframe
            && coop::coep_navigation_check(ctx.embedder_policy, embedder_policy.value)
                == coop::CorpVerdict::Blocked
        {
            out.deny(
                "coop::coep_navigation",
                ViolationKind::Corp,
                url,
                "framed document lacks a compatible Cross-Origin-Embedder-Policy",
            );
            return Err(());
        }

        confine(
            &mut policies,
            ctx.iframe_sandbox.as_deref(),
            ctx.outer_sandbox,
        );
        let sandbox = policies.sandbox_flags();
        let base = WOrigin::for_document(url, Some(&ctx.initiator));
        let origin = frame::sandboxed_origin(sandbox, &base);
        Ok(DocumentFacts {
            origin,
            csp: policies,
            referrer_policy,
            embedder_policy,
            opener_policy,
            sandbox,
            place: out.place,
        })
    }
}

/// What whoever asked for it may see of an answer.
fn view_of(
    creq: &cors::CorsRequest,
    taint: Tainting,
    cresp: cors::CorsResponse,
    body: Vec<u8>,
) -> ResponseView {
    let filtered = cors::filter_response(creq, taint, &cresp);
    ResponseView {
        url: creq.url.clone(),
        status: filtered.status,
        headers: filtered.headers,
        tainting: taint,
        method: creq.method.clone(),
        body,
        answered: (cresp.status, cresp.headers),
    }
}

/// Put the sandbox of a frame, and that of the document it is in, into the policy of the
/// document in it, by which everything goes that a sandbox decides.
pub(crate) fn confine(
    policies: &mut PolicySet,
    attribute: Option<&str>,
    outer: Option<csp::SandboxFlags>,
) {
    let both = [frame::parse_sandbox_attribute(attribute), outer];
    for flags in both.into_iter().flatten() {
        let said = flags.directive();
        let one = PolicySet::from_headers_fail_closed(&[said.as_bytes()], &[]);
        for p in one.policies() {
            policies.push(p.clone());
        }
    }
}

fn target_of(url: &WUrl) -> String {
    match url.query() {
        Some(q) => format!("{}?{q}", url.path()),
        None => url.path().to_string(),
    }
}
