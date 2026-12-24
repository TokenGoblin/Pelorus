//! What is done to an element once it is drawn, as plain data: `filter`, `backdrop-filter`,
//! `clip-path`, `clip`, `mask`, `mix-blend-mode` and `text-shadow` (filter-effects-1,
//! css-masking-1, compositing-1, css-text-decor-3).
//!
//! Every filter but a blur and a shadow comes to a table of factors for the three colours,
//! so that is what they are here. Factors are in 1/65536.
//!
//! Not read: `url()` in `filter` and `clip-path`, and `path()` and `shape()`. An element
//! that has one is drawn as if it had not.

use app_units::Au;
use px_dom::NodeId;
use style::properties::ComputedValues;

use crate::image_style::{BgLayer, LenPct, RefBox, len_pct, mask_layers_of};
use crate::paint::{RadiusLen, Rgba, radius_len, rgba};
use crate::view::Dom;

/// One.
pub const ONE: i32 = 1 << 16;

/// Most filters of one element, and most shadows of one text.
const MOST: usize = 16;

/// Most corners of a `polygon()`.
const MOST_CORNERS: usize = 4096;

/// How a colour comes from another: red, green and blue, each from the three and a
/// constant, which is a share of full. None of them is times how solid it is.
pub type Colors = [[i32; 4]; 3];

/// One function of `filter`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    Colors(Colors),
    /// How solid it is, times this.
    Fade(i32),
    /// The standard deviation.
    Blur(Au),
    Shadow(Shadow),
}

/// A `drop-shadow()` or one of `text-shadow`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shadow {
    pub x: Au,
    pub y: Au,
    /// The standard deviation.
    pub blur: Au,
    pub color: Rgba,
}

/// `mix-blend-mode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Blend {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
    PlusLighter,
}

/// How far a circle or an ellipse goes in one direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    Length(LenPct),
    Closest,
    Farthest,
    ClosestCorner,
    FarthestCorner,
}

/// What of an element is seen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outline {
    /// Top, right, bottom and left, from the sides of the reference box.
    Inset {
        sides: [LenPct; 4],
        corners: [(RadiusLen, RadiusLen); 4],
    },
    /// A circle has one reach.
    Ellipse {
        center: (LenPct, LenPct),
        x: Reach,
        y: Option<Reach>,
    },
    Polygon {
        even_odd: bool,
        corners: Vec<(LenPct, LenPct)>,
    },
    /// The reference box itself, with its rounded corners.
    Box,
    /// The rectangle of `clip`: its sides from the top left of the border box, where they
    /// are not that box's own.
    Rect([Option<Au>; 4]),
}

/// How a layer of a mask goes with those under it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Composite {
    Add,
    Subtract,
    Intersect,
    Exclude,
}

/// One layer of `mask`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MaskLayer {
    pub picture: BgLayer,
    pub composite: Composite,
    /// How bright it is counts, and not only how solid.
    pub luminance: bool,
}

/// What is done to an element.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Effects {
    pub filters: Vec<Filter>,
    /// What is done to what is behind it.
    pub behind: Vec<Filter>,
    pub outline: Option<(Outline, RefBox)>,
    /// The first is on top.
    pub mask: Vec<MaskLayer>,
    pub blend: Blend,
}

/// Whether an element is mixed with what is behind it.
pub(crate) fn blends(style: &ComputedValues) -> bool {
    use style::computed_values::mix_blend_mode::T;
    style.get_effects().mix_blend_mode != T::Normal
}

/// Whether there is anything in [`effects`] of an element.
pub(crate) fn any(style: &ComputedValues) -> bool {
    use style::values::generics::basic_shape::ClipPath;
    let e = style.get_effects();
    let svg = style.get_svg();
    !e.filter.0.is_empty()
        || !e.backdrop_filter.0.is_empty()
        || !matches!(svg.clip_path, ClipPath::None)
        || masked(style)
        || blend_of(style) != Blend::Normal
        || rect_of(style).is_some()
}

/// Whether what [`any`] of an element is makes it a stacking context.
pub(crate) fn context(style: &ComputedValues) -> bool {
    any(style) && rect_of(style).is_none()
        || style.clone_isolation() == style::computed_values::isolation::T::Isolate
}

