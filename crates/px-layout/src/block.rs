//! Block layout: the normal flow, laid out iteratively.
//!
//! Takes a styled `px-dom` document and produces a [`FragmentTree`].
//!
//! # Two passes, one explicit stack, no recursion
//!
//! Block layout is naturally two-phase and the phases run in opposite directions:
//!
//! - **Down**, a box's inline size is resolved against its containing block,
//!   because CSS 2.1 §10.3.3 makes width depend on the *parent's* width.
//! - **Up**, a box's block size is resolved from its children, because
//!   `height: auto` means "as tall as the content" (§10.6.3).
//!
//! Written recursively that is eight lines and a stack overflow on a page that
//! nests a hundred thousand divs — §9 Phase 6's third gate item, and the same
//! failure Phase 4 built its nesting gate around. So the traversal is an explicit
//! stack of [`Step`]s: a box is pushed once to be entered and once to be exited,
//! and the "up" phase happens on the exit visit. The shape is uglier than
//! recursion and it is the whole point.
//!
//! # Three steps, not two
//!
//! [`Step::Children`] sits between them and does one thing: partition a block
//! container's content into runs of inline content and block-level boxes, in
//! document order (§9.2.1.1). It is separate from `Enter` because the initial
//! containing block needs it too — the ICB is a block container whose content is
//! the document's — and because the partition is where anonymous block boxes are
//! generated, which is a different job from resolving a box's width.
//!
//! # What this does not do yet
//!
//! What is missing is in `docs/backlog.md`. Each is a named gap rather than a silent
//! one, and the tests below assert what is implemented rather than asserting around
//! what is not.

use std::sync::Arc;

use app_units::Au;
use px_dom::{Arena, NodeId};
use style::properties::ComputedValues;

use crate::flex::Rest;
use crate::float::{FloatContext, PlacedFloat};
use crate::fragment::{Fragment, FragmentId, FragmentKind, FragmentTree};
use crate::geom::{LogicalEdges, LogicalSize, au};
use crate::grid;
use crate::lean::Lean;
use crate::multicol::{Columns, Part, Sort};
use crate::quick::Map;
use crate::relay::{Had, Natural, Relay, Stated, Who};
use px_css::lacking::Break;

mod aside;
mod beside;
mod graft;
mod within;

pub(crate) use graft::Natures;
pub use graft::{Before, Memo};
use graft::{Entry, Made, Past};
pub(crate) use within::Within;

/// The containing blocks out-of-flow content inside a box resolves against
/// (§10.1): the two differ in what establishes them.
#[derive(Clone, Copy, Debug)]
struct Blocks {
    /// For `position: absolute`: the nearest positioned ancestor.
    absolute: FragmentId,
    /// For `position: fixed`: the nearest ancestor with a transform or one of the
    /// properties that count as one, and otherwise the viewport, which the initial
    /// containing block stands for.
    fixed: FragmentId,
}

/// One visit in the iterative traversal.
///
/// The two-visit pattern that replaces recursion: `Enter` does the work that
/// needs the parent's geometry, `Exit` does the work that needs the children's.
#[derive(Clone, Copy, Debug)]
enum Step {
    /// Resolve this box's inline size and create its fragment.
    ///
    /// `slot` is where this box's fragment belongs among its parent's children.
    /// Reserved rather than appended, because a parent's children are a mix of
    /// boxes created now (anonymous blocks, during [`Step::Children`]) and boxes
    /// created later (block children, on their own `Enter`). Appending would order
    /// them by creation and put every anonymous block before every real one.
    Enter {
        node: NodeId,
        parent: FragmentId,
        slot: usize,
        /// The fragment this box resolves `position: absolute` against (§10.1).
        ///
        /// Threaded through the traversal rather than found by walking back up,
        /// because there is no parent pointer to walk: the fragment tree stores
        /// children, and the DOM's ancestors are not where the answer is either —
        /// it is the nearest *positioned* ancestor, which is a fact about computed
        /// style rather than about structure.
        blocks: Blocks,
    },
    /// Partition this container's content and schedule it.
    ///
    /// Separate from `Enter` so the initial containing block can use it too: the
    /// ICB is a block container whose children come from the document, and
    /// without this it needed its own copy of the partitioning.
    Children {
        fragment: FragmentId,
        node: NodeId,
        /// The containing blocks for out-of-flow content inside this box.
        blocks: Blocks,
    },
    /// Resolve this box's block size from the fragments its children produced.
    Exit { fragment: FragmentId },
    /// Its height is known: look at the absolutely positioned boxes it contains, whose
    /// height may follow from it.
    Settle { fragment: FragmentId },
    /// The lines in it are done: look at what is placed in the inline elements on them.
    Fit { fragment: FragmentId },
    /// Nothing in this box changes any more. The one around it may still move it, or say how
    /// tall it is.
    Done { fragment: FragmentId },
    /// Put what is in the slot now where `old` was: a box out of the flow that was laid
    /// out again after its parent was done.
    Swap {
        parent: FragmentId,
        slot: usize,
        old: FragmentId,
    },
}

/// One item of a block container's content, in document order.
///
/// CSS 2.1 §9.2.1.1: a block container holds either only inline content or only
/// block-level content. When markup gives it both, the inline runs are wrapped in
/// **anonymous block boxes** so the container's children are uniformly
/// block-level.
///
/// This is the partition that produces them, and it is most of what the CSS2
/// reftest corpus exercises — 42 of the subset's failures were `block-in-inline`
/// before it existed.
#[derive(Debug)]
pub(crate) enum Content {
    /// A run of inline-level content: text, the text of inline descendants, and
    /// the inline boxes and inline-blocks the text came from.
    InlineRun(crate::inline::InlineRunData),
    /// An `inline-block` (§9.4.2, §10.3.9): a box laid out like a float that
    /// shrinks to fit and then sits on a line of the run it appears in as one
    /// character. Its text is an object character in the run.
    InlineBlock(NodeId),
    /// A block-level child, which becomes a box of its own.
    Block(NodeId),
    /// An absolutely positioned child (§9.6), which is removed from the flow
    /// entirely and attached to its *containing block* rather than to its parent.
    ///
    /// Like a float it does not end the run it appears in, and for the same
    /// reason: §9.2.1.1's anonymous box rule is about in-flow block-level boxes.
    /// Unlike a float it does not affect anything around it at all — it neither
    /// shortens a line box nor contributes to any box's height.
    Absolute(NodeId),
    /// A floated child (§9.5), which becomes a box of its own but stays *inside*
    /// the run it appears in.
    ///
    /// §9.2.1.1's anonymous box rule is about in-flow block-level boxes: an
    /// out-of-flow one does not separate the inline content around it, because the
    /// content flows past it rather than below it. Treating a float as
    /// `Content::Block` split every `text <span style="float:left">…</span> text`
    /// into two anonymous blocks and stacked them, which is the opposite of what a
    /// float is for.
    Float(NodeId),
}

/// Per-fragment layout state, indexed by fragment index.
///
/// A side table rather than fields on [`Fragment`], because none of it survives
/// layout: the fragment tree is the output, and carrying a box's specified height
/// or its margins into it would invite a consumer to depend on them.
///
/// They grow in lockstep, so a fragment index is a valid index into every one of
/// them — which is what [`Tables::grow_to`] is for, and why it is one method
/// rather than the five parallel `push` calls it replaced at three call sites.
/// An absolutely positioned box, and what it takes to lay it out again.
#[derive(Clone, Copy, Debug)]
struct Waiting {
    fragment: FragmentId,
    node: NodeId,
    parent: FragmentId,
    slot: usize,
    blocks: Blocks,
}

/// Lay a box that is out of the flow out again, in the same place.
fn again(stack: &mut Vec<Step>, w: &Waiting) {
    stack.push(Step::Swap {
        parent: w.parent,
        slot: w.slot,
        old: w.fragment,
    });
    stack.push(Step::Enter {
        node: w.node,
        parent: w.parent,
        slot: w.slot,
        blocks: w.blocks,
    });
}

struct Tables {
    /// The rows of a table, and the groups of them, that contain what is positioned in them.
    settles: Map<FragmentId, Vec<FragmentId>>,
    /// Those whose width follows from where they are in the flow, by their element ([`aside`]).
    asides: Map<NodeId, Waiting>,
    /// Children accumulated per fragment, as reserved slots.
    ///
    /// `Option`, because a slot is reserved when a container's content is
    /// partitioned and filled when the child's own `Enter` creates its fragment —
    /// which happens later, after any *anonymous* siblings have already been
    /// created. Appending instead of reserving ordered them by creation and put
    /// every anonymous block before every real one.
    ///
    /// A slot that is still `None` at `Exit` is a child that generated no box.
    pending: Vec<Vec<Option<FragmentId>>>,
    /// The content-box inline size, which children resolve percentages against.
    inline_sizes: Vec<Au>,
    /// `None` means `height: auto`, which is resolved from content on the way up.
    specified_block_sizes: Vec<Option<Au>>,
    /// The definite content-box block size percentage heights of children resolve
    /// against (§10.5): the box's own specified height once clamped, or `None` when
    /// it is `auto` (a percentage then computes to `auto` too). The initial
    /// containing block's is the viewport's.
    percent_basis: Vec<Option<Au>>,
    /// The percentage basis this box's own height resolved against: its parent's
    /// [`Tables::percent_basis`]. A flex container reads it to resolve its own
    /// percentage `height` and `min-height`.
    outer_basis: Vec<Option<Au>>,
    /// Whether the height was stated from outside ([`crate::relay`]).
    again: Vec<bool>,
    /// What the content of a flex or grid container is laid out with.
    blocks: Vec<Option<Blocks>>,
    /// The absolutely positioned boxes a fragment contains, whose height follows from
    /// its own.
    waiting: Vec<Vec<Waiting>>,
    /// Which fragment each of those waits for.
    waited: Map<FragmentId, FragmentId>,
    /// What is placed in an inline element, by the box that one is in ([`within`]).
    within: Map<FragmentId, Vec<Waiting>>,
    /// Where an empty element would stand that such a one is in: from the start of this line.
    stands: Map<FragmentId, (FragmentId, Au, Au)>,
    /// Whether this fragment establishes a block formatting context (§9.4.1).
    ///
    /// Read on the way up, where it decides whether the box's `height: auto`
    /// stretches to contain its own floats (§10.6.7).
    formatting_context_roots: Vec<bool>,
    /// The inline size of this box's **padding box**.
    ///
    /// §10.1: an absolutely positioned box resolves against its containing block's
    /// padding box, not its content box — the one place in CSS 2.1 where padding
    /// is inside the containing block rather than outside it, and the reason this
    /// is a second number rather than `inline_sizes` reused.
    padding_box_inline: Vec<Au>,
    /// Where an absolutely positioned fragment goes, resolved after layout.
    ///
    /// `None` for every in-flow box. See [`place_absolute`] for why this waits.
    absolute: Vec<Option<AbsolutePlacement>>,
    /// The offsets of a `position: relative` box, applied after layout (§9.4.3).
    ///
    /// `None` for every box that is not relatively positioned.
    relative: Vec<Option<RelativeOffsets>>,
    /// What `min-height` and `max-height` allow this box's content to be (§10.7).
    ///
    /// The inline axis needs no table: its bounds are applied at `Enter`, where
    /// the width is resolved. The block axis is resolved on the way up, so the
    /// bounds have to wait there with everything else.
    block_bounds: Vec<Bounds>,
    /// Whether this box's own two margins are adjoining to **each other**.
    ///
    /// §8.3.1's third case: a box with no border, no padding, no line boxes and no
    /// content height has nothing between its top margin and its bottom one, so
    /// the two are one margin — and that one goes on collapsing with the box's
    /// neighbours in both directions. An empty `<div>` between two paragraphs is
    /// the everyday case, and without this it separates them by two collapsed
    /// margins instead of one.
    self_collapsing: Vec<bool>,
    /// This box's outer margins *after* collapsing with its own children.
    ///
    /// §8.3.1: a box with no border or padding between it and its first in-flow
    /// child shares that child's top margin rather than containing it — the two
    /// are adjoining, and adjoining margins are one margin. So a box's effective
    /// margin is not the one its style asked for, and the parent stacking it has
    /// to be told which is which.
    ///
    /// Written at this box's `Exit` and read at its parent's, which is the whole
    /// reason it is a table rather than a local: the two visits are far apart in
    /// the traversal and the value has to survive between them.
    collapsed_margins: Vec<(Au, Au)>,
    /// The grid area of each grid item, from its container's border box.
    grid_areas: crate::scroll::GridAreas,
    /// Where the tracks of each grid are.
    grid_tracks: std::collections::BTreeMap<FragmentId, GridTracks>,
    /// Which floats this fragment must clear, if any (§9.5.2).
    clear_sides: Vec<Option<crate::float::ClearSide>>,
    /// Whether this fragment is a float, and if so which edge it takes.
    ///
    /// A side table rather than a [`FragmentKind`], because "float" is a statement
    /// about a box's *flow*, not about what kind of box it is — a float is an
    /// ordinary block box that happens to be out of flow, and the distinction
    /// matters again for `position: absolute` in a later phase.
    float_sides: Vec<Option<crate::float::FloatSide>>,
    /// The inline content a box holds directly, waiting to be laid out.
    ///
    /// Recorded when the container is partitioned and used on the way *up*.
    /// A container has at most one of these: `partition_content` ends a run only
    /// at a block-level sibling, and a container with one of those wraps its runs
    /// in anonymous blocks that each hold exactly one.
    inline_runs: Vec<Option<Arc<PendingRun>>>,
    /// Resolved margins, borders and padding.
    edges: Vec<Edges>,
    /// `Some((clips, align))` for an `inline-block`, which a line places rather
    /// than its container stacking; `clips` is whether its `overflow` is not
    /// `visible` (which puts its baseline at the bottom margin edge, §10.8.1) and
    /// `align` its `vertical-align`.
    atomic: Vec<Option<(bool, crate::inline::VAlign)>>,
    /// Whether this fragment is a list marker outside its item (generated
    /// content, see `px_css::generated`): it sits on a line like an
    /// inline-block but takes no room, hanging left of the line start by its
    /// own width.
    outside_marker: Vec<bool>,
    /// Whether its `overflow` is not `visible`.
    cut: Vec<bool>,
    /// Whether what is in it may be cut, as it is in columns.
    in_columns: Vec<bool>,
    /// The floats of the boxes around that it was laid out among ([`beside`]).
    surrounded: Vec<Option<FloatContext>>,
    /// Those in it that hang out of it, from its content box.
    hanging: Vec<Vec<PlacedFloat>>,
    /// How far down its content box floats matter to it.
    reach: Vec<Au>,
    /// How wide it was made because of floats.
    room: Vec<Option<Au>>,
    /// How tall a flex container is by its items that has a height of its own.
    by_content: Vec<Option<Au>>,
    /// Whether it comes from the layout before.
    copied: Vec<bool>,
}

impl Tables {
    /// The containing blocks in a part of a table, or else `outer`.
    fn blocks_in(&self, part: FragmentId, outer: Blocks) -> Blocks {
        let own = self.blocks.get(part.index()).copied().flatten();
        own.unwrap_or(outer)
    }

    /// Say where a box that is out of the flow would be in its container.
    fn rest(&mut self, id: FragmentId, rests: [Rest; 2]) {
        if let Some(Some(placement)) = self.absolute.get_mut(id.index()) {
            placement.rests = rests;
        }
    }

    /// An item is this tall by what its container has decided: what is a share of that in it
    /// can be known from now on.
    fn know(&mut self, id: FragmentId, stated: Stated) {
        if let Some(basis) = self.percent_basis.get_mut(id.index())
            && stated.definite
        {
            *basis = Some(stated.height);
        }
    }

    /// The floats around the content of `kid`, whose border box starts at `at` in a content
    /// box with `floats` in it, if those are not the ones that it was laid out among.
    fn other_floats(
        &self,
        floats: &FloatContext,
        kid: FragmentId,
        (inline, block): (Au, Au),
    ) -> Option<FloatContext> {
        let i = kid.index();
        let had = self.surrounded.get(i).and_then(Option::as_ref);
        if floats.is_empty() && had.is_none() {
            return None;
        }
        let (left, top) = self.start_of(kid);
        let now = floats.seen_from(inline + left, block + top);
        let reach = self.reach.get(i).copied().unwrap_or(Au(0));
        let same = match had {
            Some(had) => now.like(had, reach),
            None => now.like(&FloatContext::new(), reach),
        };
        (!same).then_some(now)
    }

    /// Whether a box is out of the flow for `position: absolute`.
    fn is_aside(&self, id: FragmentId) -> bool {
        self.absolute.get(id.index()).is_some_and(Option::is_some)
    }

    /// What is in an anonymous block, which its container lays out.
    fn anonymous_run(&self, tree: &FragmentTree, of: FragmentId) -> Option<Arc<PendingRun>> {
        tree.get(of)
            .filter(|f| f.kind == FragmentKind::AnonymousBlock)?;
        self.inline_runs.get(of.index())?.clone()
    }

    /// Where the content box of `kid` starts in its border box.
    fn start_of(&self, kid: FragmentId) -> (Au, Au) {
        self.edges.get(kid.index()).map_or((Au(0), Au(0)), |e| {
            (
                e.border.inline_start + e.padding.inline_start,
                e.border.block_start + e.padding.block_start,
            )
        })
    }

    /// Put what floats in `kid`, whose border box starts at `at`, among the `floats` of the
    /// container it is in.
    fn hand_on(&self, floats: &mut FloatContext, kid: FragmentId, (inline, block): (Au, Au)) {
        if let Some(own) = self.hanging.get(kid.index()).filter(|h| !h.is_empty()) {
            let (left, top) = self.start_of(kid);
            floats.take_in(own, inline + left, block + top);
        }
    }

    /// Write down what the container of a box that is done has to know of its floats.
    fn note_floats(
        &mut self,
        of: FragmentId,
        floats: &FloatContext,
        kids: &[FragmentId],
        high: Au,
        root: bool,
    ) {
        let own = if root { &[] } else { floats.own() };
        // One that clears looks at all of them, and so does one with floats in it, which
        // are not to be higher than any before them.
        let clears = |k: &FragmentId| {
            let i = k.index();
            let below = self.reach.get(i) == Some(&beside::ALL)
                && self.formatting_context_roots.get(i) == Some(&false);
            below || matches!(self.clear_sides.get(i), Some(Some(_)))
        };
        let reach = if !own.is_empty() || kids.iter().any(clears) {
            beside::ALL
        } else {
            // One that is nothing high has a place still.
            high + au(1)
        };
        if let Some(h) = self.hanging.get_mut(of.index()) {
            own.clone_into(h);
        }
        if let Some(r) = self.reach.get_mut(of.index()) {
            *r = reach;
        }
    }

    /// Whether a box is out of the flow, so that what is around it has nothing from it.
    fn is_away(&self, id: FragmentId) -> bool {
        let i = id.index();
        matches!(self.absolute.get(i), Some(Some(_)))
            || matches!(self.float_sides.get(i), Some(Some(_)))
    }

    /// One row, for the initial containing block.
    fn new(viewport_inline_size: Au, viewport_block_size: Option<Au>) -> Self {
        Self {
            settles: Map::default(),
            asides: Map::default(),
            pending: vec![Vec::new()],
            inline_sizes: vec![viewport_inline_size],
            specified_block_sizes: vec![None],
            percent_basis: vec![viewport_block_size],
            outer_basis: vec![None],
            again: vec![false],
            blocks: vec![None],
            waiting: vec![Vec::new()],
            waited: Map::default(),
            within: Map::default(),
            stands: Map::default(),
            // The initial containing block is a formatting context root: there
            // is no outer context for a float in it to escape into.
            formatting_context_roots: vec![true],
            padding_box_inline: vec![viewport_inline_size],
            absolute: vec![None],
            relative: vec![None],
            block_bounds: vec![Bounds::NONE],
            self_collapsing: vec![false],
            collapsed_margins: vec![(Au(0), Au(0))],
            grid_areas: crate::scroll::GridAreas::new(),
            grid_tracks: std::collections::BTreeMap::new(),
            clear_sides: vec![None],
            float_sides: vec![None],
            inline_runs: vec![None],
            edges: vec![Edges::ZERO],
            atomic: vec![None],
            outside_marker: vec![false],
            cut: vec![false],
            in_columns: vec![false],
            surrounded: vec![None],
            hanging: vec![Vec::new()],
            reach: vec![Au(0)],
            room: vec![None],
            by_content: vec![None],
            copied: vec![false],
        }
    }

    /// Make room for so many rows at once.
    fn reserve(&mut self, rows: usize) {
        self.pending.reserve(rows);
        self.inline_sizes.reserve(rows);
        self.specified_block_sizes.reserve(rows);
        self.percent_basis.reserve(rows);
        self.outer_basis.reserve(rows);
        self.again.reserve(rows);
        self.blocks.reserve(rows);
        self.waiting.reserve(rows);
        self.formatting_context_roots.reserve(rows);
        self.padding_box_inline.reserve(rows);
        self.absolute.reserve(rows);
        self.relative.reserve(rows);
        self.block_bounds.reserve(rows);
        self.self_collapsing.reserve(rows);
        self.collapsed_margins.reserve(rows);
        self.clear_sides.reserve(rows);
        self.float_sides.reserve(rows);
        self.inline_runs.reserve(rows);
        self.edges.reserve(rows);
        self.atomic.reserve(rows);
        self.outside_marker.reserve(rows);
        self.cut.reserve(rows);
        self.in_columns.reserve(rows);
        self.surrounded.reserve(rows);
        self.hanging.reserve(rows);
        self.reach.reserve(rows);
        self.room.reserve(rows);
        self.by_content.reserve(rows);
        self.copied.reserve(rows);
    }

    /// Extend every table so that `index` is addressable in all of them.
    fn grow_to(&mut self, index: usize) {
        while self.pending.len() <= index {
            self.pending.push(Vec::new());
            self.inline_sizes.push(Au(0));
            self.specified_block_sizes.push(None);
            self.percent_basis.push(None);
            self.outer_basis.push(None);
            self.again.push(false);
            self.blocks.push(None);
            self.waiting.push(Vec::new());
            self.formatting_context_roots.push(false);
            self.padding_box_inline.push(Au(0));
            self.absolute.push(None);
            self.relative.push(None);
            self.block_bounds.push(Bounds::NONE);
            self.self_collapsing.push(false);
            self.collapsed_margins.push((Au(0), Au(0)));
            self.clear_sides.push(None);
            self.float_sides.push(None);
            self.inline_runs.push(None);
            self.edges.push(Edges::ZERO);
            self.atomic.push(None);
            self.outside_marker.push(false);
            self.cut.push(false);
            self.in_columns.push(false);
            self.surrounded.push(None);
            self.hanging.push(Vec::new());
            self.reach.push(Au(0));
            self.room.push(None);
            self.by_content.push(None);
            self.copied.push(false);
        }
    }

    /// What `from` had in its row `was`, in the row `now`: of a box that is done.
    fn copy_row(&mut self, from: &Tables, was: usize, now: usize) {
        fn copy<T: Clone>(to: &mut [T], from: &[T], was: usize, now: usize) {
            if let (Some(to), Some(from)) = (to.get_mut(now), from.get(was)) {
                to.clone_from(from);
            }
        }
        copy(&mut self.inline_sizes, &from.inline_sizes, was, now);
        copy(
            &mut self.specified_block_sizes,
            &from.specified_block_sizes,
            was,
            now,
        );
        copy(&mut self.percent_basis, &from.percent_basis, was, now);
        copy(&mut self.outer_basis, &from.outer_basis, was, now);
        copy(&mut self.again, &from.again, was, now);
        copy(
            &mut self.formatting_context_roots,
            &from.formatting_context_roots,
            was,
            now,
        );
        copy(
            &mut self.padding_box_inline,
            &from.padding_box_inline,
            was,
            now,
        );
        copy(&mut self.absolute, &from.absolute, was, now);
        copy(&mut self.relative, &from.relative, was, now);
        copy(&mut self.block_bounds, &from.block_bounds, was, now);
        copy(&mut self.self_collapsing, &from.self_collapsing, was, now);
        copy(
            &mut self.collapsed_margins,
            &from.collapsed_margins,
            was,
            now,
        );
        copy(&mut self.clear_sides, &from.clear_sides, was, now);
        copy(&mut self.float_sides, &from.float_sides, was, now);
        copy(&mut self.edges, &from.edges, was, now);
        copy(&mut self.atomic, &from.atomic, was, now);
        copy(&mut self.outside_marker, &from.outside_marker, was, now);
        copy(&mut self.cut, &from.cut, was, now);
        copy(&mut self.in_columns, &from.in_columns, was, now);
        copy(&mut self.room, &from.room, was, now);
        copy(&mut self.by_content, &from.by_content, was, now);
        self.copy_floats(from, was, now);
    }

    /// What of that is about floats, which its container goes by.
    fn copy_floats(&mut self, from: &Tables, was: usize, now: usize) {
        fn copy<T: Clone>(to: &mut [T], from: &[T], was: usize, now: usize) {
            if let (Some(to), Some(from)) = (to.get_mut(now), from.get(was)) {
                to.clone_from(from);
            }
        }
        copy(&mut self.surrounded, &from.surrounded, was, now);
        copy(&mut self.hanging, &from.hanging, was, now);
        copy(&mut self.reach, &from.reach, was, now);
        if let Some(c) = self.copied.get_mut(now) {
            *c = true;
        }
    }
}

/// What `text-overflow` (css-ui-4 section 8.1) puts at the end of a line that
/// does not fit in the block container `style` belongs to, or `None` when it cuts
/// nothing: it applies only where the container clips.
fn overflow_mark(style: &ComputedValues) -> Option<String> {
    use style::values::computed::Overflow;
    use style::values::specified::text::TextOverflowSide;
    if style.clone_overflow_x() == Overflow::Visible {
        return None;
    }
    match &style.get_text().text_overflow.second {
        TextOverflowSide::Clip => None,
        TextOverflowSide::Ellipsis => Some("\u{2026}".to_string()),
        TextOverflowSide::String(s) => Some(s.to_string()),
    }
}

/// After how many lines the text of `node` ends: as its own style says, or that of a box
/// around it that has nothing else in it.
fn clamp_of(
    dom: px_css::view::Dom<'_>,
    arena: &Arena,
    node: NodeId,
    style: &ComputedValues,
) -> Option<usize> {
    let own = px_css::lacking::line_clamp(style);
    let mut at = node;
    for _ in 0..3 {
        if own.is_some() {
            break;
        }
        let up = arena.get(at)?.parent()?;
        let blank = |n: &px_dom::Node| n.text().is_none_or(|t| t.trim().is_empty());
        let other = |id: &NodeId| {
            let node = arena.get(*id);
            *id != at && node.is_some_and(|n| n.element_name().is_some() || !blank(n))
        };
        if arena.child_ids(up).any(|c| other(&c)) {
            return None;
        }
        if let Some(n) = px_css::lacking::line_clamp(&*computed_style(dom, up)?) {
            return Some(n);
        }
        at = up;
    }
    own
}

/// Inline content recorded on the way down and laid out on the way up.
///
/// # Why the deferral
///
/// Inline layout needs two things: the container's content inline size, known on
/// the way *down*, and the floats that shorten its line boxes, known on the way
/// *up* — a float's own size is resolved at its `Exit`, which happens after its
/// container's `Children`. Laying the lines out at `Children` meant they were
/// measured against a container that had not yet met its own floats.
///
/// So the text and the metrics it will be measured with are recorded here and the
/// lines are built at `Exit`, once every float in the container has been placed.
/// Nothing else about the result changes, which is the point: this deferral landed
/// on its own, with the reftest count held fixed, so that the float work after it
/// could not hide a regression inside a restructure.
struct PendingRun {
    run: crate::inline::InlineRunData,
    /// The text style the run is measured and broken with.
    style: crate::text::TextStyle,
    /// The element whose computed colour paints the run.
    node: Option<NodeId>,
    /// `text-indent`, resolved against the container's content width: how far the
    /// run's first line is pushed in from its start edge. Zero for a run that is
    /// not the first thing in its container (CSS Text 3, section 7.1).
    indent: Au,
    /// What `text-overflow` puts in place of text that does not fit.
    mark: Option<String>,
    /// After how many lines the text ends (`-webkit-line-clamp`).
    clamp: Option<usize>,
    /// Where this run sits among its container's content items.
    ///
    /// Only meaningful for a run held directly by a block container — one wrapped
    /// in an anonymous block is laid out when its wrapper's slot comes round. It
    /// exists so that a float *before* the text is placed before the lines are
    /// measured, and a float after it is not.
    slot: usize,
}

/// The bounds `min-*` and `max-*` put on a used size (§10.4, §10.7).
///
/// Kept as a pair rather than clamped eagerly because the order matters and is
/// easy to get backwards: the spec applies `max` first and `min` second, so a box
/// whose `min-width` exceeds its `max-width` gets the **minimum**. Clamping in the
/// other order silently gives the maximum and looks identical everywhere else.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Bounds {
    pub(crate) min: Au,
    pub(crate) max: Option<Au>,
}

impl Bounds {
    /// No bounds at all: `min-*: 0` and `max-*: none`, the initial values.
    pub(crate) const NONE: Self = Self {
        min: Au(0),
        max: None,
    };

    /// And with a `min-width` or `max-width` that is told by what is in the box.
    pub(crate) fn with_words(
        mut self,
        style: &ComputedValues,
        (containing, edges): (Au, &Edges),
        inside: &mut dyn FnMut() -> Intrinsic,
    ) -> Self {
        use style::values::computed::{MaxSize, Size};
        let least = match style.clone_min_width() {
            Size::MinContent => Some(WidthKeyword::Min),
            Size::MaxContent => Some(WidthKeyword::Max),
            Size::FitContent => Some(WidthKeyword::Fit),
            _ => None,
        };
        let most = match style.clone_max_width() {
            MaxSize::MinContent => Some(WidthKeyword::Min),
            MaxSize::MaxContent => Some(WidthKeyword::Max),
            MaxSize::FitContent => Some(WidthKeyword::Fit),
            _ => None,
        };
        if least.is_none() && most.is_none() {
            return self;
        }
        let surround = edges.inline_surround();
        let inside = inside().within(surround);
        let wide = |w| intrinsic_width(w, inside, (containing - surround).max(Au(0)));
        self.min = least.map_or(self.min, wide);
        self.max = most.map(wide).or(self.max);
        self
    }

    /// And with a `min-height` or `max-height` that is a word for how tall the box is by what
    /// is in it, which is this much.
    fn with_heights(mut self, style: Option<&ComputedValues>, content: Au) -> Self {
        use style::values::computed::{MaxSize, Size};
        // For one with a shape such a word is the height that this gives it.
        let Some(style) = style.filter(|s| !crate::shape::has_one(s)) else {
            return self;
        };
        if let Size::MinContent | Size::MaxContent | Size::FitContent = style.clone_min_height() {
            self.min = self.min.max(content);
        }
        if let MaxSize::MinContent | MaxSize::MaxContent | MaxSize::FitContent =
            style.clone_max_height()
        {
            self.max = Some(content);
        }
        self
    }

    /// Apply the bounds to a tentative used size, §10.4's order.
    pub(crate) fn clamp(self, size: Au) -> Au {
        let capped = match self.max {
            Some(max) if size > max => max,
            _ => size,
        };
        if capped < self.min { self.min } else { capped }
    }
}

/// Where the tracks of a grid are, for what is not one of its items.
#[derive(Clone, Debug)]
struct GridTracks {
    /// Where each row starts and ends, from the top of the padding box.
    rows: Vec<(Au, Au)>,
    /// The padding above them.
    above: Au,
    /// How far left, right and down it can be scrolled to because of them, from its border
    /// box.
    ends: (Au, Au, Au),
    /// How wide each column is, and how tall each row.
    sizes: std::sync::Arc<[Vec<Au>; 2]>,
}

/// An absolutely positioned box's containing block and its resolved insets.
///
/// §10.1 and §10.3.7. Kept until after layout because two of the four numbers it
/// is resolved against — the containing block's position, and its size along the
/// block axis — are not known while the box itself is being laid out.
#[derive(Clone, Debug)]
struct AbsolutePlacement {
    /// The fragment whose padding box the insets are measured from.
    containing_block: FragmentId,
    /// `left`, resolved; `None` for `auto`.
    inline_start: Option<Au>,
    /// `right`, resolved; `None` for `auto`.
    inline_end: Option<Au>,
    /// `top` as computed: a percentage resolves against the containing block's
    /// padding-box height, which only the post-pass knows (§10.1).
    top: style::values::computed::Inset,
    /// `bottom` as computed.
    bottom: style::values::computed::Inset,
    /// `margin-left` / `margin-right` are `auto` (§10.3.7 centres between insets).
    auto_margin_inline: (bool, bool),
    /// `margin-top` / `margin-bottom` are `auto` (§10.6.4).
    auto_margin_block: (bool, bool),
    /// `height: auto` -- with both block insets set, §10.6.4 *solves* the height
    /// from them, which only the post-pass can do (it needs the containing block's
    /// final size).
    height_auto: bool,
    /// `min-height` / `max-height`, which bound the solved height.
    block_bounds: Bounds,
    /// The inline element that it is in instead, in that fragment.
    within: Option<Within>,
    /// `position: fixed`.
    fixed: bool,
    /// It is in the top layer.
    raised: bool,
    /// The style, when `height`, `min-height` or `max-height` is a percentage: of
    /// the containing block's padding box, whose height only the post-pass knows.
    late: Option<style::servo_arc::Arc<ComputedValues>>,
    /// Where it would be in a flex or a grid container, along each axis.
    rests: [Rest; 2],
    /// `right` counts where a width is said with `left` and `right`.
    from_right: bool,
    /// Where it goes between two insets, along each axis.
    leans: [Option<Lean>; 2],
    /// The part of the grid that is its containing block, if it names one, and whether it is
    /// itself a child of that.
    area: Option<(grid::AsideArea, bool)>,
    /// The room it was laid out in, where that is not all that contains it ([`aside`]).
    confined: Option<Au>,
}

impl AbsolutePlacement {
    /// Whether its height is what `top` and `bottom` leave (§10.6.4).
    fn stretches(&self) -> bool {
        use style::values::computed::Inset;
        self.height_auto && !matches!(self.top, Inset::Auto) && !matches!(self.bottom, Inset::Auto)
    }

    /// The height of its content box between `top` and `bottom` of a padding box that is
    /// `padding` high, with `outside` around it.
    fn between(&self, padding: Au, outside: Au, bounds: Bounds) -> Option<Au> {
        let top = block_inset_in(&self.top, Some(padding))?;
        let bottom = block_inset_in(&self.bottom, Some(padding))?;
        self.height_auto
            .then(|| bounds.clamp((padding - top - bottom - outside).max(Au(0))))
    }
}

/// A relatively positioned box's offsets (§9.4.3).
///
/// `left` and `right` resolve against the containing block's width, which is known
/// when the box is entered. `top` and `bottom` percentages need its height, which
/// is not, so they are kept as computed and resolved by [`apply_relative`].
#[derive(Clone, Debug)]
struct RelativeOffsets {
    /// `left`, resolved; `None` for `auto`.
    inline_start: Option<Au>,
    /// `right`, resolved; `None` for `auto`.
    inline_end: Option<Au>,
    top: style::values::computed::Inset,
    bottom: style::values::computed::Inset,
    /// The shift this box inherits from relatively positioned **inline** ancestors
    /// (see [`inline_relative_shift`]), `(inline, block)`, already resolved.
    inherited: (Au, Au),
}

/// The resolved box-model edges of one box, in app units.
///
/// `Copy`, like everything geometric in this crate: three [`LogicalEdges`], each
/// four `Au`. Making it move would mean a `.clone()` at every point a box's edges
/// are both stored and read, which is most of them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Edges {
    pub(crate) margin: LogicalEdges,
    pub(crate) border: LogicalEdges,
    pub(crate) padding: LogicalEdges,
}

impl Edges {
    /// How much of a box is above what is in it, and below.
    pub(crate) fn block_start_and_end(&self) -> (Au, Au) {
        (
            self.border.block_start + self.padding.block_start,
            self.border.block_end + self.padding.block_end,
        )
    }

    /// No margin, border or padding — what an anonymous block box has (§9.2.1.1).
    pub(crate) const ZERO: Self = Self {
        margin: LogicalEdges::ZERO,
        border: LogicalEdges::ZERO,
        padding: LogicalEdges::ZERO,
    };

    /// Everything outside the content box, along the inline axis.
    pub(crate) fn inline_surround(&self) -> Au {
        self.margin.inline_sum() + self.border.inline_sum() + self.padding.inline_sum()
    }

    /// Everything outside the content box, along the block axis.
    pub(crate) fn block_surround(&self) -> Au {
        self.border.block_sum() + self.padding.block_sum()
    }
}

/// Lay out `arena` against a viewport `inline_size` wide.
///
/// Returns the fragment tree, or `None` if the document has no root element —
/// which an empty parse produces and which is not a layout failure.
///
/// No viewport block size is known here, so a percentage height on the root
/// element computes to `auto`. [`layout_document_in`] takes the height.
#[must_use]
pub fn layout_document(
    arena: &Arena,
    root: &px_css::view::StyleRoot,
    viewport_inline_size: Au,
) -> Option<FragmentTree> {
    layout_document_in(arena, root, viewport_inline_size, None)
}

