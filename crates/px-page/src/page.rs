//! One page through the engine: parse, style, layout, display list, and a
//! viewport raster at a scroll offset. Also the link boxes, for hit testing.
//!
//! Layout never fetches anything: what a page needs was asked for beforehand
//! ([`crate::load`]) and is in [`Resources`]. It changes nothing either: it works on a
//! copy of the [`Document`], and what it generates goes into the copy.

use std::cell::{OnceCell, RefCell};
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{Hash as _, Hasher as _};
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use px_css::controls::Attention;
use px_css::engine::{QuirksMode, StyleEngine};
use px_css::font_face::FontFaceDecl;
use px_css::media::On;
use px_css::shadow::{Shadows, Sheet};
use px_css::view::StyleRoot;
use px_dom::form::Forms;
use px_layout::block::Before;
use px_layout::geom::{Au, LogicalSize, px};
use px_layout::prose::{PageText, Piece};
use px_layout::scroll::{Moves, Positions, SpaceId};
use px_paint::Rect;
use px_paint::control::Slot;
use px_paint::raster::Canvas;
use px_paint::scene::{Bar, Place, Scene};
use px_script::Stand;

use crate::ahead::Glance;
use crate::boxes::Kept;
use crate::forms::Filling;
use crate::frames::Framed;
use crate::marks::Marks;
use crate::policy::Rules;
use crate::sheets::Sheets;
use px_paint::fonts::LayoutFonts;
use px_paint::frame::Area;
use px_websec::csp::RequestKind;
use px_websec::data_url::DataUrl;
use px_websec::reference::{drive_path, file_url, percent_decode, percent_text};
use px_websec::referrer::ReferrerPolicy;

const AU_PER_PX: i64 = 60;

/// A document as it is now: all of it, or as much as has been read.
pub struct Document {
    pub arena: Rc<RefCell<px_dom::Arena>>,
    pub quirks: QuirksMode,
    /// Its scripts run, so what a `<noscript>` holds is text, and is not shown.
    pub scripting: bool,
    pub(crate) sheets: Sheets,
}

impl Document {
    /// Read a whole document. `None` for one that nests past all measure.
    #[must_use]
    pub fn read(source: &str, scripting: bool) -> Option<Document> {
        let dom = px_dom::parse_with(
            source,
            px_dom::ParseOptions {
                scripting,
                ..Default::default()
            },
        );
        (!dom.abandoned).then(|| Document {
            quirks: px_css::engine::quirks_mode_of(&dom),
            arena: Rc::new(RefCell::new(dom.arena)),
            scripting,
            sheets: Sheets::default(),
        })
    }

    /// A copy to lay out, and its controls as the markup leaves them.
    pub(crate) fn copy(&self) -> Copied {
        let live = self.arena.borrow();
        let mut arena = live.clone();
        let flat = arena.flatten();
        px_dom::fold::arrange(&mut arena, px_brand::ui::DETAILS);
        let made = if arena.len() == live.len() {
            HashSet::new()
        } else {
            let all = arena.descendants(arena.document());
            all.filter(|n| !live.contains(*n)).collect()
        };
        let mut forms = Forms::read_flat(&arena, &live);
        forms.check_patterns(px_script::pattern::fits);
        Copied {
            arena,
            flat,
            made,
            forms,
        }
    }
}

/// See [`Document::copy`].
pub(crate) struct Copied {
    /// The flat tree: see [`px_dom::shadow`].
    arena: px_dom::Arena,
    flat: px_dom::Flat,
    /// What is in it and not in the document.
    made: HashSet<px_dom::NodeId>,
    pub forms: Forms,
}

/// Where a link is on the unscrolled page, in CSS pixels from its top-left.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkBox {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub href: String,
}

/// Where something starts on the unscrolled page, and what it moves with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Start {
    x: i32,
    pub(crate) y: i32,
    space: SpaceId,
}

/// An element a `#fragment` can name, and how far down the document it starts.
#[derive(Clone, Debug)]
struct Anchor {
    name: String,
    /// Named by its `id`; otherwise by an `<a name>`.
    by_id: bool,
    /// `None` when the element is not rendered: there is nothing to scroll to.
    at: Option<Start>,
}

/// A laid-out document at one viewport width.
pub struct Laid {
    pub width: u32,
    /// The size of the page area it was laid out for.
    pub view: (u32, u32),
    /// Document height in CSS px (the lowest edge of what scrolls with it).
    pub height: i32,
    pub title: String,
    /// The controls of the page as its markup leaves them, where nobody had them already.
    pub forms: Forms,
    /// Whether a stylesheet of the page asks what a control holds (`:checked`,
    /// `:invalid`, ...), so that a change in one is a change in how the page looks.
    pub(crate) reacts: bool,
    /// The dialog that has to be answered before anything else.
    modal: Option<px_dom::NodeId>,
    /// How large it is shown, in percent.
    pub zoom: u32,
    /// The pictures it would show and does not have, as keys ([`Resources::key`]).
    pub(crate) wants: Vec<String>,
    /// Those that can wait until they are nearly in sight, with their elements.
    pub(crate) lazy: Vec<(px_dom::NodeId, String)>,
    /// Elements that are in the layout and not in the document.
    made: HashSet<px_dom::NodeId>,
    /// All of it.
    pub(crate) kept: Kept,
    /// What it takes to show it, once it is asked for: a script may have a page laid out
    /// many times before anybody sees it.
    drawn: OnceCell<Arc<Drawn>>,
    images: px_paint::ImageSet,
    /// What Tab can stop at, if it is rendered.
    can_stop: Vec<px_dom::NodeId>,
    /// What its canvases show.
    boards: HashMap<px_dom::NodeId, Arc<px_paint::ImageData>>,
    /// What its style was worked out with, for the next time.
    pub(crate) engine: Engine,
}

/// What a laid-out document looks like, and what is found in it by looking.
#[derive(Clone, Default)]
pub(crate) struct Drawn {
    scene: Scene,
    anchors: Vec<Anchor>,
    /// Where each node inside an `<a href>` leads.
    links: HashMap<px_dom::NodeId, Arc<Link>>,
    /// Where each thing Tab can stop at is on the unscrolled page.
    stops: HashMap<px_dom::NodeId, (Rect, SpaceId)>,
    /// Its text, for selecting, copying and finding.
    text: PageText,
}

/// The stylesheets of a document, read.
pub(crate) struct Engine {
    /// A number for what went into it.
    of: u64,
    pub style: StyleEngine,
    reacts: bool,
    /// The same, for its shadow trees.
    reacts_inside: bool,
}

/// How a page is drawn.
#[derive(Clone, Copy, Debug, Default)]
pub struct How {
    /// What the reader types goes to it.
    pub active: bool,
    /// What is under it shows through where it draws nothing: it is in a frame.
    pub clear: bool,
}

/// How a page somebody is using is laid out.
#[derive(Clone, Copy, Default)]
pub struct Use<'a> {
    /// What has the keyboard.
    pub on: Attention,
    /// How large it is shown, in percent of its own size. 0 is 100.
    pub zoom: u32,
    /// Its scripts may ask where things are.
    pub asked: bool,
    /// What time it is on its clock, in seconds. Without one nothing in it moves.
    pub now: Option<f64>,
    /// What its scripts play on its elements.
    pub played: &'a [px_css::scripted::Scripted],
    /// What its canvases show.
    pub boards: &'a [(px_dom::NodeId, Arc<px_paint::ImageData>)],
    /// It is put on paper, and nobody sees it.
    pub paper: bool,
}

pub(crate) fn attr<'a>(node: &'a px_dom::Node, local: &str) -> Option<&'a str> {
    node.attrs()?
        .iter()
        .find(|a| &*a.name.local == local)
        .map(|a| &*a.value)
}

/// What a page's subresources resolved to, fetched before layout.
///
/// A local page has `file` (relative stylesheets are read next to it). A web
/// page has `base` (its base URL: the final URL, unless a `<base href>` that its
/// policy allows says otherwise) and `fetched`, the stylesheets the network
/// loader returned keyed by absolute URL; nothing is fetched during layout.
/// `rules` is what its site lets it use of what it has in itself.
#[derive(Clone, Debug, Default)]
pub struct Resources {
    pub file: Option<PathBuf>,
    pub base: Option<String>,
    /// The address of a web page itself, whatever its references are relative to.
    pub at: Option<String>,
    /// It is in a frame that is not to scroll (`scrolling=no`).
    pub still: bool,
    pub fetched: HashMap<String, String>,
    /// Where each of those was in the end, and whether it is of the page's own origin, so
    /// that its scripts may read it. None is known of a file.
    pub came_from: HashMap<String, (String, bool)>,
    pub rules: Rules,
    /// Decoded pictures by key (see [`Resources::key`]): what the image loader
    /// fetched and `px-image` decoded. A picture that failed is simply absent.
    pub images: HashMap<String, Arc<px_paint::ImageData>>,
    /// The keys of those that were made small since nobody was near them.
    pub small: HashSet<String>,
    /// The keys of those that will not come.
    pub lost_pictures: HashSet<String>,
    /// The keys of those that the page's scripts may read.
    pub own_pictures: HashSet<String>,
    /// For a key in `images` that is an SVG: its document, which paint renders
    /// again at the size the picture is drawn (ADR 051).
    pub vectors: HashMap<String, Arc<px_image::svg::Document>>,
    /// Those that were drawn for the page as it was painted last.
    pub drawings: Rc<px_paint::Kept>,
    /// The page's `@font-face` fonts that loaded (see [`crate::fonts`]); empty
    /// when it declares none or none arrived. Layout reads them through
    /// `px_layout::fontset::with_page_fonts`.
    pub fonts: Arc<px_layout::fontset::PageFonts>,
    /// What scripts have given addresses of its own (`URL.createObjectURL`): the kind and
    /// the bytes. Nothing outside the page can be had by one, and nobody else has them.
    pub made: HashMap<String, (String, Arc<[u8]>)>,
    /// Those that were just taken back, for what was asked for before that and is not done
    /// yet: a script has a link pressed and then takes the address back.
    pub gone: HashMap<String, (String, Arc<[u8]>)>,
    /// What addresses of the page came to, for this base: every step of a page that loads asks
    /// for all of them again.
    pub known: Known,
}

/// See [`Resources::known`].
#[derive(Clone, Debug, Default)]
pub struct Known(RefCell<(String, HashMap<String, Option<String>>)>);

/// So many of them are kept.
const MOST_KNOWN: usize = 4096;

/// Where an address in a `<use>` leads.
enum Icons {
    Here,
    /// To the file with this key.
    There(String),
}

/// Whether what an address stands for is in it or in the page already.
pub(crate) fn is_inside(key: &str) -> bool {
    let is_made = |k: &str| k.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("blob:"));
    px_websec::data_url::is_data_url(key) || is_made(key.trim_start())
}

impl Resources {
    /// What an address that reaches nothing stands for, if the site lets the page use it as
    /// this and it is not longer than `most`.
    #[must_use]
    pub fn inside(&self, key: &str, kind: RequestKind, most: usize) -> Option<DataUrl> {
        if !self.rules.allows_inside(key, kind) {
            return None;
        }
        if px_websec::data_url::is_data_url(key) {
            return px_websec::data_url::decode(key, most);
        }
        let (essence, bytes) = self.made.get(key.split('#').next()?)?;
        (bytes.len() <= most).then(|| DataUrl {
            essence: essence.clone(),
            kind: essence.clone(),
            body: bytes.to_vec(),
        })
    }

    /// The file that an address inside the page stands for, to be saved.
    pub(crate) fn file(&self, address: &str) -> Option<(String, Vec<u8>)> {
        if px_websec::data_url::is_data_url(address) {
            let found = px_websec::data_url::decode(address, px_ipc::page::MAX_SENT_BYTES)?;
            return Some((found.essence, found.body));
        }
        let key = address.trim().split('#').next()?;
        let (kind, bytes) = self.made.get(key).or_else(|| self.gone.get(key))?;
        Some((kind.clone(), bytes.to_vec()))
    }

    /// The key a reference to an image goes by: the absolute URL (fragment
    /// dropped) for a web page; for a local page the path of a file at or below
    /// the page's directory, as a string. `None` for anything else: a local page
    /// cannot reach the web, a web page cannot reach `file:`, and `..` does not
    /// leave the directory. A `data:` URL is its own key on every kind of page:
    /// its bytes are in the address, so it reaches nothing.
    #[must_use]
    pub fn key(&self, raw: &str) -> Option<String> {
        if is_inside(raw) {
            return Some(raw.trim().to_string());
        }
        if let Some(base) = &self.base {
            let abs = self.resolved(base, raw)?;
            return Some(abs.split('#').next().unwrap_or("").to_string());
        }
        let page = self.file.as_deref()?;
        let dir = std::path::absolute(page).ok()?.parent()?.to_path_buf();
        let raw = raw.trim();
        let path = if let Some(rest) = raw.strip_prefix("file://") {
            PathBuf::from(drive_path(&percent_decode(rest.split(['#', '?']).next()?)?))
        } else {
            let r = raw.split(['#', '?']).next()?;
            if r.is_empty() || r.contains(':') || r.starts_with('/') || r.contains("..") {
                return None;
            }
            dir.join(percent_decode(r)?)
        };
        let abs = std::path::absolute(&path).ok()?;
        if abs
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
            || !abs.starts_with(&dir)
        {
            return None;
        }
        Some(abs.to_string_lossy().into_owned())
    }

    /// The key of a stylesheet in `fetched`: its absolute URL on the web, the path of a
    /// file for a local page, or the `data:` URL itself.
    #[must_use]
    pub fn sheet_key(&self, href: &str) -> Option<String> {
        match &self.base {
            Some(base) if !is_inside(href) => self.resolved(base, href),
            _ => self.key(href),
        }
    }

    fn resolved(&self, base: &str, raw: &str) -> Option<String> {
        let mut known = self.known.0.borrow_mut();
        if known.0 != base || known.1.len() >= MOST_KNOWN {
            *known = (base.to_owned(), HashMap::new());
        }
        if let Some(url) = known.1.get(raw) {
            return url.clone();
        }
        let url = px_websec::reference::resolve(base, raw);
        known.1.insert(raw.to_owned(), url.clone());
        url
    }

