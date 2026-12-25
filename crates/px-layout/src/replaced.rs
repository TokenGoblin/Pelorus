//! Replaced elements: `<img>` with a decoded picture.
//!
//! Layout never decodes anything. The embedder decodes (or fails to) before
//! layout and hands over the **intrinsic size in CSS pixels** of each `<img>`
//! that has a picture ([`layout_document_with_images`]); an `<img>` without an
//! entry is not replaced and lays out as the inline element it is, with its
//! `alt` text as its content (HTML "rendering": an image that is not available
//! is represented by its alternative text).
//!
//! # Used size (CSS 2.1 section 10.3.2 and 10.6.2, CSS Sizing 3 section 5)
//!
//! A replaced element has an intrinsic width, height and ratio (the picture's;
//! the ratio is `width / height`). The *specified* width and height are the
//! computed `width` and `height` when they are not `auto`. The `width` and `height`
//! attributes are among them: HTML maps them to presentational hints of zero
//! specificity, so any author `width` wins, `auto` too (`px_css::hints`). The ratio is that
//! of `aspect-ratio` where that is stated without `auto`, or the element has none.
//!
//! - both specified: used as given;
//! - one specified: the other follows the intrinsic ratio;
//! - neither: the intrinsic size.
//!
//! `min-width`, `max-width`, `min-height` and `max-height` then apply to an
//! `auto` axis, the other axis following the ratio again. This is a simplified
//! form of the CSS 2.1 section 10.4 constraint table: it agrees with it
//! whenever at most one bound binds, which is every case that has a stated
//! answer in the specification's own examples. `box-sizing: border-box` has the
//! element's padding and border taken out of a stated size.
//!
//! `object-fit` and `object-position` do not change the box, only the picture
//! inside it; they are paint's.
//!
//! # How the table reaches the box walk
//!
//! A thread-local set for the duration of [`layout_document_with_images`] and
//! cleared by a guard (also when layout unwinds). Layout itself is single
//! threaded; the table is read-only while it is installed. The alternative,
//! threading a parameter through every step of `block.rs`, would touch
//! every signature of a file others are editing.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use app_units::Au;
use px_dom::{Arena, Node, NodeId};
use style::properties::ComputedValues;

use crate::block::{Edges, block_bounds, inline_bounds};
use crate::geom::au;

use crate::fragment::FragmentTree;

const AU_PER_PX: i64 = 60;

/// The largest used width or height, in px. A page cannot make a box that
/// overflows `Au`.
const MAX_PX: i64 = 1_000_000;

thread_local! {
    static TABLE: RefCell<Option<BTreeMap<NodeId, (u32, u32)>>> = const { RefCell::new(None) };
    static RATIO_ONLY: RefCell<BTreeSet<NodeId>> = const { RefCell::new(BTreeSet::new()) };
    static SIDEWAYS: RefCell<BTreeMap<NodeId, (Au, Au)>> = const { RefCell::new(BTreeMap::new()) };
    static FRAMES: RefCell<BTreeSet<NodeId>> = const { RefCell::new(BTreeSet::new()) };
}

struct Installed;

impl Drop for Installed {
    fn drop(&mut self) {
        TABLE.with(|t| *t.borrow_mut() = None);
        RATIO_ONLY.with(|t| t.borrow_mut().clear());
        FRAMES.with(|t| t.borrow_mut().clear());
        crate::control::install(BTreeMap::new());
    }
}

/// [`crate::block::layout_document_in`] with the intrinsic sizes, in CSS px, of the
/// `<img>` elements that have a picture. An entry with a zero side is ignored.
#[must_use]
pub fn layout_document_with_images(
    arena: &Arena,
    root: &px_css::view::StyleRoot,
    viewport_inline_size: Au,
    viewport_block_size: Option<Au>,
    images: &BTreeMap<NodeId, (u32, u32)>,
) -> Option<FragmentTree> {
    layout_document_with_pictures(
        arena,
        root,
        viewport_inline_size,
        viewport_block_size,
        images,
        &BTreeSet::new(),
    )
}