/// [`layout_document`] with the viewport's block size, which is the basis for
/// `height: 100%` on the root and so, down a chain of percentage heights, for the
/// `html, body { height: 100% }` and `min-height: 100%` patterns that keep a page
/// footer at the bottom of the window (§10.5: the initial containing block has the
/// viewport's dimensions).
#[must_use]
pub fn layout_document_in(
    arena: &Arena,
    root: &px_css::view::StyleRoot,
    viewport_inline_size: Au,
    viewport_block_size: Option<Au>,
) -> Option<FragmentTree> {
    let view = (viewport_inline_size, viewport_block_size);
    let done = layout_document_again(arena, root, view, Natures::default(), false, None);
    done.map(|d| d.0)
}

/// [`layout_document_in`], with what is still true of the last layout of the same page. With
/// `keep` it leaves the same for the next.
pub(crate) fn layout_document_again(
    arena: &Arena,
    root: &px_css::view::StyleRoot,
    view: (Au, Option<Au>),
    natures: Natures,
    keep: bool,
    before: Option<Before<'_>>,
) -> Option<(FragmentTree, Option<Memo>)> {
    let pass = crate::pass::Pass::begin();
    let parts = lay_out_sideways(arena, root, view);
    if parts.is_empty() {
        let from = arena.document();
        let done = lay_out(arena, root, view, natures, keep, before, (from, Vec::new()));
        drop(pass);
        return done;
    }
    // How wide those elements want to be is something else now.
    drop(pass);
    let pass = crate::pass::Pass::begin();
    let size = |p: &crate::sideways::Part| (p.node, (p.size.block, p.size.inline));
    crate::replaced::set_sideways(parts.iter().map(size).collect());
    let done = lay_out(
        arena,
        root,
        view,
        natures,
        false,
        None,
        (arena.document(), parts),
    );
    crate::replaced::set_sideways(std::collections::BTreeMap::new());
    drop(pass);
    done
}

/// Lay out what is in the elements whose text runs down the page.
fn lay_out_sideways(
    arena: &Arena,
    root: &px_css::view::StyleRoot,
    view: (Au, Option<Au>),
) -> Vec<crate::sideways::Part> {
    let found = px_css::view::with_dom(arena, root, |dom| {
        let lines = |n| Some((n, crate::sideways::line_length(arena, dom, n, view)?));
        Some(
            crate::sideways::roots(arena, dom)
                .into_iter()
                .filter_map(lines)
                .collect::<Vec<_>>(),
        )
    });
    let part = |(node, (long, from_left, middle))| {
        let window = (long, view.1);
        let natures = Natures::default();
        let (tree, _) = lay_out(
            arena,
            root,
            window,
            natures,
            false,
            None,
            (node, Vec::new()),
        )?;
        let deep = tree
            .root()
            .and_then(|r| tree.get(r))
            .map_or(Au(0), |f| f.size.block);
        Some(crate::sideways::Part {
            node,
            tree,
            size: LogicalSize::new(long, deep),
            from_left,
            middle,
        })
    };
    found
        .flatten()
        .unwrap_or_default()
        .into_iter()
        .filter_map(part)
        .collect()
}

