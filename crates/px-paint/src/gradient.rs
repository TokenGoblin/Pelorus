//! Gradients: from a computed gradient and a tile size to a [`GradientFill`], and
//! from a fill to pixel colours. Integer only, like the rest of the rasterizer.
//!
//! # Resolving (CSS Images 3 section 3)
//!
//! Positions along the gradient line become [`UNIT`]ths of its length, 0 where the
//! line starts and `UNIT` where it ends (for a conic gradient, of a turn). Then the
//! stop fix-up: a missing first position is 0 and a missing last one is 1; a
//! position before an earlier one is raised to it; a run without positions is
//! spaced evenly.
//!
//! A midpoint hint becomes a stop halfway between its neighbours' colours at the
//! hint's position. The specification bends the transition with a power curve
//! through that same point; two straight pieces are close and need no logarithm.
//!
//! # Colour
//!
//! Between two stops the colour is interpolated linearly in premultiplied sRGB,
//! so a fade to `transparent` does not pass through grey. A pixel is sampled at its
//! centre; coordinates are in 1/60 px, relative to the tile.

use px_css::gradient::{
    Extent, Gradient, GradientItem, GradientShape, LinearDirection, ONE, RadialSize,
};

use crate::ImageData;
use crate::display_list::{Color, GradientFill, GradientGeometry, GradientStop};

/// One gradient-line length, or one turn.
pub const UNIT: i64 = 1 << 16;

fn isqrt(v: i128) -> i64 {
    i64::try_from(u128::try_from(v).unwrap_or(0).isqrt()).unwrap_or(i64::MAX)
}

/// `a * b / c`, rounded to nearest, for `c > 0`; saturating at the ends.
fn ratio(a: i64, b: i64, c: i64) -> i64 {
    let c = i128::from(c.max(1));
    let v = (i128::from(a) * i128::from(b) + c / 2).div_euclid(c);
    i64::try_from(v).unwrap_or(if v < 0 { i64::MIN } else { i64::MAX })
}

fn len(l: px_css::image_style::LenPct, basis: i64) -> i64 {
    let basis = i32::try_from(basis).unwrap_or(i32::MAX);
    i64::from(l.resolve(px_layout::geom::Au(basis)).0)
}

fn to_i32(v: i64) -> i32 {
    i32::try_from(v).unwrap_or(if v < 0 { i32::MIN } else { i32::MAX })
}

/// `g` in a tile of `w` by `h` Au. `None` when it cannot draw anything.
pub(crate) fn resolve(g: &Gradient, w: i64, h: i64) -> Option<GradientFill> {
    if w <= 0 || h <= 0 || g.items.is_empty() {
        return None;
    }
    let (geometry, line) = match g.shape {
        GradientShape::Linear(d) => linear(d, w, h),
        GradientShape::Radial { size, x, y } => radial(size, len(x, w), len(y, h), w, h),
        GradientShape::Conic { from, x, y } => (
            GradientGeometry::Conic {
                cx: to_i32(len(x, w)),
                cy: to_i32(len(y, h)),
                from: to_i32(ratio(i64::from(from), UNIT, i64::from(ONE))),
            },
            // Conic positions are percentages of a turn.
            i64::from(ONE),
        ),
    };
    Some(GradientFill {
        geometry,
        stops: fix_up(&g.items, line),
        repeating: g.repeating,
    })
}

