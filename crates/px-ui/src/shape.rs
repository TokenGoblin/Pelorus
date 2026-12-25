//! Anti-aliased shapes drawn with nothing but `FillRect`.
//!
//! The software rasterizer has no curves and no anti-aliasing (ADR 033 (f)), and
//! it must stay integer-only so one baseline serves both OSes. The chrome's
//! squircles, circles and strokes therefore reduce to coverage: each pixel is
//! sampled 4 x 4 times on a fixed grid, the hit count becomes an alpha, and equal
//! runs of pixels are merged (across rows too) into translucent `FillRect`s. The
//! display list that comes out is plain, hashable and rasterizes identically
//! everywhere.
//!
//! Determinism: sample positions and all shape geometry are integers in 1/8 px.
//! The one non-integer test, the superellipse, uses `+ - * /` and `sqrt` on `f64`
//! only. Those are correctly rounded IEEE 754 operations, so the result is the
//! same on every platform (this is why the exponent is 37/8 = 4.625, "about 4.6"
//! per `ui-direction.md`, and not 4.6: `u^4.625 = u^4 * (u^5)^(1/8)` and the
//! eighth root is three square roots, where `powf` would be libm-dependent).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use px_brand::palette::Rgb;
use px_layout::geom::px;
use px_paint::{Color, DisplayList, Item, Rect as PaintRect};

use crate::geom::Rect;

/// Fixed-point scale: sample and shape coordinates are in 1/8 pixel.
pub const SUB: i32 = 8;

/// Corner exponent as a fraction of eight: 37/8 = 4.625.
const EXP_EIGHTHS: u32 = 37;

/// Which shape one is, for those that are drawn again and again.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Known {
    Squircle(Squircle),
    Stroke(Stroke),
    Circle(Circle),
    Path(Path),
}

/// A region of the plane that can be asked "is this sample inside".
pub trait Shape {
    /// Which it is, for [`fill`] to remember what it made of it.
    fn known(&self) -> Option<Known> {
        None
    }
    /// Pixel bounds; everything outside has zero coverage.
    fn bounds(&self) -> Rect;
    /// A pixel's coverage when it can be known without sampling.
    fn hint(&self, px: i32, py: i32) -> Option<u8>;
    /// Is the sample point (1/8 px units) inside?
    fn inside(&self, sx: i32, sy: i32) -> bool;
    /// A run `[x0, x1)` of pixels in row `y` that all have the same coverage,
    /// when that is cheap to say: lets `fill` skip the middle of big shapes.
    /// It must agree with `hint`/`inside`; the default knows nothing.
    fn flat_span(&self, _y: i32) -> Option<(i32, i32, u8)> {
        None
    }
}

/// `u^(37/8)` for `u` in `0..=1`, using only correctly rounded operations.
fn pow_squircle(u: f64) -> f64 {
    debug_assert_eq!(EXP_EIGHTHS, 37);
    let u2 = u * u;
    let u4 = u2 * u2;
    // 37/8 = 4 + 5/8, and u^(5/8) = ((u^5)^(1/2))^(1/2))^(1/2).
    let u5 = u4 * u;
    u4 * u5.sqrt().sqrt().sqrt()
}

/// Is `(dx, dy)`, a distance from the corner's centre, inside the superellipse
/// of "radius" `r`? All in 1/8 px.
fn corner_inside(dx: i32, dy: i32, r: i32) -> bool {
    if dx <= 0 || dy <= 0 {
        return true;
    }
    if dx >= r || dy >= r {
        // On or past the straight edge of the corner box: only the axis itself
        // is inside, and a sample is never exactly on it.
        return false;
    }
    let u = f64::from(dx) / f64::from(r);
    let v = f64::from(dy) / f64::from(r);
    pow_squircle(u) + pow_squircle(v) <= 1.0
}

/// A rectangle with squircle corners, radii `[top-left, top-right,
/// bottom-right, bottom-left]` in whole pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Squircle {
    pub rect: Rect,
    pub radii: [i32; 4],
}

impl Squircle {
    /// All four corners the same. The radius is capped at half the shorter side.
    pub fn new(rect: Rect, radius: i32) -> Squircle {
        Squircle::with_radii(rect, [radius; 4])
    }

