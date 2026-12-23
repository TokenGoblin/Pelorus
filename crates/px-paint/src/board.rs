//! What a page draws on: the pixels of a `<canvas>` and what its 2D context does to them
//! (HTML, "the 2D rendering context", ADR 069).
//!
//! Shapes come as paths whose numbers are [`Q`] (Q16.16), with a matrix to the pixels, and
//! are filled by the rasterizer that SVG pictures are drawn with. Everything is integer, so
//! a page that reads its canvas finds the same on every computer: there is nothing of the
//! graphics card in it to know one by.
//!
//! Pixels are premultiplied RGBA. A shape is painted a row at a time: how much of each pixel
//! it covers, times what colour is there ([`Ink`]), put together with the pixel as the
//! operator says ([`Op`]). Some operators change what the shape does not cover, too.
//!
//! # Limits
//!
//! A board has at most [`MAX_PIXELS`], and one call does at most [`MAX_WORK`] steps in the
//! rasterizer; what is over is not drawn.

use std::rc::Rc;
use std::sync::Arc;

pub use px_css::effects::Blend;
use px_image::vector::{
    Edges, Gradient, Kind, Mat, P, Poly, Q, Seg, Spread, StrokeStyle, atan2, dash, div255, fill,
    flatten, p, stroke,
};

use crate::display_list::ImageData;
use crate::effects::blended;
use crate::shadow;

/// Most pixels of one board.
pub const MAX_PIXELS: u64 = 1 << 24;
/// Most steps the rasterizer takes for one call.
pub const MAX_WORK: u64 = 1 << 26;
/// Most edges of one shape, and points of its path.
const MAX_EDGES: usize = 1 << 20;

/// How what is drawn goes with what is there (Compositing 1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Op {
    #[default]
    Over,
    In,
    Out,
    Atop,
    UnderOver,
    UnderIn,
    UnderOut,
    UnderAtop,
    Xor,
    Copy,
    Lighter,
    /// Over, with the colours mixed.
    Mix(Blend),
}

impl Op {
    /// By its name in `globalCompositeOperation`.
    #[must_use]
    pub fn named(name: &str) -> Option<Op> {
        Some(match name {
            "source-over" => Op::Over,
            "source-in" => Op::In,
            "source-out" => Op::Out,
            "source-atop" => Op::Atop,
            "destination-over" => Op::UnderOver,
            "destination-in" => Op::UnderIn,
            "destination-out" => Op::UnderOut,
            "destination-atop" => Op::UnderAtop,
            "xor" => Op::Xor,
            "copy" => Op::Copy,
            "lighter" => Op::Lighter,
            "multiply" => Op::Mix(Blend::Multiply),
            "screen" => Op::Mix(Blend::Screen),
            "overlay" => Op::Mix(Blend::Overlay),
            "darken" => Op::Mix(Blend::Darken),
            "lighten" => Op::Mix(Blend::Lighten),
            "color-dodge" => Op::Mix(Blend::ColorDodge),
            "color-burn" => Op::Mix(Blend::ColorBurn),
            "hard-light" => Op::Mix(Blend::HardLight),
            "soft-light" => Op::Mix(Blend::SoftLight),
            "difference" => Op::Mix(Blend::Difference),
            "exclusion" => Op::Mix(Blend::Exclusion),
            "hue" => Op::Mix(Blend::Hue),
            "saturation" => Op::Mix(Blend::Saturation),
            "color" => Op::Mix(Blend::Color),
            "luminosity" => Op::Mix(Blend::Luminosity),
            _ => return None,
        })
    }

    /// Whether it leaves a pixel alone where nothing is drawn.
    fn is_local(self) -> bool {
        !matches!(
            self,
            Op::In | Op::Out | Op::UnderIn | Op::UnderAtop | Op::Copy
        )
    }

    /// How much of the source and of what is there is left, for the Porter-Duff ones, from
    /// how solid each is.
    fn parts(self, sa: u32, da: u32) -> (u32, u32) {
        match self {
            Op::Over | Op::Mix(_) => (255, 255 - sa),
            Op::In => (da, 0),
            Op::Out => (255 - da, 0),
            Op::Atop => (da, 255 - sa),
            Op::UnderOver => (255 - da, 255),
            Op::UnderIn => (0, sa),
            Op::UnderOut => (0, 255 - sa),
            Op::UnderAtop => (255 - da, sa),
            Op::Xor => (255 - da, 255 - sa),
            Op::Copy => (255, 0),
            Op::Lighter => (255, 255),
        }
    }

