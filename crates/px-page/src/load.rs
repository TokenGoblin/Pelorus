//! A page on its way in: from its bytes to a document with everything around it, and its
//! scripts run on the way.
//!
//! Nothing here reads a file or a socket. What the page needs is asked for ([`Need`]) and
//! arrives when it arrives; what it carries in itself (an inline style, a `data:` picture)
//! is used if its site's own policy allows it ([`crate::policy::Rules`]). In order:
//!
//! 1. its policy, its `<base>` and, if it has scripts, its cookies are asked about;
//! 2. its stylesheets, then what they import, and so on down, a level at a time; its
//!    scripts are asked for meanwhile;
//! 3. a page with scripts is read up to each of them, which runs before the rest is read
//!    (HTML, "parsing"); one without is read at once;
//! 4. its pictures and fonts are asked for;
//! 5. when those are here, or refused, or too late, it is whole ([`Load::is_whole`]).
//!
//! One that takes a while to come is begun with what there is of it, once its head is here
//! ([`Load::look_at_body`]): what is there is read and shown, and what it needs is asked for,
//! and the rest of it follows.
//!
//! Whatever does not come is simply not there: a page shows without it. Scripts may go on
//! changing the page for as long as it is there, and what it then needs is asked for the
//! same way ([`Load::look_again`]).

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use px_css::font_face::{FontDisplay, FontFaceDecl, FontSource};
use px_css::import::import_urls;
use px_dom::encoding::Decoder;
use px_dom::{Arena, Node, NodeId, Pause, Reader};
use px_ipc::page::{
    Base, Chunk, Fetch, FetchCache, FetchCredentials, FetchMode, FetchRedirect, FetchReferrer,
    FromPage, Head, HeaderLines, MAX_CHUNK_BYTES, MAX_SENT_BYTES, Need, NeedId, Opening, PageId,
    Raw, ReadAs, Seen, ShortText, Shown, UrlText, Whom, Within, Word,
};
use px_layout::fontset::build_page_fonts;
use px_script::{
    Answer, AnswerKind, Asked, Cached, Fired, Host, Import, Redirect, Referrer, ScriptKind, Target,
    kind_of_script,
};
use px_websec::cors::{CredentialsMode, RequestMode};
use px_websec::csp::RequestKind;
use px_websec::reference::file_url;
use px_websec::referrer::{self, ReferrerPolicy};
use px_websec::storage::{Area, MAX_ENCODED};

use crate::decode::{self, decode_html};
use crate::files::in_pieces;
use crate::images;
use crate::live::Live;
use crate::page::{
    self, Document, Resources, inline_sheet, is_inside, sheets_of, stylesheet_href, title_of,
};
use crate::policy::Rules;
use crate::run::{Means, Place, Scripts};

/// The longest stylesheet.
pub const MAX_SHEET_BYTES: usize = 16 << 20;
/// The longest picture, as it is sent.
pub const MAX_PICTURE_BYTES: usize = 32 << 20;
/// The longest font file.
pub const MAX_FONT_BYTES: usize = 8 << 20;
/// The longest answer to a script.
pub const MAX_DATA_BYTES: usize = 32 << 20;
/// The longest script.
pub const MAX_SCRIPT_BYTES: usize = 32 << 20;
/// The longest page.
pub const MAX_PAGE_BYTES: usize = 64 << 20;
/// The most stylesheets of one page, imported ones included.
pub const MAX_SHEETS: usize = 512;
/// The most scripts it may have fetched.
pub const MAX_SCRIPTS: usize = 512;

/// Pictures and links that were told of are looked through for those that are gone when
/// there are more.
const MOST_TOLD: usize = 4096;

/// The most pictures that its scripts may have in it, beyond those it came with.
pub const MAX_LATER_PICTURES: usize = 1024;

/// How long a page may take to come before what there is of it is looked at.
const PATIENCE: Duration = Duration::from_millis(50);
/// How long after that the next of it is looked at. Each time it is twice as long, up to the
/// second one: everything on the page is laid out again.
const FIRST_PAUSE: Duration = Duration::from_millis(100);
const LONGEST_PAUSE: Duration = Duration::from_secs(1);
/// Where the head of a page has to be over for it to be begun.
const MAX_HEAD_BYTES: usize = 256 << 10;

/// How long a page waits for its fonts: what CSS Fonts 4 gives a font to block text.
/// The page is laid out once with those that are here by then, and nothing is swapped in
/// later.
pub const FONT_BUDGET: Duration = Duration::from_secs(3);
/// How long a `font-display: optional` font may take.
pub const OPTIONAL_BUDGET: Duration = Duration::from_millis(100);

/// A script to fetch: where it is, and what its element says about how. Two that are the
/// same are fetched once.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Wanted {
    key: String,
    nonce: Option<String>,
    integrity: String,
    /// `crossorigin`: whether with cookies.
    cors: Option<bool>,
    /// It was in the markup.
    parsed: bool,
    /// It is the script of a worker.
    works: bool,
    /// `referrerpolicy`.
    refers: Option<ReferrerPolicy>,
}

/// A script that runs once it is here.
#[derive(Clone, Debug)]
struct Due {
    node: NodeId,
    of: Runs,
}

#[derive(Clone, Debug)]
enum Runs {
    /// One with an address that leads nowhere.
    Nothing,
    Script(Wanted),
    /// By the number that the host gave it. It is told of what became of it only when it
    /// came from an address.
    Module(u32),
}

impl From<Option<Wanted>> for Runs {
    fn from(of: Option<Wanted>) -> Runs {
        of.map_or(Runs::Nothing, Runs::Script)
    }
}

/// Something that was asked for.
enum What {
    Base,
    Policy,
    Cookies,
    Kept,
    /// A stylesheet, and where it was in the end and whether script may read it.
    Sheet(String, Option<(String, bool)>),
    /// And whether the scripts of the page may read it.
    Script(Wanted, bool),
    /// A picture, whether script may read it, and whether it was asked for as its site may
    /// refuse it.
    Picture(String, bool, bool),
    Font(String),
    /// What a script asked for, by its number, and what is known of the answer.
    Data(u32, Option<Head>),
    /// A module, and where it was in the end.
    Module(Import, Option<String>),
}

impl What {
    fn limit(&self) -> usize {
        match self {
            What::Base | What::Policy | What::Cookies => px_ipc::page::MAX_URL_BYTES,
            What::Kept => 2 * MAX_ENCODED,
            What::Sheet(..) => MAX_SHEET_BYTES,
            What::Script(..) | What::Module(..) => MAX_SCRIPT_BYTES,
            What::Picture(..) => MAX_PICTURE_BYTES,
            What::Font(_) => MAX_FONT_BYTES,
            What::Data(..) => MAX_DATA_BYTES,
        }
    }

    fn is_rule(&self) -> bool {
        matches!(self, What::Base | What::Policy | What::Cookies | What::Kept)
    }
}

/// A page of which there is more to come.
struct Coming {
    decoder: Decoder,
    /// When its text was last added to, and how long to wait from then on.
    fed: Instant,
    pause: Duration,
    /// When it was last looked through for what it needs, and how long that took.
    looked: (Instant, Duration),
    /// All that is here has been read.
    dry: bool,
}

struct Waiting {
    what: What,
    body: Vec<u8>,
    since: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Stage {
    /// Its bytes are arriving.
    Body,
    /// What it is relative to and may use is being asked.
    Rules,
    Sheets,
    /// It is read, and its scripts run.
    Reading,
    /// It has been read; pictures and fonts are on their way.
    Rest,
    Whole,
}

/// What loading works on.
pub(crate) struct Around<'a> {
    pub live: &'a mut Live,
    pub scripts: &'a mut Option<Scripts>,
    pub means: &'a Means,
    pub out: &'a mut Vec<FromPage>,
}

impl Around<'_> {
    /// Have the page's scripts do something, if it has any.
    fn script<R>(&mut self, f: impl FnOnce(&mut Host) -> R) -> Option<R> {
        let scripts = self.scripts.as_mut()?;
        Some(scripts.with(self.live, f))
    }

    fn tell(&mut self, node: NodeId, event: &str) {
        self.script(|h| h.fire(Target::Node(node), &Fired::plain(event)));
    }
}

/// How far a worker is.
#[derive(Default)]
struct Working {
    /// Its script, when that came with it.
    text: Option<Rc<str>>,
    /// What `importScripts` has asked for: the addresses, and what is fetched for them.
    imports: Vec<(String, Wanted)>,
    /// The number of the module that it is, if it is one.
    module: Option<u32>,
    /// What the page around it says before it can hear.
    unheard: Vec<Vec<u8>>,
    /// It runs, or never will.
    begun: bool,
}

/// What the markup of a page says about it, before anything else is known.
#[derive(Default)]
struct Plan {
    base: Option<String>,
    /// What its `<meta>` elements add to its policy.
    policies: Vec<String>,
    scripts: Vec<Wanted>,
    /// Something in it runs.
    runs: bool,
    /// How much of its address goes along with what it asks for (`<meta name=referrer>`).
    refers: Option<ReferrerPolicy>,
}