    pub fn with_radii(rect: Rect, radii: [i32; 4]) -> Squircle {
        let cap = (rect.w.min(rect.h) / 2).max(0);
        Squircle {
            rect,
            radii: radii.map(|r| r.clamp(0, cap)),
        }
    }

    /// The inside edge of a `width` px border: the rect inset, radii reduced.
    fn inset(&self, width: i32) -> Squircle {
        Squircle::with_radii(
            self.rect.inset(width),
            self.radii.map(|r| (r - width).max(0)),
        )
    }

    /// A ring `width` px thick along the inside of this shape's edge.
    pub fn stroke(self, width: i32) -> Stroke {
        Stroke {
            outer: self,
            inner: self.inset(width),
        }
    }

    /// Corner boxes in 1/8 px: `(x0, y0, x1, y1, centre_x, centre_y, r, corner)`.
    fn zones(&self) -> [(i32, i32, i32, i32, i32, i32, i32); 4] {
        let (x0, y0) = (self.rect.x * SUB, self.rect.y * SUB);
        let (x1, y1) = (self.rect.right() * SUB, self.rect.bottom() * SUB);
        let r = self.radii.map(|r| r * SUB);
        [
            (x0, y0, x0 + r[0], y0 + r[0], x0 + r[0], y0 + r[0], r[0]),
            (x1 - r[1], y0, x1, y0 + r[1], x1 - r[1], y0 + r[1], r[1]),
            (x1 - r[2], y1 - r[2], x1, y1, x1 - r[2], y1 - r[2], r[2]),
            (x0, y1 - r[3], x0 + r[3], y1, x0 + r[3], y1 - r[3], r[3]),
        ]
    }
}

impl Shape for Squircle {
    fn known(&self) -> Option<Known> {
        Some(Known::Squircle(*self))
    }
    fn bounds(&self) -> Rect {
        self.rect
    }

    fn hint(&self, px: i32, py: i32) -> Option<u8> {
        if !self.rect.contains(crate::geom::Point { x: px, y: py }) {
            return Some(0);
        }
        let (bx0, by0) = (px * SUB, py * SUB);
        let (bx1, by1) = (bx0 + SUB, by0 + SUB);
        let mut hit = None;
        for (zx0, zy0, zx1, zy1, cx, cy, r) in self.zones() {
            if zx1 > zx0 && bx0 < zx1 && bx1 > zx0 && by0 < zy1 && by1 > zy0 {
                if hit.is_some() {
                    return None;
                }
                hit = Some((zx0, zy0, zx1, zy1, cx, cy, r));
            }
        }
        let Some((zx0, zy0, zx1, zy1, cx, cy, r)) = hit else {
            return Some(255);
        };
        // The corner is convex and contains its box's inner edges, so a pixel
        // is wholly in when its far corner is, and (if it lies wholly within the
        // corner box) wholly out when its near corner is out.
        let (lx0, lx1) = (bx0.max(zx0), bx1.min(zx1));
        let (ly0, ly1) = (by0.max(zy0), by1.min(zy1));
        let dx = [(lx0 - cx).abs(), (lx1 - cx).abs()];
        let dy = [(ly0 - cy).abs(), (ly1 - cy).abs()];
        if corner_inside(dx[0].max(dx[1]), dy[0].max(dy[1]), r) {
            return Some(255);
        }
        let within = bx0 >= zx0 && bx1 <= zx1 && by0 >= zy0 && by1 <= zy1;
        if within && !corner_inside(dx[0].min(dx[1]), dy[0].min(dy[1]), r) {
            return Some(0);
        }
        None
    }

