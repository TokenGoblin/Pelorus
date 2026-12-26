//! Display-list construction: fragment tree plus computed style in, paint items out.
//!
//! # Painting order
//!
//! CSS 2.1 Appendix E, for what the engine has. Per stacking context (the root, and
//! any element with `position` other than `static` and a `z-index` other than
//! `auto`, any that is fixed, sticky or transformed, and any with `opacity` below 1): 1 the context root's background and border, 2 child contexts with
//! negative `z-index`, 3 in-flow non-positioned blocks' backgrounds and borders in
//! tree order, 4 non-positioned floats, 5 inline content (text placeholders), 6
//! positioned `z-index: auto` boxes and `z-index: 0` contexts in tree order, 7
//! positive `z-index` contexts in z order, ties in tree order, 8 the outlines of the
//! context's boxes, over everything else in it (step 10 of Appendix E). A float and a
//! positioned `z-index: auto` box are painted atomically as if they were contexts,
//! but their positioned descendants belong to the enclosing real context.
//!
//! `overflow` clips are not bracketed around subtrees (reordering would break the
//! nesting) but opened and closed per phase from each fragment's chain of
//! clipping ancestors, which layout knows ([`px_layout::scroll`]): an absolutely
//! positioned box escapes the clips between it and its containing block.
//!
//! The list is of the whole page, unscrolled. What moves when something scrolls, and
//! where the scrollbars go, is kept beside it in a [`Scene`].
//!
//! A box that is turned (`transform`, `rotate`, `scale`; layout does what only moves it) is
//! bracketed with [`Item::PushTurn`] and [`Item::PopTurn`]. The clips around it are opened
//! before that, and those in it are as the box is.
//!
//! What is done to a box once it is drawn (filters, blend modes, masks, clips of a shape) is
//! an [`Item::PushEffect`] around it, or a clip where that is all it is ([`effects`]).
//!
//! # Opacity
//!
//! A context whose root has `opacity` below 1 is bracketed with
//! [`Item::PushOpacity`] and [`Item::PopOpacity`] and so composited as one group; at
//! 0 nothing of it is emitted. An *inline* box has no bracket: its pieces and its
//! text sit among other boxes' on shared lines, so its alpha multiplies the
//! colours it paints with. That differs from a group only where its own parts
//! overlap, and an inline-block inside it is not faded.
//!
//! # Inline content
//!
//! A line fragment's children are the pieces of the inline boxes drawn on it
//! (`FragmentKind::Inline`, with a border or a background) and the inline-blocks
//! sitting on it. Per line, in the inline step: each piece's background and border,
//! outermost first (a piece owns only the side edges its kind says), then the
//! line's text, each run in the `color` and `visibility` of its own element; the
//! inline-blocks are painted after, each atomically as if it were a stacking
//! context (its own background, blocks, floats and text), so an inline-block that
//! overlaps text paints over all of the line's text, not only the text before it.
//! The items of a flex or grid container are painted like inline-blocks.
//!
//! # What is drawn
//!
//! - Canvas: a white [`Item::FillRect`] over the viewport, then the root element's
//!   background colour when it has one, else the `<body>`'s when the root is
//!   `html` (CSS Backgrounds 3 section 2.11.2). The element whose background
//!   propagated paints none of its own.
//! - `background-color`: one `FillRect` for the box named by `background-clip`
//!   (border box by default). Of a padding that is a percentage `content-box` knows
//!   nothing. Nothing for a fully transparent colour. Alpha is passed through.
//! - `background-image`: `url()` and gradient layers, see [`crate::imgpaint`].
//! - `box-shadow`: an outer shadow under the box's background, an inset one over
//!   its background and under its border, the first listed on top.
//! - `outline`: a ring outside the border edge, with the corners' radii grown to
//!   match; `auto` is a solid one.
//! - Borders: one [`Item::Border`], sides in top, right, bottom, left order, when
//!   any side is drawn with a width. `none` and `hidden` become width zero and
//!   style `None`.
//! - `border-radius` and `corner-shape` (CSS Backgrounds 3 section 5, CSS Borders
//!   4): a box with a rounded corner emits [`Item::FillRoundedRect`] for its
//!   background, [`Item::RoundedBorder`] for its border and
//!   [`Item::PushRoundedClip`] for its `overflow` clip, in place of the plain
//!   items; radii are resolved against the border box (percentages included),
//!   clamped so adjacent curves never overlap, and reduced by the border widths
//!   for the padding edge (a `padding-box` background, the clip). A box without a
//!   rounded corner emits exactly the plain items. A piece of an inline box does
//!   not round the edges it does not own.
//! - `overflow` other than `visible` (including `clip`): [`Item::PushClip`] at the
//!   padding box after the box's own background and border, [`Item::PopClip`]
//!   after its last descendant.
//! - Text: one [`Item::GlyphRun`] per text run of each line fragment, pen positions
//!   in page space on the baseline (see `emit_line`), in the `color` of the run's
//!   element. [`Item::TextRun`] is no longer emitted; the enum variant stays
//!   because the IPC wire still carries it. The font id is the layout registry's
//!   `px_text::FontId` number: whoever rasterizes must supply the same fonts under
//!   the same ids.
//! - `visibility: hidden | collapse`: the box's own background and border (and,
//!   for lines, text) are skipped; descendants are still visited and paint if
//!   their own computed `visibility` is `visible`.
//!
//! # Iterative
//!
//! One explicit stack, no recursion: a 100,000-deep document builds on a small
//! thread stack, as layout does.

use px_css::paint::{
    BackgroundClip, CornerKind, Decoration, LineStyle, PaintCorner, PaintStyle, RadiusLen, Rgba,
    TablePart, paint_style,
};
use px_css::view::StyleRoot;
use px_dom::{Arena, NodeId};
use px_layout::block::legend_of;
use px_layout::fragment::{FragmentId, FragmentKind, FragmentTree};
use px_layout::geom::{Au, px};
use px_layout::scroll::SpaceId;
use px_layout::turn::Turn;

mod effects;
mod frame;
mod ink;
mod stroke;

use crate::control::Slot;
use crate::display_list::{
    BorderSide, BorderStyle, Color, Corner, CornerShape, DisplayList, FontId, Item,
    PositionedGlyph, Rect, RoundedRect,
};
use crate::frame::FrameSlot;
use crate::imgpaint::{self, ImageSet};
use crate::scene::Scene;

fn color(c: Rgba) -> Color {
    Color {
        r: c[0],
        g: c[1],
        b: c[2],
        a: c[3],
    }
}

/// What a fragment inherits from the nearest ancestor that has a style.
#[derive(Clone, Copy)]
struct Inherited {
    color: Rgba,
    visible: bool,
}

/// One thing a phase paints.
#[derive(Clone, Copy)]
enum Op {
    /// A box's background and border.
    Boxed(FragmentId),
    /// A line's text placeholder.
    Text(FragmentId),
    /// A box's outline.
    Outline(FragmentId),
    /// What is behind a box of the top layer.
    Backdrop(FragmentId),
}

/// A unit of Appendix E painting: a real stacking context, or a *pseudo* one (a
/// float, or a positioned box with `z-index: auto`) painted atomically as if it
/// were one, whose positioned descendants are hoisted into the enclosing real
/// context.
#[derive(Default)]
struct Unit {
    /// The box whose own background and border open the unit (step 1).
    root_box: Option<FragmentId>,
    /// Child contexts with negative `z-index` (step 2), in discovery order.
    negative: Vec<(i32, usize)>,
    /// In-flow non-positioned blocks (step 3).
    blocks: Vec<Op>,
    /// Non-positioned floats (step 4).
    floats: Vec<usize>,
    /// Inline content (step 5): per line, the inline boxes' backgrounds and
    /// borders outermost first, then the line's text.
    inline: Vec<Op>,
    /// Inline-blocks (step 5, after the line's text): each painted atomically as
    /// if it were a stacking context (CSS 2.1 Appendix E, 7.2.1).
    atomics: Vec<usize>,
    /// Positioned `z-index: auto` boxes and `z-index: 0` contexts (step 6), in
    /// tree order.
    zero: Vec<usize>,
    /// Child contexts with positive `z-index` (step 7).
    positive: Vec<(i32, usize)>,
    /// The top layer, over all the page, by the place of each in it. Only in the root.
    top: Vec<(usize, usize)>,
    /// It is in the top layer, and has something behind it.
    backdrop: bool,
    /// Outlines of this unit's boxes (step 10).
    outlines: Vec<Op>,
    /// Something in it is mixed with what it is on (`mix-blend-mode`), which goes no further
    /// than this stacking context.
    apart: bool,
    /// Nothing of the box itself is seen, but it shares its space with what is in it.
    bare: bool,
    /// The group alpha when the unit is an `opacity` context.
    opacity: Option<u8>,
    /// The scrollers among this unit's blocks: their bars go over its inline
    /// content. A scroller that opens a unit has its own over all of it.
    scrollers: Vec<FragmentId>,
}

enum Job {
    Unit(usize),
    Ops(Vec<Op>),
    Bars(Vec<FragmentId>),
    EndGroup,
    /// The end of a turned box: the clips that were open around the one that it is in.
    EndTurn(Vec<FragmentId>),
    /// A turned box goes on that was left for what is in one space with it.
    GoOn(Opened),
    /// The end of a box that something is done to: whether it has an effect and a clip of
    /// its own, and the clips as in `EndTurn`.
    EndEffect(bool, bool, Vec<FragmentId>),
}

/// A turned box that is being drawn.
#[derive(Clone, Copy)]
struct Opened {
    node: Option<NodeId>,
    turn: Turn,
    space: px_layout::scroll::SpaceId,
    /// Its place in the scene.
    index: Option<usize>,
}

