//! What scrolls with what: the scrollable areas of a laid-out document, and the
//! boxes that do not simply move with the page.
//!
//! Layout happens once, as if nothing were scrolled. Scrolling then moves whole
//! groups of fragments by the same amount, and a *space* is such a group:
//!
//! - the **viewport**, where a `position: fixed` box is: it never moves;
//! - the **document**, which moves with the page;
//! - the content of each **scroller**, a box whose `overflow` is `auto`, `scroll` or
//!   `hidden` (css-overflow-3 section 3): it moves with the space the box is in and
//!   by the box's own scroll position;
//! - each **sticky** box, which moves with the space it is in, held back where its
//!   insets say so (css-position-3 section 3.4).
//!
//! [`build`] sorts every fragment into a space and finds how far each scroller goes;
//! [`ScrollTree::offsets`] turns scroll positions into one translation per space.
//! Paint tags its items with their space and the window moves them, so that a scroll
//! needs neither a new layout nor a new display list. Nothing here knows what a
//! wheel is.
//!
//! # Containing blocks, not parents
//!
//! An absolutely positioned box moves with, and is clipped by, what contains its
//! *containing block*: a scroller between the two neither scrolls it nor cuts it off
//! (CSS 2.1 section 11.1.1). Layout says which box that was.
//!
//! # Not done
//!
//! The page itself goes right and down only, also when it is read from the right. Sticky
//! inline boxes stay where they are.

use std::collections::BTreeMap;

use px_dom::{Arena, NodeId};
use style::computed_values::position::T as Position;
use style::properties::ComputedValues;
use style::values::computed::Overflow;
use style::values::computed::OverscrollBehavior;

use crate::block::{Edges, computed_style};
use crate::fragment::{FragmentId, FragmentKind, FragmentTree};
use crate::geom::{Au, LogicalEdges, LogicalSize, px};

/// The most table boxes (cell, row, row group) between a sticky one and its table.
const TABLE_DEPTH: usize = 8;

/// The grid area of each grid item: its start and size, inline then block, from the
/// container's border box.
pub(crate) type GridAreas = BTreeMap<FragmentId, Area>;

/// A rectangle, by its edges.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Area {
    /// The inline start edge.
    pub left: Au,
    /// The block start edge.
    pub top: Au,
    /// The inline end edge.
    pub right: Au,
    /// The block end edge.
    pub bottom: Au,
}

impl Area {
    pub(crate) fn of(tree: &FragmentTree, f: FragmentId) -> Self {
        tree.get(f).map_or_else(Self::default, |f| Self {
            left: f.inline_offset,
            top: f.block_offset,
            right: f.inline_offset + f.size.inline,
            bottom: f.block_offset + f.size.block,
        })
    }

    pub(crate) fn inset(self, e: LogicalEdges) -> Self {
        Self {
            left: self.left + e.inline_start,
            top: self.top + e.block_start,
            right: self.right - e.inline_end,
            bottom: self.bottom - e.block_end,
        }
    }

    /// This area moved by `d`.
    #[must_use]
    pub fn shifted(self, d: (Au, Au)) -> Self {
        Self {
            left: self.left + d.0,
            top: self.top + d.1,
            right: self.right + d.0,
            bottom: self.bottom + d.1,
        }
    }
}

/// A space, by its number in [`ScrollTree::spaces`]. A space's parent has a smaller
/// number.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SpaceId(u32);

impl SpaceId {
    /// Where fixed boxes are.
    pub const VIEWPORT: Self = Self(0);
    /// What moves with the page.
    pub const DOCUMENT: Self = Self(1);

    /// The number.
    #[must_use]
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// A box whose content scrolls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scroller {
    /// The box.
    pub fragment: FragmentId,
    /// Its element, which is what a scroll position is remembered by.
    pub node: NodeId,
    /// Its padding box, which is the part that shows.
    pub port: Area,
    /// The size of what scrolls in it, from the start of the padding box and never
    /// less than that box.
    pub content: LogicalSize,
    /// That start is on the right.
    pub rtl: bool,
    /// Whether the reader can scroll it along the inline and the block axis:
    /// `overflow: hidden` can be scrolled, but not by hand.
    pub by_hand: (bool, bool),
    /// Whether what is around it stays where it is when this is at its end, along each axis
    /// (`overscroll-behavior`).
    pub keeps: (bool, bool),
    /// Whether no scrollbars are shown for it.
    pub bare: bool,
}

