//! WebP lossy: one VP8 key frame (RFC 6386), read, predicted and filtered.

use super::filter;
use super::tables::{AC_STEPS, COEF_CHANGES, COEFS, Coefs, DC_STEPS, SMALL_MODES};
use crate::DecodeError;
use crate::limits::Budget;

/// The boolean decoder of section 7. Past the end it reads zeros, and counts them.
struct Bools<'a> {
    rest: &'a [u8],
    /// What the next bits are decided by: `8 + have` bits of it.
    held: u64,
    have: i32,
    range: u32,
    over: u32,
}

impl<'a> Bools<'a> {
    fn new(data: &'a [u8]) -> Self {
        Bools {
            rest: data,
            held: 0,
            have: -8,
            range: 255,
            over: 0,
        }
    }

    #[inline]
    fn fill(&mut self) {
        if let Some((four, rest)) = self.rest.split_first_chunk::<4>() {
            self.held = self.held << 32 | u64::from(u32::from_be_bytes(*four));
            self.have += 32;
            self.rest = rest;
            return;
        }
        while self.have < 0 {
            let next = match self.rest.split_first() {
                Some((&b, rest)) => {
                    self.rest = rest;
                    b
                }
                None => {
                    self.over += 1;
                    0
                }
            };
            self.held = self.held << 8 | u64::from(next);
            self.have += 8;
        }
    }

    /// A bit that is zero with a chance of `chance` in 256.
    #[inline]
    fn bit(&mut self, chance: u8) -> bool {
        if self.have < 0 {
            self.fill();
        }
        let split = 1 + (((self.range - 1) * u32::from(chance)) >> 8);
        let big = u64::from(split) << self.have;
        let one = self.held >= big;
        if one {
            self.held -= big;
            self.range -= split;
        } else {
            self.range = split;
        }
        let shift = self.range.leading_zeros().saturating_sub(24);
        self.range <<= shift;
        self.have -= shift as i32;
        one
    }

    fn flag(&mut self) -> bool {
        self.bit(128)
    }

    fn number(&mut self, bits: u32) -> i32 {
        (0..bits).fold(0, |v, _| v << 1 | i32::from(self.flag()))
    }

    fn signed(&mut self, bits: u32) -> i32 {
        let v = self.number(bits);
        if self.flag() { -v } else { v }
    }

    /// A number that may be left out, which is zero then.
    fn change(&mut self, bits: u32) -> i32 {
        if self.flag() { self.signed(bits) } else { 0 }
    }

    fn check(&self) -> Result<(), DecodeError> {
        // The last bits of a stream may be decided by a little more than there is.
        if self.over > 8 {
            Err(DecodeError::Truncated)
        } else {
            Ok(())
        }
    }
}

/// Predictions of a whole block; [`SMALL`] is that each small one has its own.
const DC: u8 = 0;
const VERTICAL: u8 = 1;
const HORIZONTAL: u8 = 2;
const TRUE_MOTION: u8 = 3;
const SMALL: u8 = 4;

// Predictions of 4x4 pixels, by section 11.2.
const B_DC: u8 = 0;
const B_TM: u8 = 1;
const B_VE: u8 = 2;
const B_HE: u8 = 3;
const B_LD: u8 = 4;
const B_RD: u8 = 5;
const B_VR: u8 = 6;
const B_VL: u8 = 7;
const B_HD: u8 = 8;
const B_HU: u8 = 9;

/// What a segment's coefficients are multiplied by: the first and the others.
#[derive(Clone, Copy, Default)]
struct Steps {
    luma: [i32; 2],
    means: [i32; 2],
    chroma: [i32; 2],
}

/// What section 9 says about the frame.
struct Header {
    segments: [Steps; 4],
    /// Loop filter by segment and whether the block is of small ones.
    filters: [[filter::Strength; 2]; 4],
    simple: bool,
    /// The tree of which segment a block is in, when blocks say it.
    segment_tree: Option<[u8; 3]>,
    /// The chance that a block does have coefficients, when blocks say it.
    skips: Option<u8>,
    coefs: Coefs,
    parts: usize,
}