/// Per-fragment facts gathered once, top-down.
struct Facts {
    /// Where those are that are turned out of the plane.
    deep: std::collections::BTreeMap<FragmentId, px_css::space::Placed>,
    style: Vec<Option<PaintStyle>>,
    /// What the fragment inherits from its parent.
    inherited: Vec<Inherited>,
    /// The table that each column is in.
    tables: std::collections::BTreeMap<FragmentId, FragmentId>,
    /// The letters that lines under text have met.
    shapes: std::cell::RefCell<ink::Shapes>,
}

/// The `overflow` clips that apply to `f`, outermost first. Layout knows which boxes
/// an absolutely positioned one escapes (see [`px_layout::scroll`]). They are at least those
/// of `outer`: nothing escapes from a turned box.
fn clips(tree: &FragmentTree, f: FragmentId, outer: &[FragmentId]) -> Vec<FragmentId> {
    let mut out: Vec<FragmentId> =
        std::iter::successors(tree.scroll().clip_of(f), |c| tree.scroll().clip_of(*c)).collect();
    out.reverse();
    if out.starts_with(outer) {
        out
    } else {
        outer.to_vec()
    }
}

/// How the box `f` is turned, if it is.
fn turn_of(tree: &FragmentTree, facts: &Facts, f: FragmentId) -> Option<Turn> {
    if let Some(s) = tree.sideways(f) {
        return Some(s.turn);
    }
    if let Some(deep) = facts.deep.get(&f) {
        let nothing = Turn::flat([0; 4], (Au(0), Au(0)));
        return Some(deep.turn.map_or(nothing, |t| Turn {
            m: t.m,
            at: t.at,
            to: t.to,
            far: t.far,
        }));
    }
    let t = facts.style.get(f.index())?.as_ref()?.turned?;
    let fragment = tree.get(f)?;
    if !matches!(
        fragment.kind,
        FragmentKind::Block | FragmentKind::AnonymousBlock
    ) {
        return None;
    }
    let r = frag_rect(fragment);
    let at = (
        add(r.x, t.origin.0.resolve(r.width)),
        add(r.y, t.origin.1.resolve(r.height)),
    );
    Some(Turn::flat(t.m, at))
}

/// Find where the boxes are that are turned out of the plane, and which of them have their
/// back in front.
fn look_deep(dom: px_css::view::Dom<'_>, tree: &FragmentTree, facts: &mut Facts) {
    let deep = |s: &Option<PaintStyle>| s.is_some_and(|s| s.in_depth);
    if !facts.style.iter().any(deep) {
        return;
    }
    let mut boxes = std::collections::BTreeMap::new();
    let mut all = Vec::new();
    for (_, id) in tree.in_layout_order() {
        let Some(f) = tree.get(id).filter(|f| f.kind == FragmentKind::Block) else {
            continue;
        };
        let Some(node) = f.node else { continue };
        let r = frag_rect(f);
        boxes.entry(node).or_insert([r.x, r.y, r.width, r.height]);
        if facts.style.get(id.index()).is_some_and(deep) {
            all.push((id, node));
        }
    }
    for (id, node) in all {
        let border = |n: NodeId| boxes.get(&n).copied();
        let Some(placed) = px_css::space::placed(dom, node, &border) else {
            continue;
        };
        if let Some(Some(style)) = facts.style.get_mut(id.index()) {
            style.turned_away = style.one_sided && placed.away;
        }
        facts.deep.insert(id, placed);
    }
}

/// The units in a box that shares its space with them, the furthest away first: those that
/// are behind it, and those that are not.
fn by_depth(facts: &Facts, units: &[Unit], id: FragmentId, all: Vec<usize>) -> [Vec<usize>; 2] {
    let own = facts.deep.get(&id);
    let placed = |u: usize| {
        let of = units.get(u)?.root_box?;
        facts.deep.get(&of).filter(|p| !p.shares.is_empty())
    };
    // Those that are as it is are before it or behind it, wherever they are on it.
    let level = all
        .iter()
        .all(|u| placed(*u).is_none_or(|p| p.before.is_some()));
    let still = if level { 0 } else { own.map_or(0, |p| p.near) };
    let near = |u: usize| match placed(u) {
        Some(p) if level => p.before.unwrap_or(0),
        Some(p) => p.near,
        None => still,
    };
    let mut all: Vec<(i64, usize)> = all.into_iter().map(|u| (near(u), u)).collect();
    all.sort_by_key(|(near, _)| *near);
    let (behind, rest): (Vec<_>, Vec<_>) = all.into_iter().partition(|(near, _)| *near < still);
    [behind, rest].map(|all| all.into_iter().map(|(_, u)| u).collect())
}

/// One top-down pass: styles and inheritance.
fn gather(
    tree: &FragmentTree,
    root: FragmentId,
    style_of: impl Fn(NodeId) -> Option<PaintStyle>,
) -> Facts {
    let n = tree.len();
    let initial = Inherited {
        color: [0, 0, 0, 255],
        visible: true,
    };
    let mut facts = Facts {
        deep: std::collections::BTreeMap::new(),
        style: vec![None; n],
        inherited: vec![initial; n],
        tables: std::collections::BTreeMap::new(),
        shapes: std::cell::RefCell::default(),
    };
    let mut stack = vec![(root, initial)];
    let mut table = root;
    while let Some((id, inherited)) = stack.pop() {
        let Some(fragment) = tree.get(id) else {
            continue;
        };
        let i = id.index();
        let style = fragment.node.and_then(&style_of);
        facts.style[i] = style;
        // What is in a table comes after it, its columns first.
        match style.map_or(TablePart::None, |s| s.part) {
            TablePart::Column => {
                facts.tables.insert(id, table);
            }
            TablePart::None => table = id,
            TablePart::Row | TablePart::Rows => {}
        }
        facts.inherited[i] = inherited;
        let mut out = inherited;
        if fragment.kind != FragmentKind::Line
            && let Some(s) = style
        {
            out = Inherited {
                color: s.text_fill.unwrap_or(s.color),
                visible: s.visible,
            };
        }
        for kid in tree.children(id).iter().rev() {
            stack.push((*kid, out));
        }
    }
    facts
}

/// Sort every fragment into the unit and phase Appendix E paints it in.
///
/// One pre-order walk per real stacking context, not entering a nested real
/// context (it gets its own walk, off the work list). Positioned descendants of a
/// pseudo unit are registered with the enclosing real context, so tree order among
/// them survives.
fn build_units(
    tree: &FragmentTree,
    facts: &Facts,
    arena: &px_dom::Arena,
    root: FragmentId,
    top: &[NodeId],
) -> Vec<Unit> {
    let mut units: Vec<Unit> = vec![Unit::default()];
    units[0].root_box = facts.style[root.index()].map(|_| root);
    let faded = |s: &PaintStyle| (s.opacity < 255).then_some(s.opacity);
    let mut contexts = vec![(0usize, root)];
    while let Some((real, ctx_root)) = contexts.pop() {
        let first = contexts.len();
        // The flag marks an inline-block: a block-level fragment that is a child
        // of a line.
        let mut stack = inside(tree, facts, arena, ctx_root, real);
        while let Some((id, carried, atomic)) = stack.pop() {
            let Some(fragment) = tree.get(id) else {
                continue;
            };
            if fragment.kind != FragmentKind::Line
                && facts.style[id.index()].is_some_and(|s| s.turned_away && !s.shares_space)
            {
                continue;
            }
            let mut kids_unit = carried;
            if fragment.kind != FragmentKind::Line
                && facts.style[id.index()].is_some_and(|s| s.outline.is_some())
            {
                // Collected with the real context: a float's outline is above the
                // text beside it too.
                units[real].outlines.push(Op::Outline(id));
            }
            if fragment.kind == FragmentKind::Line {
                // Inline boxes first, so their backgrounds and borders are under
                // the text; they have no children of their own.
                for kid in tree.children(id) {
                    if tree
                        .get(*kid)
                        .is_some_and(|k| matches!(k.kind, FragmentKind::Inline { .. }))
                    {
                        units[carried].inline.push(Op::Boxed(*kid));
                        if facts.style[kid.index()].is_some_and(|s| s.outline.is_some()) {
                            units[real].outlines.push(Op::Outline(*kid));
                        }
                    }
                }
                units[carried].inline.push(Op::Text(id));
                if !atomic {
                    let kids = atoms(tree, id).into_iter().rev();
                    stack.extend(kids.map(|k| (k, carried, true)));
                }
                continue;
            } else if tree.sideways(id).is_some() {
                let u = units.len();
                units.push(Unit {
                    root_box: Some(id),
                    ..Unit::default()
                });
                units[carried].atomics.push(u);
                contexts.push((u, id));
                continue;
            } else if let Some(place) = fragment.node.and_then(|n| {
                let block = fragment.kind == FragmentKind::Block;
                top.iter().position(|t| *t == n).filter(|_| block)
            }) {
                let u = units.len();
                units.push(Unit {
                    root_box: Some(id),
                    opacity: facts.style[id.index()].as_ref().and_then(faded),
                    backdrop: true,
                    ..Unit::default()
                });
                units[0].top.push((place, u));
                contexts.push((u, id));
                continue;
            } else if let Some(s) = facts.style[id.index()]
                && let Some(alpha) = faded(&s)
                && !(s.positioned && s.z_index.is_some())
            {
                // A stacking context at the `z-index: 0` level, whatever kind of
                // box it is.
                let u = units.len();
                units.push(Unit {
                    root_box: Some(id),
                    opacity: Some(alpha),
                    ..Unit::default()
                });
                units[real].zero.push(u);
                contexts.push((u, id));
                continue;
            } else if atomic
                && fragment.fill.is_none()
                && !facts.style[id.index()].is_some_and(|s| s.positioned)
            {
                let u = units.len();
                units.push(Unit {
                    root_box: facts.style[id.index()].map(|_| id),
                    ..Unit::default()
                });
                units[carried].atomics.push(u);
                stack.extend(inside(tree, facts, arena, id, u));
                continue;
            } else if let Some(s) = facts.style[id.index()] {
                if s.positioned
                    && let Some(z) = s.z_index
                {
                    let u = units.len();
                    units.push(Unit {
                        root_box: Some(id),
                        opacity: faded(&s),
                        bare: s.turned_away,
                        ..Unit::default()
                    });
                    match z {
                        z if z < 0 => units[real].negative.push((z, u)),
                        0 => units[real].zero.push(u),
                        z => units[real].positive.push((z, u)),
                    }
                    contexts.push((u, id));
                    continue;
                } else if s.positioned || s.floated {
                    let u = units.len();
                    units.push(Unit {
                        root_box: Some(id),
                        ..Unit::default()
                    });
                    if s.positioned {
                        units[real].zero.push(u);
                    } else {
                        units[carried].floats.push(u);
                    }
                    kids_unit = u;
                } else {
                    units[carried].blocks.push(Op::Boxed(id));
                    if tree.scroll().scroller(tree.scroll().inside(id)).is_some() {
                        units[carried].scrollers.push(id);
                    }
                }
            } else if fragment.fill.is_some() {
                // A box with no element behind it that paints a solid colour:
                // a collapsed table border segment.
                units[carried].blocks.push(Op::Boxed(id));
            }
            stack.extend(inside(tree, facts, arena, id, kids_unit));
        }
        // Behind the outermost one is the page's background.
        let mixes = |(_, r): &(usize, FragmentId)| facts.style[r.index()].is_some_and(|s| s.blends);
        if real != 0 && contexts[first..].iter().any(mixes) {
            units[real].apart = true;
        }
    }
    units
}