    /// Both are premultiplied, and so is what comes out.
    fn of(self, s: [u8; 4], d: [u8; 4]) -> [u8; 4] {
        let (sa, da) = (u32::from(s[3]), u32::from(d[3]));
        let mut s = s;
        if let Op::Mix(mode) = self
            && sa > 0
            && da > 0
        {
            // Only as far as there is something to mix with.
            let of = |c: u8| ((u32::from(c) * 255 + da / 2) / da).min(255) as u8;
            let mixed = blended(mode, s, [of(d[0]), of(d[1]), of(d[2])]);
            for (c, m) in s.iter_mut().zip(mixed) {
                *c =
                    (div255(u32::from(*c) * (255 - da)) + div255(u32::from(m) * da)).min(255) as u8;
            }
            s[3] = sa as u8;
        }
        let (fs, fd) = self.parts(sa, da);
        std::array::from_fn(|i| {
            let (s, d) = (u32::from(s[i]), u32::from(d[i]));
            (div255(s * fs) + div255(d * fd)).min(255) as u8
        })
    }
}

/// A picture to draw with.
#[derive(Clone, Debug)]
pub struct Tile {
    pub picture: Arc<ImageData>,
    /// From the pixels of the board to those of the picture.
    pub inv: Mat,
    /// The part of the picture that counts: its left, top, right and bottom.
    pub part: [i64; 4],
    pub repeat: (bool, bool),
    pub smooth: bool,
}

/// What colour is where. Not premultiplied.
#[derive(Clone, Debug)]
pub enum Ink {
    Flat([u8; 4]),
    /// Along a line.
    Linear(Gradient),
    /// From one circle to another: each its centre and its radius.
    Circles {
        from: (P, Q),
        to: (P, Q),
        of: Gradient,
    },
    /// Around a point, from an angle in Q30 radians.
    Around {
        at: P,
        from: i64,
        of: Gradient,
    },
    Tile(Tile),
}

/// The stops of a gradient, in the coordinates that `inv` leads to from the pixels.
#[must_use]
pub fn stops(stops: Vec<(Q, [u8; 4])>, line: (P, P), inv: Mat) -> Gradient {
    let (a, b) = line;
    Gradient {
        kind: Kind::Linear {
            x1: a.x,
            y1: a.y,
            x2: b.x,
            y2: b.y,
        },
        stops,
        spread: Spread::Pad,
        inv,
    }
}

const CLEAR: [u8; 4] = [0; 4];

/// Where on the way from one circle to the other the point is, taking the furthest where
/// the radius is not negative (HTML, "create a radial gradient").
fn between(at: P, (c0, r0): (P, Q), (c1, r1): (P, Q)) -> Option<Q> {
    // In 1/256 px, or coarser where the numbers are large, which leaves room to multiply
    // four of them: each has at most 29 bits.
    let all = [at.x, at.y, c0.x, c0.y, r0, c1.x, c1.y, r1];
    let long = all.iter().map(|q| 64 - q.0.unsigned_abs().leading_zeros());
    let less = long.max().unwrap_or(0).saturating_sub(29).max(8);
    let n = |q: Q| i128::from(q.0 >> less);
    let (px, py) = (n(at.x - c0.x), n(at.y - c0.y));
    let (dx, dy) = (n(c1.x - c0.x), n(c1.y - c0.y));
    let (r0, dr) = (n(r0), n(r1 - r0));
    let a = dx * dx + dy * dy - dr * dr;
    let b = px * dx + py * dy + r0 * dr;
    let c = px * px + py * py - r0 * r0;
    let fits = |num: i128, den: i128| {
        let (num, den) = if den < 0 { (-num, -den) } else { (num, den) };
        // r0 + t dr >= 0
        (den > 0 && r0 * den + num * dr >= 0).then(|| Q::sat((num << 16) / den))
    };
    if a == 0 {
        return (b != 0).then(|| fits(c, 2 * b)).flatten();
    }
    let under = b * b - a * c;
    let root = i128::try_from(u128::try_from(under).ok()?.isqrt()).ok()?;
    let (one, two) = (fits(b + root, a), fits(b - root, a));
    match (one, two) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (x, y) => x.or(y),
    }
}