fn masked(style: &ComputedValues) -> bool {
    use style::values::generics::image::GenericImage;
    let images = &style.get_svg().mask_image.0;
    images.iter().any(|i| !matches!(i, GenericImage::None))
}

fn factor(v: f32) -> i32 {
    // Large enough to make anything black or white, and small enough to multiply.
    (v.clamp(-256.0, 256.0) * ONE as f32).round() as i32
}

/// A table that takes each colour from its own by `slope` and adds `more`.
fn each(slope: f32, more: f32) -> Filter {
    let mut m = [[0; 4]; 3];
    for (i, row) in m.iter_mut().enumerate() {
        for (j, v) in row.iter_mut().enumerate() {
            *v = match j {
                3 => factor(more),
                _ if i == j => factor(slope),
                _ => 0,
            };
        }
    }
    Filter::Colors(m)
}

fn table(m: [[f32; 3]; 3]) -> Filter {
    Filter::Colors(m.map(|[r, g, b]| [factor(r), factor(g), factor(b), 0]))
}

/// The tables of filter-effects-1, section 13.1.
fn filter_of(
    f: &style::values::computed::Filter,
    color: impl Fn(&style::values::computed::Color) -> Rgba,
) -> Option<Filter> {
    use style::values::generics::effects::Filter as F;
    let blur = |v: f32| Au(Au::from_f32_px(v).0.max(0));
    Some(match f {
        F::Blur(l) => Filter::Blur(blur(l.0.px())),
        F::Brightness(v) => each(v.0, 0.0),
        F::Contrast(v) => each(v.0, 0.5 - 0.5 * v.0),
        F::Invert(v) => each(1.0 - 2.0 * v.0, v.0),
        F::Opacity(v) => Filter::Fade(factor(v.0)),
        F::Grayscale(v) => {
            let k = 1.0 - v.0;
            table([
                [
                    0.2126 + 0.7874 * k,
                    0.7152 - 0.7152 * k,
                    0.0722 - 0.0722 * k,
                ],
                [
                    0.2126 - 0.2126 * k,
                    0.7152 + 0.2848 * k,
                    0.0722 - 0.0722 * k,
                ],
                [
                    0.2126 - 0.2126 * k,
                    0.7152 - 0.7152 * k,
                    0.0722 + 0.9278 * k,
                ],
            ])
        }
        F::Sepia(v) => {
            let k = 1.0 - v.0;
            table([
                [0.393 + 0.607 * k, 0.769 - 0.769 * k, 0.189 - 0.189 * k],
                [0.349 - 0.349 * k, 0.686 + 0.314 * k, 0.168 - 0.168 * k],
                [0.272 - 0.272 * k, 0.534 - 0.534 * k, 0.131 + 0.869 * k],
            ])
        }
        F::Saturate(v) => {
            let k = v.0;
            table([
                [0.213 + 0.787 * k, 0.715 - 0.715 * k, 0.072 - 0.072 * k],
                [0.213 - 0.213 * k, 0.715 + 0.285 * k, 0.072 - 0.072 * k],
                [0.213 - 0.213 * k, 0.715 - 0.715 * k, 0.072 + 0.928 * k],
            ])
        }
        F::HueRotate(a) => {
            let (s, c) = a.radians().sin_cos();
            table([
                [
                    0.213 + c * 0.787 - s * 0.213,
                    0.715 - c * 0.715 - s * 0.715,
                    0.072 - c * 0.072 + s * 0.928,
                ],
                [
                    0.213 - c * 0.213 + s * 0.143,
                    0.715 + c * 0.285 + s * 0.140,
                    0.072 - c * 0.072 - s * 0.283,
                ],
                [
                    0.213 - c * 0.213 - s * 0.787,
                    0.715 - c * 0.715 + s * 0.715,
                    0.072 + c * 0.928 + s * 0.072,
                ],
            ])
        }
        F::DropShadow(s) => Filter::Shadow(Shadow {
            x: Au::from_f32_px(s.horizontal.px()),
            y: Au::from_f32_px(s.vertical.px()),
            blur: blur(s.blur.0.px()),
            color: color(&s.color),
        }),
        F::Url(_) => return None,
    })
}