/// [`layout_document_with_images`], and the elements among `images` whose
/// picture has an aspect ratio but no size of its own (an SVG with a `viewBox`
/// and no `width`/`height`). With neither dimension specified such an element
/// is as wide as its containing block and as tall as the ratio says (CSS
/// Sizing 3 section 5.1, CSS 2.1 section 10.3.4), where any other picture takes
/// its intrinsic size. The entry in `images` still gives the ratio.
#[must_use]
pub fn layout_document_with_pictures(
    arena: &Arena,
    root: &px_css::view::StyleRoot,
    viewport_inline_size: Au,
    viewport_block_size: Option<Au>,
    images: &BTreeMap<NodeId, (u32, u32)>,
    ratio_only: &BTreeSet<NodeId>,
) -> Option<FragmentTree> {
    layout_document_with_controls(
        arena,
        root,
        viewport_inline_size,
        viewport_block_size,
        images,
        ratio_only,
        BTreeMap::new(),
    )
}

/// [`layout_document_with_pictures`], and the form controls of the document with the
/// size each has of its own (see [`crate::control::naturals`]).
#[must_use]
pub fn layout_document_with_controls(
    arena: &Arena,
    root: &px_css::view::StyleRoot,
    viewport_inline_size: Au,
    viewport_block_size: Option<Au>,
    images: &BTreeMap<NodeId, (u32, u32)>,
    ratio_only: &BTreeSet<NodeId>,
    controls: BTreeMap<NodeId, crate::control::Natural>,
) -> Option<FragmentTree> {
    layout_document_with_frames(
        arena,
        root,
        (viewport_inline_size, viewport_block_size),
        (images, ratio_only),
        controls,
        BTreeSet::new(),
    )
}

/// [`layout_document_with_controls`], and the elements that have another page in them:
/// 300 by 150 px where nothing says how large they are, and of no particular shape. A picture
/// can be among them that has no shape either, only a size. The
/// window and the pictures are as pairs.
#[must_use]
pub fn layout_document_with_frames(
    arena: &Arena,
    root: &px_css::view::StyleRoot,
    view: (Au, Option<Au>),
    pictures: (&BTreeMap<NodeId, (u32, u32)>, &BTreeSet<NodeId>),
    controls: BTreeMap<NodeId, crate::control::Natural>,
    frames: BTreeSet<NodeId>,
) -> Option<FragmentTree> {
    let keep = (false, None);
    layout_page(arena, root, view, pictures, controls, frames, keep).map(|d| d.0)
}

/// [`layout_document_with_frames`], with what is still true of the last layout of the same
/// page (see [`crate::block::Before`]), and whether to leave something for the next.
#[must_use]
pub fn layout_page(
    arena: &Arena,
    root: &px_css::view::StyleRoot,
    view: (Au, Option<Au>),
    (images, ratio_only): (&BTreeMap<NodeId, (u32, u32)>, &BTreeSet<NodeId>),
    controls: BTreeMap<NodeId, crate::control::Natural>,
    frames: BTreeSet<NodeId>,
    (keep, before): (bool, Option<crate::block::Before<'_>>),
) -> Option<(FragmentTree, Option<crate::block::Memo>)> {
    let mut ratio_only = ratio_only.clone();
    let mut table: BTreeMap<NodeId, (u32, u32)> = images
        .iter()
        // A canvas may have no pixels, and a picture that is still on its way none yet: what
        // is in them is not shown for that.
        .filter(|(k, (w, h))| {
            let is = |name| arena.get(**k).is_some_and(|n| n.is_html(name));
            *w > 0 && *h > 0 || is("canvas") || is("img")
        })
        .map(|(k, v)| (*k, *v))
        .collect();
    // One that has no size of its own is as large as a letter beside a list item (CSS Lists 3,
    // section 3.1).
    for (node, size) in &mut table {
        let up = arena.get(*node).and_then(px_dom::Node::parent);
        let marks = up.is_some_and(|p| px_css::generated::is_marker(arena, p));
        if marks && ratio_only.remove(node) {
            let em = root.data().borrow(*node).and_then(|d| {
                let style = d.styles.get_primary()?;
                Some(style.get_font().clone_font_size().computed_size().px())
            });
            let em = em.unwrap_or(16.0).round() as u32;
            *size = (em, em);
        }
    }
    let ratio_only = &ratio_only;
    let mut controls = controls;
    controls.retain(|node, own| {
        if let Some(d) = root.data().borrow(*node)
            && let Some(style) = d.styles.get_primary()
        {
            own.settle(style);
        }
        let bare = |d: style::data::ElementDataRef<'_>| {
            let style = d.styles.get_primary()?;
            Some(style.clone_appearance() == style::values::computed::Appearance::None)
        };
        *own != crate::control::Natural::Tick
            || root.data().borrow(*node).and_then(bare) != Some(true)
    });
    let natures = crate::block::Natures {
        pictures: table.clone(),
        shapes: ratio_only.clone(),
        controls: controls.clone(),
        frames: frames.clone(),
    };
    TABLE.with(|t| *t.borrow_mut() = Some(table));
    RATIO_ONLY.with(|t| *t.borrow_mut() = ratio_only.clone());
    FRAMES.with(|t| *t.borrow_mut() = frames);
    crate::control::install(controls);
    let _guard = Installed;
    crate::block::layout_document_again(arena, root, view, natures, keep, before)
}