    /// The text of the stylesheet that goes by `key`, and what its own references are
    /// relative to.
    pub(crate) fn sheet(&self, key: &str) -> Option<(String, String)> {
        let css = self.fetched.get(key)?.clone();
        Some((css, self.base_of_sheet(key)))
    }

    /// Whether the scripts of the page may read the stylesheet that goes by `key`.
    pub(crate) fn is_own(&self, key: &str) -> bool {
        self.came_from.get(key).is_some_and(|c| c.1)
    }

    /// Whether the scripts of the page may read the pixels of the picture that goes by
    /// `key`. One that is written into its address is the page's own.
    pub(crate) fn is_own_picture(&self, key: &str) -> bool {
        is_inside(key) || self.own_pictures.contains(key)
    }

    /// The keys of the pictures that an element may show, the best first. What an `<object>`
    /// or an `<embed>` has in it is what a site may forbid by itself.
    pub(crate) fn pictures_of(
        &self,
        arena: &px_dom::Arena,
        id: px_dom::NodeId,
        window: (u32, u32),
    ) -> Vec<String> {
        let embeds = arena.get(id).is_some_and(|n| n.embeds().is_some());
        let all = crate::images::candidates(arena, id, window).into_iter();
        all.filter_map(|raw| self.key(&raw))
            .filter(|key| !embeds || self.may_embed(key))
            .collect()
    }

    /// Whether the site lets the page have what is at an address in an `<object>`.
    pub(crate) fn may_embed(&self, key: &str) -> bool {
        self.rules.allows_embedded(key, self.at.as_deref())
    }

    /// Where the address in a `<use>` leads: only to the page or to what is of its origin
    /// (SVG 2 section 5.6), and what is written into an address is of none.
    fn icons(&self, raw: &str) -> Option<Icons> {
        if px_websec::data_url::is_data_url(raw) {
            return None;
        }
        let key = self.key(raw)?;
        let same = |at: &String| at.split('#').next() == Some(key.as_str());
        if self.at.as_ref().is_some_and(same) {
            return Some(Icons::Here);
        }
        let origin = px_websec::csp::Origin::from_url_str;
        let ours = match &self.at {
            Some(at) => is_inside(&key) || origin(at).same_origin(&origin(&key)),
            None => self.file.is_some(),
        };
        ours.then_some(Icons::There(key))
    }

    /// The file that goes by the key, if it is here and came from where it was asked for.
    fn icons_in(&self, key: &str) -> Option<Arc<px_image::svg::Document>> {
        let ours = self.at.is_none() || self.is_own_picture(key);
        self.vectors.get(key).filter(|_| ours).cloned()
    }

    /// The key of the file that an element shows a part of.
    pub(crate) fn icons_of(&self, node: &px_dom::Node) -> Option<String> {
        match self.icons(px_paint::svg::shows_of(node)?)? {
            Icons::There(key) => Some(key),
            Icons::Here => None,
        }
    }

    /// The text of a stylesheet that another one imports from this address.
    fn imported(&self, url: &str) -> Option<String> {
        Some(self.sheet(&self.sheet_key(url)?)?.0)
    }

    /// What references in the stylesheet that goes by `key` are relative to.
    pub(crate) fn base_of_sheet(&self, key: &str) -> String {
        if let Some((at, _)) = self.came_from.get(key) {
            return at.clone();
        }
        if self.base.is_some() || is_inside(key) {
            key.to_string()
        } else {
            file_url(key)
        }
    }

    /// The URL relative references in an inline `<style>` resolve against: the
    /// document's URL on the web, `file://` + the page's path for a local page.
    pub(crate) fn sheet_base(&self) -> String {
        if let Some(b) = &self.base {
            return b.clone();
        }
        match self
            .file
            .as_deref()
            .and_then(|p| std::path::absolute(p).ok())
        {
            Some(p) => file_url(&p.to_string_lossy()),
            None => "about:page".to_string(),
        }
    }
}

/// Whether an element is an inline stylesheet that applies, and its text.
pub(crate) fn inline_style(
    res: &Resources,
    arena: &px_dom::Arena,
    id: px_dom::NodeId,
) -> Option<String> {
    let node = arena.get(id)?;
    // One that says it is something else is for a script of the page to read.
    let kind = attr(node, "type").unwrap_or_default();
    if !kind.is_empty() && !kind.eq_ignore_ascii_case("text/css") {
        return None;
    }
    let text = px_layout::inline::collect_text(arena, id);
    res.rules
        .allows_style(&text, attr(node, "nonce"))
        .then_some(text)
}

/// A `<link rel=stylesheet>` the engine should apply: not `alternate` unless a script has turned
/// it on, not print-only. Returns its `href`.
pub(crate) fn stylesheet_href(node: &px_dom::Node) -> Option<&str> {
    let rel = attr(node, "rel").unwrap_or("").to_ascii_lowercase();
    let mut words = rel.split_ascii_whitespace();
    if !words.clone().any(|w| w == "stylesheet") {
        return None;
    }
    if words.any(|w| w == "alternate") && !node.script_already_started() {
        return None;
    }
    if attr(node, "media").is_some_and(|m| m.trim().eq_ignore_ascii_case("print")) {
        return None;
    }
    if attr(node, "disabled").is_some() {
        return None;
    }
    attr(node, "href")
}

/// The stylesheets of a document: the `href`s of those it links to and the texts of those
/// it holds that apply, in order.
pub(crate) fn sheets_of(res: &Resources, doc: &Document) -> (Vec<String>, Vec<String>) {
    let arena = &*doc.arena.borrow();
    let (mut links, mut styles) = (Vec::new(), Vec::new());
    for id in arena.with_shadows(arena.document()) {
        let Some(node) = arena.get(id) else { continue };
        match node.element_name().map(|n| n.local.as_ref()) {
            Some("style") => {
                let sheet = doc.sheets.of_element(res, arena, id);
                styles.extend(sheet.map(|s| s.css));
            }
            Some("link") => links.extend(stylesheet_href(node).map(str::to_string)),
            _ => {}
        }
    }
    (links, styles)
}

/// The text of a stylesheet whose address reaches nothing.
pub(crate) fn inline_sheet(res: &Resources, href: &str) -> Option<String> {
    let d = res.inside(href, RequestKind::Style, crate::load::MAX_SHEET_BYTES)?;
    (d.essence == "text/css").then(|| crate::decode::decode_html(&d.body, None))
}

/// What an element looks like before the page says anything.
fn add_ua_sheets(engine: &mut StyleEngine, scripting: bool) {
    engine.add_user_agent_stylesheet(crate::ua::SHEET, "about:ua");
    if scripting {
        engine.add_user_agent_stylesheet("noscript { display: none }", "about:scripting");
    }
    engine.add_user_agent_stylesheet(px_css::controls::SHEET, "about:controls");
}

fn add_sheets(engine: &mut StyleEngine, res: &Resources, all: &[Sheet]) {
    for sheet in all {
        engine.add_author_stylesheet_with_imports(&sheet.css, &sheet.url, &sheet.media, &|u| {
            res.imported(u)
        });
    }
}

/// A number for the stylesheets of a document, the same as long as they are.
fn number_of_sheets(res: &Resources, arena: &px_dom::Arena, h: &mut DefaultHasher) {
    res.fetched.len().hash(h);
    for id in arena.descendants(arena.document()) {
        let Some(node) = arena.get(id) else { continue };
        match node.element_name().map(|n| n.local.as_ref()) {
            Some("style") => {
                for c in arena.child_ids(id) {
                    arena.get(c).and_then(px_dom::Node::text).hash(h);
                }
                attr(node, "nonce").hash(h);
            }
            Some("link") => match stylesheet_href(node) {
                Some(href) => href.hash(h),
                None => continue,
            },
            _ => continue,
        }
        attr(node, "media").hash(h);
    }
}

impl Engine {
    /// Take in what moves on the page.
    fn begin(&mut self, used: Use<'_>) {
        if let Some(now) = used.now {
            self.style.motion.set_now(now);
        }
        self.style.motion.play(used.played.to_vec());
    }

    /// Style a copy of the document. What is in it then that is not in the document comes with
    /// that, where that puts in anything.
    fn dress(
        &self,
        doc: &Document,
        arena: &mut px_dom::Arena,
        forms: &Forms,
        used: Use<'_>,
        shadows: &Shadows,
        was: Option<px_css::restyle::Was<'_>>,
    ) -> Option<(StyleRoot, Vec<px_dom::NodeId>)> {
        let before = arena.len();
        let shadows = shadows.clone();
        let root = self
            .style
            .style_flat_document(arena, forms, used.on, shadows, was)?;
        let mut new = Vec::new();
        if arena.len() != before {
            let live = doc.arena.borrow();
            let all = arena.descendants(arena.document());
            new.extend(all.filter(|n| !live.contains(*n)));
        }
        Some((root, new))
    }

    /// The stylesheets of a document in a window of this size, showing it this large:
    /// `had`, if it is that. What is `kept` of the last layout is of no use without.
    fn of(
        doc: &Document,
        res: &Resources,
        (width, height, zoom): (u32, u32, u32),
        on: On,
        kept: &mut Option<Kept>,
        had: Option<Engine>,
    ) -> Engine {
        let arena = &*doc.arena.borrow();
        let of = Self::number(doc, res, (width, height, zoom), on);
        let motion = match had {
            Some(had) if had.of == of => {
                // What was measured with other fonts is of no use, a length in `ch` included.
                *kept = kept.take().filter(|k| Arc::ptr_eq(&k.fonts, &res.fonts));
                had.style.tidy();
                return had;
            }
            Some(had) => {
                // It holds on to the rules that go now.
                *kept = None;
                let mut m = had.style.motion;
                m.forget_styles();
                m
            }
            None => px_css::motion::Motion::default(),
        };
        // A page shown larger is a page in a smaller window whose every length is longer.
        let media = |px: u32| px as f32 * 100.0 / zoom as f32;
        px_layout::text::measure_letters();
        let mut style = StyleEngine::new_on(on, media(width), media(height), doc.quirks);
        style.motion = motion;
        style.set_base(&res.sheet_base());
        let all = doc.sheets.all(res, arena, arena.document());
        style.with_sheets(|style| {
            add_ua_sheets(style, doc.scripting);
            if zoom != 100 {
                // A drawing is made larger as a whole.
                let back = 10_000.0 / zoom as f32;
                let sheet =
                    format!(":root {{ zoom: {zoom}% }} svg:not(svg *) > * {{ zoom: {back}% }}");
                style.add_user_agent_stylesheet(&sheet, "about:zoom");
            }
            add_sheets(style, res, &all);
        });
        let reacts = reacts(res, &all);
        Engine {
            of,
            style,
            reacts,
            reacts_inside: false,
        }
    }

    /// A number for the rules, the same as long as they are.
    fn number(
        doc: &Document,
        res: &Resources,
        (width, height, zoom): (u32, u32, u32),
        on: On,
    ) -> u64 {
        let mut h = DefaultHasher::new();
        (width, height, zoom, doc.scripting, on == On::Paper).hash(&mut h);
        core::mem::discriminant(&doc.quirks).hash(&mut h);
        number_of_sheets(res, &doc.arena.borrow(), &mut h);
        doc.sheets.version.hash(&mut h);
        res.sheet_base().hash(&mut h);
        h.finish()
    }

    /// The rules of the shadow trees that a document was made flat of.
    fn shadows(&mut self, doc: &Document, res: &Resources, flat: px_dom::Flat) -> Shadows {
        let arena = &*doc.arena.borrow();
        let roots = flat.hosts.keys();
        let all: Vec<_> = roots
            .map(|r| (*r, doc.sheets.all(res, arena, *r)))
            .collect();
        self.reacts_inside = all.iter().any(|(_, s)| reacts(res, s));
        self.style.style_shadows(flat, all, &|u| res.imported(u))
    }
}

pub(crate) fn title_of(arena: &px_dom::Arena) -> String {
    for id in arena.descendants(arena.document()) {
        if let Some(n) = arena.get(id)
            && n.element_name()
                .is_some_and(|q| &*q.local == "title" && &*q.ns == "http://www.w3.org/1999/xhtml")
        {
            let t = px_layout::inline::collect_text(arena, id);
            return t.split_whitespace().collect::<Vec<_>>().join(" ");
        }
    }
    String::new()
}

/// Where a link leads, as it is written.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Link {
    pub href: String,
    /// The window it is for; empty for the page's own.
    pub target: String,
    /// It is for saving what is there (`download`), under this name if it is not empty.
    pub save: Option<String>,
    /// How much of the page's address goes along, where it says.
    pub refers: Option<ReferrerPolicy>,
}

/// What a link says about how much of the page's address goes along.
pub(crate) fn refers_of(node: &px_dom::Node) -> Option<ReferrerPolicy> {
    let rel = attr(node, "rel").unwrap_or_default();
    let mut rel = rel.split_ascii_whitespace();
    if rel.any(|r| r.eq_ignore_ascii_case("noreferrer")) {
        return Some(ReferrerPolicy::NoReferrer);
    }
    attr(node, "referrerpolicy").and_then(px_websec::referrer::parse_attribute)
}

/// The window that everything on a page is for which does not say itself.
pub(crate) fn common_target(arena: &px_dom::Arena) -> String {
    let bases = arena.descendants(arena.document());
    let mut targets = bases.filter_map(|n| {
        let node = arena.get(n).filter(|n| n.is_html("base"))?;
        node.attribute("target").map(str::to_owned)
    });
    targets.next().unwrap_or_default()
}

