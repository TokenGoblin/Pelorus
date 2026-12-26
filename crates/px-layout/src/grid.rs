//! Grid layout: css-grid-1, built on `block.rs`'s traversal.
//!
//! # How it fits the block traversal
//!
//! Block layout is an explicit stack of `Enter`/`Children`/`Exit` visits. A grid
//! container is a block-level box like any other until its children are
//! scheduled, and then the work splits in two, because the two axes depend on each
//! other in one direction only (css-grid-1 section 11.1):
//!
//! - **`Children`** calls [`Container::begin`]. Placement (section 8) and column
//!   sizing (section 11, inline axis) need only the items' *styles* and their
//!   intrinsic inline sizes, so they run here. The result tells every item the
//!   inline size it will be laid out at ([`Container::item_inline`]), which
//!   `Enter` reads, and then the items are laid out by the ordinary traversal.
//! - **`Exit`** calls [`Container::finish`]. Row sizing needs each item's block
//!   size *at its final column width*, which exists only now. Rows are sized,
//!   the tracks aligned, and every item positioned and stretched.
//!
//! That is the whole interface, and it keeps this module free of the traversal:
//! no recursion, and the nested-grid case is two more entries on the same stack.
//!
//! # Not implemented
//!
//! Masonry is out of scope (ADR 031). `subgrid` is in [`sub`]. `last baseline` is
//! `end`. Orthogonal writing modes and fragmentation are absent. Items whose inline
//! size depends on their block size (aspect ratios) get no second column pass
//! (section 11.1 step 3).
//!
//! # Which side is first
//!
//! Everything here is counted from where a line of text begins. That is the right with
//! `direction: rtl`, and only what leaves this module ([`Placed`], [`ItemInline`],
//! [`Areas`]) is from the left again.
//!
//! # Bounds
//!
//! At most [`MAX_TRACKS`] tracks per axis and lines clamped to +-10,000
//! ([`place::MAX_LINES`]); every inner loop spends from a [`num::Fuel`] budget. A
//! page can make a grid slow-and-wrong, never unbounded.

mod areas;
mod num;
mod place;
mod props;
mod size;
pub(crate) mod sub;

use app_units::Au;
use px_dom::NodeId;
use style::properties::ComputedValues;

use crate::block::{Content, Edges, Intrinsic, computed_style, resolve_edges};
use crate::flex::Rest;
use crate::relay::{Natural, Relay, Stated, Who};
pub(crate) use areas::{Area as AsideArea, Areas};
use num::{Fuel, narrow, wide};
use place::ItemPlace;
use props::{
    Align, Aligned, Breadth, ContainerStyle, Content as Distribution, Explicit, ItemStyle,
    MAX_TRACKS, SizeKind, TrackSpec, justified, resolve, self_align,
};
pub(crate) use props::{Rows, asks_lines, is_rtl, rows_of};
use size::{Avail, Limits, MaxFn, MinFn, Track};
use sub::{ColumnShare, Lent, Lines, Room, RowShare};

/// What is on the left and on the right, as what comes first and last where one begins on
/// the right if `rtl`; and the other way round.
pub(crate) fn from_start<T>((left, right): (T, T), rtl: bool) -> (T, T) {
    if rtl { (right, left) } else { (left, right) }
}

/// Whether `style` makes a grid container.
#[must_use]
pub(crate) fn is_grid_container(style: &ComputedValues) -> bool {
    use style::values::specified::box_::DisplayInside;
    matches!(style.clone_display().inside(), DisplayInside::Grid)
}

/// What `begin` needs to know about the container.
pub(crate) struct Inputs<'d, 's> {
    pub dom: px_css::view::Dom<'d>,
    pub style: &'s ComputedValues,
    /// The content-box inline size the container was given; `None` when only the
    /// container's intrinsic sizes are wanted.
    pub content_inline: Option<Au>,
    /// Whether that size is definite (not a shrink-to-fit result).
    pub inline_definite: bool,
    /// The content-box block size if `height` is a length.
    pub definite_block: Option<Au>,
    pub min_block: Au,
    pub max_block: Option<Au>,
    /// The container's text style: what its anonymous text items are measured
    /// with.
    pub text: crate::text::TextStyle,
    /// What the grid around it lends it.
    pub lines: Option<&'s Lines>,
    /// Splits up what is in a grid inside.
    pub inside: &'s dyn Fn(NodeId) -> Vec<Content>,
}

/// What `Enter` needs to lay a grid item out: the inline-axis facts, which depend
/// on the grid area and so cannot be found by the item itself.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ItemInline {
    /// The inline size percentages on the item resolve against: its grid area.
    pub containing: Au,
    /// The item's content-box inline size.
    pub content_inline: Au,
    pub margin_start: Au,
    pub margin_end: Au,
}

/// What an item contributes to track sizing in the inline axis.
#[derive(Clone, Copy, Debug, Default)]
struct Measure {
    /// Border-box min-content and max-content sizes, without margins.
    min: Au,
    max: Au,
    /// Margins that are not auto, percentages as zero.
    margin: Au,
    /// The content-based minimum size (section 6.6), border-box.
    auto_min: Au,
    /// Its border and padding, which nothing makes it narrower than.
    around: Au,
    /// A definite `width`, border-box.
    definite: Option<Au>,
    /// A non-`auto` `min-width`, border-box.
    explicit_min: Option<Au>,
    /// `min-content` and `max-content`, border-box, where a bound says one of these.
    inside: Option<[Au; 2]>,
}

#[derive(Clone)]
struct ItemData {
    style: ItemStyle,
    /// A picture or a frame, which keeps to its own size where nobody says otherwise.
    picture: Option<NodeId>,
    /// Whether it is a grid that has these columns, and these rows.
    asks: (bool, bool),
    /// What is in it, where it has these columns.
    shares: Vec<ColumnShare>,
    computed: Option<style::servo_arc::Arc<ComputedValues>>,
    slot: usize,
    /// Start track and span, per axis.
    col: (usize, usize),
    row: (usize, usize),
    measure: Measure,
    inline: Option<ItemInline>,
    /// Where the border box begins, from where the content box does.
    x: Au,
    /// How wide the border box is.
    wide: Au,
}

impl ItemData {
    /// Whether it is where its first baseline is that of others of its row.
    fn shares_baseline(&self) -> bool {
        let (above, below) = self.style.margin_auto_block;
        self.style.align.value == Align::Baseline && !above && !below && !self.asks.1
    }

    /// Whether the style gives it a shape (`aspect-ratio`).
    fn shaped(&self) -> bool {
        self.computed
            .as_ref()
            .is_some_and(|c| crate::shape::has_one(c))
    }
}

#[derive(Clone)]
struct Axis {
    /// What its lines are called, and which of them is the first.
    names: place::Names,
    first: i32,
    /// How many tracks it was given by name or by size.
    explicit: i32,
    /// It is the one of the grid around.
    lent: Option<Lent>,
    specs: Vec<TrackSpec>,
    collapsed: Vec<bool>,
}

/// A grid container between `Children` and `Exit`.
#[derive(Clone)]
pub(crate) struct Container {
    cs: ContainerStyle,
    items: Vec<ItemData>,
    slot_item: Vec<Option<usize>>,
    cols: Axis,
    rows: Axis,
    col_gap: Au,
    row_gap: Au,
    col_pos: Vec<Au>,
    col_size: Vec<Au>,
    /// How wide the content box is.
    width: Au,
    definite_block: Option<Au>,
    min_block: Au,
    max_block: Option<Au>,
    fuel: Fuel,
}