/// See the module documentation.
pub struct Load {
    page: PageId,
    shown: Shown,
    content_type: Option<String>,
    name: String,
    /// It has a policy that is asked for.
    policy: bool,
    /// Scripts run in pages like this one.
    scripting: bool,
    /// Where it is.
    pub(crate) address: String,
    /// What the elements of these pictures and stylesheets say about how they are asked for.
    how: HashMap<String, How>,
    /// The pictures that are asked for as their site may refuse it, and those that it did.
    sharing: HashSet<String>,
    refused: HashSet<String>,
    /// Where its server says that it leads by itself (`Refresh`).
    pub(crate) leads_on: Option<String>,
    /// The origin of its scripts.
    origin: Option<String>,
    /// What it is told of the page around it, when it is in a frame.
    pub(crate) within: Option<Within>,
    /// The name of its window, when a script of another page opened that.
    opened: Option<String>,
    /// That page and the number it gave the window, when the two are of one origin and in one
    /// process.
    pub(crate) near: Option<(PageId, u32)>,
    /// What has come of it and has not been read.
    body: Vec<u8>,
    /// How much has come, and since when.
    got: usize,
    since: Option<Instant>,
    /// It was begun, and more of it is to come.
    coming: Option<Coming>,
    /// How many of its policies are heeded.
    heeded: usize,
    stage: Stage,
    /// The reader wants no more of it.
    stopped: bool,
    /// It loads what scripts of another page wrote into it.
    written: bool,
    next: u32,
    waiting: BTreeMap<NeedId, Waiting>,
    /// What scripts asked for and have the beginning of.
    going_on: BTreeMap<NeedId, u32>,
    plan: Plan,
    /// The document, until it is known whether scripts are to run in it.
    ahead: Option<Document>,
    // Stylesheets.
    /// Those of the next level.
    below: Vec<String>,
    asked: HashSet<String>,
    /// The texts of those in the page whose imports have been looked at.
    known_styles: HashSet<String>,
    // Scripts.
    reader: Option<Reader>,
    /// Those asked for: `None` while on its way, and then its text, if there is one.
    files: HashMap<Wanted, Option<Option<Rc<str>>>>,
    /// Those of other sites that have not said that the page may read them.
    strangers: HashSet<String>,
    /// What reading waits for.
    blocks: Option<Due>,
    /// To be run when the page has been read, in order.
    deferred: VecDeque<Due>,
    /// To be run in order.
    ordered: VecDeque<Due>,
    /// To be run when they are here.
    whenever: Vec<Due>,
    // Pictures and fonts.
    pictures: HashSet<String>,
    /// Those of them that the page does not wait for.
    unhurried: HashSet<String>,
    work: Working,
    /// Those there are none of.
    lost: HashSet<String>,
    /// Pictures that script made and put nowhere yet.
    loose: Vec<NodeId>,
    /// What each picture and link has been told of.
    told: HashMap<NodeId, String>,
    decls: Vec<FontFaceDecl>,
    /// What was declared when they were last asked for.
    known_faces: Vec<FontFaceDecl>,
    fonts: HashMap<String, Option<Vec<u8>>>,
    fonts_since: Option<Instant>,
    /// The bytes of the pixels that are kept, and how many of those and of pictures there
    /// have to be for the next look at which of them are needed.
    pixels: usize,
    enough: (usize, usize),
    pub title: String,
    pub source: String,
}

/// Whether the head of a page is over in what there is of it, so that everything is there that it
/// says of the page as a whole.
fn has_a_head(body: &[u8]) -> bool {
    let head = body.get(..body.len().min(MAX_HEAD_BYTES));
    let mut tags = head.unwrap_or_default().split(|b| *b == b'<').skip(1);
    tags.any(|t| {
        let is = |name: &[u8]| {
            let (start, next) = (t.get(..name.len()), t.get(name.len()));
            start.is_some_and(|s| s.eq_ignore_ascii_case(name))
                && next.is_some_and(|n| matches!(n, b'>' | b' ' | b'\n' | b'\t' | b'\r'))
        };
        is(b"/head") || is(b"body")
    })
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// A page that says why there is none.
pub(crate) fn cannot(why: &str) -> String {
    format!(
        "<!doctype html><title>{0}</title><body style=\"padding: 32px 40px\"><p>{0}</p>",
        escape(why)
    )
}

fn attr<'a>(node: &'a Node, name: &str) -> Option<&'a str> {
    node.attribute(name)
}

/// The `Wanted` of a `<script src>`.
/// What a worker wants to run: itself, or something that it takes in.
/// What the element of a picture or a stylesheet says about how it is asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct How {
    /// `referrerpolicy`.
    refers: Option<ReferrerPolicy>,
    /// `crossorigin`: whether with cookies.
    cors: Option<bool>,
}

impl How {
    fn of(node: &Node) -> How {
        How {
            refers: attr(node, "referrerpolicy").and_then(referrer::parse_attribute),
            cors: attr(node, "crossorigin")
                .map(|c| c.trim().eq_ignore_ascii_case("use-credentials")),
        }
    }

    fn says_nothing(self) -> bool {
        self == How::default()
    }
}

/// What elements ask for that say something about how, but for scripts.
fn said_to_be_asked(arena: &Arena, res: &page::Resources) -> HashMap<String, How> {
    let mut out = HashMap::new();
    for id in arena.with_shadows(arena.document()) {
        let Some(node) = arena.get(id) else { continue };
        let how = How::of(node);
        if how.says_nothing() {
            continue;
        }
        if node.is_html("img") {
            let all = images::candidates(arena, id, images::PLAN);
            out.extend(all.iter().filter_map(|r| Some((res.key(r)?, how))));
        } else if node.is_html("link") {
            let sheet = attr(node, "href").and_then(|h| res.sheet_key(h));
            out.extend(sheet.map(|k| (k, how)));
        }
    }
    out
}

fn wanted_by_work(key: String, works: bool) -> Wanted {
    Wanted {
        key,
        nonce: None,
        integrity: String::new(),
        cors: None,
        parsed: false,
        works,
        refers: None,
    }
}

fn wanted(arena: &Arena, node: NodeId, key: String, parsed: bool) -> Wanted {
    let get = |n: &str| arena.attribute(node, n);
    Wanted {
        key,
        nonce: get("nonce").filter(|n| !n.is_empty()).map(str::to_owned),
        integrity: get("integrity").unwrap_or_default().trim().to_owned(),
        cors: get("crossorigin").map(|c| c.trim().eq_ignore_ascii_case("use-credentials")),
        parsed,
        works: false,
        refers: get("referrerpolicy").and_then(referrer::parse_attribute),
    }
}

impl Plan {
    fn of(arena: &Arena) -> Plan {
        let mut out = Plan::default();
        for id in arena.with_shadows(arena.document()) {
            let Some(node) = arena.get(id) else { continue };
            let Some(attrs) = node.attrs() else { continue };
            out.runs |= attrs.iter().any(|a| {
                let name = &*a.name.local;
                // What these say to do is done as if by a script of the page.
                matches!(name, "popovertarget" | "commandfor")
                    || name.starts_with("on")
                    || matches!(name, "href" | "action" | "formaction") && is_script(&a.value)
            });
            if node.is_html("base") && out.base.is_none() {
                out.base = attr(node, "href").map(str::to_owned);
            } else if node.is_html("script") {
                let kind = kind_of_script(arena, id);
                out.runs |= kind != ScriptKind::Other;
                // The old one of two, for browsers that know no modules.
                if kind != ScriptKind::Classic || attr(node, "nomodule").is_some() {
                    continue;
                }
                if let Some(src) = attr(node, "src").filter(|s| !s.trim().is_empty()) {
                    out.scripts.push(wanted(arena, id, src.to_owned(), true));
                }
            } else if node.is_html("meta")
                && attr(node, "name").is_some_and(|n| n.trim().eq_ignore_ascii_case("referrer"))
            {
                // The last that says anything counts.
                let said = attr(node, "content").and_then(referrer::parse_meta_content);
                out.refers = said.or(out.refers);
            } else if node.is_html("meta")
                && attr(node, "http-equiv")
                    .is_some_and(|h| h.trim().eq_ignore_ascii_case("content-security-policy"))
            {
                out.policies
                    .extend(attr(node, "content").map(str::to_owned));
            }
        }
        out
    }
}

/// What the scripts have kept, as the window says it.
fn stores_of(mut said: &[u8]) -> Option<px_script::Stores> {
    let (tab, site) = (Area::from_bytes(&mut said)?, Area::from_bytes(&mut said)?);
    Some(px_script::Stores::new(tab, site))
}

/// Whether an address is a script to run (`javascript:`).
pub(crate) fn is_script(address: &str) -> bool {
    let start: String = address
        .trim_start_matches(|c: char| c <= ' ')
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .take(11)
        .collect();
    start.eq_ignore_ascii_case("javascript:")
}

/// Whether there is something in the document to look at yet.
fn shows(arena: &Arena) -> bool {
    let mut all = arena.descendants(arena.document());
    let Some(body) = all.find(|n| arena.get(*n).is_some_and(|n| n.is_html("body"))) else {
        return false;
    };
    let quiet = ["script", "style", "link", "template", "noscript", "meta"];
    arena.child_ids(body).any(|n| {
        arena.get(n).is_some_and(|n| match n.text() {
            Some(t) => !t.trim().is_empty(),
            None => n.is_element() && !quiet.iter().any(|q| n.is_html(q)),
        })
    })
}

/// What a script asks for, as it is said to the other side.
pub(crate) fn need_of(page: PageId, asked: Asked) -> Option<(Vec<FromPage>, Fetch)> {
    if asked.body.len() > MAX_SENT_BYTES {
        return None;
    }
    let (before, body) = in_pieces(page, asked.body)?;
    let fetch = Fetch {
        method: ShortText::new(asked.method).ok()?,
        url: UrlText::new(asked.address).ok()?,
        headers: HeaderLines::of(&asked.headers)?,
        body,
        mode: match asked.mode {
            RequestMode::SameOrigin => FetchMode::SameOrigin,
            RequestMode::NoCors => FetchMode::NoCors,
            RequestMode::Cors => FetchMode::Cors,
            RequestMode::Navigate => return None,
        },
        credentials: match asked.credentials {
            CredentialsMode::Omit => FetchCredentials::Omit,
            CredentialsMode::SameOrigin => FetchCredentials::SameOrigin,
            CredentialsMode::Include => FetchCredentials::Include,
        },
        redirect: match asked.redirect {
            Redirect::Follow => FetchRedirect::Follow,
            Redirect::Error => FetchRedirect::Error,
            Redirect::Manual => FetchRedirect::Manual,
        },
        referrer: match asked.referrer {
            Referrer::Page => FetchReferrer::Page,
            Referrer::Nobody => FetchReferrer::Nobody,
            Referrer::Address(a) => FetchReferrer::Address(UrlText::new(a).ok()?),
        },
        policy: ShortText::truncated(asked.policy.map_or("", |p| p.as_str()).to_owned()),
        integrity: ShortText::new(asked.integrity).ok()?,
        watched: asked.watched,
        live: asked.live,
        cache: match asked.cache {
            Cached::Default => FetchCache::Default,
            Cached::NoStore => FetchCache::NoStore,
            Cached::Reload => FetchCache::Reload,
            Cached::NoCache => FetchCache::NoCache,
            Cached::ForceCache => FetchCache::ForceCache,
            Cached::OnlyIfCached => FetchCache::OnlyIfCached,
        },
    };
    Some((before, fetch))
}

/// What a script gets that asks for an address that holds what it is for.
pub(crate) fn data_answer(res: &Resources, address: String) -> Option<Answer> {
    let found = res.inside(&address, RequestKind::Fetch, MAX_DATA_BYTES)?;
    let len = address.starts_with("blob:").then_some(found.body.len());
    let len = len.map(|n| ("content-length", n.to_string()));
    let headers = [("content-type", found.kind)].into_iter().chain(len);
    let headers = headers.map(|(n, v)| (n.to_owned(), v.into_bytes()));
    Some(Answer {
        kind: AnswerKind::Basic,
        status: 200,
        status_text: b"OK".to_vec(),
        address,
        redirected: false,
        headers: headers.collect(),
        body: found.body,
        goes_on: false,
    })
}