fn lay_out(
    arena: &Arena,
    root: &px_css::view::StyleRoot,
    (viewport_inline_size, viewport_block_size): (Au, Option<Au>),
    natures: Natures,
    keep: bool,
    before: Option<Before<'_>>,
    (from, parts): (NodeId, Vec<crate::sideways::Part>),
) -> Option<(FragmentTree, Option<Memo>)> {
    let mut tree = FragmentTree::new();

    // The initial containing block. One fragment, viewport-wide, whose block size
    // the exit pass fills in from its children.
    let icb = tree.push(Fragment::new(
        FragmentKind::Block,
        LogicalSize::new(viewport_inline_size, Au(0)),
    ));
    tree.set_root(icb);

    // Not the traversal's entry point -- the document node is, below -- but an
    // empty parse must still be distinguishable from a laid-out document, and
    // "has a root element" is the distinction the return type promises.
    first_element(arena)?;

    let mut tables = Tables::new(viewport_inline_size, viewport_block_size);
    let mut flex = crate::flex::FlexState::new();
    let mut relay = crate::relay::Relay::default();
    // Grid containers between their `Children` and `Exit` visits, keyed by
    // fragment index. A `BTreeMap`, so nothing here depends on hash order.
    let mut grids: std::collections::BTreeMap<usize, grid::Container> =
        std::collections::BTreeMap::new();
    // Of each grid that something is positioned in, what that needs of it.
    let mut areas: Map<usize, grid::Areas> = Map::default();
    // The slot of what a group of fields is called, by the group, where that is a flex or a
    // grid container: it is not an item of that, and stands above them.
    let mut legends: Map<usize, usize> = Map::default();
    // Tables between their `Children` and `Exit` visits, and the sizes their
    // cells are forced to (CSS 2.1 chapter 17; see `crate::table`).
    let mut tstate = crate::table::State::new();
    // Boxes whose content is in columns, until their `Exit`.
    let mut multicol: std::collections::BTreeMap<usize, Columns> =
        std::collections::BTreeMap::new();
    // Content of anonymous table cells, by fragment index: it is not any one
    // element's children, so `Children` takes it from here.
    let mut anon_items: std::collections::BTreeMap<usize, Vec<Content>> =
        std::collections::BTreeMap::new();

    // The ICB is entered as a block container whose content is the document's.
    // Starting from the document node rather than from the root element is what
    // lets `Step::Children` be the only place content is partitioned: a root
    // element that is not block-level is flattened through by the same rule that
    // flattens an inline span, rather than by a second copy of it in `Enter`.
    let mut stack = vec![
        Step::Exit { fragment: icb },
        Step::Children {
            fragment: icb,
            node: from,
            // The initial containing block is the containing block of last resort
            // (§10.1): an absolutely positioned box with no positioned ancestor
            // resolves against it.
            blocks: Blocks {
                absolute: icb,
                fixed: icb,
            },
        },
    ];

    // Buttons, with the height their content took and how far it was moved down.
    let mut centred: Vec<Leaning> = Vec::new();

    let viewport_overflow = px_css::view::with_dom(arena, root, |dom| {
        crate::scroll::viewport_overflow(arena, dom)
    })?;

    let view = (viewport_inline_size, viewport_block_size);
    let mut made = Made::default();
    let mut past = before.and_then(|b| Past::of(b, arena, root, &natures, view, viewport_overflow));
    if let Some(past) = &past {
        px_css::view::with_dom(arena, root, |dom| past.recall(dom, arena))?;
        past.reserve(&mut tree, &mut tables);
    }

    // Containers that wait for a box in them to be done again among other floats.
    let mut halted: Map<usize, beside::Halt> = Map::default();
    let mut rounds = aside::Rounds::default();
    // How many boxes were begun, those that were begun again included.
    let mut entered = 0_usize;
    // The newest box of each element.
    let mut boxes: Map<NodeId, FragmentId> = Map::default();

    px_css::view::with_dom(arena, root, |dom| {
        'steps: while let Some(step) = stack
            .pop()
            .or_else(|| rounds.next(&tree, &tables, &mut relay, &mut stack))
        {
            match step {
                Step::Enter {
                    node,
                    parent,
                    slot,
                    blocks,
                } => {
                    entered = entered.saturating_add(1);
                    let Some(style) = computed_style(dom, node) else {
                        continue;
                    };
                    // Only block-level nodes are scheduled as `Enter` steps --
                    // `partition_content` classifies with the same predicate and
                    // flattens through everything else. This is the belt to that
                    // braces: a box whose formatting context this phase does not
                    // implement (flex, grid, inline-block, table) generates no
                    // fragment, because laying it out as a block would be
                    // confidently wrong geometry rather than none. Its slot stays
                    // empty and `Exit` drops it.
                    let inline_block =
                        is_inline_block(&style) || crate::replaced::is_atomic_inline(node, &style);
                    // A cell or caption is entered by its table with a size the
                    // table has already decided; a table-internal box met outside
                    // a table starts an anonymous one (§17.2.1).
                    let forced = tstate.forced(parent, slot);
                    let anon_table = forced.is_none() && crate::table::is_internal(&style);
                    if forced.is_none() && !anon_table && !is_block_level(&style) && !inline_block {
                        continue;
                    }
                    let table_part = forced.is_some() || anon_table;

                    let absolute =
                        forced.is_none() && !anon_table && is_absolutely_positioned(&style);
                    // §10.1: an absolutely positioned box resolves against its
                    // containing block's *padding* box; everything else resolves
                    // against its parent's content box. The two are the same
                    // number only when the parent is the containing block and has
                    // no padding, which is why they are separate tables.
                    let fixed = absolute && is_fixed(&style);
                    let containing_block = if absolute && arena.raised(node).is_some() {
                        // Whatever is around it (CSS Positioned Layout 4, section 3.1).
                        icb
                    } else if fixed {
                        blocks.fixed
                    } else {
                        blocks.absolute
                    };
                    // Or an inline element.
                    let within = (absolute && !fixed && arena.raised(node).is_none())
                        .then(|| {
                            relay
                                .take_fit(node)
                                .or_else(|| within::of(dom, arena, node, &boxes))
                        })
                        .flatten();
                    let containing_block = within.map_or(containing_block, |w| w.owner);
                    let fits = within.and_then(|w| w.size);
                    let confined = relay.take_confined(node).filter(|_| absolute);
                    let containing = if let Some((wide, _)) = fits {
                        wide
                    } else if absolute {
                        tables
                            .padding_box_inline
                            .get(containing_block.index())
                            .copied()
                            .unwrap_or(Au(0))
                    } else {
                        tables
                            .inline_sizes
                            .get(parent.index())
                            .copied()
                            .unwrap_or(Au(0))
                    };
                    // One that is out of the flow may be in a part of the grid that is
                    // its containing block (css-grid-1 section 9.1).
                    let area = areas.get(&containing_block.index()).filter(|_| absolute);
                    let area = area.filter(|_| within.is_none());
                    let area = area.and_then(|a| a.area(&style));
                    let containing = area.map_or(containing, |a| a.width);
                    // A grid item is laid out against its grid area, not its
                    // parent's content box (css-grid-1 section 6): the grid decided
                    // its inline size and margins before the item was visited.
                    let grid_item = grids.get(&parent.index()).and_then(|g| g.item_inline(slot));
                    let containing = grid_item.map_or(containing, |g| g.containing);
                    let among = relay.take_floats(node);
                    let fresh = among.is_some();
                    let auto = matches!(style.clone_width(), style::values::computed::Size::Auto);
                    let room = relay.take_room(node, containing).filter(|_| auto);
                    // What goes across the columns is as wide as all of them.
                    let across = goes_across(&style) && multicol.contains_key(&parent.index());
                    let containing = if across && !absolute {
                        let around = tables.edges.get(parent.index()).map(|e| e.padding);
                        let wide = tables.padding_box_inline.get(parent.index()).copied();
                        wide.unwrap_or(containing) - around.map_or(Au(0), |p| p.inline_sum())
                    } else {
                        containing
                    };
                    let mut resolved = resolve_edges(&style, containing);
                    if anon_table {
                        resolved = Edges::ZERO;
                    }
                    if let Some(f) = &forced {
                        resolved = f.edges;
                    }
                    // `float` does not apply to a grid item (section 6).
                    let side = if grid_item.is_some() || table_part {
                        None
                    } else {
                        float_side(&style)
                    };

                    // What a percentage of the containing block's height is of.
                    let basis = if within.is_some() {
                        fits.map(|(_, tall)| tall)
                    } else if absolute {
                        // Of its containing block's padding box (§10.5), when that
                        // is already known; `place_absolute` does the rest.
                        tables
                            .percent_basis
                            .get(containing_block.index())
                            .copied()
                            .flatten()
                            .map(|h| {
                                let e = tables.edges.get(containing_block.index());
                                h + e.map_or(Au(0), |e| e.padding.block_sum())
                            })
                            .and_then(|h| match area.filter(|a| !a.is_whole()) {
                                // Rows are known when everything in them is.
                                Some(a) => {
                                    let rows = tables.grid_tracks.get(&containing_block)?;
                                    let (top, bottom) = a.along(&rows.rows, rows.above, h);
                                    Some(bottom - top)
                                }
                                None => Some(h),
                            })
                    } else if grid_item.is_some() {
                        // Of its area, which is not all of the container.
                        grids.get(&parent.index()).and_then(|g| g.item_block(slot))
                    } else {
                        tables.percent_basis.get(parent.index()).copied().flatten()
                    };
                    // §10.3.5: a float with `width: auto` shrinks to fit rather
                    // than filling its containing block, which is why floats need
                    // intrinsic sizes at all. An in-flow block with `width: auto`
                    // fills, and getting these the wrong way round makes every
                    // float the full width of the page — indistinguishable from
                    // "floats are not implemented" in a rendering.
                    let item = flex.inner_width(node);
                    let given = grid_item.map(|g| g.content_inline).or(item);
                    let given = given
                        .map(|w| w + resolved.border.inline_sum() + resolved.padding.inline_sum());
                    let table_plan = (forced.is_none()
                        && (anon_table || crate::table::is_table(&style)))
                    .then(|| {
                        crate::table::plan(
                            dom,
                            arena,
                            node,
                            &style,
                            room.unwrap_or(containing),
                            resolved.margin,
                            side.is_none() && !absolute && grid_item.is_none() && item.is_none(),
                            (basis, given),
                        )
                    });
                    // A replaced element with a picture (an `<img>`): its size
                    // comes from the picture and its attributes, not from the
                    // containing block (§10.3.2, §10.6.2; crate::replaced).
                    let around = (
                        resolved.border.inline_sum() + resolved.padding.inline_sum(),
                        resolved.border.block_sum() + resolved.padding.block_sum(),
                    );
                    let margin = resolved.margin.inline_sum();
                    let sized = |given: Option<Au>| {
                        let wb = inline_bounds(&style, containing, around.0);
                        let hb = block_bounds(&style, basis, around.1);
                        crate::replaced::used_size(&crate::replaced::Inputs {
                            node_id: node,
                            style: &style,
                            containing,
                            unsized_container: false,
                            containing_block: basis,
                            given,
                            height: None,
                            surround: around,
                            margin,
                            width_bounds: (wb.min, wb.max),
                            height_bounds: (hb.min, hb.max),
                        })
                    };
                    let replaced_size = arena.get(node).and_then(|_| sized(None));
                    // A box with a shape is as wide as its height makes it (crate::shape).
                    let shaped = || {
                        if replaced_size.is_some() || !crate::shape::has_one(&style) {
                            return None;
                        }
                        let left = inline_inset(&style.clone_left(), containing);
                        let right = inline_inset(&style.clone_right(), containing);
                        let own = crate::shape::own_width(&style, basis, &resolved);
                        // One between `left` and `right` has its height from that.
                        if own.is_none() && absolute && left.is_some() && right.is_some() {
                            return None;
                        }
                        let own = own.or_else(|| {
                            // Between `top` and `bottom`.
                            let auto =
                                matches!(style.clone_height(), style::values::computed::Size::Auto);
                            let top = block_inset_in(&style.clone_top(), basis)?;
                            let bottom = block_inset_in(&style.clone_bottom(), basis)?;
                            let room = basis? - top - bottom - resolved.margin.block_sum();
                            let tall = block_bounds(&style, basis, around.1);
                            let tall = tall.clamp((room - around.1).max(Au(0)));
                            (absolute && auto)
                                .then(|| crate::shape::width_for(&style, tall, &resolved))?
                        });
                        Some(own?.max(least_inside(dom, arena, node, &style)))
                    };
                    let shaped = shaped();
                    // A button is as wide as what it says, whatever its `display`
                    // (HTML section 15.5.3).
                    let button = is_button(arena, node);
                    // So is what a group of fields is called (section 15.3.13).
                    let legend = side.is_none() && !absolute && is_legend(arena, node);
                    let content_inline = if let Some(f) = &forced {
                        f.content_inline
                    } else if let Some(p) = &table_plan {
                        resolved = p.edges;
                        (p.wrapper_inline
                            - resolved.border.inline_sum()
                            - resolved.padding.inline_sum())
                        .max(Au(0))
                    } else {
                        match side {
                            _ if replaced_size.is_some() => replaced_size.map_or(Au(0), |(w, _)| w),
                            _ if shaped.is_some() => shaped.unwrap_or(Au(0)),
                            // §10.3.7. An absolutely positioned box is solved rather
                            // than filled: its width comes from the equation relating
                            // `left`, `width` and `right` to the containing block,
                            // which is also where its inline position comes from.
                            _ if absolute => {
                                let intrinsic = intrinsic_inline_size(dom, arena, node);
                                let justify = style.clone_justify_self().0;
                                let fills = Lean::of(justify, (false, false)).is_none();
                                let given = (&*style, fills);
                                absolute_inline_size(
                                    given,
                                    (containing, confined),
                                    &resolved,
                                    intrinsic,
                                )
                            }
                            // `width: min-content | max-content | fit-content | stretch`
                            // (css-sizing-3 section 3.1) -- common in modern
                            // stylesheets, and used to fall through to `auto`.
                            _ if intrinsic_width_keyword(&style).is_some() => {
                                let surround = resolved.inline_surround();
                                intrinsic_width(
                                    intrinsic_width_keyword(&style).unwrap_or(WidthKeyword::Fill),
                                    intrinsic_inline_size(dom, arena, node).within(surround),
                                    (containing - surround).max(Au(0)),
                                )
                            }
                            _ if (side.is_some()
                                || is_inline_grid(&style)
                                || inline_block
                                || button
                                || legend)
                                && definite_inline_size(&style, Some(containing), Au(0))
                                    .is_none() =>
                            {
                                let surround = resolved.inline_surround();
                                shrink_to_fit(
                                    intrinsic_inline_size(dom, arena, node).within(surround),
                                    (containing - surround).max(Au(0)),
                                )
                            }
                            _ => match room {
                                Some(w) => (w - around.0).max(Au(0)),
                                None => resolve_inline_size(&style, containing, &resolved),
                            },
                        }
                    };
                    // §10.4. Applied to the *used* width rather than by recomputing
                    // §10.3 with the bound as the computed width, which is how the
                    // spec phrases it. The two agree for everything this phase
                    // resolves, because the only part of §10.3 that would run again
                    // is the auto-margin centring below, and that reads the width
                    // it is given.
                    let sized_elsewhere = forced.is_some() || table_plan.is_some();
                    let content_inline = if sized_elsewhere {
                        content_inline
                    } else {
                        let around = resolved.border.inline_sum() + resolved.padding.inline_sum();
                        let content_inline = if replaced_size.is_none() {
                            crate::shape::carried(&style, basis, &resolved).clamp(content_inline)
                        } else {
                            content_inline
                        };
                        let c = inline_bounds(&style, containing, around)
                            .with_words(&style, (containing, &resolved), &mut || {
                                intrinsic_inline_size_with(dom, arena, node, true)
                            })
                            .clamp(content_inline);
                        flex.inline_size(dom, arena, node, &style, containing, &resolved, c)
                    };

                    // §9.5.1 rule 9: `auto` margins on a float are zero, not
                    // centring. A float is shifted to an edge; there is nothing
                    // for the leftover space to be shared between. An absolutely
                    // positioned box's auto margins are resolved by §10.3.7's own
                    // equation, which `absolute_inline_size` has already done.
                    if side.is_none()
                        && !absolute
                        && !inline_block
                        && !flex.is_item(node)
                        && !sized_elsewhere
                    {
                        let push = pushed(dom, arena, node);
                        centre_if_auto_margins(
                            &style,
                            containing,
                            content_inline,
                            push,
                            &mut resolved,
                        );
                    }
                    let content_inline = match grid_item {
                        Some(g) => {
                            resolved.margin.inline_start = g.margin_start;
                            resolved.margin.inline_end = g.margin_end;
                            if table_plan.is_some() {
                                content_inline
                            } else {
                                g.content_inline
                            }
                        }
                        None => content_inline,
                    };
                    // One that a grid or a flex container made wider or narrower keeps its
                    // shape.
                    let replaced_size = match replaced_size {
                        Some((w, _)) if w != content_inline && !sized_elsewhere => {
                            sized(Some(content_inline))
                        }
                        same => same,
                    };

                    let fragment = tree.push(Fragment::new(
                        FragmentKind::Block,
                        LogicalSize::new(
                            content_inline
                                + resolved.border.inline_sum()
                                + resolved.padding.inline_sum(),
                            Au(0),
                        ),
                    ));
                    if let Some(f) = tree.get_mut(fragment) {
                        f.baseline = replaced_size
                            .and_then(|(_, h)| crate::control::baseline(node, &style, h))
                            .map_or(Au(0), |b| {
                                b + resolved.border.block_start + resolved.padding.block_start
                            });
                        f.node = match &table_plan {
                            Some(p) => p.node,
                            None => Some(node),
                        };
                    }
                    boxes.insert(node, fragment);
                    if forced.is_some() {
                        tstate.entered(parent, slot, fragment);
                    }

                    tables.grow_to(fragment.index());
                    tables.inline_sizes[fragment.index()] = content_inline;
                    let columns = (table_plan.is_none() && replaced_size.is_none())
                        .then(|| Columns::of(&style, content_inline))
                        .flatten()
                        .filter(|_| is_flow(&style));
                    if let Some(c) = columns {
                        tables.inline_sizes[fragment.index()] = c.width;
                        multicol.insert(fragment.index(), c);
                    }
                    tables.float_sides[fragment.index()] = side;
                    tables.outside_marker[fragment.index()] =
                        px_css::generated::is_outside_marker(arena, node);
                    let shows = style::values::computed::Overflow::Visible;
                    let cut =
                        style.clone_overflow_x() != shows || style.clone_overflow_y() != shows;
                    tables.cut[fragment.index()] = cut;
                    tables.atomic[fragment.index()] = (inline_block && !absolute && side.is_none())
                        .then(|| {
                            (
                                cut,
                                crate::inline::vertical_align_of(
                                    &style,
                                    crate::text::TextStyle::of(&style),
                                ),
                            )
                        });
                    tables.absolute[fragment.index()] = absolute.then(|| AbsolutePlacement {
                        containing_block,
                        within,
                        inline_start: inline_inset(&style.clone_left(), containing),
                        inline_end: inline_inset(&style.clone_right(), containing),
                        top: style.clone_top(),
                        bottom: style.clone_bottom(),
                        auto_margin_inline: auto_margins(&style, true),
                        auto_margin_block: auto_margins(&style, false),
                        fixed,
                        raised: arena.raised(node).is_some(),
                        height_auto: matches!(
                            style.clone_height(),
                            style::values::computed::Size::Auto
                        ) && !(crate::shape::has_one(&style)
                            && (definite_inline_size(&style, Some(containing), Au(0)).is_some()
                                || (inline_inset(&style.clone_left(), containing).is_some()
                                    && inline_inset(&style.clone_right(), containing).is_some())))
                            && Lean::of(style.clone_align_self().0, (false, false)).is_none()
                            // A table is as tall as its rows.
                            && table_plan.is_none(),
                        leans: [None; 2],
                        late: None,
                        rests: [Rest::default(); 2],
                        from_right: false,
                        area: area.map(|a| (a, containing_block == parent)),
                        confined,
                        block_bounds: block_bounds(&style, None, Au(0)),
                    });
                    let inherited = if absolute || side.is_some() || inline_block {
                        (Au(0), Au(0))
                    } else {
                        inline_relative_shift(arena, dom, node, containing)
                    };
                    let own = is_relatively_positioned(&style);
                    // Where both `left` and `right` are said, the side counts that one reads
                    // from (§9.4.3, §10.3.7).
                    let from_right = || {
                        let around = if absolute { containing_block } else { parent };
                        let around = tree.get(around).and_then(|f| f.node);
                        let around = within.map(|w| w.node).or(around);
                        around
                            .and_then(|n| computed_style(dom, n))
                            .is_some_and(|s| grid::is_rtl(&s))
                    };
                    let both = !matches!(style.clone_left(), style::values::computed::Inset::Auto)
                        && !matches!(style.clone_right(), style::values::computed::Inset::Auto);
                    let from_right = both && from_right();
                    if let Some(p) = tables.absolute[fragment.index()].as_mut() {
                        p.from_right = from_right;
                        let read = (from_right, grid::is_rtl(&style));
                        p.leans = [
                            Lean::of(style.clone_justify_self().0, read),
                            Lean::of(style.clone_align_self().0, (false, false)),
                        ];
                    }
                    tables.relative[fragment.index()] =
                        (own || inherited != (Au(0), Au(0))).then(|| RelativeOffsets {
                            inline_start: (own && !from_right)
                                .then(|| inline_inset(&style.clone_left(), containing))
                                .flatten(),
                            inline_end: own
                                .then(|| inline_inset(&style.clone_right(), containing))
                                .flatten(),
                            top: style.clone_top(),
                            bottom: style.clone_bottom(),
                            inherited,
                        });
                    if !own && let Some(r) = tables.relative[fragment.index()].as_mut() {
                        r.top = style::values::computed::Inset::Auto;
                        r.bottom = style::values::computed::Inset::Auto;
                    }
                    tables.padding_box_inline[fragment.index()] =
                        content_inline + resolved.padding.inline_sum();

                    tables.edges[fragment.index()] = resolved;
                    tables.room[fragment.index()] = room;
                    tables.surrounded[fragment.index()] = among.or_else(|| {
                        relay.foresee(node, tables.padding_box_inline[fragment.index()])
                    });
                    tables.clear_sides[fragment.index()] =
                        clear_side(&style).filter(|_| !table_part);
                    tables.formatting_context_roots[fragment.index()] = table_part
                        // The margins of the root element do not collapse (§8.3.1).
                        || parent == icb
                        || table_plan.is_some()
                        || absolute
                        || (viewport_overflow != Some(node)
                            && establishes_formatting_context(&style))
                        || inline_block
                        || flex.is_item(node)
                        || grid_item.is_some()
                        || across
                        || columns.is_some()
                        || legend
                        || button
                        || is_html(arena, node, "fieldset");
                    let columned = tables.in_columns.get(parent.index()).copied() == Some(true);
                    // What is in one of its own is never cut.
                    tables.in_columns[fragment.index()] = columns.is_some()
                        || columned && !tables.formatting_context_roots[fragment.index()];
                    // A flex item's block size is the flex algorithm's to decide.
                    tables.outer_basis[fragment.index()] = basis;
                    if basis.is_none()
                        && depends_on_containing_height(&style)
                        && let Some(p) = tables.absolute[fragment.index()].as_mut()
                    {
                        p.late = Some(style.clone());
                    }
                    let inner = resolved.border.block_sum() + resolved.padding.block_sum();
                    let stated = relay.take(node).or_else(|| {
                        // Between `top` and `bottom` of something as tall as is known.
                        tables.absolute[fragment.index()]
                            .as_ref()
                            .filter(|p| p.height_auto && replaced_size.is_none())
                            .and_then(|p| {
                                let bounds = block_bounds(&style, basis, inner);
                                p.between(basis?, resolved.margin.block_sum() + inner, bounds)
                            })
                            .map(|height| Stated {
                                height,
                                definite: true,
                            })
                    });
                    tables.again[fragment.index()] = stated.is_some();
                    let own_height = basis.is_none() && depends_on_containing_height(&style);
                    if own_height && let Some(around) = tree.get(parent).and_then(|f| f.node) {
                        relay.mind(around);
                    }
                    if let Some(p) = &tables.absolute[fragment.index()]
                        && basis.is_none()
                        && within.is_none()
                        && (own_height || p.stretches())
                    {
                        if let Some(around) = tree.get(containing_block).and_then(|f| f.node) {
                            relay.mind(around);
                        }
                        let entry = Waiting {
                            fragment,
                            node,
                            parent,
                            slot,
                            blocks,
                        };
                        if let Some(list) = tables.waiting.get_mut(containing_block.index()) {
                            tables.waited.insert(fragment, containing_block);
                            // One that was laid out again is there instead of itself.
                            list.retain(|w| w.node != node);
                            list.push(entry);
                        }
                    }
                    let entry = Waiting {
                        fragment,
                        node,
                        parent,
                        slot,
                        blocks,
                    };
                    let own_place = (area.is_some() && containing_block == parent)
                        || arena.raised(node).is_some();
                    if let Some(p) = &tables.absolute[fragment.index()]
                        && p.inline_start.is_none()
                        && p.inline_end.is_none()
                        && !own_place
                        && !sized_elsewhere
                        && replaced_size.is_none()
                        && shaped.is_none()
                        && definite_inline_size(&style, Some(containing), Au(0)).is_none()
                    {
                        tables.waited.insert(fragment, containing_block);
                        tables.asides.insert(node, entry);
                    }
                    if within.is_some() {
                        tables.waited.insert(fragment, containing_block);
                        let list = tables.within.entry(containing_block).or_default();
                        list.retain(|w| w.node != node);
                        list.push(entry);
                    }
                    if let Some(s) = stated {
                        tables.specified_block_sizes[fragment.index()] = Some(s.height);
                        tables.percent_basis[fragment.index()] = s.definite.then_some(s.height);
                    } else if flex.is_item(node) {
                        // At least as tall as its shape makes it.
                        let least =
                            crate::shape::height_for(&style, basis, content_inline, &resolved);
                        if let Some(min) = least.filter(|_| replaced_size.is_none()) {
                            tables.percent_basis[fragment.index()] = Some(min);
                            if grows(&style) {
                                tables.block_bounds[fragment.index()] = Bounds { min, max: None };
                            } else {
                                tables.specified_block_sizes[fragment.index()] = Some(min);
                            }
                        } else if px_css::paint::sized_as_empty(&style).1 {
                            tables.specified_block_sizes[fragment.index()] = Some(Au(0));
                        }
                    } else if !sized_elsewhere || forced.is_some_and(|f| f.honour_height) {
                        let own = resolve_block_size(&style, basis, inner);
                        let shaped = own.is_none().then(|| {
                            crate::shape::height_for(&style, basis, content_inline, &resolved)
                        });
                        let mut bounds = block_bounds(&style, basis, inner);
                        let mut specified = own.or(shaped.flatten());
                        let known = specified.map(|h| bounds.clamp(h));
                        tables.percent_basis[fragment.index()] = known;
                        if known.is_none() && px_css::paint::sized_as_empty(&style).1 {
                            specified = Some(Au(0));
                        }
                        // What is in a box with a shape makes it taller, unless it scrolls
                        // (css-sizing-4, section 5.3).
                        if let Some(h) = known.filter(|_| own.is_none() && grows(&style)) {
                            bounds.min = h;
                            specified = None;
                        }
                        // One that scrolls and is a share of its cell does not make that
                        // taller (css-tables-3, section 3.9.1).
                        let shared = || {
                            let share = resolve_block_size(&style, Some(Au(0)), Au(0));
                            basis.is_none()
                                && share.is_some()
                                && tstate.is_in_table(parent)
                                && style.clone_overflow_y().is_scrollable()
                        };
                        let specified = specified.or_else(|| shared().then_some(Au(0)));
                        tables.specified_block_sizes[fragment.index()] = specified;
                        tables.block_bounds[fragment.index()] = bounds;
                    }
                    if let Some((_, h)) = replaced_size
                        && stated.is_none()
                    {
                        // Already within min/max-height.
                        tables.specified_block_sizes[fragment.index()] = Some(h);
                        tables.block_bounds[fragment.index()] = Bounds::NONE;
                    }
                    if let Some(reserved) = tables
                        .pending
                        .get_mut(parent.index())
                        .and_then(|kids| kids.get_mut(slot))
                    {
                        *reserved = Some(fragment);
                    }
                    if within.is_some() && fits.is_none() {
                        // It only has its place for now.
                        continue;
                    }

                    // The table that is made up around a lone cell is entered in its name.
                    let own = tree.get(fragment).is_some_and(|f| f.node == Some(node));
                    if own && (keep || past.is_some()) {
                        let around = |f: FragmentId| {
                            let i = f.index();
                            let wide = tables.padding_box_inline.get(i).copied();
                            let tall = tables.percent_basis.get(i).copied().flatten();
                            let padding = tables.edges.get(i).map(|e| e.padding.block_sum());
                            let tall = tall.map(|h| h + padding.unwrap_or(Au(0)));
                            (wide.unwrap_or(Au(0)), tall)
                        };
                        let entry = Entry {
                            containing,
                            content_inline,
                            inline: tree.get(fragment).map_or(Au(0), |f| f.size.inline),
                            basis,
                            percent_basis: tables.percent_basis[fragment.index()],
                            specified: tables.specified_block_sizes[fragment.index()],
                            again: tables.again[fragment.index()],
                            bounds: tables.block_bounds[fragment.index()],
                            edges: tables.edges[fragment.index()],
                            root: tables.formatting_context_roots[fragment.index()],
                            columned,
                            item: flex.is_item(node),
                            clamp: clamp_of(dom, arena, node, &style),
                            around: [
                                fits.map_or_else(
                                    || around(blocks.absolute),
                                    |(wide, tall)| (wide, Some(tall)),
                                ),
                                around(blocks.fixed),
                            ],
                            areas: [blocks.absolute, blocks.fixed]
                                .map(|b| areas.get(&b.index()).map_or(0, grid::Areas::mark)),
                        };
                        if keep {
                            made.enter(fragment, entry);
                        }
                        let stays = past.as_mut().filter(|_| !fresh).is_some_and(|p| {
                            p.graft(
                                &mut tree,
                                &mut tables,
                                &mut made,
                                &mut centred,
                                &mut relay,
                                node,
                                fragment,
                                &entry,
                                (blocks, icb),
                            )
                        });
                        if stays {
                            if keep {
                                made.exit(&tree, fragment);
                            }
                            continue;
                        }
                        if keep {
                            stack.push(Step::Done { fragment });
                        }
                    }

                    if let Some(p) = table_plan {
                        tstate.register(fragment, p.table);
                    }
                    // Popped in the reverse order: `Children` schedules the
                    // subtree, and `Exit` runs once all of it has.
                    if is_positioned(&style) || px_css::paint::contains_fixed(&style) {
                        stack.push(Step::Settle { fragment });
                    }
                    stack.push(Step::Exit { fragment });
                    stack.push(Step::Children {
                        fragment,
                        node,
                        // §10.1: a positioned box is the containing block for the
                        // absolutely positioned content inside it. `relative` counts
                        // -- which is the whole of why anyone writes
                        // `position: relative` with no offsets.
                        blocks: {
                            let all = px_css::paint::contains_fixed(&style);
                            let own = |yes, outer| if yes { fragment } else { outer };
                            Blocks {
                                absolute: own(all || is_positioned(&style), blocks.absolute),
                                fixed: own(all, blocks.fixed),
                            }
                        },
                    });
                }

                Step::Children {
                    fragment,
                    node,
                    blocks,
                } => {
                    if tstate.is_table(fragment) {
                        tables.grow_to(fragment.index());
                        tables.blocks[fragment.index()] = Some(blocks);
                        let jobs = tstate.schedule(&mut tree, fragment);
                        rows_contain(dom, &mut tables, &tstate, &mut boxes, fragment, blocks);
                        for job in jobs {
                            match job {
                                crate::table::Sched::Real {
                                    node: child,
                                    parent,
                                    slot,
                                } => {
                                    tables.grow_to(parent.index());
                                    if let Some(kids) = tables.pending.get_mut(parent.index())
                                        && kids.len() <= slot
                                    {
                                        kids.resize(slot + 1, None);
                                    }
                                    stack.push(Step::Enter {
                                        node: child,
                                        parent,
                                        slot,
                                        blocks: tables.blocks_in(parent, blocks),
                                    });
                                }
                                crate::table::Sched::Anon {
                                    fragment: cell,
                                    parent,
                                    container,
                                    nodes,
                                    width,
                                } => {
                                    tables.grow_to(cell.index());
                                    tables.inline_sizes[cell.index()] = width;
                                    tables.padding_box_inline[cell.index()] = width;
                                    tables.formatting_context_roots[cell.index()] = true;
                                    anon_items.insert(
                                        cell.index(),
                                        partition_nodes(dom, arena, container, nodes),
                                    );
                                    stack.push(Step::Exit { fragment: cell });
                                    stack.push(Step::Children {
                                        fragment: cell,
                                        node: container,
                                        blocks: tables.blocks_in(parent, blocks),
                                    });
                                }
                            }
                        }
                        continue;
                    }
                    let anon_content = anon_items.remove(&fragment.index());
                    let style = computed_style(dom, node);
                    let is_grid = anon_content.is_none()
                        && style.as_ref().is_some_and(|s| grid::is_grid_container(s));
                    let flex_items = if anon_content.is_some() {
                        None
                    } else {
                        flex.begin(
                            dom,
                            arena,
                            fragment,
                            node,
                            tables
                                .inline_sizes
                                .get(fragment.index())
                                .copied()
                                .unwrap_or(Au(0)),
                            tables.outer_basis.get(fragment.index()).copied().flatten(),
                            tables
                                .again
                                .get(fragment.index())
                                .is_some_and(|a| *a)
                                .then(|| tables.specified_block_sizes.get(fragment.index()))
                                .flatten()
                                .copied()
                                .flatten(),
                            // How tall its shape makes it, and at least makes it.
                            style
                                .as_ref()
                                .filter(|s| crate::shape::has_one(s))
                                .and_then(|_| {
                                    let i = fragment.index();
                                    let least = tables.block_bounds.get(i)?.min;
                                    Some((*tables.percent_basis.get(i)?, least))
                                })
                                .unwrap_or_default(),
                            &|| {
                                let mut inside = crate::pass::content(node)
                                    .unwrap_or_else(|| partition_content(dom, arena, node));
                                if let Some(legend) = legend_in(arena, node, &inside) {
                                    inside.retain(
                                        |i| !matches!(i, Content::Block(n) if *n == legend),
                                    );
                                }
                                inside
                            },
                            &mut relay,
                        )
                    };
                    let is_flex = flex_items.is_some();
                    let mut items = flex_items.unwrap_or_else(|| {
                        anon_content
                            .or_else(|| crate::pass::content(node))
                            .unwrap_or_else(|| partition_content(dom, arena, node))
                    });
                    let legend = ((is_flex || is_grid) && is_html(arena, node, "fieldset"))
                        .then(|| {
                            let inside = crate::pass::content(node)
                                .unwrap_or_else(|| partition_content(dom, arena, node));
                            legend_in(arena, node, &inside)
                        })
                        .flatten();
                    if let Some(legend) = legend.filter(|_| is_grid) {
                        items.retain(|i| !matches!(i, Content::Block(n) if *n == legend));
                    }
                    // Only *in-flow* block-level content forces anonymous boxes
                    // (§9.2.1.1); a float is block-level and does not. Text in a
                    // flex or grid container is always wrapped: it is an anonymous
                    // item (css-flexbox-1 section 4, css-grid-1 section 6).
                    let has_block =
                        is_flex || is_grid || items.iter().any(|i| matches!(i, Content::Block(_)));
                    let available = tables
                        .inline_sizes
                        .get(fragment.index())
                        .copied()
                        .unwrap_or(Au(0));
                    // An anonymous box inherits from its enclosing non-anonymous
                    // box (§9.2.1.1), and the container's own style is what the
                    // inline content is measured with in either branch below.
                    // Flattening through inline elements loses their fonts, which
                    // is a limitation of `crate::text`'s single-metric stub rather
                    // than of this partition.
                    //
                    // The document node has no computed style and is the
                    // container the ICB partitions; reaching it means the markup
                    // put text outside `<html>`, which the tree builder normally
                    // moves in. It gets the initial text style.
                    let text_style = style
                        .as_ref()
                        .map_or_else(crate::text::TextStyle::initial, |s| {
                            crate::text::TextStyle::of(s)
                        });

                    // A slot per content item, always -- floats included, and
                    // whether or not anonymous boxes are generated. `Exit` walks
                    // the slots in order, so this is what keeps a float placed
                    // before the text that flows past it and after the text that
                    // does not.
                    tables.grow_to(fragment.index());
                    tables.pending[fragment.index()] = vec![None; items.len()];
                    tables.blocks[fragment.index()] = Some(blocks);

                    if let Some(s) = style.as_ref().filter(|_| is_grid) {
                        let bounds = tables.block_bounds[fragment.index()];
                        let specified = tables.specified_block_sizes[fragment.index()];
                        let held = |inset: &style::values::computed::Inset| {
                            !matches!(inset, style::values::computed::Inset::Auto)
                        };
                        let between = held(&s.clone_left()) && held(&s.clone_right());
                        let shrink = (is_inline_grid(s)
                            || float_side(s).is_some()
                            || is_absolutely_positioned(s) && !between)
                            && definite_inline_size(s, Some(available), Au(0)).is_none();
                        let inside = |n| partition_content(dom, arena, n);
                        let inputs = grid::Inputs {
                            dom,
                            style: s,
                            lines: relay.lines(node),
                            inside: &inside,
                            content_inline: Some(available),
                            inline_definite: !shrink,
                            definite_block: specified.map(|h| bounds.clamp(h)),
                            min_block: bounds.min,
                            max_block: bounds.max,
                            text: text_style,
                        };
                        let container = grid::Container::begin(&inputs, &items, &mut |n| {
                            intrinsic_inline_size(dom, arena, n)
                        });
                        for (slot, lines) in container.lines() {
                            if let Some(Content::Block(n)) = items.get(slot) {
                                relay.lend(*n, lines);
                            }
                        }
                        let known = container.known(&items, node, &relay);
                        if !known.is_empty() {
                            let mut sized = container.clone();
                            for placed in sized.finish(&known, (Au(0), Au(0))).placed {
                                if let Some(Content::Block(n)) = items.get(placed.slot) {
                                    relay.state(*n, placed.stated);
                                    if let Some(rows) = placed.rows {
                                        relay.lend_rows(*n, rows);
                                    }
                                }
                            }
                        }
                        if blocks.absolute == fragment || blocks.fixed == fragment {
                            let padding = tables.edges[fragment.index()].padding;
                            let padding = (padding.inline_start, padding.inline_end);
                            areas.insert(fragment.index(), grid::Areas::of(&container, padding));
                        }
                        grids.insert(fragment.index(), container);
                    }
                    if let Some(legend) = legend {
                        legends.insert(fragment.index(), items.len());
                        items.push(Content::Block(legend));
                        tables.pending[fragment.index()].push(None);
                    }

                    // `text-indent` belongs to the first formatted line of the
                    // container: runs after an in-flow block child get none.
                    let first_block = items
                        .iter()
                        .position(|i| matches!(i, Content::Block(_)))
                        .unwrap_or(usize::MAX);
                    // In a flex box or a grid each run is a box of its own, that has it too.
                    let boxes = style.as_ref().is_some_and(|s| {
                        crate::flex::is_flex_container(s) || grid::is_grid_container(s)
                    });
                    let indent_of = |slot: usize| {
                        let hanging_or_none =
                            style.as_ref().is_none_or(|s| s.clone_text_indent().hanging);
                        match style.as_ref() {
                            Some(s) if (boxes || slot < first_block) && !hanging_or_none => {
                                s.clone_text_indent().length.to_used_value(available)
                            }
                            _ => Au(0),
                        }
                    };

                    let clamp = style.as_ref().filter(|_| !has_block);
                    let clamp = clamp.and_then(|s| clamp_of(dom, arena, node, s));
                    for (slot, item) in items.into_iter().enumerate() {
                        match item {
                            Content::Block(child)
                            | Content::Float(child)
                            | Content::InlineBlock(child) => {
                                stack.push(Step::Enter {
                                    node: child,
                                    parent: fragment,
                                    slot,
                                    blocks,
                                });
                            }
                            Content::Absolute(child) => {
                                // Kept in its parent's slot sequence rather than
                                // hoisted to its containing block, because the slot
                                // is where its **static position** is -- where the
                                // box would have been in normal flow, which is what
                                // §10.3.7 uses when `left` and `right` are both
                                // `auto`. Hoisting lost it, and losing it cost
                                // three reftest pairs that had been matching.
                                //
                                // The containing block is carried alongside instead
                                // and applied by `place_absolute` once the whole
                                // tree has coordinates.
                                stack.push(Step::Enter {
                                    node: child,
                                    parent: fragment,
                                    slot,
                                    blocks,
                                });
                            }
                            Content::InlineRun(run) if !has_block => {
                                // §9.2.1.1: inline content with no in-flow
                                // block-level sibling is not wrapped. The lines
                                // hang directly off this container, and the slot
                                // stays empty -- `PendingRun::slot` is what tells
                                // `Exit` where in the sequence to build them.
                                tables.inline_runs[fragment.index()] = Some(Arc::new(PendingRun {
                                    run,
                                    style: text_style,
                                    node: Some(node),
                                    indent: indent_of(slot),
                                    mark: style.as_deref().and_then(overflow_mark),
                                    clamp,
                                    slot,
                                }));
                            }
                            Content::InlineRun(run) => {
                                let anonymous = tree.push(Fragment::new(
                                    FragmentKind::AnonymousBlock,
                                    LogicalSize::new(available, Au(0)),
                                ));
                                tables.grow_to(anonymous.index());
                                tables.inline_sizes[anonymous.index()] = available;
                                if let Some(reserved) = tables
                                    .pending
                                    .get_mut(fragment.index())
                                    .and_then(|kids| kids.get_mut(slot))
                                {
                                    *reserved = Some(anonymous);
                                }
                                tables.inline_runs[anonymous.index()] =
                                    Some(Arc::new(PendingRun {
                                        run,
                                        style: text_style,
                                        node: Some(node),
                                        indent: indent_of(slot),
                                        mark: style.as_deref().and_then(overflow_mark),
                                        clamp: None,
                                        slot,
                                    }));
                                // No `Children` step, because an anonymous block
                                // has no children beyond that run -- and no `Exit`
                                // either. Its container lays the run out when the
                                // slot comes round, because that is the only point
                                // at which the floats the lines must avoid have
                                // been placed.
                            }
                        }
                    }
                }

                Step::Settle { fragment } => {
                    // Kept, for when this is done again among other floats.
                    let waiting = tables
                        .waiting
                        .get(fragment.index())
                        .cloned()
                        .unwrap_or_default();
                    let around = tables.edges.get(fragment.index()).copied();
                    let padding_block = tree.get(fragment).map_or(Au(0), |f| f.size.block)
                        - around.map_or(Au(0), |e| e.border.block_sum());
                    for w in waiting {
                        let (Some(style), Some(edges), Some(placement)) = (
                            computed_style(dom, w.node),
                            tables.edges.get(w.fragment.index()),
                            tables
                                .absolute
                                .get(w.fragment.index())
                                .and_then(Option::as_ref),
                        ) else {
                            continue;
                        };
                        let inner = edges.block_surround();
                        let bounds = block_bounds(&style, Some(padding_block), inner);
                        let height = resolve_block_size(&style, Some(padding_block), inner)
                            .map(|h| bounds.clamp(h))
                            .or_else(|| {
                                placement.between(
                                    padding_block,
                                    edges.margin.block_sum() + inner,
                                    bounds,
                                )
                            });
                        let had = tree
                            .get(w.fragment)
                            .and_then(|f| had(&tables, w.fragment, f.size.block));
                        let (Some(height), Some(had)) = (height, had) else {
                            continue;
                        };
                        let stated = Stated {
                            height,
                            definite: true,
                        };
                        if relay.needed(w.node, &style, had, stated) {
                            relay.state(w.node, stated);
                            if let Some(room) = placement.confined {
                                relay.confine(w.node, room);
                            }
                            again(&mut stack, &w);
                        }
                    }
                }

                Step::Fit { fragment } => {
                    within::fit(
                        dom,
                        arena,
                        &tree,
                        &mut tables,
                        &mut relay,
                        &mut stack,
                        fragment,
                    );
                }

                Step::Done { fragment } => {
                    made.exit(&tree, fragment);
                }

                Step::Swap { parent, slot, old } => {
                    let new = tables
                        .pending
                        .get(parent.index())
                        .and_then(|kids| kids.get(slot).copied().flatten());
                    let (Some(new), Some(was)) = (new, tree.get(old).copied()) else {
                        continue;
                    };
                    if let Some(f) = tree.get_mut(new) {
                        f.inline_offset = was.inline_offset;
                        f.block_offset = was.block_offset;
                    }
                    if let Some(Some(p)) = tables.absolute.get(old.index()) {
                        let rests = p.rests;
                        tables.rest(new, rests);
                    }
                    let kids: Vec<FragmentId> = tree
                        .children(parent)
                        .iter()
                        .map(|k| if *k == old { new } else { *k })
                        .collect();
                    tree.set_children(parent, &kids);
                }

                Step::Exit { fragment } => {
                    if tables.within.contains_key(&fragment) {
                        stack.push(Step::Fit { fragment });
                    }
                    let minds = |f: FragmentId, node: NodeId, (had, height): (Au, Au)| {
                        let had = self::had(&tables, f, had);
                        let stated = Stated {
                            height,
                            definite: true,
                        };
                        let style = computed_style(dom, node);
                        style.zip(had).is_some_and(|(style, had)| {
                            !had.again && relay.needed(node, &style, had, stated)
                        })
                    };
                    let away = |f| tables.is_away(f);
                    let finished = tstate.finish(&mut tree, fragment, &away, &minds);
                    if let crate::table::Finished::Again(again) = finished {
                        let blocks = tables.blocks.get(fragment.index()).copied().flatten();
                        let Some(blocks) = blocks else { continue };
                        stack.push(Step::Exit { fragment });
                        for cell in again {
                            relay.state(
                                cell.node,
                                Stated {
                                    height: cell.height,
                                    definite: true,
                                },
                            );
                            stack.push(Step::Enter {
                                node: cell.node,
                                parent: cell.parent,
                                slot: cell.slot,
                                blocks: tables.blocks_in(cell.parent, blocks),
                            });
                        }
                        continue;
                    }
                    if matches!(finished, crate::table::Finished::Done) {
                        let rows = tables.settles.get(&fragment).into_iter().flatten();
                        stack.extend(rows.map(|r| Step::Settle { fragment: *r }));
                        if let Some(slot) = tables.collapsed_margins.get_mut(fragment.index()) {
                            let m = tables
                                .edges
                                .get(fragment.index())
                                .map_or(LogicalEdges::ZERO, |e| e.margin);
                            *slot = (m.block_start, m.block_end);
                        }
                        continue;
                    }
                    if flex.is_container(fragment) {
                        let slots = tables
                            .pending
                            .get(fragment.index())
                            .cloned()
                            .unwrap_or_default();
                        // Anonymous items hold text; lay it out at the width the
                        // flex algorithm gave the item.
                        for (slot, kid) in slots.iter().enumerate() {
                            let Some(kid) = *kid else { continue };
                            let Some(run) = tables.anonymous_run(&tree, kid) else {
                                continue;
                            };
                            let width = flex.anonymous_width(fragment, slot).unwrap_or(Au(0));
                            let mut wrapped = Vec::new();
                            let height = place_run(
                                &mut tree,
                                &mut wrapped,
                                &run,
                                &crate::float::FloatContext::new(),
                                width,
                                Au(0),
                                Au(0),
                                Au(0),
                                &tables,
                                &std::collections::BTreeMap::new(),
                            );
                            tree.set_children(kid, &wrapped);
                            if let Some(anonymous) = tree.get_mut(kid) {
                                anonymous.size.block = height;
                                anonymous.size.inline = width;
                            }
                        }
                        let edges = tables
                            .edges
                            .get(fragment.index())
                            .copied()
                            .unwrap_or(Edges::ZERO);
                        let origin = (
                            edges.border.inline_start + edges.padding.inline_start,
                            edges.border.block_start + edges.padding.block_start,
                        );
                        let finished = flex.finish(
                            &mut tree,
                            fragment,
                            &slots,
                            origin,
                            &mut relay,
                            &|f, height| had(&tables, f, height),
                            &|n| computed_style(dom, n),
                            &|tree, f| first_baseline(tree, &tables, f),
                        );
                        if let Some(crate::flex::Finished::Again(again)) = &finished {
                            lay_again(&mut stack, &tables, fragment, again);
                            continue;
                        }
                        if let Some(crate::flex::Finished::Done(done)) = finished {
                            for (id, stated) in done.told {
                                tables.know(id, stated);
                            }
                            for (id, rests) in done.away {
                                tables.rest(id, rests);
                            }
                            if let Some(slot) = tables.self_collapsing.get_mut(fragment.index()) {
                                *slot = false;
                            }
                            // A flex container does not collapse with its items.
                            if let Some(slot) = tables.collapsed_margins.get_mut(fragment.index()) {
                                *slot = (edges.margin.block_start, edges.margin.block_end);
                            }
                            if let Some(slot) = tables.by_content.get_mut(fragment.index()) {
                                *slot = done.content.map(|h| h + edges.block_surround());
                            }
                            tree.set_children(fragment, &done.kids);
                            if let Some(f) = tree.get_mut(fragment) {
                                let style = f.node.and_then(|n| computed_style(dom, n));
                                let told = tables.again.get(fragment.index()).copied();
                                let own = done.content.filter(|_| told != Some(true));
                                let height = own.map_or(done.height, |own| {
                                    let bounds = Bounds::NONE.with_heights(style.as_deref(), own);
                                    bounds.clamp(done.height)
                                });
                                f.size.block = height + edges.block_surround();
                                let cut = style.is_some_and(|s| !shows_outside(&s));
                                f.baseline = if cut {
                                    done.first.max(Au(0)).min(f.size.block)
                                } else {
                                    done.first
                                };
                            }
                            if let Some(slot) = legends.get(&fragment.index()) {
                                stand_legend(&mut tree, &mut tables, fragment, *slot);
                            }
                        }
                        continue;
                    }
                    if let Some(container) = grids.remove(&fragment.index()) {
                        let mut run = container.clone();
                        let legend = legends.get(&fragment.index()).copied();
                        let again = exit_grid(
                            &mut tree,
                            &mut tables,
                            (fragment, legend),
                            &mut run,
                            &mut relay,
                            &|n| computed_style(dom, n),
                        );
                        if let Some(slot) = legend.filter(|_| again.is_empty()) {
                            stand_legend(&mut tree, &mut tables, fragment, slot);
                        }
                        if !again.is_empty() {
                            grids.insert(fragment.index(), container);
                            lay_again(&mut stack, &tables, fragment, &again);
                        }
                        continue;
                    }
                    // The content slots reserved when this container was
                    // partitioned, walked in document order. Three things happen
                    // in this loop and the order between them is the whole point:
                    // floats are placed, inline runs are broken into lines around
                    // the floats already placed, and in-flow boxes are stacked.
                    let slots = tables
                        .pending
                        .get(fragment.index())
                        .cloned()
                        .unwrap_or_default();

                    // Inline-blocks of this container, by element, for the lines that
                    // place them.
                    let lookup = atomic_lookup(&tree, &tables, &slots);

                    let available = tables
                        .inline_sizes
                        .get(fragment.index())
                        .copied()
                        .unwrap_or(Au(0));
                    let surround = tables
                        .edges
                        .get(fragment.index())
                        .map_or(Au(0), Edges::block_surround);
                    // The content-box origin, relative to this box's own *border*
                    // box. Its margin is deliberately not included: a margin is
                    // outside the border box, and this box's own offset already
                    // accounts for it. Adding it here counted it twice, which is
                    // what a review found -- a child of a 30px-margin parent
                    // inside an 8px-margin body came out at 35px, which is neither
                    // absolute (43) nor parent-relative (5).
                    let content_inline_start = tables
                        .edges
                        .get(fragment.index())
                        .map_or(Au(0), |e| e.border.inline_start + e.padding.inline_start);
                    // The block axis needs the same origin and once did not have
                    // it at all: children were placed at the border-box top,
                    // inside this box's own top padding, while the inline axis did
                    // include padding. The two axes disagreed.
                    let content_block_start = tables
                        .edges
                        .get(fragment.index())
                        .map_or(Au(0), |e| e.border.block_start + e.padding.block_start);

                    // The floats this container has to do with, in its content box's
                    // coordinates: those of the boxes around it, and then its own.
                    // Where it waited for one of its boxes it goes on from there.
                    let halt = halted.remove(&fragment.index());
                    let mut own_run = tables
                        .inline_runs
                        .get(fragment.index())
                        .cloned()
                        .flatten()
                        .filter(|run| halt.as_ref().is_none_or(|h| run.slot > h.place.slot));
                    let (mut floats, mut kids, mut times) = (FloatContext::new(), Vec::new(), 0);
                    let mut trial = None;
                    let mut start = beside::Place {
                        slot: 0,
                        cursor: Au(0),
                        pending_margin: Au(0),
                        first_in_flow: true,
                        hoisted_top: Au(0),
                        cleared: false,
                    };
                    if let Some(h) = halt {
                        (start, floats, kids, times) = (h.place, h.floats, h.kids, h.times);
                        trial = h.trial;
                    } else if let Some(Some(around)) = tables.surrounded.get(fragment.index()) {
                        floats.clone_from(around);
                    }
                    let mut cursor = start.cursor;
                    // The margin left over from the previous sibling's bottom
                    // edge, waiting to collapse with the next one's top.
                    let mut pending_margin = start.pending_margin;
                    let mut first_in_flow = start.first_in_flow;

                    // §8.3.1: whether this box's own margins are adjoining to its
                    // children's. Two margins are adjoining when nothing separates
                    // them, and border or padding is what separates them -- one
                    // pixel of either on this edge and the child's margin stays
                    // inside. A box that establishes a formatting context does not
                    // collapse with its children at all (§8.3.1, and it is half of
                    // what `display: flow-root` is for), and a stated `height`
                    // stops the bottom margin collapsing out because the box's
                    // size no longer follows its content.
                    let own_edges = tables.edges.get(fragment.index()).copied();
                    let is_context_root = tables
                        .formatting_context_roots
                        .get(fragment.index())
                        .copied()
                        .unwrap_or(false);
                    let top_adjoining = !is_context_root
                        && own_edges.is_some_and(|e| {
                            e.border.block_start == Au(0) && e.padding.block_start == Au(0)
                        });
                    // CSS 2.2 §8.3.1, quoted because the `min-height` half of it
                    // is easy to over-apply:
                    //
                    // > The bottom margin of an in-flow block box with a 'height'
                    // > of 'auto' collapses with its last in-flow block-level
                    // > child's bottom margin, if: the box has no bottom padding,
                    // > and the box has no bottom border, and the child's bottom
                    // > margin neither collapses with a top margin that has
                    // > clearance, nor (if the box's min-height is non-zero) with
                    // > the box's top margin.
                    //
                    // So a non-zero `min-height` does *not* on its own stop the
                    // bottom margin collapsing out. It stops it only when the
                    // child's bottom margin would also reach this box's top margin
                    // -- when the content collapses straight through -- and that
                    // is not known until the children have been stacked. The two
                    // conditions that are knowable now are here; the rest is below.
                    let bottom_adjoining = !is_context_root
                        && tables
                            .specified_block_sizes
                            .get(fragment.index())
                            .copied()
                            .flatten()
                            .is_none()
                        && own_edges.is_some_and(|e| {
                            e.border.block_end == Au(0) && e.padding.block_end == Au(0)
                        });

                    let bounds = tables
                        .block_bounds
                        .get(fragment.index())
                        .copied()
                        .unwrap_or(Bounds::NONE);

                    // The child margins hoisted out of this box and into its own.
                    let mut hoisted_top = start.hoisted_top;
                    // Whether the margin that is waiting is one of an empty box that
                    // was moved down past floats.
                    let mut cleared = start.cleared;

                    for slot in start.slot..=slots.len() {
                        if slot != start.slot {
                            (times, trial) = (0, None);
                        }
                        // This container's own inline content, at its position in
                        // the sequence rather than always first -- so a float
                        // before the text narrows it and a float after it does
                        // not. The `..=` above is what lets a run that comes after
                        // every other item still be reached.
                        if let Some(run) = own_run.take_if(|run| run.slot == slot) {
                            let height = place_run(
                                &mut tree,
                                &mut kids,
                                &run,
                                &floats,
                                available,
                                cursor,
                                content_inline_start,
                                content_block_start,
                                &tables,
                                &lookup,
                            );
                            cursor += height;
                        }

                        let Some(Some(kid)) = slots.get(slot).copied() else {
                            continue;
                        };

                        // An inline-block is placed by the line of the run it
                        // sits in, not stacked by its container.
                        if tables.atomic.get(kid.index()).copied().flatten().is_some() {
                            continue;
                        }

                        // An absolutely positioned box takes no part in this
                        // pass (§9.6): it does not move the cursor, does not
                        // collapse a margin and does not shorten a line. It is
                        // *placed* here all the same, at the cursor, because that
                        // is its static position -- the place it would have gone
                        // had it stayed in flow. `place_absolute` overrides that
                        // later for whichever axes state an inset.
                        if tables
                            .absolute
                            .get(kid.index())
                            .is_some_and(Option::is_some)
                        {
                            let kid_margin = tables
                                .edges
                                .get(kid.index())
                                .map_or(LogicalEdges::ZERO, |e| e.margin);
                            // The static position is where the box would have been
                            // as `position: static`, so the margin waiting from the
                            // previous sibling is part of it -- it would have
                            // collapsed with this box's own top margin and pushed
                            // it down. Reading `cursor` alone leaves the box one
                            // collapsed margin too high, which is how this was
                            // found: a reference put its square at 51 and the test
                            // put it at 35, the difference being a paragraph's
                            // 16px bottom margin.
                            //
                            // That is where a block goes that has no text before it.
                            // `asides` moves the others.
                            let static_block = if first_in_flow {
                                cursor + kid_margin.block_start
                            } else {
                                cursor + collapse(pending_margin, kid_margin.block_start)
                            };
                            if let Some(kid_fragment) = tree.get_mut(kid) {
                                kid_fragment.inline_offset =
                                    content_inline_start + kid_margin.inline_start;
                                kid_fragment.block_offset = content_block_start + static_block;
                                let style = |n: NodeId| computed_style(dom, n);
                                let of = kid_fragment.node.and_then(style);
                                let own = tree.get(fragment).and_then(|f| f.node);
                                if let Some((own, of)) = own.and_then(style).zip(of) {
                                    let on_line = was_inline(&of);
                                    let (more, rest) = unplaced(&own, on_line, available);
                                    if let Some(f) = tree.get_mut(kid) {
                                        f.inline_offset += more;
                                    }
                                    tables.rest(kid, [rest, Rest::default()]);
                                }
                            }
                            kids.push(kid);
                            continue;
                        }

                        // A float is out of flow: it is positioned by the float
                        // context and does not move the cursor, so the in-flow
                        // content after it sits where it would have been anyway
                        // and only the *lines* flow around it (§9.5).
                        if let Some(side) = tables.float_sides.get(kid.index()).copied().flatten() {
                            let margin = tables
                                .edges
                                .get(kid.index())
                                .map_or(LogicalEdges::ZERO, |e| e.margin);
                            let border_box = tree.get(kid).map_or(LogicalSize::ZERO, |f| f.size);
                            let margin_box = LogicalSize::new(
                                border_box.inline + margin.inline_sum(),
                                border_box.block + margin.block_sum(),
                            );
                            // §9.5.2: `clear` on a float raises the floor the
                            // placement search starts from, rather than moving the
                            // float afterwards -- the float still has to fit
                            // beside whatever is at the new position.
                            //
                            // The margin waiting from the previous sibling is above
                            // the float, as it is above a static position.
                            let here = if first_in_flow {
                                cursor
                            } else {
                                cursor + pending_margin
                            };
                            let floor = match tables.clear_sides.get(kid.index()).copied().flatten()
                            {
                                Some(clear) => here.max(floats.clearance(clear)),
                                None => here,
                            };
                            let placed = floats.place(side, margin_box, floor, available);
                            if let Some(float_fragment) = tree.get_mut(kid) {
                                float_fragment.inline_offset = content_inline_start
                                    + placed.inline_start
                                    + margin.inline_start;
                                float_fragment.block_offset =
                                    content_block_start + placed.block_start + margin.block_start;
                            }
                            kids.push(kid);
                            continue;
                        }

                        let place = beside::Place {
                            slot,
                            cursor,
                            pending_margin,
                            first_in_flow,
                            hoisted_top,
                            cleared,
                        };
                        let kid_node = tree.get(kid).and_then(|f| f.node);
                        // Whether floats are nothing to what is in it.
                        let guest = tables
                            .formatting_context_roots
                            .get(kid.index())
                            .copied()
                            .unwrap_or(false)
                            || kid_node.is_some_and(crate::replaced::is_replaced);

                        // An anonymous block box, whose run is laid out here
                        // rather than at a visit of its own -- this is the only
                        // point at which the floats its lines must avoid have
                        // been placed.
                        let anonymous = tables.anonymous_run(&tree, kid);
                        let is_anonymous = anonymous.is_some();
                        if let Some(run) = anonymous {
                            let above = if first_in_flow {
                                Au(0)
                            } else {
                                collapse(pending_margin, Au(0))
                            };
                            let floats = floats.seen_from(Au(0), cursor + above);
                            let mut wrapped = Vec::new();
                            let height = place_run(
                                &mut tree,
                                &mut wrapped,
                                &run,
                                &floats,
                                available,
                                Au(0),
                                Au(0),
                                Au(0),
                                &tables,
                                &lookup,
                            );
                            tree.set_children(kid, &wrapped);
                            if let Some(anonymous) = tree.get_mut(kid) {
                                anonymous.size.block = height;
                            }
                        }

                        let kid_margin = tables
                            .edges
                            .get(kid.index())
                            .map_or(LogicalEdges::ZERO, |e| e.margin);
                        // The child's *collapsed* margins, not the ones its style
                        // asked for: it may already have absorbed its own first
                        // and last child's.
                        let (kid_top, kid_bottom) = tables
                            .collapsed_margins
                            .get(kid.index())
                            .copied()
                            .unwrap_or((kid_margin.block_start, kid_margin.block_end));

                        // §8.3.1's third case. A self-collapsing box has its own
                        // two margins adjoining each other, so it contributes one
                        // margin rather than two and no height at all -- the
                        // collapse runs straight through it to the next sibling.
                        //
                        // Its top border edge goes where it would have been if the
                        // box had a non-zero bottom border, which the spec says in
                        // as many words: the margin *before* it still applies, and
                        // only the one after it is absorbed.
                        if tables
                            .self_collapsing
                            .get(kid.index())
                            .copied()
                            .unwrap_or(false)
                        {
                            let (position, carried) = if first_in_flow && top_adjoining {
                                // Adjoining this box's own top margin as well, so
                                // the whole thing leaves the box: nothing of it
                                // remains inside to push the next sibling down.
                                hoisted_top = collapse(kid_top, kid_bottom);
                                (Au(0), Au(0))
                            } else if first_in_flow {
                                (kid_top, collapse(kid_top, kid_bottom))
                            } else {
                                let before = collapse(pending_margin, kid_top);
                                (before, collapse(before, kid_bottom))
                            };
                            // §9.5.2 again, for the box every clearfix is made of: an
                            // empty one that clears stands below the floats, and holds
                            // its parent open to there. Its margin is no longer
                            // adjoining what came before it, only what comes after.
                            let clears = tables
                                .clear_sides
                                .get(kid.index())
                                .copied()
                                .flatten()
                                .map(|side| floats.clearance(side))
                                .filter(|line| *line > cursor + position);
                            let (position, carried) = match clears {
                                Some(line) => {
                                    cursor = line;
                                    hoisted_top = if first_in_flow && top_adjoining {
                                        Au(0)
                                    } else {
                                        hoisted_top
                                    };
                                    cleared = true;
                                    (Au(0), kid_bottom - kid_margin.block_start)
                                }
                                None => (position, carried),
                            };
                            first_in_flow = false;
                            if let Some(kid_fragment) = tree.get_mut(kid) {
                                kid_fragment.block_offset = content_block_start + cursor + position;
                                kid_fragment.inline_offset =
                                    content_inline_start + kid_margin.inline_start;
                            }
                            // It is nothing high, and what is in it may still float.
                            let at = (kid_margin.inline_start, cursor + position);
                            if let Some(now) = tables.other_floats(&floats, kid, at)
                                && times < beside::MOST
                                && let Some(node) = kid_node
                            {
                                halted.insert(
                                    fragment.index(),
                                    beside::Halt {
                                        place,
                                        floats,
                                        kids,
                                        times: times + 1,
                                        trial: None,
                                    },
                                );
                                stack.push(Step::Exit { fragment });
                                let style = computed_style(dom, node);
                                do_among(
                                    &mut stack,
                                    &mut tables,
                                    &mut relay,
                                    (fragment, slot),
                                    (kid, node),
                                    style.as_deref(),
                                    now,
                                    keep,
                                );
                                continue 'steps;
                            }
                            tables.hand_on(&mut floats, kid, at);
                            pending_margin = carried;
                            kids.push(kid);
                            continue;
                        }

                        // What a group of fields is called stands on the border of the
                        // group, and the rest begins under it.
                        if first_in_flow
                            && cursor == Au(0)
                            && let Some(e) = own_edges
                            && let Some(kid_fragment) = tree.get_mut(kid)
                            && kid_fragment.node.is_some_and(|n| is_legend(arena, n))
                        {
                            let line = e.border.block_start;
                            let own = kid_fragment.size.block;
                            kid_fragment.inline_offset =
                                content_inline_start + kid_margin.inline_start;
                            (kid_fragment.block_offset, cursor) =
                                on_the_line(own, &kid_margin, line);
                            first_in_flow = false;
                            kids.push(kid);
                            continue;
                        }

                        // Margin collapsing between siblings, per CSS 2.1 §8.3.1.
                        // Two adjoining vertical margins collapse into one whose
                        // size is the larger of the two -- or, when they have
                        // opposite signs, the sum of the most positive and the
                        // most negative.
                        if first_in_flow && top_adjoining {
                            // Adjoining to this box's own top margin, so it is not
                            // space *inside* this box at all: it is hoisted out,
                            // and the child sits flush against the content top.
                            // The combined margin is applied when this box is
                            // itself positioned, one visit further up.
                            hoisted_top = kid_top;
                        } else {
                            cursor += if first_in_flow {
                                kid_top
                            } else {
                                collapse(pending_margin, kid_top)
                            };
                        }
                        first_in_flow = false;

                        // §9.5.2: clearance is introduced *after* the margin, and
                        // pushes the box down rather than replacing where it was
                        // going. A box that is already below the floats it clears
                        // does not move at all, which is what the `max` says.
                        if let Some(clear) = tables.clear_sides.get(kid.index()).copied().flatten()
                        {
                            cursor = cursor.max(floats.clearance(clear));
                        }

                        let mut inline = kid_margin.inline_start;
                        let had_room = tables.room.get(kid.index()).copied().flatten();
                        if guest
                            && (!floats.is_empty() || had_room.is_some())
                            && let Some(node) = kid_node
                            && let Some(style) = computed_style(dom, node)
                        {
                            let is_table = crate::table::is_table(&style);
                            let auto =
                                matches!(style.clone_width(), style::values::computed::Size::Auto)
                                    && !crate::replaced::is_replaced(node)
                                    && !is_button(arena, node);
                            let own = resolve_edges(&style, available).margin;
                            let mut least =
                                || intrinsic_inline_size(dom, arena, node).min - own.inline_sum();
                            let wanted = beside::Guest {
                                size: tree.get(kid).map_or(LogicalSize::ZERO, |f| f.size),
                                margin: (own.inline_start, own.inline_end),
                                usual: inline,
                                auto: (
                                    style.clone_margin_left().is_auto(),
                                    style.clone_margin_right().is_auto(),
                                ),
                                room: had_room,
                                fills: auto && !is_table,
                                least: auto.then_some(&mut least),
                            };
                            match beside::stand(
                                &floats,
                                available,
                                trial.unwrap_or(beside::Trial::at(cursor)),
                                wanted,
                            ) {
                                beside::Stand::At(x, y) => (inline, cursor) = (x, y),
                                beside::Stand::Room(room, next)
                                    if times < beside::PLACES
                                        && entered < beside::entries(arena.len())
                                        && let Some(blocks) = tables
                                            .blocks
                                            .get(fragment.index())
                                            .copied()
                                            .flatten() =>
                                {
                                    relay.make_room(node, room, available);
                                    halted.insert(
                                        fragment.index(),
                                        beside::Halt {
                                            place,
                                            floats,
                                            kids,
                                            times: times + 1,
                                            trial: Some(next),
                                        },
                                    );
                                    stack.push(Step::Exit { fragment });
                                    stack.push(Step::Enter {
                                        node,
                                        parent: fragment,
                                        slot,
                                        blocks,
                                    });
                                    continue 'steps;
                                }
                                beside::Stand::Room(..) => {}
                            }
                        }
                        let at = (inline, cursor);
                        if !guest
                            && !is_anonymous
                            && let Some(now) = tables.other_floats(&floats, kid, at)
                            && times < beside::MOST
                            && let Some(node) = kid_node
                        {
                            halted.insert(
                                fragment.index(),
                                beside::Halt {
                                    place,
                                    floats,
                                    kids,
                                    times: times + 1,
                                    trial: None,
                                },
                            );
                            stack.push(Step::Exit { fragment });
                            let style = computed_style(dom, node);
                            do_among(
                                &mut stack,
                                &mut tables,
                                &mut relay,
                                (fragment, slot),
                                (kid, node),
                                style.as_deref(),
                                now,
                                keep,
                            );
                            continue 'steps;
                        }
                        tables.hand_on(&mut floats, kid, at);

                        if let Some(kid_fragment) = tree.get_mut(kid) {
                            // Relative to this box's border box. A final pass
                            // converts the whole tree to absolute once every
                            // parent's own offset is known -- which it is not
                            // here, because a parent is positioned by *its*
                            // parent's exit visit, which happens later.
                            kid_fragment.block_offset = content_block_start + cursor;
                            kid_fragment.inline_offset = content_inline_start + inline;
                            cursor += kid_fragment.size.block;
                        }
                        pending_margin = kid_bottom;
                        cleared = false;
                        kids.push(kid);
                    }
                    if slots.iter().flatten().any(|k| tables.is_aside(*k)) {
                        let lines = |of: &[FragmentId]| -> Vec<FragmentId> {
                            let is = |id: &FragmentId| {
                                tree.get(*id).is_some_and(|f| f.kind == FragmentKind::Line)
                            };
                            of.iter().copied().filter(is).collect()
                        };
                        let own = tables.inline_runs.get(fragment.index()).cloned().flatten();
                        let mut runs: Vec<_> = own
                            .map(|run| (run, lines(&kids), (Au(0), Au(0))))
                            .into_iter()
                            .collect();
                        for kid in slots.iter().flatten() {
                            if let Some(run) = tables.anonymous_run(&tree, *kid)
                                && let Some(f) = tree.get(*kid)
                            {
                                let at = (f.inline_offset, f.block_offset);
                                runs.push((run, lines(tree.children(*kid)), at));
                            }
                        }
                        let edge = (content_inline_start, available);
                        for (run, lines, at) in runs {
                            place_asides(&mut tree, &mut tables, &run, &lines, at, edge, &slots);
                        }
                    }
                    tables.note_floats(fragment, &floats, &kids, cursor, is_context_root);
                    // The last in-flow child's bottom margin, which is either
                    // inside this box's content height or adjoining this box's own
                    // bottom margin and therefore outside it.
                    //
                    // §8.3.1: a margin that collapsed with one that has clearance
                    // stays inside.
                    let mut hoisted_bottom = if bottom_adjoining && !cleared {
                        pending_margin
                    } else {
                        cursor += pending_margin;
                        Au(0)
                    };

                    // §8.3.1's third condition, now that the children have been
                    // stacked: the content collapsed straight through, so the last
                    // child's bottom margin has reached this box's *top* margin,
                    // and a non-zero `min-height` stops it collapsing out.
                    let collapsed_through = top_adjoining && cursor == Au(0);
                    if collapsed_through && bounds.min != Au(0) {
                        cursor += hoisted_bottom;
                        hoisted_bottom = Au(0);
                    }

                    // §8.3.1: this box's own two margins are adjoining when
                    // nothing at all separates them -- no border, no padding, and
                    // no content with height, which covers "no line boxes" and
                    // "height is 0 or auto" together because either would have put
                    // something in `cursor`. A formatting context root is excluded
                    // for the same reason it does not collapse with its children.
                    //
                    // `content` below is the clamped height, so a `min-height` that
                    // raises the box above zero disqualifies it, which §8.3.1 also
                    // requires and which reading `cursor` alone would miss.
                    let own_margin = own_edges.map_or(LogicalEdges::ZERO, |e| e.margin);
                    // What this box looks like to *its* parent. A box whose margins
                    // collapse straight through -- no border, no padding, no
                    // content -- should also collapse its own top and bottom into
                    // one, which this does not do: they stay two margins with a
                    // zero-height box between them. An empty `<div>` between two
                    // paragraphs therefore separates them by the sum of two
                    // collapsed margins rather than by one. Named rather than
                    // silent, and in docs/backlog.md.
                    let specified = tables
                        .specified_block_sizes
                        .get(fragment.index())
                        .copied()
                        .unwrap_or(None);
                    if let Some(c) = multicol.remove(&fragment.index()) {
                        let start = content_block_start;
                        let end = start + cursor.max(floats.lowest_edge(None));
                        let most = specified.map(|h| bounds.clamp(h)).or(bounds.max);
                        let part = |tree: &FragmentTree, f| part_of(dom, &tables, tree, f);
                        let mut gaps = Vec::new();
                        let end = c.fill(&mut tree, &kids, (start, end), most, &part, &mut gaps);
                        cursor = end - start;
                        let line = tree
                            .get(fragment)
                            .and_then(|f| f.node)
                            .and_then(|n| computed_style(dom, n))
                            .and_then(|s| px_css::lacking::column_rule(&s));
                        if let Some((wide, color, line)) = line {
                            let from = own_edges
                                .map_or(Au(0), |e| e.border.inline_start + e.padding.inline_start);
                            for g in gaps {
                                let size = LogicalSize::new(wide, g.height);
                                let mut f = Fragment::new(FragmentKind::Block, size);
                                f.inline_offset = from + g.x - wide / 2;
                                f.block_offset = g.top;
                                f.fill = Some((color, line));
                                kids.push(tree.push(f));
                            }
                        }
                        floats = crate::float::FloatContext::new();
                    }
                    // §10.6.7: a box that establishes a block formatting context
                    // and has `height: auto` stretches to contain its own floats.
                    // A box that does *not* establish one leaves them to overflow,
                    // which looks like a bug in every rendering and is the rule --
                    // it is why `display: flow-root` exists, and why the clearfix
                    // hack existed before it did.
                    //
                    // Before the height is resolved, because a float is content:
                    // a box stretched to contain one is not zero-high and so is not
                    // self-collapsing.
                    if is_context_root {
                        cursor = cursor.max(floats.lowest_edge(None));
                    }

                    // §10.7, after §10.6: the content height is resolved first and
                    // bounded second.
                    let auto_height = specified.unwrap_or(cursor);
                    let told = tables.again.get(fragment.index()).copied().unwrap_or(false);
                    let own = specified.filter(|_| !told);
                    let bounds = match own.and(tree.get(fragment).and_then(|f| f.node)) {
                        Some(n) => bounds.with_heights(computed_style(dom, n).as_deref(), cursor),
                        None => bounds,
                    };
                    let content = bounds.clamp(auto_height);

                    // §10.7's re-run rule, and the whole of what
                    // `margin-collapse-min-height-001` is about:
                    //
                    // > if the resulting height is smaller than 'min-height', the
                    // > rules above are applied again, but this time using the
                    // > value of 'min-height' as the computed value for 'height'
                    //
                    // Applied again means `height` is no longer `auto`, and
                    // §8.3.1's first condition is exactly that -- so the bottom
                    // margin does not collapse out after all. It stays inside a box
                    // whose height is now fixed, which means it overflows and
                    // reaches nothing: a 30px child with a 550px bottom margin in a
                    // `min-height: 100px` parent puts the next sibling at 100, not
                    // at 580 and not at 650.
                    if content != auto_height {
                        hoisted_bottom = Au(0);
                    }

                    // §8.3.1's third case: this box's own two margins are adjoining
                    // when nothing at all separates them -- no border, no padding,
                    // and no content height, which covers "no line boxes" and
                    // "height is 0 or auto" together because either would have put
                    // something in `content`. A formatting context root is excluded
                    // for the same reason it does not collapse with its children.
                    //
                    // `content` is the *clamped* height, so a `min-height` that
                    // raises the box above zero disqualifies it -- which §8.3.1
                    // also requires, and which reading `cursor` would have missed.
                    let self_collapsing = !is_context_root && content == Au(0) && surround == Au(0);
                    if let Some(slot) = tables.self_collapsing.get_mut(fragment.index()) {
                        *slot = self_collapsing;
                    }

                    let (top, bottom) = (
                        collapse(own_margin.block_start, hoisted_top),
                        collapse(own_margin.block_end, hoisted_bottom),
                    );
                    if let Some(slot) = tables.collapsed_margins.get_mut(fragment.index()) {
                        // A self-collapsing box reports one margin twice rather
                        // than two margins, because that is what it has: its parent
                        // must not advance past it once for the top and again for
                        // the bottom.
                        *slot = if self_collapsing {
                            let both = collapse(top, bottom);
                            (both, both)
                        } else {
                            (top, bottom)
                        };
                    }

                    tree.set_children(fragment, &kids);
                    let node = tree.get(fragment).and_then(|f| f.node);
                    let leans = node.and_then(|n| {
                        if is_button(arena, n) {
                            return Some((1, true));
                        }
                        let style = computed_style(dom, n)?;
                        content_lean(&style).filter(|(halves, _)| *halves != 0)
                    });
                    if let Some((halves, safe)) = leans {
                        let mut lean = Leaning {
                            fragment,
                            taken: surround + cursor,
                            halves,
                            safe,
                            by: Au(0),
                        };
                        lean.by = lean.of(content + surround);
                        shift_children(&mut tree, fragment, lean.by);
                        centred.push(lean);
                    }
                    if let Some(f) = tree.get_mut(fragment) {
                        // A specified `height` wins; `auto` takes the content's
                        // block size (§10.6.3). Either way the box's own border
                        // and padding are added, because the fragment records a
                        // border box.
                        f.size.block = content + surround;
                    }
                }
            }
        }
    })?;

    let memo = keep.then(|| tree.snapshot());
    // A button its container made taller has its content in the middle still.
    for lean in &centred {
        let height = tree.get(lean.fragment).map_or(Au(0), |f| f.size.block);
        shift_children(&mut tree, lean.fragment, lean.of(height) - lean.by);
    }

    make_offsets_absolute(&mut tree);
    apply_relative(&mut tree, &tables, viewport_block_size);
    place_absolute(&mut tree, &tables, viewport_block_size);
    px_css::view::with_dom(arena, root, |dom| {
        apply_translations(&mut tree, &tables, dom);
    })?;
    for part in parts {
        let whole = tree
            .in_layout_order()
            .into_iter()
            .map(|(_, f)| f)
            .find(|f| tree.get(*f).is_some_and(|x| x.node == Some(part.node)));
        if let Some(whole) = whole {
            let edges = tables
                .edges
                .get(whole.index())
                .copied()
                .unwrap_or(Edges::ZERO);
            let content = crate::scroll::Area::of(&tree, whole)
                .inset(edges.border)
                .inset(edges.padding);
            part.put_into(&mut tree, whole, content);
        }
    }
    let scroll = px_css::view::with_dom(arena, root, |dom| {
        let inputs = crate::scroll::Inputs {
            dom,
            viewport_overflow,
            viewport: LogicalSize::new(viewport_inline_size, viewport_block_size.unwrap_or(Au(0))),
            out_of_flow: &|f| {
                let p = tables.absolute.get(f.index())?.as_ref()?;
                Some((p.containing_block, p.fixed))
            },
            edges: &|f| {
                let mut e = tables.edges.get(f.index()).copied().unwrap_or(Edges::ZERO);
                if let Some(m) = tables.collapsed_margins.get(f.index())
                    && *m != (Au(0), Au(0))
                {
                    (e.margin.block_start, e.margin.block_end) = *m;
                }
                e
            },
            grid_ends: &|f| tables.grid_tracks.get(&f).map(|t| t.ends),
        };
        crate::scroll::build(&tree, &inputs)
    })?;
    tree.set_scroll(scroll);
    let sizes = |(f, t): (&FragmentId, &GridTracks)| (*f, t.sizes.clone());
    tree.set_tracks(tables.grid_tracks.iter().map(sizes).collect());
    let memo = memo.map(|fragments| {
        let mut memo = Memo::new(
            fragments,
            tables,
            made,
            centred,
            relay,
            natures,
            view,
            viewport_overflow,
        );
        memo.finish(&tree);
        memo
    });
    Some((tree, memo))
}

