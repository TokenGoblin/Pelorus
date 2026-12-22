//! One page through the engine: parse, style, layout, display list, and a
//! viewport raster at a scroll offset. Also the link boxes, for hit testing.
//!
//! Everything here is in-process (see this crate's CLAUDE.md). Layout never
//! fetches anything: a local page reads relative stylesheets next to its file (a
//! scheme, host or `..` is skipped); a web page's stylesheets were fetched by
//! [`crate::web`] through `px-net` beforehand and arrive in [`Resources`].

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use px_css::controls::Focus;
use px_dom::form::Forms;
use px_layout::geom::{Au, LogicalSize, px};
use px_layout::prose::{PageText, Piece};
use px_layout::scroll::{Moves, Positions, SpaceId};
use px_paint::Rect;
use px_paint::control::Slot;
use px_paint::raster::Canvas;
use px_paint::scene::{Bar, Place, Scene};

use crate::fonts::LayoutFonts;
use crate::forms::Filling;
use crate::marks::Marks;

const AU_PER_PX: i64 = 60;

/// Enough of a user-agent stylesheet for block layout, plus a default face and
/// size so an ordinary page reads as text and not as Ahem squares.
const UA_STYLESHEET: &str = "html, body, div, p, section, article, header, footer, \
     nav, aside, main, figure, blockquote, h1, h2, h3, h4, h5, h6, ul, ol, li, \
     form, fieldset, pre, hr, dl, dd, dt { display: block } \
     html { font-family: \"Noto Sans\"; font-size: 16px; line-height: 1.4; color: #1b1b1f } \
     body { margin: 8px } \
     p, blockquote, figure { margin: 1em 0 } \
     h1 { margin: 0.67em 0; font-size: 2em } \
     h2 { margin: 0.83em 0; font-size: 1.5em } \
     h3 { margin: 1em 0; font-size: 1.17em } \
     ul, ol { margin: 1em 0; padding-left: 40px } \
     h4 { margin: 1.33em 0 } \
     h5 { margin: 1.67em 0; font-size: 0.83em } \
     h6 { margin: 2.33em 0; font-size: 0.67em } \
     pre { margin: 1em 0; white-space: pre } \
     dl { margin: 1em 0 } dd { margin-left: 40px } \
     a { color: #0b57d0 } \
     li { display: list-item } \
     h1, h2, h3, h4, h5, h6, th { font-weight: bold } \
     b, strong { font-weight: bolder } \
     i, em, cite, dfn, var { font-style: italic } \
     small { font-size: smaller } \
     code, kbd, samp, tt { font-family: monospace } \
     hr { margin: 0.5em auto; border: 1px inset; color: gray } \
     [hidden] { display: none } \
     head, style, script, template, title, meta, link, source, track { display: none }";

/// Parse a page the way a browser with scripting disabled does (HTML, "scripting
/// flag"): this shell never runs a script, so a `<noscript>` element's contents
/// are markup, not a single text node, and they render (the user-agent
/// stylesheet of HTML section 15 hides `noscript` only when scripting is enabled).
fn parse_page(source: &str) -> px_dom::Dom {
    px_dom::parse_with(source, px_dom::ParseOptions { scripting: false })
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
    anchors: Vec<Anchor>,
    scene: Scene,
    /// Where each node inside an `<a href>` leads.
    hrefs: HashMap<px_dom::NodeId, String>,
    /// The controls of the page as its markup leaves them.
    pub forms: Forms,
    /// What Tab can stop at that is rendered: where it is on the unscrolled page.
    stops: HashMap<px_dom::NodeId, (Rect, SpaceId)>,
    /// Whether a stylesheet of the page asks what a control holds (`:checked`,
    /// `:invalid`, ...), so that a change in one is a change in how the page looks.
    pub(crate) reacts: bool,
    /// Its text, for selecting, copying and finding.
    pub text: PageText,
    /// The element around each.
    parents: HashMap<px_dom::NodeId, px_dom::NodeId>,
    /// How large it is shown, in percent.
    pub zoom: u32,
}

/// How a page somebody is using is laid out.
#[derive(Clone, Copy, Default)]
pub struct Use<'a> {
    /// Its controls as they left them, and what has the keyboard.
    pub forms: Option<(&'a Forms, Option<Focus>)>,
    /// How large it is shown, in percent of its own size. 0 is 100.
    pub zoom: u32,
}

fn attr<'a>(node: &'a px_dom::Node, local: &str) -> Option<&'a str> {
    node.attrs()?
        .iter()
        .find(|a| &*a.name.local == local)
        .map(|a| &*a.value)
}

/// A relative stylesheet reference next to the page; anything with a scheme,
/// host or absolute path is refused (no network, no wandering the filesystem).
fn resolve_css(page: &Path, href: &str) -> Option<PathBuf> {
    let href = href.split(['#', '?']).next().unwrap_or("");
    if href.is_empty() || href.contains(':') || href.starts_with('/') || href.contains("..") {
        return None;
    }
    Some(page.parent()?.join(href))
}