/// Where every node at or under an `<a href>` leads: the nearest one's `href`.
fn links_of(arena: &px_dom::Arena) -> HashMap<px_dom::NodeId, Arc<Link>> {
    let common = common_target(arena);
    let mut out: HashMap<px_dom::NodeId, Arc<Link>> = HashMap::new();
    for id in arena.descendants(arena.document()) {
        let Some(node) = arena.get(id) else { continue };
        let own = node
            .element_name()
            .filter(|q| matches!(&*q.local, "a" | "area"))
            .and_then(|_| attr(node, "href"))
            .map(|href| {
                Arc::new(Link {
                    href: href.to_owned(),
                    target: attr(node, "target").unwrap_or(&common).to_owned(),
                    save: attr(node, "download").map(str::to_owned),
                    refers: refers_of(node),
                })
            });
        let link = own.or_else(|| out.get(&node.parent()?).cloned());
        if let Some(l) = link {
            out.insert(id, l);
        }
    }
    out
}

/// Every element with an `id`, and every `<a name>`, in document order. `tops` is
/// where each node that made a box or text starts. A rendered element that made
/// neither (an empty `<a id=x></a>` is the common one) starts where the next
/// thing in the document does.
/// The part of a page that an address names, as it is written there or as it is meant (HTML,
/// "find a potential indicated element"). `find` looks for an id, or for the name of an `a`.
pub fn part_named<T>(fragment: &str, find: impl Fn(&str, bool) -> Option<T>) -> Option<T> {
    let any = |name: &str| find(name, true).or_else(|| find(name, false));
    any(fragment).or_else(|| any(&percent_text(fragment)))
}

fn anchors_of(
    arena: &px_dom::Arena,
    root: &StyleRoot,
    tops: &HashMap<px_dom::NodeId, Start>,
    bottom: Start,
    above: impl Fn(px_dom::NodeId) -> i32,
) -> Vec<Anchor> {
    px_css::view::with_dom(arena, root, |dom| {
        let mut out = Vec::new();
        let nodes: Vec<_> = arena.descendants(arena.document()).collect();
        let mut next = bottom;
        for id in nodes.into_iter().rev() {
            if let Some(at) = tops.get(&id) {
                next = *at;
            }
            let Some(node) = arena.get(id) else { continue };
            let mut add = |name: Option<&str>, by_id: bool| {
                if let Some(name) = name.filter(|n| !n.is_empty()) {
                    out.push(Anchor {
                        name: name.to_string(),
                        by_id,
                        at: px_css::paint::is_rendered(dom, id).then(|| Start {
                            y: next.y - above(id),
                            ..next
                        }),
                    });
                }
            };
            add(attr(node, "id"), true);
            if node.element_name().is_some_and(|q| &*q.local == "a") {
                add(attr(node, "name"), false);
            }
        }
        out.reverse();
        out
    })
    .unwrap_or_default()
}

/// How many px of the screen a computed length or a part of `size` is.
fn long_of(text: &str, size: i32, zoom: u32) -> i32 {
    let part = text.strip_suffix('%').and_then(|t| t.parse::<f64>().ok());
    let long = text.strip_suffix("px").and_then(|t| t.parse::<f64>().ok());
    let long = long.map(|n| n * f64::from(zoom) / 100.0);
    let n = part.map(|p| p * f64::from(size) / 100.0).or(long);
    n.unwrap_or(0.0).round() as i32
}

pub(crate) fn px_of(a: Au) -> i32 {
    // Floor for origins, matching the rasterizer's snapping closely enough for
    // a hit box.
    (i64::from(a.0)).div_euclid(AU_PER_PX) as i32
}

fn ceil_px(a: Au) -> i32 {
    ((i64::from(a.0) + AU_PER_PX - 1).div_euclid(AU_PER_PX)) as i32
}

/// Run the pipeline on a page whose scripts do not run. Never panics: an engine panic is
/// reported as an error.
pub fn layout(source: &str, page: &Resources, width: u32, height: u32) -> Result<Laid, String> {
    let doc = Document::read(source, false).ok_or("parse abandoned")?;
    let mut copy = doc.copy();
    let forms = std::mem::take(&mut copy.forms);
    let used = Use::default();
    let begin = Begin::Copied(copy.into(), None);
    let mut laid = lay_out(&doc, begin, &forms, page, (width, height), used, None)?;
    laid.forms = forms;
    Ok(laid)
}

/// A document that has been styled, and what is in that and not in the document.
pub(crate) struct Styled {
    pub arena: px_dom::Arena,
    pub root: StyleRoot,
    made: HashSet<px_dom::NodeId>,
    shadows: Shadows,
}

/// What a layout begins with.
pub(crate) enum Begin {
    /// A copy of the document, and how one of it was styled since the last layout.
    Copied(Box<Copied>, Option<Box<Styled>>),
    /// The document has been styled as it is.
    Styled(Box<Styled>),
}

/// Whether the rules and the fonts of `laid` are still those of the document, so that it can
/// be styled without being laid out.
pub(crate) fn is_by_the_same(laid: &Laid, doc: &Document, page: &Resources) -> bool {
    let by = (laid.view.0, laid.view.1, laid.zoom);
    laid.engine.of == Engine::number(doc, page, by, On::Screen)
        && Arc::ptr_eq(&laid.kept.fonts, &page.fonts)
        && !laid.engine.style.goes_by_sizes()
}

/// Style a document that [`is_by_the_same`] rules as `laid`, and leave it at that. `was` is how
/// it was styled since then.
pub(crate) fn style(
    doc: &Document,
    copy: Copied,
    forms: &Forms,
    page: &Resources,
    used: Use<'_>,
    laid: &mut Laid,
    was: Option<&Styled>,
) -> Option<Styled> {
    let fonts = page.fonts.clone();
    let Copied {
        mut arena,
        flat,
        mut made,
        ..
    } = copy;
    catch_unwind(AssertUnwindSafe(|| {
        px_layout::fontset::with_page_fonts(fonts, || {
            let engine = &mut laid.engine;
            engine.style.tidy();
            engine.begin(used);
            let shadows = engine.shadows(doc, page, flat);
            forms.folds.apply(&mut arena);
            let was = was.map_or_else(|| laid.kept.was(), Styled::was);
            let (root, new) = engine.dress(doc, &mut arena, forms, used, &shadows, Some(was))?;
            made.extend(new);
            Some(Styled {
                arena,
                root,
                made,
                shadows,
            })
        })
    }))
    .ok()
    .flatten()
}

impl Styled {
    fn was(&self) -> px_css::restyle::Was<'_> {
        px_css::restyle::Was {
            arena: &self.arena,
            root: &self.root,
        }
    }
}

/// As [`layout`], for a document somebody is using, whose controls are `forms`. `had` is
/// what its style was worked out with the last time.
pub(crate) fn lay_out(
    doc: &Document,
    begin: Begin,
    forms: &Forms,
    page: &Resources,
    size: (u32, u32),
    used: Use<'_>,
    had: Option<(Option<Kept>, Engine)>,
) -> Result<Laid, String> {
    let fonts = page.fonts.clone();
    catch_unwind(AssertUnwindSafe(|| {
        px_layout::fontset::with_page_fonts(fonts, || {
            layout_inner(doc, begin, forms, page, size, used, had)
        })
    }))
    .map_err(|_| "the engine panicked on this page".to_string())?
}

/// Whether any of the page's own style depends on what a control holds. Read from the
/// text, so it may say yes for a word in a comment, and never no for a selector.
fn reacts(res: &Resources, all: &[Sheet]) -> bool {
    const ASKS: [&str; 9] = [
        ":checked",
        ":indeterminate",
        ":placeholder-shown",
        ":valid",
        ":invalid",
        ":user-valid",
        ":user-invalid",
        ":in-range",
        ":out-of-range",
    ];
    let asks = |css: &str| {
        let css = css.to_ascii_lowercase();
        ASKS.iter().any(|a| css.contains(a))
    };
    all.iter().any(|s| asks(&s.css)) || res.fetched.values().any(|s| asks(s))
}

/// Where the things Tab stops at are: around everything of each that shows.
fn stops_of(
    arena: &px_dom::Arena,
    stops: &[px_dom::NodeId],
    scene: &Scene,
) -> HashMap<px_dom::NodeId, (Rect, SpaceId)> {
    let stops: HashSet<px_dom::NodeId> = stops.iter().copied().collect();
    let mut out: HashMap<px_dom::NodeId, (Rect, SpaceId)> = HashMap::new();
    if stops.is_empty() {
        return out;
    }
    for h in scene.hits() {
        let own = std::iter::once(h.node).chain(arena.ancestors(h.node));
        let Some(stop) = own.into_iter().find(|n| stops.contains(n)) else {
            continue;
        };
        out.entry(stop)
            .and_modify(|(r, s)| {
                if *s == h.space {
                    *r = around(*r, h.rect);
                }
            })
            .or_insert((h.rect, h.space));
    }
    out
}

/// The smallest rectangle with both in it.
fn around(a: Rect, b: Rect) -> Rect {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    Rect {
        x,
        y,
        width: (a.x + a.width).max(b.x + b.width) - x,
        height: (a.y + a.height).max(b.y + b.height) - y,
    }
}

/// How often a page is laid out for one picture of it, for `@container`.
const MAX_ROUNDS: u32 = 6;

fn layout_inner(
    doc: &Document,
    begin: Begin,
    forms: &Forms,
    page: &Resources,
    (width, height): (u32, u32),
    used: Use<'_>,
    had: Option<(Option<Kept>, Engine)>,
) -> Result<Laid, String> {
    let width = width.max(1);
    let height = height.max(1);
    let zoom = if used.zoom == 0 { 100 } else { used.zoom };
    let (mut kept, had) = had.map_or((None, None), |(k, e)| (k, Some(e)));
    let on = if used.paper { On::Paper } else { On::Screen };
    let mut engine = Engine::of(doc, page, (width, height, zoom), on, &mut kept, had);
    engine.begin(used);
    let (mut arena, mut made, shadows, mut done, mut between) = match begin {
        Begin::Copied(copy, styled) => {
            let mut arena = copy.arena;
            let shadows = engine.shadows(doc, page, copy.flat);
            // After the stylesheets: a closed section hides what is in it, not what it says.
            forms.folds.apply(&mut arena);
            // What went by other rules is of no use, as for what is kept.
            let styled = styled.filter(|_| kept.is_some());
            (arena, copy.made, shadows, None, styled)
        }
        Begin::Styled(s) => (s.arena, s.made, s.shadows, Some(s.root), None),
    };
    // What `@container` asks is how large a box is, which is known once it is laid out. One
    // more round for each container in another whose style depends on it, and a page that is
    // drawn again starts with what the last time came to.
    let mut round = 0;
    let (style_root, images, wants, lazy, tree, memo) = loop {
        round += 1;
        let (style_root, new) = match done.take() {
            Some(root) => (root, Vec::new()),
            None => {
                let between = between.take();
                let last = between.as_deref().map(Styled::was);
                let was = last.or_else(|| kept.as_ref().map(Kept::was));
                engine
                    .dress(doc, &mut arena, forms, used, &shadows, was)
                    .ok_or("style resolve failed")?
            }
        };
        // In a page without scripts all come at once (HTML, "lazy loading attributes"), or a
        // server would know from them how far a reader has read.
        let Pictures {
            set: mut images,
            mut sizes,
            ratio_only,
            shapeless,
            wants,
            lazy,
        } = {
            let window = (width * 100 / zoom, height * 100 / zoom);
            image_tables(&arena, &style_root, page, window, doc.scripting)
        };
        images.zoom = zoom;
        images.window = Some((px(width as i32), px(height as i32)));
        images.elements.extend(used.boards.iter().cloned());
        if zoom != 100 {
            for s in sizes.values_mut() {
                let at = |v: u32| (u64::from(v) * u64::from(zoom) / 100).max(1);
                *s = (at(s.0) as u32, at(s.1) as u32);
            }
        }
        let mut controls = px_layout::control::naturals(forms);
        // One that is a picture is laid out and drawn as one.
        controls.retain(|n, _| !sizes.contains_key(n));
        images.controls = forms
            .drawn()
            .filter(|c| controls.contains_key(&c.node))
            .map(|c| (c.node, c.kind))
            .collect();
        images.frames = arena
            .descendants(arena.document())
            .filter(|n| arena.get(*n).is_some_and(|n| n.is_frame()))
            .collect();
        let before = kept.as_ref().and_then(|k| {
            Some(Before {
                arena: &k.arena,
                root: &k.root,
                tree: &k.tree,
                memo: k.memo.as_ref()?,
            })
        });
        let lay = |keep| {
            px_layout::replaced::layout_page(
                &arena,
                &style_root,
                (px(width as i32), Some(px(height as i32))),
                (&sizes, &ratio_only),
                controls.clone(),
                images.frames.union(&shapeless).copied().collect(),
                keep,
            )
        };
        // One that is only looked at once has no next time.
        let keep = used.asked || used.now.is_some();
        let (mut tree, memo) = lay((keep, before)).ok_or("layout failed")?;
        #[cfg(feature = "checked")]
        if before.is_some()
            && let Some((fresh, _)) = lay((false, None))
            && let Some(what) = tree.unlike(&fresh)
        {
            panic!("laid out with a past: {what}");
        }
        if page.still {
            tree.hold_still();
        }
        let sizes = px_layout::block::containers(&arena, &style_root, &tree, zoom);
        if engine.style.set_containers(sizes.into()) && round < MAX_ROUNDS {
            continue;
        }
        made.extend(new);
        break (style_root, images, wants, lazy, tree, memo);
    };

    let size = tree.scroll().document();
    Ok(Laid {
        reacts: engine.reacts || engine.reacts_inside,
        forms: Forms::default(),
        width,
        view: (width, height),
        height: ceil_px(size.block).max(0),
        title: title_of(&arena),
        modal: arena
            .top_layer()
            .filter(|t| t.1 == px_dom::top::Top::Modal)
            .last()
            .map(|t| t.0),
        zoom,
        wants,
        made,
        kept: Kept::new(style_root, arena, (tree, memo), page.fonts.clone()),
        drawn: OnceCell::new(),
        images,
        can_stop: forms.all_stops().to_vec(),
        lazy,
        boards: used.boards.iter().cloned().collect(),
        engine,
    })
}