/// What is in a box and is to be painted with `unit`, the last first. A line goes with
/// `true` when what is in it comes by itself.
fn inside(
    tree: &FragmentTree,
    facts: &Facts,
    arena: &px_dom::Arena,
    id: FragmentId,
    unit: usize,
) -> Vec<(FragmentId, usize, bool)> {
    let kids = tree.children(id).iter().rev();
    if facts.style[id.index()].is_some_and(|s| s.holds_items) {
        return kids.map(|k| (*k, unit, true)).collect();
    }
    let Some(ordered) = beside_lines(tree, facts, arena, id) else {
        return kids.map(|k| (*k, unit, false)).collect();
    };
    let ordered = ordered.into_iter().rev();
    let ordered = ordered.map(|(k, atomic)| (k, unit, atomic));
    let lines = kids.filter(|k| is_line(tree, **k));
    ordered.chain(lines.map(|k| (*k, unit, true))).collect()
}

fn is_line(tree: &FragmentTree, id: FragmentId) -> bool {
    tree.get(id).is_some_and(|f| f.kind == FragmentKind::Line)
}

/// The boxes that stand in a line as letters do.
fn atoms(tree: &FragmentTree, line: FragmentId) -> Vec<FragmentId> {
    let kids = tree.children(line).iter().copied();
    let is_box = |k: &FragmentId| {
        let kind = tree.get(*k).map(|f| f.kind);
        kind.is_some_and(|k| !matches!(k, FragmentKind::Inline { .. }))
    };
    kids.filter(is_box).collect()
}

/// What is in a box that has lines and beside them a positioned box, in the order of the
/// document: a box that is out of the flow is laid out before the line that it is written
/// in, but is over what comes before it there, as the number on a button for a cart is. With
/// each is whether it stands in a line. `None` if the order that they have will do.
fn beside_lines(
    tree: &FragmentTree,
    facts: &Facts,
    arena: &px_dom::Arena,
    id: FragmentId,
) -> Option<Vec<(FragmentId, bool)>> {
    let kids = tree.children(id);
    let is_over =
        |k: &FragmentId| !is_line(tree, *k) && facts.style[k.index()].is_some_and(|s| s.positioned);
    if !kids.iter().any(is_over) || !kids.iter().any(|k| is_line(tree, *k)) {
        return None;
    }
    let mut all: Vec<(FragmentId, bool)> = Vec::new();
    for k in kids {
        if is_line(tree, *k) {
            all.extend(atoms(tree, *k).into_iter().map(|a| (a, true)));
        } else {
            all.push((*k, false));
        }
    }
    if !all.iter().any(|k| k.1) {
        return None;
    }
    let node = |k: &FragmentId| tree.get(*k).and_then(|f| f.node);
    let mut wanted: std::collections::BTreeMap<NodeId, usize> =
        all.iter().filter_map(|k| Some((node(&k.0)?, 0))).collect();
    let around = tree.get(id)?.node.or_else(|| {
        let first = all.iter().find_map(|k| node(&k.0))?;
        arena.get(first)?.parent()
    })?;
    let mut left = wanted.len();
    let mut next = vec![around];
    let mut place = 0;
    while let Some(n) = next.pop() {
        place += 1;
        if let Some(at) = wanted.get_mut(&n) {
            *at = place;
            left -= 1;
            if left == 0 {
                break;
            }
        }
        next.extend(arena.children(n).unwrap_or_default().iter().rev());
    }
    if left != 0 {
        return None;
    }
    all.sort_by_key(|k| node(&k.0).and_then(|n| wanted.get(&n)).copied());
    Some(all)
}

/// Walk the units in painting order and emit their items.
fn emit(
    scene: &mut Scene,
    tree: &FragmentTree,
    facts: &Facts,
    mut units: Vec<Unit>,
    propagated: Option<NodeId>,
    styles: &Styles<'_, '_>,
) {
    let mut jobs = vec![Job::Unit(0)];
    // The clips that are open around the turned box this is in, if it is in one.
    let mut outer: Vec<FragmentId> = Vec::new();
    // The turned boxes that this is in, the innermost last.
    let mut opened: Vec<Opened> = Vec::new();
    while let Some(job) = jobs.pop() {
        match job {
            Job::Ops(ops) => emit_ops(scene, tree, facts, &outer, &ops, propagated, styles),
            Job::Bars(boxes) => emit_bars(scene, tree, facts, &outer, &boxes, styles),
            Job::EndGroup => scene.list.push(Item::PopOpacity),
            Job::EndEffect(effect, clip, before) => {
                if effect {
                    scene.list.push(Item::PopEffect);
                }
                if clip {
                    scene.list.push(Item::PopClip);
                }
                set_clips(scene, tree, facts, &mut outer, &before);
            }
            Job::EndTurn(before) => {
                scene.list.push(Item::PopTurn);
                scene.turn_back();
                opened.pop();
                set_clips(scene, tree, facts, &mut outer, &before);
            }
            Job::GoOn(of) => {
                scene.list.push(Item::PushTurn { turn: of.turn });
                scene.mark(of.space);
                scene.turn_to(of.index);
                opened.push(of);
            }
            Job::Unit(u) => {
                let Some(mut unit) = units.get_mut(u).map(std::mem::take) else {
                    continue;
                };
                let mut top = unit.top;
                top.sort_by_key(|(place, _)| *place);
                for (_, c) in top.into_iter().rev() {
                    jobs.push(Job::Unit(c));
                }
                if unit.backdrop
                    && let Some(r) = unit.root_box
                {
                    emit_ops(
                        scene,
                        tree,
                        facts,
                        &outer,
                        &[Op::Backdrop(r)],
                        propagated,
                        styles,
                    );
                }
                if unit.opacity == Some(0) {
                    continue;
                }
                if let Some((root, turn)) = unit
                    .root_box
                    .and_then(|r| Some((r, turn_of(tree, facts, r)?)))
                {
                    let space = tree.scroll().space_of(root);
                    let within = tree.sideways(root).map(|s| s.of);
                    let node = within.or_else(|| tree.get(root).and_then(|f| f.node));
                    let within = within.is_some();
                    // One that shares the space of what it is in is not drawn on that.
                    let shares = facts.deep.get(&root).map(|p| p.shares.as_slice());
                    let on = opened.last().copied().filter(|o| {
                        let on = |n| shares.is_some_and(|s| s.contains(&n));
                        o.node.is_some_and(on)
                    });
                    if let Some(on) = on {
                        scene.list.push(Item::PopTurn);
                        scene.turn_back();
                        opened.pop();
                        jobs.push(Job::GoOn(on));
                    }
                    if turn.determinant() == 0 {
                        // It is known where it is not to be seen.
                        scene.turn(turn, space, node, within);
                        scene.turn_back();
                        let shares = facts.style[root.index()].is_some_and(|s| s.shares_space);
                        if !shares {
                            continue;
                        }
                        // Seen from its edge, as the middle of a cube may be.
                        unit.bare = true;
                    } else {
                        // What clips the box clips it where it ends up.
                        let before = outer.clone();
                        set_clips(scene, tree, facts, &mut outer, &clips(tree, root, &before));
                        scene.list.push(Item::PushTurn { turn });
                        scene.mark(space);
                        scene.turn(turn, space, node, within);
                        opened.push(Opened {
                            node,
                            turn,
                            space,
                            index: scene.turned_in(),
                        });
                        jobs.push(Job::EndTurn(before));
                    }
                }
                let mut deep = [Vec::new(), Vec::new()];
                if let Some(root) = unit.root_box
                    && facts.style[root.index()].is_some_and(|s| s.shares_space)
                    && !facts.deep.is_empty()
                {
                    let mut all = std::mem::take(&mut unit.negative);
                    all.extend(std::mem::take(&mut unit.zero).into_iter().map(|u| (0, u)));
                    all.append(&mut unit.positive);
                    all.sort_by_key(|(z, _)| *z);
                    let mut all: Vec<usize> = all.into_iter().map(|(_, u)| u).collect();
                    if unit.bare {
                        // The rest of what is in it is on it.
                        all.retain(|u| {
                            let root = units.get(*u).and_then(|u| u.root_box);
                            root.is_some_and(|r| {
                                let shares = |s: PaintStyle| s.shares_space;
                                facts.deep.contains_key(&r)
                                    || facts.style[r.index()].is_some_and(shares)
                            })
                        });
                        for u in &all {
                            let of = units.get_mut(*u);
                            if let Some(of) = of.filter(|u| {
                                u.root_box.is_some_and(|r| !facts.deep.contains_key(&r))
                            }) {
                                of.bare = true;
                            }
                        }
                    }
                    deep = by_depth(facts, &units, root, all);
                }
                if unit.bare {
                    unit = Unit {
                        root_box: None,
                        ..Unit::default()
                    };
                }
                let (mut alpha, apart) = (unit.opacity, unit.apart);
                let done = unit.root_box.and_then(|r| {
                    Some((
                        r,
                        effects::of(tree, facts, r, (alpha.unwrap_or(255), apart), styles)?,
                    ))
                });
                if let Some((root, done)) = done {
                    let before = outer.clone();
                    set_clips(scene, tree, facts, &mut outer, &clips(tree, root, &before));
                    if let Some(clip) = done.clip {
                        scene.list.push(clip);
                    }
                    if !done.behind.is_empty()
                        && let Some(effect) = scene.list.add_effect(crate::effects::Effect {
                            filters: done.behind,
                            ..crate::effects::Effect::default()
                        })
                    {
                        scene.list.push(Item::Behind {
                            shape: done.shape,
                            effect,
                        });
                    }
                    let effect = done.effect.and_then(|(effect, at)| {
                        let effect = scene.list.add_effect(effect)?;
                        scene.list.push(Item::PushEffect { effect, at });
                        // That is one of them.
                        alpha = None;
                        Some(effect)
                    });
                    scene.mark(tree.scroll().space_of(root));
                    let end = (effect.is_some(), done.clip.is_some());
                    jobs.push(Job::EndEffect(end.0, end.1, before));
                }
                if let Some(alpha) = alpha {
                    scene.list.push(Item::PushOpacity { alpha });
                    jobs.push(Job::EndGroup);
                }
                // Pushed last-first: the outlines are popped last.
                jobs.push(Job::Ops(unit.outlines));
                jobs.push(Job::Bars(unit.root_box.into_iter().collect()));
                let mut positive = unit.positive;
                positive.sort_by_key(|(z, _)| *z);
                for (_, c) in positive.into_iter().rev() {
                    jobs.push(Job::Unit(c));
                }
                let [behind, before] = deep;
                for c in before.into_iter().chain(unit.zero).rev() {
                    jobs.push(Job::Unit(c));
                }
                jobs.push(Job::Bars(unit.scrollers));
                for c in unit.atomics.into_iter().rev() {
                    jobs.push(Job::Unit(c));
                }
                jobs.push(Job::Ops(unit.inline));
                for c in unit.floats.into_iter().rev() {
                    jobs.push(Job::Unit(c));
                }
                jobs.push(Job::Ops(unit.blocks));
                let mut negative = unit.negative;
                negative.sort_by_key(|(z, _)| *z);
                for (_, c) in negative.into_iter().rev() {
                    jobs.push(Job::Unit(c));
                }
                if let Some(r) = unit.root_box {
                    jobs.push(Job::Ops(vec![Op::Boxed(r)]));
                }
                for c in behind.into_iter().rev() {
                    jobs.push(Job::Unit(c));
                }
            }
        }
    }
}

