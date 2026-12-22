//! CSS gradients as plain data (CSS Images 3 and 4).
//!
//! As in [`crate::image_style`], stylo's types stop here and what crosses into
//! `px-paint` is integer: lengths as [`LenPct`], directions as a sine and cosine
//! in 1/2^20, colours as 8-bit sRGB.
//!
//! Approximated: the interpolation colour space. `in oklab` and friends are
//! interpolated in sRGB like the default, so the ends are right and the middle
//! is a slightly different shade.

use app_units::Au;
use style::properties::ComputedValues;
use style::values::computed::image::{Gradient as StyloGradient, LineDirection};
use style::values::computed::{AngleOrPercentage, Color, LengthPercentage};
use style::values::generics::image::{
    GenericCircle, GenericEllipse, GenericEndingShape, GenericGradient, GenericGradientItem,
    GradientCompatMode, GradientFlags, ShapeExtent,
};
use style::values::specified::position::{HorizontalPositionKeyword, VerticalPositionKeyword};

use crate::image_style::{LenPct, len_pct};
use crate::paint::{Rgba, rgba};

/// One in the fixed point of [`LinearDirection::Angle`] and of a turn.
pub const ONE: i32 = 1 << 20;

/// Most stops one gradient may have; a longer list makes the layer absent. Real
/// gradients have a handful, and each pixel's colour is found among them.
pub const MAX_STOPS: usize = 256;

/// A gradient image. It has no intrinsic size: it fills the tile it is painted in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gradient {
    pub shape: GradientShape,
    pub items: Vec<GradientItem>,
    pub repeating: bool,
}

/// Where the gradient line runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GradientShape {
    Linear(LinearDirection),
    Radial {
        size: RadialSize,
        x: LenPct,
        y: LenPct,
    },
    Conic {
        /// The start angle in 1/2^20 turn, clockwise from the top, in `0..ONE`.
        from: i32,
        x: LenPct,
        y: LenPct,
    },
}

/// The direction of a linear gradient.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinearDirection {
    /// A CSS angle (0 up, a quarter turn right) as its sine and cosine in 1/2^20.
    Angle { sin: i32, cos: i32 },
    /// `to right bottom` and the like: the angle depends on the box.
    Corner { right: bool, bottom: bool },
}

/// The size keyword of a radial gradient.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Extent {
    ClosestSide,
    FarthestSide,
    ClosestCorner,
    FarthestCorner,
}

/// The ending shape of a radial gradient.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RadialSize {
    Circle(Au),
    Ellipse(LenPct, LenPct),
    CircleTo(Extent),
    EllipseTo(Extent),
}

/// A colour stop or a midpoint hint. A position is along the gradient line; for a
/// conic gradient it is a pure percentage of a turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GradientItem {
    Stop { color: Rgba, at: Option<LenPct> },
    Hint(LenPct),
}

fn fixed(v: f64) -> i32 {
    // Clamped before the cast; NaN becomes 0.
    if v.is_nan() {
        return 0;
    }
    (v * f64::from(ONE)).round().clamp(-1e9, 1e9) as i32
}

fn items<T>(
    style: &ComputedValues,
    src: &[GenericGradientItem<Color, T>],
    at: impl Fn(&T) -> LenPct,
) -> Option<Vec<GradientItem>> {
    if src.len() > MAX_STOPS {
        return None;
    }
    let colour = |c: &Color| rgba(style.resolve_color(c));
    Some(
        src.iter()
            .map(|i| match i {
                GenericGradientItem::SimpleColorStop(c) => GradientItem::Stop {
                    color: colour(c),
                    at: None,
                },
                GenericGradientItem::ComplexColorStop { color, position } => GradientItem::Stop {
                    color: colour(color),
                    at: Some(at(position)),
                },
                GenericGradientItem::InterpolationHint(p) => GradientItem::Hint(at(p)),
            })
            .collect(),
    )
}