/// An element that shows the picture its `src` names: `<img>`, or a button that is one.
pub(crate) fn is_picture(node: &px_dom::Node) -> bool {
    node.element_name().is_some_and(|q| &*q.local == "img")
        || matches!(node.embeds(), Some((px_dom::Embeds::Picture, _)))
        || px_dom::form::kind_of(node) == Some(px_dom::form::Kind::Image)
}

/// An element that shows a picture: also a video, whose poster it is.
pub(crate) fn shows_picture(node: &px_dom::Node) -> bool {
    is_picture(node) || node.is_html("video")
}

/// The size a canvas or a video is laid out by when there is no picture to go by: what
/// its attributes say (HTML, "attributes for embedded content and images"), else 300 by
/// 150.
fn stated_size(arena: &px_dom::Arena, id: px_dom::NodeId) -> (u32, u32) {
    let stated = |name: &str| {
        let text = arena.attribute(id, name)?.trim_start();
        let digits = text.strip_prefix('+').unwrap_or(text);
        let end = digits.find(|c: char| !c.is_ascii_digit());
        digits.get(..end.unwrap_or(digits.len()))?.parse().ok()
    };
    let (w, h): (Option<u32>, Option<u32>) = (stated("width"), stated("height"));
    match (w, h) {
        (Some(w), Some(h)) => (w, h),
        // Of a canvas each counts alone; a video has a shape only with both.
        (w, h) if arena.get(id).is_some_and(|n| n.is_html("canvas")) => {
            (w.unwrap_or(300), h.unwrap_or(150))
        }
        _ => (300, 150),
    }
}

/// The distinct `background-image` and `mask-image` URLs the styled document uses, in document
/// order, as the style engine resolved them.
fn background_urls(arena: &px_dom::Arena, root: &StyleRoot) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for id in arena.descendants(arena.document()) {
        for url in px_css::image_style::addresses(root, id) {
            if seen.insert(url.clone()) {
                out.push(url);
            }
        }
    }
    out
}

/// What paint and layout get to know about the pictures of a page.
struct Pictures {
    /// Each `<img>` that has one (the first of its candidates, in preference order, that
    /// was fetched and decoded) and each background URL that has one.
    set: px_paint::ImageSet,
    sizes: BTreeMap<px_dom::NodeId, (u32, u32)>,
    /// Those that have a shape and no size.
    ratio_only: BTreeSet<px_dom::NodeId>,
    /// Those that have no shape.
    shapeless: BTreeSet<px_dom::NodeId>,
    /// What there is none of, by key.
    wants: Vec<String>,
    /// What there is none of yet, and need not be before it is nearly in sight.
    lazy: Vec<(px_dom::NodeId, String)>,
}

fn image_tables(
    arena: &px_dom::Arena,
    root: &StyleRoot,
    res: &Resources,
    window: (u32, u32),
    may_wait: bool,
) -> Pictures {
    let (mut wants, mut lazy) = (Vec::new(), Vec::new());
    let mut set = px_paint::ImageSet {
        kept: Rc::clone(&res.drawings),
        ..px_paint::ImageSet::default()
    };
    let mut sizes = BTreeMap::new();
    let (mut ratio_only, mut shapeless) = (BTreeSet::new(), BTreeSet::new());
    // Inline `<svg>` elements are pictures drawn from the document itself.
    let inline = px_css::view::with_dom(arena, root, |dom| {
        px_paint::svg::inline_images(
            arena,
            &|n| px_css::image_style::text_color(dom, n),
            &|n, place| px_css::svg_style::declarations(dom, n, place),
            &|file| match res.icons(file)? {
                Icons::Here => Some(px_paint::svg::File::Here),
                Icons::There(key) => res.icons_in(&key).map(px_paint::svg::File::There),
            },
            &res.drawings,
        )
    })
    .unwrap_or_default();
    for item in inline {
        sizes.insert(item.node, item.image.natural);
        if item.ratio_only {
            ratio_only.insert(item.node);
        }
        if item.shapeless {
            shapeless.insert(item.node);
        }
        set.vectors.insert(item.node, item.vector);
        set.elements.insert(item.node, item.image);
    }
    for id in arena.descendants(arena.document()) {
        let Some(node) = arena.get(id) else { continue };
        if node.is_html("canvas") || node.is_html("video") {
            sizes.insert(id, stated_size(arena, id));
        }
        let icons = res.icons_of(node);
        wants.extend(icons.filter(|key| !res.images.contains_key(key)));
        if !shows_picture(node) {
            continue;
        }
        let keys = res.pictures_of(arena, id, window);
        // One that is on its way has its room already, and one that nothing is said in the
        // place of has a box all the same (HTML section 15.4.2).
        if node.is_html("img") && !is_told_in_words(node, &keys, res) {
            sizes.insert(id, (0, 0));
        }
        if let Some(best) = keys.first().filter(|k| !res.images.contains_key(*k)) {
            if may_wait && crate::images::is_lazy(arena, id) {
                lazy.push((id, best.clone()));
            } else {
                wants.push(best.clone());
            }
        }
        let found = keys
            .iter()
            .find_map(|k| Some((res.images.get(k)?, res.vectors.get(k), k)));
        if let Some((img, doc, key)) = found {
            if res.small.contains(key) {
                lazy.push((id, key.clone()));
            }
            sizes.insert(id, img.natural);
            set.elements.insert(id, img.clone());
            if let Some(doc) = doc {
                if doc.is_ratio_only() {
                    ratio_only.insert(id);
                }
                if doc.is_shapeless() {
                    shapeless.insert(id);
                }
                set.vectors.insert(
                    id,
                    px_paint::Vector {
                        doc: doc.clone(),
                        color: [0, 0, 0, 255],
                        inline: false,
                    },
                );
            }
        }
    }
    for url in background_urls(arena, root) {
        let Some(key) = res.key(&url) else { continue };
        match res.images.get(&key) {
            Some(img) => {
                if let Some(doc) = res.vectors.get(&key) {
                    let vector = px_paint::Vector {
                        doc: doc.clone(),
                        color: [0, 0, 0, 255],
                        inline: false,
                    };
                    set.url_vectors.insert(url.clone(), vector);
                }
                set.urls.insert(url, img.clone());
            }
            None => wants.push(key),
        }
    }
    Pictures {
        set,
        sizes,
        ratio_only,
        shapeless,
        wants,
        lazy,
    }
}

/// Whether an `<img>` shows what is written in its place.
fn is_told_in_words(img: &px_dom::Node, keys: &[String], res: &Resources) -> bool {
    img.attribute("alt").is_some() && keys.first().is_none_or(|k| res.lost_pictures.contains(k))
}

/// The images a page asks for, as keys (see [`Resources::key`]) in request
/// order: each `<img>`'s preferred candidate, then each `background-image`
/// URL, de-duplicated and capped (see [`crate::images::Wanted`]). Needs the
/// stylesheets in `res` already, because backgrounds come from computed style.
#[must_use]
pub fn image_plan(source: &str, res: &Resources) -> Vec<String> {
    let doc = Document::read(source, false);
    doc.map_or_else(Vec::new, |d| plan_of(&d, res).0)
}

/// The pictures that the markup of a document says are in it, whatever its stylesheets and scripts
/// make of them, but for those that can wait.
pub(crate) fn pictures_of(doc: &Document, res: &Resources) -> Vec<String> {
    let arena = doc.arena.borrow();
    let mut wanted = crate::images::Wanted::default();
    for id in arena.descendants(arena.document()) {
        if arena.get(id).is_some_and(shows_picture)
            && !crate::images::is_lazy(&arena, id)
            && let Some(key) = (res.pictures_of(&arena, id, crate::images::PLAN).into_iter()).next()
        {
            wanted.add(key);
        }
    }
    wanted.keys
}

/// What a document needs once its stylesheets are here, before it is laid out: its
/// pictures, and the `@font-face` rules that have a usable `url()` and are for a text of
/// it, in document order.
pub(crate) fn plan_of(doc: &Document, res: &Resources) -> (Vec<String>, Vec<FontFaceDecl>) {
    let size = (crate::images::PLAN.0, crate::images::PLAN.1, 100);
    let mut engine = Engine::of(doc, res, size, On::Screen, &mut None, None);
    let mut arena = doc.arena.borrow().clone();
    let shadows = engine.shadows(doc, res, arena.flatten());
    let engine = engine.style;
    let faces = engine.font_faces();
    // With what stylesheets put in, which has pictures as well.
    let (forms, on) = (px_dom::form::Forms::read(&arena), Attention::default());
    let Some(style_root) = engine.style_flat_document(&mut arena, &forms, on, shadows, None) else {
        return (Vec::new(), faces);
    };
    let arena = &arena;
    let mut wanted = crate::images::Wanted::default();
    for id in arena.descendants(arena.document()) {
        if let Some(key) = arena.get(id).and_then(|n| res.icons_of(n)) {
            wanted.add(key);
        }
        let is_img = arena.get(id).is_some_and(shows_picture);
        if is_img
            && !(doc.scripting && crate::images::is_lazy(arena, id))
            && let Some(key) = (res.pictures_of(arena, id, crate::images::PLAN).into_iter()).next()
        {
            wanted.add(key);
        }
    }
    for url in background_urls(arena, &style_root) {
        if let Some(key) = res.key(&url) {
            wanted.add(key);
        }
    }
    (wanted.keys, faces_of(arena, &style_root, faces))
}

/// Those of `faces` that the document has text for.
fn faces_of(
    arena: &px_dom::Arena,
    root: &StyleRoot,
    faces: Vec<FontFaceDecl>,
) -> Vec<FontFaceDecl> {
    if faces.is_empty() {
        return faces;
    }
    let uses = px_css::view::with_dom(arena, root, |dom| px_layout::text::font_uses(dom, arena));
    px_layout::fontset::needed(faces, &uses.unwrap_or_default())
}

/// The size of the window's page area as layout measures it.
/// Put a scrolling space at a position.
fn put(tree: &px_layout::scroll::ScrollTree, space: SpaceId, to: (i32, i32), at: &mut Positions) {
    if space == SpaceId::DOCUMENT {
        at.document = to;
    } else if let Some(b) = tree.scroller(space) {
        at.boxes.insert(b.node, to);
    }
}

fn view_size(w: i32, h: i32) -> LogicalSize {
    LogicalSize::new(px(w), px(h))
}

/// A place where something that scrolls may come to rest.
struct Halt {
    at: i32,
    /// From where to where what stands there fills all that is seen. Nowhere if it is
    /// smaller.
    fills: std::ops::RangeInclusive<i32>,
    /// Whether it is not to be passed by (`scroll-snap-stop`).
    stops: bool,
}

/// The nearest to `to` for who comes from `from`: past that, and up to the first that is not
/// to be passed by. Without any it is the nearest of all.
fn nearest(all: &[Halt], to: i32, from: i32) -> Option<i32> {
    let way = (to - from).signum();
    let past = |at: i32| (at - from) * way;
    let stop = all.iter().filter(|s| s.stops && past(s.at) > 0);
    let stop = stop.map(|s| past(s.at)).min().unwrap_or(i32::MAX);
    let on = all.iter().map(|s| s.at);
    let near = |at: &i32| (at - to).abs();
    on.clone()
        .filter(|at| (1..=stop).contains(&past(*at)))
        .min_by_key(near)
        .or_else(|| on.min_by_key(near))
}

/// Whether the text of an element can be selected: the nearest one around it that says so.
fn can_select(
    arena: &px_dom::Arena,
    root: &StyleRoot,
    of: px_dom::NodeId,
    known: &mut HashMap<px_dom::NodeId, bool>,
) -> bool {
    let mut under = Vec::new();
    let mut at = Some(of);
    let mut can = true;
    while let Some(n) = at {
        let said = known.get(&n).copied();
        if let Some(said) = said.or_else(|| StyleEngine::selects(root, n)) {
            can = said;
            break;
        }
        under.push(n);
        at = arena.get(n).and_then(px_dom::Node::parent);
    }
    known.extend(under.into_iter().chain([of]).map(|n| (n, can)));
    can
}

impl Drawn {
    fn of(laid: &Laid) -> Drawn {
        let Kept {
            root, arena, tree, ..
        } = &laid.kept;
        let (images, style, zoom) = (&laid.images, &laid.engine.style, laid.zoom);
        let (width, height) = (laid.view.0 as i32, laid.view.1 as i32);
        let mut tops: HashMap<px_dom::NodeId, Start> = HashMap::new();
        let mut starts = |node: Option<px_dom::NodeId>, at: Start| {
            if let Some(n) = node {
                tops.entry(n)
                    .and_modify(|t| {
                        if at.y < t.y {
                            *t = at;
                        }
                    })
                    .or_insert(at);
            }
        };
        for (_, id) in tree.in_layout_order() {
            let Some(f) = tree.get(id) else { continue };
            let at = Start {
                x: px_of(f.inline_offset),
                y: px_of(f.block_offset),
                space: tree.scroll().space_of(id),
            };
            if !matches!(f.kind, px_layout::fragment::FragmentKind::Line) {
                starts(f.node, at);
            }
            for run in tree.text_runs(id) {
                starts(run.node, at);
            }
        }
        let size = tree.scroll().document();
        let (doc_w, doc_h) = (ceil_px(size.inline).max(0), ceil_px(size.block).max(0));

        let scene = px_paint::build_scene(
            arena,
            root,
            tree,
            px(doc_w.max(width)),
            px(doc_h.max(height)),
            images,
        );
        let bottom = Start {
            x: 0,
            y: doc_h,
            space: SpaceId::DOCUMENT,
        };
        let above = |node, name: &str, high| {
            let text = style.computed(arena, root, node, name);
            long_of(&text, high, zoom)
        };
        let first = arena.children(arena.document()).unwrap_or_default();
        let html = first
            .into_iter()
            .find(|n| arena.get(*n).is_some_and(|n| n.is_html("html")));
        let kept_clear = html.map_or(0, |n| above(n, "scroll-padding-top", height));
        let anchors = anchors_of(arena, root, &tops, bottom, |n| {
            above(n, "scroll-margin-top", 0) + kept_clear
        });
        let mut text = PageText::read(arena, tree);
        let mut known = HashMap::new();
        text.keep_apart(tree, &mut |n| !can_select(arena, root, n, &mut known));
        Drawn {
            stops: laid.with_areas(stops_of(arena, &laid.can_stop, &scene), &scene),
            anchors,
            links: links_of(arena),
            text,
            scene,
        }
    }
}