/// A `position: sticky` box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sticky {
    /// Its margin box, where layout put it.
    area: Area,
    /// What it may not leave: its containing block.
    within: Area,
    /// `top`, `right`, `bottom`, `left`; `None` for `auto`.
    insets: [Option<Au>; 4],
    /// Its margins, which the insets do not count.
    margin: LogicalEdges,
    /// The scroller it sticks to, or the document, or the viewport.
    port: SpaceId,
}

/// What moves a space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moves {
    /// Nothing.
    Viewport,
    /// The page's scroll position.
    Document,
    /// A scroller's scroll position.
    Scroller(Scroller),
    /// Where the nearest scroller is, within limits.
    Sticky(Sticky),
}

/// A group of fragments that move together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Space {
    /// The space this one moves with, but for its own movement.
    pub parent: Option<SpaceId>,
    /// Its own movement.
    pub moves: Moves,
}

/// Where a fragment is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Place {
    /// The space of its own box.
    own: SpaceId,
    /// The space of what is in it.
    content: SpaceId,
    /// The nearest box that clips it.
    clip: Option<FragmentId>,
    /// The nearest box that clips what is in it: itself, if it does.
    content_clip: Option<FragmentId>,
}

/// How far everything is scrolled, in whole px from the start.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Positions {
    /// The page, along the inline and the block axis.
    pub document: (i32, i32),
    /// Each scroller that has been moved, by its element.
    pub boxes: BTreeMap<NodeId, (i32, i32)>,
}

/// The spaces of one document. See the module documentation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScrollTree {
    spaces: Vec<Space>,
    places: Vec<Place>,
    /// The size of what scrolls with the page.
    document: LogicalSize,
    /// Along which of its axes the page does not scroll by hand.
    held: (bool, bool),
    /// How far right and down what is in a box reaches, for those that it reaches past.
    past: BTreeMap<FragmentId, (Au, Au)>,
    /// Those that clip along one of their axes only: whether across, and whether down.
    one_way: BTreeMap<FragmentId, (bool, bool)>,
}

impl ScrollTree {
    /// What moves and clips a fragment, with fragments by their place in `at`.
    #[cfg(any(test, feature = "checked"))]
    pub(crate) fn told(
        &self,
        f: FragmentId,
        at: &std::collections::HashMap<FragmentId, usize>,
    ) -> String {
        let p = self.place(f);
        let of = |c: Option<FragmentId>| c.map(|c| at.get(&c).copied());
        let space = |s: SpaceId| {
            let s = self.spaces.get(s.index())?;
            Some(match &s.moves {
                Moves::Scroller(b) => {
                    format!("{:?} {:?} {:?} {:?}", b.node, b.port, b.content, b.by_hand)
                }
                other => format!("{other:?}"),
            })
        };
        format!(
            "{:?} {:?} {:?} {:?} {:?} {:?} {:?}",
            self.clips_along(f),
            p.own,
            p.content,
            space(p.own),
            space(p.content),
            of(p.clip),
            of(p.content_clip),
        )
    }

    /// Every space, parents first.
    #[must_use]
    pub fn spaces(&self) -> &[Space] {
        &self.spaces
    }

    /// A space by its place in that list, with its number.
    #[must_use]
    pub fn nth(&self, i: usize) -> Option<(SpaceId, &Moves)> {
        Some((SpaceId(u32::try_from(i).ok()?), &self.spaces.get(i)?.moves))
    }

    /// The space a fragment's box moves with.
    #[must_use]
    pub fn space_of(&self, f: FragmentId) -> SpaceId {
        self.place(f).own
    }

    /// The space of what is in a fragment's box: the box's own, unless it scrolls.
    #[must_use]
    pub fn inside(&self, f: FragmentId) -> SpaceId {
        self.place(f).content
    }

    /// The nearest box that clips a fragment. The next one out is the nearest that
    /// clips that box.
    #[must_use]
    pub fn clip_of(&self, f: FragmentId) -> Option<FragmentId> {
        self.place(f).clip
    }

    /// Along which axes a box that clips does: across, and down.
    #[must_use]
    pub fn clips_along(&self, f: FragmentId) -> (bool, bool) {
        self.one_way.get(&f).copied().unwrap_or((true, true))
    }

