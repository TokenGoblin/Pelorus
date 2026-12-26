//! Flex layout: CSS Flexible Box Layout Level 1, section 9.
//!
//! # How it fits the block engine
//!
//! `block.rs` is a stack machine that visits each box on the way down (`Enter`,
//! `Children`) and on the way up (`Exit`). Flex layout is split across the same
//! visits so that it stays iterative:
//!
//! - **`Children`** ([`FlexState::begin`]): the container's items are collected and
//!   everything that can be decided *before* the items are laid out is decided.
//!   For a row that is the whole main axis: flex base sizes, line breaking and
//!   resolving flexible lengths (9.2 to 9.7) need only the container's width and
//!   the items' intrinsic widths. For a column it is each item's width (the cross
//!   size). Each item's inline size is recorded and applied when the item is
//!   entered ([`FlexState::inline_size`]). In a column that wraps, how wide a line is
//!   only shows once it is known what is in it, so a stretched item is as wide as it
//!   would like to be at first, and laid out again at the width of its line.
//! - **`Exit`** ([`FlexState::finish`]): the items have been laid out, so their
//!   heights are known. A row now has its hypothetical cross sizes; a column has
//!   its flex base sizes. Lines are sized and aligned, items are stretched and
//!   positioned, and the container's block size is returned.
//!
//! # What it does not do
//!
//! Each is a named gap, not a silent one.
//!
//! - **Writing modes.** Horizontal-tb only.
//! - **Baselines.** Items of a row share their first baseline; `last baseline` is
//!   treated as `flex-end`.
//! - **Percentage heights** resolve only against a container with a definite
//!   `height`; otherwise they behave as `auto`.
//! - **`visibility: collapse`**, which hides an item and leaves its room.
//!
//! # Integers
//!
//! The flex factors are floats in computed style. They are turned into 16.16
//! fixed point the moment they are read and nothing in this file touches a float
//! afterwards, so a repeat run cannot differ in the order operations happened in.
//! Products that can leave `i64` go through `i128`.

use app_units::Au;
use px_dom::{Arena, NodeId};
use style::computed_values::box_sizing::T as BoxSizing;
use style::computed_values::direction::T as Reading;
use style::computed_values::flex_direction::T as Direction;
use style::computed_values::flex_wrap::T as Wrap;
use style::properties::ComputedValues;
use style::values::computed::{MaxSize, Overflow, Size};
use style::values::generics::flex::FlexBasis;
use style::values::generics::length::{GenericMargin, LengthPercentageOrNormal};
use style::values::specified::align::AlignFlags;
use style::values::specified::box_::{DisplayInside, DisplayOutside};

use crate::block::{
    Bounds, Content, Edges, Intrinsic, computed_style, inline_bounds, intrinsic_inline_size_with,
    resolve_edges, shrink_to_fit, width_by_word,
};
use crate::fragment::{FragmentId, FragmentTree};
use crate::geom::au;
use crate::quick::Map;
use crate::relay::{Had, Natural, Relay, Stated, Who};

/// Flex factors are held in 16.16 fixed point.
const SCALE: i64 = 65_536;
/// Larger factors saturate, keeping every product inside `i128`.
const MAX_FACTOR: i64 = 1 << 32;

fn raw(a: Au) -> i64 {
    i64::from(a.0)
}

fn from_raw(v: i64) -> Au {
    au(i32::try_from(v).unwrap_or(if v < 0 { i32::MIN } else { i32::MAX }))
}

/// `a * b / c`, exact in `i128`, truncating toward zero.
fn mul_div(a: i64, b: i64, c: i64) -> i64 {
    if c == 0 {
        return 0;
    }
    let v = i128::from(a) * i128::from(b) / i128::from(c);
    i64::try_from(v).unwrap_or(if v < 0 { i64::MIN } else { i64::MAX })
}

fn factor(v: style::values::CSSFloat) -> i64 {
    ((v * 65_536.0) as i64).clamp(0, MAX_FACTOR)
}

/// An alignment keyword, resolved into the flex frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Al {
    Start,
    End,
    Center,
    Stretch,
    Baseline,
    Between,
    Around,
    Evenly,
}

impl Al {
    fn flipped(self) -> Self {
        match self {
            Al::Start => Al::End,
            Al::End => Al::Start,
            other => other,
        }
    }
}

/// Resolve an `AlignFlags` into the flex frame.
///
/// `reversed` says that the axis runs against the way things are read (`row-reverse`,
/// `wrap-reverse`), which is what makes `start` and `flex-start` different words, and
/// `left` where the left is, if the axis goes from side to side.
fn resolve_al(flags: AlignFlags, reversed: bool, left: Option<Al>, normal: Al) -> Al {
    let v = flags.value();
    let start = if reversed { Al::End } else { Al::Start };
    if v == AlignFlags::AUTO || v == AlignFlags::NORMAL {
        normal
    } else if v == AlignFlags::START || v == AlignFlags::SELF_START {
        start
    } else if v == AlignFlags::END || v == AlignFlags::SELF_END {
        start.flipped()
    } else if v == AlignFlags::LEFT {
        left.unwrap_or(start)
    } else if v == AlignFlags::RIGHT {
        left.map_or(start, Al::flipped)
    } else if v == AlignFlags::FLEX_START {
        Al::Start
    } else if v == AlignFlags::BASELINE {
        Al::Baseline
    } else if v == AlignFlags::FLEX_END || v == AlignFlags::LAST_BASELINE {
        Al::End
    } else if v == AlignFlags::CENTER {
        Al::Center
    } else if v == AlignFlags::STRETCH {
        Al::Stretch
    } else if v == AlignFlags::SPACE_BETWEEN {
        Al::Between
    } else if v == AlignFlags::SPACE_AROUND {
        Al::Around
    } else if v == AlignFlags::SPACE_EVENLY {
        Al::Evenly
    } else {
        normal
    }
}

/// How free space goes before and between things (8.2 and 8.3): the one after `k` others
/// has `(each * k + first) / parts` of it before it. Nothing gets lost by rounding, so the
/// last of them ends where the room does.
#[derive(Clone, Copy, Debug)]
struct Spread {
    free: i64,
    each: i64,
    first: i64,
    parts: i64,
}

impl Spread {
    /// Between `n` things. What does not fit begins at `start` when it is to be safe, which
    /// it always is around equal gaps (css-align-3, section 4.4).
    fn new(al: Al, free: i64, n: usize, safe: bool, start: Al) -> Self {
        let count = i64::try_from(n).unwrap_or(i64::MAX).clamp(1, 1 << 40);
        let safe = free < 0 && (safe || matches!(al, Al::Around | Al::Evenly));
        let (each, first, parts) = match if safe { start } else { al } {
            Al::Start | Al::Stretch | Al::Baseline => (0, 0, 1),
            Al::End => (0, 1, 1),
            Al::Center => (0, 1, 2),
            Al::Between if free > 0 && count > 1 => (1, 0, count - 1),
            Al::Between => (0, 0, 1),
            Al::Around if free > 0 => (2, 1, 2 * count),
            Al::Evenly if free > 0 => (1, 1, count + 1),
            Al::Around | Al::Evenly => (0, 1, 2),
        };
        Self {
            free,
            each,
            first,
            parts,
        }
    }

    /// Of `free`, `n` equal shares.
    fn shares(free: i64, n: usize) -> Self {
        Self {
            free,
            each: 1,
            first: 0,
            parts: i64::try_from(n).unwrap_or(i64::MAX).max(1),
        }
    }

    /// What of it is before the one after `k` others.
    fn before(self, k: usize) -> i64 {
        let k = i64::try_from(k).unwrap_or(i64::MAX);
        let parts = self.each.saturating_mul(k).saturating_add(self.first);
        mul_div(self.free, parts, self.parts)
    }

    /// The share after `k` others.
    fn share(self, k: usize) -> i64 {
        self.before(k + 1) - self.before(k)
    }
}