/// One value of `background-blend-mode`.
pub(crate) fn blend_behind(
    mode: &style::computed_values::background_blend_mode::single_value::T,
) -> Blend {
    use style::computed_values::background_blend_mode::single_value::T;
    match mode {
        T::Normal => Blend::Normal,
        T::Multiply => Blend::Multiply,
        T::Screen => Blend::Screen,
        T::Overlay => Blend::Overlay,
        T::Darken => Blend::Darken,
        T::Lighten => Blend::Lighten,
        T::ColorDodge => Blend::ColorDodge,
        T::ColorBurn => Blend::ColorBurn,
        T::HardLight => Blend::HardLight,
        T::SoftLight => Blend::SoftLight,
        T::Difference => Blend::Difference,
        T::Exclusion => Blend::Exclusion,
        T::Hue => Blend::Hue,
        T::Saturation => Blend::Saturation,
        T::Color => Blend::Color,
        T::Luminosity => Blend::Luminosity,
    }
}

fn blend_of(style: &ComputedValues) -> Blend {
    use style::computed_values::mix_blend_mode::T;
    match style.get_effects().clone_mix_blend_mode() {
        T::Normal => Blend::Normal,
        T::Multiply => Blend::Multiply,
        T::Screen => Blend::Screen,
        T::Overlay => Blend::Overlay,
        T::Darken => Blend::Darken,
        T::Lighten => Blend::Lighten,
        T::ColorDodge => Blend::ColorDodge,
        T::ColorBurn => Blend::ColorBurn,
        T::HardLight => Blend::HardLight,
        T::SoftLight => Blend::SoftLight,
        T::Difference => Blend::Difference,
        T::Exclusion => Blend::Exclusion,
        T::Hue => Blend::Hue,
        T::Saturation => Blend::Saturation,
        T::Color => Blend::Color,
        T::Luminosity => Blend::Luminosity,
        T::PlusLighter => Blend::PlusLighter,
    }
}

/// `clip`, which is only of what is absolutely positioned.
fn rect_of(style: &ComputedValues) -> Option<[Option<Au>; 4]> {
    use style::computed_values::position::T as Position;
    use style::values::generics::ClipRectOrAuto;
    use style::values::generics::length::LengthPercentageOrAuto as Side;
    if !matches!(style.clone_position(), Position::Absolute | Position::Fixed) {
        return None;
    }
    let ClipRectOrAuto::Rect(r) = style.get_effects().clone_clip() else {
        return None;
    };
    Some(
        [&r.top, &r.right, &r.bottom, &r.left].map(|side| match side {
            Side::Auto => None,
            Side::LengthPercentage(l) => Some(Au::from_f32_px(l.px())),
        }),
    )
}

fn outline_of(style: &ComputedValues) -> Option<(Outline, RefBox)> {
    use style::values::computed::basic_shape::ShapeRadius;
    use style::values::generics::basic_shape::{
        BasicShape, ClipPath, FillRule, ShapeBox, ShapeGeometryBox, ShapeRadius as R,
    };
    use style::values::generics::position::GenericPositionOrAuto as At;
    if let Some(sides) = rect_of(style) {
        return Some((Outline::Rect(sides), RefBox::Border));
    }
    let around = |b: &ShapeGeometryBox| match b {
        ShapeGeometryBox::ShapeBox(ShapeBox::PaddingBox) => RefBox::Padding,
        ShapeGeometryBox::ShapeBox(ShapeBox::ContentBox) | ShapeGeometryBox::FillBox => {
            RefBox::Content
        }
        _ => RefBox::Border,
    };
    let (shape, around) = match &style.get_svg().clip_path {
        ClipPath::None | ClipPath::Url(_) => return None,
        ClipPath::Box(b) => return Some((Outline::Box, around(b))),
        ClipPath::Shape(shape, b) => (&**shape, around(b)),
    };
    let reach = |r: &ShapeRadius| match r {
        R::Length(l) => Reach::Length(len_pct(&l.0)),
        R::ClosestSide => Reach::Closest,
        R::FarthestSide => Reach::Farthest,
        R::ClosestCorner => Reach::ClosestCorner,
        R::FarthestCorner => Reach::FarthestCorner,
    };
    let half = LenPct {
        abs: Au(0),
        pct: 1 << 19,
    };
    let center = |at: &At<style::values::computed::Position>| match at {
        At::Position(p) => (len_pct(&p.horizontal), len_pct(&p.vertical)),
        At::Auto => (half, half),
    };
    let outline = match shape {
        BasicShape::Rect(r) => Outline::Inset {
            sides: [&r.rect.0, &r.rect.1, &r.rect.2, &r.rect.3].map(len_pct),
            corners: [
                &r.round.top_left,
                &r.round.top_right,
                &r.round.bottom_right,
                &r.round.bottom_left,
            ]
            .map(|c| (radius_len(&c.0.width), radius_len(&c.0.height))),
        },
        BasicShape::Circle(c) => Outline::Ellipse {
            center: center(&c.position),
            x: reach(&c.radius),
            y: None,
        },
        BasicShape::Ellipse(e) => Outline::Ellipse {
            center: center(&e.position),
            x: reach(&e.semiaxis_x),
            y: Some(reach(&e.semiaxis_y)),
        },
        BasicShape::Polygon(p) => Outline::Polygon {
            even_odd: p.fill == FillRule::Evenodd,
            corners: p
                .coordinates
                .iter()
                .take(MOST_CORNERS)
                .map(|c| (len_pct(&c.0), len_pct(&c.1)))
                .collect(),
        },
        BasicShape::PathOrShape(_) => return None,
    };
    Some((outline, around))
}