impl Tile {
    fn texel(&self, x: i64, y: i64) -> [i64; 4] {
        let [left, top, right, bottom] = self.part;
        let one = |v: i64, low: i64, high: i64, again: bool| {
            if again {
                low + (v - low).rem_euclid((high - low).max(1))
            } else {
                v.clamp(low, high - 1)
            }
        };
        let x = one(x, left, right, self.repeat.0);
        let y = one(y, top, bottom, self.repeat.1);
        let at = (y * i64::from(self.picture.width) + x) * 4;
        let at = usize::try_from(at).unwrap_or(usize::MAX);
        let found = self.picture.rgba.get(at..at.saturating_add(4));
        let of = |i: usize| i64::from(found.and_then(|p| p.get(i)).copied().unwrap_or(0));
        let a = of(3);
        [of(0) * a, of(1) * a, of(2) * a, a * 255]
    }

    fn at(&self, x: i64, y: i64) -> [u8; 4] {
        let q = self
            .inv
            .apply(p(Q((x << 16) + 0x8000), Q((y << 16) + 0x8000)));
        let [left, top, right, bottom] = self.part;
        let out =
            |v: Q, low: i64, high: i64, again: bool| !again && !(low..high).contains(&v.floor());
        // Past an edge that does not repeat there is nothing; the covering of the shape
        // cares for the edge itself.
        if !self.smooth || self.repeat != (true, true) {
            let far = |v: Q, low: i64, high: i64, again: bool| {
                out(v + Q::ONE.half(), low, high + 1, again)
            };
            if far(q.x, left, right, self.repeat.0) || far(q.y, top, bottom, self.repeat.1) {
                return CLEAR;
            }
        }
        let sum = if self.smooth {
            let (u, v) = (q.x - Q::ONE.half(), q.y - Q::ONE.half());
            let (x, y) = (u.floor(), v.floor());
            let (fx, fy) = ((u.0 & 0xFFFF) >> 8, (v.0 & 0xFFFF) >> 8);
            let mut sum = [0i64; 4];
            for (dx, dy, part) in [
                (0, 0, (256 - fx) * (256 - fy)),
                (1, 0, fx * (256 - fy)),
                (0, 1, (256 - fx) * fy),
                (1, 1, fx * fy),
            ] {
                if part > 0 {
                    for (s, t) in sum.iter_mut().zip(self.texel(x + dx, y + dy)) {
                        *s += t * part;
                    }
                }
            }
            sum
        } else {
            self.texel(q.x.floor(), q.y.floor()).map(|v| v << 16)
        };
        // What was premultiplied is not again.
        let a = sum[3] / 255;
        if a == 0 {
            return CLEAR;
        }
        let of = |v: i64| ((v + a / 2) / a).clamp(0, 255) as u8;
        let alpha = ((a + (1 << 15)) >> 16).clamp(0, 255) as u8;
        [of(sum[0]), of(sum[1]), of(sum[2]), alpha]
    }
}

impl Ink {
    fn at(&self, x: i64, y: i64) -> [u8; 4] {
        let centre = p(Q((x << 16) + 0x8000), Q((y << 16) + 0x8000));
        match self {
            Ink::Flat(c) => *c,
            Ink::Linear(g) => g.color_at(x, y),
            Ink::Circles { from, to, of } => {
                between(of.inv.apply(centre), *from, *to).map_or(CLEAR, |t| of.color_of(t))
            }
            Ink::Around { at, from, of } => {
                let q = of.inv.apply(centre);
                let turn = px_image::vector::TWO_PI;
                let angle = (atan2(q.y - at.y, q.x - at.x) - from).rem_euclid(turn);
                of.color_of(Q::ratio(angle, turn))
            }
            Ink::Tile(t) => t.at(x, y),
        }
    }
}

/// A stroke, in the coordinates of its path.
#[derive(Clone, Debug)]
pub struct Pen {
    pub style: StrokeStyle,
    pub dashes: Vec<Q>,
    pub offset: Q,
}

/// What `shadowBlur` and its like say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shadow {
    pub color: [u8; 4],
    /// In px: twice the standard deviation.
    pub blur: Q,
    pub offset: (Q, Q),
}

/// How a shape is put on a board.
#[derive(Clone, Debug)]
pub struct How {
    pub alpha: u8,
    pub op: Op,
    /// How much of each pixel may be drawn on.
    pub clip: Option<Rc<[u8]>>,
    pub shadow: Option<Shadow>,
}

/// A shape: a path, and how it gets to the pixels.
#[derive(Clone, Debug)]
pub struct Shape<'a> {
    pub path: &'a [Seg],
    pub matrix: Mat,
    pub even_odd: bool,
    /// Its line, rather than what is in it.
    pub pen: Option<&'a Pen>,
}