/// What [`Container::finish`] comes to.
pub(crate) struct Finished {
    /// The height of the content box.
    pub(crate) height: Au,
    /// The items, in order-modified document order.
    pub(crate) placed: Vec<Placed>,
    /// Where each row starts and ends, from the content box.
    pub(crate) rows: Vec<(Au, Au)>,
    /// How wide each column is, and how tall each row.
    pub(crate) sizes: [Vec<Au>; 2],
    /// How far left, right and down its tracks go from there.
    pub(crate) ends: (Au, Au, Au),
    /// Its first baseline, from the content box (section 10.6).
    pub(crate) first: Option<Au>,
}

/// What `finish` needs to know about each laid-out item.
#[derive(Clone)]
pub(crate) struct Kid {
    pub slot: usize,
    /// What is in it, for a grid that has the rows of this one.
    pub shares: Option<std::rc::Rc<Vec<RowShare>>>,
    /// How tall it is by itself.
    pub natural: Natural,
}

/// Where a laid-out item goes: its border box from the container's.
#[derive(Clone)]
pub(crate) struct Placed {
    pub slot: usize,
    /// The rows of a grid that has these.
    pub rows: Option<Lent>,
    pub at: (Au, Au),
    pub block: Au,
    /// The height of its content box.
    pub stated: Stated,
    /// Its grid area, from the container's border box.
    pub area: crate::scroll::Area,
}

fn floor0(a: Au) -> Au {
    a.max(Au(0))
}

/// How many times to repeat an `auto-fill`/`auto-fit` (section 7.2.3.2).
fn repeat_count(
    rep: &props::AutoRepeat,
    gap: Au,
    space: Option<Au>,
    at_least: Option<Au>,
    basis: Option<Au>,
) -> usize {
    let definite = |spec: &TrackSpec| -> Option<Au> {
        let of = |b: &Breadth| match b {
            Breadth::Len(l) => resolve(l, basis).map(floor0),
            _ => None,
        };
        match (of(&spec.max), of(&spec.min)) {
            (Some(max), Some(min)) => Some(max.max(min)),
            (Some(max), None) => Some(max),
            (None, min) => min,
        }
    };
    let one_px = crate::geom::px(1);
    let mut unit_sum = Au(0);
    for spec in &rep.unit {
        match definite(spec) {
            Some(s) => unit_sum += s.max(one_px),
            None => return 1,
        }
    }
    let mut other_sum = Au(0);
    for spec in &rep.others {
        other_sum += definite(spec).unwrap_or(Au(0));
    }
    let k = i64::try_from(rep.unit.len()).unwrap_or(1).max(1);
    let other_n = i64::try_from(rep.others.len()).unwrap_or(0);
    let per = wide(unit_sum) + k * wide(gap);
    if per <= 0 {
        return 1;
    }
    let base = wide(other_sum) + wide(gap) * (other_n - 1);
    let n = if let Some(space) = space {
        (wide(space) - base) / per
    } else if let Some(min) = at_least {
        let need = wide(min) - base;
        if need <= 0 { 1 } else { (need + per - 1) / per }
    } else {
        1
    };
    let cap = (i64::try_from(MAX_TRACKS).unwrap_or(10_000) - other_n) / k;
    usize::try_from(n.clamp(1, cap.max(1))).unwrap_or(1)
}

fn to_track(spec: &TrackSpec, basis: Option<Au>) -> Track {
    let min = match &spec.min {
        Breadth::Len(l) => resolve(l, basis).map_or(MinFn::Auto, |a| MinFn::Fixed(floor0(a))),
        Breadth::MinContent => MinFn::MinContent,
        Breadth::MaxContent => MinFn::MaxContent,
        Breadth::Auto | Breadth::Flex(_) => MinFn::Auto,
    };
    let max = if let Some(arg) = &spec.fit_content {
        resolve(arg, basis).map_or(MaxFn::Auto, |a| MaxFn::FitContent(floor0(a)))
    } else {
        match &spec.max {
            Breadth::Len(l) => resolve(l, basis).map_or(MaxFn::Auto, |a| MaxFn::Fixed(floor0(a))),
            Breadth::Flex(f) => MaxFn::Flex(*f),
            Breadth::MinContent => MaxFn::MinContent,
            Breadth::MaxContent => MaxFn::MaxContent,
            Breadth::Auto => MaxFn::Auto,
        }
    };
    Track::new(min, max)
}

/// Specs for the implicit grid's tracks from `first` to `last` (exclusive).
fn axis_specs(explicit: &Explicit, auto: &[TrackSpec], first: i32, last: i32) -> Vec<TrackSpec> {
    let len = i64::try_from(explicit.tracks.len()).unwrap_or(0);
    let plen = i64::try_from(auto.len().max(1)).unwrap_or(1);
    let count = usize::try_from((last - first).max(0))
        .unwrap_or(0)
        .min(MAX_TRACKS);
    let mut out = Vec::with_capacity(count);
    for k in 0..count {
        let idx0 = i64::from(first) - 1 + i64::try_from(k).unwrap_or(0);
        let spec = if idx0 >= 0 && idx0 < len {
            explicit
                .tracks
                .get(usize::try_from(idx0).unwrap_or(0))
                .cloned()
        } else if idx0 >= len {
            let j = usize::try_from((idx0 - len) % plen).unwrap_or(0);
            auto.get(j).cloned()
        } else {
            let j = usize::try_from((plen - 1) - ((-idx0 - 1) % plen)).unwrap_or(0);
            auto.get(j).cloned()
        };
        out.push(spec.unwrap_or_else(TrackSpec::auto));
    }
    out
}

/// Gutter after each track: none after the last non-collapsed track, none after a
/// collapsed one (its two gutters coincide, section 7.2.3.2).
fn gaps_for(collapsed: &[bool], gap: Au) -> Vec<Au> {
    let mut out = vec![Au(0); collapsed.len()];
    let mut later_active = false;
    for (i, c) in collapsed.iter().enumerate().rev() {
        if !c {
            if later_active && let Some(g) = out.get_mut(i) {
                *g = gap;
            }
            later_active = true;
        }
    }
    out
}

/// Where each track starts, after distributing `free` space (section 10.5).
fn positions(
    sizes: &[Au],
    gaps: &[Au],
    collapsed: &[bool],
    how: Aligned<Distribution>,
    free: Au,
) -> Vec<Au> {
    let active = i64::try_from(collapsed.iter().filter(|c| !**c).count()).unwrap_or(0);
    let f = wide(free);
    let negative = f < 0;
    let (lead, between) = match how.value {
        Distribution::Normal | Distribution::Stretch | Distribution::Start => (0, 0),
        Distribution::End => (f, 0),
        Distribution::Center => (f / 2, 0),
        Distribution::Between if active > 1 && !negative => (0, f / (active - 1)),
        Distribution::Around if active > 1 && !negative => (f / (2 * active), f / active),
        Distribution::Around | Distribution::Evenly if active == 1 && !negative => (f / 2, 0),
        Distribution::Evenly if active > 1 && !negative => (f / (active + 1), f / (active + 1)),
        Distribution::Between | Distribution::Around | Distribution::Evenly => (0, 0),
    };
    let lead = if negative && how.safe { 0 } else { lead };
    let mut out = Vec::with_capacity(sizes.len());
    let mut running = wide(narrow(i128::from(lead)));
    let mut remaining = active;
    for (i, size) in sizes.iter().enumerate() {
        out.push(narrow(i128::from(running)));
        if collapsed.get(i).copied().unwrap_or(false) {
            continue;
        }
        remaining -= 1;
        running += wide(*size) + wide(gaps.get(i).copied().unwrap_or(Au(0)));
        if remaining > 0 {
            running += between;
        }
    }
    out
}