/// The end points of a linear gradient, and its length.
fn linear(d: LinearDirection, w: i64, h: i64) -> (GradientGeometry, i64) {
    let (sin, cos) = match d {
        LinearDirection::Angle { sin, cos } => (i64::from(sin), i64::from(cos)),
        LinearDirection::Corner { right, bottom } => {
            // The line is perpendicular to the diagonal between the two other
            // corners, so the 50% colour runs through both of them.
            let n = isqrt(i128::from(w) * i128::from(w) + i128::from(h) * i128::from(h));
            let (s, c) = (ratio(h, i64::from(ONE), n), ratio(w, i64::from(ONE), n));
            (if right { s } else { -s }, if bottom { -c } else { c })
        }
    };
    let one = i64::from(ONE);
    // |w sin| + |h cos|: the corners in the line's direction get the end colours.
    let length = ratio(w, sin.abs(), one) + ratio(h, cos.abs(), one);
    // Half the line, from the centre. Page y grows downwards, CSS angles start up.
    let (hx, hy) = (ratio(length, sin, 2 * one), ratio(length, -cos, 2 * one));
    (
        GradientGeometry::Linear {
            x0: to_i32(w / 2 - hx),
            y0: to_i32(h / 2 - hy),
            x1: to_i32(w / 2 + hx),
            y1: to_i32(h / 2 + hy),
        },
        length,
    )
}

/// The ellipse of a radial gradient, and its horizontal radius, which is the
/// length its stops are measured against.
fn radial(size: RadialSize, cx: i64, cy: i64, w: i64, h: i64) -> (GradientGeometry, i64) {
    let (dx, dy) = ((cx.abs(), (w - cx).abs()), (cy.abs(), (h - cy).abs()));
    let near = (dx.0.min(dx.1), dy.0.min(dy.1));
    let far = (dx.0.max(dx.1), dy.0.max(dy.1));
    let hypot =
        |(a, b): (i64, i64)| isqrt(i128::from(a) * i128::from(a) + i128::from(b) * i128::from(b));
    // An ellipse through a corner has the proportions of the one through the
    // matching sides, which makes it exactly sqrt(2) larger.
    let corner = |(a, b): (i64, i64)| {
        let root2 = |v: i64| isqrt(2 * i128::from(v) * i128::from(v));
        (root2(a), root2(b))
    };
    let (rx, ry) = match size {
        RadialSize::Circle(r) => (i64::from(r.0), i64::from(r.0)),
        RadialSize::Ellipse(x, y) => (len(x, w).max(0), len(y, h).max(0)),
        RadialSize::CircleTo(e) => {
            let r = match e {
                Extent::ClosestSide => near.0.min(near.1),
                Extent::FarthestSide => far.0.max(far.1),
                Extent::ClosestCorner => hypot(near),
                Extent::FarthestCorner => hypot(far),
            };
            (r, r)
        }
        RadialSize::EllipseTo(e) => match e {
            Extent::ClosestSide => near,
            Extent::FarthestSide => far,
            Extent::ClosestCorner => corner(near),
            Extent::FarthestCorner => corner(far),
        },
    };
    (
        GradientGeometry::Radial {
            cx: to_i32(cx),
            cy: to_i32(cy),
            // A zero radius is "as if it were arbitrarily small": all last colour.
            rx: to_i32(rx).max(1),
            ry: to_i32(ry).max(1),
        },
        rx,
    )
}

fn halfway(a: Color, b: Color) -> Color {
    lerp(a, b, 1, 2)
}