/// The intrinsic size of `node`'s picture, if it has one.
pub(crate) fn intrinsic(node: NodeId) -> Option<(u32, u32)> {
    TABLE.with(|t| t.borrow().as_ref().and_then(|m| m.get(&node).copied()))
}

/// Say which elements hold something that was laid out by itself, and how large that is
/// (see [`crate::sideways`]).
pub(crate) fn set_sideways(all: BTreeMap<NodeId, (Au, Au)>) {
    SIDEWAYS.with(|t| *t.borrow_mut() = all);
}

fn sideways(node: NodeId) -> Option<(Au, Au)> {
    SIDEWAYS.with(|t| t.borrow().get(&node).copied())
}

/// Whether what is in `node` is not the page's content: it has a picture, or it is a
/// form control.
pub(crate) fn is_replaced(node: NodeId) -> bool {
    has_picture(node)
        || is_frame(node)
        || sideways(node).is_some()
        || crate::control::is_control(node)
}

fn is_frame(node: NodeId) -> bool {
    FRAMES.with(|t| t.borrow().contains(&node))
}

/// Whether `node` is a replaced element with a picture.
pub(crate) fn has_picture(node: NodeId) -> bool {
    intrinsic(node).is_some()
}

/// Whether `node`'s picture has a shape and no size of its own: it is as wide as there is
/// room for.
pub(crate) fn fills(node: NodeId) -> bool {
    RATIO_ONLY.with(|r| r.borrow().contains(&node))
}

/// Whether `node` keeps to its own size where a grid says nothing (CSS Grid 1, section 6.2):
/// a picture or a frame, and no control.
pub(crate) fn keeps_its_size(node: NodeId) -> bool {
    has_picture(node) || is_frame(node)
}

/// A replaced element whose `display` is inline-level: it sits on a line as one
/// atomic inline, exactly like an `inline-block`.
pub(crate) fn is_atomic_inline(node: NodeId, style: &ComputedValues) -> bool {
    use style::values::specified::box_::DisplayOutside;
    is_replaced(node) && matches!(style.clone_display().outside(), DisplayOutside::Inline)
}

fn attr<'a>(node: &'a Node, local: &str) -> Option<&'a str> {
    node.attrs()?
        .iter()
        .find(|a| &*a.name.local == local)
        .map(|a| &*a.value)
}

/// The text an `<img>` shows when its picture is not available: its `alt`,
/// whitespace as written (the inline run collapses it). `None` for another
/// element, for an `<img>` that has a picture, and for an empty or missing `alt`.
pub(crate) fn alt_text(node_id: NodeId, node: &Node) -> Option<String> {
    if node.element_name()?.local.as_ref() != "img" || has_picture(node_id) {
        return None;
    }
    let alt = attr(node, "alt")?;
    (!alt.trim().is_empty()).then(|| alt.to_string())
}

fn px_to_au(px: i64) -> Au {
    au((px.clamp(0, MAX_PX) * AU_PER_PX) as i32)
}