impl Shape<'_> {
    fn edges(&self) -> Option<Edges> {
        let mut edges = Edges::new(MAX_EDGES);
        let scale = self.matrix.max_scale();
        let polys = flatten(self.path, scale, MAX_EDGES).ok()?;
        match self.pen {
            None => {
                for poly in &polys {
                    edges.add_poly(&poly.pts, &self.matrix, false).ok()?;
                }
            }
            Some(pen) => {
                let polys = dashed(polys, pen)?;
                let mut emit = |pts: &[P]| edges.add_poly(pts, &self.matrix, true);
                stroke(&polys, &pen.style, scale, &mut emit).ok()?;
            }
        }
        Some(edges)
    }

    /// Whether the point, in pixels, is in it.
    #[must_use]
    pub fn holds(&self, at: P) -> bool {
        let Some(edges) = self.edges() else {
            return false;
        };
        let wind = edges.winding(at);
        if self.even_odd && self.pen.is_none() {
            wind % 2 != 0
        } else {
            wind != 0
        }
    }
}

fn dashed(polys: Vec<Poly>, pen: &Pen) -> Option<Vec<Poly>> {
    if pen.dashes.is_empty() {
        return Some(polys);
    }
    dash(&polys, &pen.dashes, pen.offset).ok()
}

/// See the module documentation.
#[derive(Clone, Debug)]
pub struct Board {
    width: usize,
    height: usize,
    /// Premultiplied.
    pixels: Vec<u8>,
}

impl Board {
    /// A clear one. `None` when it has no pixels, or too many.
    #[must_use]
    pub fn new(width: u32, height: u32) -> Option<Board> {
        let n = u64::from(width) * u64::from(height);
        (n > 0 && n <= MAX_PIXELS).then(|| Board {
            width: width as usize,
            height: height as usize,
            pixels: vec![0; n as usize * 4],
        })
    }

    #[must_use]
    pub fn size(&self) -> (u32, u32) {
        (self.width as u32, self.height as u32)
    }