/// How the flex-basis was stated.
#[derive(Clone, Copy, Debug)]
enum Basis {
    Auto,
    Content,
    Len(Au),
}

/// One axis of an item: 0 is inline (x), 1 is block (y).
#[derive(Clone, Copy, Debug)]
struct Axis {
    /// Start and end margins; `None` is `auto`.
    margin: [Option<Au>; 2],
    /// Border plus padding along this axis.
    bp: Au,
    /// The inner (content-box) size if definite.
    size: Option<Au>,
    /// `min-*` as an inner size; `None` is `auto`.
    min: Option<Au>,
    max: Option<Au>,
}

impl Axis {
    const EMPTY: Self = Self {
        margin: [Some(Au(0)), Some(Au(0))],
        bp: Au(0),
        size: None,
        min: None,
        max: None,
    };

    fn fixed_margins(&self) -> Au {
        self.margin[0].unwrap_or(Au(0)) + self.margin[1].unwrap_or(Au(0))
    }

    fn auto_margins(&self) -> usize {
        self.margin.iter().filter(|m| m.is_none()).count()
    }

    /// Everything outside the inner size that the flex algorithm counts.
    fn extra(&self) -> Au {
        self.bp + self.fixed_margins()
    }
}

#[derive(Clone, Debug)]
struct Item {
    node: Option<NodeId>,
    absolute: bool,
    order: i32,
    grow: i64,
    shrink: i64,
    ax: [Axis; 2],
    basis: Basis,
    align: Al,
    /// `safe`: what does not fit begins where the line does.
    safe: bool,
    /// Whether what is in it shows outside, along the main axis, which is what makes
    /// `min-width: auto` content-based.
    visible: bool,
    /// Whether `height` and `min-height` are a word for the height of what is in it.
    by_content: [bool; 2],
    /// The width and height of a picture's shape.
    shape: Option<(i64, i64)>,
    /// Intrinsic inner inline sizes.
    min_i: Au,
    max_i: Au,
    base: Au,
    hyp: Au,
    min_main: Au,
    max_main: Option<Au>,
    /// Used inner main and cross sizes.
    main: Au,
    cross: Au,
}

impl Item {
    /// Whether it is where its baseline is that of others of its line.
    fn shares_baseline(&self) -> bool {
        self.align == Al::Baseline && self.ax[1].auto_margins() == 0
    }

    fn blank() -> Self {
        Self {
            node: None,
            absolute: false,
            order: 0,
            grow: 0,
            shrink: SCALE,
            ax: [Axis::EMPTY; 2],
            basis: Basis::Auto,
            align: Al::Stretch,
            safe: false,
            visible: true,
            by_content: [false; 2],
            shape: None,
            min_i: Au(0),
            max_i: Au(0),
            base: Au(0),
            hyp: Au(0),
            min_main: Au(0),
            max_main: None,
            main: Au(0),
            cross: Au(0),
        }
    }
}

#[derive(Clone)]
struct Cont {
    row: bool,
    /// Whether what is read here begins on the right.
    rtl: bool,
    /// Whether the axes begin on the right or at the bottom.
    main_rev: bool,
    wrap: bool,
    cross_rev: bool,
    /// `wrap-reverse`.
    against: bool,
    justify: Al,
    content: Al,
    items_align: Al,
    justify_safe: bool,
    content_safe: bool,
    items_safe: bool,
    /// Where `start` is along the axes, seen from where the first item or line goes.
    starts: [Al; 2],
    main_gap: Au,
    cross_gap: Au,
    inner_inline: Au,
    def_h: Option<Au>,
    /// That is by its style, or by what is around it.
    said: bool,
    /// That is by its shape: more in it makes it taller.
    grows: bool,
    /// The element whose container this is, for the names of its items of text.
    owner: NodeId,
    min_h: Au,
    max_h: Option<Au>,
    text: crate::text::TextStyle,
    items: Vec<Item>,
    /// All items, in order-modified document order.
    ordered: Vec<usize>,
    /// In-flow items only, in the same order.
    flow: Vec<usize>,
    lines: Vec<Vec<usize>>,
}

/// Flex state for one layout run.
pub(crate) struct FlexState {
    /// Inner inline size to give each flex item when it is entered.
    forced: Map<NodeId, Au>,
    containers: Map<FragmentId, Cont>,
}

/// Whether `style` generates a flex container.
pub(crate) fn is_flex_container(style: &ComputedValues) -> bool {
    let d = style.clone_display();
    d.inside() == DisplayInside::Flex && d.outside() != DisplayOutside::None
}

/// Whether an item with this style, whose height is `auto`, is as tall as the container
/// (section 9.8): the only line of a row is.
pub(crate) fn stretches(container: &ComputedValues, item: &ComputedValues) -> bool {
    let row = matches!(
        container.clone_flex_direction(),
        Direction::Row | Direction::RowReverse
    );
    let one = matches!(container.clone_flex_wrap(), Wrap::Nowrap);
    let all = resolve_al(container.clone_align_items().0, false, None, Al::Stretch);
    let own = resolve_al(item.clone_align_self().0, false, None, all);
    let margin = item.get_margin();
    let auto = |m: &style::values::computed::Margin| matches!(m, GenericMargin::Auto);
    let held = auto(&margin.margin_top) || auto(&margin.margin_bottom);
    is_flex_container(container) && row && one && own == Al::Stretch && !held
}

fn is_inline_flex(style: &ComputedValues) -> bool {
    let d = style.clone_display();
    d.inside() == DisplayInside::Flex && d.outside() == DisplayOutside::Inline
}

/// How a container's items add up in an intrinsic size walk: whether min-content
/// and max-content are sums, and the gap between summed items.
pub(crate) fn intrinsic_mode(style: &ComputedValues) -> (bool, bool, Au) {
    if !is_flex_container(style) {
        return (false, false, Au(0));
    }
    match style.clone_flex_direction() {
        Direction::Row | Direction::RowReverse => {
            let wraps = !matches!(style.clone_flex_wrap(), Wrap::Nowrap);
            let gap = gap_of(&style.clone_column_gap(), None);
            (!wraps, true, gap)
        }
        _ => (false, false, Au(0)),
    }
}

/// How wide an item of a row asks its container to be (section 9.9.3), of what it would ask
/// anything else: one that says where it starts from, and cannot shrink, takes that at least.
/// One that cannot grow takes no more, but for what is in it.
pub(crate) fn contribution(style: &ComputedValues, of: Intrinsic) -> Intrinsic {
    let FlexBasis::Size(basis) = style.clone_flex_basis() else {
        return of;
    };
    let Some(basis) = size_of(&basis, None) else {
        return of;
    };
    let edges = resolve_edges(style, Au(0));
    let around = edges.border.inline_sum() + edges.padding.inline_sum();
    let border_box = style.clone_box_sizing() == BoxSizing::BorderBox;
    let bounds = crate::block::stated_inline_bounds(style);
    let mut base = bounds.clamp(inner(border_box, basis, around)) + edges.inline_surround();
    // By itself it is no narrower than what is in it.
    let open = matches!(style.clone_overflow_x(), Overflow::Visible | Overflow::Clip);
    if open && matches!(style.clone_min_width(), Size::Auto) {
        base = base.max(of.min);
    }
    let (mut min, mut max) = (of.min, of.max);
    if factor(style.clone_flex_grow().0) == 0 {
        (min, max) = (min.min(base), max.min(base));
    }
    if factor(style.clone_flex_shrink().0) == 0 {
        (min, max) = (min.max(base), max.max(base));
    }
    Intrinsic { min, max }
}

fn gap_of(
    gap: &LengthPercentageOrNormal<style::values::computed::NonNegativeLengthPercentage>,
    basis: Option<Au>,
) -> Au {
    match gap {
        LengthPercentageOrNormal::LengthPercentage(lp) => {
            lp.0.maybe_to_used_value(basis).unwrap_or(Au(0)).max(Au(0))
        }
        LengthPercentageOrNormal::Normal => Au(0),
    }
}