/// The inputs the used-size computation needs from the box walk.
pub(crate) struct Inputs<'a> {
    pub node_id: NodeId,
    pub style: &'a ComputedValues,
    /// The containing block's inline size.
    pub containing: Au,
    /// The containing block's inline size is what is being found out, so a `width` that is
    /// a percentage of it is as good as `auto` (CSS Sizing 3, section 5.2.1).
    pub unsized_container: bool,
    /// Its block size, where that is known.
    pub containing_block: Option<Au>,
    /// The content box's inline size, where a grid or a flex container has said it.
    pub given: Option<Au>,
    /// The content box's block size, where that of what is around it says it before anything
    /// is laid out ([`crate::shape::definite_height`]).
    pub height: Option<Au>,
    /// Border plus padding along each axis (inline, block).
    pub surround: (Au, Au),
    /// The margins beside it.
    pub margin: Au,
    /// `min-width`, `max-width` (content box).
    pub width_bounds: (Au, Option<Au>),
    /// `min-height`, `max-height` (content box).
    pub height_bounds: (Au, Option<Au>),
}

/// The size of a frame that says nothing about it, in px.
const FRAME: (i32, i32) = (300, 150);

/// The width and height of a shape, in 16.16 fixed point.
pub(crate) type Ratio = (i64, i64);

/// The shape that `aspect-ratio` gives, and whether it is only for as long as the element
/// has none of its own (`auto`).
fn stated_ratio(style: &ComputedValues) -> Option<(Ratio, bool)> {
    use style::values::generics::position::PreferredRatio;
    let ratio = style.clone_aspect_ratio();
    let PreferredRatio::Ratio(r) = ratio.ratio else {
        return None;
    };
    // Small enough to be multiplied by any length.
    let fixed = |v: style::values::CSSFloat| ((v * 65_536.0) as i64).min(1 << 31);
    let (w, h) = (fixed(r.0.0), fixed(r.1.0));
    (w > 0 && h > 0).then_some(((w, h), ratio.auto))
}

/// The width and height of the shape that a picture keeps.
pub(crate) fn shape(node: NodeId, style: &ComputedValues) -> Option<Ratio> {
    let (w, h) = intrinsic(node)?;
    let (w, h) = if is_frame(node) { (0, 0) } else { (w, h) };
    let stated = stated_ratio(style).filter(|(_, auto)| !auto || w == 0 || h == 0);
    let shape = stated.map_or((i64::from(w), i64::from(h)), |(ratio, _)| ratio);
    (shape.0 > 0 && shape.1 > 0).then_some(shape)
}

/// How wide the content box of `node` is in `containing` where nothing but its own style and
/// its picture say so, and a height of that box where that is known.
pub(crate) fn own_width(
    node_id: NodeId,
    style: &ComputedValues,
    (containing, height): (Au, Option<Au>),
    edges: &Edges,
) -> Option<Au> {
    let surround = (
        edges.border.inline_sum() + edges.padding.inline_sum(),
        edges.border.block_sum() + edges.padding.block_sum(),
    );
    let wide = inline_bounds(style, containing, surround.0);
    let tall = block_bounds(style, None, surround.1);
    let (width, _) = used_size(&Inputs {
        node_id,
        style,
        containing,
        unsized_container: false,
        containing_block: None,
        given: None,
        height,
        surround,
        margin: edges.margin.inline_sum(),
        width_bounds: (wide.min, wide.max),
        height_bounds: (tall.min, tall.max),
    })?;
    Some(width)
}