    fn place(&self, f: FragmentId) -> Place {
        self.places.get(f.index()).copied().unwrap_or(Place {
            own: SpaceId::DOCUMENT,
            content: SpaceId::DOCUMENT,
            clip: None,
            content_clip: None,
        })
    }

    /// Add a space. `ports` is the scrolling space each space is in, or is.
    fn add(&mut self, ports: &mut Vec<SpaceId>, parent: SpaceId, moves: Moves) -> SpaceId {
        let id = SpaceId(u32::try_from(self.spaces.len()).unwrap_or(u32::MAX));
        ports.push(match moves {
            Moves::Scroller(_) => id,
            _ => ports.get(parent.index()).copied().unwrap_or_default(),
        });
        self.spaces.push(Space {
            parent: Some(parent),
            moves,
        });
        id
    }

    /// The scroller a space is the content of.
    #[must_use]
    pub fn scroller(&self, s: SpaceId) -> Option<&Scroller> {
        match self.spaces.get(s.index()).map(|s| &s.moves) {
            Some(Moves::Scroller(s)) => Some(s),
            _ => None,
        }
    }

    /// The size of the page: what is in it, fixed boxes and what a box clips aside.
    #[must_use]
    pub fn document(&self) -> LogicalSize {
        self.document
    }

    /// The nearest space at or outside `s` that scrolls: a scroller's or the
    /// document's. A fixed box is in neither.
    #[must_use]
    pub fn scrolls_with(&self, s: SpaceId) -> Option<SpaceId> {
        let mut at = Some(s);
        while let Some(id) = at {
            let space = self.spaces.get(id.index())?;
            if matches!(space.moves, Moves::Document | Moves::Scroller(_)) {
                return Some(id);
            }
            at = space.parent;
        }
        None
    }

    /// The scrolling space outside a scroller.
    #[must_use]
    pub fn outside(&self, s: SpaceId) -> Option<SpaceId> {
        self.scrolls_with(self.spaces.get(s.index())?.parent?)
    }

    /// The scroll positions that a scrolling space can have, in px. `viewport` is the
    /// size of the window's page area.
    #[must_use]
    pub fn limits(&self, s: SpaceId, viewport: LogicalSize) -> Limits {
        let over = |content: Au, port: Au| (content - port).max(Au(0)).ceil_to_px();
        let (across, down, rtl) = match self.spaces.get(s.index()).map(|s| &s.moves) {
            Some(Moves::Document) => (
                over(self.document.inline, viewport.inline),
                over(self.document.block, viewport.block),
                false,
            ),
            Some(Moves::Scroller(b)) => (
                over(b.content.inline, b.port.right - b.port.left),
                over(b.content.block, b.port.bottom - b.port.top),
                b.rtl,
            ),
            _ => (0, 0, false),
        };
        Limits {
            across: if rtl { (-across, 0) } else { (0, across) },
            down: (0, down),
        }
    }

    /// The page is in a frame that says it is not to scroll (`scrolling=no`).
    pub(crate) fn hold(&mut self) {
        self.held = (true, true);
    }

    /// Whether the reader can scroll a space along its inline and its block axis.
    #[must_use]
    pub fn by_hand(&self, s: SpaceId) -> (bool, bool) {
        match self.spaces.get(s.index()).map(|s| &s.moves) {
            Some(Moves::Document) => (!self.held.0, !self.held.1),
            Some(Moves::Scroller(b)) => b.by_hand,
            _ => (false, false),
        }
    }

    /// The scroll position of a scrolling space, within its limits.
    #[must_use]
    pub fn position(&self, s: SpaceId, at: &Positions, viewport: LogicalSize) -> (i32, i32) {
        let (x, y) = match self.spaces.get(s.index()).map(|s| &s.moves) {
            Some(Moves::Document) => at.document,
            Some(Moves::Scroller(b)) => at.boxes.get(&b.node).copied().unwrap_or((0, 0)),
            _ => (0, 0),
        };
        self.limits(s, viewport).clamp((x, y))
    }