/// Shift each box by its `transform: translate(..)` / `translate` property.
///
/// Only the translation part of a transform is representable in a tree of
/// axis-aligned rectangles: `left: 50%;
/// transform: translate(-50%, -50%)` is how most pages centre an overlay, and
/// `translateX(100%)` parks an off-canvas menu. A translation moves a box and
/// everything under it without touching the layout of anything else, which is what
/// shifting the finished subtree does. Percentages are of the box's own border box
/// (css-transforms-1 section 20). Rotation, scale and skew are for paint
/// ([`crate::turn`]). Pre-order, so a nested translation adds to its
/// ancestor's.
///
/// On the way the paddings are noted that a style does not say.
fn apply_translations(tree: &mut FragmentTree, tables: &Tables, dom: px_css::view::Dom<'_>) {
    for (_, id) in tree.in_layout_order() {
        let Some(fragment) = tree.get(id) else {
            continue;
        };
        if !matches!(
            fragment.kind,
            FragmentKind::Block | FragmentKind::AnonymousBlock
        ) {
            continue;
        }
        let (Some(node), size) = (fragment.node, fragment.size) else {
            continue;
        };
        let Some(style) = computed_style(dom, node) else {
            continue;
        };
        if px_css::image_style::has_shares_of_padding(&style)
            && let Some(e) = tables.edges.get(id.index())
        {
            let p = e.padding;
            let all = [p.block_start, p.inline_end, p.block_end, p.inline_start];
            tree.set_padding(id, all);
        }
        if px_css::image_style::has_shares_of_margin(&style)
            && let Some(e) = tables.edges.get(id.index())
        {
            let m = e.margin;
            let all = [m.block_start, m.inline_end, m.block_end, m.inline_start];
            tree.set_margin(id, all);
        }
        let (inline, block) = px_css::paint::moved(&style, size.inline, size.block);
        if inline != Au(0) || block != Au(0) {
            shift_subtree(tree, id, inline, block);
        }
    }
}

/// Shift every `position: relative` box, and so its whole subtree (§9.4.3).
///
/// The box was laid out in normal flow, so its siblings and its parent's size are
/// already final and stay so: only the fragments' offsets change. `left` wins over
/// `right` and `top` over `bottom` (ltr, horizontal), `auto` is zero, and an
/// opposite pair with one `auto` shifts by the negation of the other. A percentage
/// `top`/`bottom` resolves against the containing block's content height only when
/// that height is specified; against `auto` it computes to `auto` (§10.5) and so
/// to zero.
///
/// One pre-order walk carrying the accumulated shift, so nested relative boxes add
/// up and the cost is linear however deep the chain. It runs before
/// [`place_absolute`] so that a box positioned against a relative ancestor sees the
/// ancestor where it now is. Saturating arithmetic throughout: `Au`'s operators.
fn apply_relative(tree: &mut FragmentTree, tables: &Tables, viewport_block: Option<Au>) {
    if tables.relative.iter().all(Option::is_none) {
        return;
    }
    let Some(root) = tree.root() else { return };
    let mut stack = vec![(root, None::<FragmentId>, Au(0), Au(0))];
    while let Some((id, parent, mut inline, mut block)) = stack.pop() {
        if let Some(offsets) = tables.relative.get(id.index()).and_then(Option::as_ref) {
            // The containing block's content height, if that is definite.
            let basis = parent.and_then(|p| {
                if let Some(area) = tables.grid_areas.get(&id) {
                    return Some(area.bottom - area.top);
                }
                tables.percent_basis.get(p.index()).copied()??;
                if p == root {
                    return viewport_block;
                }
                let size = tree.get(p)?.size.block;
                let edges = tables.edges.get(p.index()).copied().unwrap_or(Edges::ZERO);
                Some((size - edges.border.block_sum() - edges.padding.block_sum()).max(Au(0)))
            });
            let resolve = |inset: &style::values::computed::Inset| match inset {
                style::values::computed::Inset::LengthPercentage(lp) => {
                    lp.maybe_to_used_value(basis)
                }
                _ => None,
            };
            let dx = match (offsets.inline_start, offsets.inline_end) {
                (Some(left), _) => left,
                (None, Some(right)) => Au(0) - right,
                (None, None) => Au(0),
            };
            let dy = match (resolve(&offsets.top), resolve(&offsets.bottom)) {
                (Some(top), _) => top,
                (None, Some(bottom)) => Au(0) - bottom,
                (None, None) => Au(0),
            };
            inline += dx + offsets.inherited.0;
            block += dy + offsets.inherited.1;
        }
        if let Some(fragment) = tree.get_mut(id) {
            fragment.inline_offset += inline;
            fragment.block_offset += block;
        }
        for kid in tree.children(id).to_vec() {
            stack.push((kid, Some(id), inline, block));
        }
    }
}

/// Move each absolutely positioned box to the insets it asked for (§10.3.7).
///
/// # Why this is a pass of its own
///
/// An absolutely positioned box is measured from its containing block's padding
/// box, and two of the four numbers that needs are not available while the box is
/// being laid out. The containing block's *position* is set by its own parent's
/// exit visit, which happens after every descendant's; and its block *size* is
/// resolved from its content, which includes everything after the absolutely
/// positioned box. So `right` and `bottom` in particular cannot be resolved in the
/// main traversal at all.
///
/// Running after [`make_offsets_absolute`] gives both. Each box is moved by a
/// delta rather than assigned a position, and the delta is applied to its whole
/// subtree — the descendants were placed relative to a box that has now moved.
///
/// Pre-order, so a containing block is final before anything positioned against it
/// is read: a containing block is always an ancestor, and an absolutely positioned
/// box nested inside another is moved by its parent's delta first and then
/// recomputed against its own containing block, which is the right answer either
/// way round.
///
/// An axis whose insets are both `auto` is left alone, which leaves the box at the
/// **static position** the stacking pass gave it.
///
/// The initial containing block is as tall as the viewport (§10.1), when the
/// caller said how tall that is, and not as tall as the document its fragment
/// holds: `bottom: 0` is the bottom of the window.
fn place_absolute(tree: &mut FragmentTree, tables: &Tables, viewport_block: Option<Au>) {
    for (_, id) in tree.in_layout_order() {
        let Some(placement) = tables.absolute.get(id.index()).cloned().flatten() else {
            continue;
        };
        let Some(container) = tree.get(placement.containing_block) else {
            continue;
        };
        let within = placement.within.map(|w| w.around(tree, id));
        let container_edges = tables
            .edges
            .get(placement.containing_block.index())
            .copied()
            .unwrap_or(Edges::ZERO);

        // The containing block's padding box, in absolute coordinates (§10.1).
        let mut origin_inline = container.inline_offset + container_edges.border.inline_start;
        let mut origin_block = container.block_offset + container_edges.border.block_start;
        let mut padding_inline = container.size.inline - container_edges.border.inline_sum();
        let mut padding_block = match viewport_block {
            Some(h) if Some(placement.containing_block) == tree.root() => h,
            _ => container.size.block - container_edges.border.block_sum(),
        };
        if let Some([left, top, right, bottom]) = within {
            (origin_inline, origin_block) = (left, top);
            padding_inline = (right - left).max(Au(0));
            padding_block = (bottom - top).max(Au(0));
        }
        // Or the part of a grid that it names, which is also where it would be in that.
        let mut rests = match placement.raised {
            true => [Rest::default(); 2],
            false => placement.rests,
        };
        if let Some((area, own)) = placement.area {
            let had = tables.grid_tracks.get(&placement.containing_block);
            let (rows, above) = had.map_or((&[][..], Au(0)), |t| (&t.rows, t.above));
            let (top, bottom) = area.along(rows, above, padding_block);
            origin_inline += area.left;
            padding_inline = area.width;
            origin_block += top;
            padding_block = bottom - top;
            if own {
                rests[0].room = padding_inline;
                rests[1].room = padding_block;
            }
        }
        // One in the top layer is where it would be as a child of what contains all.
        let own = placement.raised || placement.area.is_some_and(|(_, own)| own);

        let mut margin = tables
            .edges
            .get(id.index())
            .map_or(LogicalEdges::ZERO, |e| e.margin);
        let Some(fragment) = tree.get(id) else {
            continue;
        };
        let mut size = fragment.size;
        let (current_inline, current_block) = (fragment.inline_offset, fragment.block_offset);
        let top = block_inset_in(&placement.top, Some(padding_block));
        let bottom = block_inset_in(&placement.bottom, Some(padding_block));

        let mut block_bounds = placement.block_bounds;
        if let Some(style) = &placement.late {
            let inner = tables
                .edges
                .get(id.index())
                .map_or(Au(0), |e| e.border.block_sum() + e.padding.block_sum());
            block_bounds = self::block_bounds(style, Some(padding_block), inner);
            let content =
                resolve_block_size(style, Some(padding_block), inner).unwrap_or(size.block - inner);
            size.block = block_bounds.clamp(content.max(Au(0))) + inner;
            if let Some(f) = tree.get_mut(id) {
                f.size.block = size.block;
            }
        }

        // §10.6.4: `top`, `bottom` and `height: auto` together solve for the height,
        // which is how `inset: 0` overlays and stretched panels get their size.
        if let (true, Some(top), Some(bottom)) = (placement.height_auto, top, bottom) {
            let surround = tables
                .edges
                .get(id.index())
                .map_or(Au(0), |e| e.border.block_sum() + e.padding.block_sum());
            let content = padding_block - top - bottom - margin.block_sum() - surround;
            let content = block_bounds.clamp(content.max(Au(0)));
            size.block = content + surround;
            if let Some(f) = tree.get_mut(id) {
                f.size.block = size.block;
            }
        }

        // §10.3.7 / §10.6.4: with both insets and a definite size, `auto` margins
        // share what is left over -- `inset: 0; margin: auto` centres the box.
        if let (Some(start), Some(end)) = (placement.inline_start, placement.inline_end) {
            let (auto_start, auto_end) = placement.auto_margin_inline;
            share_auto_margins(
                padding_inline - start - end - size.inline - margin.inline_sum(),
                auto_start,
                auto_end,
                &mut margin.inline_start,
                &mut margin.inline_end,
            );
        }
        if let (Some(start), Some(end)) = (top, bottom) {
            let (auto_start, auto_end) = placement.auto_margin_block;
            share_auto_margins(
                padding_block - start - end - size.block - margin.block_sum(),
                auto_start,
                auto_end,
                &mut margin.block_start,
                &mut margin.block_end,
            );
        }

        let [across, down] = placement.leans;
        let target_inline = match (placement.inline_start, placement.inline_end) {
            (Some(left), Some(right)) if let Some(lean) = across => {
                let long = size.inline + margin.inline_sum();
                let left_over = padding_inline - left - right - long;
                origin_inline + left + margin.inline_start + lean.before(left_over)
            }
            (Some(left), right) if right.is_none() || !placement.from_right => {
                origin_inline + left + margin.inline_start
            }
            (_, Some(right)) => {
                origin_inline + padding_inline - right - margin.inline_end - size.inline
            }
            (_, None) => {
                let [rest, _] = rests;
                let long = size.inline + margin.inline_sum();
                let edge = origin_inline + margin.inline_start;
                rest.at(if own { edge } else { current_inline }, long, edge)
            }
        };
        let target_block = match (top, bottom) {
            (Some(top), Some(bottom)) if let Some(lean) = down => {
                let long = size.block + margin.block_sum();
                let left_over = padding_block - top - bottom - long;
                origin_block + top + margin.block_start + lean.before(left_over)
            }
            (Some(top), _) => origin_block + top + margin.block_start,
            (None, Some(bottom)) => {
                origin_block + padding_block - bottom - margin.block_end - size.block
            }
            (None, None) => {
                let [_, rest] = rests;
                let long = size.block + margin.block_sum();
                let edge = origin_block + margin.block_start;
                rest.at(if own { edge } else { current_block }, long, edge)
            }
        };

        let (delta_inline, delta_block) =
            (target_inline - current_inline, target_block - current_block);
        if delta_inline == Au(0) && delta_block == Au(0) {
            continue;
        }
        shift_subtree(tree, id, delta_inline, delta_block);
    }
}

/// Hand `leftover` to the `auto` margins among a pair: split between two, all of
/// it to one. A negative leftover is not shared (§10.3.7: the start margin goes to
/// zero and the end margin absorbs it, i.e. nothing moves).
fn share_auto_margins(
    leftover: Au,
    auto_start: bool,
    auto_end: bool,
    start: &mut Au,
    end: &mut Au,
) {
    if leftover <= Au(0) {
        return;
    }
    match (auto_start, auto_end) {
        (true, true) => {
            *start = leftover / 2;
            *end = leftover - *start;
        }
        (true, false) => *start = leftover,
        (false, true) => *end = leftover,
        (false, false) => {}
    }
}

/// Whether the two margins of an axis are `auto`, as `(start, end)`.
fn auto_margins(style: &ComputedValues, inline: bool) -> (bool, bool) {
    use style::values::generics::length::GenericMargin;
    let m = style.get_margin();
    let auto = |v: &style::values::computed::Margin| matches!(v, GenericMargin::Auto);
    if inline {
        (auto(&m.margin_left), auto(&m.margin_right))
    } else {
        (auto(&m.margin_top), auto(&m.margin_bottom))
    }
}

/// Move `root` and everything under it by a delta. Iterative, like every walk here.
fn shift_subtree(tree: &mut FragmentTree, root: FragmentId, inline: Au, block: Au) {
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        // Children first: `get_mut` borrows the tree mutably, so the two cannot
        // overlap, and copying the ids out is what keeps this from needing a
        // second traversal.
        stack.extend_from_slice(tree.children(id));
        if let Some(fragment) = tree.get_mut(id) {
            fragment.inline_offset += inline;
            fragment.block_offset += block;
        }
    }
}

/// Turn parent-relative offsets into offsets from the fragment tree's origin.
///
/// Layout places a child relative to its parent's border box, because a parent's
/// own position is not known until *its* parent's exit visit, which happens after
/// the child has been placed. One top-down pass afterwards resolves that, and it
/// is the pass that makes [`Fragment`]'s documented "offset from the fragment
/// tree's origin" true.
///
/// Iterative, like every other walk here.
fn make_offsets_absolute(tree: &mut FragmentTree) {
    let Some(root) = tree.root() else { return };
    let mut stack = vec![(root, Au(0), Au(0))];

    while let Some((id, base_inline, base_block)) = stack.pop() {
        let Some(fragment) = tree.get_mut(id) else {
            continue;
        };
        fragment.inline_offset += base_inline;
        fragment.block_offset += base_block;
        let (inline, block) = (fragment.inline_offset, fragment.block_offset);

        for kid in tree.children(id).to_vec() {
            stack.push((kid, inline, block));
        }
    }
}

/// Whether `node` is a `<button>` that is not laid out as a container of another kind.
fn is_button(arena: &Arena, node: NodeId) -> bool {
    is_html(arena, node, "button")
}

fn is_html(arena: &Arena, node: NodeId, name: &str) -> bool {
    arena
        .get(node)
        .and_then(px_dom::Node::element_name)
        .is_some_and(|q| &*q.ns == "http://www.w3.org/1999/xhtml" && &*q.local == name)
}

/// Whether an element is a `<legend>` in a `<fieldset>`.
fn is_legend(arena: &Arena, node: NodeId) -> bool {
    is_html(arena, node, "legend")
        && arena
            .get(node)
            .and_then(px_dom::Node::parent)
            .is_some_and(|p| is_html(arena, p, "fieldset"))
}

/// What the group of fields `node` is called, of what is directly in it.
fn legend_in(arena: &Arena, node: NodeId, inside: &[Content]) -> Option<NodeId> {
    if !is_html(arena, node, "fieldset") {
        return None;
    }
    inside.iter().find_map(|c| match c {
        Content::Block(n) if is_legend(arena, *n) => Some(*n),
        _ => None,
    })
}

/// Where what a group of fields is called goes that is `own` tall with `margin` around it, on
/// a border `line` thick, from the top of the group; and how far what is in the group begins
/// under that border.
fn on_the_line(own: Au, margin: &LogicalEdges, line: Au) -> (Au, Au) {
    let all = own + margin.block_sum();
    let at = if all < line {
        (line - own) / 2
    } else {
        margin.block_start
    };
    (at, all - line.min(all))
}

/// Put what a group of fields is called, in `slot`, above the items of the flex or grid
/// container that the group is (HTML section 15.3.13).
fn stand_legend(tree: &mut FragmentTree, tables: &mut Tables, group: FragmentId, slot: usize) {
    let edges = |f: FragmentId| {
        let e = tables.edges.get(f.index()).copied();
        e.unwrap_or(Edges::ZERO)
    };
    let slots = tables.pending.get(group.index());
    let Some(legend) = slots.and_then(|s| s.get(slot).copied().flatten()) else {
        return;
    };
    let (own, margin) = (edges(group), edges(legend).margin);
    let Some(f) = tree.get_mut(legend) else {
        return;
    };
    let (at, under) = on_the_line(f.size.block, &margin, own.border.block_start);
    f.block_offset = at;
    f.inline_offset = own.border.inline_start + own.padding.inline_start + margin.inline_start;
    shift_children(tree, group, under);
    let mut kids = tree.children(group).to_vec();
    kids.insert(0, legend);
    tree.set_children(group, &kids);
    if let Some(f) = tree.get_mut(group) {
        f.size.block += under;
        if f.baseline != Au(0) {
            f.baseline += under;
        }
    }
    if let Some(tracks) = tables.grid_tracks.get_mut(&group) {
        let (left, right, bottom) = tracks.ends;
        tracks.ends = (left, right, bottom + under);
        for (top, bottom) in &mut tracks.rows {
            *top += under;
            *bottom += under;
        }
        tracks.above += under;
    }
}

/// What a group of fields is called, where it stands on the group's border: `line` is how
/// thick that is there.
#[must_use]
pub fn legend_of(
    arena: &Arena,
    tree: &FragmentTree,
    group: FragmentId,
    line: Au,
) -> Option<Fragment> {
    let own = tree.get(group)?;
    if !is_html(arena, own.node?, "fieldset") {
        return None;
    }
    tree.children(group)
        .iter()
        .filter_map(|k| tree.get(*k))
        .find(|k| k.node.is_some_and(|n| is_legend(arena, n)))
        .filter(|k| k.block_offset < own.block_offset + line)
        .copied()
}

/// Move what is directly in a box down by `by`.
fn shift_children(tree: &mut FragmentTree, parent: FragmentId, by: Au) {
    if by == Au(0) {
        return;
    }
    for kid in tree.children(parent).to_vec() {
        if let Some(f) = tree.get_mut(kid) {
            f.block_offset += by;
        }
    }
}

/// The first element in the document, which is `<html>` for a parsed page.
fn first_element(arena: &Arena) -> Option<NodeId> {
    let document = arena.document();
    core::iter::once(document)
        .chain(arena.descendants(document))
        .find(|id| arena.get(*id).is_some_and(|n| n.element_name().is_some()))
}

/// Lay `run` out into line fragments, position them, and return their height.
///
/// The lines are appended to `into` and offset into the container's content box
/// by `content_inline_start` / `content_block_start`, starting at `block_origin`
/// along the block axis. `floats` is the container's float context, which is what
/// shortens them (§9.5).
///
/// Called from `Exit`, once per inline run, at the point in the container's
/// content sequence where that run sits — see [`PendingRun`] for why it is not
/// called on the way down, and the `Exit` arm for why it is not called all at
/// once.
#[expect(
    clippy::too_many_arguments,
    reason = "every argument is a distinct piece of the container's geometry; \
              bundling them into a struct used at exactly three call sites would \
              name the same values twice"
)]
fn place_run(
    tree: &mut FragmentTree,
    into: &mut Vec<FragmentId>,
    run: &PendingRun,
    floats: &crate::float::FloatContext,
    available: Au,
    block_origin: Au,
    content_inline_start: Au,
    content_block_start: Au,
    tables: &Tables,
    lookup: &std::collections::BTreeMap<NodeId, FragmentId>,
) -> Au {
    let infos: Vec<crate::inline::AtomicInfo> = run
        .run
        .atomics
        .iter()
        .map(|a| {
            // A missing box cannot happen (an inline-block is scheduled with the
            // run it is in); an empty placeholder keeps the object character
            // from taking another box's place if it ever did.
            let fragment = lookup.get(&a.node).copied().unwrap_or_else(|| {
                tree.push(Fragment::new(FragmentKind::Block, LogicalSize::ZERO))
            });
            let (clips, align) = tables
                .atomic
                .get(fragment.index())
                .copied()
                .flatten()
                .unwrap_or((true, crate::inline::VAlign::Raise(Au(0))));
            if let Some(base) = a.over {
                let size = tree.get(fragment).map_or(LogicalSize::ZERO, |f| f.size);
                let (before, after) = over_the_text(base, size.inline);
                let (left, right) = grid::from_start((before, after), run.style.rtl);
                return crate::inline::AtomicInfo {
                    align: crate::inline::VAlign::Raise(a.parent.metrics().ascent),
                    fragment,
                    margin: LogicalEdges {
                        inline_start: left,
                        inline_end: right,
                        ..LogicalEdges::ZERO
                    },
                    size,
                    baseline: size.block,
                };
            }
            crate::inline::AtomicInfo {
                fragment,
                align,
                margin: {
                    let mut margin = tables
                        .edges
                        .get(fragment.index())
                        .map_or(LogicalEdges::ZERO, |e| e.margin);
                    // An outside list marker hangs before the line start: its
                    // margin box is zero wide, so what follows it does not move.
                    if tables
                        .outside_marker
                        .get(fragment.index())
                        .copied()
                        .unwrap_or(false)
                    {
                        let width = tree.get(fragment).map_or(Au(0), |f| f.size.inline);
                        let gap = margin.inline_sum();
                        let before = Au(0) - width - gap;
                        let (left, right) = grid::from_start((before, gap), run.style.rtl);
                        margin.inline_start = left;
                        margin.inline_end = right;
                    }
                    margin
                },
                size: tree.get(fragment).map_or(LogicalSize::ZERO, |f| f.size),
                // No line box (or a clipped box): the bottom margin edge.
                baseline: atomic_baseline(tree, tables, fragment, clips).unwrap_or_else(|| {
                    tree.get(fragment).map_or(Au(0), |f| f.size.block)
                        + tables
                            .edges
                            .get(fragment.index())
                            .map_or(Au(0), |e| e.margin.block_end)
                }),
            }
        })
        .collect();
    let content = (!run.run.boxes.is_empty()
        || !infos.is_empty()
        || run
            .run
            .ranges
            .iter()
            .any(|r| !r.deco.is_none() || r.style != run.style))
    .then_some(crate::inline::RunContent {
        run: &run.run,
        atomics: &infos,
    });
    let context = crate::inline::InlineContext {
        text: &run.run.text,
        style: run.style,
        node: run.node,
        available,
        floats: if floats.is_empty() {
            None
        } else {
            Some(floats)
        },
        block_origin,
        content,
        whence: &run.run.whence,
        indent: run.indent,
        mark: run.mark.as_deref(),
        clamp: run.clamp,
    };
    let (lines, height) = crate::inline::layout_lines(tree, &context);

    for line in &lines {
        // Shifted into the content box rather than repositioned: `layout_lines`
        // has already placed each line against the floats and stacked it, and
        // moving it again is the double-height bug an earlier version had, where
        // every text block came out exactly twice as tall with its single line
        // sitting one line-height below the top.
        if let Some(fragment) = tree.get_mut(*line) {
            fragment.inline_offset += content_inline_start;
            fragment.block_offset += content_block_start;
        }
    }
    into.extend_from_slice(&lines);
    height
}

/// Where a box that is out of the flow would be in a container of this style with no text
/// before it, from the start of its content box: a block begins where the container does, and
/// what would be on a line where an empty one stands.
fn unplaced(container: &ComputedValues, on_line: bool, room: Au) -> (Au, Rest) {
    let text = crate::text::TextStyle::of(container);
    let at = match text.align {
        _ if !on_line => Au(0),
        crate::text::Align::Center => room / 2,
        crate::text::Align::Right if !text.rtl => room,
        crate::text::Align::Left if text.rtl => Au(0) - room,
        _ => Au(0),
    };
    let halved = text.rtl && on_line && text.align == crate::text::Align::Center;
    let at = if halved { at - room } else { at };
    (at, Rest::from_right(room, text.rtl))
}

/// Put the boxes that are out of the flow and in this run where they would be in it (CSS 2.1,
/// 10.3.7 and 10.6.4), now that it is on `lines`, whose container is at `at`: one that would
/// be on a line at its place there, and a block below what stands before it. `edge` is where
/// the content box begins and how wide it is.
fn place_asides(
    tree: &mut FragmentTree,
    tables: &mut Tables,
    run: &PendingRun,
    lines: &[FragmentId],
    at: (Au, Au),
    edge: (Au, Au),
    slots: &[Option<FragmentId>],
) {
    let rtl = run.style.rtl;
    for aside in &run.run.asides {
        let of = |id: &&FragmentId| tree.get(**id).is_some_and(|f| f.node == Some(aside.node));
        let Some(id) = slots.iter().flatten().find(of).copied() else {
            continue;
        };
        let begins = |id: &&FragmentId| {
            let text = tree.line_text(**id);
            text.is_some_and(|t| t.start <= aside.offset)
        };
        let Some(line) = lines.iter().rev().find(begins).copied() else {
            continue;
        };
        let (Some(frag), Some(text)) = (tree.get(line).copied(), tree.line_text(line)) else {
            continue;
        };
        let before = |at: usize| at < aside.offset;
        let atom = text.atomics.iter().filter(|a| before(a.0)).copied();
        let atom = atom.max_by_key(|a| a.0);
        let cell = text.cells.iter().filter(|c| before(c.at));
        let cell = cell.max_by_key(|c| c.at).map(|c| c.at);
        // A line that a break ended has nothing after it.
        let ended = aside.offset > text.start
            && run
                .run
                .text
                .get(..aside.offset)
                .is_some_and(|t| t.ends_with(crate::inline::is_forced_break));
        let has_before = atom.is_some() || cell.is_some() || ended;
        let margin = tables
            .edges
            .get(id.index())
            .map_or(LogicalEdges::ZERO, |e| e.margin);
        let below = has_before && (ended || !aside.on_line);
        let y = at.1 + frag.block_offset + if below { frag.size.block } else { Au(0) };
        let x = if ended {
            None
        } else if let Some((_, atom)) = atom.filter(|a| cell.is_none_or(|c| c < a.0)) {
            let outer = tables.edges.get(atom.index()).map(|e| e.margin);
            let outer = outer.unwrap_or(LogicalEdges::ZERO);
            tree.get(atom).map(|f| match rtl {
                true => f.inline_offset - outer.inline_start,
                false => f.inline_offset + f.size.inline + outer.inline_end,
            })
        } else {
            let edge = if rtl { frag.size.inline } else { Au(0) };
            Some(crate::prose::caret_in(&text.cells, aside.offset).unwrap_or(edge))
        };
        if tables
            .absolute
            .get(id.index())
            .and_then(Option::as_ref)
            .is_some_and(|p| p.within.is_some())
        {
            let there = if ended {
                (Au(0), frag.size.block)
            } else {
                (x.unwrap_or(Au(0)), Au(0))
            };
            tables.stands.insert(id, (line, there.0, there.1));
        }
        let x = x.filter(|_| aside.on_line);
        let x = x.map_or(edge.0, |x| {
            let (left, _) = at;
            let x = left + frag.inline_offset + x;
            if rtl { x - edge.1 } else { x }
        });
        if let Some(f) = tree.get_mut(id) {
            f.inline_offset = x + margin.inline_start;
            f.block_offset = y + margin.block_start;
        }
        tables.rest(id, [Rest::from_right(edge.1, rtl), Rest::default()]);
    }
}