/// Emit one phase's operations, opening and closing `overflow` clips as the chain
/// of clipping ancestors changes from one operation to the next.
fn emit_ops(
    scene: &mut Scene,
    tree: &FragmentTree,
    facts: &Facts,
    outer: &[FragmentId],
    ops: &[Op],
    propagated: Option<NodeId>,
    styles: &Styles<'_, '_>,
) {
    let mut open: Vec<FragmentId> = outer.to_vec();
    for (at, op) in ops.iter().enumerate() {
        let (Op::Boxed(id) | Op::Text(id) | Op::Outline(id) | Op::Backdrop(id)) = *op;
        let Some(fragment) = tree.get(id) else {
            continue;
        };
        if let Op::Backdrop(_) = *op {
            set_clips(scene, tree, facts, &mut open, outer);
            emit_backdrop(scene, tree, id, styles);
            continue;
        }
        set_clips(scene, tree, facts, &mut open, &clips(tree, id, outer));
        if let Op::Text(_) = *op {
            scene.line(id);
        }
        let list = &mut scene.list;
        let mut rect = frag_rect(fragment);
        match *op {
            Op::Text(_) => emit_line(list, tree, facts, id, styles, Ink::Own),
            Op::Backdrop(_) => {}
            Op::Outline(_) => {
                if let Some(style) = facts.style[id.index()].filter(|s| s.visible) {
                    emit_outline(list, fragment, rect, &style, styles);
                }
            }
            Op::Boxed(_) => {
                if facts.style[id.index()].is_none()
                    && let Some((fill, line)) = fragment.fill
                {
                    if fill[3] > 0 {
                        list.push(single_line(rect, color(fill), line_style(line)));
                    }
                } else if let Some(style) = facts.style[id.index()]
                    && style.visible
                {
                    let skip_bg = fragment.node.is_some() && fragment.node == propagated;
                    // A piece of an inline box owns only the side edges it was
                    // given (`box-decoration-break: slice`).
                    let (left, right) = match fragment.kind {
                        FragmentKind::Inline { left, right } => (left, right),
                        _ => (true, true),
                    };
                    let mut style = style;
                    if style.inline_box
                        && let Some(n) = fragment.node
                    {
                        style = with_alpha(style, styles.inline_alpha(n));
                    }
                    let padding = tree.padding(id);
                    if let Some(all) =
                        padding.filter(|_| style.background_clip == BackgroundClip::ContentBox)
                    {
                        style.background_inset = all;
                    }
                    // The box of a group of fields begins half way up what it is called.
                    let line = border_widths(&style)[0];
                    let legend = legend_of(styles.dom.arena(), tree, id, line).map(|f| {
                        let r = frag_rect(&f);
                        let by = (r.y + r.height / 2 - line / 2 - rect.y).clamp(Au(0), rect.height);
                        rect.y += by;
                        rect.height -= by;
                        r
                    });
                    let shadows = match fragment.node {
                        Some(n) if style.has_shadows => px_css::paint::box_shadows(styles.dom, n),
                        _ => Vec::new(),
                    };
                    let shape = shadow_edge(rect, &style, (left, right));
                    push_shadows(list, &shadows, false, shape);
                    // In a box that is turned it scrolls after all (CSS Transforms 1, section 3).
                    let scrolls = scene.is_turned()
                        || style.background_on_text
                        || !matches!(style.part, TablePart::None);
                    let window = styles.images.window.filter(|_| !scrolls);
                    let window = window.map(|(width, height)| Rect {
                        x: Au(0),
                        y: Au(0),
                        width,
                        height,
                    });
                    let within = tree.scroll().inside(id);
                    let scroller = tree.scroll().scroller(within).filter(|b| b.fragment == id);
                    let content = scroller.map(|b| Rect {
                        x: if b.rtl {
                            b.port.right - b.content.inline
                        } else {
                            b.port.left
                        },
                        y: b.port.top,
                        width: b.content.inline,
                        height: b.content.block,
                    });
                    let mut apart = imgpaint::Apart {
                        window,
                        content: content.filter(|_| !style.background_on_text),
                        ..imgpaint::Apart::default()
                    };
                    let list = &mut scene.list;
                    let (mut layers, content) = image_items(
                        list,
                        (fragment, padding),
                        rect,
                        &style,
                        skip_bg,
                        styles,
                        &mut apart,
                    );
                    let mut inset = DisplayList::new();
                    push_shadows(
                        &mut inset,
                        &shadows,
                        true,
                        shape.inset(border_widths(&style)),
                    );
                    if style.background_on_text && !skip_bg {
                        // Only what is behind its letters is left of its background.
                        let line = matches!(fragment.kind, FragmentKind::Inline { .. })
                            .then(|| {
                                ops.iter().skip(at).find_map(|o| match o {
                                    Op::Text(l) => Some(*l),
                                    _ => None,
                                })
                            })
                            .flatten();
                        let picture = effects::letters(tree, facts, id, line, styles);
                        let mask = crate::effects::MaskPart {
                            picture,
                            composite: crate::effects::Composite::Add,
                            luminance: false,
                        };
                        let effect = list.add_effect(crate::effects::Effect {
                            mask: vec![mask],
                            alpha: 255,
                            ..crate::effects::Effect::default()
                        });
                        if let Some(effect) = effect {
                            let none = (Au(0), Au(0));
                            list.push(Item::PushEffect { effect, at: none });
                            let mut plain = style;
                            plain.borders = plain.borders.map(|mut b| {
                                b.width = Au(0);
                                b
                            });
                            paint_box(list, rect, &plain, false, (left, right), &layers);
                            list.push(Item::PopEffect);
                        }
                        style.background[3] = 0;
                        layers.clear();
                    }
                    layers.extend(inset.items);
                    let around = fragment
                        .node
                        .filter(|_| style.has_border_image)
                        .and_then(|n| px_css::image_style::border_image(styles.dom, n))
                        .and_then(|b| {
                            frame::items(list, rect, border_widths(&style), &b, styles.images)
                        });
                    if around.is_some() {
                        for b in &mut style.borders {
                            b.style = LineStyle::None;
                        }
                    }
                    let at = list.items.len();
                    let parts = match style.part {
                        TablePart::None => None,
                        _ if style.background[3] == 0 && layers.is_empty() => None,
                        part => Some(cells_over(tree, facts, id, part)),
                    };
                    if let Some(cells) = parts {
                        for cell in cells {
                            paint_behind(list, cell, &style, &layers);
                        }
                        layers.clear();
                        style.background[3] = 0;
                    }
                    let from = paint_box(list, rect, &style, skip_bg, (left, right), &layers);
                    if let Some(legend) = legend {
                        break_border(list, at, rect, legend);
                    }
                    for (r, scrolls) in apart.items {
                        let own = from + r.start..from + r.end;
                        let to = if scrolls { within } else { SpaceId::VIEWPORT };
                        scene.mark_apart(own, tree.scroll().space_of(id), to);
                    }
                    let list = &mut scene.list;
                    list.items.extend(around.unwrap_or_default());
                    list.items.extend(content);
                    if style.resizes && fragment.kind == FragmentKind::Block {
                        crate::control::grip(list, padding_box(rect, &style));
                    }
                    if fragment.kind == FragmentKind::Block
                        && let Some(slot) = control_slot(tree, id, rect, &style, styles)
                    {
                        scene.inside(slot);
                    }
                    if fragment.kind == FragmentKind::Block
                        && let Some(slot) = frame_slot(tree, id, rect, &style, styles)
                    {
                        scene.frame(slot);
                    }
                }
            }
        }
        scene.mark(tree.scroll().space_of(id));
        add_hits(scene, tree, facts, *op, rect, styles);
    }
    set_clips(scene, tree, facts, &mut open, outer);
}