/// The extent of tracks `start..start+span` given their positions and sizes.
fn area(pos: &[Au], size: &[Au], start: usize, span: usize) -> (Au, Au) {
    let first = pos.get(start).copied().unwrap_or(Au(0));
    let last = start
        .saturating_add(span)
        .saturating_sub(1)
        .min(pos.len().saturating_sub(1));
    let end = pos.get(last).copied().unwrap_or(first) + size.get(last).copied().unwrap_or(Au(0));
    (first, (end - first).max(Au(0)))
}

/// Where a child that is out of the flow would be if the content box of its container, which
/// is so wide and high, were its area (section 9.1).
pub(crate) fn rests(around: &ComputedValues, own: &ComputedValues, room: (Au, Au)) -> [Rest; 2] {
    let halves = |a: Option<Aligned<Align>>, or: Option<Aligned<Align>>| match a.or(or) {
        Some(a) if a.value == Align::Center => (1, a.safe),
        Some(a) if a.value == Align::End => (2, a.safe),
        _ => (0, false),
    };
    let (rtl, inner) = (is_rtl(around), is_rtl(own));
    let mut across = halves(
        justified(own.clone_justify_self().0, rtl, inner),
        justified(around.clone_justify_items().computed.0.0, rtl, inner),
    );
    if rtl {
        across.0 = 2 - across.0;
    }
    let along = halves(
        self_align(own.clone_align_self().0),
        self_align(around.clone_align_items().0),
    );
    [(room.0, across), (room.1, along)].map(|(room, (halves, safe))| Rest { room, halves, safe })
}

/// Position and margins of a box of `size` in an area of `space`.
///
/// Auto margins take positive free space first and disable the alignment; with
/// none, `align` places the box (section 6.5, css-align-3).
#[allow(clippy::too_many_arguments)]
fn align_in_area(
    space: Au,
    size: Au,
    margin: (Au, Au),
    auto: (bool, bool),
    align: Aligned<Align>,
) -> (Au, Au, Au) {
    let (mut a, mut b) = margin;
    let free = space - size - a - b;
    if (auto.0 || auto.1) && free <= Au(0) {
        // One that is `auto` is nothing then, and nothing else moves the box (section 10.2).
        return (a, a, b);
    }
    if (auto.0 || auto.1) && free > Au(0) {
        if auto.0 && auto.1 {
            let half = free / 2;
            a += half;
            b += free - half;
        } else if auto.0 {
            a += free;
        } else {
            b += free;
        }
        return (a, a, b);
    }
    let offset = if free < Au(0) && align.safe {
        Au(0)
    } else {
        match align.value {
            Align::End => free,
            Align::Center => free / 2,
            Align::Normal | Align::Stretch | Align::Start | Align::Baseline => Au(0),
        }
    };
    (a + offset, a, b)
}

impl Container {
    /// Placement and column sizing. Called from the container's `Children` visit.
    pub(crate) fn begin(
        inp: &Inputs<'_, '_>,
        children: &[Content],
        raw: &mut dyn FnMut(NodeId) -> Intrinsic,
    ) -> Self {
        let mut this = Self::build(inp, children, raw);
        this.ask_inside(inp, children, raw);
        this.size_columns(inp);
        this
    }

    /// The container's min-content and max-content content-box inline sizes
    /// (section 5.1: the sum of the tracks sized under each constraint).
    pub(crate) fn intrinsic(
        inp: &Inputs<'_, '_>,
        children: &[Content],
        raw: &mut dyn FnMut(NodeId) -> Intrinsic,
    ) -> (Au, Au) {
        let mut this = Self::build(inp, children, raw);
        this.ask_inside(inp, children, raw);
        let mut out = [Au(0); 2];
        for (slot, avail) in out.iter_mut().zip([Avail::MinContent, Avail::MaxContent]) {
            let (tracks, gaps) = this.run_columns(None, avail);
            for t in &tracks {
                *slot += t.base;
            }
            for g in &gaps {
                *slot += *g;
            }
        }
        (out[0], out[1])
    }