/// The margins of what stands above text that is `base` wide and before it in the line: in
/// the middle of it, and as if it were not there.
fn over_the_text(base: Au, wide: Au) -> (Au, Au) {
    let before = Au(0) - (base + wide) / 2;
    (before, Au(0) - wide - before)
}

/// The inline-blocks among a container's content slots, by element.
fn atomic_lookup(
    tree: &FragmentTree,
    tables: &Tables,
    slots: &[Option<FragmentId>],
) -> std::collections::BTreeMap<NodeId, FragmentId> {
    let mut out = std::collections::BTreeMap::new();
    for kid in slots.iter().flatten() {
        if tables.atomic.get(kid.index()).copied().flatten().is_some()
            && let Some(node) = tree.get(*kid).and_then(|f| f.node)
        {
            out.insert(node, *kid);
        }
    }
    out
}

/// The baseline of an inline-block, from the top of its border box (CSS 2.1
/// §10.8.1): that of its last in-flow line box, or `None` (the bottom margin
/// edge, which the caller knows) when it has none or its `overflow` is not
/// `visible`. Iterative; does not descend into
/// the children of a line (the inline-blocks sitting on it have lines of their
/// own, which are not this box's).
fn atomic_baseline(
    tree: &FragmentTree,
    tables: &Tables,
    root: FragmentId,
    clips: bool,
) -> Option<Au> {
    if clips {
        return None;
    }
    let mut last: Option<Au> = None;
    let mut stack = vec![(root, Au(0))];
    while let Some((id, top)) = stack.pop() {
        let Some(f) = tree.get(id) else { continue };
        let here = if id == root {
            top
        } else if tables.is_away(id) {
            continue;
        } else {
            top + f.block_offset
        };
        match f.kind {
            FragmentKind::Line => last = Some(here + f.baseline),
            // A form control's own, or a flex container's.
            FragmentKind::Block if id == root && f.baseline != Au(0) => return Some(f.baseline),
            // A control in it that is a block has its line in it, which it draws itself.
            FragmentKind::Block if f.baseline != Au(0) && tree.children(id).is_empty() => {
                last = Some(here + f.baseline);
            }
            // One in it that cuts off what is in it stands for it with its lower margin
            // (css-inline-3, section 3.4).
            FragmentKind::Block if id != root && tables.cut.get(id.index()) == Some(&true) => {
                let margin = tables.edges.get(id.index()).map(|e| e.margin.block_end);
                last = Some(here + f.size.block + margin.unwrap_or(Au(0)));
            }
            FragmentKind::Block | FragmentKind::AnonymousBlock => {
                for kid in tree.children(id).iter().rev() {
                    stack.push((*kid, here));
                }
            }
            FragmentKind::Inline { .. } => {}
        }
    }
    last
}

/// The first baseline in `root`, from the top of its border box (css-align-3 section 9.1):
/// of its first line, or of the first flex container or form control in it. What is out of
/// the flow has none to give, nor has a picture.
fn first_baseline(tree: &FragmentTree, tables: &Tables, root: FragmentId) -> Option<Au> {
    let mut stack = vec![(root, Au(0))];
    while let Some((id, top)) = stack.pop() {
        let Some(f) = tree.get(id) else { continue };
        let here = if id == root {
            top
        } else if tables.is_away(id) {
            continue;
        } else {
            top + f.block_offset
        };
        match f.kind {
            FragmentKind::Line => return Some(here + f.baseline),
            FragmentKind::Block if f.baseline != Au(0) => return Some(here + f.baseline),
            FragmentKind::Block | FragmentKind::AnonymousBlock => {
                for kid in tree.children(id).iter().rev() {
                    stack.push((*kid, here));
                }
            }
            FragmentKind::Inline { .. } => {}
        }
    }
    None
}

/// Whether a box that its height makes as wide as it is, is wider for what is in it.
fn minds_inside(style: &ComputedValues) -> bool {
    use style::values::computed::{Overflow, Size};
    matches!(style.clone_min_width(), Size::Auto) && style.clone_overflow_x() == Overflow::Visible
}

/// How wide a box is at least, without what is around its content, that has its width from its
/// height: as wide as the longest thing in it, unless its style says something else or that is
/// cut (css-sizing-4, section 5.3).
pub(crate) fn least_inside(
    dom: px_css::view::Dom<'_>,
    arena: &Arena,
    node: NodeId,
    style: &ComputedValues,
) -> Au {
    if !minds_inside(style) {
        return Au(0);
    }
    let inside = partition_content(dom, arena, node);
    if inside.is_empty() {
        return Au(0);
    }
    intrinsic_walk(dom, arena, node, true, Some(inside)).min
}

/// Whether what is in a box with a shape makes it taller than that says (css-sizing-4,
/// section 5.3).
fn grows(style: &ComputedValues) -> bool {
    use style::values::computed::{Overflow, Size};
    matches!(style.clone_min_height(), Size::Auto) && style.clone_overflow_y() == Overflow::Visible
}

/// What the box of a fragment `height` tall was laid out with.
fn had(tables: &Tables, fragment: FragmentId, height: Au) -> Option<Had> {
    let i = fragment.index();
    Some(Had {
        height: height - tables.edges.get(i)?.block_surround(),
        definite: tables.percent_basis.get(i)?.is_some(),
        again: *tables.again.get(i)?,
        content: *tables.by_content.get(i)?,
    })
}

/// Enter the items in these slots of a container once more, and then leave it again.
fn lay_again(
    stack: &mut Vec<Step>,
    tables: &Tables,
    container: FragmentId,
    again: &[(usize, NodeId)],
) {
    let Some(blocks) = tables.blocks.get(container.index()).copied().flatten() else {
        return;
    };
    stack.push(Step::Exit {
        fragment: container,
    });
    stack.extend(again.iter().map(|(slot, node)| Step::Enter {
        node: *node,
        parent: container,
        slot: *slot,
        blocks,
    }));
}

/// Do the box `kid` again, that of `node` in a slot of a container, with `floats` around it.
#[allow(clippy::too_many_arguments)]
fn do_among(
    stack: &mut Vec<Step>,
    tables: &mut Tables,
    relay: &mut Relay,
    (container, slot): (FragmentId, usize),
    (kid, node): (FragmentId, NodeId),
    style: Option<&ComputedValues>,
    floats: FloatContext,
    keep: bool,
) {
    let i = kid.index();
    if let Some(width) = tables.padding_box_inline.get(i) {
        relay.see(node, floats.clone(), *width);
    }
    if tables.copied.get(i).copied().unwrap_or(false) {
        // There is nothing left to break its lines from.
        let Some(blocks) = tables.blocks.get(container.index()).copied().flatten() else {
            return;
        };
        relay.surround(node, floats);
        stack.push(Step::Enter {
            node,
            parent: container,
            slot,
            blocks,
        });
        return;
    }
    if let Some(s) = tables.surrounded.get_mut(i) {
        *s = Some(floats);
    }
    if keep {
        stack.push(Step::Done { fragment: kid });
    }
    if style.is_some_and(|s| is_positioned(s) || px_css::paint::contains_fixed(s)) {
        stack.push(Step::Settle { fragment: kid });
    }
    stack.push(Step::Exit { fragment: kid });
}

/// Finish a grid container: lay its anonymous items out, then hand the rest to the
/// grid, which sizes the rows and positions every item (css-grid-1 section 11).
///
/// A grid container is a formatting-context root: its children's margins neither
/// collapse with its own nor escape it, so its collapsed margins are just its own.
///
/// Returns the items that have to be laid out again first, by slot.
fn exit_grid(
    tree: &mut FragmentTree,
    tables: &mut Tables,
    (fragment, legend): (FragmentId, Option<usize>),
    container: &mut grid::Container,
    relay: &mut Relay,
    style: &dyn Fn(NodeId) -> Option<style::servo_arc::Arc<ComputedValues>>,
) -> Vec<(usize, NodeId)> {
    let slots = tables
        .pending
        .get(fragment.index())
        .cloned()
        .unwrap_or_default();
    let edges = tables
        .edges
        .get(fragment.index())
        .copied()
        .unwrap_or(Edges::ZERO);
    let origin_inline = edges.border.inline_start + edges.padding.inline_start;
    let origin_block = edges.border.block_start + edges.padding.block_start;
    let origin = (origin_inline, origin_block);
    let no_floats = crate::float::FloatContext::new();
    let owner = tree.get(fragment).and_then(|f| f.node);
    let mut facts = Vec::new();
    let mut out_of_flow = Vec::new();

    for (slot, kid) in slots.iter().enumerate() {
        let Some(kid) = kid.filter(|_| legend != Some(slot)) else {
            continue;
        };
        let kid_edges = tables
            .edges
            .get(kid.index())
            .copied()
            .unwrap_or(Edges::ZERO);
        if tables
            .absolute
            .get(kid.index())
            .is_some_and(Option::is_some)
        {
            // The static position of an absolutely positioned child of a grid
            // container is as if that were one area (section 9.1): from its start here.
            if let Some(f) = tree.get_mut(kid) {
                f.inline_offset = origin_inline + kid_edges.margin.inline_start;
                f.block_offset = origin_block + kid_edges.margin.block_start;
            }
            out_of_flow.push(kid);
            continue;
        }
        if let Some(run) = tables.anonymous_run(tree, kid) {
            let width = container
                .item_inline(slot)
                .map_or(Au(0), |i| i.content_inline);
            let mut wrapped = Vec::new();
            let height = place_run(
                tree,
                &mut wrapped,
                &run,
                &no_floats,
                width,
                Au(0),
                Au(0),
                Au(0),
                &*tables,
                &std::collections::BTreeMap::new(),
            );
            tree.set_children(kid, &wrapped);
            if let Some(f) = tree.get_mut(kid) {
                f.size.inline = width;
                f.size.block = height;
            }
        }
        let (height, node) = tree
            .get(kid)
            .map_or((Au(0), None), |f| (f.size.block, f.node));
        let mut natural = Natural {
            height,
            margin: (kid_edges.margin.block_start, kid_edges.margin.block_end),
            border_padding: kid_edges.block_surround(),
            first: first_baseline(tree, tables, kid),
            content: tables.by_content.get(kid.index()).copied().flatten(),
        };
        let who = node.map(Who::Element);
        let who = who.or_else(|| owner.map(|o| Who::Text(o, slot)));
        let width = container.item_inline(slot).map(|i| i.content_inline);
        if let (Some(who), Some(width)) = (who, width) {
            if tables.again.get(kid.index()).is_some_and(|a| *a) {
                // It is as tall as it was told to be.
                natural = relay.natural(who, width).unwrap_or(natural);
            } else {
                relay.note(who, width, natural);
            }
        }
        let shares = who.zip(width).and_then(|(w, width)| relay.shares(w, width));
        facts.push(grid::Kid {
            slot,
            shares,
            natural,
        });
    }
    let own_width = tables.inline_sizes.get(fragment.index()).copied();
    if let (Some(node), Some(width), Some(shares)) = (owner, own_width, container.shares(&facts)) {
        relay.note_shares(node, width, shares);
    }

    let grid::Finished {
        height: content,
        placed,
        rows,
        ends,
        sizes,
        first,
    } = container.finish(&facts, origin);
    let at = |slot: usize| slots.get(slot).copied().flatten();
    let mut again = Vec::new();
    for p in &placed {
        let Some(f) = at(p.slot).and_then(|k| Some((k, *tree.get(k)?))) else {
            continue;
        };
        let (Some(node), Some(had)) = (f.1.node, had(tables, f.0, f.1.size.block)) else {
            continue;
        };
        let news = p.rows.clone().is_some_and(|r| relay.lend_rows(node, r));
        let needed = || style(node).is_some_and(|s| relay.needed(node, &s, had, p.stated));
        if !had.again && (news || needed()) {
            relay.state(node, p.stated);
            again.push((p.slot, node));
        }
    }
    if !again.is_empty() {
        return again;
    }
    let mut children = Vec::with_capacity(placed.len() + out_of_flow.len());
    for p in &placed {
        let Some(kid) = at(p.slot) else { continue };
        if let Some(f) = tree.get_mut(kid) {
            f.size.block = p.block;
            (f.inline_offset, f.block_offset) = p.at;
        }
        tables.grid_areas.insert(kid, p.area);
        tables.know(kid, p.stated);
        children.push(kid);
    }
    let around = owner.and_then(style);
    for id in &out_of_flow {
        let own = tree.get(*id).and_then(|f| f.node).and_then(style);
        if let (Some(around), Some(own), Some(width)) = (&around, own, own_width) {
            tables.rest(*id, grid::rests(around, &own, (width, content)));
        }
    }
    children.extend(out_of_flow);
    tree.set_children(fragment, &children);
    let above = edges.padding.block_start;
    let rows = rows
        .iter()
        .map(|(top, bottom)| (above + *top, above + *bottom));
    let (left, right, bottom) = ends;
    let tracks = GridTracks {
        rows: rows.collect(),
        above,
        ends: (
            origin_inline + left - edges.padding.inline_start,
            origin_inline + right + edges.padding.inline_end,
            origin_block + bottom + edges.padding.block_end,
        ),
        sizes: std::sync::Arc::new(sizes),
    };
    tables.grid_tracks.insert(fragment, tracks);
    if let Some(f) = tree.get_mut(fragment) {
        f.size.block = content + edges.block_surround();
        f.baseline = first.map_or(Au(0), |b| origin_block + b);
    }
    if let Some(slot) = tables.collapsed_margins.get_mut(fragment.index()) {
        *slot = (edges.margin.block_start, edges.margin.block_end);
    }
    if let Some(slot) = tables.self_collapsing.get_mut(fragment.index()) {
        *slot = false;
    }
    Vec::new()
}

/// Whether this is `display: inline-grid`.
///
/// There is no inline-block layout to put an atomic inline into, so an
/// `inline-grid` is laid out as a block-level grid container with a shrink-to-fit
/// width, on a line of its own. Correct for the common case of one alone; a
/// second `inline-grid` beside it stacks instead of sitting on the same line.
fn is_inline_grid(style: &ComputedValues) -> bool {
    use style::values::specified::box_::{DisplayInside, DisplayOutside};
    let display = style.clone_display();
    matches!(display.outside(), DisplayOutside::Inline)
        && matches!(display.inside(), DisplayInside::Grid)
}

/// Whether `height`, `min-height` or `max-height` has a percentage in it.
fn depends_on_containing_height(style: &ComputedValues) -> bool {
    use style::values::computed::{MaxSize, Size};
    let size = |s: Size| match s {
        Size::LengthPercentage(ref l) => l.0.has_percentage(),
        s => is_stretch(&s),
    };
    size(style.clone_height())
        || size(style.clone_min_height())
        || match style.clone_max_height() {
            MaxSize::LengthPercentage(ref l) => l.0.has_percentage(),
            max => matches!(max, MaxSize::Stretch | MaxSize::WebkitFillAvailable),
        }
}

/// Whether this box is `position: fixed`.
fn is_fixed(style: &ComputedValues) -> bool {
    use style::computed_values::position::T as Position;
    matches!(style.clone_position(), Position::Fixed)
}

/// Whether this box is taken out of flow by `position` (§9.6): `absolute`, and
/// `fixed`, which differs in its containing block (see [`Blocks`]).
pub(crate) fn is_absolutely_positioned(style: &ComputedValues) -> bool {
    use style::computed_values::position::T as Position;
    matches!(style.clone_position(), Position::Absolute | Position::Fixed)
}

/// The shift a box inherits from relatively positioned *inline* ancestors.
///
/// An inline element has no fragment of its own, so `position: relative` on a
/// `<span>` cannot shift anything directly. What it can do, and what CSS 2.1
/// 9.2.1.1 requires of a span that contains blocks, is move the block-level boxes
/// that interrupt it: they are its continuation. This walks from `node` up to the
/// nearest ancestor with a box and sums the `left`/`top` (or negated `right`/
/// `bottom`) of every relative inline element on the way. Percentages in the block
/// axis resolve to zero, as for a block (the height is not known here).
///
/// Inline text that is *not* inside such a block box is still not shifted: that is
/// the remaining inline-box gap (docs/backlog.md).
fn inline_relative_shift(
    arena: &Arena,
    dom: px_css::view::Dom<'_>,
    node: NodeId,
    containing: Au,
) -> (Au, Au) {
    let (mut inline, mut block) = (Au(0), Au(0));
    let mut at = arena.get(node).and_then(|n| n.parent());
    while let Some(id) = at {
        let Some(style) = computed_style(dom, id) else {
            break;
        };
        if !is_in_the_text(&style) {
            break;
        }
        let own = relative_shift(&style, containing);
        inline += own.0;
        block += own.1;
        at = arena.get(id).and_then(|n| n.parent());
    }
    (inline, block)
}

/// How far an inline element asks to be drawn from its place (§9.4.3).
fn relative_shift(style: &ComputedValues, containing: Au) -> (Au, Au) {
    if !is_relatively_positioned(style) {
        return (Au(0), Au(0));
    }
    let of = |start: Option<Au>, end: Option<Au>| match (start, end) {
        (Some(start), _) => start,
        (None, Some(end)) => Au(0) - end,
        (None, None) => Au(0),
    };
    let across = |inset| inline_inset(inset, containing);
    (
        of(across(&style.clone_left()), across(&style.clone_right())),
        of(
            block_inset(&style.clone_top()),
            block_inset(&style.clone_bottom()),
        ),
    )
}

/// Whether this box is `position: relative`, and so shifted after layout (§9.4.3).
pub(crate) fn is_relatively_positioned(style: &ComputedValues) -> bool {
    use style::computed_values::position::T as Position;
    matches!(style.clone_position(), Position::Relative)
}

/// A row that is positioned, or a group of rows, moves with its cells and contains what is
/// absolutely positioned in them (css-position-3 sections 2.1 and 3.4): what makes a link in
/// a cell one for the whole row. Say so for those of the table at `table`.
fn rows_contain(
    dom: px_css::view::Dom<'_>,
    tables: &mut Tables,
    state: &crate::table::State,
    boxes: &mut Map<NodeId, FragmentId>,
    table: FragmentId,
    outer: Blocks,
) {
    let (parts, wide) = state.parts(table);
    for part in parts {
        let at = part.fragment.index();
        tables.grow_to(at);
        let mut blocks = tables.blocks_in(part.around, outer);
        let style = part.node.and_then(|n| computed_style(dom, n));
        if let (Some(node), Some(style)) = (part.node, style) {
            let all = px_css::paint::contains_fixed(&style);
            if all || is_positioned(&style) {
                boxes.insert(node, part.fragment);
                tables.settles.entry(table).or_default().push(part.fragment);
                blocks.absolute = part.fragment;
            }
            if all {
                blocks.fixed = part.fragment;
            }
            if is_relatively_positioned(&style) {
                let across = |inset| inline_inset(inset, wide);
                tables.relative[at] = Some(RelativeOffsets {
                    inline_start: across(&style.clone_left()),
                    inline_end: across(&style.clone_right()),
                    top: style.clone_top(),
                    bottom: style.clone_bottom(),
                    inherited: (Au(0), Au(0)),
                });
            }
        }
        tables.padding_box_inline[at] = wide;
        tables.blocks[at] = Some(blocks);
    }
}

/// Whether this box is a containing block for absolutely positioned descendants.
///
/// §10.1: anything but `static`. `position: relative` with no offsets does nothing
/// visible and is written on a great many pages for exactly this effect — which is
/// the whole of what `relative` does here, because §9.4.3's *offsets* are not
/// implemented for inline content (see `apply_relative` for blocks). They are two lines for a block box and not implementable at all
/// for an inline one until there are inline boxes to shift, and shipping the
/// block half alone made a reference whose `<div>` moved disagree with a test
/// whose `<span>` did not. `docs/backlog.md` has it.
pub(crate) fn is_positioned(style: &ComputedValues) -> bool {
    use style::computed_values::position::T as Position;
    !matches!(style.clone_position(), Position::Static)
}

/// §10.3.7's width for an absolutely positioned, non-replaced box.
///
/// The section is one equation:
///
/// > `left + margin-left + border-left + padding-left + width + padding-right +
/// > border-right + margin-right + right = width of containing block`
///
/// with the rule that exactly one unknown can be solved for. Three cases matter:
///
/// - `width` stated — it is used, whatever `left` and `right` say. Over-constrained
///   is resolved by ignoring `right` (§10.3.7's last rule, for `direction: ltr`).
/// - `left` and `right` both stated, `width` auto — the equation gives the width,
///   which is how a `left: 0; right: 0` box stretches.
/// - otherwise — shrink-to-fit, §10.3.7's second rule, the same rule a float uses.
///
/// `fills` says whether it is to take the room between `left` and `right`.
fn absolute_inline_size(
    (style, fills): (&ComputedValues, bool),
    (containing, confined): (Au, Option<Au>),
    edges: &Edges,
    intrinsic: Intrinsic,
) -> Au {
    if let Some(width) = definite_inline_size(
        style,
        Some(containing),
        edges.border.inline_sum() + edges.padding.inline_sum(),
    ) {
        return width.max(Au(0));
    }

    let surround = edges.inline_surround();
    let left = inline_inset(&style.clone_left(), containing);
    let right = inline_inset(&style.clone_right(), containing);

    let keyword = intrinsic_width_keyword(style);
    let room = confined.unwrap_or(containing);
    let available = (room - left.unwrap_or(Au(0)) - right.unwrap_or(Au(0)) - surround).max(Au(0));
    if left.is_some() && right.is_some() && keyword.is_none() && fills {
        return available;
    }

    // Shrink-to-fit against what is left after the stated offset, which is the
    // available width §10.3.7 names.
    intrinsic_width(
        keyword.unwrap_or(WidthKeyword::Fit),
        intrinsic.within(surround),
        available,
    )
}

/// How tall `node` is by what is around it, for how wide it wants to be.
fn height_around(dom: px_css::view::Dom<'_>, arena: &Arena, node: NodeId) -> Option<Au> {
    crate::pass::height(node, || crate::shape::definite_height(dom, arena, node))
}

/// The width a sizing keyword gives (css-sizing-3 section 3.1), of content that is
/// `sizes` wide where there is `available` room.
fn intrinsic_width(keyword: WidthKeyword, sizes: Intrinsic, available: Au) -> Au {
    match keyword {
        WidthKeyword::Min => sizes.min,
        WidthKeyword::Max => sizes.max,
        WidthKeyword::Fit => shrink_to_fit(sizes, available),
        WidthKeyword::FitContent(limit) => {
            shrink_to_fit(sizes, limit.min(available).max(sizes.min))
        }
        WidthKeyword::Fill => available,
    }
}

/// The width that a word for one gives a box whose content is `sizes` wide.
pub(crate) fn width_by_word(style: &ComputedValues, sizes: Intrinsic, room: Au) -> Option<Au> {
    let word = intrinsic_width_keyword(style)?;
    Some(intrinsic_width(word, sizes, room))
}

/// An inline-axis inset (`left`, `right`), resolved, or `None` for `auto`.
///
/// The `anchor()` forms return `None` too. They are css-anchor-position-1, they
/// need a layout pass that resolves against another element's box, and treating
/// one as `auto` puts the box at its static position rather than somewhere
/// arbitrary — which is the least wrong of the available answers and is named
/// rather than reached by a `_` arm.
fn inline_inset(inset: &style::values::computed::Inset, containing: Au) -> Option<Au> {
    use style::values::computed::Inset;
    match inset {
        Inset::LengthPercentage(lp) => Some(lp.to_used_value(containing)),
        Inset::Auto
        | Inset::AnchorFunction(_)
        | Inset::AnchorSizeFunction(_)
        | Inset::AnchorContainingCalcFunction(_) => None,
    }
}

/// A block-axis inset (`top`, `bottom`), resolved, or `None`.
///
/// A percentage needs the containing block's *height*, which is `auto` while its
/// content is being measured, so `maybe_to_used_value(None)` declines it — the
/// same rule §10.7 applies to a percentage `min-height`.
fn block_inset(inset: &style::values::computed::Inset) -> Option<Au> {
    block_inset_in(inset, None)
}

/// [`block_inset`] against a known containing-block height, which the absolute
/// placement pass has and the main traversal does not.
fn block_inset_in(inset: &style::values::computed::Inset, basis: Option<Au>) -> Option<Au> {
    use style::values::computed::Inset;
    match inset {
        Inset::LengthPercentage(lp) => lp.maybe_to_used_value(basis),
        Inset::Auto
        | Inset::AnchorFunction(_)
        | Inset::AnchorSizeFunction(_)
        | Inset::AnchorContainingCalcFunction(_) => None,
    }
}

/// Which floats this box must clear, if any (§9.5.2).
fn clear_side(style: &ComputedValues) -> Option<crate::float::ClearSide> {
    use style::computed_values::clear::T as Clear;
    match style.clone_clear() {
        // The logical spellings collapse onto the physical ones for the same
        // reason they do in `float_side`: this phase's inline axis is
        // left-to-right everywhere.
        Clear::Left | Clear::InlineStart => Some(crate::float::ClearSide::Start),
        Clear::Right | Clear::InlineEnd => Some(crate::float::ClearSide::End),
        Clear::Both => Some(crate::float::ClearSide::Both),
        Clear::None => None,
    }
}

/// Which edge this box floats to, if it floats at all (§9.5).
fn float_side(style: &ComputedValues) -> Option<crate::float::FloatSide> {
    use style::computed_values::float::T as Float;
    match style.clone_float() {
        // The logical spellings map straight across because this phase treats the
        // inline axis as left-to-right everywhere -- `crate::geom`'s whole
        // vocabulary does. Under `direction: rtl` `left` and `inline-start` are
        // opposite edges and this is wrong for both; bidi is Phase 9's, and
        // collapsing them here is the same simplification the rest of the crate
        // already makes rather than a new one.
        Float::Left | Float::InlineStart => Some(crate::float::FloatSide::Start),
        Float::Right | Float::InlineEnd => Some(crate::float::FloatSide::End),
        Float::None => None,
    }
}

/// Partition `node`'s content into runs of inline content and block-level boxes.
///
/// CSS 2.1 §9.2.1.1, and the one walk that used to be two: an earlier version
/// collected *all* of a container's inline text into a single run laid out before
/// *all* of its block children, so `<div>one<p>two</p>three</div>` laid out
/// "onethree" above the paragraph. Document order was lost, and no anonymous box
/// was generated because nothing recorded that the content was mixed.
///
/// Flattens through non-block-level elements: an inline `<span>`'s text belongs to
/// the run it sits in, and a block-level element *inside* that span ends the run
/// and becomes an item of its own. That is the block-in-inline case, and it is
/// where most of the vendored CSS2 reftests that exercise anonymous boxes live.
/// Flattened does not mean forgotten: the run keeps each inline element as an
/// [`crate::inline::InlineBox`] and tags every piece of text with the element it
/// is in, so the lines can be coloured, sized and decorated per element. A span a
/// block interrupts is closed in the run before the block and reopened (without
/// its start edge) in the run after it.
///
/// Iterative, and a pre-order walk so the items come out in document order.
fn partition_content(dom: px_css::view::Dom<'_>, arena: &Arena, node: NodeId) -> Vec<Content> {
    // A replaced element's children are not rendered content (an inline `<svg>`
    // is drawn as a picture; what is inside it is that picture's business).
    if crate::replaced::is_replaced(node) {
        return Vec::new();
    }
    partition_nodes(dom, arena, node, children_in_order(arena, node))
}

/// [`partition_content`] over an explicit list of sibling nodes, which belong to
/// `node`'s box for the purposes of style and white-space (an anonymous table
/// cell's content is a run of its table's children).
pub(crate) fn partition_nodes(
    dom: px_css::view::Dom<'_>,
    arena: &Arena,
    node: NodeId,
    nodes: Vec<NodeId>,
) -> Vec<Content> {
    enum Visit {
        Node(NodeId),
        /// The end of the element whose box was opened last.
        Close,
    }
    let mut out = Vec::new();
    // Inline content is white-space processed with its container's `white-space`
    // (and each element's own, for its own text).
    let (white_space, drop_blank) = container_white_space(dom, node);
    let base = computed_style(dom, node).map_or_else(crate::text::TextStyle::initial, |s| {
        crate::text::TextStyle::of(&s)
    });
    let mut builder = RunBuilder {
        run: crate::inline::InlineRunData::default(),
        open: Vec::new(),
        turns: Vec::new(),
        base,
        base_deco: propagated_decoration(dom, arena, node),
        container: node,
        white_space,
    };
    let mut stack: Vec<Visit> = nodes.into_iter().rev().map(Visit::Node).collect();
    // The text that a first letter is of, and how much of it that is.
    let lettered = |n: NodeId| {
        let upto = px_css::generated::letter_of(arena, n)?;
        let id = arena.get(n)?.next_sibling()?;
        Some((arena.get(id)?.text()?, id, upto))
    };

    while let Some(visit) = stack.pop() {
        let id = match visit {
            Visit::Node(id) => id,
            Visit::Close => {
                builder.close_top();
                continue;
            }
        };
        let Some(current) = arena.get(id) else {
            continue;
        };

        if current.element_name().is_some() {
            let style = computed_style(dom, id);
            // `display: none` generates no box and no *content* -- neither the
            // element nor its descendants (§9.2.4). Flattening through it the way
            // an inline element is flattened through put the UA sheet's
            // `title { display: none }` text into an anonymous block at the top of
            // every document in the reftest corpus, which is how this was found:
            // a test whose title was longer than its reference's laid out a wider
            // first line and failed on a string neither document renders.
            if style.as_ref().is_some_and(|s| is_display_none(s)) {
                continue;
            }
            // Out-of-flow boxes are block-level (stylo blockifies both, §9.7)
            // but neither ends the run nor forces an anonymous box: §9.2.1.1 is
            // about in-flow block-level content.
            //
            // Absolute is tested before float because `position: absolute` wins:
            // §9.7 computes `float` to `none` on an absolutely positioned box, and
            // relying on stylo having done that would make the order here look
            // arbitrary when it is not.
            if let Some(s) = style.as_ref().filter(|s| is_absolutely_positioned(s)) {
                if drop_blank {
                    // Text before and after it is not one text (css-flexbox-1, section 4).
                    builder.flush(&mut out, drop_blank);
                }
                builder.run.asides.push(crate::inline::Aside {
                    node: id,
                    offset: builder.run.text.len(),
                    on_line: was_inline(s),
                });
                out.push(Content::Absolute(id));
                continue;
            }
            if style.as_ref().is_some_and(|s| float_side(s).is_some()) {
                if drop_blank {
                    builder.flush(&mut out, drop_blank);
                }
                out.push(Content::Float(id));
                continue;
            }
            // `<br>`: a forced line break (§9.4.2), whatever its `display`. In a flex or
            // grid container it is part of the text there.
            if current
                .element_name()
                .is_some_and(|q| q.local.as_ref() == "br")
            {
                builder.line_break(id);
                continue;
            }
            if style.as_ref().is_some_and(|s| is_block_level(s)) {
                builder.flush(&mut out, drop_blank);
                out.push(Content::Block(id));
                continue;
            }
            // A table-internal box outside a table (§17.2.1): it and the siblings
            // that belong with it become one anonymous table, entered at its first
            // box. The rest of the run is consumed here.
            if style.as_ref().is_some_and(|s| crate::table::is_internal(s)) {
                builder.flush(&mut out, drop_blank);
                for _ in 1..crate::table::internal_run(dom, arena, id).len() {
                    stack.pop();
                }
                out.push(Content::Block(id));
                continue;
            }
            if style
                .as_ref()
                .is_some_and(|s| is_inline_block(s) || crate::replaced::is_atomic_inline(id, s))
            {
                match builder.annotated(arena, id) {
                    Some(base) => {
                        let wide = intrinsic_inline_size(dom, arena, id).max;
                        builder.annotate(id, base, wide);
                    }
                    None => builder.atomic(id),
                }
                out.push(Content::InlineBlock(id));
                continue;
            }
            let opened = builder.open_element(id, style.as_deref(), is_html(arena, id, "wbr"));
            if opened {
                stack.push(Visit::Close);
            }
            if let Some((text, whole, upto)) = lettered(id) {
                builder.text(text, whole, (0, upto));
            }
            // An `<img>` whose picture is not available shows its `alt` text.
            if let Some(alt) = crate::replaced::alt_text(id, current) {
                builder.stands_for(&alt, id);
            }
            for kid in children_in_order(arena, id).into_iter().rev() {
                stack.push(Visit::Node(kid));
            }
            continue;
        }

        if let Some(text) = current.text() {
            // Its first letter may be an element of its own, right before it.
            let had = current
                .prev_sibling()
                .and_then(|l| px_css::generated::letter_of(arena, l));
            builder.text(text, id, (had.unwrap_or(0), text.len()));
        }
    }
    if let Some((text, id, upto)) = lettered(node) {
        builder.text(text, id, (0, upto));
    }
    builder.flush(&mut out, drop_blank);
    // An empty text that the reader can write has a line for the caret.
    if out.is_empty() && !drop_blank && px_dom::is_editing_host(arena, node) {
        builder.line_break(node);
        builder.flush(&mut out, drop_blank);
    }
    out
}

/// Whether an element is a stretch of the text it is in, with no box that holds what is in
/// it.
fn is_in_the_text(style: &ComputedValues) -> bool {
    use style::values::specified::box_::{DisplayInside, DisplayOutside};
    let display = style.clone_display();
    match display.inside() {
        DisplayInside::Flow => matches!(display.outside(), DisplayOutside::Inline),
        inside => matches!(inside, DisplayInside::Contents),
    }
}

/// Whether this box is an `inline-block`: a block container that sits on a line
/// as one atomic inline (CSS 2.1 §9.2.2, §10.3.9).
pub(crate) fn is_inline_block(style: &ComputedValues) -> bool {
    use style::values::specified::box_::{DisplayInside, DisplayOutside};
    let display = style.clone_display();
    matches!(display.outside(), DisplayOutside::Inline)
        && matches!(
            display.inside(),
            DisplayInside::FlowRoot
                | DisplayInside::Flex
                | DisplayInside::Grid
                | DisplayInside::Table
        )
}

/// Whether a box that is out of the flow, which makes a block of it, would be on a line.
fn was_inline(style: &ComputedValues) -> bool {
    let display = style.get_box().original_display;
    display.outside() == style::values::specified::box_::DisplayOutside::Inline
}

/// The run being accumulated by [`partition_content`].
struct RunBuilder {
    run: crate::inline::InlineRunData,
    /// Indices into `run.boxes` of the inline elements open right now.
    open: Vec<usize>,
    /// What ends the text of each of those.
    turns: Vec<&'static str>,
    /// The container's own text style, for text with no element in between.
    base: crate::text::TextStyle,
    /// The `text-decoration` lines the container's own text has: its own and those
    /// propagated down to it.
    base_deco: crate::text::Deco,
    container: NodeId,
    white_space: crate::text::WhiteSpace,
}

/// The `text-decoration` lines that apply to the text directly in `node`'s block
/// container: `node`'s own, and those of each ancestor it is an in-flow block
/// descendant of (CSS Text Decoration 3, section 2). The walk stops after an
/// ancestor that is out of flow, floated, or an atomic inline: decorations do not
/// propagate into those.
fn propagated_decoration(
    dom: px_css::view::Dom<'_>,
    arena: &Arena,
    node: NodeId,
) -> crate::text::Deco {
    let mut found = crate::text::Deco::default();
    let mut at = Some(node);
    while let Some(id) = at {
        let Some(style) = computed_style(dom, id) else {
            break;
        };
        // The innermost declaration wins, so an outer one only fills what is empty.
        let outer = crate::text::Deco::default().with(&style, id);
        found = crate::text::Deco {
            under: found.under.or(outer.under),
            over: found.over.or(outer.over),
            through: found.through.or(outer.through),
            pin: crate::text::Pin::None,
        };
        if is_absolutely_positioned(&style)
            || float_side(&style).is_some()
            || is_inline_block(&style)
        {
            break;
        }
        at = arena.get(id).and_then(px_dom::Node::parent);
    }
    found
}

impl RunBuilder {
    /// The text style, colour node and `vertical-align` raise of the innermost
    /// element.
    fn current(&self) -> (crate::text::TextStyle, NodeId, Au, crate::text::Deco) {
        match self.open.last().and_then(|i| self.run.boxes.get(*i)) {
            Some(b) => (b.text, b.node, b.raise, b.deco),
            None => (self.base, self.container, Au(0), self.base_deco),
        }
    }