/// Where the page in a frame goes, if that is what the box is.
fn frame_slot(
    tree: &FragmentTree,
    id: FragmentId,
    frame: Rect,
    style: &PaintStyle,
    styles: &Styles<'_, '_>,
) -> Option<FrameSlot> {
    let node = tree.get(id)?.node?;
    if !styles.images.frames.contains(&node) {
        return None;
    }
    let padding = styles.padding(tree, id)?;
    let [bt, br, bb, bl] = border_widths(style);
    let [pt, pr, pb, pl] = padding;
    Some(FrameSlot {
        node,
        space: tree.scroll().space_of(id),
        content: Rect {
            x: frame.x + bl + pl,
            y: frame.y + bt + pt,
            width: (frame.width - bl - br - pl - pr).max(Au(0)),
            height: (frame.height - bt - bb - pt - pb).max(Au(0)),
        },
        touchable: style.touchable,
    })
}

/// The inside of a form control, if that is what the box is.
fn control_slot(
    tree: &FragmentTree,
    id: FragmentId,
    frame: Rect,
    style: &PaintStyle,
    styles: &Styles<'_, '_>,
) -> Option<Slot> {
    let node = tree.get(id)?.node?;
    let kind = *styles.images.controls.get(&node)?;
    let padding = styles.padding(tree, id)?;
    let slot = Slot::new(
        styles.dom,
        node,
        kind,
        tree.scroll().space_of(id),
        frame,
        border_widths(style),
        padding,
    )?;
    let round = matches!(kind, px_dom::form::Kind::Bar(_))
        .then(|| border_shape(frame, style, (true, true)));
    let round = round.flatten().map_or(Au(0), |shape| {
        let [corner, ..] = shape.inset(border_widths(style)).corners;
        corner.rx.min(corner.ry)
    });
    Some(slot.rounded(round))
}

/// Close and open `overflow` clips until exactly `want` are open.
fn set_clips(
    scene: &mut Scene,
    tree: &FragmentTree,
    facts: &Facts,
    open: &mut Vec<FragmentId>,
    want: &[FragmentId],
) {
    let common = open.iter().zip(want).take_while(|(a, b)| a == b).count();
    while open.len() > common {
        open.pop();
        scene.list.push(Item::PopClip);
    }
    for g in want.iter().skip(common) {
        if let (Some(gf), Some(gs)) = (tree.get(*g), facts.style[g.index()]) {
            let border_box = frag_rect(gf);
            let along = tree.scroll().clips_along(*g);
            let inside = cut_along(padding_box(border_box, &gs), along);
            // One that clips along one axis has no corners.
            let shape = border_shape(border_box, &gs, (true, true));
            scene
                .list
                .push(match shape.filter(|_| along == (true, true)) {
                    Some(shape) => Item::PushRoundedClip {
                        shape: shape.inset(border_widths(&gs)),
                    },
                    None => Item::PushClip { rect: inside },
                });
            scene.mark(tree.scroll().space_of(*g));
            scene.add_clip(*g, inside);
            open.push(*g);
        }
    }
}

/// Leave room for the scrollbars of those of `boxes` that scroll.
fn emit_bars(
    scene: &mut Scene,
    tree: &FragmentTree,
    facts: &Facts,
    outer: &[FragmentId],
    boxes: &[FragmentId],
    styles: &Styles<'_, '_>,
) {
    let mut open = outer.to_vec();
    for f in boxes {
        let space = tree.scroll().inside(*f);
        let goes = tree.scroll().scroller(space).is_some_and(|b| {
            b.fragment == *f
                && ((b.by_hand.0 && b.content.inline > b.port.right - b.port.left)
                    || (b.by_hand.1 && b.content.block > b.port.bottom - b.port.top))
        });
        if goes && facts.style[f.index()].is_some_and(|s| s.visible) {
            set_clips(scene, tree, facts, &mut open, &clips(tree, *f, outer));
            let node = tree.get(*f).and_then(|f| f.node);
            let own = node.and_then(|n| px_css::paint::bar_color(styles.dom, n));
            scene.slot(space, own.map(color));
        }
    }
    set_clips(scene, tree, facts, &mut open, outer);
}

/// How far what is behind a box of the top layer goes: past the end of any window.
const BACKDROP: Au = Au(16_384 * 60);

/// How far a box that clips along one axis lets what is in it show along the other: past the
/// end of any page.
const FAR: Au = Au(1 << 26);

/// `rect`, without an end along the axes that nothing is clipped along.
fn cut_along(rect: Rect, (across, down): (bool, bool)) -> Rect {
    let mut r = rect;
    if !across {
        (r.x, r.width) = (Au(0) - FAR, FAR + FAR);
    }
    if !down {
        (r.y, r.height) = (Au(0) - FAR, FAR + FAR);
    }
    r
}

/// Cover all that is seen of the page behind a box of the top layer. Under a dialog that
/// has to be answered nothing can be touched: what is, is the dialog.
fn emit_backdrop(scene: &mut Scene, tree: &FragmentTree, id: FragmentId, styles: &Styles<'_, '_>) {
    let Some(node) = tree.get(id).and_then(|f| f.node) else {
        return;
    };
    let all = Rect {
        x: Au(0),
        y: Au(0),
        width: BACKDROP,
        height: BACKDROP,
    };
    let c = px_css::paint::backdrop(styles.dom, node);
    if c[3] > 0 {
        scene.list.push(Item::FillRect {
            rect: all,
            color: color(c),
        });
        scene.mark(tree.scroll().space_of(id));
    }
    if styles.dom.arena().raised(node) == Some(px_dom::top::Top::Modal) {
        scene.add_hit(id, all, node);
    }
}

/// What the reader touches where `op` painted, whether or not it drew anything.
fn add_hits(
    scene: &mut Scene,
    tree: &FragmentTree,
    facts: &Facts,
    op: Op,
    rect: Rect,
    styles: &Styles<'_, '_>,
) {
    match op {
        Op::Outline(_) | Op::Backdrop(_) => {}
        Op::Boxed(id) => {
            // Of a table there are its cells to touch and the table, and nothing in between.
            let is_touched = |s: &PaintStyle| s.visible && s.touchable && s.part == TablePart::None;
            if facts.style[id.index()].as_ref().is_some_and(is_touched)
                && let Some(node) = tree.get(id).and_then(|f| f.node)
            {
                scene.add_hit(id, rect, node);
            }
        }
        Op::Text(id) => {
            // A part of a line is as high as its letters, with what is around those.
            let held = tree.held(id);
            for h in held {
                if styles.get(h.node).is_some_and(|s| s.visible && s.touchable) {
                    let part = Rect {
                        x: add(rect.x, h.x.0),
                        y: add(rect.y, h.y.0),
                        width: h.x.1 - h.x.0,
                        height: h.y.1 - h.y.0,
                    };
                    scene.add_hit(id, part, h.node);
                }
            }
            for run in tree.text_runs(id) {
                if let Some(node) = run.node
                    && !held.iter().any(|h| h.node == node)
                    && styles.get(node).is_some_and(|s| s.visible && s.touchable)
                {
                    let part = Rect {
                        x: add(rect.x, run.inline_offset),
                        width: run.width,
                        ..rect
                    };
                    scene.add_hit(id, part, node);
                }
            }
        }
    }
}

fn frag_rect(fragment: &px_layout::fragment::Fragment) -> Rect {
    Rect {
        x: fragment.inline_offset,
        y: fragment.block_offset,
        width: fragment.size.inline,
        height: fragment.size.block,
    }
}

fn border_widths(style: &PaintStyle) -> [Au; 4] {
    style.borders.map(|b| b.width)
}