impl Drawn {
    /// What is at a point of the page area.
    pub(crate) fn node_at(
        &self,
        point: (i32, i32),
        at: &Positions,
        view: (i32, i32),
    ) -> Option<px_dom::NodeId> {
        Some(self.scene.hit(point, at, view_size(view.0, view.1))?.node)
    }

    /// Scroll by `(dx, dy)` px what is under a point: the innermost box there that the
    /// reader can scroll further that way, and otherwise the page. Returns whether
    /// anything moved.
    pub(crate) fn scroll_under(
        &self,
        point: (i32, i32),
        by: (i32, i32),
        at: &mut Positions,
        view: (i32, i32),
    ) -> bool {
        self.scroll_from(self.scroller_at(point, at, view), by, at, view)
    }

    /// The innermost thing that scrolls under a point: a box's content or the page.
    #[must_use]
    pub(crate) fn scroller_at(
        &self,
        point: (i32, i32),
        at: &Positions,
        view: (i32, i32),
    ) -> SpaceId {
        let tree = self.scene.scroll();
        self.scene
            .hit(point, at, view_size(view.0, view.1))
            .and_then(|h| {
                // On the box itself (its border, its background) counts as in it.
                let own = (0..tree.spaces().len()).find_map(|i| match tree.nth(i) {
                    Some((id, Moves::Scroller(b))) if b.node == h.node => Some(id),
                    _ => None,
                });
                own.or_else(|| tree.scrolls_with(h.space))
            })
            .unwrap_or(SpaceId::DOCUMENT)
    }

    /// As [`Laid::scroll_under`], starting from a scrolling space and going outwards.
    pub(crate) fn scroll_from(
        &self,
        from: SpaceId,
        (dx, dy): (i32, i32),
        at: &mut Positions,
        view: (i32, i32),
    ) -> bool {
        let size = view_size(view.0, view.1);
        let tree = self.scene.scroll();
        let mut next = Some(from);
        // Something fixed has nothing outside it that scrolls: the page does.
        let mut page = from == SpaceId::DOCUMENT;
        loop {
            let space = match next {
                Some(s) => s,
                None if !page => SpaceId::DOCUMENT,
                None => return false,
            };
            page |= space == SpaceId::DOCUMENT;
            let hand = tree.by_hand(space);
            let limits = tree.limits(space, size);
            let limit = limits.far();
            let now = tree.position(space, at, size);
            let to = limits.clamp((now.0.saturating_add(dx), now.1.saturating_add(dy)));
            let go = (
                if hand.0 { to.0 } else { now.0 },
                if hand.1 { to.1 } else { now.1 },
            );
            if go != now {
                put(tree, space, go, at);
                return true;
            }
            if let Some(b) = tree.scroller(space)
                && (b.keeps.0 && dx != 0 && limit.0 > 0 || b.keeps.1 && dy != 0 && limit.1 > 0)
            {
                // At its end, where it is the last to move.
                return true;
            }
            next = tree.outside(space);
        }
    }
}

impl Glance {
    /// The page as it was last painted, scrolled to `at`. `None` when a frame comes into
    /// sight, where there is another page.
    pub(crate) fn picture(&self, at: &Positions) -> Option<Canvas> {
        let size = (
            u32::from(self.look.size.0.max(1)),
            u32::from(self.look.size.1.max(1)),
        );
        let marks = Marks {
            chosen: self.chosen,
            finding: None,
            caret: self.caret,
        };
        let mut framed = false;
        let list = self.drawn.scene.draw(
            at,
            view_size(size.0 as i32, size.1 as i32),
            &mut |list, place| match place {
                Place::Control(slot) => self.filling.draw(list, slot, self.look.active),
                Place::Frame(slot) => {
                    framed |= !px_paint::frame::shown(list, slot, size).seen.is_empty();
                }
                Place::Line(line, d) => marks.draw(list, &self.drawn.text, line, d),
            },
        );
        let canvas = px_paint::raster::rasterize_with(&list, size.0, size.1, &LayoutFonts);
        canvas.ok().filter(|_| !framed)
    }
}

impl Laid {
    /// Whether a control is as large as what is in it.
    pub(crate) fn fits_text(&self, node: px_dom::NodeId) -> bool {
        let data = self.kept.root.data();
        let style = data
            .borrow(node)
            .and_then(|d| d.styles.get_primary().cloned());
        style.is_some_and(|s| px_css::lacking::fits_text(&s))
    }

    /// What it looks like, for whoever draws it while a script runs.
    pub(crate) fn shared(&self) -> Arc<Drawn> {
        self.drawn();
        self.drawn.get().map(Arc::clone).unwrap_or_default()
    }

    fn drawn(&self) -> &Drawn {
        self.drawn.get_or_init(|| {
            let fonts = self.kept.fonts.clone();
            catch_unwind(AssertUnwindSafe(|| {
                px_layout::fontset::with_page_fonts(fonts, || Drawn::of(self))
            }))
            // A page that cannot be drawn shows nothing.
            .unwrap_or_default()
            .into()
        })
    }

    /// Its text, for selecting, copying and finding.
    #[must_use]
    pub fn text(&self) -> &PageText {
        &self.drawn().text
    }

    /// The children of an element that are in the document too, and where each is among
    /// those that are laid out.
    fn own_children(&self, node: px_dom::NodeId) -> Vec<usize> {
        let kids = self.kept.arena.children(node).unwrap_or_default();
        let own = kids.iter().enumerate();
        own.filter(|(_, k)| !self.made.contains(k))
            .map(|(i, _)| i)
            .collect()
    }

    /// The byte of the page's text that a place in the document is at.
    pub(crate) fn text_place(&self, node: px_dom::NodeId, offset: usize) -> Option<usize> {
        let arena = &self.kept.arena;
        let offset = if arena.get(node)?.text().is_some() {
            offset
        } else {
            let own = self.own_children(node);
            let after = || own.last().map_or(0, |i| i + 1);
            own.get(offset).copied().unwrap_or_else(after)
        };
        self.text().at_node(arena, node, offset)
    }

    /// The place in the document that a byte of the page's text is at, if that is in this
    /// element.
    pub(crate) fn document_place(
        &self,
        at: usize,
        within: px_dom::NodeId,
    ) -> Option<(px_dom::NodeId, usize)> {
        let arena = &self.kept.arena;
        let (node, offset) = self.text().node_at(arena, at)?;
        if !std::iter::once(node)
            .chain(arena.ancestors(node))
            .any(|n| n == within)
        {
            return None;
        }
        if let Some(live) = self.live(node).filter(|l| *l != node) {
            return Some((live, 0));
        }
        if arena.get(node)?.text().is_some() {
            return Some((node, offset));
        }
        let own = self.own_children(node);
        Some((node, own.iter().filter(|i| **i < offset).count()))
    }

    /// Whether an element shows white space as it is.
    pub(crate) fn keeps_white_space(&self, node: px_dom::NodeId) -> bool {
        let Kept { arena, root, .. } = &self.kept;
        let how = self
            .engine
            .style
            .computed(arena, root, node, "white-space-collapse");
        matches!(how.as_str(), "preserve" | "break-spaces")
    }

    pub(crate) fn caret_color(&self, node: px_dom::NodeId) -> Option<[u8; 4]> {
        let Kept { arena, root, .. } = &self.kept;
        let style = px_css::view::with_dom(arena, root, |dom| {
            px_css::controls::control_style(dom, node, Au(0))
        });
        Some(style??.caret)
    }

    /// The part of the page's text that is in an element.
    pub(crate) fn text_of(&self, node: px_dom::NodeId) -> Option<Range<usize>> {
        self.text().span_of(&self.kept.arena, node)
    }

    /// The byte nearest to a point of the page's text in an element.
    pub(crate) fn text_near(
        &self,
        point: (i32, i32),
        within: &Range<usize>,
        at: &Positions,
        view: (i32, i32),
    ) -> Option<usize> {
        let offsets = self.moves().offsets(at, view_size(view.0, view.1));
        let moved = |s: SpaceId| offsets.get(s.index()).copied().unwrap_or_default();
        let among = |p: &Piece| p.range.start >= within.start && p.range.end <= within.end;
        self.text()
            .nearest((px(point.0), px(point.1)), &moved, &among)
    }

    /// Where the caret is on the screen when it is at a byte.
    pub(crate) fn caret_at(&self, byte: usize, at: &Positions, view: (i32, i32)) -> Option<Rect> {
        let offsets = self.moves().offsets(at, view_size(view.0, view.1));
        let mut on = self.text().pieces().iter().rev();
        let (p, x) = on.find_map(|p| Some((p, p.caret(byte)?)))?;
        let d = offsets.get(p.space.index()).copied().unwrap_or_default();
        Some(Rect {
            x: x + d.0,
            y: p.y + d.1,
            width: px(1),
            height: p.height,
        })
    }

    /// Where a part of the page's text is on the screen: a box for each line, and for each
    /// part of one that runs the other way. One of no text is a caret that has no width.
    pub(crate) fn text_boxes(
        &self,
        range: &Range<usize>,
        at: &Positions,
        view: (i32, i32),
    ) -> Vec<Rect> {
        self.text_boxes_at(range, &self.offsets(at, view))
    }

    /// How far everything that scrolls is moved.
    pub(crate) fn offsets(&self, at: &Positions, view: (i32, i32)) -> Vec<(Au, Au)> {
        self.moves().offsets(at, view_size(view.0, view.1))
    }

    /// [`Self::text_boxes`] of many: `offsets` is what [`Self::offsets`] says.
    pub(crate) fn text_boxes_at(&self, range: &Range<usize>, offsets: &[(Au, Au)]) -> Vec<Rect> {
        let all = self.text().pieces();
        let first = all.partition_point(|p| p.range.end < range.start);
        let on = all.iter().skip(first);
        let on = on.take_while(|p| p.range.start <= range.end);
        let mut out = Vec::new();
        for p in on {
            let d = offsets.get(p.space.index()).copied().unwrap_or_default();
            let spans = match range.is_empty() {
                true => p.caret(range.start).map(|x| (x, x)).into_iter().collect(),
                false => p.boxes(range),
            };
            out.extend(spans.into_iter().map(|(from, to)| Rect {
                x: from + d.0,
                y: p.y + d.1,
                width: to - from,
                height: p.height,
            }));
            if range.is_empty() && !out.is_empty() {
                break;
            }
        }
        out
    }

    /// Scroll so that the caret at a byte is seen.
    pub(crate) fn reveal_caret(&self, byte: usize, at: &mut Positions, view: (i32, i32)) {
        let mut on = self.text().pieces().iter().rev();
        let Some((p, x)) = on.find_map(|p| Some((p, p.caret(byte)?))) else {
            return;
        };
        let rect = Rect {
            x,
            y: p.y,
            width: px(1),
            height: p.height,
        };
        self.reveal_rect(rect, p.space, ([4; 4], [Stand::Nearest; 2]), at, view);
    }

    /// What scrolls with what.
    fn moves(&self) -> &px_layout::scroll::ScrollTree {
        self.kept.tree.scroll()
    }

    /// The element around a node.
    fn parent(&self, node: px_dom::NodeId) -> Option<px_dom::NodeId> {
        self.kept.arena.get(node)?.parent()
    }

    /// The fonts that its stylesheets declare and it has text for. A script that has the page
    /// laid out many times in a turn does not wait for this each time.
    pub(crate) fn faces(&self) -> Vec<FontFaceDecl> {
        let faces = self.engine.style.font_faces();
        faces_of(&self.kept.arena, &self.kept.root, faces)
    }

    /// Show a picture with fewer pixels, which comes again in full when it is nearly in sight.
    pub(crate) fn show_small(
        &mut self,
        node: px_dom::NodeId,
        key: &str,
        now: &Arc<px_paint::ImageData>,
    ) {
        if let Some(had) = self.images.elements.get_mut(&node) {
            let drawn = self.drawn.get_mut();
            let drawn = drawn.map(|d| &mut Arc::make_mut(d).scene.list.images);
            for shown in drawn.into_iter().flatten() {
                if Arc::ptr_eq(shown, had) {
                    *shown = Arc::clone(now);
                }
            }
            *had = Arc::clone(now);
        }
        self.lazy.push((node, key.to_owned()));
    }

    /// The addresses of the pictures that stylesheets show, as they are written there.
    pub(crate) fn urls(&self) -> impl Iterator<Item = &String> {
        self.images.urls.keys()
    }

    /// Show something else on a canvas. Whether that could be done: not when it is another
    /// size than it was, or showed nothing.
    pub(crate) fn show_board(
        &mut self,
        node: px_dom::NodeId,
        now: &Arc<px_paint::ImageData>,
    ) -> bool {
        let Some(had) = self.boards.get_mut(&node) else {
            return self.kept.arena.get(node).is_none();
        };
        if (had.width, had.height) != (now.width, now.height) {
            return false;
        }
        let elements = self.images.elements.values_mut();
        let drawn = self.drawn.get_mut();
        let drawn = drawn.map(|d| &mut Arc::make_mut(d).scene.list.images);
        for shown in elements.chain(drawn.into_iter().flatten()) {
            if Arc::ptr_eq(shown, had) {
                *shown = Arc::clone(now);
            }
        }
        *had = Arc::clone(now);
        true
    }

    /// Where the page's links are, bottom first.
    #[must_use]
    pub fn links(&self) -> Vec<LinkBox> {
        let hits = self.drawn().scene.hits().iter();
        hits.filter_map(|h| {
            let (x, y) = (px_of(h.rect.x), px_of(h.rect.y));
            Some(LinkBox {
                x,
                y,
                w: ceil_px(Au(h.rect.x.0.saturating_add(h.rect.width.0))) - x,
                h: ceil_px(Au(h.rect.y.0.saturating_add(h.rect.height.0))) - y,
                href: self.link(h.node)?.href.clone(),
            })
        })
        .collect()
    }