/// The used content-box size of a replaced element with a picture.
pub(crate) fn used_size(i: &Inputs<'_>) -> Option<(Au, Au)> {
    use style::computed_values::box_sizing::T as BoxSizing;
    use style::values::computed::Size;

    if let Some(size) = crate::control::used_size(i) {
        return Some(size);
    }
    let frame = is_frame(i.node_id);
    let (iw, ih) = match intrinsic(i.node_id) {
        Some((w, h)) => (i64::from(w), i64::from(h)),
        None if frame => (i64::from(FRAME.0), i64::from(FRAME.1)),
        None if sideways(i.node_id).is_some() => (0, 0),
        None => return None,
    };
    let border_box = i.style.clone_box_sizing() == BoxSizing::BorderBox;
    let content = |v: Au, surround: Au| {
        if border_box {
            (v - surround).max(Au(0))
        } else {
            v
        }
    };

    let mut w: Option<Au> = match i.style.clone_width() {
        Size::LengthPercentage(ref lp) if i.unsized_container => {
            lp.0.maybe_to_used_value(None)
                .map(|v| content(v, i.surround.0))
        }
        Size::LengthPercentage(ref lp) => {
            lp.0.maybe_to_used_value(Some(i.containing))
                .map(|v| content(v, i.surround.0))
        }
        _ => None,
    };
    w = i.given.or(w);
    let mut h: Option<Au> = match i.style.clone_height() {
        Size::LengthPercentage(ref lp) => {
            lp.0.maybe_to_used_value(i.containing_block)
                .map(|v| content(v, i.surround.1))
        }
        _ => None,
    };
    h = h.or(i.height);
    // The shape that the style gives it, or its own; 16.16 fixed point in the first case.
    let stated = stated_ratio(i.style).filter(|(_, auto)| !auto || frame || iw * ih == 0);
    if frame {
        // One has no shape of its own. A drawing without one has a size all the same.
        let own = if intrinsic(i.node_id).is_some() {
            (px_to_au(iw), px_to_au(ih))
        } else {
            let zoom = px_css::controls::Zoom::of(i.style);
            (zoom.px(FRAME.0), zoom.px(FRAME.1))
        };
        w = w.or((h.is_none() || stated.is_none()).then_some(own.0));
        h = h.or(stated.is_none().then_some(own.1));
    }
    if let Some(own) = sideways(i.node_id) {
        (w, h) = (w.or(Some(own.0)), h.or(Some(own.1)));
    }
    let (rw, rh) = stated.map_or((iw, ih), |(ratio, _)| ratio);
    // Which box has that shape (CSS Sizing 4, section 4.1).
    let around = match stated {
        Some((_, false)) if border_box => i.surround,
        _ => (Au(0), Au(0)),
    };

    // Following the ratio, rounding to the nearest Au.
    let follow = |v: Au, (num, den): (i64, i64), (from, to): (Au, Au)| {
        let long = i64::from((v + from).0) * num + den / 2;
        let long = (long / den.max(1)).clamp(0, i64::MAX >> 33) as i32;
        (au(long) - to).max(Au(0))
    };
    let by_ratio_h = |w: Au| follow(w, (rh, rw), around);
    let by_ratio_w = |h: Au| follow(h, (rw, rh), (around.1, around.0));
    let clamp = |v: Au, (min, max): (Au, Option<Au>)| {
        let capped = max.map_or(v, |m| v.min(m));
        capped.max(min)
    };
    let (wu, hu) = match (w, h) {
        (Some(w), Some(h)) => (clamp(w, i.width_bounds), clamp(h, i.height_bounds)),
        (Some(w), None) => {
            let wu = i.given.unwrap_or_else(|| clamp(w, i.width_bounds));
            (wu, clamp(by_ratio_h(wu), i.height_bounds))
        }
        (None, Some(h)) => {
            let hu = clamp(h, i.height_bounds);
            (clamp(by_ratio_w(hu), i.width_bounds), hu)
        }
        (None, None) => {
            let (w0, h0) = if fills(i.node_id) {
                // A shape and no size: as wide as the containing block. A box that is
                // as wide as what is in it gets nothing from it (CSS 2.1, 10.3.2, leaves
                // that open; the other browsers agree on this).
                let room = i.containing - i.margin;
                let w = (room - i.surround.0).max(Au(0));
                (w, by_ratio_h(w))
            } else if stated.is_some() {
                (px_to_au(iw), by_ratio_h(px_to_au(iw)))
            } else {
                (px_to_au(iw), px_to_au(ih))
            };
            let wc = clamp(w0, i.width_bounds);
            let h1 = if wc == w0 { h0 } else { by_ratio_h(wc) };
            let hc = clamp(h1, i.height_bounds);
            if hc == h1 {
                (wc, hc)
            } else {
                (clamp(by_ratio_w(hc), i.width_bounds), hc)
            }
        }
    };
    let cap = au((MAX_PX * AU_PER_PX) as i32);
    Some((wu.min(cap).max(Au(0)), hu.min(cap).max(Au(0))))
}