    fn flat_span(&self, y: i32) -> Option<(i32, i32, u8)> {
        if y < self.rect.y || y >= self.rect.bottom() {
            return None;
        }
        let (by0, by1) = (y * SUB, y * SUB + SUB);
        let (mut x0, mut x1) = (self.rect.x, self.rect.right());
        for (i, (zx0, zy0, zx1, zy1, ..)) in self.zones().into_iter().enumerate() {
            if zx1 > zx0 && by0 < zy1 && by1 > zy0 {
                // Corners 0 and 3 are on the left, 1 and 2 on the right.
                if i == 0 || i == 3 {
                    x0 = x0.max((zx1 + SUB - 1).div_euclid(SUB));
                } else {
                    x1 = x1.min(zx0.div_euclid(SUB));
                }
            }
        }
        (x1 > x0).then_some((x0, x1, 255))
    }

    fn inside(&self, sx: i32, sy: i32) -> bool {
        let (x0, y0) = (self.rect.x * SUB, self.rect.y * SUB);
        let (x1, y1) = (self.rect.right() * SUB, self.rect.bottom() * SUB);
        if sx < x0 || sx >= x1 || sy < y0 || sy >= y1 {
            return false;
        }
        for (zx0, zy0, zx1, zy1, cx, cy, r) in self.zones() {
            if r > 0 && sx >= zx0 && sx < zx1 && sy >= zy0 && sy < zy1 {
                return corner_inside((sx - cx).abs(), (sy - cy).abs(), r);
            }
        }
        true
    }
}

/// A squircle border: outer shape minus inner shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Stroke {
    outer: Squircle,
    inner: Squircle,
}

impl Shape for Stroke {
    fn known(&self) -> Option<Known> {
        Some(Known::Stroke(*self))
    }
    fn bounds(&self) -> Rect {
        self.outer.rect
    }

    fn hint(&self, px: i32, py: i32) -> Option<u8> {
        if self.outer.hint(px, py) == Some(0) || self.inner.hint(px, py) == Some(255) {
            return Some(0);
        }
        None
    }

    fn flat_span(&self, y: i32) -> Option<(i32, i32, u8)> {
        self.inner.flat_span(y).map(|(a, b, _)| (a, b, 0))
    }

    fn inside(&self, sx: i32, sy: i32) -> bool {
        self.outer.inside(sx, sy) && !self.inner.inside(sx, sy)
    }
}

/// A disc, or a ring when `hole > 0`. Centre and radii in 1/8 px.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Circle {
    pub cx: i32,
    pub cy: i32,
    pub r: i32,
    pub hole: i32,
}

impl Circle {
    /// A disc centred at pixel coordinates (may be fractional: `x8` is x * 8).
    pub fn disc(cx8: i32, cy8: i32, r8: i32) -> Circle {
        Circle {
            cx: cx8,
            cy: cy8,
            r: r8,
            hole: 0,
        }
    }

    pub fn ring(cx8: i32, cy8: i32, r8: i32, thickness8: i32) -> Circle {
        Circle {
            cx: cx8,
            cy: cy8,
            r: r8,
            hole: (r8 - thickness8).max(0),
        }
    }
}

impl Shape for Circle {
    fn known(&self) -> Option<Known> {
        Some(Known::Circle(*self))
    }
    fn bounds(&self) -> Rect {
        let x0 = (self.cx - self.r).div_euclid(SUB);
        let y0 = (self.cy - self.r).div_euclid(SUB);
        let x1 = (self.cx + self.r + SUB - 1).div_euclid(SUB);
        let y1 = (self.cy + self.r + SUB - 1).div_euclid(SUB);
        Rect::new(x0, y0, x1 - x0, y1 - y0)
    }

    fn hint(&self, _px: i32, _py: i32) -> Option<u8> {
        None
    }

    fn inside(&self, sx: i32, sy: i32) -> bool {
        let dx = i64::from(sx - self.cx);
        let dy = i64::from(sy - self.cy);
        let d2 = dx * dx + dy * dy;
        d2 <= i64::from(self.r) * i64::from(self.r)
            && d2 >= i64::from(self.hole) * i64::from(self.hole)
    }
}

/// A thick polyline with round caps and joins: the union of capsules. Points in
/// 1/8 px, `half_width` likewise.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Path {
    segments: Vec<((i32, i32), (i32, i32))>,
    half_width: i32,
}

impl Path {
    pub fn polyline(points: &[(i32, i32)], half_width8: i32) -> Path {
        Path {
            segments: points.windows(2).map(|w| (w[0], w[1])).collect(),
            half_width: half_width8,
        }
    }
}