pub(crate) fn answer_of(head: Head, body: Vec<u8>) -> Answer {
    Answer {
        kind: match head.seen {
            Seen::Own => AnswerKind::Basic,
            Seen::Shared => AnswerKind::Cors,
            Seen::Nothing => AnswerKind::Opaque,
            Seen::Elsewhere => AnswerKind::OpaqueRedirect,
        },
        status: head.status,
        // Newer servers have no words for it, and no page may tell one from another by it.
        status_text: Vec::new(),
        address: head.url.into_string(),
        redirected: head.redirected,
        headers: head.headers.headers(),
        body,
        goes_on: false,
    }
}

impl Load {
    #[must_use]
    pub(crate) fn new(page: PageId, opening: Opening, live: &mut Live) -> Load {
        let mut address = "about:blank".to_owned();
        let (mut policy, mut scripting) = (
            false,
            matches!(opening.shown, Shown::Page | Shown::Work { .. }),
        );
        live.res.still = opening.within.as_ref().is_some_and(|w| w.still);
        match opening.base {
            Base::None => scripting = false,
            Base::Web(url) => {
                policy = true;
                address = url.into_string();
                live.res.base = Some(address.clone());
                live.res.at = Some(address.clone());
            }
            Base::File(path) => {
                let path = path.into_string();
                address = file_url(&path);
                live.res.file = Some(path.into());
            }
        }
        Load {
            page,
            shown: opening.shown,
            content_type: opening.content_type.map(|t| t.into_string()),
            name: opening.name.into_string(),
            policy,
            scripting,
            address,
            how: HashMap::new(),
            sharing: HashSet::new(),
            refused: HashSet::new(),
            leads_on: opening.leads_on.map(ShortText::into_string),
            origin: opening.scripts_of.map(|o| o.into_string()),
            within: opening.within,
            opened: opening.opened.map(ShortText::into_string),
            near: None,
            body: Vec::new(),
            got: 0,
            since: None,
            coming: None,
            heeded: 0,
            stage: Stage::Body,
            stopped: false,
            written: false,
            next: 0,
            waiting: BTreeMap::new(),
            going_on: BTreeMap::new(),
            plan: Plan::default(),
            ahead: None,
            below: Vec::new(),
            asked: HashSet::new(),
            known_styles: HashSet::new(),
            reader: None,
            files: HashMap::new(),
            strangers: HashSet::new(),
            blocks: None,
            deferred: VecDeque::new(),
            ordered: VecDeque::new(),
            whenever: Vec::new(),
            pictures: HashSet::new(),
            unhurried: HashSet::new(),
            work: Working::default(),
            lost: HashSet::new(),
            loose: Vec::new(),
            told: HashMap::new(),
            decls: Vec::new(),
            known_faces: Vec::new(),
            fonts: HashMap::new(),
            fonts_since: None,
            pixels: 0,
            enough: (images::ENOUGH_BYTES, images::MAX_IMAGES),
            title: String::new(),
            source: String::new(),
        }
    }

    /// Nothing more of it will come, but for what its scripts ask for.
    #[must_use]
    pub fn is_whole(&self) -> bool {
        self.stage == Stage::Whole
    }

    /// It is a document of its own, and not a picture, a text or a script at work.
    pub(crate) fn is_page(&self) -> bool {
        matches!(self.shown, Shown::Page)
    }

    /// When to look at the clock again ([`Load::late`]).
    #[must_use]
    pub fn wakes(&self) -> Option<Duration> {
        let fonts = self.fonts_wait();
        let body = match &self.coming {
            Some(c) if !self.body.is_empty() => Some(c.pause.saturating_sub(c.fed.elapsed())),
            None if self.may_begin() => {
                let since = self.since.map(|s| s.elapsed()).unwrap_or_default();
                Some(PATIENCE.saturating_sub(since))
            }
            _ => None,
        };
        fonts.into_iter().chain(body).min()
    }

    /// How long its fonts still have, if it waits for any.
    fn fonts_wait(&self) -> Option<Duration> {
        let since = self.fonts_since.filter(|_| self.stage >= Stage::Rest)?;
        Some(FONT_BUDGET.saturating_sub(since.elapsed()))
    }

    /// Whether what has come of it is enough to begin with.
    fn may_begin(&self) -> bool {
        self.stage == Stage::Body
            && self.scripting
            && self.is_page()
            && self.body.len() >= decode::ENOUGH
            && has_a_head(&self.body)
    }

    // -- what arrives -------------------------------------------------------------

    /// More of the page's own bytes.
    pub(crate) fn body(&mut self, bytes: &[u8], last: bool, cx: &mut Around<'_>) {
        if self.stage != Stage::Body && self.coming.is_none() {
            return;
        }
        let room = MAX_PAGE_BYTES.saturating_sub(self.got);
        let bytes = bytes.get(..bytes.len().min(room)).unwrap_or_default();
        self.got += bytes.len();
        self.body.extend_from_slice(bytes);
        self.since.get_or_insert_with(Instant::now);
        if last {
            self.is_here_whole(cx);
        } else {
            self.look_at_body(cx);
        }
    }

    /// No more of it comes.
    fn is_here_whole(&mut self, cx: &mut Around<'_>) {
        let body = std::mem::take(&mut self.body);
        match self.coming.take() {
            None => self.begin(&body, cx),
            Some(mut c) => {
                let text = c.decoder.decode(&body, true).0;
                self.grow(&text, cx);
            }
        }
    }

    /// Begin with what there is of the page, or go on with what has come since, if it is time.
    fn look_at_body(&mut self, cx: &mut Around<'_>) {
        if let Some(c) = &mut self.coming {
            if self.body.is_empty() || c.fed.elapsed() < c.pause {
                return;
            }
            let text = c.decoder.decode(&std::mem::take(&mut self.body), false).0;
            c.pause = (c.pause * 2).min(LONGEST_PAUSE);
            self.grow(&text, cx);
            if let Some(c) = &mut self.coming {
                c.fed = Instant::now();
            }
            return;
        }
        if self.since.is_none_or(|s| s.elapsed() < PATIENCE) || !self.may_begin() {
            return;
        }
        let body = std::mem::take(&mut self.body);
        let (mut decoder, skip) = decode::decoder(&body, self.content_type.as_deref());
        self.source = decoder
            .decode(body.get(skip..).unwrap_or_default(), false)
            .0;
        let now = Instant::now();
        self.coming = Some(Coming {
            decoder,
            fed: now,
            pause: FIRST_PAUSE,
            looked: (now, Duration::ZERO),
            dry: false,
        });
        self.have_source(cx);
    }

    /// This is more of its text.
    fn grow(&mut self, text: &str, cx: &mut Around<'_>) {
        self.source.push_str(text);
        let more = self.coming.is_some();
        if let Some(r) = &mut self.reader {
            r.have(text, more);
        }
        let began = Instant::now();
        let looks = match &mut self.coming {
            Some(c) => {
                c.dry = false;
                c.looked.0.elapsed() > c.looked.1 * 10
            }
            None => true,
        };
        if looks {
            self.look_ahead(cx);
            if let Some(c) = &mut self.coming {
                c.looked = (Instant::now(), began.elapsed());
            }
        }
        self.advance(cx);
    }

    /// See what there is by now for what the page needs, before it is read.
    fn look_ahead(&mut self, cx: &mut Around<'_>) {
        let Some(doc) = Document::read(&self.source, self.scripting) else {
            return;
        };
        let mut plan = Plan::of(&doc.arena.borrow());
        self.title = title_of(&doc.arena.borrow());
        let runs = plan.runs;
        plan.runs |= self.coming.is_some() || self.is_near();
        if self.stage == Stage::Rules {
            plan.base = None;
            self.plan = plan;
            self.ahead = Some(doc);
            return;
        }
        let live = &mut *cx.live;
        for p in plan.policies.drain(..).skip(self.heeded) {
            self.heeded += 1;
            live.res.rules.add_meta(&p);
        }
        let how = said_to_be_asked(&doc.arena.borrow(), &live.res);
        self.how.extend(how);
        let (links, styles) = sheets_of(&live.res, &doc);
        self.below.extend(links);
        self.look_at_styles(styles, live);
        if self.scripting && plan.runs {
            let pictures = page::pictures_of(&doc, &live.res);
            self.ask_ahead(plan.scripts, cx);
            self.ask_for_sheets(cx);
            for key in pictures {
                self.fetch_picture(key, cx);
            }
        }
        if !self.scripting || !runs && !plan.runs && cx.scripts.is_none() {
            // Nothing in it runs, so it need not be read bit by bit.
            self.plan.runs = false;
            self.reader = None;
            self.ahead = Some(doc);
            self.stage = Stage::Sheets;
        }
    }

    /// One that others may look into is there for their scripts, if it has none.
    fn is_near(&self) -> bool {
        self.near.is_some() || self.within.as_ref().is_some_and(|w| w.of.is_some())
    }

    /// All of it is here: it was empty.
    pub(crate) fn is_there(&mut self, cx: &mut Around<'_>) {
        self.stage = Stage::Whole;
        cx.live.restyle();
        self.advance(cx);
    }

    /// Scripts wrote the page anew where it is, and it loads as any does from here on.
    pub(crate) fn is_written(&mut self, cx: &mut Around<'_>) {
        self.written = true;
        self.stage = Stage::Rest;
        cx.live.restyle();
        self.advance(cx);
    }

    /// See [`crate::view::View::has_kin`].
    pub(crate) fn has_kin(&mut self, cx: &mut Around<'_>) {
        if self.scripting && !self.is_work() && cx.live.doc.is_some() {
            self.begin_scripts(cx);
            let whole = self.stage == Stage::Whole;
            cx.script(|h| {
                if whole {
                    h.is_blank(false);
                }
            });
        }
    }

    /// More of something it asked for.
    pub(crate) fn part(&mut self, id: NeedId, bytes: &[u8], last: bool, cx: &mut Around<'_>) {
        if let Some(asked) = self.going_on.get(&id).copied() {
            if last {
                self.going_on.remove(&id);
            }
            let bytes = bytes.to_vec();
            cx.script(|h| h.more(asked, Some(bytes), last));
            return;
        }
        // What nobody waits for any more is late.
        let Some(w) = self.waiting.get_mut(&id) else {
            return;
        };
        if w.body.len() + bytes.len() > w.what.limit() {
            self.missing(id, cx);
            return;
        }
        w.body.extend_from_slice(bytes);
        if last && let Some(w) = self.waiting.remove(&id) {
            self.take(w.what, Some(w.body), w.since, cx);
            self.advance(cx);
        }
    }

