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
use style::properties::ComputedValues;
use style::values::computed::Size;

use crate::block::{Bounds, Edges, block_bounds, is_border_box, resolve_block_size};
use crate::geom::au;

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
    if is_border_box(style) {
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

/// How tall the content box is whose `height` is `auto` and that is `width` wide.
pub(crate) fn height_for(style: &ComputedValues, width: Au, edges: &Edges) -> Option<Au> {
    if !matches!(style.clone_height(), Size::Auto) {
        return None;
    }
    let (w, h) = ratio(style)?;
    let (beside, above) = around(style, edges);
    Some((scaled(width + beside, h, w) - above).max(Au(0)))
}

/// How wide the content box is whose `width` is `auto` and that is `height` tall.
pub(crate) fn width_for(style: &ComputedValues, height: Au, edges: &Edges) -> Option<Au> {
    if !matches!(style.clone_width(), Size::Auto) {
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
    if ratio(style).is_none() || !matches!(style.clone_height(), Size::Auto) {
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