/// Squared distance from `p` to the segment `a..b` is at most `hw2`.
fn near_segment(p: (i32, i32), a: (i32, i32), b: (i32, i32), hw2: i64) -> bool {
    let (px, py) = (i64::from(p.0), i64::from(p.1));
    let (ax, ay) = (i64::from(a.0), i64::from(a.1));
    let (bx, by) = (i64::from(b.0), i64::from(b.1));
    let (vx, vy) = (bx - ax, by - ay);
    let (wx, wy) = (px - ax, py - ay);
    let len2 = vx * vx + vy * vy;
    let dot = wx * vx + wy * vy;
    if len2 == 0 || dot <= 0 {
        return wx * wx + wy * wy <= hw2;
    }
    if dot >= len2 {
        let (ux, uy) = (px - bx, py - by);
        return ux * ux + uy * uy <= hw2;
    }
    let cross = wx * vy - wy * vx;
    // |cross| / len <= hw  <=>  cross^2 <= hw^2 * len^2
    i128::from(cross) * i128::from(cross) <= i128::from(hw2) * i128::from(len2)
}

impl Shape for Path {
    fn known(&self) -> Option<Known> {
        Some(Known::Path(self.clone()))
    }
    fn bounds(&self) -> Rect {
        let mut it = self.segments.iter().flat_map(|(a, b)| [*a, *b]);
        let Some(first) = it.next() else {
            return Rect::default();
        };
        let (mut x0, mut y0, mut x1, mut y1) = (first.0, first.1, first.0, first.1);
        for (x, y) in it {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        let hw = self.half_width;
        let px0 = (x0 - hw).div_euclid(SUB);
        let py0 = (y0 - hw).div_euclid(SUB);
        let px1 = (x1 + hw + SUB - 1).div_euclid(SUB);
        let py1 = (y1 + hw + SUB - 1).div_euclid(SUB);
        Rect::new(px0, py0, px1 - px0, py1 - py0)
    }

    fn hint(&self, _px: i32, _py: i32) -> Option<u8> {
        None
    }

    fn inside(&self, sx: i32, sy: i32) -> bool {
        let hw2 = i64::from(self.half_width) * i64::from(self.half_width);
        self.segments
            .iter()
            .any(|(a, b)| near_segment((sx, sy), *a, *b, hw2))
    }
}

/// 4 x 4 coverage of one pixel, 0..=255. Public so the window layer
/// (px-display) shapes OS windows with exactly the chrome's squircle arithmetic.
pub fn coverage(shape: &dyn Shape, px: i32, py: i32) -> u8 {
    if let Some(a) = shape.hint(px, py) {
        return a;
    }
    let mut hits = 0u32;
    for j in 0..4 {
        for i in 0..4 {
            if shape.inside(px * SUB + 2 * i + 1, py * SUB + 2 * j + 1) {
                hits += 1;
            }
        }
    }
    ((hits * 255 + 8) / 16) as u8
}

/// A merged run of equal-alpha pixels, still open for vertical growth.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Run {
    x0: i32,
    x1: i32,
    alpha: u8,
    y0: i32,
}

fn emit(list: &mut DisplayList, run: Run, y1: i32, color: Color) {
    let a = (u32::from(run.alpha) * u32::from(color.a) + 127) / 255;
    if a == 0 {
        return;
    }
    list.push(Item::FillRect {
        rect: PaintRect {
            x: px(run.x0),
            y: px(run.y0),
            width: px(run.x1 - run.x0),
            height: px(y1 - run.y0),
        },
        color: Color {
            a: a as u8,
            ..color
        },
    });
}

/// What [`fill`] made of shapes in a color.
type Made = HashMap<(Known, [u8; 4]), Rc<[Item]>>;

/// Most shapes that [`fill`] remembers.
const MOST_KNOWN: usize = 600;

thread_local! {
    /// What was made of a shape in a colour. The window is painted anew with every picture of a
    /// page that is scrolled, and mostly it is as it was.
    static MADE: RefCell<Made> = RefCell::default();
}