    /// How far each space is from where layout put it, in the order of
    /// [`ScrollTree::spaces`]: what to add to a fragment's offsets to find it in the
    /// window's page area.
    #[must_use]
    pub fn offsets(&self, at: &Positions, viewport: LogicalSize) -> Vec<(Au, Au)> {
        let mut out: Vec<(Au, Au)> = Vec::with_capacity(self.spaces.len());
        for (i, space) in self.spaces.iter().enumerate() {
            let base = space
                .parent
                .and_then(|p| out.get(p.index()).copied())
                .unwrap_or_default();
            let own = match &space.moves {
                Moves::Viewport => (Au(0), Au(0)),
                Moves::Document | Moves::Scroller(_) => {
                    let id = SpaceId(u32::try_from(i).unwrap_or(0));
                    let (x, y) = self.position(id, at, viewport);
                    (Au(0) - px(x), Au(0) - px(y))
                }
                Moves::Sticky(s) => {
                    let port = match self.scroller(s.port) {
                        Some(b) => {
                            let outer = self
                                .spaces
                                .get(s.port.index())
                                .and_then(|p| p.parent)
                                .and_then(|p| out.get(p.index()).copied())
                                .unwrap_or_default();
                            b.port.shifted(outer)
                        }
                        None => Area {
                            right: viewport.inline,
                            bottom: viewport.block,
                            ..Area::default()
                        },
                    };
                    s.shift(base, port)
                }
            };
            let ((x, y), (dx, dy)) = (base, own);
            out.push((x + dx, y + dy));
        }
        out
    }
}

impl ScrollTree {
    /// How far right and down what is in a box reaches, if that is past the box.
    #[must_use]
    pub fn past(&self, f: FragmentId) -> Option<(Au, Au)> {
        self.past.get(&f).copied()
    }

    /// How far what moves with `space` is held back by what sticks, unless what moves with
    /// `around` is too. `offsets` are what [`ScrollTree::offsets`] says.
    #[must_use]
    pub fn stuck(&self, space: SpaceId, around: SpaceId, offsets: &[(Au, Au)]) -> (Au, Au) {
        let up = |s: &SpaceId| self.spaces.get(s.index()).and_then(|s| s.parent);
        let outer: Vec<SpaceId> = std::iter::successors(Some(around), up).collect();
        let (mut across, mut down) = (Au(0), Au(0));
        for s in std::iter::successors(Some(space), up).take_while(|s| !outer.contains(s)) {
            let sticks = self.spaces.get(s.index()).map(|s| (s.moves, s.parent));
            if let Some((Moves::Sticky(_), Some(parent))) = sticks {
                let at = |s: SpaceId| offsets.get(s.index()).copied().unwrap_or_default();
                let ((x, y), (left, top)) = (at(s), at(parent));
                across += x - left;
                down += y - top;
            }
        }
        (across, down)
    }
}

/// The first and the last position of something that scrolls. It begins at 0: what is read
/// from the right goes to the left from there (cssom-view-1, section 6).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Limits {
    /// Along the lines of text.
    pub across: (i32, i32),
    /// From top to bottom.
    pub down: (i32, i32),
}

impl Limits {
    /// The nearest position within these.
    #[must_use]
    pub fn clamp(self, (x, y): (i32, i32)) -> (i32, i32) {
        let ((left, right), (top, bottom)) = (self.across, self.down);
        (x.clamp(left, right), y.clamp(top, bottom))
    }

    /// How far it goes in each direction.
    #[must_use]
    pub fn far(self) -> (i32, i32) {
        (
            self.across.1.saturating_sub(self.across.0),
            self.down.1.saturating_sub(self.down.0),
        )
    }
}

impl Sticky {
    /// How far the box is held back, when what it is in has moved by `base` and the
    /// part that shows is `port` (css-position-3 section 3.4). The start edge wins
    /// where both cannot be had.
    fn shift(&self, base: (Au, Au), port: Area) -> (Au, Au) {
        let (area, within) = (self.area.shifted(base), self.within.shifted(base));
        let [top, right, bottom, left] = self.insets;
        let axis = |start: Option<Au>,
                    end: Option<Au>,
                    (port_start, port_end): (Au, Au),
                    (area_start, area_end): (Au, Au),
                    (within_start, within_end): (Au, Au),
                    (margin_start, margin_end): (Au, Au)| {
            let mut d = Au(0);
            if let Some(e) = end {
                let over = area_end - margin_end - (port_end - e);
                let room = (area_start - within_start).max(Au(0));
                d = Au(0) - over.max(Au(0)).min(room);
            }
            if let Some(s) = start {
                let short = port_start + s - (area_start + margin_start + d);
                let room = (within_end - area_end - d).max(Au(0));
                d += short.max(Au(0)).min(room);
            }
            d
        };
        (
            axis(
                left,
                right,
                (port.left, port.right),
                (area.left, area.right),
                (within.left, within.right),
                (self.margin.inline_start, self.margin.inline_end),
            ),
            axis(
                top,
                bottom,
                (port.top, port.bottom),
                (area.top, area.bottom),
                (within.top, within.bottom),
                (self.margin.block_start, self.margin.block_end),
            ),
        )
    }
}