fn size_of(size: &Size, basis: Option<Au>) -> Option<Au> {
    match size {
        Size::LengthPercentage(lp) => lp.0.maybe_to_used_value(basis).map(|v| v.max(Au(0))),
        _ => None,
    }
}

fn max_of(size: &MaxSize, basis: Option<Au>) -> Option<Au> {
    match size {
        MaxSize::LengthPercentage(lp) => lp.0.maybe_to_used_value(basis).map(|v| v.max(Au(0))),
        _ => None,
    }
}

/// An outer size to an inner one, per `box-sizing`.
fn inner(border_box: bool, value: Au, bp: Au) -> Au {
    if border_box {
        (value - bp).max(Au(0))
    } else {
        value
    }
}

fn clamp_au(value: Au, min: Au, max: Option<Au>) -> Au {
    let capped = match max {
        Some(m) if value > m => m,
        _ => value,
    };
    if capped < min { min } else { capped }
}

impl Cont {
    fn read(
        owner: NodeId,
        style: &ComputedValues,
        inner_inline: Au,
        basis: Option<Au>,
        stated: Option<Au>,
        shaped: (Option<Au>, Au),
    ) -> Self {
        let dir = style.clone_flex_direction();
        let row = matches!(dir, Direction::Row | Direction::RowReverse);
        let rtl = style.clone_direction() == Reading::Rtl;
        let backwards = matches!(dir, Direction::RowReverse | Direction::ColumnReverse);
        let main_rev = backwards != (row && rtl);
        let wrap_v = style.clone_flex_wrap();
        let wrap = !matches!(wrap_v, Wrap::Nowrap);
        let against = matches!(wrap_v, Wrap::WrapReverse);
        let cross_rev = against != (!row && rtl);

        let edges = resolve_edges(style, inner_inline);
        let bp_b = edges.border.block_sum() + edges.padding.block_sum();
        let border_box = style.clone_box_sizing() == BoxSizing::BorderBox;
        let def_h = stated
            .or_else(|| size_of(&style.clone_height(), basis).map(|h| inner(border_box, h, bp_b)));
        // Its shape says how tall it is, or at least is.
        let (by_shape, least) = shaped;
        let said = def_h.is_some();
        let grows = !said && by_shape.is_some_and(|h| h <= least);
        let def_h = def_h.or(by_shape);
        let min_h = size_of(&style.clone_min_height(), basis)
            .map_or(Au(0), |h| inner(border_box, h, bp_b))
            .max(if stated.is_none() { least } else { Au(0) });
        let max_h = max_of(&style.clone_max_height(), basis).map(|h| inner(border_box, h, bp_b));

        let col_gap = gap_of(&style.clone_column_gap(), Some(inner_inline));
        let row_gap = gap_of(&style.clone_row_gap(), def_h);
        let (main_gap, cross_gap) = if row {
            (col_gap, row_gap)
        } else {
            (row_gap, col_gap)
        };

        let items_flags = style.clone_align_items().0;
        let items_align = resolve_al(items_flags, against, None, Al::Stretch);
        Self {
            row,
            rtl,
            main_rev,
            wrap,
            cross_rev,
            against,
            justify: resolve_al(
                style.clone_justify_content().primary(),
                backwards,
                match (row, main_rev) {
                    (false, _) => None,
                    (true, false) => Some(Al::Start),
                    (true, true) => Some(Al::End),
                },
                Al::Start,
            ),
            content: resolve_al(
                style.clone_align_content().primary(),
                against,
                None,
                Al::Stretch,
            ),
            items_align,
            justify_safe: (style.clone_justify_content().primary()).contains(AlignFlags::SAFE),
            content_safe: (style.clone_align_content().primary()).contains(AlignFlags::SAFE),
            starts: [backwards, against].map(|r| if r { Al::End } else { Al::Start }),
            items_safe: items_flags.contains(AlignFlags::SAFE),
            main_gap,
            cross_gap,
            inner_inline,
            def_h,
            said,
            grows,
            owner,
            min_h,
            max_h,
            text: crate::text::TextStyle::of(style),
            items: Vec::new(),
            ordered: Vec::new(),
            flow: Vec::new(),
            lines: Vec::new(),
        }
    }

    /// How tall the content box is around what is `content` tall.
    fn height(&self, content: i64) -> Au {
        let own = self.def_h.filter(|_| !self.grows);
        clamp_au(own.unwrap_or(from_raw(content)), self.min_h, self.max_h)
    }

    /// Whether an item is only as wide as its line once that is known.
    fn widens(&self) -> bool {
        !self.row && self.wrap
    }

    fn m(&self) -> usize {
        if self.row { 0 } else { 1 }
    }

    fn x(&self) -> usize {
        1 - self.m()
    }

    /// The name and inner width of the item in a slot, unless it is out of the flow.
    fn name(&self, slot: usize) -> Option<(Who, Au)> {
        let it = self.items.get(slot).filter(|it| !it.absolute)?;
        let who = it.node.map_or(Who::Text(self.owner, slot), Who::Element);
        Some((who, if self.row { it.main } else { it.cross }))
    }

    /// The inner height an item was given, once [`place`] has run.
    fn stated(&self, it: &Item) -> Option<Stated> {
        if it.absolute {
            return None;
        }
        let ax = it.ax[1];
        Some(if self.row {
            Stated {
                height: it.cross,
                definite: ax.size.is_some() || (it.align == Al::Stretch && ax.auto_margins() == 0),
            }
        } else {
            Stated {
                height: it.main,
                // The flexed size, where there was something definite to share.
                definite: self.def_h.is_some() || ax.size.is_some(),
            }
        })
    }

    fn given(&self) -> impl Iterator<Item = (NodeId, Stated)> + '_ {
        self.items
            .iter()
            .filter_map(|it| Some((it.node?, self.stated(it)?)))
    }
}