    /// Everything up to column sizing: styles, placement, the track lists.
    fn build(
        inp: &Inputs<'_, '_>,
        children: &[Content],
        raw: &mut dyn FnMut(NodeId) -> Intrinsic,
    ) -> Self {
        let cs = ContainerStyle::new(inp.style);
        let basis_inline = inp.content_inline;
        let mut fuel = Fuel::new();

        let (asks_cols, asks_rows) = asks_lines(inp.style);
        let lines = |asks: bool, of: fn(&Lines) -> &Option<Lent>| {
            let lent = inp.lines.filter(|_| asks)?;
            of(lent).clone()
        };
        let lent_cols = lines(asks_cols, |l| &l.columns);
        let lent_rows = lines(asks_rows, |l| &l.rows);
        // One that has no grid around it has no lines of its own then.
        let mut cs = cs;
        if asks_cols && lent_cols.is_none() {
            cs.columns = None;
        }
        if asks_rows && lent_rows.is_none() {
            cs.rows = None;
        }

        let gutter = |own: &Option<_>, lent: &Option<Lent>, basis: Option<Au>| {
            let own = own
                .as_ref()
                .map(|l| resolve(l, basis.or(Some(Au(0)))).map_or(Au(0), floor0));
            own.or(lent.as_ref().map(|l| l.gap)).unwrap_or(Au(0))
        };
        let col_gap = gutter(&cs.column_gap, &lent_cols, basis_inline);
        let row_gap = gutter(&cs.row_gap, &lent_rows, inp.definite_block);

        // The explicit grid, with auto-repeat counts resolved against the space.
        let col_count = props::auto_repeat_of(&cs.columns).map_or(1, |rep| {
            // Otherwise as many as `max-width` lets there be, or `min-width` asks for.
            let bounds = crate::block::stated_inline_bounds(inp.style);
            let most = bounds.max.map(|m| m.max(bounds.min));
            let space = basis_inline.filter(|_| inp.inline_definite).or(most);
            let at_least = (bounds.min > Au(0)).then_some(bounds.min);
            repeat_count(&rep, col_gap, space, at_least, basis_inline)
        });
        let row_count = props::auto_repeat_of(&cs.rows).map_or(1, |rep| {
            let at_least = (inp.min_block > Au(0)).then_some(inp.min_block);
            let most = inp.max_block.map(|m| m.max(inp.min_block));
            let space = inp.definite_block.or(most);
            repeat_count(&rep, row_gap, space, at_least, inp.definite_block)
        });
        let axis = |lent: &Option<Lent>, count, rows: bool| {
            let (list, areas) = if rows {
                (&cs.rows, cs.area_rows)
            } else {
                (&cs.columns, cs.area_columns)
            };
            match lent {
                None => {
                    let explicit = props::expand(list, count);
                    let n = i32::try_from(explicit.tracks.len()).unwrap_or(0).max(areas);
                    let names = cs.names(&explicit, rows);
                    (explicit, n, names)
                }
                Some(lent) => {
                    let explicit = cs.lent(lent.count, rows);
                    let names = cs.names(&explicit, rows);
                    let names = sub::names_in(&lent.names, 1, lent.count, names);
                    (explicit, lent.count, names)
                }
            }
        };
        let (col_explicit, ecols, col_names) = axis(&lent_cols, col_count, false);
        let (row_explicit, erows, row_names) = axis(&lent_rows, row_count, true);

        // Items, in order-modified document order (section 6.? `order`).
        let mut items: Vec<ItemData> = Vec::new();
        let mut slot_item = vec![None; children.len()];
        for (slot, content) in children.iter().enumerate() {
            let (st, computed, text) = match content {
                Content::Block(node) | Content::Float(node) | Content::InlineBlock(node) => {
                    let Some(computed) = computed_style(inp.dom, *node) else {
                        continue;
                    };
                    (ItemStyle::new(&computed, &cs), Some(computed), None)
                }
                Content::InlineRun(run) => {
                    (ItemStyle::anonymous(&cs), None, Some(run.text.as_str()))
                }
                Content::Absolute(_) => continue,
            };
            let measure = match (&computed, content) {
                (
                    Some(c),
                    Content::Block(node) | Content::Float(node) | Content::InlineBlock(node),
                ) => measure_element(&mut || raw(*node), c, &st),
                _ => {
                    let t = text.unwrap_or("");
                    let (min, max) = crate::text::intrinsic_widths(t, inp.text);
                    Measure {
                        min,
                        max,
                        ..Measure::default()
                    }
                }
            };
            let asks = match (&computed, content) {
                (Some(c), Content::Block(_)) if is_grid_container(c) => asks_lines(c),
                _ => (false, false),
            };
            let picture = match content {
                Content::Block(n) | Content::Float(n) | Content::InlineBlock(n) => {
                    Some(*n).filter(|n| crate::replaced::keeps_its_size(*n))
                }
                _ => None,
            };
            items.push(ItemData {
                style: st,
                picture,
                asks,
                shares: Vec::new(),
                computed,
                slot,
                col: (0, 1),
                row: (0, 1),
                measure,
                inline: None,
                x: Au(0),
                wide: Au(0),
            });
        }
        items.sort_by_key(|i| (i.style.order, i.slot));
        for (index, item) in items.iter().enumerate() {
            if let Some(entry) = slot_item.get_mut(item.slot) {
                *entry = Some(index);
            }
        }

        // Section 8: placement.
        let places: Vec<ItemPlace> = items
            .iter()
            .map(|i| {
                let c =
                    place::resolve_axis(&i.style.columns.0, &i.style.columns.1, ecols, &col_names);
                let r = place::resolve_axis(&i.style.rows.0, &i.style.rows.1, erows, &row_names);
                let c = lent_cols.as_ref().map_or(c, |l| sub::within(c, l.count));
                let r = lent_rows.as_ref().map_or(r, |l| sub::within(r, l.count));
                if cs.column_flow {
                    ItemPlace { major: c, minor: r }
                } else {
                    ItemPlace { major: r, minor: c }
                }
            })
            .collect();
        let (emajor, eminor) = if cs.column_flow {
            (ecols, erows)
        } else {
            (erows, ecols)
        };
        let placement = place::place(&places, emajor, eminor, cs.dense, &mut fuel);
        let (col_lines, row_lines) = if cs.column_flow {
            (placement.major_lines, placement.minor_lines)
        } else {
            (placement.minor_lines, placement.major_lines)
        };
        let clip = |lines: (i32, i32)| (lines.0, lines.1.min(lines.0.saturating_add(10_000)));
        let whole = |lent: &Option<Lent>, lines| lent.as_ref().map_or(lines, |l| (1, l.count + 1));
        let col_lines = whole(&lent_cols, clip(col_lines));
        let row_lines = whole(&lent_rows, clip(row_lines));
        let ncols = usize::try_from(col_lines.1 - col_lines.0).unwrap_or(0);
        let nrows = usize::try_from(row_lines.1 - row_lines.0).unwrap_or(0);

        let index_of = |start: i32, span: i32, first: i32, count: usize| -> (usize, usize) {
            let s = usize::try_from(start - first)
                .unwrap_or(0)
                .min(count.saturating_sub(1));
            let n = usize::try_from(span)
                .unwrap_or(1)
                .max(1)
                .min(count.saturating_sub(s).max(1));
            (s, n)
        };
        for (item, p) in items.iter_mut().zip(&placement.placed) {
            let ((cs0, csp), (rs0, rsp)) = if cs.column_flow {
                ((p.major_start, p.major_span), (p.minor_start, p.minor_span))
            } else {
                ((p.minor_start, p.minor_span), (p.major_start, p.major_span))
            };
            item.col = index_of(cs0, csp, col_lines.0, ncols);
            item.row = index_of(rs0, rsp, row_lines.0, nrows);
        }

        // The implicit grid's tracks.
        let mut cols = Axis {
            names: col_names,
            first: col_lines.0,
            explicit: ecols,
            lent: lent_cols,
            specs: axis_specs(&col_explicit, &cs.auto_columns, col_lines.0, col_lines.1),
            collapsed: vec![false; ncols],
        };
        let mut rows = Axis {
            names: row_names,
            first: row_lines.0,
            explicit: erows,
            lent: lent_rows,
            specs: axis_specs(&row_explicit, &cs.auto_rows, row_lines.0, row_lines.1),
            collapsed: vec![false; nrows],
        };
        collapse_empty(
            &mut cols,
            &col_explicit,
            col_lines.0,
            items.iter().map(|i| i.col),
        );
        collapse_empty(
            &mut rows,
            &row_explicit,
            row_lines.0,
            items.iter().map(|i| i.row),
        );

        Self {
            cs,
            items,
            slot_item,
            cols,
            rows,
            col_gap,
            row_gap,
            col_pos: Vec::new(),
            col_size: Vec::new(),
            width: inp.content_inline.unwrap_or(Au(0)),
            definite_block: inp.definite_block,
            min_block: inp.min_block,
            max_block: inp.max_block,
            fuel,
        }
    }

    /// What a grid in here gets of an axis, but for where its tracks are.
    fn lend(&self, it: &ItemData, rows: bool) -> Lent {
        let (axis, at, gap) = if rows {
            (&self.rows, it.row, self.row_gap)
        } else {
            (&self.cols, it.col, self.col_gap)
        };
        let count = i32::try_from(at.1).unwrap_or(1).max(1);
        let first = axis.first + i32::try_from(at.0).unwrap_or(0);
        Lent {
            count,
            names: sub::names_in(&axis.names, first, count, place::Names::new()),
            gap,
            tracks: None,
        }
    }