/// Fill `shape` with `color`, anti-aliased, appended to `list`.
pub fn fill(list: &mut DisplayList, shape: &dyn Shape, color: Color) {
    let Some(known) = shape.known() else {
        return fill_anew(list, shape, color);
    };
    let key = (known, [color.r, color.g, color.b, color.a]);
    let items = MADE.with_borrow(|m| m.get(&key).cloned());
    let items = items.unwrap_or_else(|| {
        let mut new = DisplayList::new();
        fill_anew(&mut new, shape, color);
        let items: Rc<[Item]> = new.items.into();
        MADE.with_borrow_mut(|m| {
            if m.len() >= MOST_KNOWN {
                m.clear();
            }
            m.insert(key, Rc::clone(&items));
        });
        items
    });
    list.items.extend_from_slice(&items);
}

fn fill_anew(list: &mut DisplayList, shape: &dyn Shape, color: Color) {
    let b = shape.bounds();
    if b.is_empty() || color.a == 0 {
        return;
    }
    let mut prev: Vec<Run> = Vec::new();
    for y in b.y..b.bottom() {
        let mut cur: Vec<Run> = Vec::new();
        let mut x = b.x;
        let span = shape.flat_span(y);
        // Coverage at `x`, and the first pixel after the run it belongs to.
        let probe = |x: i32| match span {
            Some((sa, sb, v)) if x >= sa && x < sb => (v, sb.min(b.right())),
            _ => (coverage(shape, x, y), x + 1),
        };
        while x < b.right() {
            let (a, end) = probe(x);
            let start = x;
            x = end;
            while x < b.right() {
                let (a2, e2) = probe(x);
                if a2 != a {
                    break;
                }
                x = e2;
            }
            if a > 0 {
                let carried = prev
                    .iter()
                    .find(|r| r.x0 == start && r.x1 == x && r.alpha == a)
                    .map_or(y, |r| r.y0);
                cur.push(Run {
                    x0: start,
                    x1: x,
                    alpha: a,
                    y0: carried,
                });
            }
        }
        for r in &prev {
            if !cur
                .iter()
                .any(|c| c.x0 == r.x0 && c.x1 == r.x1 && c.alpha == r.alpha && c.y0 == r.y0)
            {
                emit(list, *r, y, color);
            }
        }
        prev = cur;
    }
    for r in prev {
        emit(list, r, b.bottom(), color);
    }
}

/// Convert a palette colour and an alpha to a paint colour.
pub fn color(c: Rgb, alpha: u8) -> Color {
    Color {
        r: c.0,
        g: c.1,
        b: c.2,
        a: alpha,
    }
}

/// Another shape's pixels, but only those inside `to`.
struct Clipped<'a> {
    shape: &'a dyn Shape,
    to: Rect,
}

impl Shape for Clipped<'_> {
    fn bounds(&self) -> Rect {
        self.shape.bounds().intersect(self.to)
    }
    fn hint(&self, px: i32, py: i32) -> Option<u8> {
        self.shape.hint(px, py)
    }
    fn inside(&self, sx: i32, sy: i32) -> bool {
        self.shape.inside(sx, sy)
    }
    fn flat_span(&self, y: i32) -> Option<(i32, i32, u8)> {
        self.shape
            .flat_span(y)
            .map(|(a, b, v)| (a.max(self.to.x), b.min(self.to.right()), v))
            .filter(|(a, b, _)| b > a)
    }
}