/// What a page's subresources resolved to, fetched before layout.
///
/// A local page has `file` (relative stylesheets are read next to it). A web
/// page has `base` (its base URL: the final URL, unless a `<base href>` that its
/// policy allows says otherwise) and `fetched`, the stylesheets the network
/// loader returned keyed by absolute URL; nothing is fetched during layout.
/// `blocked_inline` holds the text of inline `<style>` elements the page's
/// Content-Security-Policy refuses.
#[derive(Clone, Debug, Default)]
pub struct Resources {
    pub file: Option<PathBuf>,
    pub base: Option<String>,
    pub fetched: HashMap<String, String>,
    pub blocked_inline: HashSet<String>,
    /// Decoded pictures by key (see [`Resources::key`]): what the image loader
    /// fetched and `px-image` decoded. A picture that failed is simply absent.
    pub images: HashMap<String, Arc<px_paint::ImageData>>,
    /// For a key in `images` that is an SVG: its document, which paint renders
    /// again at the size the picture is drawn (ADR 051).
    pub vectors: HashMap<String, Arc<px_image::svg::Document>>,
    /// The page's `@font-face` fonts that loaded (see [`crate::fonts`]); empty
    /// when it declares none or none arrived. Layout reads them through
    /// `px_layout::fontset::with_page_fonts`.
    pub fonts: Arc<px_layout::fontset::PageFonts>,
}

/// Percent-decode `s` (bytes that are not valid UTF-8 after decoding make it
/// `None`).
pub(crate) fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b.get(i) == Some(&b'%')
            && let Some(h) = s.get(i + 1..i + 3)
            && let Ok(v) = u8::from_str_radix(h, 16)
        {
            out.push(v);
            i += 3;
        } else {
            out.push(*b.get(i)?);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `file://` + an absolute path, as a URL a CSS engine can resolve against.
/// On Windows the path is `C:\dir\p.html`, and `file://C:\dir\p.html` is a
/// host `C` plus garbage on any parser that does not carry the drive-letter
/// quirk; the URL is `file:///C:/dir/p.html`.
pub(crate) fn file_url(path: &str) -> String {
    let slashed = path.replace('\\', "/");
    if slashed.starts_with('/') {
        format!("file://{slashed}")
    } else {
        format!("file:///{slashed}")
    }
}

/// The path in a `file:` URL, with the leading `/` of `/C:/dir` dropped: that
/// slash belongs to the URL, and `/C:/dir` is not a path on Windows.
pub(crate) fn drive_path(path: &str) -> String {
    let b = path.as_bytes();
    if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
        path[1..].to_string()
    } else {
        path.to_string()
    }
}