    /// What the grids that are in here get before anything in here is laid out, by slot.
    pub(crate) fn lines(&self) -> impl Iterator<Item = (usize, Lines)> + '_ {
        let asking = self.items.iter().filter(|it| it.asks.0 || it.asks.1);
        asking.map(|it| {
            let columns = it.asks.0.then(|| {
                let mut lent = self.lend(it, false);
                let (_, width) = area(&self.col_pos, &self.col_size, it.col.0, it.col.1);
                let room = self.room_of(it, false, width, self.col_gap);
                let pos = self.col_pos.get(it.col.0..).unwrap_or_default();
                let size = self.col_size.get(it.col.0..).unwrap_or_default();
                lent.tracks = Some(room.tracks(pos, size));
                if self.turns(it) { lent.turned() } else { lent }
            });
            let rows = it.asks.1.then(|| self.lend(it, true));
            (it.slot, Lines { columns, rows })
        })
    }

    /// Ask the grids in here that have these columns what is in them.
    fn ask_inside(
        &mut self,
        inp: &Inputs<'_, '_>,
        children: &[Content],
        raw: &mut dyn FnMut(NodeId) -> Intrinsic,
    ) {
        for i in 0..self.items.len() {
            let Some(it) = self.items.get(i).filter(|it| it.asks.0) else {
                continue;
            };
            let (Some(Content::Block(node)), Some(style)) = (children.get(it.slot), &it.computed)
            else {
                continue;
            };
            let turns = self.turns(it);
            let lent = self.lend(it, false);
            let lines = Lines {
                columns: Some(if turns { lent.turned() } else { lent }),
                rows: it.asks.1.then(|| self.lend(it, true)),
            };
            let contents = (inp.inside)(*node);
            let inner = Self::build(
                &Inputs {
                    dom: inp.dom,
                    style,
                    content_inline: None,
                    inline_definite: false,
                    definite_block: None,
                    min_block: Au(0),
                    max_block: None,
                    text: crate::text::TextStyle::of(style),
                    lines: Some(&lines),
                    inside: inp.inside,
                },
                &contents,
                raw,
            );
            let room = self.room_of(it, false, Au(0), self.col_gap);
            let mut shares: Vec<ColumnShare> = inner
                .items
                .iter()
                .map(|inside| {
                    let mut measure = inside.measure;
                    let at = match turns {
                        true => sub::from_end(inside.col, room.count),
                        false => inside.col,
                    };
                    measure.margin += room.of(at);
                    ColumnShare {
                        at,
                        measure,
                        scrolls: inside.style.scrolls,
                    }
                })
                .collect();
            // Its edges are there with nothing in it too.
            for at in 0..room.count {
                if at == 0 || at + 1 == room.count {
                    shares.push(ColumnShare {
                        at: (at, 1),
                        measure: Measure {
                            margin: room.empty(at),
                            ..Measure::default()
                        },
                        scrolls: false,
                    });
                }
            }
            if let Some(it) = self.items.get_mut(i) {
                it.shares = shares;
            }
        }
    }

    /// Size the columns under `avail`; returns the tracks and their gutters.
    fn run_columns(&mut self, basis: Option<Au>, avail: Avail) -> (Vec<Track>, Vec<Au>) {
        let mut tracks: Vec<Track> = self.cols.specs.iter().map(|s| to_track(s, basis)).collect();
        for (t, c) in tracks.iter_mut().zip(&self.cols.collapsed) {
            if *c {
                *t = Track::new(MinFn::Fixed(Au(0)), MaxFn::Fixed(Au(0)));
            }
        }
        let gaps = gaps_for(&self.cols.collapsed, self.col_gap);

        let asked = self.items.iter().flat_map(|it| {
            let whole = ColumnShare {
                at: it.col,
                measure: it.measure,
                scrolls: it.style.scrolls,
            };
            let inside = it.shares.iter().map(|s| ColumnShare {
                at: sub::inside(it.col, s.at),
                ..*s
            });
            let whole = it.shares.is_empty().then_some(whole);
            whole.into_iter().chain(inside)
        });
        let sizing: Vec<size::Item> = asked
            .map(|it| {
                let m = &it.measure;
                let spans = tracks.iter().skip(it.at.0).take(it.at.1);
                let auto_min_track = spans.clone().any(|t| matches!(t.min, MinFn::Auto));
                let flex = spans.clone().any(|t| matches!(t.max, MaxFn::Flex(_)));
                let automatic = !it.scrolls && auto_min_track && (it.at.1 == 1 || !flex);
                let mut minimum = if let Some(d) = m.definite {
                    d
                } else if let Some(e) = m.explicit_min {
                    e
                } else if automatic {
                    m.auto_min
                } else {
                    m.around
                };
                // Clamped to the stretch fit into fixed-only tracks (section 6.6).
                if m.definite.is_none() && m.explicit_min.is_none() && automatic {
                    let mut total = Au(0);
                    let mut all_fixed = true;
                    for t in tracks.iter().skip(it.at.0).take(it.at.1) {
                        match t.max {
                            MaxFn::Fixed(a) => total += a,
                            _ => all_fixed = false,
                        }
                    }
                    if all_fixed {
                        let mut gap = Au(0);
                        for g in gaps.iter().skip(it.at.0).take(it.at.1.saturating_sub(1)) {
                            gap += *g;
                        }
                        minimum = minimum.min((total + gap - m.margin).max(m.around));
                    }
                }
                size::Item {
                    start: it.at.0,
                    span: it.at.1,
                    min_content: floor0(m.min + m.margin),
                    max_content: floor0(m.max + m.margin),
                    minimum: floor0(minimum + m.margin),
                }
            })
            .collect();

        let stretch = matches!(
            self.cs.justify_content.value,
            Distribution::Normal | Distribution::Stretch
        );
        size::size_tracks(
            &mut tracks,
            &gaps,
            &sizing,
            avail,
            Limits {
                min: Au(0),
                max: None,
            },
            stretch,
            &mut self.fuel,
        );
        (tracks, gaps)
    }

    /// Section 11.1 step 1: column sizes, then each item's inline-axis geometry.
    fn size_columns(&mut self, inp: &Inputs<'_, '_>) {
        let content = inp.content_inline.unwrap_or(Au(0));
        if let Some((pos, size)) = self.cols.lent.as_ref().and_then(|l| l.tracks.clone()) {
            (self.col_pos, self.col_size) = (pos, size);
        } else {
            let (tracks, gaps) = self.run_columns(Some(content), Avail::Definite(content));
            self.col_size = tracks.iter().map(|t| t.base).collect();
            let mut total = Au(0);
            for s in &self.col_size {
                total += *s;
            }
            for g in &gaps {
                total += *g;
            }
            self.col_pos = positions(
                &self.col_size,
                &gaps,
                &self.cols.collapsed,
                self.cs.justify_content,
                content - total,
            );
        }

        for it in &mut self.items {
            let (start, width) = area(&self.col_pos, &self.col_size, it.col.0, it.col.1);
            let (x, wide, inline) = inline_geometry(it, start, width, self.cs.rtl);
            (it.x, it.wide) = (x, wide);
            it.inline = Some(inline);
        }
    }

    /// Where something `size` wide is from the left of the content box that is `at` from
    /// where that begins.
    fn left_of(&self, at: Au, size: Au) -> Au {
        if self.cs.rtl {
            self.width - at - size
        } else {
            at
        }
    }

    /// Whether a grid in here is read the other way.
    fn turns(&self, it: &ItemData) -> bool {
        it.computed
            .as_ref()
            .is_some_and(|c| is_rtl(c) != self.cs.rtl)
    }

    /// How far down an item is moved in its area for its baseline (css-align-3, section
    /// 9.2), by the item's number.
    fn shims(&self, kids: &[Kid], kid_of: &[Option<usize>]) -> Vec<Au> {
        let above = |it: &ItemData| {
            let kid = kid_of.get(it.slot).copied().flatten();
            let n = kid
                .and_then(|k| kids.get(k))
                .filter(|_| it.shares_baseline())?;
            // The lower edge of one without a line stands for it.
            let n = &n.natural;
            let (margin, _) = n.margin;
            Some(margin + n.first.unwrap_or(n.height))
        };
        let mut most: std::collections::BTreeMap<usize, Au> = std::collections::BTreeMap::new();
        for it in &self.items {
            if let Some(a) = above(it) {
                let row = most.entry(it.row.0).or_insert(a);
                *row = a.max(*row);
            }
        }
        let shim = |it: &ItemData| Some(*most.get(&it.row.0)? - above(it)?);
        self.items
            .iter()
            .map(|it| shim(it).unwrap_or(Au(0)))
            .collect()
    }

    /// The baseline that the grid as a whole has, from its content box, where these are the
    /// tops of its items (section 10.6): of what shares one in its first row that has
    /// something in it, or else of the first item there.
    fn baseline(&self, tops: &[Option<(Au, Au, Option<Au>)>]) -> Option<Au> {
        let row = self.items.iter().map(|it| it.row.0).min()?;
        let mut there: Vec<usize> = (0..self.items.len())
            .filter(|i| self.items.get(*i).is_some_and(|it| it.row.0 == row))
            .collect();
        there.sort_by_key(|i| self.items.get(*i).map(|it| it.col.0));
        let shares = |i: &&usize| self.items.get(**i).is_some_and(ItemData::shares_baseline);
        let speaks = there.iter().find(shares).or(there.first())?;
        let (top, height, first) = (*tops.get(*speaks)?)?;
        Some(top + first.unwrap_or(height))
    }

    /// The inline-axis facts `Enter` needs for the item in `slot`.
    #[must_use]
    pub(crate) fn item_inline(&self, slot: usize) -> Option<ItemInline> {
        let index = self.slot_item.get(slot).copied().flatten()?;
        self.items.get(index)?.inline
    }

    /// How tall the area of an item is, if its rows are that whatever is in them. Before the
    /// rows are sized a share of any other is not known (css-grid-1, section 6.2).
    pub(crate) fn item_block(&self, slot: usize) -> Option<Au> {
        let index = self.slot_item.get(slot).copied().flatten()?;
        let (from, count) = self.items.get(index)?.row;
        let specs = self.rows.specs.get(from..from.checked_add(count)?)?;
        let folded = self.rows.collapsed.get(from..)?;
        let mut tall = Au(0);
        let mut gaps = 0;
        for (spec, folded) in specs.iter().zip(folded) {
            let track = to_track(spec, self.definite_block);
            let (MinFn::Fixed(least), MaxFn::Fixed(most)) = (track.min, track.max) else {
                return None;
            };
            if !folded {
                tall += least.max(most);
                gaps += 1;
            }
        }
        (self.rows.lent.is_none()).then(|| tall + self.row_gap * (gaps - 1).max(0))
    }

    /// The items that hold an element, by slot, with their inner widths.
    pub(crate) fn widths(&self) -> impl Iterator<Item = (usize, Au)> + '_ {
        self.items
            .iter()
            .filter_map(|it| Some((it.slot, it.inline?.content_inline)))
    }

    /// The items that were laid out before and are known by themselves, if all are.
    pub(crate) fn known(&self, items: &[Content], owner: NodeId, relay: &Relay) -> Vec<Kid> {
        let kids: Option<Vec<Kid>> = self
            .widths()
            .map(|(slot, width)| {
                let who = match items.get(slot)? {
                    Content::Block(node) => Who::Element(*node),
                    _ => Who::Text(owner, slot),
                };
                let natural = relay.natural(who, width)?;
                Some(Kid {
                    slot,
                    shares: relay.shares(who, width),
                    natural,
                })
            })
            .collect();
        kids.unwrap_or_default()
    }

    /// Which of `kids` is in each slot.
    fn kid_of(&self, kids: &[Kid]) -> Vec<Option<usize>> {
        let mut out: Vec<Option<usize>> = vec![None; self.slot_item.len()];
        for (i, k) in kids.iter().enumerate() {
            if let Some(entry) = out.get_mut(k.slot) {
                *entry = Some(i);
            }
        }
        out
    }

    /// What everything in here wants of the rows: the height it was laid out with.
    fn wanted(&self, kids: &[Kid], kid_of: &[Option<usize>]) -> Vec<RowShare> {
        let mut out = Vec::with_capacity(self.items.len());
        let shims = self.shims(kids, kid_of);
        for (it, shim) in self.items.iter().zip(shims) {
            let kid = kid_of.get(it.slot).copied().flatten();
            let kid = kid.and_then(|k| kids.get(k));
            if let Some(inside) = kid.and_then(|k| k.shares.as_ref()) {
                let room = self.room_of(it, true, self.width_of(it), self.row_gap);
                let edges = [0, room.count.saturating_sub(1)].map(|at| {
                    let more = room.empty(at);
                    RowShare {
                        at: sub::inside(it.row, (at, 1)),
                        outer: floor0(more),
                        least: more,
                        explicit_min: None,
                        definite: false,
                        scrolls: false,
                    }
                });
                out.extend(edges);
                out.extend(inside.iter().map(|s| {
                    let more = room.of(s.at);
                    RowShare {
                        at: sub::inside(it.row, s.at),
                        outer: floor0(s.outer + more),
                        least: s.least + more,
                        explicit_min: s.explicit_min.map(|m| floor0(m + more)),
                        ..*s
                    }
                }));
                continue;
            }
            let (natural, margins) = kid.map_or((Au(0), Au(0)), |k| {
                let (above, below) = k.natural.margin;
                (k.natural.height, above + below + shim)
            });
            let bp = kid.map_or(Au(0), |k| k.natural.border_padding);
            let adj = |v: Au| {
                if it.style.border_box {
                    floor0(v).max(bp)
                } else {
                    floor0(v) + bp
                }
            };
            let said = |k: &SizeKind| match k {
                SizeKind::Len(l) => resolve(l, None).map(adj),
                _ => None,
            };
            let definite = said(&it.style.height);
            // A picture that is a share of its row gives way to that (section 6.6).
            let share = |k: &SizeKind| matches!(k, SizeKind::Len(l) if resolve(l, None).is_none());
            let gives =
                it.picture.is_some() && (share(&it.style.height) || share(&it.style.max_height));
            out.push(RowShare {
                at: it.row,
                outer: floor0(definite.unwrap_or(natural) + margins),
                least: margins + bp,
                explicit_min: said(&it.style.min_height).map(|e| floor0(e + margins)),
                definite: definite.is_some(),
                scrolls: it.style.scrolls || gives,
            });
        }
        out
    }

    /// What is in here wants this of the rows of the grid around, if those are the ones
    /// that it has.
    pub(crate) fn shares(&self, kids: &[Kid]) -> Option<Vec<RowShare>> {
        self.rows.lent.as_ref()?;
        Some(self.wanted(kids, &self.kid_of(kids)))
    }

    /// How wide the area of an item is.
    fn width_of(&self, it: &ItemData) -> Au {
        area(&self.col_pos, &self.col_size, it.col.0, it.col.1).1
    }

    /// How tall each row is and what is between them, in a content box this tall, for what is
    /// in here.
    fn size_rows(
        &mut self,
        wanted: &[RowShare],
        gap: Au,
        height: Option<Au>,
    ) -> (Vec<Au>, Vec<Au>) {
        let mut tracks: Vec<Track> = (self.rows.specs.iter())
            .map(|s| to_track(s, height))
            .collect();
        for (t, c) in tracks.iter_mut().zip(&self.rows.collapsed) {
            if *c {
                *t = Track::new(MinFn::Fixed(Au(0)), MaxFn::Fixed(Au(0)));
            }
        }
        let gaps = gaps_for(&self.rows.collapsed, gap);

        let sizing: Vec<size::Item> = wanted
            .iter()
            .map(|it| {
                let spans = tracks.iter().skip(it.at.0).take(it.at.1);
                let auto_min_track = spans.clone().any(|t| matches!(t.min, MinFn::Auto));
                let flex = spans.clone().any(|t| matches!(t.max, MaxFn::Flex(_)));
                let automatic = !it.scrolls && auto_min_track && (it.at.1 == 1 || !flex);
                let minimum = if it.definite {
                    it.outer
                } else if let Some(e) = it.explicit_min {
                    e
                } else if automatic {
                    // Clamped as a column is (section 6.6).
                    let fixed = spans.clone().map(|t| match t.max {
                        MaxFn::Fixed(a) => Some(a),
                        _ => None,
                    });
                    let between = gaps.iter().skip(it.at.0).take(it.at.1.saturating_sub(1));
                    let most = fixed
                        .chain(between.map(|g| Some(*g)))
                        .try_fold(Au(0), |sum, a| Some(sum + a?));
                    most.map_or(it.outer, |m| it.outer.min(m.max(it.least)))
                } else {
                    floor0(it.least)
                };
                size::Item {
                    start: it.at.0,
                    span: it.at.1,
                    min_content: it.outer,
                    max_content: it.outer,
                    minimum,
                }
            })
            .collect();

        let stretch = matches!(
            self.cs.align_content.value,
            Distribution::Normal | Distribution::Stretch
        );
        let (avail, limits) = match height {
            Some(h) => (
                Avail::Definite(h),
                Limits {
                    min: h,
                    max: Some(h),
                },
            ),
            None => (
                Avail::Indefinite,
                Limits {
                    min: self.min_block,
                    max: self.max_block,
                },
            ),
        };
        size::size_tracks(
            &mut tracks,
            &gaps,
            &sizing,
            avail,
            limits,
            stretch,
            &mut self.fuel,
        );
        (tracks.iter().map(|t| t.base).collect(), gaps)
    }

    /// Row sizing, alignment and positioning. Called from the container's `Exit`.
    ///
    pub(crate) fn finish(&mut self, kids: &[Kid], origin: (Au, Au)) -> Finished {
        let (origin_inline, origin_block) = origin;
        let kid_of = self.kid_of(kids);

        let wanted = self.wanted(kids, &kid_of);
        let known = self.definite_block;
        let (mut row_size, mut gaps) = self.size_rows(&wanted, self.row_gap, known);
        let sum = |sizes: &[Au], gaps: &[Au]| {
            let all = sizes.iter().chain(gaps);
            all.fold(Au(0), |sum, a| sum + *a)
        };
        let height = known.unwrap_or_else(|| {
            let total = sum(&row_size, &gaps);
            let most = self.max_block.map_or(total, |max| total.min(max));
            most.max(self.min_block)
        });
        // A percentage of a height that comes from the rows is nothing, or `auto`, while that
        // height is found, and is then of what came out (section 7.2.1, and css-sizing-3
        // section 5.2.1): it moves the rows, not the container's height.
        let mut gap = self.row_gap;
        if known.is_none() {
            if let Some(l) = &self.cs.row_gap {
                gap = resolve(l, Some(height)).map_or(Au(0), floor0);
            }
            if self.rows.specs.iter().any(TrackSpec::is_share) {
                (row_size, gaps) = self.size_rows(&wanted, gap, Some(height));
            } else if gap != self.row_gap {
                gaps = gaps_for(&self.rows.collapsed, gap);
            }
        }
        let total = sum(&row_size, &gaps);
        let row_pos = positions(
            &row_size,
            &gaps,
            &self.rows.collapsed,
            self.cs.align_content,
            height - total,
        );
        let lent = self.rows.lent.as_ref().and_then(|l| l.tracks.clone());
        let (row_pos, row_size) = lent.unwrap_or((row_pos, row_size));

        let mut order = Vec::with_capacity(self.items.len());
        let mut tops = vec![None; self.items.len()];
        let shims = self.shims(kids, &kid_of);
        for (i, (it, shim)) in self.items.iter().zip(shims).enumerate() {
            let Some(kid) = kid_of
                .get(it.slot)
                .copied()
                .flatten()
                .and_then(|k| kids.get(k))
            else {
                continue;
            };
            let (top, space) = area(&row_pos, &row_size, it.row.0, it.row.1);
            let natural = kid.natural.height;
            let bp = kid.natural.border_padding;
            let adj = |v: Au| {
                if it.style.border_box {
                    floor0(v).max(bp)
                } else {
                    floor0(v) + bp
                }
            };
            let (ma, mb) = kid.natural.margin;
            let (auto_a, auto_b) = it.style.margin_auto_block;
            // One with a shape of its own is as tall as that makes it (section 6.2).
            let fills = match it.style.align.value {
                Align::Stretch => true,
                Align::Normal => it.picture.is_none() && !it.shaped(),
                _ => false,
            };
            let stretchable = fills && !auto_a && !auto_b;
            let whole = it.asks.1;
            let stretchable = stretchable || whole;
            let mut block = match &it.style.height {
                _ if whole => floor0(space - ma - mb),
                SizeKind::Len(l) => resolve(l, Some(space)).map_or(natural, adj),
                SizeKind::Auto if stretchable => floor0(space - ma - mb),
                _ => natural,
            };
            let bound = |k: &SizeKind| match k {
                SizeKind::Len(l) if !whole => resolve(l, Some(space)).map(adj),
                _ => None,
            };
            if let Some(max) = bound(&it.style.max_height) {
                block = block.min(max);
            }
            if let Some(min) = bound(&it.style.min_height) {
                block = block.max(min);
            }
            block = block.max(bp);
            let (offset, _, _) =
                align_in_area(space, block, (ma, mb), (auto_a, auto_b), it.style.align);
            let offset = offset + shim;
            if let Some(t) = tops.get_mut(i) {
                *t = Some((top + offset, block, kid.natural.first));
            }
            let (start, width) = area(&self.col_pos, &self.col_size, it.col.0, it.col.1);
            let rows = whole.then(|| {
                let mut lent = self.lend(it, true);
                lent.gap = gap;
                let pos = row_pos.get(it.row.0..).unwrap_or_default();
                let size = row_size.get(it.row.0..).unwrap_or_default();
                lent.tracks = Some(self.room_of(it, true, width, gap).tracks(pos, size));
                lent
            });
            let start = self.left_of(start, width);
            let x = self.left_of(it.x, it.wide);
            order.push(Placed {
                slot: kid.slot,
                rows,
                at: (origin_inline + x, origin_block + top + offset),
                block,
                stated: Stated {
                    height: block - bp,
                    definite: match &it.style.height {
                        _ if whole => true,
                        SizeKind::Len(l) => resolve(l, Some(space)).is_some(),
                        SizeKind::Auto => stretchable,
                        _ => false,
                    },
                },
                area: crate::scroll::Area {
                    left: origin_inline + start,
                    top: origin_block + top,
                    right: origin_inline + start + width,
                    bottom: origin_block + top + space,
                },
            });
        }
        let first = self.baseline(&tops);
        let ends = |(start, size): (&Au, &Au)| (*start, *start + *size);
        let rows: Vec<(Au, Au)> = row_pos.iter().zip(&row_size).map(ends).collect();
        let columns = self.col_pos.iter().zip(&self.col_size);
        let sides = columns.map(|(at, size)| (self.left_of(*at, *size), *size));
        let left = sides.clone().map(|(left, _)| left).min();
        let right = sides.map(|(left, size)| left + size).max();
        Finished {
            height,
            placed: order,
            ends: (
                left.unwrap_or(Au(0)),
                right.unwrap_or(Au(0)),
                rows.iter().map(|r| r.1).max().unwrap_or(Au(0)),
            ),
            rows,
            sizes: [self.col_size.clone(), row_size],
            first,
        }
    }

    /// What is between the lines here and what is in `it`, a grid that has them.
    fn room_of(&self, it: &ItemData, rows: bool, width: Au, gap: Au) -> Room {
        let mut room = room_of(it, rows, width, gap);
        if !rows {
            room.edges = from_start(room.edges, self.cs.rtl);
        }
        room
    }
}