    /// The link the reader sees at a point of the page area, which is `view` px large
    /// and scrolled to `at`.
    #[must_use]
    pub fn link_at(&self, point: (i32, i32), at: &Positions, view: (i32, i32)) -> Option<&Link> {
        self.link(self.node_at(point, at, view)?)
    }

    /// What the page says the pointer is to look like at a point, if it says it.
    pub(crate) fn pointing_at(
        &self,
        point: (i32, i32),
        at: &Positions,
        view: (i32, i32),
    ) -> Option<px_css::paint::Pointing> {
        let hit = self
            .drawn()
            .scene
            .hit(point, at, view_size(view.0, view.1))?
            .node;
        let up = |n: &px_dom::NodeId| self.kept.arena.get(*n)?.parent();
        let element = std::iter::successors(Some(hit), up).find(|n| {
            self.kept
                .arena
                .get(*n)
                .is_some_and(px_dom::Node::is_element)
        })?;
        px_css::view::with_dom(&self.kept.arena, &self.kept.root, |dom| {
            px_css::paint::pointing(dom, element)
        })?
    }

    /// The boxes around a point that the reader may make larger, and which ways, the inner
    /// ones first.
    pub(crate) fn growing_at(
        &self,
        point: (i32, i32),
        at: &Positions,
        view: (i32, i32),
    ) -> Vec<(px_dom::NodeId, (bool, bool))> {
        let hit = self.drawn().scene.hit(point, at, view_size(view.0, view.1));
        let up = |n: &px_dom::NodeId| self.kept.arena.get(*n)?.parent();
        let around = std::iter::successors(hit.map(|h| h.node), up);
        px_css::view::with_dom(&self.kept.arena, &self.kept.root, |dom| {
            let ways = around.map(|n| (n, px_css::paint::resizes(dom, n)));
            ways.filter(|(_, w)| *w != (false, false)).collect()
        })
        .unwrap_or_default()
    }

    /// The element or text the reader sees at a point.
    #[must_use]
    pub fn node_at(
        &self,
        point: (i32, i32),
        at: &Positions,
        view: (i32, i32),
    ) -> Option<px_dom::NodeId> {
        let scene = &self.drawn().scene;
        let (hit, spot) = scene.hit_at(point, at, view_size(view.0, view.1))?;
        let area = self.area_in(hit.node, spot.at, spot.size);
        Some(area.unwrap_or(hit.node))
    }

    /// All that is at a point, the front first.
    pub(crate) fn nodes_at(
        &self,
        point: (i32, i32),
        at: &Positions,
        view: (i32, i32),
    ) -> Vec<px_dom::NodeId> {
        let scene = &self.drawn().scene;
        let all = scene.hits_at(point, at, view_size(view.0, view.1), usize::MAX);
        all.into_iter()
            .flat_map(|(hit, spot)| {
                let area = self.area_in(hit.node, spot.at, spot.size);
                area.into_iter().chain([hit.node])
            })
            .collect()
    }

    /// The `<area>` of a picture at a point of its box.
    fn area_in(
        &self,
        node: px_dom::NodeId,
        inside: (Au, Au),
        size: (Au, Au),
    ) -> Option<px_dom::NodeId> {
        attr(self.kept.arena.get(node)?, "usemap")?;
        let (left, top, size) = self.picture_box(node, size);
        let own = |a: Au| crate::boxes::css_px(a, self.zoom);
        let at = (own(inside.0) - left, own(inside.1) - top);
        crate::maps::area_at(&self.kept.arena, node, at, size)
    }

    /// Where Tab stops, with the areas of pictures that are seen.
    fn with_areas(
        &self,
        mut stops: HashMap<px_dom::NodeId, (Rect, SpaceId)>,
        scene: &Scene,
    ) -> HashMap<px_dom::NodeId, (Rect, SpaceId)> {
        let arena = &self.kept.arena;
        let is_area = |n: &px_dom::NodeId| arena.get(*n).is_some_and(|n| n.is_html("area"));
        if !self.can_stop.iter().any(is_area) {
            return stops;
        }
        for h in scene.hits() {
            let mapped = arena.get(h.node).and_then(|n| attr(n, "usemap"));
            if mapped.is_none() {
                continue;
            }
            let (left, top, size) = self.picture_box(h.node, (h.rect.width, h.rect.height));
            let long = |px: f64| Au::from_f64_px(px * f64::from(self.zoom) / 100.0);
            for (area, [l, t, r, b]) in crate::maps::boxes(arena, h.node, size) {
                let rect = Rect {
                    x: h.rect.x + long(left + l),
                    y: h.rect.y + long(top + t),
                    width: long(r - l),
                    height: long(b - t),
                };
                if self.can_stop.contains(&area) {
                    stops.entry(area).or_insert((rect, h.space));
                }
            }
        }
        stops
    }

    /// How far what is in the box of a picture is from the corner of that, and how large it
    /// is, in the page's own pixels.
    fn picture_box(&self, node: px_dom::NodeId, size: (Au, Au)) -> (f64, f64, (f64, f64)) {
        let kept = &self.kept;
        let own = |a: Au| crate::boxes::css_px(a, self.zoom);
        let [top, right, bottom, left] = kept.borders(node).map(own);
        let pad = |side: &str| {
            let style = &self.engine.style;
            let said = style.computed(&kept.arena, &kept.root, node, &format!("padding-{side}"));
            said.trim_end_matches("px").parse::<f64>().unwrap_or(0.)
        };
        let (left, top) = (left + pad("left"), top + pad("top"));
        let (right, bottom) = (right + pad("right"), bottom + pad("bottom"));
        let size = (own(size.0) - left - right, own(size.1) - top - bottom);
        (left, top, size)
    }

    /// The element or text of the document that something in the layout is of: itself, or
    /// what it was generated for.
    #[must_use]
    pub(crate) fn live(&self, node: px_dom::NodeId) -> Option<px_dom::NodeId> {
        let up = |n: &px_dom::NodeId| self.parent(*n);
        std::iter::successors(Some(node), up).find(|n| !self.made.contains(n))
    }

    #[must_use]
    pub(crate) fn scene(&self) -> &Scene {
        &self.drawn().scene
    }

    /// Whether a dialog is shown that has to be answered first.
    #[must_use]
    pub fn has_modal(&self) -> bool {
        self.modal.is_some()
    }

    /// Whether a dialog that has to be answered first leaves `node` to the reader.
    #[must_use]
    pub fn is_within_modal(&self, node: px_dom::NodeId) -> bool {
        let up = |n: &px_dom::NodeId| self.parent(*n);
        let mut around = std::iter::successors(Some(node), up);
        self.modal.is_none_or(|m| around.any(|n| n == m))
    }

    /// Where the link around `node` leads.
    #[must_use]
    pub fn link(&self, node: px_dom::NodeId) -> Option<&Link> {
        self.drawn().links.get(&node).map(Arc::as_ref)
    }

    /// Whether Tab can stop at `node`: there is something of it to see.
    #[must_use]
    pub fn is_stop(&self, node: px_dom::NodeId) -> bool {
        self.drawn().stops.contains_key(&node)
    }

    /// The inside of the control `node`, where it is in the page area.
    #[must_use]
    pub fn slot(&self, node: px_dom::NodeId, at: &Positions, view: (i32, i32)) -> Option<Slot> {
        self.drawn()
            .scene
            .control(node, at, view_size(view.0, view.1))
    }

    /// Scroll no further than it takes to have the stop `node` in sight, with a little
    /// room around it.
    pub fn reveal(&self, node: px_dom::NodeId, at: &mut Positions, view: (i32, i32)) {
        if let Some((rect, space)) = self.drawn().stops.get(&node) {
            self.reveal_rect(*rect, *space, ([12; 4], [Stand::Nearest; 2]), at, view);
        }
    }

    /// Where a stop is in the page area: its corner, its width and its height.
    pub(crate) fn stop_at(
        &self,
        node: px_dom::NodeId,
        at: &Positions,
        view: (i32, i32),
    ) -> Option<(i32, i32, i32, i32)> {
        let (r, space) = self.drawn().stops.get(&node)?;
        let offsets = self.moves().offsets(at, view_size(view.0, view.1));
        let by = offsets.get(space.index()).copied().unwrap_or_default();
        let size = (ceil_px(r.width), ceil_px(r.height));
        Some((px_of(r.x + by.0), px_of(r.y + by.1), size.0, size.1))
    }

    /// Scroll no further than it takes to have a stretch of the text in sight, clear of
    /// what a page may keep at its edges.
    pub fn reveal_text(&self, range: &Range<usize>, at: &mut Positions, view: (i32, i32)) {
        let place = self.text().pieces().iter().find_map(|p| {
            let (x0, x1) = p.boxes(range).first().copied()?;
            let rect = Rect {
                x: x0,
                y: p.y,
                width: x1 - x0,
                height: p.height,
            };
            Some((rect, p.space))
        });
        if let Some((rect, space)) = place {
            let room = [(view.1 / 5).clamp(12, 120); 4];
            self.reveal_rect(rect, space, (room, [Stand::Nearest; 2]), at, view);
        }
    }

    /// Whether a press at a point may begin to select text.
    pub(crate) fn can_select_at(&self, p: (i32, i32), at: &Positions, view: (i32, i32)) -> bool {
        let Some(node) = self.node_at(p, at, view) else {
            return true;
        };
        can_select(&self.kept.arena, &self.kept.root, node, &mut HashMap::new())
    }

    /// The byte of the page's text that a point is nearest to, in the smallest box around
    /// the point that has any text.
    #[must_use]
    pub fn text_at(&self, point: (i32, i32), at: &Positions, view: (i32, i32)) -> Option<usize> {
        let offsets = self.moves().offsets(at, view_size(view.0, view.1));
        let moved = |s: SpaceId| offsets.get(s.index()).copied().unwrap_or_default();
        let to = (px(point.0), px(point.1));
        let up = |n: px_dom::NodeId| self.parent(n);
        let mut inside = self.node_at(point, at, view);
        while let Some(node) = inside {
            // Pieces share blocks, and blocks share what is around them.
            let known: std::cell::RefCell<HashMap<px_dom::NodeId, bool>> = Default::default();
            let within = |p: &Piece| {
                let Some(block) = p.node else { return false };
                *known.borrow_mut().entry(block).or_insert_with(|| {
                    std::iter::successors(Some(block), |n| up(*n)).any(|n| n == node)
                })
            };
            if let Some(found) = self.text().nearest(to, &moved, &within) {
                return Some(found);
            }
            inside = up(node);
        }
        self.text().nearest(to, &moved, &|_| true)
    }

    /// Whether a point is on a line of text that the reader sees there.
    #[must_use]
    pub fn is_on_text(&self, point: (i32, i32), at: &Positions, view: (i32, i32)) -> bool {
        let Some(node) = self.node_at(point, at, view) else {
            return false;
        };
        let offsets = self.moves().offsets(at, view_size(view.0, view.1));
        let (x, y) = (px(point.0), px(point.1));
        self.text().pieces().iter().any(|p| {
            let d = offsets.get(p.space.index()).copied().unwrap_or_default();
            let top = p.y + d.1;
            if y < top || y >= top + p.height {
                return false;
            }
            let (left, right) = p.span();
            x >= left + d.0
                && x < right + d.0
                && std::iter::successors(Some(node), |n| self.parent(*n)).any(|n| Some(n) == p.node)
        })
    }

    /// The first byte of the page's text that is in sight.
    #[must_use]
    pub fn first_in_sight(&self, at: &Positions, view: (i32, i32)) -> usize {
        let offsets = self.moves().offsets(at, view_size(view.0, view.1));
        self.text()
            .pieces()
            .iter()
            .find(|p| {
                let d = offsets.get(p.space.index()).copied().unwrap_or_default();
                p.y + d.1 >= Au(0)
            })
            .map_or(0, |p| p.range.start)
    }

    fn reveal_rect(
        &self,
        rect: Rect,
        space: SpaceId,
        (room, [down, across]): ([i32; 4], [Stand; 2]),
        at: &mut Positions,
        view: (i32, i32),
    ) {
        let view = view_size(view.0, view.1);
        let tree = self.moves();
        let (mut x, mut y) = (px_of(rect.x) - room[3], px_of(rect.y) - room[0]);
        let w = ceil_px(rect.width) + room[1] + room[3];
        let h = ceil_px(rect.height) + room[0] + room[2];
        // `pads` is what is not to be used of the port, at its start and at its end.
        let go = |how: Stand, (from, long): (i32, i32), now: i32, port: i32, pads: (i32, i32)| {
            let (first, last) = (from - pads.0, from + long + pads.1 - port);
            match how {
                Stand::Start => first,
                Stand::End => last,
                Stand::Center => (first + last) / 2,
                Stand::Nearest if now <= first && now >= last => now,
                // The start wins over the end when both do not fit.
                Stand::Nearest => now.max(last).min(first),
            }
        };
        let pads = |node: Option<px_dom::NodeId>, size: (i32, i32)| {
            let all = node.map(|n| self.room_of(n, "scroll-padding", size));
            let [top, right, bottom, left] = all.unwrap_or_default();
            ((left, right), (top, bottom))
        };
        let mut next = Some(space);
        while let Some(s) = next {
            let Some(found) = tree.spaces().get(s.index()) else {
                return;
            };
            let limits = tree.limits(s, view);
            let now = tree.position(s, at, view);
            match &found.moves {
                Moves::Scroller(b) => {
                    let (left, top) = (px_of(b.port.left), px_of(b.port.top));
                    let (wide, high) = (px_of(b.port.right) - left, px_of(b.port.bottom) - top);
                    let pads = pads(Some(b.node), (wide, high));
                    let to = limits.clamp((
                        go(across, (x - left, w), now.0, wide, pads.0),
                        go(down, (y - top, h), now.1, high, pads.1),
                    ));
                    at.boxes.insert(b.node, to);
                    x -= to.0;
                    y -= to.1;
                }
                Moves::Document => {
                    let port = (px_of(view.inline), px_of(view.block));
                    let root = self.kept.root_element();
                    let pads = pads(root, port);
                    at.document = limits.clamp((
                        go(across, (x, w), now.0, port.0, pads.0),
                        go(down, (y, h), now.1, port.1, pads.1),
                    ));
                }
                Moves::Sticky(_) | Moves::Viewport => {}
            }
            next = found.parent;
        }
    }