/// `style` with the alpha of everything it paints itself multiplied by `alpha`.
fn with_alpha(mut style: PaintStyle, alpha: u8) -> PaintStyle {
    if alpha == 255 {
        return style;
    }
    style.background = fade(style.background, alpha);
    for b in &mut style.borders {
        b.color = fade(b.color, alpha);
    }
    style
}

fn fade(mut c: Rgba, alpha: u8) -> Rgba {
    c[3] = ((u32::from(c[3]) * u32::from(alpha) + 127) / 255) as u8;
    c
}

/// The border box as the shape shadows and outlines follow, square corners
/// included.
fn shadow_edge(rect: Rect, style: &PaintStyle, owned: (bool, bool)) -> RoundedRect {
    border_shape(rect, style, owned).unwrap_or(RoundedRect {
        rect,
        corners: [Corner::SQUARE_CORNER; 4],
    })
}

/// The shadows that are (not) `inset`, bottom first. `edge` is the border box for
/// an outer shadow and the padding box for an inset one.
fn push_shadows(
    list: &mut DisplayList,
    shadows: &[px_css::paint::BoxShadow],
    inset: bool,
    edge: RoundedRect,
) {
    // A box of nothing casts one all the same, by as much as that is spread.
    let is_none = edge.rect.width <= Au(0) || edge.rect.height <= Au(0);
    if inset && is_none {
        return;
    }
    for s in shadows.iter().rev().filter(|s| s.inset == inset) {
        // An inset shadow is cast by the box's inside, which spread shrinks.
        let spread = if inset {
            s.spread.0.saturating_neg()
        } else {
            s.spread.0
        };
        let mut shape = edge.outset(Au(spread));
        shape.rect.x = add(shape.rect.x, s.x);
        shape.rect.y = add(shape.rect.y, s.y);
        list.push(Item::Shadow {
            shape,
            edge,
            blur: s.blur,
            color: color(s.color),
            inset,
        });
    }
}

fn line_style(s: LineStyle) -> BorderStyle {
    match s {
        LineStyle::None => BorderStyle::None,
        LineStyle::Solid => BorderStyle::Solid,
        LineStyle::Double => BorderStyle::Double,
        LineStyle::Dotted => BorderStyle::Dotted,
        LineStyle::Dashed => BorderStyle::Dashed,
        LineStyle::Groove => BorderStyle::Groove,
        LineStyle::Ridge => BorderStyle::Ridge,
        LineStyle::Inset => BorderStyle::Inset,
        LineStyle::Outset => BorderStyle::Outset,
    }
}

/// A line that is all there is of a box, along its longer side.
fn single_line(rect: Rect, color: Color, style: BorderStyle) -> Item {
    if style == BorderStyle::Solid {
        return Item::FillRect { rect, color };
    }
    let none = BorderSide {
        width: Au(0),
        style: BorderStyle::None,
        color,
    };
    let mut sides = [none; 4];
    let (at, width) = if rect.width >= rect.height {
        (0, rect.height)
    } else {
        (3, rect.width)
    };
    sides[at] = BorderSide {
        width,
        style,
        color,
    };
    Item::Border { rect, sides }
}

fn emit_outline(
    list: &mut DisplayList,
    fragment: &px_layout::fragment::Fragment,
    rect: Rect,
    style: &PaintStyle,
    styles: &Styles<'_, '_>,
) {
    let Some(o) = style.outline else { return };
    let mut c = o.color;
    if style.inline_box
        && let Some(n) = fragment.node
    {
        c = fade(c, styles.inline_alpha(n));
    }
    let shape = shadow_edge(rect, style, (true, true))
        .outset(o.offset)
        .outset(o.width);
    // A negative offset stops where the ring would close up.
    if shape.rect.width < add(o.width, o.width) || shape.rect.height < add(o.width, o.width) {
        return;
    }
    let side = BorderSide {
        width: o.width,
        style: line_style(o.style),
        color: color(c),
    };
    list.push(if shape.is_rounded() {
        Item::RoundedBorder {
            shape,
            sides: [side; 4],
        }
    } else {
        Item::Border {
            rect: shape.rect,
            sides: [side; 4],
        }
    });
}

fn resolve_radius(r: RadiusLen, basis: Au) -> Au {
    let pct = (i64::from(r.pct) * i64::from(basis.0.max(0)) + (1 << 19)) >> 20;
    let total = i64::from(r.abs.0).saturating_add(pct).max(0);
    Au(i32::try_from(total).unwrap_or(i32::MAX))
}

fn corner(c: &PaintCorner, rect: Rect) -> Corner {
    Corner {
        rx: resolve_radius(c.x, rect.width),
        ry: resolve_radius(c.y, rect.height),
        shape: match c.kind {
            CornerKind::Convex(n) => CornerShape::Convex(n),
            CornerKind::Concave(n) => CornerShape::Concave(n),
        },
    }
}

/// The border box as a rounded rectangle (`border-radius`, `corner-shape`,
/// percentages against the box, radii clamped by CSS Backgrounds 3 section 5.5),
/// or `None` when no corner is rounded, so that an unrounded box emits exactly
/// the items it always did. A piece of an inline box that does not own an edge
/// (`box-decoration-break: slice`) has square corners on that edge.
fn border_shape(
    rect: Rect,
    style: &PaintStyle,
    (left, right): (bool, bool),
) -> Option<RoundedRect> {
    let mut corners = style.corners.map(|c| corner(&c, rect));
    for (i, owned) in [(0, left), (1, right), (2, right), (3, left)] {
        if !owned {
            corners[i] = Corner::SQUARE_CORNER;
        }
    }
    let shape = RoundedRect::new(rect, corners);
    shape.is_rounded().then_some(shape)
}

/// Build the display list for a laid-out document.
///
/// The canvas is sized to the initial containing block's fragment; use
/// [`build_with_viewport`] to cover a viewport taller than the content.
#[must_use]
pub fn build(arena: &Arena, style_root: &StyleRoot, tree: &FragmentTree) -> DisplayList {
    build_with_viewport(arena, style_root, tree, Au(0), Au(0))
}

/// As [`build`], with the canvas at least `viewport_width` by `viewport_height`.
#[must_use]
pub fn build_with_viewport(
    arena: &Arena,
    style_root: &StyleRoot,
    tree: &FragmentTree,
    viewport_width: Au,
    viewport_height: Au,
) -> DisplayList {
    build_with_images(
        arena,
        style_root,
        tree,
        viewport_width,
        viewport_height,
        &ImageSet::default(),
    )
}

/// As [`build_with_viewport`], with the decoded pictures of the page: each
/// `<img>` that has one paints it (see [`crate::imgpaint`]) and every
/// `background-image: url(...)` whose URL is in `images` paints its layer. An
/// empty set builds exactly what [`build_with_viewport`] builds.
#[must_use]
pub fn build_with_images(
    arena: &Arena,
    style_root: &StyleRoot,
    tree: &FragmentTree,
    viewport_width: Au,
    viewport_height: Au,
    images: &ImageSet,
) -> DisplayList {
    build_scene(
        arena,
        style_root,
        tree,
        viewport_width,
        viewport_height,
        images,
    )
    .list
}

/// As [`build_with_images`], with what it takes to scroll the page and to find what is
/// at a point (see [`crate::scene`]).
#[must_use]
pub fn build_scene(
    arena: &Arena,
    style_root: &StyleRoot,
    tree: &FragmentTree,
    viewport_width: Au,
    viewport_height: Au,
    images: &ImageSet,
) -> Scene {
    let mut scene = Scene::new(tree.scroll().clone(), images.zoom);
    let Some(root) = tree.root() else {
        return scene;
    };
    px_css::view::with_dom(arena, style_root, |dom| {
        let (canvas_w, canvas_h) = tree
            .get(root)
            .map_or((Au(0), Au(0)), |f| (f.size.inline, f.size.block));
        let canvas = Rect {
            x: Au(0),
            y: Au(0),
            width: canvas_w.max(viewport_width),
            height: canvas_h.max(viewport_height),
        };
        let list = &mut scene.list;
        list.push(Item::FillRect {
            rect: canvas,
            color: Color::WHITE,
        });
        let style_of = |n| paint_style(dom, n);
        let styles = Styles::new(&style_of, dom, images);
        // The propagated background, colour and image layers, covers the canvas.
        let is_seen = |n| px_css::paint::is_seen_behind_all(style_root, n);
        let propagated = canvas_background(arena, is_seen, |n| paint_style(dom, n));
        if let Some(node) = propagated {
            let bg = paint_style(dom, node).map_or([0; 4], |s| s.background);
            if bg[3] > 0 {
                list.push(Item::FillRect {
                    rect: canvas,
                    color: color(bg),
                });
            }
            let mut layers = px_css::image_style::background_layers(dom, node);
            // The box of the root element, which has the pictures of the body too.
            let top = std::iter::once(&root)
                .chain(tree.children(root))
                .find_map(|id| {
                    let f = tree.get(*id).filter(|f| f.node.is_some())?;
                    let style = paint_style(dom, f.node?)?;
                    Some((frag_rect(f), border_widths(&style), tree.padding(*id)))
                });
            let (own, borders, padding) = top.unwrap_or((canvas, [Au(0); 4], None));
            let padding = padding.unwrap_or([Au(0); 4]);
            layers.iter_mut().for_each(|l| l.padding = padding);
            let (stay, move_): (Vec<_>, Vec<_>) = layers.into_iter().partition(|l| l.fixed);
            let items = imgpaint::canvas_items(
                list,
                canvas,
                (own, borders),
                &move_,
                (images, &styles.vectors),
            );
            list.items.extend(items);
            if !stay.is_empty() {
                // They are as large as the window, and stay in it.
                scene.mark(SpaceId::DOCUMENT);
                let (width, height) = images.window.unwrap_or((viewport_width, viewport_height));
                let window = Rect {
                    x: Au(0),
                    y: Au(0),
                    width,
                    height,
                };
                let items = imgpaint::canvas_items(
                    &mut scene.list,
                    window,
                    (window, [Au(0); 4]),
                    &stay,
                    (images, &styles.vectors),
                );
                scene.list.items.extend(items);
                scene.mark(SpaceId::VIEWPORT);
            }
        }

        scene.mark(SpaceId::DOCUMENT);

        let mut facts = gather(tree, root, |n| paint_style(dom, n));
        look_deep(dom, tree, &mut facts);
        let top: Vec<NodeId> = dom.arena().top_layer().map(|t| t.0).collect();
        let units = build_units(tree, &facts, dom.arena(), root, &top);
        emit(&mut scene, tree, &facts, units, propagated, &styles);
        scene.mark(SpaceId::DOCUMENT);
    });
    scene
}

