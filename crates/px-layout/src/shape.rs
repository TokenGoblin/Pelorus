//! Boxes that have a shape: `aspect-ratio` where a box holds content and is not a picture
//! (CSS Sizing 4, section 4). A picture's is in [`crate::replaced`].
//!
//! From a width comes the height ([`height_for`]), and from a height the width
//! ([`own_width`]): that of a box whose `width` is `auto`, also where it would otherwise fill
//! the room there is. `min-height` and `max-height` are bounds of the width as well
//! ([`carried`]). The ratio is of the box that `box-sizing` names.
//!
//! 16.16 fixed point, like the flex factors, so that nothing depends on how floats round.

use app_units::Au;
use px_dom::{Arena, NodeId};
use style::properties::ComputedValues;
use style::values::computed::Size;

use crate::block::{
    Bounds, Edges, block_bounds, computed_style, is_absolutely_positioned, is_border_box,
    is_positioned, resolve_block_size, resolve_edges,
};
use crate::geom::au;

type Style = style::servo_arc::Arc<ComputedValues>;

/// Width and height of the shape, if the style states one.
fn ratio(style: &ComputedValues) -> Option<(i64, i64)> {
    use style::values::generics::position::PreferredRatio;
    let PreferredRatio::Ratio(r) = style.clone_aspect_ratio().ratio else {
        return None;
    };
    // Small enough to be multiplied by any length.
    let fixed = |v: style::values::CSSFloat| ((v * 65_536.0) as i64).min(1 << 31);
    let (w, h) = (fixed(r.0.0), fixed(r.1.0));
    (w > 0 && h > 0).then_some((w, h))
}

pub(crate) fn has_one(style: &ComputedValues) -> bool {
    ratio(style).is_some()
}

fn scaled(v: Au, num: i64, den: i64) -> Au {
    let long = i64::from(v.0) * num / den;
    au(i32::try_from(long).unwrap_or(i32::MAX))
}

/// Border and padding of the box that has the shape, along each axis.
fn around(style: &ComputedValues, edges: &Edges) -> (Au, Au) {
    // With `auto` it is that of the content (css-sizing-4, section 4.1).
    if is_border_box(style) && !style.clone_aspect_ratio().auto {
        inner(edges)
    } else {
        (Au(0), Au(0))
    }
}

fn inner(edges: &Edges) -> (Au, Au) {
    (
        edges.border.inline_sum() + edges.padding.inline_sum(),
        edges.border.block_sum() + edges.padding.block_sum(),
    )
}

/// How a height comes from that of the box around.
enum By {
    /// It is stated as a share of it.
    Share,
    /// It is all of it, but for the margins.
    Line,
    /// It is what `top` and `bottom` leave.
    Insets,
}

/// How tall the content box of `node` is as far as its style and those of the boxes around it
/// say, before anything is laid out: a stated height, a share of one, that of the line of
/// a flex container that it is stretched to, or what is between a `top` and a `bottom`. What it
/// says does not depend on who asks.
pub(crate) fn definite_height(
    dom: px_css::view::Dom<'_>,
    arena: &Arena,
    node: NodeId,
) -> Option<Au> {
    /// More boxes in one another than have a height by each other's.
    const DEEP: usize = 32;
    let mut asked = Vec::new();
    let mut at = node;
    let mut style = computed_style(dom, at)?;
    let mut height = loop {
        let edges = resolve_edges(&style, Au(0));
        let around = inner(&edges).1;
        if let Some(own) = resolve_block_size(&style, None, around) {
            break block_bounds(&style, None, around).clamp(own);
        }
        if asked.len() == DEEP {
            return None;
        }
        let auto = matches!(style.clone_height(), Size::Auto);
        let away = is_absolutely_positioned(&style);
        let above = around_it(dom, arena, at, away)?;
        // An item of a grid is in a row of that.
        let rows = (!away && crate::grid::is_grid_container(&above.1))
            .then(|| crate::grid::rows_of(&above.1, &style));
        if rows == Some(crate::grid::Rows::Unknown) {
            return None;
        }
        let by = match (auto, away) {
            (false, _) => By::Share,
            (true, true) => By::Insets,
            (true, false) if crate::flex::stretches(&above.1, &style) => By::Line,
            (true, false) => return None,
        };
        // What is out of the flow is in the padding of its box as well.
        let pad = if away {
            resolve_edges(&above.1, Au(0)).padding.block_sum()
        } else {
            Au(0)
        };
        asked.push((style, edges, by, pad));
        if let Some(crate::grid::Rows::Known(tall)) = rows {
            break tall;
        }
        (at, style) = above;
    };
    while let Some((style, edges, by, pad)) = asked.pop() {
        let around = inner(&edges).1;
        height += pad;
        let own = match by {
            By::Share => resolve_block_size(&style, Some(height), around)?,
            By::Line => (height - around - edges.margin.block_sum()).max(Au(0)),
            By::Insets => {
                let (top, bottom) = (&style.get_position().top, &style.get_position().bottom);
                let far = inset(top, height)? + inset(bottom, height)?;
                (height - far - around - edges.margin.block_sum()).max(Au(0))
            }
        };
        height = block_bounds(&style, Some(height), around).clamp(own);
    }
    Some(height)
}