fn direction(d: &LineDirection, compat: GradientCompatMode) -> LinearDirection {
    use HorizontalPositionKeyword as H;
    use VerticalPositionKeyword as V;
    // The prefixed syntaxes name the side the line starts from, not the one it
    // runs to.
    let from = compat != GradientCompatMode::Modern;
    let sign = |positive: bool| if positive != from { ONE } else { -ONE };
    match d {
        LineDirection::Angle(a) => {
            // `-webkit-` angles run counter-clockwise from the right.
            let r = if from {
                std::f64::consts::FRAC_PI_2 - a.radians64()
            } else {
                a.radians64()
            };
            LinearDirection::Angle {
                sin: fixed(r.sin()),
                cos: fixed(r.cos()),
            }
        }
        LineDirection::Horizontal(x) => LinearDirection::Angle {
            sin: sign(*x == H::Right),
            cos: 0,
        },
        LineDirection::Vertical(y) => LinearDirection::Angle {
            sin: 0,
            cos: sign(*y == V::Top),
        },
        LineDirection::Corner(x, y) => LinearDirection::Corner {
            right: (*x == H::Right) != from,
            bottom: (*y == V::Bottom) != from,
        },
    }
}

fn extent(e: ShapeExtent) -> Extent {
    match e {
        ShapeExtent::ClosestSide | ShapeExtent::Contain => Extent::ClosestSide,
        ShapeExtent::FarthestSide => Extent::FarthestSide,
        ShapeExtent::ClosestCorner => Extent::ClosestCorner,
        ShapeExtent::FarthestCorner | ShapeExtent::Cover => Extent::FarthestCorner,
    }
}

/// Convert a computed gradient; `None` when it has more than [`MAX_STOPS`] items.
pub(crate) fn gradient_of(style: &ComputedValues, g: &StyloGradient) -> Option<Gradient> {
    let length = |lp: &LengthPercentage| len_pct(lp);
    let repeating = |f: GradientFlags| f.contains(GradientFlags::REPEATING);
    Some(match g {
        GenericGradient::Linear {
            direction: d,
            items: i,
            flags,
            compat_mode,
            ..
        } => Gradient {
            shape: GradientShape::Linear(direction(d, *compat_mode)),
            items: items(style, i, length)?,
            repeating: repeating(*flags),
        },
        GenericGradient::Radial {
            shape,
            position,
            items: i,
            flags,
            ..
        } => Gradient {
            shape: GradientShape::Radial {
                size: match shape {
                    GenericEndingShape::Circle(GenericCircle::Radius(r)) => {
                        RadialSize::Circle(Au(r.0.to_i32_au().max(0)))
                    }
                    GenericEndingShape::Circle(GenericCircle::Extent(e)) => {
                        RadialSize::CircleTo(extent(*e))
                    }
                    GenericEndingShape::Ellipse(GenericEllipse::Radii(x, y)) => {
                        RadialSize::Ellipse(len_pct(&x.0), len_pct(&y.0))
                    }
                    GenericEndingShape::Ellipse(GenericEllipse::Extent(e)) => {
                        RadialSize::EllipseTo(extent(*e))
                    }
                },
                x: len_pct(&position.horizontal),
                y: len_pct(&position.vertical),
            },
            items: items(style, i, length)?,
            repeating: repeating(*flags),
        },
        GenericGradient::Conic {
            angle,
            position,
            items: i,
            flags,
            ..
        } => Gradient {
            shape: GradientShape::Conic {
                from: fixed((f64::from(angle.degrees()) / 360.0).rem_euclid(1.0)) % ONE,
                x: len_pct(&position.horizontal),
                y: len_pct(&position.vertical),
            },
            items: items(style, i, |p| LenPct {
                abs: Au(0),
                pct: match p {
                    AngleOrPercentage::Percentage(p) => fixed(f64::from(p.0)),
                    AngleOrPercentage::Angle(a) => fixed(f64::from(a.degrees()) / 360.0),
                },
            })?,
            repeating: repeating(*flags),
        },
    })
}