/// The element whose background paints the canvas instead of its own box: the root
/// element when it has a background colour or image, else the `<body>` when the
/// root is `html` and the body has one (CSS Backgrounds 3 section 2.11.2).
fn canvas_background(
    arena: &Arena,
    is_seen: impl Fn(NodeId) -> bool,
    style_of: impl Fn(NodeId) -> Option<PaintStyle>,
) -> Option<NodeId> {
    let name_is = |id: NodeId, name: &str| {
        arena
            .get(id)
            .and_then(|n| n.element_name())
            .is_some_and(|q| q.local.as_ref() == name)
    };
    let is_element = |id: NodeId| arena.get(id).is_some_and(|n| n.element_name().is_some());
    let has =
        |id: NodeId| style_of(id).is_some_and(|s| s.background[3] > 0 || s.has_background_image);
    let root = arena
        .children(arena.document())
        .and_then(|k| k.into_iter().find(|k| is_element(*k)))?;
    if has(root) {
        return Some(root).filter(|r| is_seen(*r));
    }
    if !name_is(root, "html") || !is_seen(root) {
        return None;
    }
    arena
        .children(root)
        .and_then(|k| k.into_iter().find(|k| name_is(*k, "body")))
        .filter(|b| has(*b) && is_seen(*b))
}

/// Leave out of the border just drawn, from item `at` on, what is behind a legend.
fn break_border(list: &mut DisplayList, at: usize, rect: Rect, legend: Rect) {
    let is_border = |i: &Item| matches!(i, Item::Border { .. } | Item::RoundedBorder { .. });
    if legend.width <= Au(0)
        || !list
            .items
            .get(at..)
            .is_some_and(|l| l.last().is_some_and(is_border))
    {
        return;
    }
    let Some(border) = list.items.pop() else {
        return;
    };
    let (left, right) = (rect.x, rect.x + rect.width);
    let (top, bottom) = (rect.y, rect.y + rect.height);
    let from = legend.x.clamp(left, right);
    let to = (legend.x + legend.width).clamp(from, right);
    let under = (legend.y + legend.height).clamp(top, bottom);
    for (x, y, x2, y2) in [
        (left, top, from, bottom),
        (from, under, to, bottom),
        (to, top, right, bottom),
    ] {
        if x < x2 && y < y2 {
            let rect = Rect {
                x,
                y,
                width: x2 - x,
                height: y2 - y,
            };
            list.push(Item::PushClip { rect });
            list.push(border);
            list.push(Item::PopClip);
        }
    }
}

/// Where the cells of a row, a group of rows or a column are: what is behind it is seen in
/// those and not between them (CSS 2.1, section 17.5.1).
fn cells_over(tree: &FragmentTree, facts: &Facts, id: FragmentId, part: TablePart) -> Vec<Rect> {
    let rects = |rows: &[FragmentId]| -> Vec<Rect> {
        let cells = rows.iter().flat_map(|r| tree.children(*r));
        cells.filter_map(|c| tree.get(*c)).map(frag_rect).collect()
    };
    match part {
        TablePart::None => Vec::new(),
        TablePart::Row => rects(&[id]),
        TablePart::Rows => rects(tree.children(id)),
        TablePart::Column => {
            let table = facts.tables.get(&id);
            let (Some(table), Some(column)) = (table, tree.get(id).map(frag_rect)) else {
                return Vec::new();
            };
            let groups = tree.children(*table).iter();
            let rows: Vec<FragmentId> = groups.flat_map(|g| tree.children(*g)).copied().collect();
            let inside = |c: &Rect| c.x >= column.x && c.x < column.x + column.width;
            rects(&rows).into_iter().filter(inside).collect()
        }
    }
}

/// What a part of a table paints behind one of its cells.
fn paint_behind(list: &mut DisplayList, cell: Rect, style: &PaintStyle, layers: &[Item]) {
    if style.background[3] > 0 {
        list.push(Item::FillRect {
            rect: cell,
            color: color(style.background),
        });
    }
    if !layers.is_empty() {
        list.push(Item::PushClip { rect: cell });
        list.items.extend_from_slice(layers);
        list.push(Item::PopClip);
    }
}

/// Paint what is behind a box and its border, and say which item the first of its layers is.
fn paint_box(
    list: &mut DisplayList,
    rect: Rect,
    style: &PaintStyle,
    skip_background: bool,
    (left, right): (bool, bool),
    background_images: &[Item],
) -> usize {
    let shape = border_shape(rect, style, (left, right));
    if !skip_background && style.background[3] > 0 {
        let border_box = matches!(style.background_clip, BackgroundClip::BorderBox);
        match shape {
            Some(shape) => list.push(Item::FillRoundedRect {
                shape: if border_box {
                    shape
                } else {
                    shape
                        .inset(border_widths(style))
                        .inset(style.background_inset)
                },
                color: color(style.background),
            }),
            None => list.push(Item::FillRect {
                rect: if border_box {
                    rect
                } else {
                    let [top, right, bottom, left] = style.background_inset;
                    let r = padding_box(rect, style);
                    Rect {
                        x: r.x + left,
                        y: r.y + top,
                        width: (r.width - left - right).max(Au(0)),
                        height: (r.height - top - bottom).max(Au(0)),
                    }
                },
                color: color(style.background),
            }),
        }
    }
    let from = list.items.len();
    list.items.extend_from_slice(background_images);
    let drawn = |i: usize| {
        style.borders[i].style != LineStyle::None
            && style.borders[i].width > Au(0)
            && !(i == 3 && !left)
            && !(i == 1 && !right)
    };
    if (0..4).any(drawn) {
        let side = |i: usize| {
            let b = style.borders[i];
            if drawn(i) {
                BorderSide {
                    width: b.width,
                    style: line_style(b.style),
                    color: color(b.color),
                }
            } else {
                BorderSide {
                    width: Au(0),
                    style: BorderStyle::None,
                    color: color(b.color),
                }
            }
        };
        let sides = [side(0), side(1), side(2), side(3)];
        match shape {
            Some(shape) => list.push(Item::RoundedBorder { shape, sides }),
            None => list.push(Item::Border { rect, sides }),
        }
    }
    from
}

/// The image items of a box: `(background layers, element content)`. The layers
/// go between the background colour and the border, the content after the border.
fn image_items(
    list: &mut DisplayList,
    (fragment, padding): (&px_layout::fragment::Fragment, Option<[Au; 4]>),
    rect: Rect,
    style: &PaintStyle,
    skip_background: bool,
    styles: &Styles<'_, '_>,
    apart: &mut imgpaint::Apart,
) -> (Vec<Item>, Vec<Item>) {
    let images = styles.images;
    let Some(node) = fragment
        .node
        .filter(|_| style.has_background_image || !images.is_empty())
    else {
        return (Vec::new(), Vec::new());
    };
    let owns_edges = !matches!(fragment.kind, FragmentKind::Inline { .. });
    let shape = border_shape(rect, style, (true, true)).filter(|_| owns_edges);
    let borders = border_widths(style);
    let layers = if skip_background || !style.has_background_image {
        Vec::new()
    } else {
        let mut l = px_css::image_style::background_layers(styles.dom, node);
        if let Some(padding) = padding {
            l.iter_mut().for_each(|l| l.padding = padding);
        }
        let pictures = (images, &styles.vectors);
        imgpaint::background_items_in(list, rect, shape, borders, &l, pictures, apart)
    };
    let content = match images.elements.get(&node) {
        Some(img) if fragment.kind == FragmentKind::Block => {
            match px_css::image_style::replaced_style(styles.dom, node) {
                Some(mut rs) => {
                    rs.padding = padding.unwrap_or(rs.padding);
                    let vector = images.vectors.get(&node).map(|v| (v, &styles.vectors));
                    let img = (img, images.natural(img));
                    imgpaint::content_items(list, rect, shape, borders, &rs, img, vector)
                }
                None => Vec::new(),
            }
        }
        _ => Vec::new(),
    };
    (layers, content)
}

/// The border box less its borders, never negative.
fn padding_box(rect: Rect, style: &PaintStyle) -> Rect {
    let [top, right, bottom, left] = style.borders.map(|b| b.width);
    Rect {
        x: rect.x + left,
        y: rect.y + top,
        width: (rect.width - left - right).max(Au(0)),
        height: (rect.height - top - bottom).max(Au(0)),
    }
}

/// Computed paint styles by DOM node, memoised: a run names the element whose
/// `color` paints it, and many runs share one element.
struct Styles<'a, 'd> {
    dom: px_css::view::Dom<'d>,
    images: &'a ImageSet,
    of: &'a dyn Fn(NodeId) -> Option<PaintStyle>,
    memo: std::cell::RefCell<std::collections::BTreeMap<NodeId, Option<PaintStyle>>>,
    /// SVG pictures rendered again at their used size (ADR 051).
    vectors: imgpaint::VectorCache,
}