/// The element whose `overflow` is the viewport's and not its own box's: the root,
/// or the `<body>` when the root's is `visible` (css-overflow-3 section 3.3).
pub(crate) fn viewport_overflow(arena: &Arena, dom: px_css::view::Dom<'_>) -> Option<NodeId> {
    let named = |id: NodeId, name: &str| {
        arena
            .get(id)
            .and_then(|n| n.element_name())
            .is_some_and(|q| q.local.as_ref() == name)
    };
    let set = |id: NodeId| {
        computed_style(dom, id).is_some_and(|s| {
            s.clone_overflow_x() != Overflow::Visible || s.clone_overflow_y() != Overflow::Visible
        })
    };
    let root = arena
        .children(arena.document())?
        .into_iter()
        .find(|k| arena.get(*k).is_some_and(|n| n.element_name().is_some()))?;
    if set(root) {
        return Some(root);
    }
    if !named(root, "html") {
        return None;
    }
    let body = arena
        .children(root)?
        .into_iter()
        .find(|k| named(*k, "body"))?;
    set(body).then_some(body)
}

/// What layout knows that the fragment tree does not say.
pub(crate) struct Inputs<'a, 'd> {
    pub dom: px_css::view::Dom<'d>,
    /// See [`viewport_overflow`].
    pub viewport_overflow: Option<NodeId>,
    /// The size of the viewport. Zero along the block axis when nobody said.
    pub viewport: LogicalSize,
    /// For an absolutely positioned box, its containing block, and whether it is
    /// `fixed`.
    pub out_of_flow: &'a dyn Fn(FragmentId) -> Option<(FragmentId, bool)>,
    /// The edges of a box, with its block-axis margins as they collapsed.
    pub edges: &'a dyn Fn(FragmentId) -> Edges,
    /// How far left, right and down the tracks of a grid go, from its border box: one scrolls
    /// to their ends, whatever is in them.
    pub grid_ends: &'a dyn Fn(FragmentId) -> Option<(Au, Au, Au)>,
}