fn read_header(b: &mut Bools<'_>) -> Header {
    // The color space, and that nothing goes out of range: it is seen to anyway.
    b.number(2);
    let mut segment_tree = None;
    let (mut quants, mut levels) = ([0i32; 4], [0i32; 4]);
    let mut absolute = true;
    let segmented = b.flag();
    if segmented {
        let map = b.flag();
        if b.flag() {
            absolute = b.flag();
            quants = [0; 4].map(|_: i32| b.change(7));
            levels = [0; 4].map(|_: i32| b.change(6));
        }
        if map {
            segment_tree = Some([0; 3].map(|_: u8| if b.flag() { b.number(8) as u8 } else { 255 }));
        }
    }
    let simple = b.flag();
    let level = b.number(6);
    let sharpness = b.number(3);
    let (mut intra, mut small) = (0, 0);
    if b.flag() && b.flag() {
        let deltas = [0; 8].map(|_: i32| b.change(6));
        intra = deltas[0];
        small = deltas[4];
        // Said to change them or not, and what is in this frame alone counts.
    }
    let parts = 1usize << b.number(2);
    let base = b.number(7);
    let [y_dc, y2_dc, y2_ac, uv_dc, uv_ac] = [0; 5].map(|_: i32| b.change(4));
    let step = |table: &dyn Fn(usize) -> i32, q: i32, most: i32| table(q.clamp(0, most) as usize);
    let dc = |i: usize| DC_STEPS.get(i).map_or(0, |&v| i32::from(v));
    let ac = |i: usize| AC_STEPS.get(i).map_or(0, |&v| i32::from(v));
    let of_segment = |own: i32, all: i32| match (segmented, absolute) {
        (true, true) => own,
        (true, false) => all + own,
        _ => all,
    };
    let segments = quants.map(|own| {
        let q = of_segment(own, base);
        Steps {
            luma: [step(&dc, q + y_dc, 127), step(&ac, q, 127)],
            means: [
                step(&dc, q + y2_dc, 127) * 2,
                (step(&ac, q + y2_ac, 127) * 155 / 100).max(8),
            ],
            chroma: [step(&dc, q + uv_dc, 117), step(&ac, q + uv_ac, 127)],
        }
    });
    let filters = levels.map(|own| {
        let l = of_segment(own, level) + intra;
        let of = |l: i32| {
            // No filter for the frame is none for any part of it.
            let l = if level == 0 { 0 } else { l };
            filter::Strength::new(l.clamp(0, 63), sharpness)
        };
        [of(l), of(l + small)]
    });
    // Whether what this frame says holds for the next: there is none.
    b.flag();
    let mut coefs = COEFS;
    for (plane, changes) in coefs.iter_mut().zip(&COEF_CHANGES) {
        for (band, changes) in plane.iter_mut().zip(changes) {
            for (near, changes) in band.iter_mut().zip(changes) {
                for (c, &change) in near.iter_mut().zip(changes) {
                    if b.bit(change) {
                        *c = b.number(8) as u8;
                    }
                }
            }
        }
    }
    let skips = b.flag().then(|| b.number(8) as u8);
    Header {
        segments,
        filters,
        simple,
        segment_tree,
        skips,
        coefs,
        parts,
    }
}

/// How 16x16 pixels are predicted.
#[derive(Clone, Copy, Default)]
struct Block {
    segment: u8,
    skip: bool,
    luma: u8,
    chroma: u8,
    small: [u8; 16],
}

/// Section 11: `top` and `left` have the small predictions next to the block.
fn read_block(b: &mut Bools<'_>, h: &Header, top: &mut [u8; 4], left: &mut [u8; 4]) -> Block {
    let mut block = Block::default();
    if let Some([a, low, high]) = h.segment_tree {
        block.segment = if b.bit(a) {
            2 + u8::from(b.bit(high))
        } else {
            u8::from(b.bit(low))
        };
    }
    block.skip = h.skips.is_some_and(|p| b.bit(p));
    block.luma = if !b.bit(145) {
        SMALL
    } else if b.bit(156) {
        if b.bit(128) { TRUE_MOTION } else { HORIZONTAL }
    } else if b.bit(163) {
        VERTICAL
    } else {
        DC
    };
    if block.luma == SMALL {
        for (row, l) in block.small.chunks_mut(4).zip(left.iter_mut()) {
            for (mode, t) in row.iter_mut().zip(top.iter_mut()) {
                *mode = read_small_mode(b, *t, *l);
                *t = *mode;
                *l = *mode;
            }
        }
    } else {
        let like = match block.luma {
            VERTICAL => B_VE,
            HORIZONTAL => B_HE,
            TRUE_MOTION => B_TM,
            _ => B_DC,
        };
        *top = [like; 4];
        *left = [like; 4];
    }
    block.chroma = if !b.bit(142) {
        DC
    } else if !b.bit(114) {
        VERTICAL
    } else if b.bit(183) {
        TRUE_MOTION
    } else {
        HORIZONTAL
    };
    block
}