fn read_item(
    dom: px_css::view::Dom<'_>,
    arena: &Arena,
    node: NodeId,
    style: &ComputedValues,
    cont: &Cont,
) -> Item {
    let mut it = Item::blank();
    it.node = Some(node);
    it.order = style.clone_order();
    it.grow = factor(style.clone_flex_grow().0);
    it.shrink = factor(style.clone_flex_shrink().0);

    let edges: Edges = resolve_edges(style, cont.inner_inline);
    let margin = style.get_margin();
    let auto = |m: &style::values::computed::Margin| matches!(m, GenericMargin::Auto);
    let border_box = style.clone_box_sizing() == BoxSizing::BorderBox;

    let bp_i = edges.border.inline_sum() + edges.padding.inline_sum();
    let bp_b = edges.border.block_sum() + edges.padding.block_sum();
    let mk = |lo_auto: bool, hi_auto: bool, lo: Au, hi: Au| {
        [(!lo_auto).then_some(lo), (!hi_auto).then_some(hi)]
    };
    it.ax[0].margin = mk(
        auto(&margin.margin_left),
        auto(&margin.margin_right),
        edges.margin.inline_start,
        edges.margin.inline_end,
    );
    it.ax[1].margin = mk(
        auto(&margin.margin_top),
        auto(&margin.margin_bottom),
        edges.margin.block_start,
        edges.margin.block_end,
    );
    it.ax[0].bp = bp_i;
    it.ax[1].bp = bp_b;

    let wb = Some(cont.inner_inline);
    let hb = cont.def_h;
    it.ax[0].size = size_of(&style.clone_width(), wb).map(|v| inner(border_box, v, bp_i));
    it.ax[1].size = size_of(&style.clone_height(), hb).map(|v| inner(border_box, v, bp_b));
    let all = |s: &Size| hb.filter(|_| crate::block::is_stretch(s));
    let all = |s: &Size| all(s).map(|h| crate::block::stretched(style, h, bp_b));
    it.ax[1].size = it.ax[1].size.or(all(&style.clone_height()));
    it.ax[0].min = size_of(&style.clone_min_width(), wb).map(|v| inner(border_box, v, bp_i));
    // A share of a height that is not known is none, which is not `auto`.
    it.ax[1].min = match style.clone_min_height() {
        s @ Size::LengthPercentage(_) => Some(size_of(&s, hb).unwrap_or(Au(0))),
        s => size_of(&s, hb),
    }
    .map(|v| inner(border_box, v, bp_b));
    it.ax[1].min = it.ax[1].min.or(all(&style.clone_min_height()));
    it.ax[0].max = max_of(&style.clone_max_width(), wb).map(|v| inner(border_box, v, bp_i));
    it.ax[1].max = max_of(&style.clone_max_height(), hb).map(|v| inner(border_box, v, bp_b));

    it.shape = crate::replaced::shape(node, style);

    let main_basis = if cont.row { wb } else { hb };
    let main_bp = if cont.row { bp_i } else { bp_b };
    it.basis = match style.clone_flex_basis() {
        FlexBasis::Content => Basis::Content,
        FlexBasis::Size(s) => match size_of(&s, main_basis) {
            Some(v) => Basis::Len(inner(border_box, v, main_bp)),
            // A share of what is not known (section 7.2.3).
            None if matches!(s, Size::LengthPercentage(_)) => Basis::Content,
            None => Basis::Auto,
        },
    };
    // An item of a column shares no baseline and goes where it is read from
    // (css-align-3, section 9.3).
    let own = match style.clone_align_self().0 {
        f if cont.row => f,
        f if f.value() == AlignFlags::BASELINE => AlignFlags::SELF_START,
        f if f.value() == AlignFlags::AUTO && cont.items_align == Al::Baseline => {
            AlignFlags::SELF_START
        }
        f => f,
    };
    // Where the item itself is read from, which only matters across a column.
    let turned = !cont.row && (style.clone_direction() == Reading::Rtl) != cont.rtl;
    let own_side = matches!(own.value(), AlignFlags::SELF_START | AlignFlags::SELF_END);
    let against = cont.against != (turned && own_side);
    let all = match own.value() {
        AlignFlags::NORMAL => Al::Stretch,
        _ => cont.items_align,
    };
    it.align = resolve_al(own, against, None, all);
    it.safe = match own.value() {
        AlignFlags::AUTO => cont.items_safe,
        _ => own.contains(AlignFlags::SAFE),
    };
    let along = match cont.row {
        true => style.clone_overflow_x(),
        false => style.clone_overflow_y(),
    };
    it.visible = matches!(along, Overflow::Visible | Overflow::Clip);

    // Intrinsic inline sizes are needed by a row for every item's base size and
    // content minimum, and by a column only where the width is not stated.
    if cont.row || it.ax[0].size.is_none() {
        let s0 = resolve_edges(style, Au(0)).inline_surround();
        let intr = intrinsic_inline_size_with(dom, arena, node, true);
        it.min_i = (intr.min - s0).max(Au(0));
        it.max_i = (intr.max - s0).max(Au(0));
        // So wide as a word says of what is in it.
        if it.shape.is_none() {
            let sizes = Intrinsic {
                min: it.min_i,
                max: it.max_i,
            };
            let room = (cont.inner_inline - it.ax[0].extra()).max(Au(0));
            it.ax[0].size = (it.ax[0].size).or(width_by_word(style, sizes, room));
            let words = Bounds::NONE.with_words(style, (cont.inner_inline, &edges), &mut || intr);
            let least = matches!(
                style.clone_min_width(),
                Size::MinContent | Size::MaxContent | Size::FitContent
            );
            it.ax[0].min = least.then_some(words.min).or(it.ax[0].min);
            it.ax[0].max = words.max.or(it.ax[0].max);
        }
        // One with a shape is as wide as its height makes it, also where the line does that.
        let margins = it.ax[1].margin[0].zip(it.ax[1].margin[1]);
        let line = hb
            .zip(margins)
            .map(|(h, (a, b))| (h - a - b - bp_b).max(Au(0)));
        let line = line.filter(|_| cont.row && !cont.wrap && it.align == Al::Stretch);
        let line = line.filter(|_| matches!(style.clone_height(), Size::Auto));
        let by_height = |h: Au| {
            let wide = crate::shape::width_for(style, h, &edges)?;
            Some(wide.max(crate::block::least_inside(dom, arena, node, style)))
        };
        let shaped = if it.ax[0].size.is_some() {
            None
        } else if crate::replaced::is_replaced(node) {
            let line = line.filter(|_| it.shape.is_some());
            line.and_then(|h| {
                crate::replaced::own_width(node, style, (cont.inner_inline, Some(h)), &edges)
            })
        } else if let Some(h) = it.ax[1].size {
            let h = h
                .min(it.ax[1].max.unwrap_or(h))
                .max(it.ax[1].min.unwrap_or(h.min(Au(0))));
            by_height(h)
        } else {
            line.and_then(by_height)
        };
        if let Some(w) = shaped {
            (it.min_i, it.max_i) = (w, w);
        }
        // A picture with a shape and no size takes the room there is, and gives way.
        if crate::replaced::fills(node) && it.ax[0].size.is_none() && it.ax[1].size.is_none() {
            let own = crate::replaced::own_width(node, style, (cont.inner_inline, None), &edges);
            it.max_i = own.unwrap_or(it.max_i);
        }
    }
    let word = |s: &Size| matches!(s, Size::MinContent | Size::MaxContent | Size::FitContent);
    it.by_content = [word(&style.clone_height()), word(&style.clone_min_height())];
    it
}

/// The item around text that is in the container itself.
fn anonymous_item(run: &crate::inline::InlineRunData, cont: &Cont) -> Item {
    let mut it = Item::blank();
    it.align = match cont.items_align {
        Al::Baseline if !cont.row => Al::Start,
        align => align,
    };
    (it.min_i, it.max_i) = crate::inline::run_intrinsic(run, cont.text, &|_| Au(0));
    it
}

impl FlexState {
    pub(crate) fn new() -> Self {
        Self {
            forced: Map::default(),
            containers: Map::default(),
        }
    }

    pub(crate) fn is_item(&self, node: NodeId) -> bool {
        self.forced.contains_key(&node)
    }

    pub(crate) fn is_container(&self, fragment: FragmentId) -> bool {
        self.containers.contains_key(&fragment)
    }

    /// The inner inline size of an anonymous item at `slot`.
    pub(crate) fn anonymous_width(&self, container: FragmentId, slot: usize) -> Option<Au> {
        let cont = self.containers.get(&container)?;
        let it = cont.items.get(slot)?;
        Some(if cont.row { it.main } else { it.cross })
    }

    /// How wide the content box of `node` is because of the container that it is an item of.
    pub(crate) fn inner_width(&self, node: NodeId) -> Option<Au> {
        self.forced.get(&node).copied()
    }