    /// The bytes it takes.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.pixels.len()
    }

    /// Run `row` on what the shape covers: the row, its first pixel, and how much of each.
    fn cover(&self, shape: &Shape<'_>, row: impl FnMut(usize, usize, &[u8])) {
        if let Some(mut edges) = shape.edges() {
            let (mut work, even_odd) = (0, shape.even_odd && shape.pen.is_none());
            // One that takes too long is drawn as far as it got.
            let _ = fill(
                &mut edges,
                even_odd,
                self.width,
                self.height,
                &mut work,
                MAX_WORK,
                row,
            );
        }
    }

    /// How much of each pixel is in the shape, and in `within` as well.
    #[must_use]
    pub fn clip(&self, shape: &Shape<'_>, within: Option<&[u8]>) -> Rc<[u8]> {
        let mut out = self.mask(shape);
        if let Some(within) = within {
            for (o, w) in out.iter_mut().zip(within) {
                *o = div255(u32::from(*o) * u32::from(*w)) as u8;
            }
        }
        out.into()
    }

    fn mask(&self, shape: &Shape<'_>) -> Vec<u8> {
        let mut out = vec![0u8; self.width * self.height];
        self.cover(shape, |y, x, cov| {
            let at = y * self.width + x;
            if let Some(o) = out.get_mut(at..at + cov.len()) {
                o.copy_from_slice(cov);
            }
        });
        out
    }

    pub fn draw(&mut self, shape: &Shape<'_>, ink: &Ink, how: &How) {
        if let Some(shadow) = how.shadow.filter(|s| s.color[3] > 0) {
            self.cast(shape, ink, how, shadow);
        }
        if how.op.is_local() {
            // The rows are painted as they come, so the pixels are lent out and put back.
            let mut pixels = std::mem::take(&mut self.pixels);
            self.cover(shape, |y, x, cov| {
                put(&mut pixels, self.width, (x, y), cov, ink, how);
            });
            self.pixels = pixels;
        } else {
            let mask = self.mask(shape);
            for (y, cov) in mask.chunks_exact(self.width).enumerate() {
                put(&mut self.pixels, self.width, (0, y), cov, ink, how);
            }
        }
    }

    /// The shadow of what is drawn: how solid that is, blurred, moved and in one colour.
    fn cast(&mut self, shape: &Shape<'_>, ink: &Ink, how: &How, s: Shadow) {
        // Moved first, in the matrix, so that what is off the board casts one onto it.
        let mut shape = shape.clone();
        shape.matrix = Mat::translate(s.offset.0, s.offset.1).mul(&shape.matrix);
        let (w, h) = (self.width, self.height);
        let back = |q: Q| (q.0 + 0x8000) >> 16;
        let (dx, dy) = (back(s.offset.0), back(s.offset.1));
        let mut plane = vec![0u32; w * h];
        self.cover(&shape, |y, x, cov| {
            let row = plane.get_mut(y * w + x..).unwrap_or_default();
            for (i, (o, c)) in row.iter_mut().zip(cov).enumerate() {
                let a = match ink {
                    Ink::Flat(c) => c[3],
                    _ => ink.at((x + i) as i64 - dx, y as i64 - dy)[3],
                };
                *o = u32::from(*c) * u32::from(a) * 256 / 255;
            }
        });
        // `blur_plane` takes a radius in 1/60 px that is twice the deviation, as this is.
        shadow::blur_plane(&mut plane, w, (s.blur.0 * 60) >> 16);
        let how = How {
            shadow: None,
            ..how.clone()
        };
        let mut cov = Vec::with_capacity(w);
        for (y, row) in plane.chunks_exact(w).enumerate() {
            cov.clear();
            cov.extend(row.iter().map(|v| ((v + 128) >> 8).min(255) as u8));
            if !how.op.is_local() || cov.iter().any(|c| *c > 0) {
                put(&mut self.pixels, w, (0, y), &cov, &Ink::Flat(s.color), &how);
            }
        }
    }

    /// Take away what the shape covers.
    pub fn clear(&mut self, shape: &Shape<'_>, clip: Option<Rc<[u8]>>) {
        let how = How {
            alpha: 255,
            op: Op::UnderOut,
            clip,
            shadow: None,
        };
        self.draw(shape, &Ink::Flat([0, 0, 0, 255]), &how);
    }

    /// A part of it, which may go past its edges, not premultiplied. Row by row.
    #[must_use]
    pub fn read(&self, (x, y): (i64, i64), (w, h): (u32, u32)) -> Vec<u8> {
        let mut out = Vec::with_capacity(w as usize * h as usize * 4);
        for row in y..y + i64::from(h) {
            for col in x..x + i64::from(w) {
                let [r, g, b, a] = self.pixel(col, row).unwrap_or_default();
                let of = |c: u8| {
                    let a = u32::from(a);
                    ((u32::from(c) * 255 + a / 2) / a.max(1)).min(255) as u8
                };
                out.extend([of(r), of(g), of(b), a]);
            }
        }
        out
    }

    fn at(&self, x: i64, y: i64) -> Option<usize> {
        let (x, y) = (usize::try_from(x).ok()?, usize::try_from(y).ok()?);
        (x < self.width && y < self.height).then_some((y * self.width + x) * 4)
    }

    fn pixel(&self, x: i64, y: i64) -> Option<[u8; 4]> {
        let at = self.at(x, y)?;
        self.pixels.get(at..at + 4)?.try_into().ok()
    }

    /// Put pixels in the place of those that are there: `rgba` is not premultiplied, has
    /// `w` to a row and starts at (x, y). Only `part` of them: left, top, right, bottom.
    pub fn write(&mut self, (x, y): (i64, i64), w: usize, rgba: &[u8], part: [usize; 4]) {
        let [left, top, right, bottom] = part;
        let rows = rgba.chunks_exact(w.max(1) * 4).enumerate();
        for (j, row) in rows.take(bottom).skip(top) {
            let cells = row.as_chunks::<4>().0.iter().enumerate();
            for (i, [r, g, b, a]) in cells.take(right).skip(left) {
                let Some(at) = self.at(x + i as i64, y + j as i64) else {
                    continue;
                };
                let of = |c: &u8| div255(u32::from(*c) * u32::from(*a)) as u8;
                if let Some(o) = self.pixels.get_mut(at..at + 4) {
                    o.copy_from_slice(&[of(r), of(g), of(b), *a]);
                }
            }
        }
    }

    /// As a picture, for a page to show or to draw with.
    #[must_use]
    pub fn picture(&self) -> ImageData {
        let size = self.size();
        ImageData {
            width: size.0,
            height: size.1,
            natural: size,
            rgba: self.read((0, 0), size),
        }
    }
}