/// The same from the left. Its area is `width` wide, and the gutter here is `gap`.
fn room_of(it: &ItemData, rows: bool, width: Au, gap: Au) -> Room {
    let Some(c) = &it.computed else {
        return Room::default();
    };
    let e = resolve_edges(c, width);
    let own = if rows {
        c.clone_row_gap()
    } else {
        c.clone_column_gap()
    };
    // A share of a height that is not known yet is nothing.
    let basis = Some(if rows { Au(0) } else { width });
    let own = props::gap(own).map(|l| resolve(&l, basis).map_or(Au(0), floor0));
    Room {
        edges: if rows {
            (
                e.margin.block_start + e.border.block_start + e.padding.block_start,
                e.margin.block_end + e.border.block_end + e.padding.block_end,
            )
        } else {
            (
                e.margin.inline_start + e.border.inline_start + e.padding.inline_start,
                e.margin.inline_end + e.border.inline_end + e.padding.inline_end,
            )
        },
        wider: own.map_or(Au(0), |own| own - gap),
        count: if rows { it.row.1 } else { it.col.1 },
    }
}

/// Auto-fit: tracks an `auto-fit` repeat made that no item touches collapse.
fn collapse_empty(
    axis: &mut Axis,
    explicit: &Explicit,
    first: i32,
    spans: impl Iterator<Item = (usize, usize)>,
) {
    let Some((start, end, true)) = explicit.auto_range else {
        return;
    };
    let n = axis.collapsed.len();
    let mut diff = vec![0i64; n + 1];
    for (s, len) in spans {
        if let Some(d) = diff.get_mut(s) {
            *d += 1;
        }
        if let Some(d) = diff.get_mut((s + len).min(n)) {
            *d -= 1;
        }
    }
    let shift = i64::from(first) - 1;
    let mut running = 0;
    for k in 0..n {
        running += diff.get(k).copied().unwrap_or(0);
        let explicit_index = i64::try_from(k).unwrap_or(0) + shift;
        let in_repeat = explicit_index >= i64::try_from(start).unwrap_or(0)
            && explicit_index < i64::try_from(end).unwrap_or(0);
        if in_repeat
            && running == 0
            && let Some(c) = axis.collapsed.get_mut(k)
        {
            *c = true;
        }
    }
}