    /// Where a URL fragment points (HTML "scroll to the fragment"): the first element
    /// with that `id`, then the first `<a name>`, trying the fragment as written and
    /// then percent-decoded; an empty fragment, and `top` when nothing has that name,
    /// is the top. `None` when it names nothing, or nothing that is rendered.
    pub(crate) fn anchor(&self, fragment: &str) -> Option<Start> {
        let top = Start {
            x: 0,
            y: 0,
            space: SpaceId::DOCUMENT,
        };
        if fragment.is_empty() {
            return Some(top);
        }
        let named = |name: &str, by_id: bool| {
            let mut all = self.drawn().anchors.iter();
            all.find(|a| a.by_id == by_id && a.name == name)
        };
        if let Some(a) = part_named(fragment, named) {
            return a.at;
        }
        percent_text(fragment)
            .eq_ignore_ascii_case("top")
            .then_some(top)
    }

    /// Scroll `at` so that what `fragment` names is at the top: the page, and every
    /// box that scrolls on the way to it. A fragment that names nothing leaves
    /// everything where it is; so does a fixed box, which is always there.
    pub fn seek(&self, fragment: &str, at: &mut Positions, view: (i32, i32)) {
        let Some(to) = self.anchor(fragment) else {
            return;
        };
        let view = view_size(view.0, view.1);
        let tree = self.moves();
        let (mut x, mut y) = (to.x, to.y);
        let mut space = Some(to.space);
        while let Some(s) = space {
            let Some(found) = tree.spaces().get(s.index()) else {
                return;
            };
            match &found.moves {
                Moves::Scroller(b) => {
                    let now = tree.position(s, at, view);
                    let (left, top) = (px_of(b.port.left), px_of(b.port.top));
                    let wide = px_of(b.port.right) - left;
                    // Sideways only as far as it takes to show where it starts.
                    let seen = (x - left - now.0) >= 0 && (x - left - now.0) < wide;
                    let to = if seen { now.0 } else { x - left };
                    let go = tree.limits(s, view).clamp((to, y - top));
                    at.boxes.insert(b.node, go);
                    x -= go.0;
                    y -= go.1;
                }
                Moves::Document => {
                    at.document.1 = tree.limits(s, view).clamp((0, y)).1;
                }
                Moves::Sticky(_) | Moves::Viewport => {}
            }
            space = found.parent;
        }
    }

    /// Bring every scroll position within what this layout allows.
    pub fn clamp(&self, at: &mut Positions, view: (i32, i32)) {
        let view = view_size(view.0, view.1);
        let tree = self.moves();
        at.document = tree.position(SpaceId::DOCUMENT, at, view);
        let mut kept = BTreeMap::new();
        if !at.boxes.is_empty() {
            for i in 0..tree.spaces().len() {
                if let Some((id, Moves::Scroller(b))) = tree.nth(i)
                    && at.boxes.contains_key(&b.node)
                {
                    kept.insert(b.node, tree.position(id, at, view));
                }
            }
        }
        at.boxes = kept;
    }

    /// Scroll by `(dx, dy)` px what is under a point: the innermost box there that the
    /// reader can scroll further that way, and otherwise the page. Returns whether
    /// anything moved.
    pub fn scroll_under(
        &self,
        point: (i32, i32),
        by: (i32, i32),
        at: &mut Positions,
        view: (i32, i32),
    ) -> bool {
        self.drawn().scroll_under(point, by, at, view)
    }

    /// The innermost thing that scrolls under a point: a box's content or the page.
    #[must_use]
    pub fn scroller_at(&self, point: (i32, i32), at: &Positions, view: (i32, i32)) -> SpaceId {
        self.drawn().scroller_at(point, at, view)
    }

    /// As [`Laid::scroll_under`], starting from a scrolling space and going outwards.
    pub fn scroll_from(
        &self,
        from: SpaceId,
        by: (i32, i32),
        at: &mut Positions,
        view: (i32, i32),
    ) -> bool {
        self.drawn().scroll_from(from, by, at, view)
    }

    /// The box whose content a scrolling space is; none for the page.
    #[must_use]
    pub(crate) fn box_of(&self, space: SpaceId) -> Option<px_dom::NodeId> {
        self.moves().scroller(space).map(|b| b.node)
    }

    /// The space of what scrolls in a box, or of the page.
    #[must_use]
    pub(crate) fn space_of(&self, of: Option<px_dom::NodeId>) -> Option<SpaceId> {
        let Some(node) = of else {
            return Some(SpaceId::DOCUMENT);
        };
        let tree = self.moves();
        (0..tree.spaces().len()).find_map(|i| match tree.nth(i) {
            Some((id, Moves::Scroller(b))) if b.node == node => Some(id),
            _ => None,
        })
    }

    /// Where an element is, before anything is scrolled.
    fn place_of(&self, node: px_dom::NodeId) -> Option<(Rect, SpaceId)> {
        self.kept.area(node).or_else(|| {
            let hits = self.drawn().scene.hits().iter();
            let hit = hits.rev().find(|h| h.node == node)?;
            Some((hit.rect, hit.space))
        })
    }

    /// How far down an element begins in what is seen of the page.
    pub(crate) fn top_of(
        &self,
        node: px_dom::NodeId,
        at: &Positions,
        view: (i32, i32),
    ) -> Option<i32> {
        let (rect, space) = self.place_of(node)?;
        let offsets = self.moves().offsets(at, view_size(view.0, view.1));
        let d = offsets.get(space.index()).copied().unwrap_or_default();
        Some(px_of(rect.y + d.1))
    }

    /// Scroll no further than it takes to have a part of an element in sight, from `top` in it
    /// and so high.
    pub(crate) fn reveal_in_box(
        &self,
        node: px_dom::NodeId,
        (top, high): (i32, i32),
        at: &mut Positions,
        view: (i32, i32),
    ) {
        let Some((rect, space)) = self.place_of(node) else {
            return;
        };
        let most = ceil_px(rect.height).max(0);
        let top = top.clamp(0, most);
        let part = Rect {
            y: rect.y + px(top),
            height: px(high.clamp(0, most - top)),
            ..rect
        };
        let room = [(view.1 / 5).clamp(12, 120); 4];
        self.reveal_rect(part, space, (room, [Stand::Nearest; 2]), at, view);
    }

    /// Scroll no further than it takes to have an element in sight.
    pub(crate) fn reveal_box(
        &self,
        node: px_dom::NodeId,
        how: [Stand; 2],
        at: &mut Positions,
        view: (i32, i32),
    ) {
        if let Some((rect, space)) = self.place_of(node) {
            let room = self.room_of(node, "scroll-margin", (0, 0));
            self.reveal_rect(rect, space, (room, how), at, view);
        }
    }

    /// The room that an element asks for around it or in it when something is scrolled to:
    /// top, right, bottom and left. `size` is what a percentage is of.
    fn room_of(&self, node: px_dom::NodeId, kind: &str, size: (i32, i32)) -> [i32; 4] {
        let kept = &self.kept;
        let style = &self.engine.style;
        let of = |(side, size): (&str, i32)| {
            let name = format!("{kind}-{side}");
            let text = style.computed(&kept.arena, &kept.root, node, &name);
            long_of(&text, size, self.zoom)
        };
        let (w, h) = size;
        [("top", h), ("right", w), ("bottom", h), ("left", w)].map(of)
    }

    /// Whether the page, or a box in it, takes its time to where it is scrolled to when
    /// nothing else is said (`scroll-behavior`).
    pub(crate) fn scrolls_smoothly(&self, node: Option<px_dom::NodeId>) -> bool {
        let kept = &self.kept;
        let Some(node) = node.or_else(|| kept.root_element()) else {
            return false;
        };
        let style = &self.engine.style;
        let text = style.computed(&kept.arena, &kept.root, node, "scroll-behavior");
        text.eq_ignore_ascii_case("smooth")
    }

    /// Whether there are places in it where it comes to rest.
    pub(crate) fn has_places(&self, node: Option<px_dom::NodeId>) -> bool {
        let kept = &self.kept;
        node.or_else(|| kept.root_element()).is_some_and(|node| {
            let style = &self.engine.style;
            let text = style.computed(&kept.arena, &kept.root, node, "scroll-snap-type");
            !text.is_empty() && !text.eq_ignore_ascii_case("none")
        })
    }

    /// Where something that is scrolled to `to` comes to rest: at the nearest of the places
    /// that a page says its parts are to stand at (CSS Scroll Snap 1). Who scrolls it by hand
    /// from `from` wants to get on, so that is at another place, if there is one that way.
    pub(crate) fn snapped(
        &self,
        space: SpaceId,
        to: (i32, i32),
        view: (i32, i32),
        from: Option<(i32, i32)>,
    ) -> (i32, i32) {
        let kept = &self.kept;
        let value = |node, name: &str| {
            let style = &self.engine.style;
            let text = style.computed(&kept.arena, &kept.root, node, name);
            text.to_ascii_lowercase()
        };
        let tree = self.moves();
        let port = tree.scroller(space);
        let Some(node) = port.map(|b| b.node).or_else(|| kept.root_element()) else {
            return to;
        };
        let kind = value(node, "scroll-snap-type");
        let mut words = kind.split_ascii_whitespace();
        let axis = match words.next() {
            Some("x" | "inline") => (true, false),
            Some("y" | "block") => (false, true),
            Some("both") => (true, true),
            _ => return to,
        };
        let must = words.next() == Some("mandatory");
        let (left, top, size) = port.map_or((0, 0, view), |b| {
            let (left, top) = (px_of(b.port.left), px_of(b.port.top));
            let size = (px_of(b.port.right) - left, px_of(b.port.bottom) - top);
            (left, top, size)
        });
        let limits = tree.limits(space, view_size(view.0, view.1));
        let turned = port.is_some_and(|b| b.rtl);
        let pads = self.room_of(node, "scroll-padding", size);
        let mut all: [Vec<Halt>; 2] = [Vec::new(), Vec::new()];
        for part in kept.arena.descendants(node) {
            let align = value(part, "scroll-snap-align");
            if align.is_empty() || align == "none" {
                continue;
            }
            let Some((rect, _)) = kept.area(part).filter(|a| a.1 == space) else {
                continue;
            };
            let room = self.room_of(part, "scroll-margin", (0, 0));
            let stops = value(part, "scroll-snap-stop") == "always";
            let mut both = align.split_ascii_whitespace();
            let down = both.next().unwrap_or("none");
            let across = both.next().unwrap_or(down);
            let across = match across {
                "start" if turned => "end",
                "end" if turned => "start",
                other => other,
            };
            // From where to where it goes, and what of the port that is to be in.
            let places = [
                (
                    across,
                    px_of(rect.x) - left - room[3],
                    px_of(rect.x + rect.width) - left + room[1],
                    (pads[3], size.0 - pads[1]),
                    limits.across,
                ),
                (
                    down,
                    px_of(rect.y) - top - room[0],
                    px_of(rect.y + rect.height) - top + room[2],
                    (pads[0], size.1 - pads[2]),
                    limits.down,
                ),
            ];
            for (all, (how, from, end, port, limit)) in all.iter_mut().zip(places) {
                let at = match how {
                    "start" => from - port.0,
                    "end" => end - port.1,
                    "center" => (from + end - port.0 - port.1) / 2,
                    _ => continue,
                };
                all.push(Halt {
                    at: at.clamp(limit.0, limit.1),
                    fills: from - port.0..=end - port.1,
                    stops,
                });
            }
        }
        let [across, down] = &all;
        let from = from.unwrap_or(to);
        let pick = |on: bool, all: &[Halt], to: i32, from: i32, size: i32| {
            // One that is larger than what is seen of it can be read as far as it goes.
            let is_in = |s: &Halt| s.fills.contains(&to) && s.fills.contains(&(to + 1));
            let best = nearest(all, to, from).filter(|_| on && !all.iter().any(is_in));
            best.filter(|at| must || (at - to).abs() * 3 < size)
                .unwrap_or(to)
        };
        (
            pick(axis.0, across, to.0, from.0, size.0),
            pick(axis.1, down, to.1, from.1, size.1),
        )
    }

    /// Put a scrolling space at a position.
    pub fn put(&self, space: SpaceId, to: (i32, i32), at: &mut Positions) {
        put(self.moves(), space, to, at);
    }

    /// Scroll a page down that says it is not to scroll. The wheel does as it says, so that
    /// what is behind an open cart stays where it is. The keys do not, so that no page can
    /// keep the reader from what is behind a demand (ADR 055).
    pub(crate) fn push_page(&self, by: i32, at: &mut Positions, view: (i32, i32)) {
        let page = SpaceId::DOCUMENT;
        if !self.moves().by_hand(page).1 {
            let (x, y) = self.position(page, at, view);
            self.put(page, (x, y.saturating_add(by)), at);
        }
    }

    /// The scroll position of a scrolling space.
    #[must_use]
    pub fn position(&self, space: SpaceId, at: &Positions, view: (i32, i32)) -> (i32, i32) {
        self.drawn()
            .scene
            .scroll()
            .position(space, at, view_size(view.0, view.1))
    }