impl<'a, 'd> Styles<'a, 'd> {
    /// The padding of a box as it came out: top, right, bottom, left.
    fn padding(&self, tree: &FragmentTree, id: FragmentId) -> Option<[Au; 4]> {
        let node = tree.get(id)?.node?;
        let own = || px_css::image_style::replaced_style(self.dom, node).map(|s| s.padding);
        tree.padding(id).or_else(own)
    }

    fn new(
        of: &'a dyn Fn(NodeId) -> Option<PaintStyle>,
        dom: px_css::view::Dom<'d>,
        images: &'a ImageSet,
    ) -> Self {
        Self {
            dom,
            images,
            of,
            memo: std::cell::RefCell::new(std::collections::BTreeMap::new()),
            vectors: imgpaint::VectorCache::of(images),
        }
    }

    /// The product of the `opacity` of `node` and its ancestors, as far up as they
    /// are inline boxes: what the text and pieces of an inline box fade by.
    fn inline_alpha(&self, node: NodeId) -> u8 {
        let mut alpha = 255u32;
        let mut at = Some(node);
        while let Some(n) = at {
            match self.get(n) {
                Some(s) if s.inline_box => {
                    alpha = (alpha * u32::from(s.opacity) + 127) / 255;
                }
                Some(_) => break,
                // A text node, or something without a style.
                None => {}
            }
            at = self.dom.arena().get(n).and_then(|x| x.parent());
        }
        alpha as u8
    }

    fn get(&self, node: NodeId) -> Option<PaintStyle> {
        *self
            .memo
            .borrow_mut()
            .entry(node)
            .or_insert_with(|| (self.of)(node))
    }
}

fn add(a: Au, b: Au) -> Au {
    Au(a.0.saturating_add(b.0))
}

/// Most pieces a line of dots, dashes or waves is drawn in; the rest of it is solid.
const MAX_PIECES: i32 = 4096;

/// Draw one `text-decoration` line, `rect` being where a solid one goes.
fn decorate(list: &mut DisplayList, rect: Rect, style: Decoration, color: Color) {
    let t = rect.height.to_nearest_px().max(1);
    // How far apart the pieces are, how long each is, and how far down the ones of a
    // wave go, one after another.
    let (step, long, down): (i32, i32, &[i32]) = match style {
        Decoration::Solid => {
            list.push(Item::FillRect { rect, color });
            return;
        }
        Decoration::Double => {
            for y in [rect.y, add(rect.y, px(t * 2))] {
                list.push(Item::FillRect {
                    rect: Rect { y, ..rect },
                    color,
                });
            }
            return;
        }
        Decoration::Dotted => (t * 2, t, &[0]),
        Decoration::Dashed => (t * 5, t * 3, &[0]),
        Decoration::Wavy => (t, t, &[1, 0, 0, 1, 2, 2]),
    };
    let left = rect.x.to_nearest_px();
    let right = add(rect.x, rect.width).to_nearest_px();
    // Counted from the edge of the page, so that a line goes on from one run of text to
    // the next.
    let first = left.div_euclid(step);
    for n in 0..MAX_PIECES {
        let i = first + n;
        let (a, b) = ((i * step).max(left), (i * step + long).min(right));
        if i * step >= right {
            return;
        }
        let turn = usize::try_from(i.rem_euclid(i32::try_from(down.len()).unwrap_or(1)));
        let dip = turn.ok().and_then(|n| down.get(n)).map_or(0, |d| d * t);
        if b > a {
            list.push(Item::FillRect {
                rect: Rect {
                    x: px(a),
                    y: add(rect.y, px(dip)),
                    width: px(b - a),
                    height: rect.height,
                },
                color,
            });
        }
    }
    let x = px((first + MAX_PIECES) * step);
    list.push(Item::FillRect {
        rect: Rect {
            x,
            width: add(rect.x, rect.width) - x,
            ..rect
        },
        color,
    });
}

/// Emit one [`Item::GlyphRun`] per text run of a line fragment.
///
/// A glyph's pen position is the line fragment's origin plus the run's
/// `inline_offset` plus the glyph's `x` (horizontal), and the line's origin plus
/// the run's `baseline` plus the glyph's `y` (vertical, downward from the
/// baseline). Layout hands glyphs over in visual order, left to right, so a
/// right-to-left run needs no special handling here. The colour and visibility
/// are those of the run's `node`; a run without a styled node takes what the line
/// inherits.
/// What the letters of a line are drawn in.
#[derive(Clone, Copy)]
enum Ink {
    Own,
    /// Black, whatever they are, and only those in this element: their shape is wanted.
    Shape(Option<NodeId>),
}

fn emit_line(
    list: &mut DisplayList,
    tree: &FragmentTree,
    facts: &Facts,
    line: FragmentId,
    styles: &Styles<'_, '_>,
    ink: Ink,
) {
    let Some(fragment) = tree.get(line) else {
        return;
    };
    let inherited = facts.inherited[line.index()];
    let mut glyphs = Vec::new();
    for run in tree.text_runs(line) {
        let (rgba, visible) = match run.node.and_then(|n| styles.get(n)) {
            Some(s) => (s.text_fill.unwrap_or(s.color), s.visible),
            None => (inherited.color, inherited.visible),
        };
        let alpha = run.node.map_or(255, |n| styles.inline_alpha(n));
        let rgba = match ink {
            Ink::Own => fade(rgba, alpha),
            Ink::Shape(within) => {
                let up = |n: &NodeId| styles.dom.arena().get(*n).and_then(|x| x.parent());
                let inside =
                    within.is_none_or(|w| std::iter::successors(run.node, up).any(|n| n == w));
                if inside { [0, 0, 0, 255] } else { [0; 4] }
            }
        };
        let stroke = match (ink, run.node) {
            (Ink::Own, Some(n)) => styles.get(n).and_then(|s| s.text_stroke),
            _ => None,
        };
        let shadows = match (ink, run.node) {
            (Ink::Own, Some(n)) if styles.get(n).is_some_and(|s| s.has_text_shadows) => {
                px_css::effects::text_shadows(styles.dom, n)
            }
            _ => Vec::new(),
        };
        if !visible || (rgba[3] == 0 && shadows.is_empty() && stroke.is_none()) {
            continue;
        }
        let origin_x = add(fragment.inline_offset, run.inline_offset);
        let origin_y = add(fragment.block_offset, run.baseline);
        glyphs.clear();
        glyphs.extend(tree.glyphs(run).iter().map(|g| PositionedGlyph {
            glyph_id: g.glyph_id,
            x: add(origin_x, g.x),
            y: add(origin_y, g.y),
        }));
        if glyphs.is_empty() {
            continue;
        }
        // Underline and overline go under the glyphs, line-through over them
        // (CSS Text Decoration 3, section 3.2). A line is a rectangle as wide as
        // the letters, in its declaring element's `text-decoration-color`: the run
        // holds the margins and padding of the boxes that begin and end in it too.
        let (mut from, mut to) = (Au(i32::MAX), Au(i32::MIN));
        for g in tree.glyphs(run) {
            from = from.min(g.x);
            to = to.max(add(g.x, g.advance));
        }
        if !shadows.is_empty()
            && list.push_glyph_run(FontId(run.font.0), run.font_size, color(rgba), &glyphs)
            && let Some(run) = list.items.pop()
        {
            effects::text_shadows(list, &shadows, run, alpha);
        }
        let line = |list: &mut DisplayList, node: Option<NodeId>, top: Au, stops: bool| {
            let Some(style) = node.and_then(|n| styles.get(n)) else {
                return;
            };
            let c = fade(style.decoration_color, alpha);
            let thickness = style.decoration_thickness.unwrap_or(run.deco.thickness);
            if c[3] == 0 || thickness <= Au(0) {
                return;
            }
            let rect = Rect {
                x: add(origin_x, from),
                y: add(origin_y, top),
                width: (to - from).max(Au(0)),
                // One that is there can be seen.
                height: thickness.max(px(1)),
            };
            let skips = run
                .node
                .and_then(|n| styles.get(n))
                .is_none_or(|s| s.skips_ink);
            if !skips || !stops {
                decorate(list, rect, style.decoration_style, color(c));
                return;
            }
            let lines = if style.decoration_style == Decoration::Double {
                3
            } else {
                1
            };
            let under = ink::Under {
                font: run.font,
                size: run.font_size,
                band: (top, add(top, Au(rect.height.0.saturating_mul(lines)))),
                room: rect.height,
            };
            let glyphs = tree
                .glyphs(run)
                .iter()
                .map(|g| (g.glyph_id, g.x, g.advance));
            let left = facts.shapes.borrow_mut().left(&under, glyphs, (from, to));
            for (a, b) in left {
                let rect = Rect {
                    x: add(origin_x, a),
                    width: b - a,
                    ..rect
                };
                decorate(list, rect, style.decoration_style, color(c));
            }
        };
        let offset = run.deco.under.and_then(|n| styles.get(n)?.underline_offset);
        line(
            list,
            run.deco.under,
            offset.unwrap_or(run.deco.under_top),
            true,
        );
        line(list, run.deco.over, run.deco.over_top, true);
        // A run beyond the list's bounds is dropped, not truncated.
        let _ = list.push_glyph_run(FontId(run.font.0), run.font_size, color(rgba), &glyphs);
        if let Some((wide, c)) = stroke {
            stroke::around(list, run.font, run.font_size, &glyphs, wide, fade(c, alpha));
        }
        line(list, run.deco.through, run.deco.through_top, false);
    }
}