/// An element item's intrinsic inline sizes (section 5.2 of css-sizing-3 via
/// `block.rs`'s walker), with its own min/max/definite sizes folded in.
fn measure_element(
    raw: &mut dyn FnMut() -> Intrinsic,
    computed: &ComputedValues,
    st: &ItemStyle,
) -> Measure {
    let edges = resolve_edges(computed, Au(0));
    let bp = edges.border.inline_sum() + edges.padding.inline_sum();
    let margin = edges.margin.inline_sum();
    let adj = |v: Au| {
        if st.border_box {
            floor0(v).max(bp)
        } else {
            floor0(v) + bp
        }
    };
    let definite = match &st.width {
        SizeKind::Len(l) => resolve(l, None).map(adj),
        _ => None,
    };
    // How wide what is in it is, where a bound asks for that.
    let worded = [&st.min_width, &st.max_width];
    let worded = worded
        .iter()
        .any(|k| matches!(k, SizeKind::MinContent | SizeKind::MaxContent));
    let inside = worded.then(|| {
        let raw = raw();
        [raw.min, raw.max].map(|v| floor0(v - margin).max(bp))
    });
    let (mut min, mut max) = if let Some(d) = definite {
        (d, d)
    } else {
        let raw = raw();
        let min = floor0(raw.min - margin).max(bp);
        let max = floor0(raw.max - margin).max(bp);
        match &st.width {
            SizeKind::MinContent => (min, min),
            SizeKind::MaxContent => (max, max),
            _ => (min, max),
        }
    };
    let bound = |k: &SizeKind| match k {
        SizeKind::Len(l) => resolve(l, None).map(adj),
        SizeKind::MinContent => inside.map(|i| i[0]),
        SizeKind::MaxContent => inside.map(|i| i[1]),
        _ => None,
    };
    let explicit_min = bound(&st.min_width);
    let mut auto_min = definite.unwrap_or(min);
    if let Some(m) = bound(&st.max_width) {
        min = min.min(m);
        max = max.min(m);
        auto_min = auto_min.min(m);
    }
    if let Some(m) = explicit_min {
        min = min.max(m);
        max = max.max(m);
    }
    Measure {
        min,
        max,
        margin,
        auto_min,
        around: bp,
        definite,
        explicit_min,
        inside,
    }
}