/// Resolve stop positions against a line of length `line` and apply the fix-up.
fn fix_up(items: &[GradientItem], line: i64) -> Vec<GradientStop> {
    // (position, colour); a hint has no colour yet.
    let mut v: Vec<(Option<i64>, Option<Color>)> = items
        .iter()
        .map(|i| match *i {
            GradientItem::Stop {
                color: [r, g, b, a],
                at,
            } => (
                at.map(|p| ratio(len(p, line), UNIT, line)),
                Some(Color { r, g, b, a }),
            ),
            GradientItem::Hint(p) => (Some(ratio(len(p, line), UNIT, line)), None),
        })
        .collect();
    let last = v.len().saturating_sub(1);
    if let Some(s) = v.first_mut() {
        s.0 = s.0.or(Some(0));
    }
    if let Some(s) = v.get_mut(last) {
        s.0 = s.0.or(Some(UNIT));
    }
    let mut floor = i64::MIN;
    for p in v.iter_mut().filter_map(|s| s.0.as_mut()) {
        *p = (*p).max(floor);
        floor = *p;
    }
    // Space each run without positions evenly between its neighbours.
    let mut i = 1;
    while i < v.len() {
        if v[i].0.is_some() {
            i += 1;
            continue;
        }
        let end = (i..v.len()).find(|j| v[*j].0.is_some()).unwrap_or(last);
        let (a, b) = (v[i - 1].0.unwrap_or(0), v[end].0.unwrap_or(UNIT));
        let n = (end - i + 1) as i64;
        for (k, s) in v[i..end].iter_mut().enumerate() {
            s.0 = Some(a + ratio(b - a, k as i64 + 1, n));
        }
        i = end + 1;
    }
    let at = |p: Option<i64>| to_i32(p.unwrap_or(0));
    let mut out = Vec::with_capacity(v.len());
    for i in 0..v.len() {
        let color = v[i].1.or_else(|| {
            let before = v[..i].iter().rev().find_map(|s| s.1)?;
            let after = v[i + 1..].iter().find_map(|s| s.1)?;
            Some(halfway(before, after))
        });
        if let Some(color) = color {
            out.push(GradientStop {
                at: at(v[i].0),
                color,
            });
        }
    }
    out
}

/// `a` to `b` at `num / den`, in premultiplied colour.
fn lerp(a: Color, b: Color, num: i64, den: i64) -> Color {
    if a == b || num <= 0 {
        return a;
    }
    if num >= den {
        return b;
    }
    let (wa, wb) = (i64::from(a.a) * (den - num), i64::from(b.a) * num);
    let sum = wa + wb;
    if sum == 0 {
        return Color::TRANSPARENT;
    }
    let ch = |x: u8, y: u8| ((i64::from(x) * wa + i64::from(y) * wb + sum / 2) / sum) as u8;
    Color {
        r: ch(a.r, b.r),
        g: ch(a.g, b.g),
        b: ch(a.b, b.b),
        a: ((sum + den / 2) / den) as u8,
    }
}

/// The angle of `(x, y)` from the top, clockwise, in 1/[`UNIT`] turn: 16 CORDIC
/// steps, good to about 1/60000 of a turn.
pub(crate) fn turn(x: i64, y: i64) -> i64 {
    /// `atan(2^-i)` in 1/2^24 turn.
    const ATAN: [i64; 16] = [
        2_097_152, 1_238_021, 654_136, 332_050, 166_669, 83_416, 41_718, 20_860, 10_430, 5_215,
        2_608, 1_304, 652, 326, 163, 81,
    ];
    if x == 0 && y == 0 {
        return 0;
    }
    // Clockwise from the top: `u` points up, `v` right.
    let (mut u, mut v) = (-y, x);
    let mut angle = 0i64;
    if u < 0 {
        (u, v) = (-u, -v);
        angle = 1 << 23;
    }
    // Headroom for the shifts; coordinates are below 2^40.
    (u, v) = (u << 16, v << 16);
    for (i, a) in ATAN.iter().enumerate() {
        let (du, dv) = (v >> i, u >> i);
        if v > 0 {
            (u, v, angle) = (u + du, v - dv, angle + a);
        } else {
            (u, v, angle) = (u - du, v + dv, angle - a);
        }
    }
    ((angle.rem_euclid(1 << 24) + (1 << 7)) >> 8) % UNIT
}

impl GradientFill {
    /// As a picture, this many pixels wide and high.
    pub(crate) fn drawn(&self, w: i64, h: i64) -> ImageData {
        let (across, down) = (
            usize::try_from(w).unwrap_or(0),
            usize::try_from(h).unwrap_or(0),
        );
        let mut rgba = vec![0; across * down * 4];
        for (y, row) in rgba.chunks_exact_mut((across * 4).max(1)).enumerate() {
            self.row(30, y as i64 * 60 + 30, across, |x, c| {
                if let Some(px) = row.get_mut(x * 4..x * 4 + 4) {
                    px.copy_from_slice(&[c.r, c.g, c.b, c.a]);
                }
            });
        }
        let size = (across as u32, down as u32);
        ImageData {
            width: size.0,
            height: size.1,
            natural: size,
            rgba,
        }
    }