impl Resources {
    /// The key a reference to an image goes by: the absolute URL (fragment
    /// dropped) for a web page; for a local page the path of a file at or below
    /// the page's directory, as a string. `None` for anything else: a local page
    /// cannot reach the web, a web page cannot reach `file:`, and `..` does not
    /// leave the directory. A `data:` URL is its own key on every kind of page:
    /// its bytes are in the address, so it reaches nothing.
    #[must_use]
    pub fn key(&self, raw: &str) -> Option<String> {
        if px_net::data_url::is_data_url(raw) {
            return Some(raw.trim().to_string());
        }
        if let Some(base) = &self.base {
            let abs = px_net::browse::resolve(base, raw)?;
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

    /// The key of a web page's stylesheet in `fetched`: its absolute URL, or the
    /// `data:` URL itself.
    #[must_use]
    pub fn sheet_key(&self, href: &str) -> Option<String> {
        if px_net::data_url::is_data_url(href) {
            return Some(href.trim().to_string());
        }
        px_net::browse::resolve(self.base.as_deref()?, href)
    }

    /// The text of a stylesheet another one imports: on the web, what was fetched
    /// for it; for a local page, a file at or below its directory. `data:` needs
    /// neither, except that a web page's policy has to have let it in.
    fn imported(&self, url: &str) -> Option<String> {
        if self.base.is_some() {
            return self.fetched.get(&self.sheet_key(url)?).cloned();
        }
        if px_net::data_url::is_data_url(url) {
            return inline_sheet(url);
        }
        let path = self.key(url)?;
        let small = std::fs::metadata(&path)
            .is_ok_and(|m| m.is_file() && m.len() <= px_net::browse::MAX_STYLESHEET_BYTES as u64);
        small.then(|| std::fs::read_to_string(&path).ok()).flatten()
    }

    /// The URL relative references in an inline `<style>` resolve against: the
    /// document's URL on the web, `file://` + the page's path for a local page.
    pub(crate) fn sheet_base(&self, _own: Option<&str>) -> String {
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

/// A `<link rel=stylesheet>` the engine should apply: not `alternate`, not
/// print-only. Returns its `href`.
fn stylesheet_href(node: &px_dom::Node) -> Option<&str> {
    let rel = attr(node, "rel").unwrap_or("").to_ascii_lowercase();
    let mut words = rel.split_ascii_whitespace();
    if !words.clone().any(|w| w == "stylesheet") || words.any(|w| w == "alternate") {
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

/// The stylesheet links and inline style texts of a source, in document order:
/// what the network loader must fetch and what the CSP must vet.
#[must_use]
pub fn subresource_plan(source: &str) -> (Vec<String>, Vec<String>) {
    let dom = parse_page(source);
    let arena = dom.arena;
    let (mut links, mut styles) = (Vec::new(), Vec::new());
    for id in arena.descendants(arena.document()) {
        let Some(node) = arena.get(id) else { continue };
        match node.element_name().map(|n| n.local.as_ref()) {
            Some("style") => styles.push(px_layout::inline::collect_text(&arena, id)),
            Some("link") => {
                if let Some(h) = stylesheet_href(node) {
                    links.push(h.to_string());
                }
            }
            _ => {}
        }
    }
    (links, styles)
}

/// One stylesheet to apply: its text, the URL its relative references resolve
/// against, and the `media` attribute of its `<style>` or `<link>` (empty when
/// absent, which matches always).
struct Sheet {
    css: String,
    base: String,
    media: String,
}

/// The text of a `data:text/css` stylesheet.
fn inline_sheet(href: &str) -> Option<String> {
    let d = px_net::data_url::decode(href, px_net::browse::MAX_STYLESHEET_BYTES)?;
    (d.essence == "text/css").then(|| crate::decode::decode_html(&d.body, None))
}

/// What an element looks like before the page says anything.
fn add_ua_sheets(engine: &mut px_css::engine::StyleEngine) {
    engine.add_user_agent_stylesheet(UA_STYLESHEET, "about:ua");
    engine.add_user_agent_stylesheet(px_css::controls::SHEET, "about:controls");
}

fn add_sheets(engine: &mut px_css::engine::StyleEngine, res: &Resources, arena: &px_dom::Arena) {
    for sheet in stylesheets(res, arena) {
        engine.add_author_stylesheet_with_imports(&sheet.css, &sheet.base, &sheet.media, &|u| {
            res.imported(u)
        });
    }
}

fn stylesheets(res: &Resources, arena: &px_dom::Arena) -> Vec<Sheet> {
    let mut out = Vec::new();
    for id in arena.descendants(arena.document()) {
        let Some(node) = arena.get(id) else { continue };
        let Some(name) = node.element_name() else {
            continue;
        };
        match name.local.as_ref() {
            "style" => {
                let text = px_layout::inline::collect_text(arena, id);
                if !res.blocked_inline.contains(&text) {
                    out.push(Sheet {
                        css: text,
                        base: res.sheet_base(None),
                        media: attr(node, "media").unwrap_or("").to_string(),
                    });
                }
            }
            "link" => {
                let Some(href) = stylesheet_href(node) else {
                    continue;
                };
                let css = if res.base.is_none() && px_net::data_url::is_data_url(href) {
                    // A local page has no policy to ask; a web page's were
                    // vetted and decoded by the loader, like its other sheets.
                    inline_sheet(href).map(|c| (c, href.trim().to_string()))
                } else if res.base.is_some() {
                    res.sheet_key(href)
                        .and_then(|u| res.fetched.get(&u).cloned().map(|c| (c, u)))
                } else {
                    res.file
                        .as_deref()
                        .and_then(|p| resolve_css(p, href))
                        .and_then(|p| {
                            let base = std::path::absolute(&p).map_or_else(
                                |_| res.sheet_base(None),
                                |a| file_url(&a.to_string_lossy()),
                            );
                            std::fs::read_to_string(&p).ok().map(|c| (c, base))
                        })
                };
                let media = attr(node, "media").unwrap_or("");
                out.extend(css.map(|(css, base)| Sheet {
                    css,
                    base,
                    media: media.to_string(),
                }));
            }
            _ => {}
        }
    }
    out
}

fn title_of(arena: &px_dom::Arena) -> String {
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

/// Where every node at or under an `<a href>` leads: the nearest one's `href`.
fn hrefs_of(arena: &px_dom::Arena) -> HashMap<px_dom::NodeId, String> {
    let mut out: HashMap<px_dom::NodeId, String> = HashMap::new();
    for id in arena.descendants(arena.document()) {
        let Some(node) = arena.get(id) else { continue };
        let own = node
            .element_name()
            .filter(|q| &*q.local == "a")
            .and_then(|_| attr(node, "href"))
            .map(str::to_string);
        let href = own.or_else(|| out.get(&node.parent()?).cloned());
        if let Some(h) = href {
            out.insert(id, h);
        }
    }
    out
}

/// Every element with an `id`, and every `<a name>`, in document order. `tops` is
/// where each node that made a box or text starts. A rendered element that made
/// neither (an empty `<a id=x></a>` is the common one) starts where the next
/// thing in the document does.
fn anchors_of(
    arena: &px_dom::Arena,
    root: &px_css::view::StyleRoot,
    tops: &HashMap<px_dom::NodeId, Start>,
    bottom: Start,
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
                        at: px_css::paint::is_rendered(dom, id).then_some(next),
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

/// The `href` of the document's first `<base href>`.
#[must_use]
pub fn base_href(source: &str) -> Option<String> {
    let dom = parse_page(source);
    let arena = dom.arena;
    arena.descendants(arena.document()).find_map(|id| {
        let n = arena.get(id)?;
        if n.element_name()?.local.as_ref() == "base" {
            attr(n, "href").map(str::to_string)
        } else {
            None
        }
    })
}

pub(crate) fn px_of(a: Au) -> i32 {
    // Floor for origins, matching the rasterizer's snapping closely enough for
    // a hit box.
    (i64::from(a.0)).div_euclid(AU_PER_PX) as i32
}

fn ceil_px(a: Au) -> i32 {
    ((i64::from(a.0) + AU_PER_PX - 1).div_euclid(AU_PER_PX)) as i32
}

/// Run the pipeline. `page` is the file the source came from (for relative
/// stylesheets); `None` for a built-in page. Never panics: an engine panic is
/// reported as an error.
pub fn layout(source: &str, page: &Resources, width: u32, height: u32) -> Result<Laid, String> {
    layout_in_use(source, page, width, height, Use::default())
}

/// As [`layout`], for a page somebody is using.
pub fn layout_in_use(
    source: &str,
    page: &Resources,
    width: u32,
    height: u32,
    used: Use<'_>,
) -> Result<Laid, String> {
    let fonts = page.fonts.clone();
    catch_unwind(AssertUnwindSafe(|| {
        px_layout::fontset::with_page_fonts(fonts, || {
            layout_inner(source, page, width, height, used)
        })
    }))
    .map_err(|_| "the engine panicked on this page".to_string())?
}

/// Whether any of the page's own style depends on what a control holds. Read from the
/// text, so it may say yes for a word in a comment, and never no for a selector.
fn reacts(res: &Resources, arena: &px_dom::Arena) -> bool {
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
    stylesheets(res, arena).iter().any(|s| asks(&s.css)) || res.fetched.values().any(|s| asks(s))
}

/// Where the things Tab stops at are: around everything of each that shows.
fn stops_of(
    arena: &px_dom::Arena,
    forms: &Forms,
    scene: &Scene,
) -> HashMap<px_dom::NodeId, (Rect, SpaceId)> {
    let stops: HashSet<px_dom::NodeId> = forms.all_stops().iter().copied().collect();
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

fn layout_inner(
    source: &str,
    page: &Resources,
    width: u32,
    height: u32,
    used: Use<'_>,
) -> Result<Laid, String> {
    let width = width.max(1);
    let height = height.max(1);
    let dom = parse_page(source);
    if dom.abandoned {
        return Err("parse abandoned".into());
    }
    let quirks = px_css::engine::quirks_mode_of(&dom);
    let fresh = Forms::read(&dom.arena, &dom.form_owners);
    let mut arena = dom.arena;
    let zoom = if used.zoom == 0 { 100 } else { used.zoom };
    // A page shown larger is a page in a smaller window whose every length is longer.
    let media = |px: u32| px as f32 * 100.0 / zoom as f32;
    let mut engine = px_css::engine::StyleEngine::new(media(width), media(height), quirks);
    add_ua_sheets(&mut engine);
    if zoom != 100 {
        let sheet = format!(":root {{ zoom: {zoom}% }}");
        engine.add_user_agent_stylesheet(&sheet, "about:zoom");
    }
    add_sheets(&mut engine, page, &arena);
    let (forms, focus) = used.forms.unwrap_or((&fresh, None));
    let style_root = engine
        .style_document_with(&mut arena, forms, focus)
        .ok_or("style resolve failed")?;
    let (mut images, mut sizes, ratio_only) =
        image_tables(&arena, &style_root, page, width * 100 / zoom);
    images.zoom = zoom;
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
        .controls()
        .iter()
        .filter(|c| controls.contains_key(&c.node))
        .map(|c| (c.node, c.kind))
        .collect();
    let tree = px_layout::replaced::layout_document_with_controls(
        &arena,
        &style_root,
        px(width as i32),
        Some(px(height as i32)),
        &sizes,
        &ratio_only,
        controls,
    )
    .ok_or("layout failed")?;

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
        &arena,
        &style_root,
        &tree,
        px(doc_w.max(width as i32)),
        px(doc_h.max(height as i32)),
        &images,
    );
    let bottom = Start {
        x: 0,
        y: doc_h,
        space: SpaceId::DOCUMENT,
    };
    let anchors = anchors_of(&arena, &style_root, &tops, bottom);
    Ok(Laid {
        stops: stops_of(&arena, &fresh, &scene),
        reacts: reacts(page, &arena),
        forms: fresh,
        anchors,
        width,
        view: (width, height),
        height: doc_h,
        title: title_of(&arena),
        hrefs: hrefs_of(&arena),
        text: PageText::read(&arena, &tree),
        parents: arena
            .descendants(arena.document())
            .filter_map(|n| Some((n, arena.get(n)?.parent()?)))
            .collect(),
        zoom,
        scene,
    })
}

/// An element that shows the picture its `src` names: `<img>`, or a button that is one.
fn is_picture(node: &px_dom::Node) -> bool {
    node.element_name().is_some_and(|q| &*q.local == "img")
        || px_dom::form::kind_of(node) == Some(px_dom::form::Kind::Image)
}

/// The distinct `background-image` URLs the styled document uses, in document
/// order, as the style engine resolved them.
fn background_urls(arena: &px_dom::Arena, root: &px_css::view::StyleRoot) -> Vec<String> {
    px_css::view::with_dom(arena, root, |dom| {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for id in arena.descendants(arena.document()) {
            for layer in px_css::image_style::background_layers(dom, id) {
                if let Some(url) = layer.url()
                    && seen.insert(url.to_string())
                {
                    out.push(url.to_string());
                }
            }
        }
        out
    })
    .unwrap_or_default()
}

/// What paint and layout get to know about the page's pictures: each `<img>`
/// that has one (the first of its candidates, in preference order, that was
/// fetched and decoded) and each background URL that has one.
fn image_tables(
    arena: &px_dom::Arena,
    root: &px_css::view::StyleRoot,
    res: &Resources,
    width: u32,
) -> (
    px_paint::ImageSet,
    BTreeMap<px_dom::NodeId, (u32, u32)>,
    BTreeSet<px_dom::NodeId>,
) {
    let mut set = px_paint::ImageSet::default();
    let mut sizes = BTreeMap::new();
    let mut ratio_only = BTreeSet::new();
    // Inline `<svg>` elements are pictures drawn from their own markup and the
    // page's CSS.
    let has_svg = arena.descendants(arena.document()).any(|n| {
        arena
            .get(n)
            .and_then(|x| x.element_name())
            .is_some_and(|q| &*q.local == "svg")
    });
    let page_css = if has_svg {
        stylesheets(res, arena)
            .into_iter()
            .map(|sheet| sheet.css)
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        String::new()
    };
    let inline = px_css::view::with_dom(arena, root, |dom| {
        px_paint::svg::inline_images(
            arena,
            &|n| px_css::image_style::text_color(dom, n),
            &page_css,
        )
    })
    .unwrap_or_default();
    for item in inline {
        sizes.insert(item.node, (item.image.width, item.image.height));
        if item.ratio_only {
            ratio_only.insert(item.node);
        }
        set.vectors.insert(item.node, item.vector);
        set.elements.insert(item.node, item.image);
    }
    if res.images.is_empty() {
        return (set, sizes, ratio_only);
    }
    for id in arena.descendants(arena.document()) {
        if arena.get(id).is_none_or(|n| !is_picture(n)) {
            continue;
        }
        let found = crate::images::candidates(arena, id, width)
            .into_iter()
            .find_map(|raw| {
                let k = res.key(&raw)?;
                Some((res.images.get(&k)?, res.vectors.get(&k)))
            });
        if let Some((img, doc)) = found {
            sizes.insert(id, (img.width, img.height));
            set.elements.insert(id, img.clone());
            if let Some(doc) = doc {
                if doc.is_ratio_only() {
                    ratio_only.insert(id);
                }
                set.vectors.insert(
                    id,
                    px_paint::Vector {
                        doc: doc.clone(),
                        color: [0, 0, 0, 255],
                    },
                );
            }
        }
    }
    for url in background_urls(arena, root) {
        if let Some(img) = res.key(&url).and_then(|k| res.images.get(&k)) {
            set.urls.insert(url, img.clone());
        }
    }
    (set, sizes, ratio_only)
}

/// The images a page asks for, as keys (see [`Resources::key`]) in request
/// order: each `<img>`'s preferred candidate, then each `background-image`
/// URL, de-duplicated and capped (see [`crate::images::Wanted`]). Needs the
/// stylesheets in `res` already, because backgrounds come from computed style.
#[must_use]
pub fn image_plan(source: &str, res: &Resources) -> Vec<String> {
    let dom = parse_page(source);
    if dom.abandoned {
        return Vec::new();
    }
    let quirks = px_css::engine::quirks_mode_of(&dom);
    let arena = dom.arena;
    let mut engine =
        px_css::engine::StyleEngine::new(crate::images::PLAN_WIDTH as f32, 768.0, quirks);
    add_ua_sheets(&mut engine);
    add_sheets(&mut engine, res, &arena);
    let style_root = engine.style_root_for(&arena);
    if engine.resolve(&arena, &style_root).is_none() {
        return Vec::new();
    }
    let mut wanted = crate::images::Wanted::default();
    for id in arena.descendants(arena.document()) {
        let is_img = arena.get(id).is_some_and(is_picture);
        if is_img
            && let Some(key) = crate::images::candidates(&arena, id, crate::images::PLAN_WIDTH)
                .into_iter()
                .find_map(|raw| res.key(&raw))
        {
            wanted.add(key);
        }
    }
    for url in background_urls(&arena, &style_root) {
        if let Some(key) = res.key(&url) {
            wanted.add(key);
        }
    }
    wanted.keys
}

/// The `@font-face` rules the page's stylesheets declare that have a usable
/// `url()` source, in document order. Needs the stylesheets in `res` already.
#[must_use]
pub fn font_plan(source: &str, res: &Resources) -> Vec<px_css::font_face::FontFaceDecl> {
    let dom = parse_page(source);
    if dom.abandoned {
        return Vec::new();
    }
    let quirks = px_css::engine::quirks_mode_of(&dom);
    let arena = dom.arena;
    let mut engine =
        px_css::engine::StyleEngine::new(crate::images::PLAN_WIDTH as f32, 768.0, quirks);
    add_ua_sheets(&mut engine);
    add_sheets(&mut engine, res, &arena);
    engine.font_faces()
}

/// The size of the window's page area as layout measures it.
fn view_size(w: i32, h: i32) -> LogicalSize {
    LogicalSize::new(px(w), px(h))
}

impl Laid {
    /// Where the page's links are, bottom first.
    #[must_use]
    pub fn links(&self) -> Vec<LinkBox> {
        let hits = self.scene.hits().iter();
        hits.filter_map(|h| {
            let (x, y) = (px_of(h.rect.x), px_of(h.rect.y));
            Some(LinkBox {
                x,
                y,
                w: ceil_px(Au(h.rect.x.0.saturating_add(h.rect.width.0))) - x,
                h: ceil_px(Au(h.rect.y.0.saturating_add(h.rect.height.0))) - y,
                href: self.hrefs.get(&h.node)?.clone(),
            })
        })
        .collect()
    }

    /// The link the reader sees at a point of the page area, which is `view` px large
    /// and scrolled to `at`.
    #[must_use]
    pub fn link_at(&self, point: (i32, i32), at: &Positions, view: (i32, i32)) -> Option<&str> {
        self.href(self.node_at(point, at, view)?)
    }

    /// The element or text the reader sees at a point.
    #[must_use]
    pub fn node_at(
        &self,
        point: (i32, i32),
        at: &Positions,
        view: (i32, i32),
    ) -> Option<px_dom::NodeId> {
        let hit = self.scene.hit(point, at, view_size(view.0, view.1))?;
        Some(hit.node)
    }

    /// Where the link around `node` leads.
    #[must_use]
    pub fn href(&self, node: px_dom::NodeId) -> Option<&str> {
        self.hrefs.get(&node).map(String::as_str)
    }

    /// Whether Tab can stop at `node`: there is something of it to see.
    #[must_use]
    pub fn is_stop(&self, node: px_dom::NodeId) -> bool {
        self.stops.contains_key(&node)
    }

    /// The inside of the control `node`, where it is in the page area.
    #[must_use]
    pub fn slot(&self, node: px_dom::NodeId, at: &Positions, view: (i32, i32)) -> Option<Slot> {
        self.scene.control(node, at, view_size(view.0, view.1))
    }

    /// Scroll no further than it takes to have the stop `node` in sight, with a little
    /// room around it.
    pub fn reveal(&self, node: px_dom::NodeId, at: &mut Positions, view: (i32, i32)) {
        if let Some((rect, space)) = self.stops.get(&node) {
            self.reveal_rect(*rect, *space, 12, at, view);
        }
    }

    /// Scroll no further than it takes to have a stretch of the text in sight, clear of
    /// what a page may keep at its edges.
    pub fn reveal_text(&self, range: &Range<usize>, at: &mut Positions, view: (i32, i32)) {
        let place = self.text.pieces().iter().find_map(|p| {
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
            self.reveal_rect(rect, space, (view.1 / 5).clamp(12, 120), at, view);
        }
    }

    /// The byte of the page's text that a point is nearest to, in the smallest box around
    /// the point that has any text.
    #[must_use]
    pub fn text_at(&self, point: (i32, i32), at: &Positions, view: (i32, i32)) -> Option<usize> {
        let offsets = self.scene.scroll().offsets(at, view_size(view.0, view.1));
        let moved = |s: SpaceId| offsets.get(s.index()).copied().unwrap_or_default();
        let to = (px(point.0), px(point.1));
        let up = |n: px_dom::NodeId| self.parents.get(&n).copied();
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
            if let Some(found) = self.text.nearest(to, &moved, &within) {
                return Some(found);
            }
            inside = up(node);
        }
        self.text.nearest(to, &moved, &|_| true)
    }

    /// Whether a point is on a line of text that the reader sees there.
    #[must_use]
    pub fn is_on_text(&self, point: (i32, i32), at: &Positions, view: (i32, i32)) -> bool {
        let Some(node) = self.node_at(point, at, view) else {
            return false;
        };
        let offsets = self.scene.scroll().offsets(at, view_size(view.0, view.1));
        let (x, y) = (px(point.0), px(point.1));
        self.text.pieces().iter().any(|p| {
            let d = offsets.get(p.space.index()).copied().unwrap_or_default();
            let top = p.y + d.1;
            if y < top || y >= top + p.height {
                return false;
            }
            let (left, right) = p.span();
            x >= left + d.0
                && x < right + d.0
                && std::iter::successors(Some(node), |n| self.parents.get(n).copied())
                    .any(|n| Some(n) == p.node)
        })
    }

    /// The first byte of the page's text that is in sight.
    #[must_use]
    pub fn first_in_sight(&self, at: &Positions, view: (i32, i32)) -> usize {
        let offsets = self.scene.scroll().offsets(at, view_size(view.0, view.1));
        self.text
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
        room: i32,
        at: &mut Positions,
        view: (i32, i32),
    ) {
        let view = view_size(view.0, view.1);
        let tree = self.scene.scroll();
        let (mut x, mut y) = (px_of(rect.x), px_of(rect.y));
        let (w, h) = (ceil_px(rect.width), ceil_px(rect.height));
        let nearest = |from: i32, long: i32, now: i32, port: i32| {
            // The start wins over the end when both do not fit.
            if from >= now + room && from + long + room <= now + port {
                return now;
            }
            now.max(from + long + room - port).min(from - room)
        };
        let mut next = Some(space);
        while let Some(s) = next {
            let Some(found) = tree.spaces().get(s.index()) else {
                return;
            };
            let limit = tree.limit(s, view);
            let now = tree.position(s, at, view);
            match &found.moves {
                Moves::Scroller(b) => {
                    let (left, top) = (px_of(b.port.left), px_of(b.port.top));
                    let (wide, high) = (px_of(b.port.right) - left, px_of(b.port.bottom) - top);
                    let go = (
                        nearest(x - left, w, now.0, wide).clamp(0, limit.0),
                        nearest(y - top, h, now.1, high).clamp(0, limit.1),
                    );
                    at.boxes.insert(b.node, go);
                    x -= go.0;
                    y -= go.1;
                }
                Moves::Document => {
                    let port = (px_of(view.inline), px_of(view.block));
                    at.document = (
                        nearest(x, w, now.0, port.0).clamp(0, limit.0),
                        nearest(y, h, now.1, port.1).clamp(0, limit.1),
                    );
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
        let find = |name: &str| {
            let named = |by_id: bool| {
                self.anchors
                    .iter()
                    .find(|a| a.by_id == by_id && a.name == name)
            };
            named(true).or_else(|| named(false))
        };
        let decoded = percent_decode(fragment);
        if let Some(a) = find(fragment).or_else(|| find(decoded.as_deref()?)) {
            return a.at;
        }
        decoded
            .is_some_and(|d| d.eq_ignore_ascii_case("top"))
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
        let tree = self.scene.scroll();
        let (mut x, mut y) = (to.x, to.y);
        let mut space = Some(to.space);
        while let Some(s) = space {
            let Some(found) = tree.spaces().get(s.index()) else {
                return;
            };
            match &found.moves {
                Moves::Scroller(b) => {
                    let limit = tree.limit(s, view);
                    let now = tree.position(s, at, view);
                    let (left, top) = (px_of(b.port.left), px_of(b.port.top));
                    let wide = px_of(b.port.right) - left;
                    // Sideways only as far as it takes to show where it starts.
                    let seen = (x - left - now.0) >= 0 && (x - left - now.0) < wide;
                    let go = (
                        if seen {
                            now.0
                        } else {
                            (x - left).clamp(0, limit.0)
                        },
                        (y - top).clamp(0, limit.1),
                    );
                    at.boxes.insert(b.node, go);
                    x -= go.0;
                    y -= go.1;
                }
                Moves::Document => {
                    let limit = tree.limit(s, view);
                    at.document.1 = y.clamp(0, limit.1);
                }
                Moves::Sticky(_) | Moves::Viewport => {}
            }
            space = found.parent;
        }
    }

    /// Bring every scroll position within what this layout allows.
    pub fn clamp(&self, at: &mut Positions, view: (i32, i32)) {
        let view = view_size(view.0, view.1);
        let tree = self.scene.scroll();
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
        self.scroll_from(self.scroller_at(point, at, view), by, at, view)
    }

    /// The innermost thing that scrolls under a point: a box's content or the page.
    #[must_use]
    pub fn scroller_at(&self, point: (i32, i32), at: &Positions, view: (i32, i32)) -> SpaceId {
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
    pub fn scroll_from(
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
            let limit = tree.limit(space, size);
            let now = tree.position(space, at, size);
            let go = (
                if hand.0 {
                    now.0.saturating_add(dx).clamp(0, limit.0)
                } else {
                    now.0
                },
                if hand.1 {
                    now.1.saturating_add(dy).clamp(0, limit.1)
                } else {
                    now.1
                },
            );
            if go != now {
                self.put(space, go, at);
                return true;
            }
            next = tree.outside(space);
        }
    }

    /// Put a scrolling space at a position.
    pub fn put(&self, space: SpaceId, to: (i32, i32), at: &mut Positions) {
        if space == SpaceId::DOCUMENT {
            at.document = to;
        } else if let Some(b) = self.scene.scroll().scroller(space) {
            at.boxes.insert(b.node, to);
        }
    }

    /// The scroll position of a scrolling space.
    #[must_use]
    pub fn position(&self, space: SpaceId, at: &Positions, view: (i32, i32)) -> (i32, i32) {
        self.scene
            .scroll()
            .position(space, at, view_size(view.0, view.1))
    }

    /// What the keyboard scrolls until the reader clicks somewhere: the page, or, when
    /// it all fits in the window, the largest box in it that scrolls. A page laid out
    /// like an application has its text in such a box.
    #[must_use]
    pub fn main_scroller(&self, view: (i32, i32)) -> SpaceId {
        let size = view_size(view.0, view.1);
        let tree = self.scene.scroll();
        if tree.limit(SpaceId::DOCUMENT, size).1 > 0 {
            return SpaceId::DOCUMENT;
        }
        (0..tree.spaces().len())
            .filter_map(|i| match tree.nth(i) {
                Some((id, Moves::Scroller(b))) if b.by_hand.1 && tree.limit(id, size).1 > 0 => {
                    let (w, h) = (b.port.right - b.port.left, b.port.bottom - b.port.top);
                    Some((i64::from(w.0) * i64::from(h.0), id))
                }
                _ => None,
            })
            .max_by_key(|(area, id)| (*area, std::cmp::Reverse(*id)))
            .map_or(SpaceId::DOCUMENT, |(_, id)| id)
    }

    /// The scrollbar under a point of the page area.
    #[must_use]
    pub fn bar_at(&self, point: (i32, i32), at: &Positions, view: (i32, i32)) -> Option<Bar> {
        self.scene.bar_at(point, at, view_size(view.0, view.1))
    }

    /// The largest useful scroll offset of the page for a viewport `view_h` tall.
    pub fn max_scroll(&self, view_h: i32) -> i32 {
        (self.height - view_h).max(0)
    }

    /// Rasterize the page area, `width` by `view_h`, scrolled to `at`.
    pub fn render(&self, at: &Positions, width: u32, view_h: u32) -> Result<Canvas, String> {
        self.render_with(
            at,
            width,
            view_h,
            &Filling::new(self.forms.clone()),
            false,
            Marks::default(),
        )
    }

    /// The same, of a page being filled in. `active` when what the reader types goes to
    /// the page.
    pub fn render_with(
        &self,
        at: &Positions,
        width: u32,
        view_h: u32,
        filling: &Filling,
        active: bool,
        marks: Marks<'_>,
    ) -> Result<Canvas, String> {
        let view = (width as i32, view_h as i32);
        let mut list = self.scene.draw(
            at,
            view_size(view.0, view.1),
            &mut |list, place| match place {
                Place::Control(slot) => filling.draw(list, slot, active),
                Place::Line(line, d) => marks.draw(list, &self.text, line, d),
            },
        );
        filling.draw_over(&mut list, self, at, view);
        if let Some(words) = marks.words {
            let area = Rect {
                x: Au(0),
                y: Au(0),
                width: px(view.0),
                height: px(view.1),
            };
            px_paint::control::draw_words(&mut list, area, words);
        }
        px_paint::raster::rasterize_with(&list, width, view_h, &LayoutFonts)
            .map_err(|e| format!("raster: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::{drive_path, file_url};

    #[test]
    fn file_urls_and_paths_round_trip_for_both_path_styles() {
        assert_eq!(file_url("/tmp/a/p.html"), "file:///tmp/a/p.html");
        assert_eq!(file_url(r"C:\Users\u\p.html"), "file:///C:/Users/u/p.html");
        assert_eq!(drive_path("/C:/Users/u/b.png"), "C:/Users/u/b.png");
        assert_eq!(drive_path("/tmp/a/b.png"), "/tmp/a/b.png");
        assert_eq!(drive_path("/c/d.png"), "/c/d.png");
    }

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
            Some("next.html")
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
        assert!(resolve_css(Path::new("/a/b.html"), "http://x/y.css").is_none());
        assert!(resolve_css(Path::new("/a/b.html"), "//x/y.css").is_none());
        assert!(resolve_css(Path::new("/a/b.html"), "/etc/passwd").is_none());
        assert!(resolve_css(Path::new("/a/b.html"), "../c.css").is_none());
        assert_eq!(
            resolve_css(Path::new("/a/b.html"), "s/c.css"),
            Some(PathBuf::from("/a/s/c.css"))
        );
    }
}
