//! Inline `<svg>` elements as pictures (ADR 049).
//!
//! An `<svg>` element in an HTML document is a replaced element: layout gives
//! it a box from its `width` and `height` (attributes or CSS) and its
//! intrinsic size, and paint draws a bitmap in it. The bitmap is made here: the
//! element and its subtree are copied into `px-image`'s SVG document model and
//! rendered at the intrinsic size, with `currentColor` the element's computed
//! `color`. The result goes into [`crate::ImageSet::elements`] like an
//! `<img>`'s picture, and the document goes into [`crate::ImageSet::vectors`]
//! so paint renders it again at the size it is drawn (ADR 051).
//!
//! The page's cascade styles the elements inside as it does all others
//! ([`px_css::svg_style`]), the attributes among them that are style included. What a
//! `<use>` or a `url(#id)` names in another `<svg>` of the page is copied too: a page
//! often has all its icons in one that is not shown. So is what a `<use>` names in a file of
//! icons (`icons.svg#cart`), if whoever asks for the pictures has that file. Nothing inside
//! is scripted or fetched. The same limits as an SVG image apply, plus [`MAX_INLINE`] and [`MAX_NAMED`].
//!
//! Icons that come to the same are one document, so each is drawn once
//! ([`crate::imgpaint::Vector`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::sync::Arc;

use px_css::svg_style::Place;
use px_dom::{Arena, NodeId};
use px_image::svg::{Builder, Document};

use crate::display_list::ImageData;
use crate::imgpaint::{Kept, Vector};

/// Most inline SVG elements drawn per page.
pub const MAX_INLINE: usize = 4096;
/// Most elements copied from elsewhere into one, for being named in it.
pub const MAX_NAMED: usize = 256;

/// Where an address in a `<use>` leads, what is after its `#` left out.
#[derive(Clone, Debug)]
pub enum File {
    /// To the page itself.
    Here,
    There(Arc<Document>),
}

/// What is known of an address in a `<use>`. Nothing if it is not there, or not yet.
type FileOf<'a> = dyn Fn(&str) -> Option<File> + 'a;

/// The file that an element shows a part of, as it is written there: of a `<use>` whose
/// `href` is more than the name of something in the page.
#[must_use]
pub fn shows_of(node: &px_dom::Node) -> Option<&str> {
    let q = node.element_name()?;
    if &*q.ns != SVG_NS || &*q.local != "use" {
        return None;
    }
    let (file, _) = parts(href(node)?);
    (!file.is_empty()).then_some(file)
}

fn href(node: &px_dom::Node) -> Option<&str> {
    let mut attrs = node.attrs()?.iter();
    let href = attrs.find(|a| &*a.name.local == "href")?;
    Some(href.value.trim())
}

/// The address of a file, and the name of something in it.
fn parts(href: &str) -> (&str, &str) {
    href.split_once('#').unwrap_or((href, ""))
}

const SVG_NS: &str = "http://www.w3.org/2000/svg";

fn is_svg(arena: &Arena, id: NodeId) -> bool {
    arena
        .get(id)
        .and_then(|n| n.element_name())
        .is_some_and(|q| &*q.ns == SVG_NS && &*q.local == "svg")
}

/// Whether it matters what is written in an element of this name.
fn shows_text(name: &str) -> bool {
    matches!(name, "style" | "text" | "tspan" | "a")
}

/// The style of an element inside, and where it is drawn.
type StyleOf<'a> = dyn Fn(NodeId, Place) -> Option<px_css::svg_style::Declarations> + 'a;

/// The ids that an attribute's value names in this document.
fn names_in<'a>(name: &str, value: &'a str) -> Option<&'a str> {
    let id = if name == "href" {
        value.trim().strip_prefix('#')?
    } else {
        let (_, rest) = value.split_once("url(")?;
        let rest = rest.trim_start().trim_start_matches(['"', '\'']);
        let rest = rest.strip_prefix('#')?;
        rest.split(['"', '\'', ')']).next()?
    };
    (!id.is_empty()).then_some(id)
}

/// The elements in an `<svg>` that have an id: the first with each.
fn named(arena: &Arena) -> BTreeMap<&str, NodeId> {
    let mut out = BTreeMap::new();
    for id in arena.descendants(arena.document()) {
        let Some(node) = arena.get(id) else { continue };
        if node.element_name().is_some_and(|q| &*q.ns == SVG_NS)
            && let Some(name) = arena.attribute(id, "id")
        {
            out.entry(name).or_insert(id);
        }
    }
    out
}