    /// The colours of `n` pixels of one row: the first pixel's centre is at `(x, y)`
    /// Au from the tile's corner and the next ones follow 60 Au apart.
    pub(crate) fn row(&self, x: i64, y: i64, n: usize, put: impl FnMut(usize, Color)) {
        let mut seg = 0;
        self.along(x, y, n, |t| self.at(t, &mut seg), put);
    }

    /// The same, for more than a few rows: `pixels` is how many are going to be asked for.
    pub(crate) fn many(&self, pixels: i64) -> Many<'_> {
        let ends = (self.stops.first(), self.stops.last());
        let (from, to) = match ends {
            (Some(a), Some(b)) => (i64::from(a.at), i64::from(b.at)),
            _ => (0, 0),
        };
        let mut seg = 0;
        // Every colour there is, where that is less work than each pixel's.
        let known = (0 < to - from && to - from <= pixels / 2 && to - from <= 4 * UNIT)
            .then(|| (from..to).map(|t| self.at(t, &mut seg)).collect());
        Many {
            fill: self,
            from,
            known: known.unwrap_or_default(),
            solid: self.stops.iter().all(|s| s.color.a == 255),
        }
    }

    fn along(
        &self,
        x: i64,
        y: i64,
        n: usize,
        mut at: impl FnMut(i64) -> Color,
        mut put: impl FnMut(usize, Color),
    ) {
        match self.geometry {
            GradientGeometry::Linear { x0, y0, x1, y1 } => {
                let (x0, y0) = (i64::from(x0), i64::from(y0));
                let (dx, dy) = (i64::from(x1) - x0, i64::from(y1) - y0);
                let l2 = i128::from(dx) * i128::from(dx) + i128::from(dy) * i128::from(dy);
                if l2 == 0 {
                    return;
                }
                // Along a row the position is linear: a start and a step with 32
                // more fraction bits than the result, so a canvas-wide row drifts
                // by far less than one unit.
                let dot = i128::from(x - x0) * i128::from(dx) + i128::from(y - y0) * i128::from(dy);
                let fine = |v: i128| (v << 48).div_euclid(l2);
                let (start, step) = (fine(dot), fine(60 * i128::from(dx)));
                if step == 0 {
                    let c = at(to_i64(start >> 32));
                    (0..n).for_each(|i| put(i, c));
                    return;
                }
                let end = start + step * n as i128;
                if let (Ok(mut t), Ok(step), Ok(_)) = (
                    i64::try_from(start),
                    i64::try_from(step),
                    i64::try_from(end),
                ) {
                    for i in 0..n {
                        put(i, at(t >> 32));
                        t += step;
                    }
                    return;
                }
                for i in 0..n {
                    let t = (start + step * i as i128) >> 32;
                    put(i, at(to_i64(t)));
                }
            }
            GradientGeometry::Radial { cx, cy, rx, ry } => {
                let square = |v: i64, r: i32| {
                    let q = ratio(v, UNIT, i64::from(r)).clamp(-(1 << 30), 1 << 30);
                    (q * q) as u64
                };
                let vy = square(y - i64::from(cy), ry);
                for i in 0..n {
                    let vx = square(x + 60 * i as i64 - i64::from(cx), rx);
                    put(i, at((vx + vy).isqrt() as i64));
                }
            }
            GradientGeometry::Conic { cx, cy, from } => {
                for i in 0..n {
                    let t = turn(x + 60 * i as i64 - i64::from(cx), y - i64::from(cy));
                    put(i, at((t - i64::from(from)).rem_euclid(UNIT)));
                }
            }
        }
    }

    /// The colour at position `t`. `seg` remembers the last segment: neighbouring
    /// pixels are nearly always in the same one.
    fn at(&self, mut t: i64, seg: &mut usize) -> Color {
        let (Some(first), Some(last)) = (self.stops.first(), self.stops.last()) else {
            return Color::TRANSPARENT;
        };
        let (lo, hi) = (i64::from(first.at), i64::from(last.at));
        if self.repeating {
            if hi == lo {
                return last.color;
            }
            t = lo + (t - lo).rem_euclid(hi - lo);
        }
        if t < lo {
            return first.color;
        }
        if t >= hi {
            return last.color;
        }
        // The segment whose start is at or before `t` and whose end is after it.
        let holds = |i: usize| {
            matches!(self.stops.get(i..i + 2), Some([a, b])
                if i64::from(a.at) <= t && t < i64::from(b.at))
        };
        if !holds(*seg) {
            *seg = self
                .stops
                .partition_point(|s| i64::from(s.at) <= t)
                .saturating_sub(1);
        }
        match self.stops.get(*seg..*seg + 2) {
            Some([a, b]) => lerp(
                a.color,
                b.color,
                t - i64::from(a.at),
                i64::from(b.at) - i64::from(a.at),
            ),
            _ => last.color,
        }
    }
}