/// Sort the fragments of a finished tree into spaces.
pub(crate) fn build(tree: &FragmentTree, inputs: &Inputs<'_, '_>) -> ScrollTree {
    let Some(root) = tree.root() else {
        return ScrollTree::default();
    };
    let order: Vec<FragmentId> = tree.in_layout_order().into_iter().map(|(_, f)| f).collect();
    let mut facts = Facts::gather(tree, inputs, &order);
    facts.overflow(tree, inputs, &order, root);

    let mut out = ScrollTree {
        spaces: vec![
            Space {
                parent: None,
                moves: Moves::Viewport,
            },
            Space {
                parent: Some(SpaceId::VIEWPORT),
                moves: Moves::Document,
            },
        ],
        places: vec![Place::default(); tree.len()],
        document: facts.document(tree, root, inputs.viewport),
        held: inputs
            .viewport_overflow
            .and_then(|n| computed_style(inputs.dom, n))
            .map_or((false, false), |s| {
                let held = |o| matches!(o, Overflow::Hidden | Overflow::Clip);
                (held(s.clone_overflow_x()), held(s.clone_overflow_y()))
            }),
        past: facts.past(tree),
        one_way: facts.one_way(&order),
    };
    // The scrolling space each space is in, or is.
    let mut ports = vec![SpaceId::VIEWPORT, SpaceId::DOCUMENT];
    for f in order {
        let Some(fact) = facts.of.get(f.index()) else {
            continue;
        };
        let (base, clip) = match fact.out_of_flow {
            Some((_, true)) if fact.moves_from == Some(root) => (SpaceId::VIEWPORT, None),
            _ => fact.moves_from.map_or((SpaceId::DOCUMENT, None), |outer| {
                let p = out.place(outer);
                (p.content, p.content_clip)
            }),
        };
        let mut own = base;
        if fact.sticky
            && let Some(style) = fact.style(tree, inputs, f)
        {
            let port = ports.get(base.index()).copied().unwrap_or_default();
            let sticky = sticky(tree, inputs, &facts, &out, f, &style, port);
            own = out.add(&mut ports, base, Moves::Sticky(sticky));
        }
        let mut place = Place {
            own,
            content: own,
            clip,
            content_clip: clip,
        };
        if let Some(by_hand) = fact.clips {
            place.content_clip = Some(f);
            if let (Some(by_hand), Some(node)) = (by_hand, tree.get(f).and_then(|x| x.node)) {
                let style = fact.style(tree, inputs, f);
                let port = Area::of(tree, f).inset((inputs.edges)(f).border);
                let (right, bottom) = fact.inside.unwrap_or_default();
                let wide = match fact.rtl {
                    true => port.right - fact.left.unwrap_or(port.left).min(port.left),
                    false => right.max(port.right) - port.left,
                };
                let scroller = Scroller {
                    fragment: f,
                    node,
                    port,
                    content: LogicalSize::new(wide, bottom.max(port.bottom) - port.top),
                    rtl: fact.rtl,
                    by_hand,
                    keeps: style.as_ref().map_or((false, false), |s| {
                        let b = s.get_box();
                        let keeps = |o| o != OverscrollBehavior::Auto;
                        (
                            keeps(b.overscroll_behavior_x),
                            keeps(b.overscroll_behavior_y),
                        )
                    }),
                    bare: style.is_some_and(|s| px_css::lacking::hides_bars(&s)),
                };
                place.content = out.add(&mut ports, own, Moves::Scroller(scroller));
            }
        }
        if let Some(p) = out.places.get_mut(f.index()) {
            *p = place;
        }
    }
    out
}

/// One fragment, before it has a space.
#[derive(Clone, Copy, Debug, Default)]
struct Fact {
    parent: Option<FragmentId>,
    /// The box it moves with and is clipped by: its containing block when it is out
    /// of flow, and its parent otherwise.
    moves_from: Option<FragmentId>,
    out_of_flow: Option<(FragmentId, bool)>,
    sticky: bool,
    /// It clips what is in it; and, if it is a scroll container, whether the reader
    /// can scroll it along each axis.
    clips: Option<Option<(bool, bool)>>,
    /// Along which of its axes it clips.
    cuts: (bool, bool),
    /// How far right and down what is in it reaches.
    inside: Option<(Au, Au)>,
    /// How far left.
    left: Option<Au>,
    /// It is read from the right.
    rtl: bool,
    /// It is a flex container.
    flex: bool,
}

impl Fact {
    fn style(
        &self,
        tree: &FragmentTree,
        inputs: &Inputs<'_, '_>,
        f: FragmentId,
    ) -> Option<style::servo_arc::Arc<ComputedValues>> {
        computed_style(inputs.dom, tree.get(f)?.node?)
    }
}

struct Facts {
    of: Vec<Fact>,
}

impl Facts {
    fn gather(tree: &FragmentTree, inputs: &Inputs<'_, '_>, order: &[FragmentId]) -> Self {
        let mut of = vec![Fact::default(); tree.len()];
        for f in order {
            for kid in tree.children(*f) {
                if let Some(k) = of.get_mut(kid.index()) {
                    k.parent = Some(*f);
                }
            }
            let Some(fact) = of.get_mut(f.index()) else {
                continue;
            };
            fact.out_of_flow = (inputs.out_of_flow)(*f);
            fact.moves_from = fact.out_of_flow.map(|(b, _)| b).or(fact.parent);
            let Some(fragment) = tree.get(*f) else {
                continue;
            };
            if fragment.kind != FragmentKind::Block {
                continue;
            }
            let Some(style) = fact.style(tree, inputs, *f) else {
                continue;
            };
            fact.sticky = style.clone_position() == Position::Sticky;
            let (x, y) = (style.clone_overflow_x(), style.clone_overflow_y());
            let apart = px_css::paint::shows_inside_only(&style);
            if fragment.node == inputs.viewport_overflow
                || (x == Overflow::Visible && y == Overflow::Visible && !apart)
            {
                continue;
            }
            fact.flex = crate::flex::is_flex_container(&style);
            fact.rtl = style.clone_direction() == style::computed_values::direction::T::Rtl;
            let hand = |o| matches!(o, Overflow::Auto | Overflow::Scroll);
            // `clip` and `visible` go together, and so do the other three.
            let scrolls = !matches!(x, Overflow::Clip | Overflow::Visible);
            fact.clips = Some(scrolls.then_some((hand(x), hand(y))));
            fact.cuts = (
                x != Overflow::Visible || apart,
                y != Overflow::Visible || apart,
            );
        }
        Self { of }
    }