    /// Something it asked for is not to be had.
    pub(crate) fn missing(&mut self, id: NeedId, cx: &mut Around<'_>) {
        if let Some(asked) = self.going_on.remove(&id) {
            cx.script(|h| h.more(asked, None, true));
            return;
        }
        if let Some(w) = self.waiting.remove(&id) {
            self.take(w.what, None, w.since, cx);
            self.advance(cx);
        }
    }

    /// Make do with what is here. No script that has not run yet does.
    pub(crate) fn stop(&mut self, cx: &mut Around<'_>) {
        if self.since.is_some() && (self.stage == Stage::Body || self.coming.is_some()) {
            self.scripting &= self.coming.is_some();
            self.is_here_whole(cx);
        }
        self.stopped = true;
        while let Some((_, w)) = self.waiting.pop_first() {
            self.take(w.what, None, w.since, cx);
        }
        self.below.clear();
        self.blocks = None;
        self.deferred.clear();
        self.ordered.clear();
        self.whenever.clear();
        self.advance(cx);
        // What is asked for from here on is asked for by a page that is there.
        self.stopped = self.stage != Stage::Whole;
    }

    /// Look at the clock: fonts that are not here by now are not coming.
    pub(crate) fn late(&mut self, cx: &mut Around<'_>) {
        self.look_at_body(cx);
        if self.fonts_wait() != Some(Duration::ZERO) {
            return;
        }
        let of_fonts = |w: &Waiting| matches!(w.what, What::Font(_));
        let gone: Vec<NeedId> = self
            .waiting
            .iter()
            .filter(|(_, w)| of_fonts(w))
            .map(|(id, _)| *id)
            .collect();
        self.fonts_since = None;
        for id in gone {
            if let Some(w) = self.waiting.remove(&id) {
                self.take(w.what, None, w.since, cx);
            }
        }
        self.advance(cx);
    }

    /// Ask for something. Returns whether it was: it is not when the page may not have it.
    fn need(&mut self, what: What, need: Need, cx: &mut Around<'_>) -> bool {
        let (kind, nonce, parsed) = match &what {
            What::Base | What::Policy | What::Cookies | What::Kept => (None, None, true),
            What::Sheet(..) => (Some(RequestKind::Style), None, true),
            What::Script(w, _) if w.works => (Some(RequestKind::Worker), None, false),
            What::Script(w, _) => (Some(RequestKind::Script), w.nonce.as_deref(), w.parsed),
            What::Picture(..) => (Some(RequestKind::Image), None, true),
            What::Font(_) => (Some(RequestKind::Font), None, true),
            What::Data(..) if matches!(need, Need::Talk { .. }) => {
                (Some(RequestKind::WebSocket), None, false)
            }
            What::Data(..) => (Some(RequestKind::Fetch), None, false),
            What::Module(i, _) if i.json => (Some(RequestKind::Fetch), None, false),
            What::Module(i, _) => (
                Some(RequestKind::Script),
                i.how.nonce.as_deref(),
                i.how.parsed,
            ),
        };
        let url = match &need {
            Need::Sheet(u, _)
            | Need::Picture(u, _)
            | Need::Font(u)
            | Need::Script { url: u, .. } => u.as_str(),
            Need::Fetch(f) => f.url.as_str(),
            Need::Talk { url, .. } => url.as_str(),
            _ => "",
        };
        let rules = &cx.live.res.rules;
        if self.stopped
            || kind.is_some_and(|k| !rules.may_ask(url, k, &self.address, nonce, parsed))
        {
            return false;
        }
        let id = NeedId(self.next);
        self.next = self.next.wrapping_add(1);
        let page = self.page;
        cx.live.tell_cookies(page, cx.out);
        let refers = match &what {
            What::Sheet(key, _) | What::Picture(key, ..) => {
                self.how.get(key).and_then(|h| h.refers)
            }
            What::Script(w, _) => w.refers,
            _ => None,
        };
        cx.out
            .extend(refers.map(|p| crate::view::refers(page, p, false)));
        cx.out.push(FromPage::Needs { page, id, need });
        self.waiting.insert(
            id,
            Waiting {
                what,
                body: Vec::new(),
                since: Instant::now(),
            },
        );
        true
    }

    fn is_waiting(&self, for_: impl Fn(&What) -> bool) -> bool {
        self.waiting.values().any(|w| for_(&w.what))
    }

    // -- the steps ----------------------------------------------------------------

    fn begin(&mut self, body: &[u8], cx: &mut Around<'_>) {
        self.stage = Stage::Rules;
        let text = || decode_html(body, self.content_type.as_deref());
        self.source = match self.shown {
            Shown::Page => text(),
            Shown::Work { here, .. } => {
                self.work.text =
                    here.then(|| Rc::from(decode_html(body, Some("text/plain; charset=utf-8"))));
                String::new()
            }
            Shown::Text => format!(
                "<!doctype html><title>{}</title><body><pre>{}</pre>",
                escape(&self.name),
                escape(&text())
            ),
            Shown::Picture => {
                self.picture(body, cx.live);
                self.have_document(Document::read(&self.source, false), cx);
                cx.live.ready = true;
                self.stage = Stage::Whole;
                return;
            }
        };
        self.have_source(cx);
    }

    /// Its text is here, or the beginning of it.
    fn have_source(&mut self, cx: &mut Around<'_>) {
        self.stage = Stage::Rules;
        let doc = Document::read(&self.source, self.scripting);
        if let Some(doc) = &doc {
            let arena = doc.arena.borrow();
            self.title = title_of(&arena);
            self.plan = Plan::of(&arena);
            self.plan.runs |= self.is_work() || self.is_near() || self.coming.is_some();
        }
        self.ahead = doc;
        if self.policy {
            self.need(What::Policy, Need::Policy, cx);
            if let Some(href) = self.plan.base.take().and_then(|b| UrlText::new(b).ok()) {
                self.need(What::Base, Need::Base(href), cx);
            }
            if self.scripting && self.plan.runs && !self.is_work() {
                self.need(What::Cookies, Need::Cookies, cx);
                self.need(What::Kept, Need::Kept, cx);
            }
        }
        self.advance(cx);
    }

    /// Have the whole of the document at once.
    fn have_document(&mut self, doc: Option<Document>, cx: &mut Around<'_>) {
        if doc.is_none() {
            self.source = cannot("This page could not be read.");
        }
        let doc = doc.or_else(|| Document::read(&self.source, false));
        if let Some(d) = &doc {
            self.title = title_of(&d.arena.borrow());
        }
        cx.live.read(doc);
    }

    /// A page with nothing on it but a picture.
    fn picture(&mut self, body: &[u8], live: &mut Live) {
        let Some((image, vector)) = images::decode_with_vector(body) else {
            self.source = cannot("This picture could not be read.");
            return;
        };
        let key = live.res.key("").unwrap_or_default();
        let (w, h) = (image.width, image.height);
        if let Some(v) = vector {
            live.res.vectors.insert(key.clone(), v);
        }
        self.source = format!(
            "<!doctype html><title>{} ({w} \u{d7} {h})</title>\
             <body style=\"margin: 0\"><img alt=\"\" style=\"display: block; max-width: 100%; \
             margin: 0 auto\" src=\"{}\">",
            escape(&self.name),
            escape(&key).replace('"', "&quot;"),
        );
        live.res.images.insert(key, image);
    }