fn read_small_mode(b: &mut Bools<'_>, top: u8, left: u8) -> u8 {
    let p = SMALL_MODES
        .get(usize::from(top))
        .and_then(|m| m.get(usize::from(left)))
        .unwrap_or(&[128; 9]);
    if !b.bit(p[0]) {
        B_DC
    } else if !b.bit(p[1]) {
        B_TM
    } else if !b.bit(p[2]) {
        B_VE
    } else if !b.bit(p[3]) {
        if !b.bit(p[4]) {
            B_HE
        } else if !b.bit(p[5]) {
            B_RD
        } else {
            B_VR
        }
    } else if !b.bit(p[6]) {
        B_LD
    } else if !b.bit(p[7]) {
        B_VL
    } else if !b.bit(p[8]) {
        B_HD
    } else {
        B_HU
    }
}

const ZIGZAG: [u8; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];
const BANDS: [u8; 17] = [0, 1, 2, 3, 6, 4, 5, 6, 6, 6, 6, 6, 6, 6, 6, 7, 0];

/// Section 13: the coefficients of 4x4 pixels from `first` on. Says how far they went.
fn read_coefs(
    b: &mut Bools<'_>,
    plane: &[[[u8; 11]; 3]; 8],
    near: u8,
    steps: [i32; 2],
    first: usize,
    out: &mut [i32; 16],
) -> usize {
    let at = |n: usize, near: usize| -> &[u8; 11] {
        let band = BANDS.get(n).map_or(0, |&b| usize::from(b));
        let p = plane.get(band).and_then(|b| b.get(near));
        p.unwrap_or(&[0; 11])
    };
    let mut p = at(first, usize::from(near));
    let mut n = first;
    while n < 16 {
        if !b.bit(p[0]) {
            return n;
        }
        while !b.bit(p[1]) {
            n += 1;
            if n == 16 {
                return 16;
            }
            p = at(n, 0);
        }
        let v = if b.bit(p[2]) { read_large(b, p) } else { 1 };
        let v = if b.flag() { -v } else { v };
        let place = ZIGZAG.get(n).map_or(0, |&z| usize::from(z));
        if let Some(o) = out.get_mut(place) {
            // Sixteen bits are kept of it, which only a file that means harm needs more than.
            *o = i32::from((v * if n > 0 { steps[1] } else { steps[0] }) as i16);
        }
        n += 1;
        p = at(n, if v.abs() == 1 { 1 } else { 2 });
    }
    16
}

fn read_large(b: &mut Bools<'_>, p: &[u8; 11]) -> i32 {
    if !b.bit(p[3]) {
        return if !b.bit(p[4]) {
            2
        } else {
            3 + i32::from(b.bit(p[5]))
        };
    }
    if !b.bit(p[6]) {
        if !b.bit(p[7]) {
            return 5 + i32::from(b.bit(159));
        }
        let two = i32::from(b.bit(165));
        return 7 + 2 * two + i32::from(b.bit(145));
    }
    let (from, bits): (i32, &[u8]) = if !b.bit(p[8]) {
        if !b.bit(p[9]) {
            (11, &[173, 148, 140])
        } else {
            (19, &[176, 155, 140, 135])
        }
    } else if !b.bit(p[10]) {
        (35, &[180, 157, 141, 134, 130])
    } else {
        (67, &[254, 254, 243, 230, 196, 177, 153, 140, 133, 130, 129])
    };
    from + bits.iter().fold(0, |v, &c| v << 1 | i32::from(b.bit(c)))
}