    /// Find how far what is in each box reaches (css-overflow-3 section 2.2), from
    /// the leaves up.
    fn overflow(
        &mut self,
        tree: &FragmentTree,
        inputs: &Inputs<'_, '_>,
        order: &[FragmentId],
        root: FragmentId,
    ) {
        for f in order.iter().rev() {
            let (Some(mut fact), Some(fragment)) = (self.of.get(f.index()).copied(), tree.get(*f))
            else {
                continue;
            };
            let mut own = Area::of(tree, *f);
            if let Some(s) = tree.sideways(*f) {
                fact.inside = None;
                let [left, top, right, bottom] =
                    s.turn.around([own.left, own.top, own.right, own.bottom]);
                own = Area {
                    left,
                    top,
                    right,
                    bottom,
                };
            }
            if fact.clips.is_some()
                && let Some((left, right, bottom)) = (inputs.grid_ends)(*f)
                && let Some(to) = self.of.get_mut(f.index())
            {
                let start = fragment.inline_offset + left;
                to.left = Some(to.left.map_or(start, |had| had.min(start)));
                let ends = (
                    fragment.inline_offset + right,
                    fragment.block_offset + bottom,
                );
                let had = to.inside.unwrap_or(ends);
                to.inside = Some((had.0.max(ends.0), had.1.max(ends.1)));
            }
            let mut reach = (own.right, own.bottom);
            let mut flow = reach;
            let mut left = own.left;
            if !fact.cuts.0
                && let Some(inside) = fact.left
            {
                left = left.min(inside);
            }
            let mut empty = fragment.size == LogicalSize::ZERO;
            for run in tree.text_runs(*f) {
                let mut end = run.inline_offset + run.width;
                if fragment.kind == FragmentKind::Line {
                    // Spaces that hang over the end of a line are not there to be read.
                    end = end.min(fragment.size.inline);
                }
                let end = fragment.inline_offset + end;
                reach.0 = reach.0.max(end);
                flow.0 = flow.0.max(end);
                empty = false;
            }
            if fact.cuts != (true, true)
                && let Some(inside) = fact.inside
            {
                if empty && fact.clips.is_none() {
                    reach = inside;
                }
                if !fact.cuts.0 {
                    reach.0 = reach.0.max(inside.0);
                }
                if !fact.cuts.1 {
                    reach.1 = reach.1.max(inside.1);
                }
                empty = false;
            }
            if empty || matches!(fact.out_of_flow, Some((b, true)) if b == root) {
                continue;
            }
            // A scroller also shows its own end padding after its in-flow content.
            if fact.out_of_flow.is_none()
                && let Some(p) = fact.parent
                && self
                    .of
                    .get(p.index())
                    .is_some_and(|p| matches!(p.clips, Some(Some(_))))
            {
                let (mine, theirs) = ((inputs.edges)(*f), (inputs.edges)(p));
                let (right, bottom) = flow;
                // The margins of an item of a flex container are as much a part of what is
                // in that as the item.
                let flex = self.of.get(p.index()).is_some_and(|p| p.flex);
                let beside = |m: Au| if flex { m } else { m.min(Au(0)) };
                let end = (
                    right + beside(mine.margin.inline_end) + theirs.padding.inline_end,
                    bottom + mine.margin.block_end + theirs.padding.block_end,
                );
                reach = (reach.0.max(end.0), reach.1.max(end.1));
                let before = if flex {
                    mine.margin.inline_start
                } else {
                    Au(0)
                };
                left = left.min(own.left - before - theirs.padding.inline_start);
            }
            if let Some(to) = fact.moves_from.and_then(|b| self.of.get_mut(b.index())) {
                let had = to.inside.unwrap_or(reach);
                to.inside = Some((had.0.max(reach.0), had.1.max(reach.1)));
                to.left = Some(to.left.map_or(left, |had| had.min(left)));
            }
        }
    }