    /// What the keyboard scrolls until the reader clicks somewhere: the page, or, when
    /// it all fits in the window, the largest box in it that scrolls. A page laid out
    /// like an application has its text in such a box.
    #[must_use]
    pub fn main_scroller(&self, view: (i32, i32)) -> SpaceId {
        let size = view_size(view.0, view.1);
        let tree = self.moves();
        if tree.by_hand(SpaceId::DOCUMENT).1 && tree.limits(SpaceId::DOCUMENT, size).far().1 > 0 {
            return SpaceId::DOCUMENT;
        }
        (0..tree.spaces().len())
            .filter_map(|i| match tree.nth(i) {
                Some((id, Moves::Scroller(b)))
                    if b.by_hand.1 && tree.limits(id, size).far().1 > 0 =>
                {
                    let (w, h) = (b.port.right - b.port.left, b.port.bottom - b.port.top);
                    Some((i64::from(w.0) * i64::from(h.0), id))
                }
                _ => None,
            })
            .max_by_key(|(area, id)| (*area, std::cmp::Reverse(*id)))
            .map_or(SpaceId::DOCUMENT, |(_, id)| id)
    }

    /// The scrollbar that a point of the page area is before or after the thumb of.
    #[must_use]
    pub fn beside_bar(
        &self,
        point: (i32, i32),
        at: &Positions,
        view: (i32, i32),
    ) -> Option<(Bar, bool)> {
        self.scene()
            .beside_bar(point, at, view_size(view.0, view.1))
    }

    /// The scrollbar under a point of the page area.
    #[must_use]
    pub fn bar_at(&self, point: (i32, i32), at: &Positions, view: (i32, i32)) -> Option<Bar> {
        self.drawn()
            .scene
            .bar_at(point, at, view_size(view.0, view.1))
    }

    /// The largest useful scroll offset of the page for a viewport `view_h` tall.
    pub fn max_scroll(&self, view_h: i32) -> i32 {
        (self.height - view_h).max(0)
    }

    /// Scroll the box whose element has this number, if there is one that scrolls.
    pub fn put_box(&self, number: u32, to: (i32, i32), at: &mut Positions) {
        let tree = self.moves();
        for i in 0..tree.spaces().len() {
            if let Some((_, Moves::Scroller(b))) = tree.nth(i)
                && b.node.index() == number
            {
                at.boxes.insert(b.node, to);
            }
        }
    }

    /// All of it as it is drawn when nothing is scrolled, and without scrollbars.
    pub(crate) fn still(
        &self,
        inside: &mut dyn FnMut(&mut px_paint::DisplayList, Place<'_>),
    ) -> px_paint::DisplayList {
        let view = view_size(self.view.0 as i32, self.view.1 as i32);
        self.drawn().scene.draw_still(view, inside)
    }

    /// Rasterize the page area, `width` by `view_h`, scrolled to `at`.
    pub fn render(&self, at: &Positions, width: u32, view_h: u32) -> Result<Canvas, String> {
        let filling = Filling::new(self.forms.clone());
        let how = How::default();
        self.render_with(at, (width, view_h), &filling, how, Marks::default())
            .map(|(canvas, _)| canvas)
    }

    /// The same, of a page being filled in, and its frames as they are in that picture.
    pub fn render_with(
        &self,
        at: &Positions,
        (width, view_h): (u32, u32),
        filling: &Filling,
        how: How,
        marks: Marks<'_>,
    ) -> Result<(Canvas, Vec<Framed>), String> {
        let view = (width as i32, view_h as i32);
        let mut frames = Vec::new();
        let mut list = self.drawn().scene.draw(
            at,
            view_size(view.0, view.1),
            &mut |list, place| match place {
                Place::Control(slot) => filling.draw(list, slot, how.active),
                Place::Frame(slot) => {
                    frames.push(px_paint::frame::shown(list, slot, (width, view_h)));
                }
                Place::Line(line, d) => marks.draw(list, self.text(), line, d),
            },
        );
        filling.draw_over(&mut list, self, at, view);
        let fault = |e| format!("raster: {e}");
        let frames = frames
            .into_iter()
            .map(|shown| {
                Ok(Framed {
                    over: px_paint::frame::over(&list, &shown, &LayoutFonts).map_err(fault)?,
                    covers: self.covers(shown.node, at, view, filling.has_menu()),
                    shown,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        if how.clear && !list.items.is_empty() {
            // The white that every page is on.
            list.items.remove(0);
            if !px_paint::frame::is_solid(&list, (width, view_h)) {
                let l = px_paint::frame::layer(&list, (width, view_h), &LayoutFonts);
                let l = l.map_err(fault)?;
                let canvas = Canvas {
                    width: l.width,
                    height: l.height,
                    pixels: l.pixels,
                };
                return Ok((canvas, frames));
            }
        }
        let canvas = px_paint::raster::rasterize_with(&list, width, view_h, &LayoutFonts);
        Ok((canvas.map_err(fault)?, frames))
    }

    /// What the pointer meets before the frame of `node`: what is in front of it, the
    /// scrollbars, and everything while a menu hangs open.
    fn covers(
        &self,
        node: px_dom::NodeId,
        at: &Positions,
        (w, h): (i32, i32),
        menu: bool,
    ) -> Vec<Area> {
        if menu {
            return vec![Area { x: 0, y: 0, w, h }];
        }
        let size = view_size(w, h);
        let area = |r: &Rect| {
            let (x, y) = (px_of(r.x), px_of(r.y));
            Area {
                x,
                y,
                w: ceil_px(r.x + r.width) - x,
                h: ceil_px(r.y + r.height) - y,
            }
        };
        let front = self.drawn().scene.in_front_of(node, at, size);
        let bars = self.drawn().scene.bars(at, size);
        // As far as one can be taken hold of.
        let bars = bars.iter().map(|b| {
            let mut a = area(&b.thumb);
            if b.vertical {
                a.x -= 6;
                a.w += 8;
            } else {
                a.y -= 6;
                a.h += 8;
            }
            a
        });
        front.iter().map(area).chain(bars).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "<!doctype html><title> Hi  there </title><body style='margin:0'>\
        <p style='margin:0;height:40px'><a href='next.html'>go</a></p>\
        <div style='height:2000px'></div>";

    #[test]
    fn title_height_and_links() {
        let l = layout(PAGE, &Resources::default(), 400, 300).unwrap();
        assert_eq!(l.title, "Hi there");
        assert_eq!(l.height, 2040);
        assert_eq!(l.width, 400);
        assert_eq!(
            l.link_at((5, 5), &Positions::default(), (400, 300)),
            Some(&Link {
                href: "next.html".into(),
                ..Link::default()
            })
        );
        assert_eq!(l.link_at((300, 5), &Positions::default(), (400, 300)), None);
        assert_eq!(l.link_at((5, 299), &Positions::default(), (400, 300)), None);
        assert_eq!(l.max_scroll(300), 1740);
    }

    #[test]
    fn the_viewport_follows_the_scroll_offset() {
        let src = "<!doctype html><body style='margin:0'>\
            <div style='height:100px;background:#f00'></div>\
            <div style='height:100px;background:#00f'></div>";
        let l = layout(src, &Resources::default(), 50, 100).unwrap();
        let top = l.render(&Positions::default(), 50, 100).unwrap();
        assert_eq!(top.pixel(10, 10), Some([255, 0, 0, 255]));
        let down = l.render(&down_to(100), 50, 100).unwrap();
        assert_eq!(down.pixel(10, 10), Some([0, 0, 255, 255]));
    }

    #[test]
    fn a_width_change_relayouts() {
        let src = "<!doctype html><body style='margin:0'><p style='margin:0'>\
            word word word word word word word word word word word word word word</p>";
        let wide = layout(src, &Resources::default(), 900, 300).unwrap();
        let narrow = layout(src, &Resources::default(), 120, 300).unwrap();
        assert!(narrow.height > wide.height);
    }

    #[test]
    fn a_drawing_is_made_larger_once() {
        // A letter as large as the box beside it, and at twice the size still so.
        let src = "<!doctype html><body style='margin:0'><svg width=100 height=50 \
            style='display:block'><text x=0 y=40 font-size=40>\u{2588}</text>\
            <rect x=50 y=0 width=10 height=50 fill=red></rect></svg>";
        let doc = Document::read(src, false).unwrap();
        let right_of_text = |zoom: u32| {
            let mut copy = doc.copy();
            let forms = std::mem::take(&mut copy.forms);
            let used = Use {
                zoom,
                ..Use::default()
            };
            let size = (2 * zoom, zoom);
            let res = Resources::default();
            let begin = Begin::Copied(copy.into(), None);
            let l = lay_out(&doc, begin, &forms, &res, size, used, None).unwrap();
            let drawn = l.render(&Positions::default(), size.0, size.1).unwrap();
            let dark = |x: &u32| drawn.pixel(*x, zoom / 4) == Some([0, 0, 0, 255]);
            let red = |x: &u32| drawn.pixel(*x, zoom / 4) == RED;
            let black = (0..size.0).filter(dark).max();
            (black.unwrap_or(0), (0..size.0).find(red).unwrap_or(0))
        };
        let (black, red) = right_of_text(100);
        assert!(black > 10 && black < 40, "{black}");
        assert_eq!(red, 50);
        let (black_twice, red_twice) = right_of_text(200);
        assert!(
            black_twice.abs_diff(2 * black) <= 2,
            "{black_twice} {black}"
        );
        assert_eq!(red_twice, 100);
    }

    fn pixel_of(src: &str, x: u32, y: u32) -> Option<[u8; 4]> {
        let l = layout(src, &Resources::default(), 200, 100).unwrap();
        l.render(&Positions::default(), 200, 100)
            .unwrap()
            .pixel(x, y)
    }

    fn down_to(y: i32) -> Positions {
        Positions {
            document: (0, y),
            ..Positions::default()
        }
    }

    const RED: Option<[u8; 4]> = Some([255, 0, 0, 255]);
    const WHITE: Option<[u8; 4]> = Some([255, 255, 255, 255]);

    #[test]
    fn noscript_content_renders_because_no_script_runs() {
        let src = "<!doctype html><body style='margin:0'><noscript>\
            <div style='height:50px;background:#f00'></div></noscript>";
        assert_eq!(pixel_of(src, 10, 10), RED);
    }

    #[test]
    fn the_pictures_of_masks_are_asked_for() {
        let src = "<!doctype html><style>b { mask: url(/a.svg), url(/b.svg) }</style>\
            <b></b><b style='background: url(/c.png)'></b>";
        let res = Resources {
            base: Some("https://e.invalid/x/".into()),
            ..Resources::default()
        };
        let all = ["a.svg", "b.svg", "c.png"].map(|f| format!("https://e.invalid/{f}"));
        assert_eq!(image_plan(src, &res), all);
    }

    #[test]
    fn a_background_can_be_seen_through_letters_alone() {
        let src = "<!doctype html><body style='margin:0'><p style='margin:0;height:90px;\
            font-size:80px;color:transparent;background:#f00;background-clip:text'>\u{2588}";
        assert_eq!(pixel_of(src, 190, 80), WHITE);
        let l = layout(src, &Resources::default(), 200, 100).unwrap();
        let c = l.render(&Positions::default(), 200, 100).unwrap();
        assert!(c.pixels.as_chunks::<4>().0.contains(&[255, 0, 0, 255]));
    }

    #[test]
    fn layered_author_rules_beat_the_user_agent_sheet() {
        // The user-agent sheet says `div { display: block }` and `body { margin: 8px }`;
        // author rules win whatever their layer.
        let src = "<!doctype html><style>@layer a { body { margin: 0 } \
            .r { display: flex } .r > i { display: block; width: 20px; height: 20px; \
            background: #f00 } }</style><div class=r><i></i><i></i></div>";
        assert_eq!(
            pixel_of(src, 30, 10),
            RED,
            "second item is beside the first"
        );
    }

    #[test]
    fn the_media_attribute_of_a_sheet_is_evaluated() {
        let page = |media: &str| {
            format!(
                "<!doctype html><body style='margin:0'><style media='{media}'>\
                 div {{ height: 50px; background: #f00 }}</style><div></div>"
            )
        };
        assert_eq!(pixel_of(&page("(min-width: 100px)"), 5, 5), RED);
        assert_eq!(pixel_of(&page("(min-width: 900px)"), 5, 5), WHITE);
        assert_eq!(pixel_of(&page("print"), 5, 5), WHITE);
        assert_eq!(pixel_of(&page("screen"), 5, 5), RED);
        assert_eq!(pixel_of(&page(""), 5, 5), RED);
    }

    #[test]
    fn stylesheet_references_stay_local() {
        let of = |file: &str| Resources {
            file: Some(std::path::absolute(file).unwrap()),
            ..Resources::default()
        };
        let page = of("a/b.html");
        for bad in ["http://x/y.css", "//x/y.css", "/etc/passwd", "../c.css"] {
            assert_eq!(page.sheet_key(bad), None, "{bad}");
        }
        let want = std::path::absolute("a/s/c.css").unwrap();
        assert_eq!(page.sheet_key("s/c.css").map(PathBuf::from), Some(want));
        assert_eq!(Resources::default().sheet_key("s/c.css"), None);
    }

    const PARTS: &str = "<!doctype html><title>Parts</title><body style='margin:0'>\
         <p style='margin:0'><a href='#two'>go to two go to two</a></p>\
         <div style='height:900px'></div><a id=empty></a>\
         <h2 id=one style='margin:0'>one</h2><div style='height:900px'></div>\
         <p style='margin:0'><a name=two>two</a></p>\
         <p hidden id=gone>x</p><p id='caf\u{e9}'>c</p>\
         <div style='height:3000px'></div>";

    #[test]
    fn what_a_fragment_names() {
        let laid = layout(PARTS, &Resources::default(), 600, 400).unwrap();
        let anchor = |name: &str| laid.anchor(name).map(|at| at.y);
        let one = anchor("one").unwrap();
        assert!(one > 900, "{one}");
        assert_eq!(anchor("empty"), Some(one), "starts where the next box does");
        assert!(anchor("two").unwrap() > one);
        assert_eq!(anchor("gone"), None, "nothing to scroll to");
        assert_eq!(anchor("caf%C3%A9"), anchor("caf\u{e9}"));
        assert!(anchor("caf%C3%A9").is_some());
        assert_eq!(anchor(""), Some(0));
        assert_eq!(anchor("TOP"), Some(0));
        assert_eq!(anchor("missing"), None);
        assert_eq!(anchor("%ff"), None);
    }
}