    /// These bytes of the text of a node.
    fn text(&mut self, raw: &str, whose: NodeId, (start, end): (usize, usize)) {
        let (style, node, raise, deco) = self.current();
        let ws = style.breaking.white_space;
        let part = raw.get(start..end).unwrap_or_default();
        let parts = style.parts(part);
        for (i, (at, style)) in parts.iter().enumerate() {
            let to = parts.get(i + 1).map_or(part.len(), |n| n.0);
            self.run.begin_node(whose, *style, (start + at, start + to));
            let piece = part.get(*at..to).unwrap_or_default();
            self.run
                .push_text(piece, ws, *style, Some(node), raise, deco);
        }
    }

    /// The text that stands for a picture.
    fn stands_for(&mut self, alt: &str, picture: NodeId) {
        let (style, node, raise, deco) = self.current();
        let ws = style.breaking.white_space;
        self.run.begin_thing(picture);
        self.run.push_text(alt, ws, style, Some(node), raise, deco);
    }

    fn line_break(&mut self, br: NodeId) {
        let (style, node, raise, deco) = self.current();
        self.run.begin_thing(br);
        self.run
            .push_char(crate::inline::LINE_BREAK, style, Some(node), raise, deco);
        let at = self.run.text.len() - crate::inline::LINE_BREAK.len_utf8();
        self.run.breaks.push((at, br));
    }

    fn atomic(&mut self, node: NodeId) {
        let (style, owner, raise, _) = self.current();
        // An atomic inline's own text is not decorated by the line around it.
        self.run.push_atomic(
            node,
            style,
            Some(owner),
            raise,
            crate::text::Deco::default(),
        );
    }

    /// How wide the text is that `rt` says how to read, if that is what it does: what is in
    /// the `<ruby>` around it since the last one.
    fn annotated(&self, arena: &Arena, rt: NodeId) -> Option<Au> {
        if !is_html(arena, rt, "rt") {
            return None;
        }
        let ruby = arena
            .get(rt)?
            .parent()
            .filter(|p| is_html(arena, *p, "ruby"))?;
        let of = self.run.boxes.get(*self.open.last()?)?;
        // One in another is only text: how wide it is is not found out on the way.
        let nested = || arena.descendants(rt).any(|n| is_html(arena, n, "ruby"));
        if of.node != ruby || of.start == self.run.text.len() || nested() {
            return None;
        }
        let (text, style) = (self.run.text.get(of.start..)?, of.text);
        let ranges = self.run.ranges.iter().filter(|r| r.end > of.start);
        let base = crate::inline::InlineRunData {
            text: text.to_owned(),
            ranges: ranges
                .map(|r| crate::text::StyleRange {
                    start: r.start.max(of.start) - of.start,
                    end: r.end - of.start,
                    ..*r
                })
                .collect(),
            ..Default::default()
        };
        Some(crate::inline::run_intrinsic(&base, style, &|_| Au(0)).1)
    }

    /// `rt` stands above the text since its `<ruby>` began or since the last one there, which
    /// is `base` wide. The two stay together, and where `rt` is the wider the text has room
    /// on both sides.
    fn annotate(&mut self, rt: NodeId, base: Au, wide: Au) {
        use crate::text::WhiteSpace;
        let Some(top) = self.open.last_mut() else {
            return;
        };
        let Some(of) = self.run.boxes.get_mut(*top) else {
            return;
        };
        // The element goes on after it as another part of itself.
        let mut next = of.clone();
        next.edges.margin.inline_start = Au(0);
        next.edges.border.inline_start = Au(0);
        next.edges.padding.inline_start = Au(0);
        let together = match of.text.breaking.white_space {
            WhiteSpace::Normal | WhiteSpace::Nowrap => WhiteSpace::Nowrap,
            _ => WhiteSpace::Pre,
        };
        let room = (wide - base).max(Au(0));
        of.text.breaking.white_space = together;
        of.edges.margin.inline_end = Au(0);
        of.edges.border.inline_end = Au(0);
        of.edges.padding.inline_start += room / 2;
        of.edges.padding.inline_end = room - room / 2;
        let from = of.start;
        for r in self.run.ranges.iter_mut().filter(|r| r.start >= from) {
            r.style.breaking.white_space = together;
        }
        let of = *top;
        self.atomic(rt);
        if let Some(a) = self.run.atomics.last_mut() {
            a.over = Some(base);
        }
        self.run.close(of);
        let index = self.run.open(next);
        if let Some(top) = self.open.last_mut() {
            *top = index;
        }
    }

    /// Open the inline box of `element`. False when it has no style (and so no
    /// box).
    fn open_element(
        &mut self,
        element: NodeId,
        style: Option<&ComputedValues>,
        gives: bool,
    ) -> bool {
        let Some(style) = style else {
            return false;
        };
        let contents = matches!(
            style.clone_display().inside(),
            style::values::specified::box_::DisplayInside::Contents
        );
        let edges = if contents {
            Edges::ZERO
        } else {
            resolve_edges(style, Au(0))
        };
        let decorated = !contents && px_css::paint::is_decorated(style);
        let text = crate::text::TextStyle::of(style);
        // `top` and `bottom` align a whole subtree to the line box, which is not
        // done for text: those, and `middle`, are `baseline` here. The shifts
        // (`sub`, `super`, lengths) add up down the tree.
        let (parent_text, _, parent_raise, parent_deco) = self.current();
        let above = text.metrics().baseline_in(text.line_height);
        let below = text.line_height - above;
        let parent = parent_text.metrics();
        // `own` shifts this box's baseline against its parent's (CSS 2.1 10.8.1). The
        // box is the inline box, `line-height` tall.
        let mut deco = parent_deco.with(style, element);
        let (own, base) = match crate::inline::vertical_align_of(style, text) {
            crate::inline::VAlign::Raise(r) => (r, parent_raise),
            crate::inline::VAlign::Middle => (
                parent_text.x_height() / 2 - (above - below) / 2,
                parent_raise,
            ),
            crate::inline::VAlign::TextTop => (parent.ascent - above, parent_raise),
            crate::inline::VAlign::TextBottom => (below - parent.descent, parent_raise),
            // The subtree is placed against the line box once its height is known:
            // its raise is kept relative to this box's own baseline.
            crate::inline::VAlign::Top => {
                deco.pin = crate::text::Pin::Top(self.run.boxes.len());
                (Au(0), Au(0))
            }
            crate::inline::VAlign::Bottom => {
                deco.pin = crate::text::Pin::Bottom(self.run.boxes.len());
                (Au(0), Au(0))
            }
        };
        let raise = base + own;
        let (across, down) = if contents {
            (Au(0), Au(0))
        } else {
            relative_shift(style, Au(0))
        };
        let (left, top) = self.run.moved;
        let moved = (left + across, top + down);
        let index = self.run.open(crate::inline::InlineBox {
            moved,
            gives,
            node: element,
            text,
            raise,
            deco,
            edges,
            decorated,
            holds: !contents && is_positioned(style),
            clones: !contents && px_css::lacking::clones(style),
            no_start: false,
            no_end: false,
            start: 0,
            end: 0,
        });
        self.open.push(index);
        self.run.moved = moved;
        let (begin, end) = crate::inline::turning(style);
        self.run.turn(begin, text, raise, deco);
        self.turns.push(end);
        true
    }

    fn close_top(&mut self) {
        if let Some(end) = self.turns.pop().filter(|end| !end.is_empty()) {
            let (style, _, raise, deco) = self.current();
            self.run.turn(end, style, raise, deco);
        }
        if let Some(i) = self.open.last().copied() {
            self.hold(i, true);
            self.run.close(i);
            self.open.pop();
        }
        let around = self.open.last().and_then(|i| self.run.boxes.get(*i));
        self.run.moved = around.map(|b| b.moved).unwrap_or_default();
    }

    /// Say that there is a line where box `i` is, if it has nothing but a side in it. With
    /// `ends` it is over here, and otherwise a block comes between.
    fn hold(&mut self, i: usize, ends: bool) {
        if self.run.is_hollow(i, ends) {
            let (style, _, raise, deco) = self.current();
            let mut held = [0; 4];
            let held = crate::inline::HOLDS.encode_utf8(&mut held);
            self.run.turn(held, style, raise, deco);
        }
    }

    /// End the run being accumulated, dropping it if it collapses to nothing.
    ///
    /// Whitespace is collapsed as the run is built so that a run of only
    /// whitespace between two block boxes -- the newline in
    /// `<div><p>a</p>\n<p>b</p></div>`, which every hand-written document has --
    /// does not generate an empty anonymous block between them. §9.2.1.1 says as
    /// much: white space that would collapse away generates no anonymous box.
    ///
    /// `drop_blank` is set for flex and grid containers, whose whitespace-only
    /// text is never rendered "even in the presence of `white-space: pre`"
    /// (css-flexbox-1 section 4; css-grid-1 section 6).
    ///
    /// Elements still open are closed in the finished run and reopened, without
    /// their start edge, in the next: the block that ended the run interrupts
    /// them (§9.2.1.1).
    fn flush(&mut self, out: &mut Vec<Content>, drop_blank: bool) {
        let templates: Vec<crate::inline::InlineBox> = self
            .open
            .iter()
            .filter_map(|i| self.run.boxes.get(*i).cloned())
            .collect();
        for i in self.open.clone().into_iter().rev() {
            self.hold(i, false);
            self.run.close(i);
            if let Some(b) = self.run.boxes.get_mut(i) {
                b.no_end = true;
            }
        }
        let mut done = std::mem::take(&mut self.run);
        done.finish(self.white_space);
        let blank = if drop_blank {
            let white =
                |c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}') || crate::inline::turns(c);
            done.atomics.is_empty() && done.text.chars().all(white)
        } else {
            done.is_blank(self.white_space)
        };
        if !blank {
            out.push(Content::InlineRun(done));
        }
        self.open.clear();
        for mut t in templates {
            t.no_start = true;
            t.no_end = false;
            self.run.moved = t.moved;
            let index = self.run.open(t);
            self.open.push(index);
        }
    }
}

/// `node`'s `white-space`, and whether it is a flex or grid container; `normal`
/// and no for a node with no computed style (the document).
pub(crate) fn container_white_space(
    dom: px_css::view::Dom<'_>,
    node: NodeId,
) -> (crate::text::WhiteSpace, bool) {
    computed_style(dom, node).map_or((crate::text::WhiteSpace::Normal, false), |s| {
        (
            crate::text::TextStyle::of(&s).breaking.white_space,
            crate::flex::is_flex_container(&s) || grid::is_grid_container(&s),
        )
    })
}

/// Every child of `node`, elements and text alike, in document order.
pub(crate) fn children_in_order(arena: &Arena, node: NodeId) -> Vec<NodeId> {
    let mut out = Vec::new();
    let Some(parent) = arena.get(node) else {
        return out;
    };
    let mut next = parent.first_child();
    while let Some(id) = next {
        let Some(child) = arena.get(id) else { break };
        out.push(id);
        next = child.next_sibling();
    }
    out
}

/// A box's intrinsic inline sizes: CSS 2.1 §10.3.5's two "preferred" widths.
///
/// - `max` is the **preferred width**: the width the box would take if nothing
///   ever wrapped. For text, the whole run on one line.
/// - `min` is the **preferred minimum width**: the narrowest the box can be
///   without its content overflowing. For text, the widest single word, because
///   §9.4.2 says a word wider than its line overflows rather than breaking.
///
/// Both are border-box sizes — margins, borders and padding included — because
/// that is what shrink-to-fit compares against the available width.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Intrinsic {
    pub(crate) min: Au,
    pub(crate) max: Au,
}

impl Intrinsic {
    /// Of the content of a box whose own margin, border and padding are `surround`: the
    /// walk counts the root's like any other box's.
    fn within(self, surround: Au) -> Self {
        Self {
            min: (self.min - surround).max(Au(0)),
            max: (self.max - surround).max(Au(0)),
        }
    }

    /// The other way round: with what is around the content.
    fn around(self, surround: Au) -> Self {
        Self {
            min: self.min + surround,
            max: self.max + surround,
        }
    }

    pub(crate) const ZERO: Self = Self {
        min: Au(0),
        max: Au(0),
    };
}

/// A block container part-way through having its intrinsic sizes computed.
struct IntrinsicFrame {
    /// Everything outside the content box along the inline axis.
    surround: Au,
    /// How wide its height makes the content box, at least.
    by_shape: Option<Au>,
    /// The widest contribution seen so far, from text or from a child.
    min: Au,
    max: Au,
    /// A row flex container's items sit side by side, so their contributions
    /// add (plus the gap between them) instead of taking the widest.
    sum_min: bool,
    sum_max: bool,
    /// Whether they are the items of a row.
    in_line: bool,
    gap: Au,
    count: u32,
    /// Set for a grid container: its items' intrinsic sizes are not folded into
    /// `min`/`max` (children of a grid do not stack) but kept, to be placed in
    /// tracks when the frame is combined.
    grid: Option<GridFrame>,
    /// The children whose sizes are still to come, in that order, and whether each is a
    /// box in the middle of a line.
    waiting: std::collections::VecDeque<(NodeId, bool)>,
    /// The sizes of the boxes in the middle of lines, and the lines they are in. How wide
    /// one can get is what it and the text around it come to together.
    atoms: std::collections::BTreeMap<NodeId, Intrinsic>,
    runs: Vec<(crate::inline::InlineRunData, crate::text::TextStyle)>,
    /// What there is in order, when some of it floats: that is beside the rest and not
    /// below it.
    beside: Vec<Beside>,
}

/// A part of a container that floats are in.
#[derive(Clone, Copy)]
enum Beside {
    Float(
        NodeId,
        crate::float::FloatSide,
        Option<crate::float::ClearSide>,
    ),
    /// A line, by its number among the runs.
    Text(usize),
    /// A block, and whether it takes more room for what floats beside it.
    Block(NodeId, bool, Option<crate::float::ClearSide>),
}

/// How wide what is in a container can get when nothing in it is broken: what floats is on
/// one line with the text around it, and one float beside another, up to one that has to be
/// below them.
fn widest_beside(parts: &[Beside], width: &dyn Fn(Beside) -> Au) -> Au {
    use crate::float::{ClearSide, FloatSide};
    let mut widest = Au(0);
    // What floats to either side, and the text of the line that is being made.
    let (mut left, mut right, mut line) = (Au(0), Au(0), Au(0));
    for part in parts {
        let own = width(*part);
        let clear = match part {
            Beside::Float(_, _, clear) | Beside::Block(_, _, clear) => *clear,
            Beside::Text(_) => None,
        };
        widest = widest.max(left + right + line);
        if matches!(clear, Some(ClearSide::Start | ClearSide::Both)) {
            left = Au(0);
        }
        if matches!(clear, Some(ClearSide::End | ClearSide::Both)) {
            right = Au(0);
        }
        match part {
            Beside::Float(_, FloatSide::Start, _) => left += own,
            Beside::Float(_, FloatSide::End, _) => right += own,
            Beside::Text(_) => line += own,
            Beside::Block(_, apart, _) => {
                widest = widest.max(if *apart { left + right + own } else { own });
                (left, right, line) = (Au(0), Au(0), Au(0));
            }
        }
    }
    widest.max(left + right + line)
}

/// What a grid container's frame collects while its items are measured.
struct GridFrame {
    contents: Vec<Content>,
    /// The items being measured, in the order their results will arrive.
    order: Vec<NodeId>,
    results: Vec<Intrinsic>,
    text: crate::text::TextStyle,
}

impl IntrinsicFrame {
    fn add(&mut self, min: Au, max: Au) {
        let gap = if self.count > 0 { self.gap } else { Au(0) };
        self.min = if self.sum_min {
            self.min + min + gap
        } else {
            self.min.max(min)
        };
        self.max = if self.sum_max {
            self.max + max + gap
        } else {
            self.max.max(max)
        };
        self.count += 1;
    }
}

/// One visit in the intrinsic walk.
enum IntrinsicStep {
    /// Measure this box's own text and schedule its block-level children.
    Descend(NodeId),
    /// Every child has contributed; fold the frame of this node into its parent.
    /// And whether that is all there is to its width, so that it can be kept.
    Combine(NodeId, bool),
}

/// CSS 2.1 §10.3.5: shrink-to-fit.
///
/// > `min(max(preferred minimum width, available width), preferred width)`
///
/// Used for a float with `width: auto`, which is the only box in this phase that
/// gets it — absolutely positioned boxes and inline-blocks are the other two and
/// neither is implemented.
pub(crate) fn shrink_to_fit(intrinsic: Intrinsic, available: Au) -> Au {
    let lower = if intrinsic.min > available {
        intrinsic.min
    } else {
        available
    };
    if lower < intrinsic.max {
        lower
    } else {
        intrinsic.max
    }
}

/// The intrinsic inline sizes of the box `node` generates.
///
/// A block container's children do not *sum* along the inline axis — they stack —
/// so both figures are the widest child's rather than the total. That is the one
/// thing about this algorithm that surprises people coming from inline layout,
/// where the opposite is true.
///
/// Percentages resolve against zero. CSS 2.1 leaves intrinsic sizing undefined,
/// and treating a percentage width or margin as zero is what CSS-SIZING-3 §5.2
/// settled on: the alternative is a circularity, because the containing block's
/// width is what is being computed.
///
/// Iterative, like every other walk in this crate, over an explicit stack of
/// [`IntrinsicStep`]s. A frame is pushed when a container is descended into and
/// popped when its children have all contributed, so `frames.last_mut()` is
/// always the parent of whatever just finished.
fn intrinsic_inline_size(dom: px_css::view::Dom<'_>, arena: &Arena, root: NodeId) -> Intrinsic {
    intrinsic_inline_size_with(dom, arena, root, false)
}

/// The intrinsic sizes of `nodes` as the content of an anonymous box inside
/// `container` (an anonymous table cell): content only, no surround.
pub(crate) fn intrinsic_of_nodes(
    dom: px_css::view::Dom<'_>,
    arena: &Arena,
    container: NodeId,
    nodes: &[NodeId],
) -> Intrinsic {
    intrinsic_walk(
        dom,
        arena,
        container,
        false,
        Some(partition_nodes(dom, arena, container, nodes.to_vec())),
    )
}

/// As [`intrinsic_inline_size`], optionally ignoring `root`'s own `width`.
///
/// A flex item's content-based minimum (css-flexbox-1 section 4.5) is its
/// min-content size whatever its `width` says; the definite-width shortcut below
/// would otherwise report the stated width as the minimum.
pub(crate) fn intrinsic_inline_size_with(
    dom: px_css::view::Dom<'_>,
    arena: &Arena,
    root: NodeId,
    ignore_root_width: bool,
) -> Intrinsic {
    if let Some(known) = crate::pass::intrinsic(root, true).filter(|_| ignore_root_width) {
        return known;
    }
    let found = intrinsic_walk(dom, arena, root, ignore_root_width, None);
    if ignore_root_width {
        crate::pass::keep_intrinsic(root, true, found);
    }
    found
}

/// [`intrinsic_walk`] on its way.
struct IntrinsicWalk<'d, 'a> {
    dom: px_css::view::Dom<'d>,
    arena: &'a Arena,
    root: NodeId,
    ignore_root_width: bool,
    root_contents: Option<Vec<Content>>,
    frames: Vec<IntrinsicFrame>,
    stack: Vec<IntrinsicStep>,
    result: Intrinsic,
}

fn intrinsic_walk(
    dom: px_css::view::Dom<'_>,
    arena: &Arena,
    root: NodeId,
    ignore_root_width: bool,
    root_contents: Option<Vec<Content>>,
) -> Intrinsic {
    let mut walk = IntrinsicWalk {
        dom,
        arena,
        root,
        ignore_root_width,
        root_contents,
        frames: Vec::new(),
        stack: vec![IntrinsicStep::Descend(root)],
        result: Intrinsic::ZERO,
    };
    while let Some(step) = walk.stack.pop() {
        match step {
            IntrinsicStep::Descend(node) => {
                // A table in a table comes back to here, as often as they are in one another
                // (`table::MAX_NESTING`), so no more than this may be on the stack for it.
                if let Some(style) = walk.descend(node) {
                    let value = crate::table::intrinsic(dom, arena, node, &style);
                    walk.contribute(node, value);
                }
            }
            IntrinsicStep::Combine(node, whole) => walk.combine(node, whole),
        }
    }
    walk.result
}

impl IntrinsicWalk<'_, '_> {
    /// Fold a finished box's sizes into its parent, or into the result.
    fn contribute(&mut self, node: NodeId, mut value: Intrinsic) {
        let Some(frame) = self.frames.last_mut() else {
            self.result = value;
            return;
        };
        if frame.in_line
            && let Some(style) = computed_style(self.dom, node)
        {
            value = crate::flex::contribution(&style, value);
        }
        if let Some(grid) = frame.grid.as_mut() {
            grid.results.push(value);
        } else if let Some((node, true)) = frame.waiting.pop_front() {
            frame.atoms.insert(node, value);
        } else {
            frame.add(value.min, value.max);
        }
    }

    /// Begin with a box. Returns the style of a table, which measures itself.
    #[inline(never)]
    fn descend(&mut self, node: NodeId) -> Option<style::servo_arc::Arc<ComputedValues>> {
        let (dom, arena) = (self.dom, self.arena);
        let Some(style) = computed_style(dom, node) else {
            self.contribute(node, Intrinsic::ZERO);
            return None;
        };
        if is_display_none(&style) {
            self.contribute(node, Intrinsic::ZERO);
            return None;
        }

        let own_contents = if node == self.root {
            self.root_contents.take()
        } else {
            None
        };
        // Asked for by every box around it that is as wide as its content.
        let whole = own_contents.is_none()
            && !(node == self.root && self.ignore_root_width)
            && !crate::table::is_internal(&style);
        if whole && let Some(known) = crate::pass::intrinsic(node, false) {
            self.contribute(node, known);
            return None;
        }
        // A table (or the start of an anonymous one) measures itself.
        if own_contents.is_none()
            && (crate::table::is_table(&style)
                || (node != self.root && crate::table::is_internal(&style)))
        {
            return Some(style);
        }
        let edges = resolve_edges(&style, Au(0));
        let surround = if own_contents.is_some() {
            Au(0)
        } else {
            edges.inline_surround()
        };

        // A replaced element is as wide as its picture says, whatever
        // is (not) inside it. A width that is a percentage of the box being
        // measured says nothing about how wide it would like to be, and that it
        // can shrink to nothing (CSS Sizing 3, sections 5.2.1 and 5.2.2).
        if arena.get(node).is_some() {
            let around = (
                edges.border.inline_sum() + edges.padding.inline_sum(),
                edges.border.block_sum() + edges.padding.block_sum(),
            );
            // A picture is as wide as its shape makes it from a height that is known.
            let height = crate::replaced::has_picture(node)
                .then(|| height_around(dom, arena, node))
                .flatten();
            let wide = |unsized_container: bool| {
                let mut bounds = inline_bounds(&style, Au(0), around.0);
                if node == self.root && self.ignore_root_width {
                    // Who asks sees to the bounds.
                    bounds.min = Au(0);
                    if unsized_container {
                        bounds.max = None;
                    }
                } else if unsized_container && max_width_is_relative(&style) {
                    bounds.max = None;
                }
                let tall = block_bounds(&style, None, around.1);
                crate::replaced::used_size(&crate::replaced::Inputs {
                    node_id: node,
                    style: &style,
                    containing: Au(0),
                    unsized_container,
                    containing_block: None,
                    given: None,
                    height,
                    surround: around,
                    margin: Au(0),
                    width_bounds: (bounds.min, bounds.max),
                    height_bounds: (tall.min, tall.max),
                })
            };
            // One to press is not among those that shrink (HTML, 15.5).
            let firm = is_button_input(arena, node);
            if let (Some((least, _)), Some((most, _))) = (wide(firm), wide(true)) {
                let value = Intrinsic {
                    min: least + surround,
                    max: most.max(least) + surround,
                };
                self.contribute(node, value);
                return None;
            }
        }

        // Nothing inside says how wide a box is that what is inside asks about
        // (CSS Containment 3, "inline-size containment").
        if px_css::paint::sized_as_empty(&style).0 && own_contents.is_none() {
            let total = definite_inline_size(
                &style,
                None,
                edges.border.inline_sum() + edges.padding.inline_sum(),
            )
            .filter(|_| !(self.ignore_root_width && node == self.root))
            .unwrap_or(Au(0));
            let same = Intrinsic {
                min: total,
                max: total,
            };
            let same = if whole { within(&style, same) } else { same };
            self.contribute(node, same.around(surround));
            return None;
        }

        // A definite width makes both figures the same and stops the
        // walk: nothing inside can widen a box whose width is stated.
        if let Some(width) = definite_inline_size(
            &style,
            None,
            edges.border.inline_sum() + edges.padding.inline_sum(),
        )
        .filter(|_| !(self.ignore_root_width && node == self.root) && own_contents.is_none())
        {
            let same = Intrinsic {
                min: width,
                max: width,
            };
            self.contribute(node, within(&style, same).around(surround));
            return None;
        }

        // Nor one that its height makes as wide as it is, but for what is wider in it.
        let mut by_shape = None;
        if own_contents.is_none()
            && let Some(width) = crate::shape::own_width(&style, None, &edges).or_else(|| {
                // A share of a height that is known.
                let share = matches!(
                    style.clone_height(),
                    style::values::computed::Size::LengthPercentage(_)
                );
                let of = share && crate::shape::has_one(&style);
                let height = of.then(|| height_around(dom, arena, node));
                crate::shape::width_for(&style, height.flatten()?, &edges)
            })
        {
            if !minds_inside(&style) {
                let same = Intrinsic {
                    min: width,
                    max: width,
                };
                self.contribute(node, within(&style, same).around(surround));
                return None;
            }
            by_shape = Some(width);
        }

        let text_style = crate::text::TextStyle::of(&style);
        let (sum_min, sum_max, gap) = crate::flex::intrinsic_mode(&style);
        if grid::is_grid_container(&style) {
            // A grid's intrinsic size is its tracks sized under a min- or
            // max-content constraint (css-grid-1 section 5.1), which needs
            // each item's own intrinsic sizes first.
            let mut contents = partition_content(dom, arena, node);
            if let Some(legend) = legend_in(arena, node, &contents) {
                contents.retain(|c| !matches!(c, Content::Block(n) if *n == legend));
            }
            let boxes = |of: &[Content]| -> Vec<NodeId> {
                let each = of.iter().filter_map(|c| match c {
                    Content::Block(n) | Content::Float(n) => Some(*n),
                    _ => None,
                });
                each.collect()
            };
            let mut order = boxes(&contents);
            // Those in a grid that has these columns count by themselves.
            for n in order.clone() {
                let style = computed_style(dom, n);
                let asks =
                    style.is_some_and(|s| grid::is_grid_container(&s) && grid::asks_lines(&s).0);
                if asks {
                    order.extend(boxes(&partition_content(dom, arena, n)));
                }
            }
            self.frames.push(IntrinsicFrame {
                surround,
                by_shape,
                min: Au(0),
                max: Au(0),
                sum_min: false,
                sum_max: false,
                in_line: false,
                gap: Au(0),
                count: 0,
                grid: Some(GridFrame {
                    contents,
                    order: order.clone(),
                    results: Vec::new(),
                    text: text_style,
                }),
                waiting: std::collections::VecDeque::new(),
                atoms: std::collections::BTreeMap::new(),
                runs: Vec::new(),
                beside: Vec::new(),
            });
            self.stack.push(IntrinsicStep::Combine(node, whole));
            for child in order.into_iter().rev() {
                self.stack.push(IntrinsicStep::Descend(child));
            }
            return None;
        }
        let mut frame = IntrinsicFrame {
            surround,
            by_shape,
            min: Au(0),
            max: Au(0),
            sum_min,
            sum_max,
            in_line: sum_max,
            gap,
            count: 0,
            grid: None,
            waiting: std::collections::VecDeque::new(),
            atoms: std::collections::BTreeMap::new(),
            runs: Vec::new(),
            beside: Vec::new(),
        };
        let mut own = own_contents.is_some();
        let mut items = own_contents.unwrap_or_else(|| partition_content(dom, arena, node));
        // What a group of fields is called is not beside them.
        if crate::flex::is_flex_container(&style)
            && let Some(legend) = legend_in(arena, node, &items)
        {
            items.retain(|c| !matches!(c, Content::Block(n) if *n == legend));
            own = true;
        }
        // In a flex container nothing floats.
        let floats = is_flow(&style) && items.iter().any(|c| matches!(c, Content::Float(_)));
        for item in &mut items {
            match item {
                Content::Block(child) | Content::Float(child) if floats => {
                    let style = computed_style(dom, *child);
                    let clear = style.as_ref().and_then(|s| clear_side(s));
                    let side = style.as_ref().and_then(|s| float_side(s));
                    frame.beside.push(match side {
                        Some(side) => Beside::Float(*child, side, clear),
                        None => {
                            // Beside its lines, if not beside its box. One whose width
                            // is stated is no wider for it.
                            let apart = style.as_ref().is_some_and(|s| {
                                establishes_formatting_context(s)
                                    || is_button(arena, *child)
                                    || matches!(
                                        s.clone_width(),
                                        style::values::computed::Size::Auto
                                    )
                            });
                            Beside::Block(*child, apart, clear)
                        }
                    });
                    frame.waiting.push_back((*child, true));
                }
                Content::Block(child) | Content::Float(child) => {
                    frame.waiting.push_back((*child, false));
                }
                Content::InlineBlock(child) => frame.waiting.push_back((*child, true)),
                // An absolutely positioned box is out of flow and
                // contributes nothing to its container's intrinsic sizes
                // (§10.3.7 is solved against the containing block, not
                // against the content around it).
                Content::Absolute(_) => {}
                Content::InlineRun(run) if run.atomics.is_empty() && !floats => {
                    let (min, max) = crate::inline::run_intrinsic(run, text_style, &|_| Au(0));
                    frame.add(min, max);
                }
                Content::InlineRun(run) => {
                    if floats {
                        frame.beside.push(Beside::Text(frame.runs.len()));
                    }
                    frame.runs.push((std::mem::take(run), text_style));
                }
            }
        }
        // It is about to be laid out, from the same content.
        if !own && frame.runs.is_empty() {
            crate::pass::keep_content(node, items);
        }

        self.stack.push(IntrinsicStep::Combine(node, whole));
        for (child, _) in frame.waiting.iter().rev() {
            self.stack.push(IntrinsicStep::Descend(*child));
        }
        self.frames.push(frame);
        None
    }

    /// All that is in a box has its sizes.
    #[inline(never)]
    fn combine(&mut self, node: NodeId, whole: bool) {
        let (dom, arena) = (self.dom, self.arena);
        let Some(mut frame) = self.frames.pop() else {
            return;
        };
        if let Some(g) = frame.grid.take()
            && let Some(style) = computed_style(dom, node)
        {
            let measured: std::collections::BTreeMap<NodeId, Intrinsic> = g
                .order
                .iter()
                .copied()
                .zip(g.results.iter().copied())
                .collect();
            let inside = |n| partition_content(dom, arena, n);
            let inputs = grid::Inputs {
                dom,
                style: &style,
                lines: None,
                inside: &inside,
                content_inline: None,
                inline_definite: false,
                definite_block: None,
                min_block: Au(0),
                max_block: None,
                text: g.text,
            };
            let (min, max) = grid::Container::intrinsic(&inputs, &g.contents, &mut |n| {
                measured.get(&n).copied().unwrap_or(Intrinsic::ZERO)
            });
            frame.min = min;
            frame.max = max;
        }
        let mut lines = Vec::new();
        for (run, style) in std::mem::take(&mut frame.runs) {
            let size = |n| frame.atoms.get(&n).copied().unwrap_or(Intrinsic::ZERO);
            let (min, _) = crate::inline::run_intrinsic(&run, style, &|n| size(n).min);
            let (_, max) = crate::inline::run_intrinsic(&run, style, &|n| size(n).max);
            lines.push(max);
            frame.add(min, max);
        }
        if !frame.beside.is_empty() {
            let size = |n: &NodeId| frame.atoms.get(n).copied().unwrap_or(Intrinsic::ZERO);
            let widest = widest_beside(&frame.beside, &|part| match part {
                Beside::Float(n, ..) | Beside::Block(n, ..) => size(&n).max,
                Beside::Text(i) => lines.get(i).copied().unwrap_or(Au(0)),
            });
            let narrow = |b: &Beside| match b {
                Beside::Float(n, ..) | Beside::Block(n, ..) => size(n).min,
                Beside::Text(_) => Au(0),
            };
            let least = frame.beside.iter().map(narrow).max().unwrap_or(Au(0));
            frame.add(least, widest);
        }
        let style = computed_style(dom, node);
        if let Some(style) = style.as_ref().filter(|s| is_flow(s)) {
            frame.max = Columns::around(style, frame.max);
        }
        let mut value = Intrinsic {
            min: frame.min,
            max: frame.max,
        };
        if let Some(wide) = frame.by_shape {
            let wide = wide.max(value.min);
            (value.min, value.max) = (wide, wide);
        }
        if let Some(style) = style.filter(|_| whole) {
            value = within(&style, value);
        }
        let value = value.around(frame.surround);
        if whole {
            crate::pass::keep_intrinsic(node, false, value);
        }
        self.contribute(node, value);
    }
}

/// What `min-width` and `max-width` allow the inline size to be (§10.4).
///
/// Percentages resolve against the containing block's inline size, like every
/// other percentage on this axis.
pub(crate) fn inline_bounds(style: &ComputedValues, containing: Au, inner: Au) -> Bounds {
    use style::values::computed::{MaxSize, Size};
    let inner = if is_border_box(style) { inner } else { Au(0) };

    let min = match style.clone_min_width() {
        Size::LengthPercentage(ref lp) => (lp.0.to_used_value(containing) - inner).max(Au(0)),
        // `auto` on `min-width` is zero for a block box. It means the automatic
        // minimum size only for flex and grid items, which this phase has none of.
        _ => Au(0),
    };
    let max = match style.clone_max_width() {
        MaxSize::LengthPercentage(ref lp) => {
            Some((lp.0.to_used_value(containing) - inner).max(Au(0)))
        }
        _ => None,
    };
    Bounds { min, max }
}

/// What `min-width` and `max-width` say of the width of a content box, whatever is around it.
pub(crate) fn stated_inline_bounds(style: &ComputedValues) -> Bounds {
    let edges = resolve_edges(style, Au(0));
    let around = edges.border.inline_sum() + edges.padding.inline_sum();
    let mut bounds = inline_bounds(style, Au(0), around);
    if max_width_is_relative(style) {
        bounds.max = None;
    }
    bounds
}

/// How wide a box would like to be, as far as `min-width` and `max-width` let it (CSS Sizing
/// 3, section 5.2). A percentage of what is being measured says nothing (section 5.2.1).
fn within(style: &ComputedValues, of: Intrinsic) -> Intrinsic {
    use style::values::computed::Size;
    let mut bounds = stated_inline_bounds(style);
    if matches!(style.clone_min_width(), Size::MaxContent) {
        bounds.min = of.max;
    }
    Intrinsic {
        min: bounds.clamp(of.min),
        max: bounds.clamp(of.max),
    }
}

/// Whether this is an `<input>` that is a button with text.
fn is_button_input(arena: &Arena, node: NodeId) -> bool {
    let kind = arena.get(node).and_then(|n| {
        let all = n.attrs()?;
        all.iter().find(|a| &*a.name.local == "type")
    });
    let presses = |k: &px_dom::Attribute| {
        let of = ["submit", "reset", "button"];
        of.iter().any(|of| k.value.eq_ignore_ascii_case(of))
    };
    is_html(arena, node, "input") && kind.is_some_and(presses)
}

/// Whether `max-width` asks how wide the containing block is.
fn max_width_is_relative(style: &ComputedValues) -> bool {
    use style::values::computed::MaxSize;
    matches!(style.clone_max_width(), MaxSize::LengthPercentage(ref lp) if lp.0.maybe_to_used_value(None).is_none())
}

/// What `min-height` and `max-height` allow the block size to be (§10.7).
///
/// A percentage needs the containing block's height, which is `auto` while its
/// content is still being measured — so `maybe_to_used_value(None)` returns
/// `None` and §10.7 says to treat the declaration as if it were not there. That is
/// exactly what `Bounds::NONE`'s two halves mean, which is why this reads as
/// falling through rather than as a special case.
pub(crate) fn block_bounds(style: &ComputedValues, basis: Option<Au>, inner: Au) -> Bounds {
    use style::values::computed::{MaxSize, Size};

    let whole = inner;
    let inner = if is_border_box(style) { inner } else { Au(0) };
    // All of what is around it, as a border box or not.
    let all = || basis.map(|b| stretched(style, b, whole) + inner);
    let min = match style.clone_min_height() {
        s if is_stretch(&s) => all().unwrap_or(Au(0)),
        Size::LengthPercentage(ref lp) => lp.0.maybe_to_used_value(basis).unwrap_or(Au(0)),
        _ => Au(0),
    };
    let max = match style.clone_max_height() {
        MaxSize::LengthPercentage(ref lp) => lp.0.maybe_to_used_value(basis),
        MaxSize::Stretch | MaxSize::WebkitFillAvailable => all(),
        _ => None,
    };
    Bounds {
        min: (min - inner).max(Au(0)),
        max: max.map(|m| (m - inner).max(Au(0))),
    }
}