    /// Take in an answer: the bytes, or none.
    fn take(&mut self, what: What, body: Option<Vec<u8>>, since: Instant, cx: &mut Around<'_>) {
        let text = |b: Vec<u8>| String::from_utf8(b).ok();
        let live = &mut *cx.live;
        match (what, body) {
            (What::Base, Some(url)) => live.res.base = text(url).or(live.res.base.take()),
            // What nobody would say is not allowed.
            (What::Policy, said) => {
                let said = said.and_then(text);
                live.res.rules = said.map_or_else(Rules::none_known, |t| Rules::read(&t));
            }
            (What::Cookies, said) => live.cookies = said.and_then(text).unwrap_or_default(),
            (What::Kept, said) => live.kept = said.and_then(|b| stores_of(&b)),
            (What::Sheet(key, from), said) => {
                // A server that answers a stylesheet request with a page is not sending
                // a stylesheet.
                let css = said.map(|b| decode_html(&b, None));
                match css.filter(|c| !c.trim_start().starts_with('<')) {
                    Some(css) => {
                        if let Some(from) = from {
                            live.res.came_from.insert(key.clone(), from);
                        }
                        self.sheet(key, css, live);
                    }
                    None => {
                        self.lost.insert(key);
                    }
                }
            }
            (What::Script(w, own), said) => {
                if !own {
                    self.strangers.insert(w.key.clone());
                }
                let said = said.map(|b| Rc::from(decode_html(&b, None)));
                self.files.insert(w, Some(said));
            }
            (What::Picture(key, own, shared), said) => {
                if shared {
                    self.sharing.remove(&key);
                    if said.is_none() {
                        self.refused.insert(key.clone());
                        if !live.res.images.contains_key(&key) {
                            // The reader can see it all the same.
                            self.ask_for_picture(key, None, cx);
                        }
                        return;
                    }
                }
                let picture = said.and_then(|b| images::decode_with_vector(&b));
                if own {
                    live.res.own_pictures.insert(key.clone());
                }
                self.keep(key, picture, live);
                if self.stage == Stage::Whole || cx.scripts.is_some() {
                    cx.live.restyle();
                }
            }
            (What::Font(url), body) => {
                let optional = self.decls.iter().any(|d| {
                    d.display == FontDisplay::Optional && d.sources.iter().any(|s| s.url == url)
                });
                let late = optional && since.elapsed() > OPTIONAL_BUDGET;
                self.fonts.insert(url, body.filter(|_| !late));
            }
            (What::Base, None) => {}
            (What::Module(import, at), body) => {
                let text = body.map(|b| {
                    let text = b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&b);
                    String::from_utf8_lossy(text).into_owned()
                });
                let at = at.unwrap_or_else(|| import.address.clone());
                let said = text.as_deref().map(|t| (t, at.as_str()));
                cx.script(|h| h.module_came(&import.address, import.json, said));
            }
            (What::Data(id, head), body) => {
                let answer = head.zip(body).map(|(head, body)| answer_of(head, body));
                cx.script(|h| h.answered(id, answer));
            }
        }
    }

    fn sheet(&mut self, key: String, css: String, live: &mut Live) {
        self.below
            .extend(import_urls(&css, &live.res.base_of_sheet(&key)));
        live.res.fetched.insert(key, css);
        live.restyle();
    }

    /// Keep a picture while there is room for its pixels.
    fn keep(
        &mut self,
        key: String,
        picture: Option<(
            Arc<px_paint::ImageData>,
            Option<Arc<px_image::svg::Document>>,
        )>,
        live: &mut Live,
    ) {
        let room = images::room_for(self.pixels);
        let picture = picture.map(|(image, vector)| (images::fit(image, room), vector));
        let had = live.res.images.get(&key).map_or(0, |i| i.rgba.len());
        let others = self.pixels.saturating_sub(had);
        let picture =
            picture.filter(|(i, _)| others.saturating_add(i.rgba.len()) <= images::MAX_TOTAL_BYTES);
        let Some((image, vector)) = picture else {
            // What is here of it, made small, is better than nothing.
            if had > 0 {
                return;
            }
            live.res.lost_pictures.insert(key.clone());
            self.lost.insert(key);
            return;
        };
        self.pixels = others.saturating_add(image.rgba.len());
        live.res.small.remove(&key);
        if let Some(v) = vector {
            live.res.vectors.insert(key.clone(), v);
        }
        live.res.images.insert(key, image);
    }

    /// Whether there are so many pictures that it is worth a look which of them are needed.
    pub(crate) fn has_many_pictures(&self) -> bool {
        self.stage >= Stage::Rest
            && (self.pixels > self.enough.0 || self.pictures.len() >= self.enough.1)
    }

    /// Let go of the pictures that nothing shows any more. They may be asked for again.
    pub(crate) fn drop_unused(&mut self, live: &mut Live) {
        let used = live.pictures_in_use();
        let coming: HashSet<&String> = (self.waiting.values())
            .filter_map(|w| match &w.what {
                What::Picture(key, ..) => Some(key),
                _ => None,
            })
            .collect();
        let stays = |key: &String| used.contains_key(key) || coming.contains(key);
        self.pictures.retain(stays);
        self.unhurried.retain(stays);
        let res = &mut live.res;
        // Stylesheets that did not come are among the lost as well.
        self.lost
            .retain(|key| stays(key) || !res.lost_pictures.contains(key));
        res.lost_pictures.retain(stays);
        res.own_pictures.retain(stays);
        res.small.retain(stays);
        res.vectors.retain(|key, _| stays(key));
        res.images.retain(|key, _| stays(key));
        self.pixels = res.images.values().map(|i| i.rgba.len()).sum();
        self.enough = (
            images::ENOUGH_BYTES.max(self.pixels.saturating_add(images::MORE_BYTES)),
            images::MAX_IMAGES.max(self.pictures.len().saturating_add(images::MORE_IMAGES)),
        );
    }

    /// Keep little of the pictures that are far from what is seen, if there are too many
    /// pixels: they come again when they are nearly in sight.
    pub(crate) fn make_small(&mut self, cx: &mut Around<'_>) {
        // Without scripts a page does not get to know how far it is read.
        if self.pixels <= images::ENOUGH_BYTES || cx.scripts.is_none() {
            return;
        }
        for (key, nodes) in cx.live.pictures_far_away() {
            let Some(image) = cx.live.res.images.get_mut(&key) else {
                continue;
            };
            let small = images::fit(Arc::clone(image), images::FAR_PIXELS);
            let less = image.rgba.len().saturating_sub(small.rgba.len());
            if less == 0 {
                continue;
            }
            self.pixels = self.pixels.saturating_sub(less);
            image.clone_from(&small);
            if let Some(laid) = &mut cx.live.laid {
                for node in nodes {
                    laid.show_small(node, &key, &small);
                }
            }
            self.pictures.remove(&key);
            cx.live.res.small.insert(key);
        }
        self.enough.0 = images::ENOUGH_BYTES.max(self.pixels.saturating_add(images::MORE_BYTES));
    }

    /// Whether one more picture may come.
    fn may_have_another(&mut self, live: &mut Live) -> bool {
        if self.pictures.len() >= self.enough.1 {
            self.drop_unused(live);
        }
        self.pictures.len() < images::MAX_IMAGES + MAX_LATER_PICTURES
    }

    /// See whether it is whole now.
    pub(crate) fn go_on(&mut self, cx: &mut Around<'_>) {
        if self.stage >= Stage::Rest {
            self.advance(cx);
        }
    }

    /// Go on as far as that is possible without what is still on its way.
    fn advance(&mut self, cx: &mut Around<'_>) {
        loop {
            match self.stage {
                Stage::Body => return,
                Stage::Rules => {
                    if self.is_waiting(What::is_rule) {
                        return;
                    }
                    let pictures = self.know_the_rules(cx);
                    self.stage = Stage::Sheets;
                    self.ask_for_sheets(cx);
                    // Its scripts may take long.
                    for key in pictures {
                        self.fetch_picture(key, cx);
                    }
                }
                Stage::Sheets => {
                    if self.is_waiting(|w| matches!(w, What::Sheet(..))) {
                        return;
                    }
                    if self.ask_for_sheets(cx) {
                        continue;
                    }
                    if self.scripting && self.plan.runs {
                        self.start_reading(cx);
                        self.stage = Stage::Reading;
                    } else if self.coming.is_some() {
                        return;
                    } else {
                        let doc = self.ahead.take();
                        self.have_document(doc, cx);
                        self.stage = Stage::Rest;
                        self.ask_for_the_rest(cx);
                    }
                }
                Stage::Reading => {
                    if !self.read_on(cx) {
                        return;
                    }
                    self.stage = Stage::Rest;
                    self.ask_for_the_rest(cx);
                }
                Stage::Rest => {
                    self.run_what_is_here(cx);
                    self.see_asked_pictures(cx);
                    self.ask_for_sheets(cx);
                    let due = !self.whenever.is_empty() || !self.ordered.is_empty();
                    // What scripts wait for is nothing the page waits for.
                    let waits = self.is_waiting(|w| match w {
                        What::Data(..) | What::Module(..) => false,
                        What::Picture(key, ..) => !self.unhurried.contains(key),
                        _ => true,
                    });
                    let frames = cx.live.frames_old || cx.live.frames.are_awaited();
                    if due || waits || self.ask_for_fonts(cx) || frames && !self.stopped {
                        self.tell_of_pictures(cx);
                        return;
                    }
                    self.stage = Stage::Whole;
                    cx.live.restyle();
                    self.tell_of_pictures(cx);
                    if self.is_work() {
                        continue;
                    }
                    cx.script(|h| {
                        h.read_so_far(true);
                        h.fire(Target::Window, &Fired::plain("load"));
                        h.fire(Target::Window, &Fired::plain("pageshow"));
                    });
                    if std::mem::take(&mut self.written) {
                        cx.script(Host::is_written);
                    }
                }
                Stage::Whole if self.is_work() => {
                    self.work(cx);
                    return;
                }
                Stage::Whole => {
                    self.run_what_is_here(cx);
                    self.ask_for_sheets(cx);
                    self.ask_for_fonts(cx);
                    self.tell_of_pictures(cx);
                    return;
                }
            }
        }
    }

    /// The policy and the base are known: see what the page may use of its own. Returns the
    /// pictures that a page with scripts can ask for before those have run.
    fn know_the_rules(&mut self, cx: &mut Around<'_>) -> Vec<String> {
        let live = &mut *cx.live;
        for p in self.plan.policies.drain(..) {
            self.heeded += 1;
            live.res.rules.add_meta(&p);
        }
        if self.scripting && !live.res.rules.runs_scripts() {
            self.scripting = false;
            self.ahead = Document::read(&self.source, false);
        }
        let Some(doc) = &self.ahead else {
            return Vec::new();
        };
        if let Some(policy) = self.plan.refers {
            cx.out.push(crate::view::refers(self.page, policy, true));
        }
        self.how = said_to_be_asked(&doc.arena.borrow(), &live.res);
        let pictures = page::pictures_of(doc, &live.res);
        let (links, styles) = sheets_of(&live.res, doc);
        self.below = links;
        self.look_at_styles(styles, live);
        if !self.scripting || !self.plan.runs {
            return Vec::new();
        }
        let scripts = std::mem::take(&mut self.plan.scripts);
        self.ask_ahead(scripts, cx);
        pictures
    }

    /// Ask for scripts that are in the markup and will be met.
    fn ask_ahead(&mut self, scripts: Vec<Wanted>, cx: &mut Around<'_>) {
        for w in scripts {
            if let Some(key) = cx.live.res.key(&w.key) {
                self.fetch_script(Wanted { key, ..w }, cx);
            }
        }
    }

    /// What the stylesheets in the page import.
    fn look_at_styles(&mut self, styles: Vec<String>, live: &Live) {
        let base = live.res.sheet_base();
        for style in styles {
            if !self.known_styles.contains(&style) {
                self.below.extend(import_urls(&style, &base));
                self.known_styles.insert(style);
            }
        }
    }

    /// Ask for the next level of stylesheets. Returns whether there is one.
    fn ask_for_sheets(&mut self, cx: &mut Around<'_>) -> bool {
        let mut any = false;
        while !self.below.is_empty() {
            for href in std::mem::take(&mut self.below) {
                let Some(key) = cx.live.res.sheet_key(&href) else {
                    continue;
                };
                if self.asked.len() >= MAX_SHEETS || !self.asked.insert(key.clone()) {
                    continue;
                }
                any = true;
                if is_inside(&key) {
                    match inline_sheet(&cx.live.res, &key) {
                        Some(css) => self.sheet(key, css, cx.live),
                        None => {
                            self.lost.insert(key);
                        }
                    }
                    continue;
                }
                let url = UrlText::new(key.clone()).ok();
                let what = What::Sheet(key.clone(), None);
                let cors = self.how.get(&key).and_then(|h| h.cors);
                if !url.is_some_and(|u| self.need(what, Need::Sheet(u, cors), cx)) {
                    self.lost.insert(key);
                }
            }
        }
        any
    }

    // -- scripts ------------------------------------------------------------------

    /// Ask for a script, once.
    fn fetch_script(&mut self, w: Wanted, cx: &mut Around<'_>) {
        if self.files.contains_key(&w) {
            return;
        }
        if is_inside(&w.key) {
            let res = &cx.live.res;
            let text = res.inside(&w.key, RequestKind::Script, MAX_SCRIPT_BYTES);
            let text = text.map(|d| Rc::from(decode_html(&d.body, None)));
            self.files.insert(w, Some(text));
            return;
        }
        let need = (|| {
            Some(Need::Script {
                url: UrlText::new(w.key.clone()).ok()?,
                nonce: w.nonce.clone().and_then(|n| ShortText::new(n).ok()),
                integrity: ShortText::new(w.integrity.clone()).ok()?,
                cors: w.cors,
                parsed: w.parsed,
                read_as: if w.works {
                    ReadAs::Work
                } else {
                    ReadAs::Script
                },
            })
        })();
        let room = self.files.len() < MAX_SCRIPTS;
        let asked = need
            .filter(|_| room)
            .is_some_and(|n| self.need(What::Script(w.clone(), true), n, cx));
        self.files.insert(w, (!asked).then_some(None));
    }

    /// Whether a script is here, or will never be.
    fn is_here(&self, due: &Due, cx: &mut Around<'_>) -> bool {
        match &due.of {
            Runs::Nothing => true,
            Runs::Script(w) => self.files.get(w).is_none_or(Option::is_some),
            Runs::Module(id) => cx.script(|h| h.is_module_here(*id)).unwrap_or(true),
        }
    }

    /// Run a script that was fetched, and tell its element how that went. `writes` is for one that the page is read no further before: what it writes is read there.
    fn run(&mut self, due: &Due, writes: bool, cx: &mut Around<'_>) {
        let w = match &due.of {
            Runs::Nothing => None,
            Runs::Script(w) => Some(w),
            Runs::Module(id) => {
                let had = cx.script(|h| h.run_module(*id)).unwrap_or(false);
                let doc = cx.live.doc.as_ref();
                let src = doc.is_some_and(|d| {
                    let arena = d.arena.borrow();
                    arena.attribute(due.node, "src").is_some()
                });
                match (had, src) {
                    (true, false) => {}
                    (true, true) => cx.tell(due.node, "load"),
                    (false, _) => cx.tell(due.node, "error"),
                }
                return;
            }
        };
        let text = w.and_then(|w| self.files.get(w)?.clone()?);
        let met = text.as_ref().and_then(|t| {
            let at = w.map(|w| w.key.as_str());
            if let Some(at) = at.filter(|a| self.strangers.contains(*a)) {
                cx.script(|h| h.is_a_strangers(at));
            }
            if writes {
                return self.run_with_reader(due.node, t, at, cx);
            }
            cx.script(|h| {
                h.run_script(due.node, t, at);
                // Nobody could say where it is to go.
                h.take_written();
            });
            None
        });
        cx.tell(due.node, if text.is_some() { "load" } else { "error" });
        if let Some(met) = met {
            self.met(met, cx);
        }
    }

    /// Run a script, and see to one that it has written.
    fn run_text(&mut self, node: NodeId, text: &str, at: Option<&str>, cx: &mut Around<'_>) {
        if let Some(met) = self.run_with_reader(node, text, at, cx) {
            self.met(met, cx);
        }
    }

    /// Run a script, with what it writes read where it is. Returns the script that reading
    /// stopped at.
    fn run_with_reader(
        &mut self,
        node: NodeId,
        text: &str,
        at: Option<&str>,
        cx: &mut Around<'_>,
    ) -> Option<NodeId> {
        let reader = &mut self.reader;
        let (written, met) = cx.script(|h| {
            h.lend_reader(reader);
            h.run_script(node, text, at);
            let met = h.take_reader().and_then(|(r, met)| {
                *reader = Some(r);
                met
            });
            (h.take_written(), met)
        })?;
        if let Some(r) = reader {
            r.write(&written);
        }
        met
    }

    /// Run the scripts that wait for nothing but themselves.
    fn run_what_is_here(&mut self, cx: &mut Around<'_>) {
        loop {
            let first = self.ordered.front().is_some_and(|d| self.is_here(d, cx));
            let next = match self.whenever.iter().position(|d| self.is_here(d, cx)) {
                Some(i) => Some(self.whenever.remove(i)),
                None if first => self.ordered.pop_front(),
                None => None,
            };
            let Some(due) = next else { return };
            // What one of these writes goes nowhere: nobody could say where.
            let reading = self.stage < Stage::Rest;
            cx.script(|h| h.set_reading(true));
            self.run(&due, false, cx);
            cx.script(|h| h.set_reading(reading));
        }
    }

    /// Get what a script asked for.
    pub(crate) fn fetch(&mut self, asked: Asked, cx: &mut Around<'_>) {
        let id = asked.id;
        if is_inside(&asked.address) {
            let answer = data_answer(&cx.live.res, asked.address);
            cx.script(|h| h.answered(id, answer));
            return;
        }
        // One that is too long to be said is one that cannot be had.
        let done = need_of(self.page, asked).is_some_and(|(before, need)| {
            let done = self.need(What::Data(id, None), Need::Fetch(Box::new(need)), cx);
            if done {
                // It was the last thing said.
                let at = cx.out.len().saturating_sub(1);
                cx.out.splice(at..at, before);
            }
            done
        });
        if !done {
            cx.script(|h| h.answered(id, None));
        }
    }

    /// A script would talk with a server.
    pub(crate) fn talk(&mut self, id: u32, url: String, about: String, cx: &mut Around<'_>) {
        let said = UrlText::new(url).ok().zip(ShortText::new(about).ok());
        let done = said.is_some_and(|(url, protocols)| {
            self.need(What::Data(id, None), Need::Talk { url, protocols }, cx)
        });
        if !done {
            cx.script(|h| h.answered(id, None));
        }
    }

    /// And says this.
    pub(crate) fn say(
        &mut self,
        id: u32,
        word: px_script::Word,
        bytes: &[u8],
        cx: &mut Around<'_>,
    ) {
        let Some((need, _)) = self.going_on.iter().find(|(_, d)| **d == id) else {
            return;
        };
        let mut word = match word {
            px_script::Word::Text => Word::Text,
            px_script::Word::Binary => Word::Binary,
            px_script::Word::Close => Word::Close,
            px_script::Word::Pong => Word::Pong,
        };
        let mut rest = bytes;
        loop {
            let (now, after) = rest.split_at(rest.len().min(MAX_CHUNK_BYTES));
            let Ok(bytes) = Chunk::new(now.to_vec()) else {
                return;
            };
            cx.out.push(FromPage::Say {
                page: self.page,
                need: *need,
                word,
                last: after.is_empty(),
                bytes,
            });
            if after.is_empty() {
                return;
            }
            (rest, word) = (after, Word::More);
        }
    }

    /// The script does not wait for it any more.
    pub(crate) fn forget(&mut self, id: u32, cx: &mut Around<'_>) {
        let is = |w: &Waiting| matches!(w.what, What::Data(d, _) if d == id);
        let need = self.waiting.iter().find(|(_, w)| is(w)).map(|(n, _)| *n);
        let on = || self.going_on.iter().find(|(_, d)| **d == id);
        if let Some(need) = need.or_else(|| on().map(|(n, _)| *n)) {
            self.waiting.remove(&need);
            self.going_on.remove(&need);
            let page = self.page;
            cx.out.push(FromPage::Forget { page, need });
        }
    }

    /// The beginning of what a script asked for.
    pub(crate) fn head(&mut self, need: NeedId, head: Head, cx: &mut Around<'_>) {
        if head.goes_on
            && let Some(What::Data(id, _)) = self.waiting.get(&need).map(|w| &w.what)
        {
            let id = *id;
            self.waiting.remove(&need);
            self.going_on.insert(need, id);
            let mut answer = answer_of(head, Vec::new());
            answer.goes_on = true;
            cx.script(|h| h.answered(id, Some(answer)));
        } else if let Some(w) = self.waiting.get_mut(&need)
            && let What::Data(_, here) = &mut w.what
        {
            *here = Some(head);
        } else if let Some(w) = self.waiting.get_mut(&need)
            && let What::Module(_, at) = &mut w.what
        {
            *at = Some(head.url.into_string());
        } else if let Some(w) = self.waiting.get_mut(&need)
            && let What::Sheet(_, from) = &mut w.what
        {
            *from = Some((head.url.into_string(), head.seen == Seen::Own));
        } else if let Some(w) = self.waiting.get_mut(&need)
            && let What::Picture(_, own, _) = &mut w.what
        {
            *own = head.seen == Seen::Own;
        } else if let Some(w) = self.waiting.get_mut(&need)
            && let What::Script(_, own) = &mut w.what
        {
            *own = head.seen == Seen::Own;
        }
    }

    /// A script that another put into the page.
    pub(crate) fn add_script(
        &mut self,
        node: NodeId,
        address: &str,
        ordered: bool,
        cx: &mut Around<'_>,
    ) {
        if self.stopped {
            return;
        }
        let of = cx.live.res.key(address).and_then(|key| {
            let arena = cx.live.doc.as_ref()?.arena.borrow();
            Some(wanted(&arena, node, key, false))
        });
        if let Some(w) = &of {
            self.fetch_script(w.clone(), cx);
        }
        self.is_due(
            Due {
                node,
                of: of.into(),
            },
            ordered,
        );
    }

    /// A module script that a script put into the page.
    pub(crate) fn add_module_script(
        &mut self,
        node: NodeId,
        id: u32,
        ordered: bool,
        cx: &mut Around<'_>,
    ) {
        if !self.stopped {
            let of = Runs::Module(id);
            self.is_due(Due { node, of }, ordered);
            self.advance(cx);
        }
    }

    /// Get a module.
    pub(crate) fn fetch_module(&mut self, import: Import, cx: &mut Around<'_>) {
        if is_inside(&import.address) {
            let res = &cx.live.res;
            let found = res.inside(&import.address, RequestKind::Script, MAX_SCRIPT_BYTES);
            let body = found.map(|d| d.body);
            self.take(What::Module(import, None), body, Instant::now(), cx);
            self.advance(cx);
            return;
        }
        let need = (|| {
            Some(Need::Script {
                url: UrlText::new(import.address.clone()).ok()?,
                nonce: import
                    .how
                    .nonce
                    .clone()
                    .and_then(|n| ShortText::new(n).ok()),
                integrity: ShortText::new(import.integrity.clone()).ok()?,
                cors: Some(import.how.cookies),
                parsed: import.how.parsed,
                read_as: if import.json {
                    ReadAs::Json
                } else {
                    ReadAs::Module
                },
            })
        })();
        let what = What::Module(import.clone(), None);
        if !need.is_some_and(|n| self.need(what, n, cx)) {
            self.take(What::Module(import, None), None, Instant::now(), cx);
            self.advance(cx);
        }
    }

    /// A script that another put into the page is to run once it is here.
    fn is_due(&mut self, due: Due, ordered: bool) {
        if ordered {
            self.ordered.push_back(due);
        } else {
            self.whenever.push(due);
        }
    }

    fn start_reading(&mut self, cx: &mut Around<'_>) {
        self.ahead = None;
        let arena = Rc::new(RefCell::new(Arena::new()));
        let mut reader = Reader::new(self.source.clone(), Rc::clone(&arena));
        reader.have("", self.coming.is_some());
        self.reader = Some(reader);
        cx.live.read(Some(Document {
            arena,
            quirks: px_css::engine::QuirksMode::NoQuirks,
            scripting: true,
            sheets: crate::sheets::Sheets::default(),
        }));
    }

    fn begin_scripts(&mut self, cx: &mut Around<'_>) {
        if cx.scripts.is_none() && !self.stopped {
            let written = self.within.as_ref().is_some_and(|w| w.written);
            let place = Place {
                // One that is written in another has only what that is relative to.
                address: if written && !self.is_work() {
                    "about:srcdoc"
                } else {
                    &self.address
                },
                base: written.then_some(&self.address),
                origin: self.origin.as_ref(),
                within: self.within.as_ref(),
                opened: self.opened.as_deref(),
                near: self.near,
                is_worker: self.is_work(),
            };
            *cx.scripts = Scripts::new(cx.live, &place, "UTF-8", cx.means);
            cx.live.asked = cx.scripts.is_some();
        }
    }

    // -- a worker -----------------------------------------------------------------

    /// Whether it is a worker, and no page.
    pub(crate) fn is_work(&self) -> bool {
        matches!(self.shown, Shown::Work { .. })
    }

    /// Whether what is said to it is for later, because it is a worker that does not run
    /// yet. It is then kept.
    pub(crate) fn hears_later(&mut self, data: &[u8]) -> bool {
        let later = self.is_work() && !self.work.begun;
        if later {
            self.work.unheard.push(data.to_vec());
        }
        later
    }

    /// Run the script that the worker is, or go on with that.
    fn work(&mut self, cx: &mut Around<'_>) {
        let Shown::Work { module, .. } = self.shown else {
            return;
        };
        if self.work.begun {
            return;
        }
        if let Some(id) = self.work.module {
            if cx.script(|h| h.is_module_here(id)) != Some(false) {
                let had = cx.script(|h| h.run_module(id)) == Some(true);
                self.has_begun(had, cx);
            }
            return;
        }
        let Some(text) = self.text_of_work(cx) else {
            return;
        };
        let Some(text) = text else {
            return self.has_begun(false, cx);
        };
        let at = self.address.clone();
        if module {
            self.work.module = cx.script(|h| h.begin_work(&text, &at)).flatten();
            if self.work.module.is_none() {
                self.has_begun(false, cx);
            }
            return;
        }
        // What it asked for with `importScripts`, once all of that is here.
        let files = &self.files;
        let imports = self.work.imports.iter();
        let here = imports.map(|(at, w)| Some((at.clone(), files.get(w)?.clone()?)));
        let Some(here) = here.collect::<Option<Vec<_>>>() else {
            return;
        };
        if cx.scripts.is_none() {
            self.begin_scripts(cx);
        }
        let began = cx.script(|h| {
            h.have_scripts(here);
            h.work(&text, &at)
        });
        match began {
            Some(px_script::Began::Needs(all)) if self.work.imports.len() < MAX_SCRIPTS => {
                // Nothing of what it did has happened.
                *cx.scripts = None;
                for address in all {
                    let key = cx.live.res.key(&address);
                    let w = wanted_by_work(key.unwrap_or_else(|| address.clone()), false);
                    self.fetch_script(w.clone(), cx);
                    self.work.imports.push((address, w));
                }
                self.work(cx);
            }
            Some(_) => self.has_begun(true, cx),
            None => self.has_begun(false, cx),
        }
    }

    /// The text of the worker's script: nothing while it is on its way, and then the text,
    /// if there is one.
    fn text_of_work(&mut self, cx: &mut Around<'_>) -> Option<Option<Rc<str>>> {
        if let Some(text) = &self.work.text {
            return Some(Some(Rc::clone(text)));
        }
        let w = wanted_by_work(self.address.clone(), true);
        self.fetch_script(w.clone(), cx);
        self.files.get(&w)?.clone()
    }

    /// The worker runs from here on, or there is none.
    fn has_begun(&mut self, had: bool, cx: &mut Around<'_>) {
        self.work.begun = true;
        for data in std::mem::take(&mut self.work.unheard) {
            cx.script(|h| h.posted(px_script::Whom::Around(1), "", &data));
        }
        if !had && let Ok(data) = Raw::new(vec![1]) {
            cx.out.push(FromPage::Post {
                page: self.page,
                whom: Whom::Around(1),
                meant_for: ShortText::truncated("*".to_owned()),
                data,
            });
        }
    }

    /// The page wrote itself anew, so this is what it is now.
    pub(crate) fn begin_again(&mut self, source: String, cx: &mut Around<'_>) {
        self.source = source;
        // What there was to come of the page is not of this one.
        self.coming = None;
        self.body.clear();
        self.blocks = None;
        self.deferred.clear();
        self.ordered.clear();
        self.whenever.clear();
        // Those who asked for these are gone.
        self.waiting
            .retain(|_, w| !matches!(w.what, What::Data(..) | What::Module(..)));
        self.going_on.clear();
        self.start_reading(cx);
        self.stage = Stage::Reading;
        self.advance(cx);
    }

    /// Read on, with every script run where it is. Returns whether all of the page has
    /// been read and everything that waited for that has run.
    fn read_on(&mut self, cx: &mut Around<'_>) -> bool {
        loop {
            self.run_what_is_here(cx);
            if let Some(due) = &self.blocks {
                if !self.is_here(&due.clone(), cx) {
                    self.show_so_far(cx);
                    return false;
                }
                if let Some(due) = self.blocks.take() {
                    self.run(&due, true, cx);
                    continue;
                }
            }
            let Some(reader) = &mut self.reader else {
                break;
            };
            reader.tells(cx.script(|h| h.watches()).unwrap_or(false));
            let pause = reader.read_on();
            let grown = reader.grown();
            if let Some(doc) = &mut cx.live.doc {
                doc.quirks = px_css::engine::quirks_mode_from(reader.quirks_mode());
            }
            // An empty frame has loaded before what comes after it is read.
            let frames = cx.live.doc.as_ref();
            let frames = frames.map(|d| d.arena.borrow_mut().take_frames());
            for f in frames.unwrap_or_default() {
                if cx.live.is_at_once(f) {
                    cx.live.changed();
                    cx.script(px_script::Host::changed);
                    cx.tell(f, "load");
                }
            }
            match pause {
                Pause::More => {
                    let dry = self.coming.as_mut().map(|c| &mut c.dry);
                    if !dry.is_some_and(|d| std::mem::replace(d, true)) {
                        cx.live.changed();
                        cx.script(|h| {
                            h.changed();
                            h.grew(grown);
                        });
                    }
                    self.show_so_far(cx);
                    return false;
                }
                Pause::Script(node) => {
                    if let Some(c) = &mut self.coming {
                        c.dry = false;
                    }
                    if !grown.is_empty() {
                        cx.live.changed();
                        cx.script(|h| {
                            h.changed();
                            h.grew(grown);
                        });
                    }
                    self.met(node, cx);
                }
                Pause::End => {
                    let dom = self.reader.take().map(Reader::finish);
                    if let (Some(dom), Some(doc)) = (dom, &mut cx.live.doc) {
                        doc.quirks = px_css::engine::quirks_mode_of(&dom);
                    }
                    cx.live.changed();
                    // There may have been none until now: a handler in an attribute.
                    self.begin_scripts(cx);
                    cx.script(|h| {
                        h.changed();
                        h.grew(grown);
                        h.read_so_far(false);
                    });
                }
            }
        }
        while let Some(due) = self.deferred.front() {
            if !self.is_here(&due.clone(), cx) {
                self.show_so_far(cx);
                return false;
            }
            if let Some(due) = self.deferred.pop_front() {
                cx.script(|h| h.set_reading(true));
                self.run(&due, false, cx);
                cx.script(|h| h.set_reading(false));
            }
        }
        cx.script(|h| {
            let event = Fired {
                bubbles: true,
                ..Fired::plain("DOMContentLoaded")
            };
            h.fire(Target::Document, &event)
        });
        true
    }

    /// While something is waited for, there may be enough to look at.
    fn show_so_far(&mut self, cx: &mut Around<'_>) {
        if !cx.live.ready
            && let Some(doc) = &cx.live.doc
        {
            cx.live.ready = shows(&doc.arena.borrow());
        }
    }

    /// The end of a `<script>` was read (HTML, "prepare the script element").
    fn met(&mut self, node: NodeId, cx: &mut Around<'_>) {
        cx.live.changed();
        self.begin_scripts(cx);
        cx.script(Host::changed);
        let (Some(doc), false) = (&cx.live.doc, self.stopped) else {
            return;
        };
        let arena = doc.arena.borrow();
        let kind = kind_of_script(&arena, node);
        if kind == ScriptKind::Other || !arena.is_in_page(node) {
            return;
        }
        let has = |n: &str| arena.attribute(node, n).is_some();
        if kind == ScriptKind::Classic && has("nomodule") {
            return;
        }
        let (eager, later) = (has("async"), has("defer"));
        let text = px_dom::text_of(&arena, node);
        let src = arena.attribute(node, "src").map(str::to_owned);
        let nonce = arena.attribute(node, "nonce").map(str::to_owned);
        if src.is_none() && text.is_empty() {
            return;
        }
        let of = src.as_ref().filter(|s| !s.trim().is_empty()).and_then(|s| {
            let key = cx.live.res.key(s)?;
            Some(wanted(&arena, node, key, true))
        });
        drop(arena);
        doc.arena.borrow_mut().start_script(node);
        match kind {
            ScriptKind::Module => {
                if let Some(id) = cx.script(|h| h.begin_module(node)).flatten() {
                    let of = Runs::Module(id);
                    if eager {
                        self.whenever.push(Due { node, of });
                    } else {
                        self.deferred.push_back(Due { node, of });
                    }
                }
                return;
            }
            ScriptKind::ImportMap => {
                if src.is_some() {
                    cx.tell(node, "error");
                } else if cx.live.res.rules.allows_script(&text, nonce.as_deref()) {
                    cx.script(|h| h.add_import_map(&text));
                }
                return;
            }
            ScriptKind::Classic | ScriptKind::Other => {}
        }
        if src.is_none() {
            if cx.live.res.rules.allows_script(&text, nonce.as_deref()) {
                self.run_text(node, &text, None, cx);
            }
            return;
        }
        if let Some(w) = &of {
            self.fetch_script(w.clone(), cx);
        }
        let due = Due {
            node,
            of: of.into(),
        };
        if eager {
            self.whenever.push(due);
        } else if later {
            self.deferred.push_back(due);
        } else {
            self.blocks = Some(due);
        }
    }

    // -- pictures and fonts -------------------------------------------------------

    fn ask_for_the_rest(&mut self, cx: &mut Around<'_>) {
        let live = &mut *cx.live;
        live.ready = true;
        let Some(doc) = &live.doc else { return };
        let (pictures, faces) = page::plan_of(doc, &live.res);
        for key in pictures {
            self.fetch_picture(key, cx);
        }
        self.have_faces(faces, cx);
    }

    /// Ask for a picture, once.
    fn fetch_picture(&mut self, key: String, cx: &mut Around<'_>) {
        let cors = self.how.get(&key).and_then(|h| h.cors);
        if !self.pictures.insert(key.clone()) {
            // One that is here to be looked at may not be here for scripts to read.
            let is_new = !self.sharing.contains(&key) && !self.refused.contains(&key);
            if cors.is_some() && is_new && !cx.live.res.is_own_picture(&key) {
                self.ask_for_picture(key, cors, cx);
            }
            return;
        }
        if is_inside(&key) {
            let picture = images::inline(&cx.live.res, &key);
            self.keep(key, picture, cx.live);
            if self.stage == Stage::Whole {
                cx.live.restyle();
            }
            return;
        }
        self.ask_for_picture(key, cors, cx);
    }

    fn ask_for_picture(&mut self, key: String, cors: Option<bool>, cx: &mut Around<'_>) {
        let url = UrlText::new(key.clone()).ok();
        let what = What::Picture(key.clone(), false, cors.is_some());
        if url.is_some_and(|u| self.need(what, Need::Picture(u, cors), cx)) {
            if cors.is_some() {
                self.sharing.insert(key);
            }
        } else if !cx.live.res.images.contains_key(&key) {
            cx.live.res.lost_pictures.insert(key.clone());
            self.lost.insert(key);
            if self.stage == Stage::Whole {
                cx.live.restyle();
            }
        }
    }

    fn have_faces(&mut self, faces: Vec<FontFaceDecl>, cx: &mut Around<'_>) {
        self.decls = faces;
        if !self.decls.is_empty() {
            self.fonts_since = Some(Instant::now());
            self.ask_for_fonts(cx);
        }
    }

    /// Put together the page's fonts from the files that are here, and ask for those
    /// that are missing for it: of each face the first source that can be used, so the
    /// second is asked for only when the first has failed. Returns whether any is on its
    /// way.
    fn ask_for_fonts(&mut self, cx: &mut Around<'_>) -> bool {
        if self.decls.is_empty() || self.is_waiting(|w| matches!(w, What::Font(_))) {
            return !self.decls.is_empty();
        }
        let in_time = self.fonts_since.is_some();
        loop {
            let (fonts, res) = (&self.fonts, &cx.live.res);
            let mut wanted = Vec::new();
            let mut fetch = |_: &FontFaceDecl, src: &FontSource| -> Option<Vec<u8>> {
                if is_inside(&src.url) {
                    let body = res.inside(&src.url, RequestKind::Font, MAX_FONT_BYTES);
                    return body.map(|d| d.body);
                }
                if let Some(known) = fonts.get(&src.url) {
                    return known.clone();
                }
                wanted.push(src.url.clone());
                None
            };
            let found = build_page_fonts(&self.decls, &mut fetch);
            if wanted.is_empty() {
                cx.live.res.fonts = Arc::new(found);
                self.fonts_since = None;
                self.decls.clear();
                cx.live.restyle();
                return false;
            }
            let mut asked = false;
            for raw in wanted {
                let url = cx.live.res.key(&raw).and_then(|k| UrlText::new(k).ok());
                let what = What::Font(raw.clone());
                if url
                    .filter(|_| in_time)
                    .is_some_and(|u| self.need(what, Need::Font(u), cx))
                {
                    asked = true;
                } else {
                    self.fonts.insert(raw, None);
                }
            }
            if asked {
                return true;
            }
        }
    }

    // -- a page that changes --------------------------------------------------------

    /// The page has been laid out anew after a script changed it: ask for what it needs
    /// now.
    pub(crate) fn look_again(&mut self, cx: &mut Around<'_>) {
        if self.stage < Stage::Rest || self.stopped {
            return;
        }
        let live = &mut *cx.live;
        let Some(doc) = &live.doc else { return };
        let (links, styles) = sheets_of(&live.res, doc);
        self.below.extend(links);
        self.look_at_styles(styles, live);
        let (wants, faces) = live.laid.as_mut().map_or_else(Default::default, |l| {
            (std::mem::take(&mut l.wants), l.faces())
        });
        // Without a script no picture is new, and those there are were asked for.
        let scripted = cx.scripts.is_some();
        for key in wants.into_iter().filter(|_| scripted) {
            if self.may_have_another(cx.live) {
                self.fetch_picture(key, cx);
            }
        }
        if !faces.is_empty() && faces != self.known_faces {
            self.known_faces.clone_from(&faces);
            self.have_faces(faces, cx);
        }
        self.advance(cx);
    }

    /// These could wait, and are nearly in sight now. Nothing waits for them.
    pub(crate) fn fetch_near(&mut self, keys: Vec<String>, cx: &mut Around<'_>) {
        for key in keys {
            if self.stopped || !self.may_have_another(cx.live) {
                return;
            }
            if !self.pictures.contains(&key) {
                self.unhurried.insert(key.clone());
            }
            self.fetch_picture(key, cx);
        }
    }

    /// See to the pictures that scripts gave an address since the last time.
    pub(crate) fn see_asked_pictures(&mut self, cx: &mut Around<'_>) {
        let asked = cx.scripts.as_mut();
        for node in asked.map_or_else(Vec::new, |s| s.host_mut().take_asked_pictures()) {
            self.picture_changed(node, cx);
        }
    }

    /// A script gave a picture an address, wherever the picture is.
    pub(crate) fn picture_changed(&mut self, node: NodeId, cx: &mut Around<'_>) {
        self.told.remove(&node);
        let lazy = |d: &Document| images::is_lazy(&d.arena.borrow(), node);
        if cx.live.doc.as_ref().is_some_and(lazy) {
            return;
        }
        let Some(key) = key_of_picture(cx.live, node) else {
            return;
        };
        if !self.loose.contains(&node) {
            self.loose.push(node);
        }
        if let Some(doc) = &cx.live.doc
            && let Some(node) = doc.arena.borrow().get(node)
        {
            let how = How::of(node);
            if how.says_nothing() {
                self.how.remove(&key);
            } else {
                self.how.insert(key.clone(), how);
            }
        }
        if self.may_have_another(cx.live) {
            self.fetch_picture(key, cx);
        }
    }

    /// Whether a picture or a stylesheet is here, or never will be.
    fn became(&self, key: &str, live: &Live) -> Option<&'static str> {
        let here = live.res.images.contains_key(key) || live.res.fetched.contains_key(key);
        match (here, self.lost.contains(key)) {
            (true, _) => Some("load"),
            (_, true) => Some("error"),
            _ => None,
        }
    }

    /// Tell each picture and each link what became of it, once.
    fn tell_of_pictures(&mut self, cx: &mut Around<'_>) {
        if cx.scripts.is_none() {
            return;
        }
        self.see_asked_pictures(cx);
        let mut news: Vec<(NodeId, String, &'static str)> = Vec::new();
        {
            let live = &*cx.live;
            let Some(doc) = &live.doc else { return };
            let arena = doc.arena.borrow();
            if self.told.len() > MOST_TOLD {
                self.told.retain(|n, _| arena.contains(*n));
            }
            let seen = live.sight_size();
            let window = (images::PLAN.0.min(seen.0.unsigned_abs()), images::PLAN.1);
            let all = arena.with_shadows(arena.document());
            for id in all.chain(self.loose.iter().copied()) {
                let Some(node) = arena.get(id) else { continue };
                let (key, became) = if page::is_picture(node) {
                    let mut keys = live.res.pictures_of(&arena, id, window).into_iter();
                    let Some(key) = keys.next() else {
                        continue;
                    };
                    let shared = attr(node, "crossorigin").is_some();
                    let became = match () {
                        () if shared && self.sharing.contains(&key) => None,
                        () if shared && self.refused.contains(&key) => Some("error"),
                        () => self.became(&key, live),
                    };
                    (key, became)
                } else if node.is_html("link") {
                    match stylesheet_href(node) {
                        Some(href) => {
                            let Some(key) = live.res.sheet_key(href) else {
                                continue;
                            };
                            let became = self.became(&key, live);
                            (key, became)
                        }
                        // One that is for paper, or for later: there is nothing to wait
                        // for, and a page may wait to be told so to put it to use.
                        None if is_hint(node) => ("hint".to_owned(), Some("load")),
                        None => continue,
                    }
                } else {
                    continue;
                };
                if let Some(became) = became
                    && self.told.get(&id) != Some(&key)
                    // It is in the page and among the loose ones.
                    && news.iter().all(|(n, ..)| *n != id)
                {
                    news.push((id, key, became));
                }
            }
        }
        for (id, key, event) in news {
            self.told.insert(id, key);
            self.loose.retain(|n| *n != id);
            cx.tell(id, event);
        }
    }
}

/// A `<link>` that asks for something the page does not show yet.
fn is_hint(node: &Node) -> bool {
    let rel = attr(node, "rel").unwrap_or_default().to_ascii_lowercase();
    rel.split_ascii_whitespace()
        .any(|w| matches!(w, "stylesheet" | "preload" | "prefetch"))
        && attr(node, "disabled").is_none()
}

fn key_of_picture(live: &Live, node: NodeId) -> Option<String> {
    let arena = live.doc.as_ref()?.arena.borrow();
    let all = live.res.pictures_of(&arena, node, images::PLAN);
    all.into_iter().next()
}