/// Section 14.3: the first coefficients of sixteen small blocks out of their own.
fn undo_means(c: &[i32; 16]) -> [i32; 16] {
    let mut t = [0i32; 16];
    let [a, b, d, e] = quarters(c);
    for (i, (((a, b), d), e)) in a.into_iter().zip(b).zip(d).zip(e).enumerate() {
        let (s, u, v, w) = (a + e, b + d, b - d, a - e);
        for (row, x) in [s + u, w + v, s - u, w - v].into_iter().enumerate() {
            if let Some(o) = t.get_mut(row * 4 + i) {
                *o = x;
            }
        }
    }
    let mut out = [0; 16];
    for (o, r) in out.chunks_mut(4).zip(t.chunks(4)) {
        if let (&[a, b, d, e], [w, x, y, z]) = (r, o) {
            let a = a + 3;
            let (s, u, v, q) = (a + e, b + d, b - d, a - e);
            *w = (s + u) >> 3;
            *x = (q + v) >> 3;
            *y = (s - u) >> 3;
            *z = (q - v) >> 3;
        }
    }
    out
}

fn quarters(c: &[i32; 16]) -> [[i32; 4]; 4] {
    let [a, b, d, e, f, g, h, i, j, k, l, m, n, o, p, q] = *c;
    [[a, b, d, e], [f, g, h, i], [j, k, l, m], [n, o, p, q]]
}

#[inline]
fn one_dimension(a: i32, b: i32, c: i32, d: i32) -> [i32; 4] {
    let most = |v: i32| (v.wrapping_mul(20091) >> 16) + v;
    let half = |v: i32| v.wrapping_mul(35468) >> 16;
    let (s, u) = (a + c, a - c);
    let (v, w) = (half(b) - most(d), most(b) + half(d));
    [s + w, u + v, u - v, s - w]
}

/// Section 14.4: what the coefficients add to the 4x4 pixels at `at`.
fn add_block(c: &[i32; 16], plane: &mut Plane, at: usize) {
    let mut t = [[0i32; 4]; 4];
    let [a, b, d, e] = quarters(c);
    for ((((o, a), b), d), e) in t.iter_mut().zip(a).zip(b).zip(d).zip(e) {
        *o = one_dimension(a, b, d, e);
    }
    let [a, b, d, e] = t;
    let mut at = at;
    for y in 0..4 {
        let of = |t: &[i32; 4]| t.get(y).copied().unwrap_or(0);
        let row = one_dimension(of(&a) + 4, of(&b), of(&d), of(&e));
        for (p, v) in plane.px.iter_mut().skip(at).zip(row) {
            *p = clamp(i32::from(*p) + (v >> 3));
        }
        at += plane.stride;
    }
}