/// A `top` or a `bottom` in a box so tall.
fn inset(value: &style::values::computed::position::Inset, tall: Au) -> Option<Au> {
    use style::values::generics::position::Inset;
    match value {
        Inset::LengthPercentage(lp) => Some(lp.to_used_value(tall)),
        _ => None,
    }
}

/// The box that `node` is in, with its style, or with `away` the one that it is placed in.
fn around_it(
    dom: px_css::view::Dom<'_>,
    arena: &Arena,
    node: NodeId,
    away: bool,
) -> Option<(NodeId, Style)> {
    let mut at = arena.get(node)?.parent()?;
    loop {
        let style = computed_style(dom, at)?;
        let is_it = if away {
            is_positioned(&style)
        } else {
            !style.clone_display().is_contents()
        };
        if is_it {
            return Some((at, style));
        }
        at = arena.get(at)?.parent()?;
    }
}

/// How tall the content box is whose `height` is `auto`, or comes to that where a percentage is
/// of `basis`, and that is `width` wide.
pub(crate) fn height_for(
    style: &ComputedValues,
    basis: Option<Au>,
    width: Au,
    edges: &Edges,
) -> Option<Au> {
    if resolve_block_size(style, basis, Au(0)).is_some() {
        return None;
    }
    let (w, h) = ratio(style)?;
    let (beside, above) = around(style, edges);
    Some((scaled(width + beside, h, w) - above).max(Au(0)))
}

/// How wide the content box is whose `width` is `auto`, or a word for what is in it, and that
/// is `height` tall.
pub(crate) fn width_for(style: &ComputedValues, height: Au, edges: &Edges) -> Option<Au> {
    if !matches!(
        style.clone_width(),
        Size::Auto | Size::MinContent | Size::MaxContent | Size::FitContent
    ) {
        return None;
    }
    let (w, h) = ratio(style)?;
    let (beside, above) = around(style, edges);
    Some((scaled(height + above, w, h) - beside).max(Au(0)))
}

/// How wide the content box is by its shape and the `height` in the style. `basis` is what a
/// percentage of the height is of, where that is known.
pub(crate) fn own_width(style: &ComputedValues, basis: Option<Au>, edges: &Edges) -> Option<Au> {
    ratio(style)?;
    let above = inner(edges).1;
    let height = resolve_block_size(style, basis, above)?;
    width_for(
        style,
        block_bounds(style, basis, above).clamp(height),
        edges,
    )
}

/// What `min-height` and `max-height` say of the width of a box that has neither a `width`
/// nor a `height`.
pub(crate) fn carried(style: &ComputedValues, basis: Option<Au>, edges: &Edges) -> Bounds {
    if ratio(style).is_none() || resolve_block_size(style, basis, Au(0)).is_some() {
        return Bounds::NONE;
    }
    let tall = block_bounds(style, basis, inner(edges).1);
    let least = (tall.min > Au(0)).then_some(tall.min);
    let wide = |h: Au| width_for(style, h, edges);
    Bounds {
        min: least.and_then(wide).unwrap_or(Au(0)),
        max: tall.max.and_then(wide),
    }
}