/// A soft shadow under `rect` (pixels): `extent` one-pixel squircle rings, each
/// one pixel further out, each with the alpha a blurred edge has at that
/// distance. The alpha follows a smoothstep from nothing at the outside to
/// `peak_alpha` at the core, which is what a Gaussian blur of an edge looks like
/// to the eye; the ring that sits on the (shifted) edge has half the peak. Only
/// `+ - *` on `f64`, so the bytes are the same on every platform.
///
/// Rings, not stacked fills: the window covers everything inside the edge, so
/// nothing there needs drawing, and each ring is cut into four bands so the cost
/// is the perimeter, not the area.
pub fn shadow(
    list: &mut DisplayList,
    rect: Rect,
    radius: i32,
    dy: i32,
    extent: i32,
    peak_alpha: u8,
) {
    if extent <= 0 || peak_alpha == 0 {
        return;
    }
    let peak = f64::from(peak_alpha);
    let half = extent / 2;
    let base = Rect::new(rect.x, rect.y + dy, rect.w, rect.h).inset(half);
    for g in 0..extent {
        let t = f64::from(extent - g) / f64::from(extent);
        let a8 = (peak * t * t * (3.0 - 2.0 * t) + 0.5).clamp(0.0, 255.0) as u8;
        let outer = Squircle::new(base.inset(-g), (radius + g - half).max(0));
        let ring = outer.stroke(1);
        let o = outer.rect;
        let big = outer.radii.iter().copied().max().unwrap_or(0);
        let band = (big + 2).min(o.h.min(o.w) / 2);
        let (mw, mh) = (o.w - 2 * band, o.h - 2 * band);
        let col = Color {
            r: 0,
            g: 0,
            b: 0,
            a: a8,
        };
        // Four corner squares (anti-aliased) and four straight edges (whole
        // pixels, so plain rectangles), disjoint.
        for to in [
            Rect::new(o.x, o.y, band, band),
            Rect::new(o.right() - band, o.y, band, band),
            Rect::new(o.x, o.bottom() - band, band, band),
            Rect::new(o.right() - band, o.bottom() - band, band, band),
        ] {
            fill(list, &Clipped { shape: &ring, to }, col);
        }
        for e in [
            Rect::new(o.x + band, o.y, mw, 1),
            Rect::new(o.x + band, o.bottom() - 1, mw, 1),
            Rect::new(o.x, o.y + band, 1, mh),
            Rect::new(o.right() - 1, o.y + band, 1, mh),
        ] {
            if !e.is_empty() {
                list.push(Item::FillRect {
                    rect: PaintRect {
                        x: px(e.x),
                        y: px(e.y),
                        width: px(e.w),
                        height: px(e.h),
                    },
                    color: col,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use px_paint::raster::rasterize;

    fn render(shape: &dyn Shape, w: u32, h: u32, c: Color) -> px_paint::Canvas {
        let mut l = DisplayList::new();
        fill(&mut l, shape, c);
        rasterize(&l, w, h).unwrap()
    }

    const BLACK: Color = Color::BLACK;

    fn lum(c: &px_paint::Canvas, x: u32, y: u32) -> u8 {
        c.pixel(x, y).unwrap()[0]
    }

    #[test]
    fn a_squircle_is_solid_inside_empty_at_the_corner_and_symmetric() {
        let s = Squircle::new(Rect::new(1, 1, 30, 30), 11);
        let c = render(&s, 32, 32, BLACK);
        assert_eq!(lum(&c, 16, 16), 0, "centre is ink");
        assert_eq!(lum(&c, 1, 1), 255, "extreme corner pixel is untouched");
        assert_eq!(lum(&c, 16, 1), 0, "the straight top edge is ink");
        // 4-fold mirror symmetry of the whole bitmap.
        for y in 0..32 {
            for x in 0..32 {
                let m = lum(&c, 31 - x, y);
                assert_eq!(lum(&c, x, y), m, "mirror x at ({x},{y})");
                let m = lum(&c, x, 31 - y);
                assert_eq!(lum(&c, x, y), m, "mirror y at ({x},{y})");
            }
        }
    }

    #[test]
    fn a_squircle_corner_is_squarer_than_a_circle_of_the_same_radius() {
        // On the diagonal, the circle of radius r is r*(1-1/sqrt2) = 0.29 r in
        // from the box corner; the superellipse is 0.18 r. At r = 20 the pixel 4
        // in is inside the squircle and outside the circle.
        let r = 20;
        let sq = render(&Squircle::new(Rect::new(0, 0, 60, 60), r), 60, 60, BLACK);
        assert!(lum(&sq, 4, 4) < 128, "squircle covers (4,4)");
        let circle_centre = r * SUB;
        let disc = Circle::disc(circle_centre, circle_centre, r * SUB);
        let ci = render(&disc, 60, 60, BLACK);
        assert!(lum(&ci, 4, 4) > 128, "circle does not cover (4,4)");
    }

    #[test]
    fn a_squircles_hints_agree_with_sampling() {
        for (rect, radius) in [
            (Rect::new(0, 0, 40, 40), 14),
            (Rect::new(3, 2, 61, 33), 11),
            (Rect::new(0, 0, 9, 50), 22),
        ] {
            let s = Squircle::new(rect, radius);
            for y in -1..rect.bottom() + 1 {
                for x in -1..rect.right() + 1 {
                    let Some(h) = s.hint(x, y) else { continue };
                    let mut hits = 0u32;
                    for j in 0..4 {
                        for i in 0..4 {
                            hits += u32::from(s.inside(x * SUB + 2 * i + 1, y * SUB + 2 * j + 1));
                        }
                    }
                    let sampled = ((hits * 255 + 8) / 16) as u8;
                    assert_eq!(h, sampled, "({x},{y}) in {rect:?} r{radius}");
                }
            }
        }
    }

    #[test]
    fn edges_are_anti_aliased() {
        let s = Squircle::new(Rect::new(0, 0, 40, 40), 14);
        let c = render(&s, 40, 40, BLACK);
        let partial = (0..40u32)
            .flat_map(|y| (0..40u32).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let v = lum(&c, x, y);
                v != 0 && v != 255
            })
            .count();
        assert!(partial > 10, "only {partial} partial pixels");
    }

    #[test]
    fn output_is_compact_and_deterministic() {
        let s = Squircle::new(Rect::new(0, 0, 920, 568), 22);
        let mut a = DisplayList::new();
        fill(&mut a, &s, BLACK);
        let mut b = DisplayList::new();
        fill(&mut b, &s, BLACK);
        assert_eq!(a, b);
        // Four corners of ~22 rows each, plus the merged middle band.
        assert!(a.len() < 400, "{} items", a.len());
        assert!(a.clips_balanced());
    }

    #[test]
    fn a_stroke_is_a_hairline_that_follows_the_edge() {
        let s = Squircle::new(Rect::new(0, 0, 40, 40), 12).stroke(1);
        let c = render(&s, 40, 40, BLACK);
        assert_eq!(lum(&c, 20, 0), 0, "top edge");
        assert_eq!(lum(&c, 0, 20), 0, "left edge");
        assert_eq!(lum(&c, 20, 1), 255, "one pixel in is empty");
        assert_eq!(lum(&c, 20, 20), 255, "centre is empty");
    }

    #[test]
    fn a_ring_has_a_hole_and_a_path_has_round_ends() {
        let ring = Circle::ring(10 * SUB, 10 * SUB, 8 * SUB, 2 * SUB);
        let c = render(&ring, 20, 20, BLACK);
        assert_eq!(lum(&c, 10, 10), 255, "hole");
        assert!(lum(&c, 10, 3) < 40, "ring body");
        let p = Path::polyline(&[(4 * SUB, 10 * SUB), (16 * SUB, 10 * SUB)], SUB);
        let c = render(&p, 20, 20, BLACK);
        assert_eq!(lum(&c, 10, 9), 0);
        assert_eq!(lum(&c, 10, 10), 0);
        assert_eq!(lum(&c, 10, 12), 255);
        assert!(lum(&c, 3, 10) > 0, "cap extends past the endpoint");
    }

    #[test]
    fn alpha_composes_with_the_colour_alpha() {
        let s = Squircle::new(Rect::new(0, 0, 8, 8), 0);
        let half = Color {
            r: 0,
            g: 0,
            b: 0,
            a: 128,
        };
        let c = render(&s, 8, 8, half);
        let v = lum(&c, 4, 4);
        assert!((120..=127).contains(&v), "{v}");
    }

    #[test]
    fn radius_is_capped_so_a_tiny_rect_does_not_invert() {
        let s = Squircle::new(Rect::new(0, 0, 6, 6), 50);
        assert_eq!(s.radii, [3; 4]);
        let c = render(&s, 6, 6, BLACK);
        assert!(lum(&c, 3, 3) < 20);
    }
}