fn mask_of(style: &ComputedValues) -> Vec<MaskLayer> {
    use style::properties::longhands::mask_composite::single_value::computed_value::T as C;
    use style::properties::longhands::mask_mode::single_value::computed_value::T as M;
    let svg = style.get_svg();
    let (modes, how) = (&svg.mask_mode.0, &svg.mask_composite.0);
    mask_layers_of(style)
        .into_iter()
        .map(|(i, picture)| MaskLayer {
            picture,
            composite: match how.get(i % how.len().max(1)) {
                Some(C::Subtract) => Composite::Subtract,
                Some(C::Intersect) => Composite::Intersect,
                Some(C::Exclude) => Composite::Exclude,
                Some(C::Add) | None => Composite::Add,
            },
            luminance: modes.get(i % modes.len().max(1)) == Some(&M::Luminance),
        })
        .collect()
}

fn filters(style: &ComputedValues, own: &[style::values::computed::Filter]) -> Vec<Filter> {
    let color = |c: &style::values::computed::Color| rgba(style.resolve_color(c));
    let all = own.iter().filter_map(|f| filter_of(f, color));
    all.take(MOST).collect()
}

fn read<T>(dom: Dom<'_>, node: NodeId, of: impl FnOnce(&ComputedValues) -> T) -> Option<T> {
    let element = crate::dom::StyleElement::new(dom.node(node)?)?;
    let data = style::dom::TElement::borrow_data(&element)?;
    Some(of(data.styles.primary()))
}

/// What is done to `node`.
#[must_use]
pub fn effects(dom: Dom<'_>, node: NodeId) -> Effects {
    read(dom, node, |style| {
        let e = style.get_effects();
        Effects {
            filters: filters(style, &e.filter.0),
            behind: filters(style, &e.backdrop_filter.0),
            outline: outline_of(style),
            mask: mask_of(style),
            blend: blend_of(style),
        }
    })
    .unwrap_or_default()
}

/// The pictures that the mask of `node` names.
#[must_use]
pub fn mask_urls(dom: Dom<'_>, node: NodeId) -> Vec<String> {
    read(dom, node, |style| {
        let layers = mask_layers_of(style).into_iter();
        layers
            .filter_map(|(_, l)| l.url().map(str::to_string))
            .collect()
    })
    .unwrap_or_default()
}

/// The shadows of the text of `node`, the first on top. One that cannot be seen is not there.
#[must_use]
pub fn text_shadows(dom: Dom<'_>, node: NodeId) -> Vec<Shadow> {
    read(dom, node, |style| {
        let all = style.get_inherited_text().text_shadow.0.iter();
        all.take(MOST)
            .map(|s| Shadow {
                x: Au::from_f32_px(s.horizontal.px()),
                y: Au::from_f32_px(s.vertical.px()),
                blur: Au(Au::from_f32_px(s.blur.0.px()).0.max(0) / 2),
                color: rgba(style.resolve_color(&s.color)),
            })
            .filter(|s| s.color[3] > 0)
            .collect()
    })
    .unwrap_or_default()
}