/// Copy the subtree at `root` into a document, with what is named in it from elsewhere, and
/// say all that is in it in `key`. Iterative: the DOM may be deeper than the builder
/// allows, which is then an error, not a stack.
fn build(
    arena: &Arena,
    root: NodeId,
    all: &BTreeMap<&str, NodeId>,
    style_of: &StyleOf<'_>,
    file_of: &FileOf<'_>,
    key: &mut String,
) -> Option<Builder> {
    enum Step {
        /// An element, for this `<use>`.
        Enter(NodeId, Option<NodeId>),
        /// The rest of the root: what it names and does not have.
        Named,
        /// And what it shows of other files.
        Files,
        Exit,
    }
    let mut b = Builder::new();
    let mut stack = vec![
        Step::Exit,
        Step::Files,
        Step::Named,
        Step::Enter(root, None),
    ];
    let mut wanted: Vec<(String, Option<NodeId>)> = Vec::new();
    let mut had: BTreeSet<NodeId> = BTreeSet::new();
    let mut files: Vec<(&str, Arc<Document>, BTreeSet<&str>)> = Vec::new();
    let mut copied = 0;
    while let Some(step) = stack.pop() {
        match step {
            Step::Exit => {
                key.push('>');
                b.close();
            }
            Step::Files => {
                for (n, (_, file, parts)) in files.iter().enumerate() {
                    for part in parts {
                        file.lend(part, &before(n), &mut b).ok()?;
                    }
                }
            }
            Step::Named => {
                while let Some((id, user)) = wanted.pop() {
                    let Some(node) = all.get(&*id).filter(|n| !had.contains(n)) else {
                        continue;
                    };
                    copied += 1;
                    if copied > MAX_NAMED || is_svg(arena, *node) && *node == root {
                        return None;
                    }
                    // Again after it, for what is named in it.
                    stack.extend([Step::Named, Step::Exit, Step::Enter(*node, user)]);
                    b.open("defs", false, Vec::new()).ok()?;
                    key.push_str("<defs");
                    // What nothing puts elsewhere has its style from where it is.
                    if user.is_none()
                        && let Some(up) = arena.get(*node).and_then(px_dom::Node::parent)
                        && let Some(style) = style_of(up, Place::Outermost)
                    {
                        let _ = write!(key, "{style:?}");
                        b.cascaded(style);
                    }
                    break;
                }
            }
            Step::Enter(id, user) => {
                let node = arena.get(id)?;
                if let Some(q) = node.element_name() {
                    had.insert(id);
                    let attrs = node.attrs().unwrap_or_default().iter();
                    let attrs = attrs.map(|a| (&*a.name.local, &*a.value));
                    let by = (&*q.local == "use").then(|| user.unwrap_or(id));
                    let names = attrs.clone().filter_map(|(n, v)| names_in(n, v));
                    wanted.extend(names.map(|name| (name.to_owned(), by)));
                    // What it shows is under another name if it is in another file.
                    let mut shown = None;
                    if let Some(file) = shows_of(node)
                        && let Some(what) = file_of(file)
                    {
                        let part = href(node).map_or("", |h| parts(h).1);
                        match what {
                            File::Here => {
                                wanted.push((part.to_owned(), by));
                                shown = Some(format!("#{part}"));
                            }
                            File::There(doc) => {
                                let known = files.iter().position(|(f, ..)| *f == file);
                                let at = known.unwrap_or(files.len());
                                if known.is_none() {
                                    files.push((file, doc, BTreeSet::new()));
                                }
                                if let Some((.., parts)) = files.get_mut(at) {
                                    parts.insert(part);
                                }
                                shown = Some(format!("#{}{part}", before(at)));
                            }
                        }
                    }
                    let foreign = &*q.ns != SVG_NS;
                    let _ = write!(key, "<{foreign} {:?}", q.local);
                    for (n, v) in attrs.clone() {
                        // It says nothing of how it looks but by way of the cascade.
                        if !matches!(n, "class" | "style") {
                            let _ = write!(key, " {n}={v:?}");
                        }
                    }
                    let owned = attrs.map(|(n, v)| match &shown {
                        Some(shown) if n == "href" => (n.to_owned(), shown.clone()),
                        _ => (n.to_owned(), v.to_owned()),
                    });
                    let owned = owned.collect();
                    let _ = write!(key, "{shown:?}");
                    b.open(&q.local, foreign, owned).ok()?;
                    let place = match user {
                        _ if id == root => Place::Outermost,
                        Some(user) => Place::For(user),
                        None => Place::Here,
                    };
                    if let Some(style) = style_of(id, place) {
                        let _ = write!(key, "{style:?}");
                        let names = style.iter().filter_map(|(n, v)| names_in(n, v));
                        wanted.extend(names.map(|name| (name.to_owned(), by)));
                        b.cascaded(style);
                    }
                    let kids: Vec<NodeId> = arena.child_ids(id).collect();
                    if id != root {
                        stack.push(Step::Exit);
                    }
                    stack.extend(kids.into_iter().rev().map(|kid| Step::Enter(kid, user)));
                } else if let Some(t) = node.text()
                    && let Some(up) = node.parent().and_then(|p| arena.get(p))
                    && up.element_name().is_some_and(|q| shows_text(&q.local))
                {
                    let _ = write!(key, "{t:?}");
                    b.text(t);
                }
            }
        }
    }
    Some(b)
}