/// Paint a row from `x` on, covered as `cov` says.
fn put(pixels: &mut [u8], width: usize, (x, y): (usize, usize), cov: &[u8], ink: &Ink, how: &How) {
    let start = y * width + x;
    let Some(row) = pixels.get_mut(start * 4..(start + cov.len()) * 4) else {
        return;
    };
    let clip = how
        .clip
        .as_ref()
        .map(|c| c.get(start..).unwrap_or_default());
    let flat = match ink {
        Ink::Flat(c) => Some(*c),
        _ => None,
    };
    for (i, (d, cov)) in row.as_chunks_mut::<4>().0.iter_mut().zip(cov).enumerate() {
        let open = clip.map_or(255, |c| c.get(i).copied().unwrap_or(0));
        if open == 0 || *cov == 0 && how.op.is_local() {
            continue;
        }
        let c = match flat {
            Some(c) => c,
            None if *cov == 0 => CLEAR,
            None => ink.at((x + i) as i64, y as i64),
        };
        let a = div255(div255(u32::from(c[3]) * u32::from(how.alpha)) * u32::from(*cov));
        let of = |v: u8| div255(u32::from(v) * a) as u8;
        let s = [of(c[0]), of(c[1]), of(c[2]), a as u8];
        let new = if s == [c[0], c[1], c[2], 255] && how.op == Op::Over {
            s
        } else {
            how.op.of(s, *d)
        };
        *d = if open == 255 {
            new
        } else {
            let open = u32::from(open);
            std::array::from_fn(|i| {
                let (n, was) = (u32::from(new[i]), u32::from(d[i]));
                div255(n * open + was * (255 - open)) as u8
            })
        };
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use px_image::vector::{Cap, Join};

    const RED: [u8; 4] = [255, 0, 0, 255];
    const HOW: How = How {
        alpha: 255,
        op: Op::Over,
        clip: None,
        shadow: None,
    };

    fn rect(x: i64, y: i64, w: i64, h: i64) -> Vec<Seg> {
        let at = |x: i64, y: i64| p(Q::int(x), Q::int(y));
        vec![
            Seg::M(at(x, y)),
            Seg::L(at(x + w, y)),
            Seg::L(at(x + w, y + h)),
            Seg::L(at(x, y + h)),
            Seg::Z,
        ]
    }

    fn whole(path: &[Seg]) -> Shape<'_> {
        Shape {
            path,
            matrix: Mat::IDENTITY,
            even_odd: false,
            pen: None,
        }
    }

    fn one(b: &Board, x: i64, y: i64) -> [u8; 4] {
        b.read((x, y), (1, 1)).try_into().unwrap()
    }

    #[test]
    fn a_shape_covers_what_it_is_on() {
        let mut b = Board::new(8, 8).unwrap();
        b.draw(&whole(&rect(2, 2, 4, 4)), &Ink::Flat(RED), &HOW);
        assert_eq!((one(&b, 2, 2), one(&b, 5, 5)), (RED, RED));
        assert_eq!((one(&b, 1, 2), one(&b, 6, 5)), (CLEAR, CLEAR));
        b.clear(&whole(&rect(3, 0, 1, 8)), None);
        assert_eq!((one(&b, 3, 3), one(&b, 4, 3)), (CLEAR, RED));
        // Half of what there is of it, over nothing.
        let half = How { alpha: 128, ..HOW };
        b.draw(&whole(&rect(3, 3, 1, 1)), &Ink::Flat(RED), &half);
        assert_eq!(one(&b, 3, 3), [255, 0, 0, 128]);
        assert_eq!(one(&b, 100, -3), CLEAR);
        assert!(Board::new(0, 3).is_none() && Board::new(1 << 16, 1 << 16).is_none());
    }

    #[test]
    fn the_operators_do_what_their_names_say() {
        let blue = [0, 0, 255, 255];
        let after = |name: &str| {
            let mut b = Board::new(3, 1).unwrap();
            b.draw(&whole(&rect(0, 0, 2, 1)), &Ink::Flat(RED), &HOW);
            let op = Op::named(name).unwrap();
            b.draw(
                &whole(&rect(1, 0, 2, 1)),
                &Ink::Flat(blue),
                &How { op, ..HOW },
            );
            [0, 1, 2].map(|x| one(&b, x, 0))
        };
        assert_eq!(after("source-over"), [RED, blue, blue]);
        assert_eq!(after("source-in"), [CLEAR, blue, CLEAR]);
        assert_eq!(after("source-out"), [CLEAR, CLEAR, blue]);
        assert_eq!(after("source-atop"), [RED, blue, CLEAR]);
        assert_eq!(after("destination-over"), [RED, RED, blue]);
        assert_eq!(after("destination-in"), [CLEAR, RED, CLEAR]);
        assert_eq!(after("destination-out"), [RED, CLEAR, CLEAR]);
        assert_eq!(after("destination-atop"), [CLEAR, RED, blue]);
        assert_eq!(after("xor"), [RED, CLEAR, blue]);
        assert_eq!(after("copy"), [CLEAR, blue, blue]);
        assert_eq!(after("lighter"), [RED, [255, 0, 255, 255], blue]);
        assert_eq!(after("multiply"), [RED, [0, 0, 0, 255], blue]);
        assert_eq!(after("screen"), [RED, [255, 0, 255, 255], blue]);
        assert!(Op::named("over").is_none());
    }

    #[test]
    fn a_clip_keeps_the_rest_as_it_was() {
        let mut b = Board::new(4, 4).unwrap();
        let first = b.clip(&whole(&rect(0, 0, 3, 3)), None);
        let both = b.clip(&whole(&rect(1, 1, 3, 3)), Some(&first));
        let how = How {
            clip: Some(both),
            op: Op::Copy,
            ..HOW
        };
        b.draw(&whole(&rect(0, 0, 4, 4)), &Ink::Flat(RED), &how);
        let red: Vec<bool> = (0..16).map(|i| one(&b, i % 4, i / 4) == RED).collect();
        let want = [5, 6, 9, 10];
        assert!(red.iter().enumerate().all(|(i, r)| *r == want.contains(&i)));
    }

    #[test]
    fn lines_have_a_width_and_a_point_is_in_them_or_not() {
        let mut b = Board::new(10, 10).unwrap();
        let path = [
            Seg::M(p(Q::int(1), Q::int(5))),
            Seg::L(p(Q::int(9), Q::int(5))),
        ];
        let pen = Pen {
            style: StrokeStyle {
                width: Q::int(2),
                cap: Cap::Butt,
                join: Join::Miter,
                miter_limit: Q::int(10),
            },
            dashes: vec![Q::int(2), Q::int(2)],
            offset: Q::ZERO,
        };
        let line = Shape {
            pen: Some(&pen),
            ..whole(&path)
        };
        b.draw(&line, &Ink::Flat(RED), &HOW);
        let row: Vec<u8> = (0..10).map(|x| one(&b, x, 4)[3]).collect();
        assert_eq!(row, [0, 255, 255, 0, 0, 255, 255, 0, 0, 0]);
        assert_eq!((one(&b, 1, 3), one(&b, 1, 6)), (CLEAR, CLEAR));
        let at = |x: i64, y: i64| p(Q((x << 16) + 0x8000), Q((y << 16) + 0x8000));
        assert!(line.holds(at(1, 4)) && !line.holds(at(3, 4)) && !line.holds(at(1, 7)));
        // One in another: with the even-odd rule there is a hole.
        let mut two = rect(0, 0, 9, 9);
        two.extend(rect(3, 3, 3, 3));
        let odd = Shape {
            even_odd: true,
            ..whole(&two)
        };
        assert!(whole(&two).holds(at(4, 4)) && !odd.holds(at(4, 4)) && odd.holds(at(1, 1)));
    }

    #[test]
    fn colours_go_from_one_to_another() {
        let mut b = Board::new(10, 1).unwrap();
        let at = |x: i64, y: i64| p(Q::int(x), Q::int(y));
        let two = || vec![(Q::ZERO, [0, 0, 0, 255]), (Q::ONE, [200, 0, 0, 255])];
        let line = stops(two(), (at(0, 0), at(10, 0)), Mat::IDENTITY);
        b.draw(&whole(&rect(0, 0, 10, 1)), &Ink::Linear(line.clone()), &HOW);
        assert_eq!((one(&b, 0, 0)[0], one(&b, 9, 0)[0]), (10, 190));
        // Around the middle of the left edge, 10 px far.
        let round = Ink::Circles {
            from: (p(Q::ZERO, Q::ONE.half()), Q::ZERO),
            to: (p(Q::ZERO, Q::ONE.half()), Q::int(10)),
            of: line.clone(),
        };
        b.draw(&whole(&rect(0, 0, 10, 1)), &round, &HOW);
        assert_eq!((one(&b, 0, 0)[0], one(&b, 9, 0)[0]), (10, 190));
        // Two circles of one size make a stripe, with nothing beside it.
        let from = (at(0, 0), Q::int(2));
        assert_eq!(
            between(at(5, 0), from, (at(10, 0), Q::int(2))),
            Some(Q::int(7).scale(1, 10))
        );
        assert_eq!(between(at(5, 3), from, (at(10, 0), Q::int(2))), None);
        let turned = Ink::Around {
            at: at(5, 5),
            from: 0,
            of: line,
        };
        // Down is a quarter of the way around.
        let quarter = turned.at(4, 20)[0];
        assert!((50..=56).contains(&quarter), "{quarter}");
    }

    #[test]
    fn pictures_are_drawn_and_repeat() {
        let picture = Arc::new(ImageData {
            width: 2,
            height: 1,
            natural: (2, 1),
            rgba: [RED, [0, 0, 255, 255]].concat(),
        });
        let tile = |repeat, smooth, inv| {
            Ink::Tile(Tile {
                picture: picture.clone(),
                inv,
                part: [0, 0, 2, 1],
                repeat: (repeat, repeat),
                smooth,
            })
        };
        let mut b = Board::new(6, 2).unwrap();
        b.draw(
            &whole(&rect(0, 0, 6, 2)),
            &tile(true, false, Mat::IDENTITY),
            &HOW,
        );
        assert_eq!((one(&b, 4, 1), one(&b, 5, 0)), (RED, [0, 0, 255, 255]));
        // Three times as large, the middle is a mixture only if it is to be smooth.
        let third = Mat::scaling(Q::ratio(1, 3), Q::ONE);
        for smooth in [false, true] {
            let mut b = Board::new(6, 1).unwrap();
            b.draw(&whole(&rect(0, 0, 6, 1)), &tile(false, smooth, third), &HOW);
            assert_eq!(one(&b, 0, 0), RED);
            let mixed = one(&b, 2, 0);
            assert_eq!(mixed[0] < 255 && mixed[2] > 0, smooth, "{mixed:?}");
        }
    }

    #[test]
    fn a_shadow_is_cast_from_what_is_off_the_board_too() {
        let mut b = Board::new(9, 9).unwrap();
        let shadow = Some(Shadow {
            color: [0, 0, 0, 255],
            blur: Q::ZERO,
            offset: (Q::int(20), Q::ZERO),
        });
        let far = rect(-17, 3, 3, 3);
        b.draw(&whole(&far), &Ink::Flat(RED), &How { shadow, ..HOW });
        assert_eq!((one(&b, 3, 3), one(&b, 2, 3)), ([0, 0, 0, 255], CLEAR));
        let soft = Some(Shadow {
            color: [0, 0, 0, 255],
            blur: Q::int(4),
            offset: (Q::ZERO, Q::ZERO),
        });
        let mut b = Board::new(9, 9).unwrap();
        b.draw(
            &whole(&rect(3, 3, 3, 3)),
            &Ink::Flat(RED),
            &How {
                shadow: soft,
                ..HOW
            },
        );
        assert_eq!(one(&b, 4, 4), RED);
        assert!((1..128).contains(&one(&b, 2, 4)[3]));
    }

    #[test]
    fn pixels_go_in_and_out() {
        let mut b = Board::new(3, 2).unwrap();
        let four = [RED, [1, 2, 3, 255], [9, 9, 9, 0], [40, 80, 120, 128]].concat();
        b.write((1, 0), 2, &four, [0, 0, 2, 2]);
        assert_eq!(one(&b, 1, 0), RED);
        assert_eq!(one(&b, 1, 1), CLEAR);
        let half = one(&b, 2, 1);
        assert!(
            half.iter()
                .zip([40u8, 80, 120, 128])
                .all(|(a, b)| a.abs_diff(b) <= 1)
        );
        // Only the part that is asked for, and nothing past the edge.
        let mut b = Board::new(3, 2).unwrap();
        b.write((2, 1), 2, &four, [0, 0, 1, 1]);
        assert_eq!((one(&b, 2, 1), one(&b, 0, 0)), (RED, CLEAR));
        assert_eq!(b.picture().natural, (3, 2));
    }

    #[test]
    fn what_is_too_much_is_not_drawn() {
        let mut b = Board::new(64, 64).unwrap();
        let far = Q(1 << 40);
        let wild = [
            Seg::M(p(far, -far)),
            Seg::L(p(-far, far)),
            Seg::L(p(far, far)),
            Seg::Z,
        ];
        b.draw(&whole(&wild), &Ink::Flat(RED), &HOW);
        let none = Shape {
            matrix: Mat::scaling(Q::ZERO, Q::ZERO),
            ..whole(&wild)
        };
        b.draw(&none, &Ink::Flat(RED), &HOW);
    }

    #[test]
    fn circles_far_away_are_no_trouble() {
        let far = Q(1 << 40);
        for (a, b) in [(far, Q::ZERO), (-far, far), (Q::ONE, -far)] {
            let _ = between(p(a, b), (p(b, a), far), (p(a, -b), Q::ZERO));
        }
        // As far on the way out of a small circle into one 1000 px across.
        let t = between(
            p(Q::int(100), Q::ZERO),
            (P::default(), Q::ZERO),
            (P::default(), Q::int(500)),
        );
        assert_eq!(t.map(|t| (t * Q::int(100)).round()), Some(20));
    }
}