    /// The inner inline size a box should take: the flex algorithm's for an item,
    /// a shrink-to-fit one for `inline-flex`, otherwise `current`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn inline_size(
        &self,
        dom: px_css::view::Dom<'_>,
        arena: &Arena,
        node: NodeId,
        style: &ComputedValues,
        containing: Au,
        resolved: &Edges,
        current: Au,
    ) -> Au {
        if let Some(w) = self.forced.get(&node) {
            return *w;
        }
        if is_inline_flex(style) && matches!(style.clone_width(), Size::Auto) {
            let s0 = resolve_edges(style, Au(0)).inline_surround();
            let intr = intrinsic_inline_size_with(dom, arena, node, false);
            let available = (containing - resolved.inline_surround()).max(Au(0));
            let fit = shrink_to_fit(
                Intrinsic {
                    min: (intr.min - s0).max(Au(0)),
                    max: (intr.max - s0).max(Au(0)),
                },
                available,
            );
            let around = resolved.border.inline_sum() + resolved.padding.inline_sum();
            return inline_bounds(style, containing, around).clamp(fit);
        }
        current
    }

    /// Collect a flex container's items and resolve whatever needs no layout.
    ///
    /// Returns `None` when `node` is not a flex container. `inside` is what is in it, and
    /// the returned contents are that, one per item, so a slot index is an item index.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn begin(
        &mut self,
        dom: px_css::view::Dom<'_>,
        arena: &Arena,
        fragment: FragmentId,
        node: NodeId,
        content_inline: Au,
        basis: Option<Au>,
        stated: Option<Au>,
        shaped: (Option<Au>, Au),
        inside: &dyn Fn() -> Vec<Content>,
        relay: &mut Relay,
    ) -> Option<Vec<Content>> {
        let style = computed_style(dom, node)?;
        if !is_flex_container(&style) || crate::replaced::is_replaced(node) {
            return None;
        }
        let mut cont = Cont::read(node, &style, content_inline, basis, stated, shaped);
        // Slot by slot: an item for each.
        let mut contents = Vec::new();
        for content in inside() {
            let (it, content) = match content {
                Content::InlineRun(run) => (anonymous_item(&run, &cont), Content::InlineRun(run)),
                Content::Absolute(id) => {
                    let Some(s) = computed_style(dom, id) else {
                        continue;
                    };
                    let mut it = read_item(dom, arena, id, &s, &cont);
                    it.absolute = true;
                    // Nor is it before or behind anything for its `order`.
                    it.order = 0;
                    (it, Content::Absolute(id))
                }
                // Nothing floats in a flex container (section 3).
                Content::Block(id) | Content::Float(id) | Content::InlineBlock(id) => {
                    let Some(s) = computed_style(dom, id) else {
                        continue;
                    };
                    let share = match s.clone_flex_basis() {
                        FlexBasis::Size(Size::LengthPercentage(l)) => l.0.has_percentage(),
                        _ => false,
                    };
                    if share && !cont.row && cont.def_h.is_none() {
                        relay.mind(node);
                    }
                    (read_item(dom, arena, id, &s, &cont), Content::Block(id))
                }
            };
            cont.items.push(it);
            contents.push(content);
        }

        let mut ordered: Vec<usize> = (0..cont.items.len()).collect();
        ordered.sort_by_key(|&i| (cont.items.get(i).map_or(0, |it| it.order), i));
        cont.flow = ordered
            .iter()
            .copied()
            .filter(|&i| cont.items.get(i).is_some_and(|it| !it.absolute))
            .collect();
        cont.ordered = ordered;

        if cont.row {
            row_main_sizes(&mut cont);
            for &i in &cont.flow {
                if let Some(it) = cont.items.get(i)
                    && let Some(n) = it.node
                {
                    self.forced.insert(n, it.main);
                }
            }
        } else {
            column_cross_sizes(&mut cont);
            for &i in &cont.flow {
                if let Some(it) = cont.items.get(i)
                    && let Some(n) = it.node
                {
                    self.forced.insert(n, it.cross);
                }
            }
        }
        // Laid out before, by themselves: what they will be given is known.
        let heights: Vec<Option<Tall>> = (0..cont.items.len())
            .map(|i| {
                let (who, width) = cont.name(i)?;
                relay.natural(who, width).map(Tall::of)
            })
            .collect();
        let known = |i: &usize| heights.get(*i).is_some_and(Option::is_some);
        if !cont.flow.is_empty() && cont.flow.iter().all(known) {
            let mut sized = cont.clone();
            place(&mut sized, &heights);
            for (node, stated) in sized.given() {
                relay.state(node, stated);
            }
            if sized.widens() {
                let wide = |it: &Item| Some((it.node.filter(|_| !it.absolute)?, it.cross));
                self.forced.extend(sized.items.iter().filter_map(wide));
            }
        }
        self.containers.insert(fragment, cont);
        Some(contents)
    }

    /// Finish a container whose items have been laid out.
    ///
    /// `slots` are the container's content slots (item `i` is slot `i`); `origin`
    /// is the content box's offset inside the border box. Returns the used inner
    /// block size and the container's children in layout order; or the slots of the
    /// items that have to be laid out again first, with what they are to be told.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn finish(
        &mut self,
        tree: &mut FragmentTree,
        fragment: FragmentId,
        slots: &[Option<FragmentId>],
        origin: (Au, Au),
        relay: &mut Relay,
        had: &dyn Fn(FragmentId, Au) -> Option<Had>,
        style: &dyn Fn(NodeId) -> Option<style::servo_arc::Arc<ComputedValues>>,
        first: &dyn Fn(&FragmentTree, FragmentId) -> Option<Au>,
    ) -> Option<Finished> {
        let mut cont = self.containers.remove(&fragment)?;
        let mut heights: Vec<Option<Tall>> = Vec::new();
        for (i, it) in cont.items.iter().enumerate() {
            let laid = slots.get(i).copied().flatten();
            let height = laid.and_then(|f| tree.get(f)).map(|f| f.size.block);
            let first = laid.and_then(|f| first(tree, f));
            heights.push(height.map(|height| {
                let had = laid.and_then(|f| had(f, height));
                let content = had.and_then(|h| h.content);
                let tall = Tall {
                    height,
                    first,
                    content,
                };
                let Some((who, width)) = cont.name(i) else {
                    return tall;
                };
                if had.is_some_and(|h| h.again) {
                    // It is as tall as it was told to be.
                    let natural = relay.natural(who, width);
                    return natural.map_or(tall, Tall::of);
                }
                let natural = Natural {
                    height,
                    margin: (Au(0), Au(0)),
                    border_padding: it.ax[1].bp,
                    first,
                    content,
                };
                relay.note(who, width, natural);
                Tall::of(natural)
            }));
        }
        let before = cont.clone();
        let Placed {
            height: content,
            own: own_height,
            spots,
        } = place(&mut cont, &heights);

        let mut again = Vec::new();
        for (slot, it) in cont.items.iter().enumerate() {
            let (Some(node), Some(stated), Some(laid)) =
                (it.node, cont.stated(it), slots.get(slot).copied().flatten())
            else {
                continue;
            };
            let height = heights.get(slot).copied().flatten();
            let height = height.map_or(Au(0), |h| h.height);
            let Some(had) = had(laid, height).filter(|h| !h.again) else {
                continue;
            };
            let wide = tree.get(laid).map_or(Au(0), |f| f.size.inline);
            let wider = cont.widens() && it.cross + it.ax[0].bp != wide;
            if wider {
                self.forced.insert(node, it.cross);
            }
            if wider || style(node).is_some_and(|s| relay.needed(node, &s, had, stated)) {
                relay.state(node, stated);
                again.push((slot, node));
            }
        }
        if !again.is_empty() {
            self.containers.insert(fragment, before);
            return Some(Finished::Again(again));
        }

        let mut away = Vec::new();
        for (i, spot) in spots.iter().enumerate() {
            let Some((spot, id)) = spot.zip(slots.get(i).copied().flatten()) else {
                continue;
            };
            let Some(frag) = tree.get_mut(id) else {
                continue;
            };
            let ((left, top), (x, y)) = (origin, spot.at);
            frag.inline_offset = left + x;
            frag.block_offset = top + y;
            if let Some((w, h)) = spot.size {
                frag.size.inline = w;
                frag.size.block = h;
            } else {
                away.push((id, spot.rests));
            }
        }
        let kids = cont
            .ordered
            .iter()
            .filter_map(|&i| slots.get(i).copied().flatten())
            .collect();
        // Its own first baseline: of an item of the first line that shares its, or of the
        // first item (section 8.5).
        let first = match cont.row && cont.cross_rev {
            // The line at the top.
            true => cont.lines.last(),
            false => cont.lines.first(),
        };
        let line = first.map_or(&[][..], Vec::as_slice);
        let shares = |i: &&usize| cont.items.get(**i).is_some_and(Item::shares_baseline);
        let front = if cont.main_rev {
            line.last()
        } else {
            line.first()
        };
        let speaks = line.iter().find(|i| cont.row && shares(i)).or(front);
        let own = speaks.and_then(|&i| {
            let frag = tree.get(slots.get(i).copied().flatten()?)?;
            let known = heights.get(i).copied().flatten().and_then(|h| h.first);
            Some(frag.block_offset + known.unwrap_or(frag.size.block))
        });
        let told = |(it, slot): (&Item, &Option<FragmentId>)| {
            Some(((*slot)?, cont.stated(it).filter(|_| it.node.is_some())?))
        };
        Some(Finished::Done(Done {
            height: content,
            content: cont.said.then_some(own_height),
            kids,
            first: own.unwrap_or(Au(0)),
            away,
            told: cont.items.iter().zip(slots).filter_map(told).collect(),
        }))
    }
}