/// What is before a name of the file with this number. No page has a name like it.
fn before(file: usize) -> String {
    format!("\u{1}{file}-")
}

/// What stands for a document in the layout, and the document.
type Drawn = (Arc<ImageData>, Arc<Document>);

/// Documents by all that is in them, or that it is none.
pub(crate) type Known = BTreeMap<String, Option<Drawn>>;

/// One inline `<svg>` that has a picture.
#[derive(Clone, Debug)]
pub struct Inline {
    pub node: NodeId,
    /// Nothing to see, at the intrinsic size.
    pub image: Arc<ImageData>,
    /// The document, for rendering at the used size.
    pub vector: Vector,
    /// A `viewBox` and no absolute size: fills the width it is given.
    pub ratio_only: bool,
    /// Neither a `viewBox` nor a whole size: of no shape.
    pub shapeless: bool,
}

/// The picture of each outermost inline `<svg>` in `arena`. `color_of` gives
/// the computed `color` of an element (what `currentColor` means in it), and `style_of` its
/// style ([`px_css::svg_style::declarations`]). `file_of` has the files that it shows parts
/// of ([`shows_of`]). An element that is no document (limits)
/// has no picture and so is not a replaced element: it lays out as an empty inline. One that
/// is as it was the last time with `kept` is the same document.
#[must_use]
pub fn inline_images(
    arena: &Arena,
    color_of: &dyn Fn(NodeId) -> Option<[u8; 4]>,
    style_of: &StyleOf<'_>,
    file_of: &FileOf<'_>,
    kept: &Kept,
) -> Vec<Inline> {
    let mut out = Vec::new();
    let mut all = None;
    let mut before = kept.docs.take();
    let mut known = Known::new();
    let mut inside: BTreeSet<NodeId> = BTreeSet::new();
    for id in arena.descendants(arena.document()) {
        if out.len() >= MAX_INLINE || !is_svg(arena, id) || inside.contains(&id) {
            continue;
        }
        inside.extend(arena.descendants(id).filter(|n| is_svg(arena, *n)));
        let all = all.get_or_insert_with(|| named(arena));
        let mut key = String::new();
        let Some(built) = build(arena, id, all, style_of, file_of, &mut key) else {
            continue;
        };
        let had = before.remove(&key);
        let made = known.entry(key).or_insert_with(|| {
            if let Some(had) = had {
                return had;
            }
            let doc = Document::from_builder(built).ok()?;
            // It is drawn at the size it is shown, and only its own size counts here.
            let data = ImageData {
                width: 1,
                height: 1,
                natural: doc.intrinsic_size(),
                rgba: vec![0; 4],
            };
            Some((Arc::new(data), Arc::new(doc)))
        });
        let Some((image, doc)) = made else { continue };
        out.push(Inline {
            node: id,
            image: Arc::clone(image),
            vector: Vector {
                doc: Arc::clone(doc),
                color: color_of(id).unwrap_or([0, 0, 0, 255]),
                inline: true,
            },
            ratio_only: doc.is_ratio_only(),
            shapeless: doc.is_shapeless(),
        });
    }
    kept.docs.replace(known);
    out
}

/// A drawing of ours, `side` pixels wide and high, its colours not multiplied by the alpha.
#[must_use]
pub fn drawn(svg: &str, side: u32) -> Option<crate::raster::Canvas> {
    let doc = Document::parse(svg.as_bytes()).ok()?;
    let made = doc
        .render(side, side, [0, 0, 0, 255], &px_image::Limits::DEFAULT)
        .ok()?;
    let mut out = crate::raster::Canvas::new(side, side).ok()?;
    (out.pixels.len() == made.rgba.len()).then(|| {
        out.pixels = made.rgba;
        out
    })
}