    /// What reaches past the box that it is in, by that box.
    fn past(&self, tree: &FragmentTree) -> BTreeMap<FragmentId, (Au, Au)> {
        let past = tree.in_layout_order().into_iter().filter_map(|(_, f)| {
            let inside = self.of.get(f.index())?.inside?;
            let own = Area::of(tree, f);
            (inside.0 > own.right || inside.1 > own.bottom).then_some((f, inside))
        });
        past.collect()
    }

    fn one_way(&self, order: &[FragmentId]) -> BTreeMap<FragmentId, (bool, bool)> {
        let ways = order.iter().filter_map(|f| {
            let fact = self.of.get(f.index())?;
            (fact.clips.is_some() && fact.cuts != (true, true)).then_some((*f, fact.cuts))
        });
        ways.collect()
    }

    fn document(
        &self,
        tree: &FragmentTree,
        root: FragmentId,
        viewport: LogicalSize,
    ) -> LogicalSize {
        let own = Area::of(tree, root);
        let (x, y) = self
            .of
            .get(root.index())
            .and_then(|f| f.inside)
            .unwrap_or_default();
        LogicalSize::new(
            x.max(viewport.inline).max(Au(0)),
            y.max(own.bottom).max(Au(0)),
        )
    }
}

fn sticky(
    tree: &FragmentTree,
    inputs: &Inputs<'_, '_>,
    facts: &Facts,
    out: &ScrollTree,
    f: FragmentId,
    style: &ComputedValues,
    port: SpaceId,
) -> Sticky {
    let mut margin = (inputs.edges)(f).margin;
    // What one that is `auto` came to is room that it may take.
    let auto = |m: &style::values::computed::Margin| {
        matches!(m, style::values::generics::length::GenericMargin::Auto)
    };
    for (own, said) in [
        (&mut margin.inline_start, &style.get_margin().margin_left),
        (&mut margin.inline_end, &style.get_margin().margin_right),
    ] {
        if auto(said) {
            *own = Au(0);
        }
    }
    let own = Area::of(tree, f);
    let port_size = out.scroller(port).map_or(inputs.viewport, |b| {
        LogicalSize::new(b.port.right - b.port.left, b.port.bottom - b.port.top)
    });
    let inset = |i: style::values::computed::Inset, basis: Au| match i {
        style::values::computed::Inset::LengthPercentage(lp) => Some(lp.to_used_value(basis)),
        _ => None,
    };
    let fact = |f: FragmentId| facts.of.get(f.index()).copied().unwrap_or_default();
    let mut parent = fact(f).parent;
    // For an item of a grid too this is the grid, and not its own part of that, as it is in
    // all other browsers: the headings of a table that is made of a grid stay with it.
    // A cell, row or row group stays inside its table.
    if crate::table::is_internal(style) {
        for _ in 0..TABLE_DEPTH {
            let up = parent.filter(|p| {
                fact(*p)
                    .style(tree, inputs, *p)
                    .is_some_and(|s| crate::table::is_internal(&s))
            });
            match up {
                Some(p) => parent = fact(p).parent,
                None => break,
            }
        }
    }
    let within = parent.map_or(own, |p| {
        let e = (inputs.edges)(p);
        let mut area = Area::of(tree, p).inset(e.border);
        // Straight inside its scroller, it has the whole of what scrolls.
        if matches!(fact(p).clips, Some(Some(_)))
            && let Some((right, bottom)) = fact(p).inside
        {
            area.right = area.right.max(right);
            area.bottom = area.bottom.max(bottom);
        }
        area.inset(e.padding)
    });
    Sticky {
        area: Area {
            left: own.left - margin.inline_start,
            top: own.top - margin.block_start,
            right: own.right + margin.inline_end,
            bottom: own.bottom + margin.block_end,
        },
        within,
        insets: [
            inset(style.clone_top(), port_size.block),
            inset(style.clone_right(), port_size.inline),
            inset(style.clone_bottom(), port_size.block),
            inset(style.clone_left(), port_size.inline),
        ],
        margin,
        port,
    }
}