/// The intrinsic-size keywords `width` can take.
#[derive(Clone, Copy, Debug)]
enum WidthKeyword {
    Min,
    Max,
    Fit,
    /// `fit-content(<length-percentage>)`, resolved against nothing but itself.
    FitContent(Au),
    /// `stretch` / `-webkit-fill-available`: the available space.
    Fill,
}

/// `width`'s keyword value, if it is one this module sizes by content.
fn intrinsic_width_keyword(style: &ComputedValues) -> Option<WidthKeyword> {
    use style::values::computed::Size;
    match style.clone_width() {
        Size::MinContent => Some(WidthKeyword::Min),
        Size::MaxContent => Some(WidthKeyword::Max),
        Size::FitContent => Some(WidthKeyword::Fit),
        Size::FitContentFunction(ref lp) => {
            lp.maybe_to_used_value(None).map(WidthKeyword::FitContent)
        }
        Size::Stretch | Size::WebkitFillAvailable => Some(WidthKeyword::Fill),
        _ => None,
    }
}

/// `box-sizing: border-box`: `width`, `height` and their bounds name the border
/// box, so the padding and border come out of the content size (css-sizing-3 §3).
pub(crate) fn is_border_box(style: &ComputedValues) -> bool {
    use style::computed_values::box_sizing::T as BoxSizing;
    matches!(style.clone_box_sizing(), BoxSizing::BorderBox)
}

/// The used `width`, if it is a length: a percentage is one of `basis`, the width of
/// the containing block.
///
/// Without a basis, `auto` and percentages both return `None`, which the intrinsic
/// walk reads as "look inside". They mean different things in general and the same
/// thing there.
pub(crate) fn definite_inline_size(
    style: &ComputedValues,
    basis: Option<Au>,
    inner: Au,
) -> Option<Au> {
    use style::values::computed::Size;
    let inner = if is_border_box(style) { inner } else { Au(0) };
    match style.clone_width() {
        Size::LengthPercentage(ref lp) => {
            lp.0.maybe_to_used_value(basis)
                .map(|w| (w - inner).max(Au(0)))
        }
        _ => None,
    }
}

/// The computed style of `node`, if it is a styled element.
pub(crate) fn computed_style(
    dom: px_css::view::Dom<'_>,
    node: NodeId,
) -> Option<style::servo_arc::Arc<ComputedValues>> {
    let view = dom.node(node)?;
    let element = px_css::dom::StyleElement::new(view)?;
    let data = style::dom::TElement::borrow_data(&element)?;
    Some(data.styles.primary().clone())
}

/// Whether this element generates no box at all.
///
/// Distinct from "not block-level", which this phase also declines to lay out:
/// an unimplemented formatting context still has *content*, and its text belongs
/// to the inline run it sits in. `display: none` has none, and the difference is
/// the whole of §9.2.4.
pub(crate) fn is_display_none(style: &ComputedValues) -> bool {
    use style::values::specified::box_::{DisplayInside, DisplayOutside};
    let display = style.clone_display();
    // Both halves, because `display: contents` is also outside `none` and is the
    // opposite instruction: it generates no box *and keeps its children*, which is
    // what flattening through a non-block-level element already does for it.
    matches!(display.outside(), DisplayOutside::None)
        && matches!(display.inside(), DisplayInside::None)
}

/// Whether this box participates in block layout: a **block container** whose
/// outer role is block-level.
///
/// `display` is two independent halves (CSS Display 3 §2.1, and stylo stores it
/// that way): the *outside* role says how the box behaves in its parent, and the
/// *inside* type says what layout it runs for its children. Block layout is
/// outside `block` and inside `flow` or `flow-root` — and nothing else, because
/// anything else is a formatting context this phase does not implement, and
/// laying one out as a block would be confidently wrong geometry rather than
/// none.
///
/// Reading the two halves rather than comparing against `Display::Block` is what
/// admits `display: flow-root`. That matters more than it sounds: a `flow-root` is
/// a block container in every respect and differs from a plain block only in
/// establishing a formatting context, so treating it as unimplemented threw away
/// the box entirely — which in the reftest corpus meant a
/// `<div style="width: 150px; display: flow-root">` full of floats vanished and
/// its floats were placed against the body's 784px instead. It is also the only
/// spelling `Display::FlowRoot` has here, because stylo puts that constant behind
/// a Gecko feature this build does not enable.
///
/// The content of a box that is *not* block-level is still visited, flattened into
/// the run around it by [`partition_content`]; only `display: none` is dropped.
pub(crate) fn is_block_level(style: &ComputedValues) -> bool {
    use style::values::specified::box_::{DisplayInside, DisplayOutside};
    let display = style.clone_display();
    // `inline-flex` and `inline-grid` are not block-level: they are atomic
    // inlines like `inline-block` (see `is_inline_block`).
    (matches!(display.outside(), DisplayOutside::Block)
        && matches!(
            display.inside(),
            DisplayInside::Flow
                | DisplayInside::FlowRoot
                | DisplayInside::Flex
                | DisplayInside::Grid
                | DisplayInside::Table
        ))
}

/// Whether what is in a box stands below each other or in lines, and so may be in columns.
fn is_flow(style: &ComputedValues) -> bool {
    use style::values::specified::box_::DisplayInside;
    let inside = style.clone_display().inside();
    matches!(inside, DisplayInside::Flow | DisplayInside::FlowRoot)
}

/// `column-span: all`.
fn goes_across(style: &ComputedValues) -> bool {
    use style::computed_values::column_span::T as ColumnSpan;
    style.clone_column_span() == ColumnSpan::All
        && float_side(style).is_none()
        && !is_absolutely_positioned(style)
}

/// How a box in columns may be cut.
fn part_of(
    dom: px_css::view::Dom<'_>,
    tables: &Tables,
    tree: &FragmentTree,
    fragment: FragmentId,
) -> Part {
    let i = fragment.index();
    let has = |list: &Vec<bool>| list.get(i).copied().unwrap_or(false);
    let beside = has(&tables.outside_marker)
        || tables.absolute.get(i).is_some_and(Option::is_some)
        || tables.float_sides.get(i).is_some_and(Option::is_some);
    let mut part = Part {
        sort: if beside { Sort::Beside } else { Sort::Whole },
        before: Break::Auto,
        after: Break::Auto,
    };
    let Some(f) = tree.get(fragment).filter(|_| !beside) else {
        return part;
    };
    if f.kind == FragmentKind::AnonymousBlock {
        part.sort = Sort::Loose;
    }
    let Some(style) = f.node.and_then(|n| computed_style(dom, n)) else {
        return part;
    };
    (part.before, part.after) = px_css::lacking::breaks(&style);
    let surround = tables.edges.get(i).map_or(Au(0), Edges::block_surround);
    let whole = has(&tables.formatting_context_roots)
        || surround != Au(0)
        || px_css::lacking::stays_whole(&style)
        || px_css::paint::is_decorated(&style);
    if goes_across(&style) {
        part.sort = Sort::Across;
    } else if !whole {
        part.sort = Sort::Loose;
    }
    part
}

/// Whether this box establishes a block formatting context (§9.4.1).
///
/// A BFC root contains its own floats (§10.6.7) and its own margin collapsing.
/// `display: flow-root` exists to ask for exactly this and nothing else, which is
/// why it is the clearest case: inside `flow-root`, outside anything.
///
/// Floats are BFC roots too, and so is a box whose `overflow` is anything but
/// `visible` — a scroll container cannot let a float escape it, nor let a margin
/// collapse out through a scrollbar. Absolutely positioned boxes are the third
/// case and are not implemented at all; that one is still a named gap.
///
/// `overflow` is two properties, one per axis, and a computed value other than
/// `visible` on *either* makes the box a root. Both are read even though one would
/// do: css-overflow-3 §3.1 makes a `visible` computed value become `auto` when the
/// other axis is not `visible`, so `overflow-y: scroll` alone already shows up in
/// `overflow-x`. That is a rule about a property in another crate, and the test
/// written to catch a single-axis read could not fail because of it -- so the
/// second read stays and this paragraph is why, rather than a test that asserts
/// nothing.
fn establishes_formatting_context(style: &ComputedValues) -> bool {
    use style::values::computed::Overflow;
    use style::values::specified::box_::DisplayInside;

    // `clip` only cuts (css-overflow-3 section 3.1).
    let scrolls = |o| !matches!(o, Overflow::Visible | Overflow::Clip);
    matches!(
        style.clone_display().inside(),
        DisplayInside::FlowRoot | DisplayInside::Flex | DisplayInside::Grid
    ) || float_side(style).is_some()
        || scrolls(style.clone_overflow_x())
        || scrolls(style.clone_overflow_y())
        || px_css::paint::is_apart(style)
        || content_lean(style).is_some()
}

/// A box whose content does not begin at its top: that of a button is in the middle, and
/// `align-content` says of any other (css-align-3 section 5.1.1).
#[derive(Clone, Copy, Debug)]
struct Leaning {
    fragment: FragmentId,
    /// How tall its border box is by what is in it.
    taken: Au,
    /// How many halves of what is left are above that.
    halves: i32,
    /// What does not fit begins at the top.
    safe: bool,
    /// How far down it is by now.
    by: Au,
}

impl Leaning {
    /// How far down it goes in a border box `height` tall.
    fn of(&self, height: Au) -> Au {
        let left = height - self.taken;
        let left = if self.safe { left.max(Au(0)) } else { left };
        left * self.halves / 2
    }
}

/// What `align-content` says of the content of a block container: how many halves of the
/// room that is left are above it, and whether it stays in what does not hold it. `None` for
/// `normal`, and where the container is of another kind.
fn content_lean(style: &ComputedValues) -> Option<(i32, bool)> {
    use style::values::specified::align::AlignFlags;
    use style::values::specified::box_::{DisplayInside, DisplayOutside};
    let said = style.clone_align_content().primary();
    let value = said.value();
    if value == AlignFlags::NORMAL {
        return None;
    }
    let display = style.clone_display();
    let boxed = match display.inside() {
        DisplayInside::Flow => display.outside() != DisplayOutside::Inline,
        inside => inside == DisplayInside::FlowRoot,
    };
    if !boxed {
        return None;
    }
    let ends = [
        AlignFlags::END,
        AlignFlags::FLEX_END,
        AlignFlags::LAST_BASELINE,
    ];
    let shares = [AlignFlags::SPACE_AROUND, AlignFlags::SPACE_EVENLY];
    let halves = if ends.contains(&value) {
        2
    } else if value == AlignFlags::CENTER || shares.contains(&value) {
        1
    } else {
        0
    };
    let safe = said.contains(AlignFlags::SAFE)
        || shares.contains(&value)
        || value == AlignFlags::LAST_BASELINE
        || !shows_outside(style) && !said.contains(AlignFlags::UNSAFE);
    Some((halves, safe))
}

/// Whether what is in a box and goes past it is seen there.
fn shows_outside(style: &ComputedValues) -> bool {
    use style::values::computed::Overflow;
    style.clone_overflow_x() == Overflow::Visible && style.clone_overflow_y() == Overflow::Visible
}

/// The content boxes of the elements that `@container` may ask about, in the pixels of a
/// page that is shown at `zoom` percent.
#[must_use]
pub fn containers(
    arena: &Arena,
    root: &px_css::view::StyleRoot,
    tree: &FragmentTree,
    zoom: u32,
) -> std::collections::BTreeMap<NodeId, (Au, Option<Au>)> {
    let mut out = std::collections::BTreeMap::new();
    let own = |v: Au| au((i64::from(v.0.max(0)) * 100 / i64::from(zoom.max(1))) as i32);
    px_css::view::with_dom(arena, root, |dom| {
        // How wide the box around each is, which its padding may be a part of.
        let mut stack: Vec<_> = tree.root().map(|r| (r, Au(0))).into_iter().collect();
        while let Some((id, around)) = stack.pop() {
            let Some(f) = tree.get(id) else { continue };
            let boxed = f.kind == FragmentKind::Block;
            let style = f
                .node
                .filter(|_| boxed)
                .and_then(|n| computed_style(dom, n));
            if let (Some(node), Some(style)) = (f.node, &style)
                && px_css::paint::is_container(style)
            {
                let e = resolve_edges(style, around);
                let wide = f.size.inline - e.border.inline_sum() - e.padding.inline_sum();
                let high = f.size.block - e.border.block_sum() - e.padding.block_sum();
                out.entry(node).or_insert((
                    own(wide),
                    px_css::paint::is_high_container(style).then(|| own(high)),
                ));
            }
            let around = if boxed { f.size.inline } else { around };
            stack.extend(tree.children(id).iter().map(|k| (*k, around)));
        }
    });
    out
}

/// Resolve margins, borders and padding against the containing block's inline/// Resolve margins, borders and padding against the containing block's inline
/// size.
///
/// Percentages on *all* of these resolve against the containing block's **inline**
/// size, including the block-axis ones — §8.3 and §8.4, and it is the rule that
/// surprises people: `margin-top: 10%` is ten percent of the *width*.
pub(crate) fn resolve_edges(style: &ComputedValues, containing_inline: Au) -> Edges {
    let margin = style.get_margin();
    let padding = style.get_padding();
    let border = style.get_border();

    Edges {
        margin: LogicalEdges {
            block_start: used_margin(&margin.margin_top, containing_inline),
            block_end: used_margin(&margin.margin_bottom, containing_inline),
            inline_start: used_margin(&margin.margin_left, containing_inline),
            inline_end: used_margin(&margin.margin_right, containing_inline),
        },
        // `border-*-width` computes to zero whenever the corresponding
        // `border-*-style` is `none` or `hidden` (CSS 2.1 §8.5.1), and **the
        // style struct does not apply that for you**.
        //
        // Phase 5's property sweep saw `border-top-width: 9px` serialise as
        // "0px" with no style set, and I concluded from that stylo folds the rule
        // in at computed-value time. It does not: the folding happens on the way
        // out, in `computed_value_to_string`. Reading `border_top_width` directly
        // gives `medium` — 3px — for every element that never mentioned a border.
        //
        // The symptom was every box in the tree being 6px narrower than its
        // containing block and offset 3px into it, compounding once per level. It
        // looked like an inset, which is exactly what it was.
        border: LogicalEdges {
            block_start: used_border(&border.border_top_width, border.border_top_style),
            block_end: used_border(&border.border_bottom_width, border.border_bottom_style),
            inline_start: used_border(&border.border_left_width, border.border_left_style),
            inline_end: used_border(&border.border_right_width, border.border_right_style),
        },
        padding: LogicalEdges {
            block_start: padding.padding_top.to_used_value(containing_inline),
            block_end: padding.padding_bottom.to_used_value(containing_inline),
            inline_start: padding.padding_left.to_used_value(containing_inline),
            inline_end: padding.padding_right.to_used_value(containing_inline),
        },
    }
}

/// Collapse two adjoining vertical margins into one, per CSS 2.1 §8.3.1.
///
/// The larger of the two when both have the same sign; the sum of the most
/// positive and the most negative when they differ. Two negative margins collapse
/// to the more negative, which the "maximum of the absolute values" phrasing gets
/// wrong and which `min` here gets right.
fn collapse(a: Au, b: Au) -> Au {
    if a >= Au(0) && b >= Au(0) {
        if a > b { a } else { b }
    } else if a <= Au(0) && b <= Au(0) {
        if a < b { a } else { b }
    } else {
        a + b
    }
}

/// A border width, after CSS 2.1 §8.5.1's rule about `none` and `hidden`.
///
/// Both keywords force the used width to zero regardless of what `border-width`
/// says. The style struct keeps the two independent, so this is the consumer's
/// job — and getting it wrong insets every box by 3px per side, per level.
fn used_border(
    width: &style::values::computed::BorderSideWidth,
    border_style: style::values::computed::BorderStyle,
) -> Au {
    use style::values::computed::BorderStyle;
    match border_style {
        BorderStyle::None | BorderStyle::Hidden => Au(0),
        _ => width.0,
    }
}

/// The specified block size, or `None` for `auto`.
///
/// A percentage height resolves against the *containing block's* height, which is
/// itself usually `auto` and therefore not yet known — §10.5 makes that case
/// compute to `auto` too. Treated as `auto` here, which is right for the common
/// case and wrong when an ancestor has a definite height. Named rather than
/// silently approximated; it wants the containing block's resolved height threaded
/// down, which is a change to the Enter pass rather than a patch here.
pub(crate) fn resolve_block_size(
    style: &ComputedValues,
    basis: Option<Au>,
    inner: Au,
) -> Option<Au> {
    use style::values::computed::Size;
    let whole = inner;
    let inner = if is_border_box(style) { inner } else { Au(0) };
    match style.clone_height() {
        s if is_stretch(&s) => basis.map(|b| stretched(style, b, whole)),
        // `maybe_to_used_value(None)` is exactly this function's semantics: a
        // definite length converts, and a percentage — which has no basis while
        // the containing block's height is auto — returns None, which is the
        // `auto` this function already means. It also keeps floats out of
        // px-layout, which cargo xtask layout enforces, where `Au::from_f32_px`
        // would not.
        Size::LengthPercentage(ref lp) => {
            lp.0.maybe_to_used_value(basis)
                .map(|h| (h - inner).max(Au(0)))
        }
        _ => None,
    }
}

/// Whether a size is all that the containing block has (css-sizing-4 section 6.1).
pub(crate) fn is_stretch(size: &style::values::computed::Size) -> bool {
    use style::values::computed::Size;
    matches!(size, Size::Stretch | Size::WebkitFillAvailable)
}

/// How tall the content box is of a box that is as tall as what is around it, which is
/// `basis` tall, where `around` are its borders and paddings.
pub(crate) fn stretched(style: &ComputedValues, basis: Au, around: Au) -> Au {
    let margins = resolve_edges(style, Au(0)).margin.block_sum();
    (basis - margins - around).max(Au(0))
}

/// One margin's used value, with `auto` resolving to zero here.
///
/// `auto` is *not* zero in general — §10.3.3 makes two auto inline margins split
/// the leftover space, which is how a fixed-width block centres. That is resolved
/// in [`centre_if_auto_margins`], after the inline size is known, because the
/// leftover space is what it divides and that does not exist yet at this point.
/// Zero is the right answer for block-axis margins, where `auto` computes to zero
/// (§10.6.3).
fn used_margin(margin: &style::values::computed::Margin, containing: Au) -> Au {
    use style::values::generics::length::GenericMargin;
    match margin {
        GenericMargin::LengthPercentage(lp) => lp.to_used_value(containing),
        GenericMargin::Auto => Au(0),
        // `anchor-size()` and friends need an anchor this phase has none of.
        _ => Au(0),
    }
}

/// Where a parent puts a block narrower than itself, by HTML's `align`: `<center>` and
/// `<div align=right>` place the blocks in them, not only their lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Push {
    No,
    Centre,
    Right,
    /// To the side that one reads from, which it may stick out over at the other
    /// (CSS 2.1, section 10.3.3: the margin on the left gives way).
    Rtl,
}

impl Push {
    /// What goes before the box, of the space it leaves.
    pub(crate) fn share(self, leftover: Au) -> Au {
        match self {
            Push::No => Au(0),
            Push::Centre => leftover / 2,
            Push::Right | Push::Rtl => leftover,
        }
    }
}

/// What the parent of `node` says of it: its `text-align`, when that is one of the values
/// only HTML's own attributes and `-webkit-` give.
pub(crate) fn pushed(dom: px_css::view::Dom<'_>, arena: &Arena, node: NodeId) -> Push {
    use style::values::specified::text::TextAlignKeyword as K;
    let around = arena
        .get(node)
        .and_then(px_dom::Node::parent)
        .and_then(|p| computed_style(dom, p));
    let Some(around) = around else {
        return Push::No;
    };
    match around.clone_text_align() {
        K::MozCenter => Push::Centre,
        K::MozRight => Push::Right,
        K::MozLeft => Push::No,
        _ if grid::is_rtl(&around) => Push::Rtl,
        _ => Push::No,
    }
}

/// Share what a box leaves of its container, `leftover`, between the margins that are `auto`,
/// or give it to the one that the container says.
pub(crate) fn share_margins(
    style: &ComputedValues,
    push: Push,
    leftover: Au,
    m: &mut LogicalEdges,
) {
    let (start_auto, end_auto) = auto_margins(style, true);
    if leftover <= Au(0) {
        if push == Push::Rtl {
            m.inline_start += leftover;
        }
    } else if start_auto && end_auto {
        // Halved in app units, so the result is exact rather than rounded twice.
        let half = leftover / 2;
        m.inline_start = half;
        m.inline_end = leftover - half;
    } else if start_auto {
        m.inline_start = leftover;
    } else if end_auto {
        m.inline_end = leftover;
    } else {
        m.inline_start += push.share(leftover);
    }
}

/// Split the leftover inline space between `auto` margins — §10.3.3's centring.
///
/// With `width: auto` the box already fills the containing block, so the leftover
/// is zero and `margin: 0 auto` on a full-width block does nothing -- until
/// `max-width` clamps the width, when the leftover is real and the box centres.
fn centre_if_auto_margins(
    style: &ComputedValues,
    containing: Au,
    content_inline: Au,
    push: Push,
    edges: &mut Edges,
) {
    // No early return for `width: auto`: an auto width fills the containing block,
    // so the leftover is zero and nothing moves -- unless `max-width` (or
    // `min-width`) clamped it, in which case §10.4 reruns §10.3.3 with the bound as
    // the width and the auto margins centre the box. `margin: 0 auto` plus
    // `max-width` is the centred-container pattern of nearly every real page.
    if auto_margins(style, true) == (false, false) && push == Push::No {
        return;
    }

    let used = content_inline + edges.border.inline_sum() + edges.padding.inline_sum();
    let leftover = containing - used - edges.margin.inline_sum();
    share_margins(style, push, leftover, &mut edges.margin);
}