/// A gradient that is asked for many pixels.
pub(crate) struct Many<'a> {
    fill: &'a GradientFill,
    /// Which position the first of the colours is at.
    from: i64,
    /// The colour at every position from the first stop to the last, if it was worth it.
    known: Vec<Color>,
    /// Whether nothing is seen through any of it.
    pub(crate) solid: bool,
}

impl Many<'_> {
    /// As [`GradientFill::row`].
    pub(crate) fn row(&self, x: i64, y: i64, n: usize, put: impl FnMut(usize, Color)) {
        let long = self.known.len() as i64;
        if long == 0 {
            return self.fill.row(x, y, n, put);
        }
        let stops = &self.fill.stops;
        let [first, last] =
            [stops.first(), stops.last()].map(|s| s.map_or(Color::TRANSPARENT, |s| s.color));
        let at = |t: i64| {
            let mut t = t - self.from;
            if self.fill.repeating {
                t = t.rem_euclid(long);
            }
            if t < 0 {
                return first;
            }
            self.known.get(t as usize).copied().unwrap_or(last)
        };
        self.fill.along(x, y, n, at, put);
    }
}

fn to_i64(v: i128) -> i64 {
    i64::try_from(v).unwrap_or(if v < 0 { i64::MIN / 4 } else { i64::MAX / 4 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use px_css::image_style::LenPct;

    const RED: [u8; 4] = [255, 0, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];
    const CLEAR: [u8; 4] = [0, 0, 0, 0];

    fn stop(color: [u8; 4]) -> GradientItem {
        GradientItem::Stop { color, at: None }
    }
    fn pct(p: i32) -> LenPct {
        LenPct {
            abs: px_layout::geom::Au(0),
            pct: ONE / 100 * p,
        }
    }
    fn stop_at(color: [u8; 4], p: i32) -> GradientItem {
        GradientItem::Stop {
            color,
            at: Some(pct(p)),
        }
    }
    fn down(items: Vec<GradientItem>) -> Gradient {
        Gradient {
            shape: GradientShape::Linear(LinearDirection::Angle { sin: 0, cos: -ONE }),
            items,
            repeating: false,
        }
    }
    fn px(f: &GradientFill, x: i64, y: i64) -> [u8; 4] {
        let mut out = [0; 4];
        // One that has every colour at hand says the same.
        let mut same = None;
        let many = f.many(1 << 20);
        let some = f
            .stops
            .first()
            .zip(f.stops.last())
            .is_some_and(|(a, b)| a.at < b.at);
        assert_eq!(some, !many.known.is_empty());
        many.row(x * 60 + 30, y * 60 + 30, 1, |_, c| same = Some(c));
        f.row(x * 60 + 30, y * 60 + 30, 1, |_, c| {
            assert_eq!(same, Some(c));
            out = [c.r, c.g, c.b, c.a]
        });
        out
    }

    #[test]
    fn a_vertical_gradient_runs_down_the_tile() {
        let f = resolve(&down(vec![stop(RED), stop(BLUE)]), 600, 6000).unwrap();
        assert_eq!(px(&f, 5, 0), [254, 0, 1, 255]);
        assert_eq!(px(&f, 0, 49), px(&f, 9, 49));
        let mid = px(&f, 5, 50);
        assert!(
            (126..=128).contains(&mid[0]) && (127..=129).contains(&mid[2]),
            "{mid:?}"
        );
        assert_eq!(px(&f, 5, 99), [1, 0, 254, 255]);
        // Outside the line the end colours continue.
        assert_eq!(px(&f, 5, -20), RED);
        assert_eq!(px(&f, 5, 200), BLUE);
    }

    #[test]
    fn missing_positions_are_spaced_and_backward_ones_raised() {
        let at = |items: Vec<GradientItem>| {
            fix_up(&items, 6000)
                .iter()
                .map(|s| s.at)
                .collect::<Vec<_>>()
        };
        let u = UNIT as i32;
        assert_eq!(at(vec![stop(RED); 5]), [0, u / 4, u / 2, u / 4 * 3, u]);
        let p = at(vec![stop_at(RED, 60), stop_at(BLUE, 20), stop(RED)]);
        assert_eq!(p[0], p[1]);
        assert_eq!(p[2], u);
        assert_eq!(at(vec![stop(RED)]), [0]);
    }

    #[test]
    fn a_hard_stop_is_hard_and_a_hint_moves_the_middle() {
        let f = resolve(&down(vec![stop_at(RED, 50), stop_at(BLUE, 50)]), 600, 6000).unwrap();
        assert_eq!(px(&f, 0, 49), RED);
        assert_eq!(px(&f, 0, 50), BLUE);
        let f = resolve(
            &down(vec![stop(RED), GradientItem::Hint(pct(20)), stop(BLUE)]),
            600,
            6000,
        )
        .unwrap();
        let at20 = px(&f, 0, 20);
        assert!((124..=130).contains(&at20[0]), "{at20:?}");
    }

    #[test]
    fn a_fade_to_transparent_keeps_its_colour() {
        let f = resolve(&down(vec![stop(RED), stop(CLEAR)]), 600, 6000).unwrap();
        let mid = px(&f, 0, 50);
        assert_eq!((mid[0], mid[1], mid[2]), (255, 0, 0), "not darkened");
        assert!((125..=129).contains(&mid[3]));
    }

    #[test]
    fn a_corner_gradient_has_its_middle_on_the_other_diagonal() {
        let g = Gradient {
            shape: GradientShape::Linear(LinearDirection::Corner {
                right: true,
                bottom: true,
            }),
            items: vec![stop(RED), stop(BLUE)],
            repeating: false,
        };
        // 200 x 50 px: the other corners are bottom-left and top-right.
        let f = resolve(&g, 12_000, 3_000).unwrap();
        for (x, y) in [(0, 49), (199, 0)] {
            let c = px(&f, x, y);
            assert!(c[0].abs_diff(c[2]) < 8, "{x},{y}: {c:?}");
        }
        assert!(px(&f, 0, 0)[0] > 250 && px(&f, 199, 49)[2] > 250);
    }

    #[test]
    fn radial_sizes() {
        let g = |size| Gradient {
            shape: GradientShape::Radial {
                size,
                x: pct(50),
                y: pct(50),
            },
            items: vec![stop(RED), stop(BLUE)],
            repeating: false,
        };
        // 100 x 60 px. Closest side: a circle of radius 30.
        let f = resolve(&g(RadialSize::CircleTo(Extent::ClosestSide)), 6000, 3600).unwrap();
        assert!(px(&f, 50, 30)[0] > 245);
        assert_eq!(px(&f, 85, 30), BLUE);
        // Farthest corner: the corner itself is the last colour.
        let f = resolve(
            &g(RadialSize::EllipseTo(Extent::FarthestCorner)),
            6000,
            3600,
        )
        .unwrap();
        let c = px(&f, 0, 0);
        assert!(c[2] > 245, "{c:?}");
        // The ellipse is as wide in x as in y, relative to the box.
        let (a, b) = (px(&f, 75, 30), px(&f, 50, 45));
        assert!(a[0].abs_diff(b[0]) < 6, "{a:?} {b:?}");
        // A zero-size circle is all last colour.
        let f = resolve(&g(RadialSize::Circle(px_layout::geom::Au(0))), 6000, 3600).unwrap();
        assert_eq!(px(&f, 10, 10), BLUE);
    }

    #[test]
    fn turns_go_clockwise_from_the_top() {
        for (x, y, want) in [
            (0, -100, 0),
            (100, -100, UNIT / 8),
            (100, 0, UNIT / 4),
            (0, 100, UNIT / 2),
            (-100, 0, UNIT * 3 / 4),
            (-100, -100, UNIT * 7 / 8),
        ] {
            let t = turn(x, y);
            let off = (t - want).rem_euclid(UNIT).min((want - t).rem_euclid(UNIT));
            assert!(off <= 2, "({x}, {y}): {t}, want {want}");
        }
    }

    #[test]
    fn repeating_wraps_and_a_zero_period_is_the_last_colour() {
        let mut g = down(vec![stop_at(RED, 0), stop_at(BLUE, 10)]);
        g.repeating = true;
        let f = resolve(&g, 600, 6000).unwrap();
        for y in 0..10 {
            assert_eq!(px(&f, 0, y), px(&f, 0, y + 30));
        }
        let mut z = down(vec![stop_at(RED, 10), stop_at(BLUE, 10)]);
        z.repeating = true;
        assert_eq!(px(&resolve(&z, 600, 6000).unwrap(), 0, 3), BLUE);
    }

    #[test]
    fn extreme_geometry_neither_panics_nor_overflows() {
        let big = i64::from(i32::MAX);
        let huge = LenPct {
            abs: px_layout::geom::Au(i32::MAX),
            pct: i32::MIN,
        };
        let items = vec![
            GradientItem::Stop {
                color: RED,
                at: Some(huge),
            },
            GradientItem::Hint(huge),
            stop(BLUE),
        ];
        let shapes = [
            GradientShape::Linear(LinearDirection::Angle { sin: ONE, cos: 1 }),
            GradientShape::Linear(LinearDirection::Corner {
                right: false,
                bottom: true,
            }),
            GradientShape::Radial {
                size: RadialSize::EllipseTo(Extent::FarthestCorner),
                x: huge,
                y: huge,
            },
            GradientShape::Radial {
                size: RadialSize::Ellipse(huge, huge),
                x: pct(0),
                y: pct(0),
            },
            GradientShape::Conic {
                from: ONE - 1,
                x: huge,
                y: huge,
            },
        ];
        for shape in shapes {
            for (w, h) in [(1, 1), (big, big), (big, 1), (1, big)] {
                for repeating in [false, true] {
                    let g = Gradient {
                        shape,
                        items: items.clone(),
                        repeating,
                    };
                    if let Some(f) = resolve(&g, w, h) {
                        for y in [-big, 0, big] {
                            f.row(-big, y, 3, |_, _| {});
                            f.row(big, y, 3, |_, _| {});
                        }
                    }
                }
            }
        }
    }
}