fn clamp(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

/// The samples of one plane, with a row above and a column to the left of the picture
/// that hold what is predicted from there, and room for more to the right.
pub(super) struct Plane {
    pub(super) px: Vec<u8>,
    pub(super) stride: usize,
}

impl Plane {
    fn new(width: usize, height: usize, budget: &mut Budget) -> Result<Self, DecodeError> {
        let stride = width + 1 + 4;
        let mut px = budget.zeroed(stride * (height + 1))?;
        for (y, row) in px.chunks_mut(stride).enumerate() {
            if y == 0 {
                row.fill(127);
            } else if let Some(first) = row.first_mut() {
                *first = 129;
            }
        }
        Ok(Plane { px, stride })
    }

    /// Where the sample at `x`, `y` is.
    pub(super) fn at(&self, x: usize, y: usize) -> usize {
        (y + 1) * self.stride + x + 1
    }

    #[inline]
    fn get(&self, i: usize) -> u8 {
        self.px.get(i).copied().unwrap_or(0)
    }

    fn row(&mut self, at: usize, len: usize) -> &mut [u8] {
        self.px.get_mut(at..at + len).unwrap_or_default()
    }

    /// Section 12.2 and 12.3: `size` pixels each way at `at`, from those around them.
    fn predict(&mut self, at: usize, size: usize, mode: u8, first: (bool, bool)) {
        let up = at - self.stride;
        match mode {
            VERTICAL => {
                for y in 0..size {
                    self.px.copy_within(up..up + size, at + y * self.stride);
                }
            }
            HORIZONTAL => {
                for y in 0..size {
                    let i = at + y * self.stride;
                    let left = self.get(i - 1);
                    self.row(i, size).fill(left);
                }
            }
            TRUE_MOTION => {
                let corner = i32::from(self.get(up - 1));
                for y in 0..size {
                    let i = at + y * self.stride;
                    let by = i32::from(self.get(i - 1)) - corner;
                    for x in 0..size {
                        let v = clamp(i32::from(self.get(up + x)) + by);
                        if let Some(p) = self.px.get_mut(i + x) {
                            *p = v;
                        }
                    }
                }
            }
            _ => {
                let (first_column, first_row) = first;
                let (mut sum, mut many) = (0u32, 0u32);
                if !first_row {
                    sum += (0..size).map(|x| u32::from(self.get(up + x))).sum::<u32>();
                    many += size as u32;
                }
                if !first_column {
                    let left = (0..size).map(|y| self.get(at + y * self.stride - 1));
                    sum += left.map(u32::from).sum::<u32>();
                    many += size as u32;
                }
                let mean = (sum + many / 2).checked_div(many).unwrap_or(128) as u8;
                for y in 0..size {
                    self.row(at + y * self.stride, size).fill(mean);
                }
            }
        }
    }

    /// Section 12.3: 4x4 pixels at `at`; `right` is what is above and to the right.
    fn predict_small(&mut self, at: usize, mode: u8, right: [u8; 4]) {
        let up = at - self.stride;
        let get = |i: usize| i32::from(self.get(i));
        let x = get(up - 1);
        let [a, b, c, d] = [get(up), get(up + 1), get(up + 2), get(up + 3)];
        let [e, f, g, h] = right.map(i32::from);
        let s = self.stride;
        let left = [at, at + s, at + 2 * s, at + 3 * s].map(|i| get(i - 1));
        let [i, j, k, l] = left;
        let two = |a: i32, b: i32| (a + b + 1) >> 1;
        let three = |a: i32, b: i32, c: i32| (a + 2 * b + c + 2) >> 2;
        let p: [[i32; 4]; 4] = match mode {
            B_TM => left.map(|l| [a, b, c, d].map(|t| i32::from(clamp(l + t - x)))),
            B_VE => {
                [[
                    three(x, a, b),
                    three(a, b, c),
                    three(b, c, d),
                    three(c, d, e),
                ]; 4]
            }
            B_HE => [
                three(x, i, j),
                three(i, j, k),
                three(j, k, l),
                three(k, l, l),
            ]
            .map(|v| [v; 4]),
            B_LD => {
                let [n, o, p] = [three(a, b, c), three(b, c, d), three(c, d, e)];
                let [q, r, t] = [three(d, e, f), three(e, f, g), three(f, g, h)];
                [
                    [n, o, p, q],
                    [o, p, q, r],
                    [p, q, r, t],
                    [q, r, t, three(g, h, h)],
                ]
            }
            B_RD => {
                let [n, o, p] = [three(l, k, j), three(k, j, i), three(j, i, x)];
                let [q, r, t] = [three(i, x, a), three(x, a, b), three(a, b, c)];
                let u = three(b, c, d);
                [[q, r, t, u], [p, q, r, t], [o, p, q, r], [n, o, p, q]]
            }
            B_VR => {
                let first = [two(x, a), two(a, b), two(b, c), two(c, d)];
                let second = [
                    three(i, x, a),
                    three(x, a, b),
                    three(a, b, c),
                    three(b, c, d),
                ];
                let ([n, o, p, _], [q, r, t, _]) = (first, second);
                [
                    first,
                    second,
                    [three(j, i, x), n, o, p],
                    [three(k, j, i), q, r, t],
                ]
            }
            B_VL => {
                let [n, o, p, q] = [two(a, b), two(b, c), two(c, d), two(d, e)];
                let [r, t, u] = [three(a, b, c), three(b, c, d), three(c, d, e)];
                let v = three(d, e, f);
                [
                    [n, o, p, q],
                    [r, t, u, v],
                    [o, p, q, three(e, f, g)],
                    [t, u, v, three(f, g, h)],
                ]
            }
            B_HD => {
                let [n, o] = [two(i, x), three(i, x, a)];
                let [p, q] = [two(j, i), three(j, i, x)];
                let [r, t] = [two(k, j), three(k, j, i)];
                [
                    [n, o, three(x, a, b), three(a, b, c)],
                    [p, q, n, o],
                    [r, t, p, q],
                    [two(l, k), three(l, k, j), r, t],
                ]
            }
            B_HU => {
                let [n, o] = [two(i, j), three(i, j, k)];
                let [p, q] = [two(j, k), three(j, k, l)];
                let [r, t] = [two(k, l), three(k, l, l)];
                [[n, o, p, q], [p, q, r, t], [r, t, l, l], [l; 4]]
            }
            _ => [[(a + b + c + d + i + j + k + l + 4) >> 3; 4]; 4],
        };
        for (y, line) in p.into_iter().enumerate() {
            for (o, v) in self.row(at + y * s, 4).iter_mut().zip(line) {
                *o = v as u8;
            }
        }
    }
}

/// A picture as three planes, the last two half as wide and high.
pub(super) struct Planes {
    pub(super) width: usize,
    pub(super) height: usize,
    /// How many rows came of a picture that may be cut off.
    pub(super) came: usize,
    pub(super) y: Plane,
    pub(super) u: Plane,
    pub(super) v: Plane,
}

/// The size a `VP8 ` chunk says.
pub(super) fn size(data: &[u8]) -> Result<(u32, u32), DecodeError> {
    let (head, _) = data
        .split_first_chunk::<10>()
        .ok_or(DecodeError::Truncated)?;
    let [tag, _, _, m0, m1, m2, w0, w1, h0, h1] = *head;
    if tag & 1 != 0 {
        return Err(DecodeError::Malformed("WebP without a key frame"));
    }
    if [m0, m1, m2] != [0x9d, 0x01, 0x2a] {
        return Err(DecodeError::Malformed("WebP lossy mark"));
    }
    let of = |a, b| u32::from(u16::from_le_bytes([a, b]) & 0x3fff);
    Ok((of(w0, w1), of(h0, h1)))
}

/// Which of the small blocks next to a block had coefficients.
#[derive(Clone, Copy, Default)]
struct Near {
    luma: [u8; 4],
    chroma: [[u8; 2]; 2],
    means: u8,
}

/// The picture of a `VP8 ` chunk.
pub(super) fn decode(data: &[u8], budget: &mut Budget) -> Result<Planes, DecodeError> {
    let (w, h) = size(data)?;
    budget.check_dims(u64::from(w), u64::from(h))?;
    let (width, height) = (w as usize, h as usize);
    let tag = crate::le32(data, 0) & 0xff_ffff;
    let rest = data.get(10..).unwrap_or(&[]);
    let first = (tag >> 5) as usize;
    let (head, rest) = rest.split_at_checked(first).ok_or(DecodeError::Truncated)?;
    let mut b = Bools::new(head);
    let header = read_header(&mut b);
    b.check()?;

    // The sizes of the parts but the last, then the parts.
    let (sizes, mut rest) = rest
        .split_at_checked(3 * (header.parts - 1))
        .ok_or(DecodeError::Truncated)?;
    let mut parts = Vec::with_capacity(header.parts);
    for s in sizes.chunks(3) {
        let size = s.iter().rev().fold(0, |n, &b| n << 8 | usize::from(b));
        let (part, after) = rest.split_at(size.min(rest.len()));
        parts.push(Bools::new(part));
        rest = after;
    }
    parts.push(Bools::new(rest));

    let (across, down) = (width.div_ceil(16), height.div_ceil(16));
    let mut planes = Planes {
        width,
        height,
        came: height,
        y: Plane::new(across * 16, down * 16, budget)?,
        u: Plane::new(across * 8, down * 8, budget)?,
        v: Plane::new(across * 8, down * 8, budget)?,
    };
    let mut top_modes = budget.zeroed_of::<[u8; 4]>(across)?;
    let mut top = budget.zeroed_of::<Near>(across)?;
    let mut strengths = budget.zeroed_of::<filter::Strength>(across * down)?;
    for (y, strengths) in strengths.chunks_mut(across).enumerate() {
        let part = parts
            .get_mut(y & (header.parts - 1))
            .ok_or(DecodeError::Truncated)?;
        let (mut left_modes, mut left) = ([B_DC; 4], Near::default());
        let above = top_modes.iter_mut().zip(top.iter_mut());
        for (x, ((modes, top), strength)) in above.zip(strengths).enumerate() {
            let block = read_block(&mut b, &header, modes, &mut left_modes);
            let mut c = Coefficients::default();
            if block.skip {
                let means = |n: &Near| if block.luma == SMALL { n.means } else { 0 };
                *top = Near {
                    means: means(top),
                    ..Near::default()
                };
                left = Near {
                    means: means(&left),
                    ..Near::default()
                };
            } else {
                c.read(part, &header, &block, top, &mut left);
            }
            draw(&mut planes, &block, &c, (x, y), x + 1 == across);
            let small = block.luma == SMALL;
            let by = header.filters.get(usize::from(block.segment));
            let by = by.map_or(Default::default(), |s| if small { s[1] } else { s[0] });
            *strength = by.inside(small || c.any);
        }
        if let Err(e) = b.check().and_then(|()| part.check()) {
            if y == 0 {
                return Err(e);
            }
            planes.came = y * 16;
            break;
        }
    }
    filter::run(&mut planes, &strengths, across, header.simple);
    Ok(planes)
}

/// The coefficients of 16x16 pixels: sixteen small blocks of luma, four of each chroma.
#[derive(Default)]
struct Coefficients {
    any: bool,
    luma: [[i32; 16]; 16],
    chroma: [[[i32; 16]; 4]; 2],
}

impl Coefficients {
    fn read(
        &mut self,
        b: &mut Bools<'_>,
        h: &Header,
        block: &Block,
        top: &mut Near,
        left: &mut Near,
    ) {
        let steps = h.segments.get(usize::from(block.segment));
        let steps = steps.copied().unwrap_or_default();
        let (mut plane, mut first) = (&h.coefs[3], 0);
        if block.luma != SMALL {
            let mut means = [0; 16];
            let near = top.means + left.means;
            let far = read_coefs(b, &h.coefs[1], near, steps.means, 0, &mut means);
            top.means = u8::from(far > 0);
            left.means = top.means;
            for (c, m) in self.luma.iter_mut().zip(undo_means(&means)) {
                c[0] = m;
                self.any |= m != 0;
            }
            (plane, first) = (&h.coefs[0], 1);
        }
        for (row, l) in self.luma.chunks_mut(4).zip(&mut left.luma) {
            for (c, t) in row.iter_mut().zip(&mut top.luma) {
                let far = read_coefs(b, plane, *t + *l, steps.luma, first, c);
                *t = u8::from(far > first);
                *l = *t;
                self.any |= far > first;
            }
        }
        let sides = top.chroma.iter_mut().zip(&mut left.chroma);
        for (blocks, (top, left)) in self.chroma.iter_mut().zip(sides) {
            for (row, l) in blocks.chunks_mut(2).zip(left) {
                for (c, t) in row.iter_mut().zip(top.iter_mut()) {
                    let far = read_coefs(b, &h.coefs[2], *t + *l, steps.chroma, 0, c);
                    *t = u8::from(far > 0);
                    *l = *t;
                    self.any |= far > 0;
                }
            }
        }
    }
}

fn draw(planes: &mut Planes, block: &Block, c: &Coefficients, at: (usize, usize), last: bool) {
    let (x, y) = at;
    let edges = (x == 0, y == 0);
    let luma = &mut planes.y;
    let start = luma.at(x * 16, y * 16);
    if block.luma == SMALL {
        let up = start - luma.stride;
        // Above and to the right of the block. The rows below the first have it too: what
        // is next to them is not there yet.
        let beyond = if last && y > 0 {
            [luma.get(up + 15); 4]
        } else {
            [16, 17, 18, 19].map(|i| luma.get(up + i))
        };
        for (i, (&mode, c)) in block.small.iter().zip(&c.luma).enumerate() {
            let at = start + (i >> 2) * 4 * luma.stride + (i & 3) * 4;
            let above = at - luma.stride;
            let right = if i & 3 == 3 {
                beyond
            } else {
                [4, 5, 6, 7].map(|i| luma.get(above + i))
            };
            luma.predict_small(at, mode, right);
            if c.iter().any(|&c| c != 0) {
                add_block(c, luma, at);
            }
        }
    } else {
        luma.predict(start, 16, block.luma, edges);
        for (i, c) in c.luma.iter().enumerate() {
            if c.iter().any(|&c| c != 0) {
                let at = start + (i >> 2) * 4 * luma.stride + (i & 3) * 4;
                add_block(c, luma, at);
            }
        }
    }
    for (plane, blocks) in [&mut planes.u, &mut planes.v].into_iter().zip(&c.chroma) {
        let start = plane.at(x * 8, y * 8);
        plane.predict(start, 8, block.chroma, edges);
        for (i, c) in blocks.iter().enumerate() {
            if c.iter().any(|&c| c != 0) {
                let at = start + (i >> 1) * 4 * plane.stride + (i & 1) * 4;
                add_block(c, plane, at);
            }
        }
    }
}