/// How wide the border box of a picture is that nobody stretches, or of a box that has a shape
/// and a height (section 6.2): what it is anywhere else.
fn own_width(it: &ItemData, edges: &Edges, area_width: Au) -> Option<Au> {
    let style = it.computed.as_ref()?;
    let auto = matches!(it.style.width, SizeKind::Auto | SizeKind::None);
    let margins = it.style.margin_auto_inline.0 || it.style.margin_auto_inline.1;
    if !auto || (it.style.justify.value == Align::Stretch && !margins) {
        return None;
    }
    let width = match it.picture {
        Some(node) => crate::replaced::own_width(node, style, (area_width, None), edges)?,
        None => crate::shape::own_width(style, None, edges)?,
    };
    Some(width + edges.border.inline_sum() + edges.padding.inline_sum())
}

/// Where the item's border box begins and how wide it is, and its inline-axis facts, given
/// its area's start and width.
fn inline_geometry(
    it: &ItemData,
    area_start: Au,
    area_width: Au,
    rtl: bool,
) -> (Au, Au, ItemInline) {
    let edges = it
        .computed
        .as_ref()
        .map_or(Edges::ZERO, |c| resolve_edges(c, area_width));
    let bp = edges.border.inline_sum() + edges.padding.inline_sum();
    let (ms, me) = (edges.margin.inline_start, edges.margin.inline_end);
    let (ms, me) = from_start((ms, me), rtl);
    let (auto_s, auto_e) = it.style.margin_auto_inline;
    let avail = floor0(area_width - ms - me);
    let m = &it.measure;
    let adj = |v: Au| {
        if it.style.border_box {
            floor0(v).max(bp)
        } else {
            floor0(v) + bp
        }
    };
    // It was measured as if a share of the area's width were nothing.
    let shares = bp - m.around;
    let (least, most) = (m.min + shares, m.max + shares);
    let fit = |a: Au| most.min(least.max(a));
    let whole = it.asks.0;
    let stretchable =
        matches!(it.style.justify.value, Align::Normal | Align::Stretch) && !auto_s && !auto_e;
    let mut width = match &it.style.width {
        _ if whole => avail,
        SizeKind::Len(l) => resolve(l, Some(area_width)).map_or_else(|| avail, adj),
        SizeKind::MinContent => least,
        SizeKind::MaxContent => most,
        SizeKind::FitContent(arg) => {
            let a = arg
                .as_ref()
                .and_then(|l| resolve(l, Some(area_width)))
                .map_or(avail, floor0);
            fit(a)
        }
        SizeKind::Auto | SizeKind::None => {
            if stretchable {
                avail
            } else {
                fit(avail)
            }
        }
    };
    if let Some(own) = own_width(it, &edges, area_width) {
        width = own;
    }
    let bound = |k: &SizeKind| match k {
        SizeKind::Len(l) if !whole => resolve(l, Some(area_width)).map(adj),
        SizeKind::MinContent if !whole => m.inside.map(|i| i[0] + shares),
        SizeKind::MaxContent if !whole => m.inside.map(|i| i[1] + shares),
        _ => None,
    };
    if let Some(max) = bound(&it.style.max_width) {
        width = width.min(max);
    }
    if let Some(min) = bound(&it.style.min_width) {
        width = width.max(min);
    }
    width = width.max(bp);
    let (offset, ms_used, me_used) = align_in_area(
        area_width,
        width,
        (ms, me),
        (auto_s, auto_e),
        it.style.justify,
    );
    let (left, right) = from_start((ms_used, me_used), rtl);
    (
        area_start + offset,
        width,
        ItemInline {
            containing: area_width,
            content_inline: floor0(width - bp),
            margin_start: left,
            margin_end: right,
        },
    )
}