/// The content-box inline size, per CSS 2.1 §10.3.3.
///
/// `width: auto` fills what the containing block leaves after margins, borders
/// and padding. A specified width is used as given, and the box is allowed to
/// overflow — §10.3.3's over-constrained case adjusts `margin-right`, which
/// changes where siblings sit but not this box's width.
///
/// Saturating at zero rather than going negative: a content box narrower than
/// nothing is not a thing, and a negative `Au` here would propagate into every
/// descendant's containing block.
fn resolve_inline_size(style: &ComputedValues, containing: Au, edges: &Edges) -> Au {
    use style::values::computed::Size;

    let available = containing - edges.inline_surround();
    let available = if available < Au(0) { Au(0) } else { available };

    match style.clone_width() {
        Size::Auto => available,
        Size::LengthPercentage(ref lp) => {
            let mut used = lp.0.to_used_value(containing);
            if is_border_box(style) {
                used -= edges.border.inline_sum() + edges.padding.inline_sum();
            }
            if used < Au(0) { Au(0) } else { used }
        }
        // Intrinsic keywords (`min-content`, `max-content`, `fit-content`) need
        // intrinsic sizing, which needs inline layout. Treated as `auto` and
        // named here rather than silently falling through a `_` arm.
        _ => available,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::px;

    /// Parse, style and lay out `html` with `css`, at an 800px viewport.
    fn layout(html: &str, css: &str) -> (FragmentTree, Arena) {
        let dom = px_dom::parse(html);
        assert!(!dom.abandoned, "the fixture must parse");
        let quirks = px_css::engine::quirks_mode_of(&dom);
        let arena = dom.arena;

        let mut engine = px_css::engine::StyleEngine::new(800.0, 600.0, quirks);
        engine.add_author_stylesheet(css, "https://example.invalid/a.css");
        let style_root = engine.style_root_for(&arena);
        engine
            .resolve(&arena, &style_root)
            .expect("the document has a root element");

        let tree = layout_document(&arena, &style_root, px(800)).expect("a root element exists");
        (tree, arena)
    }

    /// Every fragment kind in the tree, in layout order.
    fn kinds(tree: &FragmentTree) -> Vec<FragmentKind> {
        tree.in_layout_order()
            .into_iter()
            .filter_map(|(_, id)| tree.get(id).map(|f| f.kind))
            .collect()
    }

    /// The block-axis offset and height of every fragment of `kind`.
    fn bands(tree: &FragmentTree, kind: FragmentKind) -> Vec<(Au, Au)> {
        tree.in_layout_order()
            .into_iter()
            .filter_map(|(_, id)| tree.get(id))
            .filter(|f| f.kind == kind)
            .map(|f| (f.block_offset, f.size.block))
            .collect()
    }

    const FLAT: &str = "html, body, div, p { display: block; margin: 0; padding: 0 } \
         * { font-size: 10px; line-height: 20px }";

    /// Every fragment's rectangle, in layout order.
    fn boxes(tree: &FragmentTree) -> Vec<(FragmentKind, Au, Au, Au, Au)> {
        tree.in_layout_order()
            .into_iter()
            .filter_map(|(_, id)| tree.get(id))
            .map(|f| {
                (
                    f.kind,
                    f.inline_offset,
                    f.block_offset,
                    f.size.inline,
                    f.size.block,
                )
            })
            .collect()
    }

    /// The rectangles of every fragment of `kind`.
    fn rects_of(tree: &FragmentTree, kind: FragmentKind) -> Vec<(Au, Au, Au, Au)> {
        boxes(tree)
            .into_iter()
            .filter(|b| b.0 == kind)
            .map(|b| (b.1, b.2, b.3, b.4))
            .collect()
    }

    /// How many fragments have exactly this rectangle.
    ///
    /// Counted rather than searched for, because through-collapsing moves a
    /// *parent* onto its child's rectangle and leaves the child where it was: an
    /// assertion that the child's rectangle is present passes whether or not the
    /// parent collapsed. Three of the tests below did exactly that until removing
    /// the feature failed only one of them.
    fn count_rect(tree: &FragmentTree, rect: (Au, Au, Au, Au)) -> usize {
        rects_of(tree, FragmentKind::Block)
            .into_iter()
            .filter(|r| *r == rect)
            .count()
    }

    /// §9.6: an absolutely positioned box is out of flow.
    ///
    /// It neither moves its siblings nor contributes to its parent's height, which
    /// is the whole of what "out of flow" buys and the half that a box laid out in
    /// normal flow and then moved does not get.
    #[test]
    fn block_an_absolute_box_is_out_of_flow() {
        let (tree, _) = layout(
            "<html><body><div id=a></div><div id=b></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #a { position: absolute; width: 50px; height: 40px } \
             #b { height: 30px }",
        );
        let blocks = rects_of(&tree, FragmentKind::Block);
        assert!(
            blocks.contains(&(px(0), px(0), px(800), px(30))),
            "the in-flow sibling starts at the top: {blocks:?}"
        );
        assert_eq!(
            count_rect(&tree, (px(0), px(0), px(800), px(30))),
            4,
            "the ICB, html and body are as tall as the in-flow box alone: {blocks:?}"
        );
    }

    /// §10.1: the containing block is the nearest *positioned* ancestor's padding
    /// box, not the parent's content box.
    #[test]
    fn block_an_absolute_box_resolves_against_its_positioned_ancestor() {
        let (tree, _) = layout(
            "<html><body><div id=rel><div id=mid><div id=abs></div></div></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #rel { position: relative; margin-top: 100px; padding: 5px; height: 200px } \
             #mid { margin-top: 30px } \
             #abs { position: absolute; left: 10px; top: 20px; width: 40px; height: 40px }",
        );
        let blocks = rects_of(&tree, FragmentKind::Block);
        // #rel's border box starts at 100; its padding box starts there too
        // (no border), so the inset is measured from 100 and 0.
        assert!(
            blocks.contains(&(px(10), px(120), px(40), px(40))),
            "left/top are measured from the positioned ancestor, not from #mid: \
             {blocks:?}"
        );
    }

    /// With no positioned ancestor the containing block is the ICB (§10.1).
    #[test]
    fn block_an_absolute_box_falls_back_to_the_initial_containing_block() {
        let (tree, _) = layout(
            "<html><body><div id=abs></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             body { margin: 8px } \
             #abs { position: absolute; left: 0; top: 0; width: 40px; height: 40px }",
        );
        assert!(
            rects_of(&tree, FragmentKind::Block).contains(&(px(0), px(0), px(40), px(40))),
            "at the viewport corner, not inside body's margin: {:?}",
            rects_of(&tree, FragmentKind::Block)
        );
    }

    /// §10.3.7: `left` and `right` together resolve an `auto` width.
    #[test]
    fn block_left_and_right_together_stretch_an_auto_width() {
        let (tree, _) = layout(
            "<html><body><div id=abs></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #abs { position: absolute; left: 100px; right: 300px; height: 10px }",
        );
        assert!(
            rects_of(&tree, FragmentKind::Block).contains(&(px(100), px(0), px(400), px(10))),
            "800 - 100 - 300: {:?}",
            rects_of(&tree, FragmentKind::Block)
        );
    }

    /// §10.3.7: `right` alone positions from the far edge.
    ///
    /// This is the half that cannot be resolved during layout at all — it needs
    /// the containing block's own size, which is not known until after the box
    /// inside it has been laid out. It is why `place_absolute` is a pass of its
    /// own.
    #[test]
    fn block_right_alone_positions_from_the_end_edge() {
        let (tree, _) = layout(
            "<html><body><div id=abs></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #abs { position: absolute; right: 50px; width: 200px; height: 10px }",
        );
        assert!(
            rects_of(&tree, FragmentKind::Block).contains(&(px(550), px(0), px(200), px(10))),
            "800 - 50 - 200: {:?}",
            rects_of(&tree, FragmentKind::Block)
        );
    }

    /// §10.3.7: with both insets `auto` the box takes its **static position**.
    ///
    /// Where it would have been in normal flow, margins included — the margin
    /// waiting from the previous sibling would have collapsed with this box's own
    /// and pushed it down, so reading the cursor alone leaves it one collapsed
    /// margin too high. That is how this was found: a reference put its square at
    /// 51 and the test put it at 35, the difference being a paragraph's 16px
    /// bottom margin.
    #[test]
    fn block_an_absolute_box_with_no_insets_takes_its_static_position() {
        let (tree, _) = layout(
            "<html><body><div id=first></div><div id=abs></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #first { height: 20px; margin-bottom: 16px } \
             #abs { position: absolute; width: 40px; height: 10px }",
        );
        assert!(
            rects_of(&tree, FragmentKind::Block).contains(&(px(0), px(36), px(40), px(10))),
            "20 of content plus 16 of collapsed margin: {:?}",
            rects_of(&tree, FragmentKind::Block)
        );
    }

    /// §10.3.7: an `auto` width with one inset shrinks to fit.
    #[test]
    fn block_an_absolute_box_with_an_auto_width_shrinks_to_fit() {
        let (tree, _) = layout(
            "<html><body><div id=abs>abcd</div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #abs { position: absolute; left: 10px; font-size: 10px; line-height: 20px }",
        );
        // Four Ahem glyphs of 10px. An auto width that filled would be 790.
        assert!(
            rects_of(&tree, FragmentKind::Block).contains(&(px(10), px(0), px(40), px(20))),
            "{:?}",
            rects_of(&tree, FragmentKind::Block)
        );
    }

    /// An absolutely positioned box does not break the inline run it sits in.
    ///
    /// §9.2.1.1's anonymous box rule is about in-flow block-level content, and an
    /// out-of-flow box is not that — the same rule a float gets.
    #[test]
    fn block_an_absolute_box_does_not_split_the_run_around_it() {
        let (tree, _) = layout(
            "<html><body><div>before<span id=a></span>after</div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             div { font-size: 10px; line-height: 20px } \
             #a { position: absolute; width: 10px; height: 10px }",
        );
        assert!(
            !boxes(&tree)
                .iter()
                .any(|b| b.0 == FragmentKind::AnonymousBlock),
            "{:?}",
            boxes(&tree)
        );
        assert_eq!(rects_of(&tree, FragmentKind::Line).len(), 1);
    }

    /// §10.4: `max-width` caps the used width.
    #[test]
    fn block_max_width_caps_the_used_width() {
        let (tree, _) = layout(
            "<html><body><div id=d></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #d { max-width: 100px; height: 10px }",
        );
        assert!(
            rects_of(&tree, FragmentKind::Block).contains(&(px(0), px(0), px(100), px(10))),
            "an auto width fills to 800 and is then capped: {:?}",
            rects_of(&tree, FragmentKind::Block)
        );
    }

    /// §10.4 reruns §10.3.3 with the clamped width, so `margin: 0 auto` plus
    /// `max-width` centres: the centred-container pattern of nearly every page.
    #[test]
    fn block_auto_margins_centre_a_box_that_max_width_clamped() {
        let (tree, _) = layout(
            "<html><body><div id=d></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #d { max-width: 200px; margin: 0 auto; height: 10px }",
        );
        assert!(
            rects_of(&tree, FragmentKind::Block).contains(&(px(300), px(0), px(200), px(10))),
            "{:?}",
            rects_of(&tree, FragmentKind::Block)
        );
    }

    /// css-sizing-3 section 3: `box-sizing: border-box` takes padding and border
    /// out of `width`, `height` and the bounds.
    #[test]
    fn block_border_box_sizing_applies_to_width_height_and_bounds() {
        let (tree, _) = layout(
            "<html><body><div id=d></div><div id=e></div></body></html>",
            "html, body, div { display: block; margin: 0 } \
             #d { box-sizing: border-box; width: 100px; height: 50px; padding: 10px; \
                  border: 5px solid } \
             #e { box-sizing: border-box; width: 100%; max-width: 120px; min-height: 40px; \
                  padding: 10px }",
        );
        let rects = rects_of(&tree, FragmentKind::Block);
        assert!(
            rects.contains(&(px(0), px(0), px(100), px(50))),
            "{rects:?}"
        );
        assert!(
            rects.contains(&(px(0), px(50), px(120), px(40))),
            "{rects:?}"
        );
    }

    /// §10.6.4: `top` and `bottom` with `height: auto` solve for the height.
    #[test]
    fn block_an_absolute_box_with_top_and_bottom_stretches() {
        let (tree, _) = layout(
            "<html><body><div id=p><div id=a></div></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #p { position: relative; width: 200px; height: 100px } \
             #a { position: absolute; top: 10px; bottom: 20px; left: 0; width: 30px }",
        );
        assert!(
            rects_of(&tree, FragmentKind::Block).contains(&(px(0), px(10), px(30), px(70))),
            "{:?}",
            rects_of(&tree, FragmentKind::Block)
        );
    }

    /// §10.5: a percentage height resolves against a definite parent height; an
    /// auto-height parent leaves it `auto`.
    #[test]
    fn block_percentage_heights_resolve_against_a_definite_parent() {
        let (tree, _) = layout(
            "<html><body><div id=p><div id=c></div></div><div id=q><div id=r></div></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #p { height: 200px } #c { height: 25% } #r { height: 50% }",
        );
        let rects = rects_of(&tree, FragmentKind::Block);
        assert!(
            rects.contains(&(px(0), px(0), px(800), px(50))),
            "{rects:?}"
        );
        assert!(
            rects.contains(&(px(0), px(200), px(800), px(0))),
            "{rects:?}"
        );
    }

    /// css-sizing-3 section 3.1 and css-sizing-4: intrinsic keywords and
    /// `aspect-ratio`.
    #[test]
    fn block_width_max_content_and_aspect_ratio() {
        let (tree, _) = layout(
            "<html><body><div id=a>ab</div><div id=b></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #a { width: max-content; font: 10px Ahem; line-height: 10px } \
             #b { width: 200px; aspect-ratio: 2 / 1 }",
        );
        let rects = rects_of(&tree, FragmentKind::Block);
        assert!(
            rects.iter().any(|r| r.2 == px(20)),
            "two 10px glyphs: {rects:?}"
        );
        assert!(
            rects.iter().any(|r| r.2 == px(200) && r.3 == px(100)),
            "{rects:?}"
        );
    }

    /// §10.3.7, §10.6.4: percentage `top`/`left` against the containing block, and
    /// `auto` margins centring a box between two insets.
    #[test]
    fn block_an_absolute_box_resolves_percentage_insets_and_auto_margins() {
        let (tree, _) = layout(
            "<html><body><div id=p><div id=a></div><div id=b></div></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #p { position: relative; width: 200px; height: 100px } \
             #a { position: absolute; top: 50%; left: 50%; width: 20px; height: 10px; \
                  margin: -5px 0 0 -10px } \
             #b { position: absolute; inset: 0; width: 40px; height: 20px; margin: auto }",
        );
        let rects = rects_of(&tree, FragmentKind::Block);
        assert!(
            rects.contains(&(px(90), px(45), px(20), px(10))),
            "{rects:?}"
        );
        assert!(
            rects.contains(&(px(80), px(40), px(40), px(20))),
            "{rects:?}"
        );
    }

    /// css-transforms-1: a translation moves the box and its subtree, with
    /// percentages of the box's own border box.
    #[test]
    fn block_transform_translate_shifts_the_box_by_its_own_size() {
        let (tree, _) = layout(
            "<html><body><div id=a></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #a { width: 100px; height: 40px; transform: translate(-50%, 25%) }",
        );
        let rects = rects_of(&tree, FragmentKind::Block);
        assert!(
            rects.contains(&(px(-50), px(10), px(100), px(40))),
            "{rects:?}"
        );
    }

    /// §8.3.1 edge cases real pages hit, each with its hand-computed answer.
    #[test]
    fn block_margin_collapsing_edge_cases() {
        let reset = "html, body, div { display: block; margin: 0; padding: 0 } ";
        let tops = |html: &str, css: &str| -> Vec<(Au, Au)> {
            let (tree, _) = layout(html, &format!("{reset}{css}"));
            rects_of(&tree, FragmentKind::Block)
                .into_iter()
                .map(|r| (r.1, r.3))
                .collect()
        };
        // A parent's top margin collapses with its first child's: 10 and 20 give 20.
        let v = tops(
            "<html><body><div id=p><div id=c></div></div></body></html>",
            "#p { margin-top: 10px } #c { margin-top: 20px; height: 5px }",
        );
        assert!(
            v.contains(&(px(20), px(5))),
            "parent/child top collapse: {v:?}"
        );
        // An empty block's margins collapse through itself and with its siblings:
        // 20, (10 and 30 collapsed through) and 5 give 30.
        let v = tops(
            "<html><body><div id=a></div><div id=e></div><div id=b></div></body></html>",
            "#a { height: 10px; margin-bottom: 20px } #e { margin: 10px 0 30px } \
             #b { height: 10px; margin-top: 5px }",
        );
        assert!(
            v.contains(&(px(40), px(10))),
            "empty block collapses through: {v:?}"
        );
        // Positive and negative: 30 and -10 give 20.
        let v = tops(
            "<html><body><div id=a></div><div id=b></div></body></html>",
            "#a { height: 10px; margin-bottom: 30px } #b { height: 10px; margin-top: -10px }",
        );
        assert!(v.contains(&(px(30), px(10))), "30 and -10 give 20: {v:?}");
        // `overflow: hidden` makes a formatting context root: no parent/child collapse.
        let v = tops(
            "<html><body><div id=p><div id=c></div></div></body></html>",
            "#p { overflow: hidden } #c { margin-top: 20px; height: 5px }",
        );
        assert!(
            v.contains(&(px(20), px(5))) && v.contains(&(px(0), px(25))),
            "overflow:hidden contains: {v:?}"
        );
        // Padding between parent and child stops the collapse.
        let v = tops(
            "<html><body><div id=p><div id=c></div></div></body></html>",
            "#p { padding-top: 1px; margin-top: 10px } #c { margin-top: 20px; height: 5px }",
        );
        assert!(
            v.contains(&(px(31), px(5))),
            "padding stops the collapse: {v:?}"
        );
        // A parent with a definite height does not collapse its last child's bottom
        // margin into its own.
        let v = tops(
            "<html><body><div id=p><div id=c></div></div><div id=n></div></body></html>",
            "#p { height: 50px } #c { height: 5px; margin-bottom: 40px } #n { height: 1px }",
        );
        assert!(
            v.contains(&(px(50), px(1))),
            "definite height keeps the margin inside: {v:?}"
        );
    }

    /// `min-height`/`max-height` with percentages and `overflow` clipping do not
    /// change the layout of what follows.
    #[test]
    fn block_min_and_max_height_bound_the_used_height() {
        let (tree, _) = layout(
            "<html><body><div id=a></div><div id=b><div id=c></div></div><div id=d></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #a { min-height: 30px } \
             #b { max-height: 20px; overflow: hidden } #c { height: 100px } \
             #d { height: 10px }",
        );
        let rects = rects_of(&tree, FragmentKind::Block);
        assert!(
            rects.contains(&(px(0), px(0), px(800), px(30))),
            "{rects:?}"
        );
        assert!(
            rects.contains(&(px(0), px(30), px(800), px(20))),
            "{rects:?}"
        );
        assert!(
            rects.contains(&(px(0), px(50), px(800), px(10))),
            "{rects:?}"
        );
    }

    /// §10.4: `min-width` raises it.
    #[test]
    fn block_min_width_raises_the_used_width() {
        let (tree, _) = layout(
            "<html><body><div id=d></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #d { width: 50px; min-width: 200px; height: 10px }",
        );
        assert!(
            rects_of(&tree, FragmentKind::Block).contains(&(px(0), px(0), px(200), px(10))),
            "{:?}",
            rects_of(&tree, FragmentKind::Block)
        );
    }

    /// §10.4's order: `max` is applied first, so `min` wins a conflict.
    ///
    /// The whole reason [`Bounds`] keeps the two rather than clamping eagerly.
    /// Clamping in the other order gives 100 here, looks entirely reasonable, and
    /// is wrong.
    #[test]
    fn block_min_width_wins_when_it_exceeds_max_width() {
        let (tree, _) = layout(
            "<html><body><div id=d></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #d { width: 400px; min-width: 300px; max-width: 100px; height: 10px }",
        );
        assert!(
            rects_of(&tree, FragmentKind::Block).contains(&(px(0), px(0), px(300), px(10))),
            "min-width beats max-width: {:?}",
            rects_of(&tree, FragmentKind::Block)
        );
    }

    /// §10.7: `min-height` raises a content height.
    #[test]
    fn block_min_height_raises_an_auto_height() {
        let (tree, _) = layout(
            "<html><body><div id=d><div id=k></div></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #d { min-height: 60px } #k { height: 10px }",
        );
        assert!(
            rects_of(&tree, FragmentKind::Block).contains(&(px(0), px(0), px(800), px(60))),
            "{:?}",
            rects_of(&tree, FragmentKind::Block)
        );
    }

    /// §10.7: `max-height` caps it, including a stated `height`.
    #[test]
    fn block_max_height_caps_a_stated_height() {
        let (tree, _) = layout(
            "<html><body><div id=d></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #d { height: 90px; max-height: 30px }",
        );
        assert!(
            rects_of(&tree, FragmentKind::Block).contains(&(px(0), px(0), px(800), px(30))),
            "{:?}",
            rects_of(&tree, FragmentKind::Block)
        );
    }

    /// §10.7: a percentage `min-height` against an auto height is ignored.
    ///
    /// Not rounded to zero and not resolved against the viewport — the declaration
    /// is treated as if it were not there, which is a different answer from `0`
    /// only when there is also a `max-height` to conflict with, and is the rule.
    #[test]
    fn block_a_percentage_min_height_is_ignored_when_the_basis_is_auto() {
        let (tree, _) = layout(
            "<html><body><div id=d><div id=k></div></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #d { min-height: 50% } #k { height: 10px }",
        );
        // Counted, not searched for: the child is 10 tall whatever happens to its
        // parent, so `contains` passes either way. The ICB, html, body and the div
        // are all 10 tall only if the declaration really was ignored.
        assert_eq!(
            count_rect(&tree, (px(0), px(0), px(800), px(10))),
            5,
            "every box is as tall as the content: {:?}",
            rects_of(&tree, FragmentKind::Block)
        );
    }

    /// §8.3.1: a parent with no top border or padding shares its child's margin.
    ///
    /// The child does not move — it was always going to end up 20px down — but the
    /// *parent* does, because the margin is outside it rather than inside. That is
    /// the whole visible effect of through-collapsing and the reason it is easy to
    /// get wrong in a way nothing notices: the text lands in the right place while
    /// every background and border is 20px too tall.
    ///
    /// `html` and `body` are in the count too: they have no border or padding
    /// here either, so all four boxes come to rest on the same rectangle.
    #[test]
    fn block_a_childs_top_margin_collapses_out_through_its_parent() {
        let (tree, _) = layout(
            "<html><body><div id=outer><div id=inner></div></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #inner { margin-top: 20px; height: 10px }",
        );
        assert_eq!(
            count_rect(&tree, (px(0), px(20), px(800), px(10))),
            3,
            "body, outer and inner all sit below the margin: {:?}",
            rects_of(&tree, FragmentKind::Block)
        );
        assert_eq!(
            count_rect(&tree, (px(0), px(0), px(800), px(30))),
            2,
            "the root element contains the margin, and what contains it: {:?}",
            rects_of(&tree, FragmentKind::Block)
        );
    }

    /// One pixel of padding stops it: the margin stays inside (§8.3.1).
    ///
    /// The control. Collapsing unconditionally passes the test above and fails
    /// this, and "unconditionally" is the shape the obvious implementation takes.
    #[test]
    fn block_padding_stops_a_margin_collapsing_through() {
        let (tree, _) = layout(
            "<html><body><div id=outer><div id=inner></div></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #outer { padding-top: 1px } \
             #inner { margin-top: 20px; height: 10px }",
        );
        let blocks = rects_of(&tree, FragmentKind::Block);
        assert_eq!(
            count_rect(&tree, (px(0), px(0), px(800), px(31))),
            4,
            "the ICB, html, body and outer all contain the margin: {blocks:?}"
        );
        assert!(
            blocks.contains(&(px(0), px(21), px(800), px(10))),
            "the child is below the padding as well as the margin: {blocks:?}"
        );
    }

    /// §8.3.1: the last child's bottom margin collapses out too.
    #[test]
    fn block_a_childs_bottom_margin_collapses_out_through_its_parent() {
        let (tree, _) = layout(
            "<html><body><div id=outer><div id=inner></div></div><div id=after></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #inner { margin-bottom: 20px; height: 10px } \
             #after { height: 5px }",
        );
        let blocks = rects_of(&tree, FragmentKind::Block);
        assert_eq!(
            count_rect(&tree, (px(0), px(0), px(800), px(10))),
            2,
            "outer and inner are both as tall as the content, with the margin \
             outside them: {blocks:?}"
        );
        assert!(
            blocks.contains(&(px(0), px(30), px(800), px(5))),
            "the next sibling is still pushed down by the collapsed margin: {blocks:?}"
        );
    }

    /// A stated `height` stops the bottom margin collapsing out (§8.3.1).
    #[test]
    fn block_a_stated_height_stops_the_bottom_margin_collapsing_through() {
        let (tree, _) = layout(
            "<html><body><div id=outer><div id=inner></div></div><div id=after></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #outer { height: 40px } \
             #inner { margin-bottom: 20px; height: 10px } \
             #after { height: 5px }",
        );
        let blocks = rects_of(&tree, FragmentKind::Block);
        assert!(
            blocks.contains(&(px(0), px(40), px(800), px(5))),
            "the sibling follows the stated height with no margin outside it: \
             {blocks:?}"
        );
        assert!(
            blocks.contains(&(px(0), px(0), px(800), px(40))),
            "the stated height is what it says, margin and all: {blocks:?}"
        );
    }

    /// §8.3.1: a formatting context root does not collapse with its children.
    ///
    /// The other half of what `display: flow-root` is for — the first half being
    /// that it contains its floats.
    #[test]
    fn block_a_flow_root_does_not_collapse_with_its_children() {
        let (tree, _) = layout(
            "<html><body><div id=outer><div id=inner></div></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #outer { display: flow-root } \
             #inner { margin-top: 20px; height: 10px }",
        );
        let blocks = rects_of(&tree, FragmentKind::Block);
        assert_eq!(
            count_rect(&tree, (px(0), px(0), px(800), px(30))),
            4,
            "the flow-root contains the margin, and so do the boxes above it: \
             {blocks:?}"
        );
    }

    /// The collapse runs through every level it can reach (§8.3.1).
    ///
    /// Adjoining is transitive: nested boxes with nothing between them share one
    /// margin, not one each. A version that collapsed a single level deep would
    /// pass every test above and fail this.
    ///
    /// **Five boxes, not three.** `html` and `body` have no border or padding here
    /// either, so the margin keeps going and comes to rest against the initial
    /// containing block — which stops it, because the ICB is a formatting context
    /// root. That is the correct answer and it is not the one this test first
    /// asserted: the engine was right and the expectation was short by two.
    #[test]
    fn block_margins_collapse_through_several_levels() {
        let (tree, _) = layout(
            "<html><body><div id=a><div id=b><div id=c></div></div></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #c { margin-top: 20px; height: 10px }",
        );
        let blocks = rects_of(&tree, FragmentKind::Block);
        let stacked = blocks
            .iter()
            .filter(|r| **r == (px(0), px(20), px(800), px(10)))
            .count();
        assert_eq!(
            stacked, 4,
            "body and all three divs start at 20 and are 10 tall: {blocks:?}"
        );
        assert!(
            blocks.contains(&(px(0), px(0), px(800), px(30))),
            "the root element stops the collapse: {blocks:?}"
        );
    }

    /// §8.3.1's third case: an empty box's own two margins are one margin.
    ///
    /// The everyday shape is an empty `<div>` between two paragraphs. Without this
    /// it separates them by two collapsed margins instead of one, and the page is
    /// visibly too tall in a way that is hard to attribute to the empty div.
    #[test]
    fn block_an_empty_box_collapses_its_own_margins_together() {
        let (tree, _) = layout(
            "<html><body><div id=a></div><div id=empty></div><div id=c></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 }              #a { height: 10px; margin-bottom: 20px }              #empty { margin: 30px 0 }              #c { margin-top: 10px; height: 10px }",
        );
        let blocks = rects_of(&tree, FragmentKind::Block);
        assert!(
            blocks.contains(&(px(0), px(40), px(800), px(10))),
            "all four margins collapse to one 30: 10 of content then 30, not 70:              {blocks:?}"
        );
        assert!(
            blocks.contains(&(px(0), px(40), px(800), px(0))),
            "the empty box sits at the end of the margin before it (§8.3.1's              \"as if it had a non-zero bottom border\"): {blocks:?}"
        );
    }

    /// A border stops it: the box is no longer self-collapsing (§8.3.1).
    ///
    /// The control. Treating every zero-height box as self-collapsing passes the
    /// test above and fails this.
    #[test]
    fn block_a_border_stops_a_box_self_collapsing() {
        let (tree, _) = layout(
            "<html><body><div id=empty></div><div id=c></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 }              #empty { margin: 30px 0; border-top: 1px solid black }              #c { margin-top: 10px; height: 10px }",
        );
        let blocks = rects_of(&tree, FragmentKind::Block);
        assert!(
            blocks.contains(&(px(0), px(30), px(800), px(1))),
            "the box is 1px tall and below its own top margin: {blocks:?}"
        );
        assert!(
            blocks.contains(&(px(0), px(61), px(800), px(10))),
            "30 + 1 + collapse(30, 10): the two margins no longer meet: {blocks:?}"
        );
    }

    /// `min-height` stops it too, because the box is no longer zero-high.
    #[test]
    fn block_a_min_height_stops_a_box_self_collapsing() {
        let (tree, _) = layout(
            "<html><body><div id=empty></div><div id=c></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 }              #empty { margin: 30px 0; min-height: 5px }              #c { margin-top: 10px; height: 10px }",
        );
        assert!(
            rects_of(&tree, FragmentKind::Block).contains(&(px(0), px(65), px(800), px(10))),
            "30 + 5 + collapse(30, 10): {:?}",
            rects_of(&tree, FragmentKind::Block)
        );
    }

    /// §9.5: a float is out of flow, so the block after it does not move down.
    ///
    /// The defining property, and the one that is invisible in a rendering when it
    /// is wrong in the other direction — a float laid out in flow just looks like a
    /// block, which is exactly how it looked before this existed.
    #[test]
    fn block_a_float_does_not_push_the_next_block_down() {
        let (tree, _) = layout(
            "<html><body><div id=f></div><div id=b></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #f { float: left; width: 50px; height: 40px } \
             #b { height: 30px }",
        );
        let blocks = rects_of(&tree, FragmentKind::Block);
        assert!(
            blocks.contains(&(px(0), px(0), px(50), px(40))),
            "the float is at the top-start corner: {blocks:?}"
        );
        assert!(
            blocks.contains(&(px(0), px(0), px(800), px(30))),
            "the in-flow block starts at the top too, beneath the float: {blocks:?}"
        );
    }

    /// §9.5: line boxes shorten and shift to make room for a float.
    #[test]
    fn block_text_flows_beside_a_float() {
        let (tree, _) = layout(
            "<html><body><div><span id=f></span>aaaa bbbb cccc</div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             div { width: 100px; font-size: 10px; line-height: 20px } \
             #f { float: left; width: 40px; height: 20px }",
        );
        let lines = rects_of(&tree, FragmentKind::Line);
        assert!(!lines.is_empty(), "the text laid out at all");
        assert_eq!(
            lines[0].0,
            px(40),
            "the first line starts past the float: {lines:?}"
        );
        assert_eq!(
            lines[1].0,
            px(0),
            "the second line is below the float and starts at the edge: {lines:?}"
        );
    }

    /// A float does not force an anonymous block around the text it interrupts.
    ///
    /// §9.2.1.1 is about in-flow block-level boxes. Treating a float as one split
    /// `text<float>text` into two stacked anonymous blocks, which is the opposite
    /// of what a float is for.
    #[test]
    fn block_a_float_does_not_split_the_run_around_it() {
        let (tree, _) = layout(
            "<html><body><div>before<span id=f></span>after</div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             div { font-size: 10px; line-height: 20px } \
             #f { float: left; width: 10px; height: 10px }",
        );
        assert!(
            !boxes(&tree)
                .iter()
                .any(|b| b.0 == FragmentKind::AnonymousBlock),
            "a float is out of flow and generates no anonymous siblings: {:?}",
            boxes(&tree)
        );
        assert_eq!(
            rects_of(&tree, FragmentKind::Line).len(),
            1,
            "the text on both sides of the float is one run, so one line"
        );
    }

    /// §10.3.5: a float with `width: auto` shrinks to fit rather than filling.
    #[test]
    fn block_a_float_shrinks_to_fit_its_content() {
        let (tree, _) = layout(
            "<html><body><div id=f>abcd</div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #f { float: left; font-size: 10px; line-height: 20px }",
        );
        let floats: Vec<_> = rects_of(&tree, FragmentKind::Block)
            .into_iter()
            .filter(|r| r.2 < px(800))
            .collect();
        // Four Ahem glyphs, one em (10px) each. An in-flow block would be 800 wide.
        assert_eq!(
            floats,
            vec![(px(0), px(0), px(40), px(20))],
            "the float is as wide as its text, not as wide as the page"
        );
    }

    /// §9.5.2: `clear` pushes a box below the floats it names.
    #[test]
    fn block_clear_pushes_a_block_below_the_float() {
        let (tree, _) = layout(
            "<html><body><div id=f></div><div id=b></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #f { float: left; width: 50px; height: 40px } \
             #b { clear: left; height: 30px }",
        );
        assert!(
            rects_of(&tree, FragmentKind::Block).contains(&(px(0), px(40), px(800), px(30))),
            "the cleared block starts below the float's bottom edge: {:?}",
            rects_of(&tree, FragmentKind::Block)
        );
    }

    /// The clearfix: an empty block that clears holds its parent open to below the
    /// floats, though it has no height of its own and both margins are nothing.
    #[test]
    fn block_an_empty_block_that_clears_contains_the_floats() {
        let sheet = "html, body, div { display: block; margin: 0; padding: 0 } \
             #f { float: left; width: 50px; height: 40px } #e { clear: both } \
             #n { height: 10px } #m { height: 5px; margin-top: 7px }";
        for (inside, parent, next) in [
            ("<div id=f></div><div id=e></div>", 40, 40),
            // What comes after it in the same box is under the floats too.
            ("<div id=f></div><div id=e></div><div id=m></div>", 52, 52),
            // One that is under the floats already is where it was.
            (
                "<div id=f></div><div style='height:60px'></div><div id=e></div>",
                60,
                60,
            ),
            // Its own margin ends inside, and does not come out of the parent.
            (
                "<div id=f></div><div id=e style='margin-bottom:9px'></div>",
                49,
                49,
            ),
            // With nothing to clear it is an empty block like any.
            ("<div id=e></div>", 0, 0),
        ] {
            let (tree, _) = layout(
                &format!("<html><body><div>{inside}</div><div id=n></div></body></html>"),
                sheet,
            );
            let got = rects_of(&tree, FragmentKind::Block);
            assert!(
                got.contains(&(px(0), px(next), px(800), px(10)))
                    && got.contains(&(px(0), px(0), px(800), px(parent))),
                "{inside}: {got:?}"
            );
        }
    }

    /// `clear` on the other side does not move the box.
    ///
    /// The control for the test above: a `clear` implemented as "always drop below
    /// every float" would pass that one and fail this.
    #[test]
    fn block_clear_on_the_other_side_does_nothing() {
        let (tree, _) = layout(
            "<html><body><div id=f></div><div id=b></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #f { float: left; width: 50px; height: 40px } \
             #b { clear: right; height: 30px }",
        );
        assert!(
            rects_of(&tree, FragmentKind::Block).contains(&(px(0), px(0), px(800), px(30))),
            "there are no end-side floats to clear: {:?}",
            rects_of(&tree, FragmentKind::Block)
        );
    }

    /// §10.6.7: a formatting context root stretches to contain its own floats.
    #[test]
    fn block_a_flow_root_contains_its_floats() {
        let (tree, _) = layout(
            "<html><body><div id=r><div id=f></div></div></body></html>",
            "html, body { display: block; margin: 0; padding: 0 } \
             #r { display: flow-root } \
             #f { float: left; width: 50px; height: 40px }",
        );
        assert!(
            rects_of(&tree, FragmentKind::Block).contains(&(px(0), px(0), px(800), px(40))),
            "the flow-root is as tall as the float inside it: {:?}",
            rects_of(&tree, FragmentKind::Block)
        );
    }

    /// §9.4.1: `overflow` other than `visible` establishes a formatting context.
    ///
    /// A scroll container cannot let a float escape it -- there would be nothing
    /// to scroll to -- so `overflow: hidden` contains its floats for the same
    /// reason `display: flow-root` does. It is the older way of asking for it, and
    /// still the more common one in the wild.
    #[test]
    fn block_overflow_hidden_contains_its_floats() {
        let (tree, _) = layout(
            "<html><body><div id=r><div id=f></div></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 }              #r { overflow: hidden }              #f { float: left; width: 50px; height: 40px }",
        );
        assert!(
            rects_of(&tree, FragmentKind::Block).contains(&(px(0), px(0), px(800), px(40))),
            "the scroll container is as tall as the float inside it: {:?}",
            rects_of(&tree, FragmentKind::Block)
        );
    }

    /// And it stops margins collapsing through, which is the same rule.
    ///
    /// Written with `overflow-y` alone to catch a single-axis read, which it does
    /// not do: css-overflow-3 §3.1 makes the other axis compute to `auto` when one
    /// is not `visible`, so `overflow-x` already carries it. Kept because the
    /// margin half of §9.4.1 is worth asserting on its own, and noted here so the
    /// next person does not read it as coverage it does not give.
    #[test]
    fn block_overflow_y_stops_a_margin_collapsing_through() {
        let (tree, _) = layout(
            "<html><body><div id=outer><div id=inner></div></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 }              #outer { overflow-y: scroll }              #inner { margin-top: 20px; height: 10px }",
        );
        assert_eq!(
            count_rect(&tree, (px(0), px(0), px(800), px(30))),
            4,
            "the scroll container contains the margin: {:?}",
            rects_of(&tree, FragmentKind::Block)
        );
    }

    /// A plain block container does *not* contain its floats.
    ///
    /// The rule that looks like a bug in every rendering, and the reason
    /// `display: flow-root` exists at all. Asserted because the tempting fix is to
    /// make every container contain its floats, which would break far more pages
    /// than it fixed.
    #[test]
    fn block_a_plain_block_does_not_contain_its_floats() {
        let (tree, _) = layout(
            "<html><body><div id=r><div id=f></div></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0 } \
             #f { float: left; width: 50px; height: 40px }",
        );
        assert!(
            rects_of(&tree, FragmentKind::Block).contains(&(px(0), px(0), px(800), px(0))),
            "the container has no in-flow content, so it is zero-high: {:?}",
            rects_of(&tree, FragmentKind::Block)
        );
    }

    /// `display: flow-root` is a block container, not an unimplemented context.
    ///
    /// Found by the reftest corpus rather than reasoned about: a
    /// `<div style="width: 150px; display: flow-root">` was being thrown away
    /// whole, and the floats inside it were placed against the body's 784px.
    #[test]
    fn block_flow_root_lays_out_as_a_block_container() {
        let (tree, _) = layout(
            "<html><body><div id=r></div></body></html>",
            "html, body { display: block; margin: 0; padding: 0 } \
             #r { display: flow-root; width: 150px; height: 20px }",
        );
        assert!(
            rects_of(&tree, FragmentKind::Block).contains(&(px(0), px(0), px(150), px(20))),
            "flow-root generates a box of its own: {:?}",
            rects_of(&tree, FragmentKind::Block)
        );
    }

    /// §9.2.1.1: inline content with no block-level siblings needs no wrapper.
    ///
    /// The negative half of the rule, and the one a naive implementation gets
    /// wrong by wrapping unconditionally — which costs a level of nesting on every
    /// paragraph on the web and makes the reftest comparison disagree with every
    /// reference that spells the structure out.
    #[test]
    fn block_inline_only_content_generates_no_anonymous_box() {
        let (tree, _) = layout("<html><body><div>just text</div></body></html>", FLAT);
        assert!(
            !kinds(&tree).contains(&FragmentKind::AnonymousBlock),
            "a container of only inline content holds its lines directly: {:?}",
            kinds(&tree)
        );
    }

    /// §9.2.1.1: block-level content with no inline siblings needs no wrapper.
    #[test]
    fn block_block_only_content_generates_no_anonymous_box() {
        let (tree, _) = layout(
            "<html><body><div><p>one</p><p>two</p></div></body></html>",
            FLAT,
        );
        assert!(
            !kinds(&tree).contains(&FragmentKind::AnonymousBlock),
            "a container of only block content generates no wrapper: {:?}",
            kinds(&tree)
        );
    }

    /// Mixed content wraps each inline run, and *only* the inline runs.
    ///
    /// The canonical example from §9.2.1.1. Three items — text, a block, more text
    /// — become three block-level children, two of them anonymous.
    #[test]
    fn block_mixed_content_wraps_each_inline_run() {
        let (tree, _) = layout(
            "<html><body><div>before<p>middle</p>after</div></body></html>",
            FLAT,
        );
        let anonymous = bands(&tree, FragmentKind::AnonymousBlock);
        assert_eq!(
            anonymous.len(),
            2,
            "one anonymous box per inline run, got {:?}",
            kinds(&tree)
        );
    }

    /// The anonymous boxes sit *around* the block, not before it.
    ///
    /// This is the property the restructure exists for. The previous
    /// implementation collected all of a container's inline text into one run laid
    /// out before all of its block children, so "before" and "after" both rendered
    /// above the paragraph. Asserting the count alone would not have caught that;
    /// asserting the sibling sequence is what does.
    #[test]
    fn block_mixed_content_keeps_document_order() {
        let (tree, _) = layout(
            "<html><body><div>before<p>middle</p>after</div></body></html>",
            FLAT,
        );

        // The <div>'s children, by construction: the only fragment in this
        // document with three of them.
        let container = tree
            .in_layout_order()
            .into_iter()
            .map(|(_, id)| id)
            .find(|id| tree.children(*id).len() == 3)
            .expect("the div has three block-level children");

        let sequence: Vec<(FragmentKind, Au, Au)> = tree
            .children(container)
            .iter()
            .filter_map(|id| tree.get(*id))
            .map(|f| (f.kind, f.block_offset, f.size.block))
            .collect();

        // Three 20px bands, stacked, with the real block between the two
        // anonymous ones. Both the kinds and the offsets are asserted: the kinds
        // alone would pass if all three were laid out at the same place, and the
        // offsets alone would pass if the wrapper were the <p>.
        assert_eq!(
            sequence,
            vec![
                (FragmentKind::AnonymousBlock, px(0), px(20)),
                (FragmentKind::Block, px(20), px(20)),
                (FragmentKind::AnonymousBlock, px(40), px(20)),
            ]
        );
    }

    /// A block inside an inline splits the run around it (§9.2.1.1).
    ///
    /// `block-in-inline`, which is what most of the vendored `box-display` and
    /// `visuren` reftests exercise. The `<span>` is not a box this phase lays out,
    /// but its *content* is, and the block-level child inside it still has to end
    /// the run it interrupts rather than being hoisted past it.
    #[test]
    fn block_a_block_inside_an_inline_splits_the_run() {
        let (tree, _) = layout(
            "<html><body><div><span>before<p>middle</p>after</span></div></body></html>",
            FLAT,
        );
        assert_eq!(
            bands(&tree, FragmentKind::AnonymousBlock).len(),
            2,
            "the block ends the run inside the span: {:?}",
            kinds(&tree)
        );
    }

    /// Whitespace between two blocks generates no anonymous box (§9.2.1.1).
    ///
    /// Every hand-written document has a newline between its block elements, and
    /// wrapping each one would put an empty line box between every pair of
    /// paragraphs on the web — visible as extra height, not as nothing.
    #[test]
    fn block_whitespace_between_blocks_generates_no_anonymous_box() {
        let (tree, _) = layout(
            "<html><body><div>\n  <p>one</p>\n  <p>two</p>\n</div></body></html>",
            FLAT,
        );
        assert!(
            !kinds(&tree).contains(&FragmentKind::AnonymousBlock),
            "collapsible white space generates no box: {:?}",
            kinds(&tree)
        );
    }

    /// `display: none` contributes no content, not even text (§9.2.4).
    ///
    /// Distinct from the formatting contexts this phase declines to lay out, whose
    /// text *does* belong to the run around them. Getting the two confused put the
    /// UA stylesheet's `title { display: none }` into an anonymous block at the top
    /// of every document in the reftest corpus.
    #[test]
    fn block_display_none_contributes_no_text() {
        let css = "html, body, div { display: block; margin: 0; padding: 0 } \
             .hidden { display: none } * { font-size: 10px; line-height: 20px }";
        let (tree, _) = layout(
            "<html><body><div><span class=hidden>invisible</span></div></body></html>",
            css,
        );
        assert!(
            !kinds(&tree).contains(&FragmentKind::Line),
            "a display:none subtree produces no line boxes: {:?}",
            kinds(&tree)
        );
    }

    #[test]
    fn block_auto_width_fills_the_containing_block() {
        let (tree, _arena) = layout(
            "<html><body><div id=a></div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0; border: 0 }",
        );
        // The initial containing block, then html, body, div.
        let order = tree.in_layout_order();
        assert_eq!(order.len(), 4, "icb + html + body + div");
        for (_, id) in &order {
            let fragment = tree.get(*id).expect("every id resolves");
            assert_eq!(
                fragment.size.inline,
                px(800),
                "auto width fills the containing block all the way down"
            );
        }
    }

    #[test]
    fn block_margins_and_padding_reduce_the_content_width() {
        let (tree, _arena) = layout(
            "<html><body><div id=a></div></body></html>",
            "html, body { display: block; margin: 0; padding: 0 } \
             div { display: block; margin: 0 10px; padding: 0 20px; border: 0 }",
        );
        let order = tree.in_layout_order();
        let div = order.last().expect("the div is deepest").1;
        let fragment = tree.get(div).expect("resolves");
        // Border box = content + padding. 800 - 2*10 margin = 780 border box.
        assert_eq!(
            fragment.size.inline,
            px(780),
            "margins come out of the containing block before the border box"
        );
        assert_eq!(
            fragment.inline_offset,
            px(10),
            "the box sits inside its own left margin"
        );
    }

    #[test]
    fn block_heights_stack_along_the_block_axis() {
        let (tree, _arena) = layout(
            "<html><body><div id=a></div><div id=b></div></body></html>",
            "html, body { display: block; margin: 0; padding: 0 } \
             div { display: block; height: 50px; margin: 0; padding: 0; border: 0 }",
        );
        let order = tree.in_layout_order();
        let divs: Vec<_> = order.iter().skip(3).collect();
        assert_eq!(divs.len(), 2, "icb + html + body, then two divs");

        let first = tree.get(divs[0].1).expect("resolves");
        let second = tree.get(divs[1].1).expect("resolves");
        assert_eq!(first.block_offset, px(0));
        assert_eq!(
            second.block_offset,
            px(50),
            "the second box starts where the first ends"
        );
    }

    /// `height: auto` is the content's height, summed up the tree.
    #[test]
    fn block_auto_height_comes_from_the_children() {
        let (tree, _arena) = layout(
            "<html><body><div id=a></div><div id=b></div></body></html>",
            "html, body { display: block; margin: 0; padding: 0 } \
             div { display: block; height: 30px; margin: 0; padding: 0; border: 0 }",
        );
        let root = tree.root().expect("a root fragment");
        let icb = tree.get(root).expect("resolves");
        assert_eq!(
            icb.size.block,
            px(60),
            "two 30px children make a 60px auto-height ancestor"
        );
    }

    /// An over-wide box does not produce a negative content width.
    #[test]
    fn block_over_constrained_width_saturates_at_zero() {
        let (tree, _arena) = layout(
            "<html><body><div id=a></div></body></html>",
            "html, body { display: block; margin: 0; padding: 0 } \
             div { display: block; margin: 0 1000px; padding: 0; border: 0 }",
        );
        let order = tree.in_layout_order();
        let div = order.last().expect("the div is deepest").1;
        let fragment = tree.get(div).expect("resolves");
        assert_eq!(
            fragment.size.inline,
            px(0),
            "margins wider than the containing block leave no content, not a negative width"
        );
    }
    /// Text gives its container a height, which is what `height: auto` means for
    /// a block whose content is inline.
    ///
    /// Before inline layout existed this returned zero — wrong rather than
    /// incomplete, and the reason the reftest gate item could not be claimed.
    #[test]
    fn block_text_content_gives_the_container_a_height() {
        let (tree, _arena) = layout(
            "<html><body><div id=a>hello world</div></body></html>",
            "html, body, div { display: block; margin: 0; padding: 0;              font-size: 16px; line-height: 20px }",
        );
        let order = tree.in_layout_order();
        let div = order
            .iter()
            .find(|(depth, _)| *depth == 3)
            .expect("icb > html > body > div");
        let fragment = tree.get(div.1).expect("resolves");
        assert_eq!(
            fragment.size.block,
            px(20),
            "one line of text at line-height 20px makes a 20px tall block"
        );
        assert_eq!(
            tree.children(div.1).len(),
            1,
            "the text produced exactly one line fragment"
        );
    }

    /// Text wider than its container wraps, and each line adds height.
    #[test]
    fn block_text_wraps_and_each_line_adds_height() {
        let (tree, _arena) = layout(
            "<html><body><div id=a>aaa bbb ccc ddd</div></body></html>",
            "html, body { display: block; margin: 0; padding: 0 }              div { display: block; width: 60px; margin: 0; padding: 0;              font-size: 16px; line-height: 20px }",
        );
        let order = tree.in_layout_order();
        let div = order
            .iter()
            .find(|(depth, _)| *depth == 3)
            .expect("icb > html > body > div");
        let lines = tree.children(div.1).len();
        assert!(
            lines > 1,
            "four words in a 60px box must wrap, got {lines} line(s)"
        );
        let fragment = tree.get(div.1).expect("resolves");
        assert_eq!(
            fragment.size.block,
            px(20) * i32::try_from(lines).expect("few lines"),
            "the block is as tall as its lines"
        );
    }
    /// Adjoining sibling margins collapse to the larger, not the sum (§8.3.1).
    #[test]
    fn block_adjoining_sibling_margins_collapse_to_the_larger() {
        let (tree, _arena) = layout(
            "<html><body><div id=a></div><div id=b></div></body></html>",
            "html, body { display: block; margin: 0; padding: 0 }              div { display: block; height: 20px; padding: 0; border: 0 }              #a { margin-bottom: 30px } #b { margin-top: 10px }",
        );
        let order = tree.in_layout_order();
        let second = order
            .iter()
            .filter(|(depth, _)| *depth == 3)
            .nth(1)
            .expect("two divs at depth 3");
        let fragment = tree.get(second.1).expect("resolves");
        assert_eq!(
            fragment.block_offset,
            px(50),
            "20px box + max(30, 10) collapsed margin, not 20 + 30 + 10"
        );
    }

    /// A positive and a negative margin add rather than taking a maximum.
    #[test]
    fn block_opposite_sign_margins_are_summed() {
        let (tree, _arena) = layout(
            "<html><body><div id=a></div><div id=b></div></body></html>",
            "html, body { display: block; margin: 0; padding: 0 }              div { display: block; height: 20px; padding: 0; border: 0 }              #a { margin-bottom: 30px } #b { margin-top: -10px }",
        );
        let order = tree.in_layout_order();
        let second = order
            .iter()
            .filter(|(depth, _)| *depth == 3)
            .nth(1)
            .expect("two divs at depth 3");
        let fragment = tree.get(second.1).expect("resolves");
        assert_eq!(
            fragment.block_offset,
            px(40),
            "20px box + (30 + -10), because the signs differ"
        );
    }

    /// Two negative margins collapse to the *more* negative.
    ///
    /// The "maximum of the absolute values" phrasing gets this wrong; §8.3.1 says
    /// the most negative wins, and this is the case that distinguishes them.
    #[test]
    fn block_two_negative_margins_collapse_to_the_more_negative() {
        assert_eq!(collapse(px(-10), px(-30)), px(-30));
        assert_eq!(collapse(px(-30), px(-10)), px(-30));
        assert_eq!(collapse(px(10), px(30)), px(30));
        assert_eq!(collapse(px(30), px(-10)), px(20));
    }
}