/// What [`FlexState::finish`] came to.
pub(crate) enum Finished {
    Done(Done),
    /// Slots, with the elements in them.
    Again(Vec<(usize, NodeId)>),
}

/// A flex container whose items are where they go.
pub(crate) struct Done {
    /// Its inner height.
    pub height: Au,
    /// The same by its items alone, if it has one of its own.
    pub content: Option<Au>,
    pub kids: Vec<FragmentId>,
    /// Its first baseline, from the top of its border box.
    pub first: Au,
    /// Where those that are out of the flow would be.
    pub away: Vec<(FragmentId, [Rest; 2])>,
    /// How tall each item is, and whether it may be counted on.
    pub told: Vec<(FragmentId, Stated)>,
}

/// How tall the border box of an item is by itself.
#[derive(Clone, Copy, Debug)]
struct Tall {
    height: Au,
    /// Its first baseline, from its top.
    first: Option<Au>,
    /// See [`Natural::content`].
    content: Option<Au>,
}

impl Tall {
    fn of(natural: Natural) -> Self {
        Self {
            height: natural.height,
            first: natural.first,
            content: natural.content,
        }
    }
}

/// What [`place`] came to.
struct Placed {
    /// How tall the content box is.
    height: Au,
    /// And how tall by the items alone.
    own: Au,
    /// Where each item goes.
    spots: Vec<Option<Spot>>,
}

/// Where an item goes: its border box from the content box of its container.
#[derive(Clone, Copy, Debug)]
struct Spot {
    at: (Au, Au),
    size: Option<(Au, Au)>,
    /// Of one that is out of the flow.
    rests: [Rest; 2],
}

/// Where a box that is out of the flow would be in its container as the only one there
/// (section 4.1, and css-grid-1 section 9.1), along an axis. Its size is known later.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Rest {
    /// The size of the content box of the container.
    pub room: Au,
    /// How many halves of what the box leaves of that are before it.
    pub halves: i32,
    /// It is not to begin before the box that contains it.
    pub safe: bool,
}

impl Rest {
    /// Of a box that begins `room` further to the right, where it ends instead, if what is
    /// around it is read from there.
    pub(crate) fn from_right(room: Au, rtl: bool) -> Self {
        Self {
            room: if rtl { room } else { Au(0) },
            halves: if rtl { 2 } else { 0 },
            safe: false,
        }
    }

    /// Where a box goes that is `size` long with its margins and was put at `start`.
    /// `edge` is where one is that begins with what contains it.
    pub(crate) fn at(self, start: Au, size: Au, edge: Au) -> Au {
        let at = start + (self.room - size) * self.halves / 2;
        match self.safe {
            true => at.max(edge.min(start)),
            false => at,
        }
    }

    fn new(room: Au, al: Al, reversed: bool, safe: bool) -> Self {
        let halves = match al {
            Al::Start | Al::Stretch | Al::Baseline | Al::Between => 0,
            Al::Center | Al::Around | Al::Evenly => 1,
            Al::End => 2,
        };
        Self {
            room,
            halves: if reversed { 2 - halves } else { halves },
            safe,
        }
    }
}

// ---------------------------------------------------------------------------
// 9.2 and 9.3: base sizes, hypothetical sizes, lines.
// ---------------------------------------------------------------------------

/// The content-based minimum (4.5) or the stated `min-*`, as an inner size.
fn min_main_of(it: &Item, m: usize, content_suggestion: Au) -> Au {
    if let Some(min) = it.ax[m].min {
        return min;
    }
    if !it.visible {
        return Au(0);
    }
    let capped = match it.ax[m].max {
        Some(max) if content_suggestion > max => max,
        _ => content_suggestion,
    };
    match it.ax[m].size {
        Some(specified) => {
            let specified = match it.ax[m].max {
                Some(max) if specified > max => max,
                _ => specified,
            };
            specified.min(capped)
        }
        None => capped,
    }
}

/// Fill in base, hypothetical and min/max main sizes. `content` is the item's
/// content size along the main axis.
fn main_params(it: &mut Item, m: usize, content: Au, content_min: Au) {
    it.base = match it.basis {
        Basis::Len(l) => l,
        Basis::Auto => it.ax[m].size.unwrap_or(content),
        Basis::Content => content,
    };
    it.max_main = it.ax[m].max;
    it.min_main = min_main_of(it, m, content_min);
    it.hyp = clamp_au(it.base, it.min_main, it.max_main);
}

fn row_main_sizes(cont: &mut Cont) {
    let avail = cont.inner_inline;
    let flow = cont.flow.clone();
    for &i in &flow {
        if let Some(it) = cont.items.get_mut(i) {
            // What a picture's height makes of its width counts, not what it is stated to be.
            let by_height = it.shape.zip(it.ax[1].size).map(|((w, h), tall)| {
                let tall = clamp_au(tall, it.ax[1].min.unwrap_or(Au(0)), it.ax[1].max);
                from_raw(mul_div(raw(tall), w, h))
            });
            let (content, content_min) = (it.max_i, by_height.unwrap_or(it.min_i));
            main_params(it, 0, content, content_min);
        }
    }
    cont.lines = break_lines(cont, Some(avail));
    let lines = cont.lines.clone();
    for line in &lines {
        flex_line(&mut cont.items, line, 0, avail, cont.main_gap);
    }
}

/// 9.3.5: collect items into lines. `avail` of `None` is unbounded.
fn break_lines(cont: &Cont, avail: Option<Au>) -> Vec<Vec<usize>> {
    let mut lines: Vec<Vec<usize>> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    let mut used = 0i64;
    let m = cont.m();
    for &i in &cont.flow {
        let Some(it) = cont.items.get(i) else {
            continue;
        };
        let outer = raw(it.hyp + it.ax[m].extra());
        let with_gap = if current.is_empty() {
            outer
        } else {
            outer + raw(cont.main_gap)
        };
        let overflows = avail.is_some_and(|a| used + with_gap > raw(a));
        if cont.wrap && !current.is_empty() && overflows {
            lines.push(std::mem::take(&mut current));
            used = outer;
        } else {
            used += with_gap;
        }
        current.push(i);
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

/// 9.7: resolve the flexible lengths of one line on main axis `m`. Sets `main` on
/// each item. `avail` is the container's inner main size.
fn flex_line(items: &mut [Item], line: &[usize], m: usize, avail: Au, gap: Au) {
    struct F {
        idx: usize,
        base: i64,
        hyp: i64,
        min: i64,
        max: Option<i64>,
        extra: i64,
        grow: i64,
        shrink: i64,
        target: i64,
        frozen: bool,
    }
    let mut fs: Vec<F> = Vec::new();
    for &idx in line {
        if let Some(it) = items.get(idx) {
            fs.push(F {
                idx,
                base: raw(it.base),
                hyp: raw(it.hyp),
                min: raw(it.min_main),
                max: it.max_main.map(raw),
                extra: raw(it.ax[m].extra()),
                grow: it.grow,
                shrink: it.shrink,
                target: raw(it.hyp),
                frozen: false,
            });
        }
    }
    if fs.is_empty() {
        return;
    }
    let gaps = raw(gap) * i64::try_from(fs.len() - 1).unwrap_or(0);
    let avail = raw(avail);

    // 1. Which factor applies.
    let sum_hyp: i64 = fs.iter().map(|f| f.hyp + f.extra).sum::<i64>() + gaps;
    let use_grow = sum_hyp < avail;
    // 2. Freeze inflexible items at their hypothetical size.
    for f in &mut fs {
        let flex = if use_grow { f.grow } else { f.shrink };
        if flex == 0 || (use_grow && f.base > f.hyp) || (!use_grow && f.base < f.hyp) {
            f.frozen = true;
            f.target = f.hyp;
        }
    }
    let used = |fs: &[F]| -> i64 {
        fs.iter()
            .map(|f| if f.frozen { f.target } else { f.base } + f.extra)
            .sum::<i64>()
    };
    // 3. Initial free space.
    let initial_free = avail - gaps - used(&fs);

    // 4. Loop.
    for _ in 0..=fs.len() {
        if fs.iter().all(|f| f.frozen) {
            break;
        }
        let mut remaining = avail - gaps - used(&fs);
        let sum_f: i64 = fs
            .iter()
            .filter(|f| !f.frozen)
            .map(|f| if use_grow { f.grow } else { f.shrink })
            .sum();
        if sum_f < SCALE {
            let scaled = mul_div(initial_free, sum_f, SCALE);
            if scaled.abs() < remaining.abs() {
                remaining = scaled;
            }
        }
        let weight = |f: &F| match use_grow {
            true => f.grow,
            false => mul_div(f.shrink, f.base, 1),
        };
        let all: i64 = fs.iter().filter(|f| !f.frozen).map(weight).sum();
        let mut so_far = 0;
        for f in fs.iter_mut().filter(|f| !f.frozen) {
            // Nothing is lost by rounding.
            let before = mul_div(remaining, so_far, all);
            so_far += weight(f);
            f.target = f.base + mul_div(remaining, so_far, all) - before;
        }
        // Fix min/max violations.
        let clamped: Vec<i64> = fs
            .iter()
            .map(|f| {
                let capped = match f.max {
                    Some(max) if f.target > max => max,
                    _ => f.target,
                };
                capped.max(f.min)
            })
            .collect();
        let total: i64 = fs
            .iter()
            .zip(&clamped)
            .filter(|(f, _)| !f.frozen)
            .map(|(f, c)| c - f.target)
            .sum();
        for (f, c) in fs.iter_mut().zip(&clamped) {
            if f.frozen {
                continue;
            }
            let violated = *c - f.target;
            if total == 0 || (total > 0 && violated > 0) || (total < 0 && violated < 0) {
                f.frozen = true;
                f.target = *c;
            }
        }
    }
    for f in &fs {
        if let Some(it) = items.get_mut(f.idx) {
            it.main = from_raw(f.target.max(0));
        }
    }
}

/// A column's cross sizes (widths), which are known before its items are laid out.
fn column_cross_sizes(cont: &mut Cont) {
    let avail = cont.inner_inline;
    let flow = cont.flow.clone();
    for &i in &flow {
        let Some(it) = cont.items.get_mut(i) else {
            continue;
        };
        let ax = it.ax[0];
        let room = (avail - ax.extra()).max(Au(0));
        let width = if let Some(w) = ax.size {
            w
        } else if !cont.wrap && it.align == Al::Stretch && ax.auto_margins() == 0 {
            room
        } else {
            shrink_to_fit(
                Intrinsic {
                    min: it.min_i,
                    max: it.max_i,
                },
                room,
            )
        };
        it.cross = clamp_au(width, ax.min.unwrap_or(Au(0)), ax.max);
    }
}

// ---------------------------------------------------------------------------
// 9.4 to 9.6: cross sizing and alignment, then positions.
// ---------------------------------------------------------------------------

/// How far the baselines that the items of a line share are from the top and the bottom
/// of what shares them, with its margins; none does if there is none (section 8.3). Then
/// how far each item's is from the top of its border box.
fn shared_baseline(
    cont: &Cont,
    line: &[usize],
    heights: &[Option<Tall>],
) -> (Option<(i64, i64)>, Vec<Option<i64>>) {
    let mut most: Option<(i64, i64)> = None;
    let of = line.iter().map(|&i| {
        let it = cont.items.get(i)?;
        if !cont.row || !it.shares_baseline() {
            return None;
        }
        let border_box = raw(it.cross + it.ax[1].bp);
        let known = heights.get(i).copied().flatten().and_then(|h| h.first);
        let first = known.map_or(border_box, raw);
        let above = raw(it.ax[1].margin[0].unwrap_or(Au(0))) + first;
        let below = border_box - first + raw(it.ax[1].margin[1].unwrap_or(Au(0)));
        most = Some(most.map_or((above, below), |(a, b)| (a.max(above), b.max(below))));
        Some(first)
    });
    let of = of.collect();
    (most, of)
}

/// Size and place the items, whose border boxes are `heights` tall by themselves; one
/// that has none has no box. Returns the inner block size and where each item goes.
fn place(cont: &mut Cont, heights: &[Option<Tall>]) -> Placed {
    let m = cont.m();
    let x = cont.x();
    let has_box = |i: usize| heights.get(i).copied().flatten().is_some();
    let mut spots: Vec<Option<Spot>> = vec![None; cont.items.len()];

    cont.flow.retain(|&i| has_box(i));
    for line in &mut cont.lines {
        line.retain(|&i| has_box(i));
    }
    cont.lines.retain(|l| !l.is_empty());

    // Content sizes, from the laid-out items.
    let flow = cont.flow.clone();
    for &i in &flow {
        let Some(tall) = heights.get(i).copied().flatten() else {
            continue;
        };
        let Some(it) = cont.items.get_mut(i) else {
            continue;
        };
        let content_h = (tall.content.unwrap_or(tall.height) - it.ax[1].bp).max(Au(0));
        if it.by_content[0] {
            it.ax[1].size = Some(content_h);
        }
        if it.by_content[1] {
            // The height that its width makes it, for a picture.
            let by_width = it.shape.filter(|_| !cont.row);
            let by_width = by_width.map(|(w, h)| from_raw(mul_div(raw(it.cross), h, w)));
            it.ax[1].min = Some(by_width.unwrap_or(content_h));
        }
        if cont.row {
            let h = it.ax[1].size.unwrap_or(content_h);
            it.cross = clamp_au(h, it.ax[1].min.unwrap_or(Au(0)), it.ax[1].max);
        } else {
            let by_width = it
                .shape
                .map(|(w, h)| from_raw(mul_div(raw(it.cross), h, w)));
            main_params(it, 1, content_h, by_width.unwrap_or(content_h));
        }
    }

    // The main size, and for a column the lines and flexible lengths.
    let mut own = 0;
    let main_size = if cont.row {
        cont.inner_inline
    } else {
        cont.lines = break_lines(cont, cont.def_h.or(cont.max_h));
        let main_gap = raw(cont.main_gap);
        let longest = cont
            .lines
            .iter()
            .map(|l| {
                l.iter()
                    .filter_map(|&i| cont.items.get(i))
                    .map(|it| raw(it.hyp + it.ax[1].extra()))
                    .sum::<i64>()
                    + main_gap * i64::try_from(l.len().saturating_sub(1)).unwrap_or(0)
            })
            .max()
            .unwrap_or(0);
        own = longest;
        let m_size = cont.height(longest);
        let lines = cont.lines.clone();
        for line in &lines {
            flex_line(&mut cont.items, line, 1, m_size, cont.main_gap);
        }
        // How tall a picture is now says how wide it is, if nothing else does.
        for &i in &flow {
            let Some(it) = cont.items.get_mut(i) else {
                continue;
            };
            let ax = it.ax[0];
            let stretched = !cont.wrap && it.align == Al::Stretch && ax.auto_margins() == 0;
            if let Some((w, h)) = it.shape.filter(|_| ax.size.is_none() && !stretched) {
                let width = from_raw(mul_div(raw(it.main), w, h));
                it.cross = clamp_au(width, ax.min.unwrap_or(Au(0)), ax.max);
            }
        }
        m_size
    };

    // 9.4 steps 7-9: line cross sizes.
    let hyp_cross: Vec<i64> = cont
        .lines
        .iter()
        .map(|l| {
            let shared = shared_baseline(cont, l, heights).0;
            l.iter()
                .filter_map(|&i| cont.items.get(i))
                .map(|it| raw(it.cross + it.ax[x].extra()))
                .chain(shared.map(|(above, below)| above + below))
                .max()
                .unwrap_or(0)
        })
        .collect();
    let n_lines = cont.lines.len();
    let cross_gap = raw(cont.cross_gap);
    let gaps_total = cross_gap * i64::try_from(n_lines.saturating_sub(1)).unwrap_or(0);
    if cont.row {
        own = hyp_cross.iter().sum::<i64>() + gaps_total;
    }

    let (cross_total, mut line_cross): (i64, Vec<i64>) = if cont.row {
        if !cont.wrap {
            let one = cont.height(hyp_cross.first().copied().unwrap_or(0));
            (raw(one), vec![raw(one)])
        } else {
            let sum = hyp_cross.iter().sum::<i64>() + gaps_total;
            let total = cont.height(sum);
            (raw(total), hyp_cross.clone())
        }
    } else if !cont.wrap {
        (raw(cont.inner_inline), vec![raw(cont.inner_inline)])
    } else {
        (raw(cont.inner_inline), hyp_cross.clone())
    };

    // 9.4 step 9: align-content: stretch.
    let sum_lines = line_cross.iter().sum::<i64>() + gaps_total;
    let mut free = cross_total - sum_lines;
    if cont.wrap && cont.content == Al::Stretch && free > 0 && n_lines > 0 {
        let shares = Spread::shares(free, n_lines);
        for (k, lc) in line_cross.iter_mut().enumerate() {
            *lc += shares.share(k);
        }
        free = cross_total - (line_cross.iter().sum::<i64>() + gaps_total);
    }
    let spread = if cont.wrap {
        let start = cont.starts[1];
        Spread::new(cont.content, free, n_lines, cont.content_safe, start)
    } else {
        Spread::shares(0, 1)
    };

    let main_total = raw(main_size);
    let mut lines_before = 0;
    let lines = cont.lines.clone();
    for (l, line) in lines.iter().enumerate() {
        let lc = line_cross.get(l).copied().unwrap_or(0);
        let line_pos = lines_before + spread.before(l);

        // 9.4 steps 11-14 and 9.6: cross sizes and offsets inside the line.
        let line_phys = if cont.cross_rev {
            cross_total - line_pos - lc
        } else {
            line_pos
        };
        let (shared, firsts) = shared_baseline(cont, line, heights);
        let mut cross_off: Vec<i64> = Vec::new();
        for (&i, first) in line.iter().zip(firsts) {
            let Some(it) = cont.items.get_mut(i) else {
                cross_off.push(0);
                continue;
            };
            let ax = it.ax[x];
            if it.align == Al::Stretch && ax.size.is_none() && ax.auto_margins() == 0 {
                it.cross = clamp_au(
                    from_raw((lc - raw(ax.extra())).max(0)),
                    ax.min.unwrap_or(Au(0)),
                    ax.max,
                );
            }
            let outer = raw(it.cross + ax.extra());
            let spare = lc - outer;
            let autos = ax.auto_margins();
            let share = if autos > 0 && spare > 0 {
                spare / i64::try_from(autos).unwrap_or(1)
            } else {
                0
            };
            let lo = raw(ax.margin[0].unwrap_or(from_raw(share)));
            let hi = raw(ax.margin[1].unwrap_or(from_raw(share)));
            let border_box = raw(it.cross + ax.bp);
            // `stretch` that could not stretch behaves as `flex-start`, and
            // `flex-start` is the physical bottom in a `wrap-reverse` container.
            let align = match it.align {
                _ if it.safe && spare < 0 => cont.starts[1],
                Al::End => Al::End,
                Al::Center => Al::Center,
                _ => Al::Start,
            };
            let align = if cont.cross_rev {
                align.flipped()
            } else {
                align
            };
            let off = if autos > 0 {
                lo
            } else if let (Some((above, below)), Some(first)) = (shared, first) {
                let at = if cont.cross_rev { lc - below } else { above };
                at - first
            } else {
                match align {
                    Al::End => lc - (border_box + hi),
                    Al::Center => spare / 2 + lo,
                    _ => lo,
                }
            };
            cross_off.push(line_phys + off);
        }

        // 9.5: main-axis alignment.
        let mut outer_sum = 0i64;
        let mut autos_total = 0usize;
        for &i in line {
            if let Some(it) = cont.items.get(i) {
                outer_sum += raw(it.main + it.ax[m].extra());
                autos_total += it.ax[m].auto_margins();
            }
        }
        let gap = raw(cont.main_gap);
        let count = line.len();
        let main_free =
            main_total - outer_sum - gap * i64::try_from(count.saturating_sub(1)).unwrap_or(0);
        let (spread, autos) = if autos_total > 0 && main_free > 0 {
            (Spread::shares(0, 1), Spread::shares(main_free, autos_total))
        } else {
            let start = cont.starts[0];
            let spread = Spread::new(cont.justify, main_free, count, cont.justify_safe, start);
            (spread, Spread::shares(0, 1))
        };

        let mut before = 0;
        let mut autos_before = 0;
        for (k, &i) in line.iter().enumerate() {
            let Some(it) = cont.items.get(i) else {
                continue;
            };
            let ax = it.ax[m];
            let pos = before + spread.before(k);
            let [lo, hi] = ax.margin.map(|m| {
                m.map_or_else(
                    || {
                        autos_before += 1;
                        autos.share(autos_before - 1)
                    },
                    raw,
                )
            });
            let outer = raw(it.main + ax.bp) + lo + hi;
            let phys_outer = if cont.main_rev {
                main_total - pos - outer
            } else {
                pos
            };
            let main_pos = phys_outer + lo;
            before += outer + gap;

            let cross_pos = cross_off.get(k).copied().unwrap_or(0);
            let (at_x, at_y) = if cont.row {
                (main_pos, cross_pos)
            } else {
                (cross_pos, main_pos)
            };
            let (w, h) = if cont.row {
                (it.main + it.ax[0].bp, it.cross + it.ax[1].bp)
            } else {
                (it.cross + it.ax[0].bp, it.main + it.ax[1].bp)
            };
            if let Some(spot) = spots.get_mut(i) {
                *spot = Some(Spot {
                    at: (from_raw(at_x), from_raw(at_y)),
                    size: Some((w, h)),
                    rests: [Rest::default(); 2],
                });
            }
        }
        lines_before += lc + cross_gap;
    }

    // Absolutely positioned children: out of flow, at the content origin plus
    // their own margin, and from there as far as they are aligned.
    let (cross, main) = (from_raw(cross_total), main_size);
    for (i, it) in cont.items.iter().enumerate() {
        if !it.absolute {
            continue;
        }
        let along = Rest::new(main, cont.justify, cont.main_rev, cont.justify_safe);
        let across = Rest::new(cross, it.align, cont.cross_rev, it.safe);
        if let Some(spot) = spots.get_mut(i) {
            *spot = Some(Spot {
                at: (
                    it.ax[0].margin[0].unwrap_or(Au(0)),
                    it.ax[1].margin[0].unwrap_or(Au(0)),
                ),
                size: None,
                rests: if cont.row {
                    [along, across]
                } else {
                    [across, along]
                },
            });
        }
    }

    let size = if cont.row {
        from_raw(cross_total)
    } else {
        main_size
    };
    Placed {
        height: size,
        own: from_raw(own.max(0)),
        spots,
    }
}
