//! `filter` on what is drawn: the effects of a `<filter>` one after the other (Filter Effects
//! 1, section 9), and the functions that CSS has for the usual ones.
//!
//! Every step makes a picture as large as the filter's region, of whole pixels, from ones that
//! were made before. A filter with a step that is not drawn here (`feImage`, the two that
//! light a surface) is left out as a whole, and the element drawn as if it had none.

use std::collections::BTreeMap;
use std::rc::Rc;

use super::doc::El;
use super::fixed::{Q, sincos};
use super::geom::p;
use super::noise::Noise;
use super::over::region;
use super::paint::{Layer, div255};
use super::render::{Box4, Env, Renderer, to255};
use super::style;
use super::values::{Color, number_list, parse_color, parse_fraction, parse_length, parse_number};
use crate::{DecodeError, blur};

/// The most steps of one filter.
const MAX_STEPS: usize = 64;
/// The most pictures that one step puts on each other.
const MAX_MERGED: usize = 32;
/// The widest blur, in pixels.
const MAX_DEVIATION: i64 = 300;

/// A picture that a step made: colours times how solid they are, in rows as wide as the room.
struct Pic {
    px: Vec<u8>,
    /// Its numbers are of light and not of what a screen is told.
    linear: bool,
}

/// Pixels of the canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Room {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
}

impl Room {
    fn w(&self) -> usize {
        self.x1 - self.x0
    }

    fn pixels(&self) -> usize {
        self.w() * (self.y1 - self.y0)
    }
}

/// Four rows and a column more, for colours in `0..=255`.
type Table = [[Q; 5]; 4];

/// What a step does.
enum Step {
    Flood([u8; 4]),
    Move(i64, i64),
    Blur(Q, Q),
    Colors(Box<Table>),
    Curves(Box<[[u8; 256]; 4]>),
    Join(Join),
    Merge(Vec<Rc<Pic>>),
    Thick {
        grows: bool,
        x: i64,
        y: i64,
    },
    Shadow {
        by: (i64, i64),
        blur: (Q, Q),
        color: [u8; 4],
    },
    Noise(Box<Noise>),
    Push {
        by: (Q, Q),
        from: [usize; 2],
    },
    Tile(Room),
}

/// How two pictures become one.
#[derive(Clone, Copy)]
enum Join {
    Over,
    In,
    Out,
    Atop,
    Xor,
    Lighter,
    Sum([Q; 4]),
    Multiply,
    Screen,
    Darken,
    Lighten,
    Overlay,
    HardLight,
    Difference,
    Exclusion,
}

/// How much light there is for what a screen is told, of 65535 (sRGB).
const LIGHT: [u16; 256] = [
    0, 20, 40, 60, 80, 99, 119, 139, 159, 179, 199, 219, 241, 264, 288, 313, 340, 367, 396, 427,
    458, 491, 526, 562, 599, 637, 677, 718, 761, 805, 851, 898, 947, 997, 1048, 1101, 1156, 1212,
    1270, 1330, 1391, 1453, 1517, 1583, 1651, 1720, 1790, 1863, 1937, 2013, 2090, 2170, 2250, 2333,
    2418, 2504, 2592, 2681, 2773, 2866, 2961, 3058, 3157, 3258, 3360, 3464, 3570, 3678, 3788, 3900,
    4014, 4129, 4247, 4366, 4488, 4611, 4736, 4864, 4993, 5124, 5257, 5392, 5530, 5669, 5810, 5953,
    6099, 6246, 6395, 6547, 6700, 6856, 7014, 7174, 7335, 7500, 7666, 7834, 8004, 8177, 8352, 8528,
    8708, 8889, 9072, 9258, 9445, 9635, 9828, 10022, 10219, 10417, 10619, 10822, 11028, 11235,
    11446, 11658, 11873, 12090, 12309, 12530, 12754, 12980, 13209, 13440, 13673, 13909, 14146,
    14387, 14629, 14874, 15122, 15371, 15623, 15878, 16135, 16394, 16656, 16920, 17187, 17456,
    17727, 18001, 18277, 18556, 18837, 19121, 19407, 19696, 19987, 20281, 20577, 20876, 21177,
    21481, 21787, 22096, 22407, 22721, 23038, 23357, 23678, 24002, 24329, 24658, 24990, 25325,
    25662, 26001, 26344, 26688, 27036, 27386, 27739, 28094, 28452, 28813, 29176, 29542, 29911,
    30282, 30656, 31033, 31412, 31794, 32179, 32567, 32957, 33350, 33745, 34143, 34544, 34948,
    35355, 35764, 36176, 36591, 37008, 37429, 37852, 38278, 38706, 39138, 39572, 40009, 40449,
    40891, 41337, 41785, 42236, 42690, 43147, 43606, 44069, 44534, 45002, 45473, 45947, 46423,
    46903, 47385, 47871, 48359, 48850, 49344, 49841, 50341, 50844, 51349, 51858, 52369, 52884,
    53401, 53921, 54445, 54971, 55500, 56032, 56567, 57105, 57646, 58190, 58737, 59287, 59840,
    60396, 60955, 61517, 62082, 62650, 63221, 63795, 64372, 64952, 65535,
];

/// The colours of a picture in the other way to count them.
fn converted(pic: &Pic) -> Vec<u8> {
    let table: [u8; 256] = std::array::from_fn(|i| {
        if pic.linear {
            // The nearest that has this much light.
            let v = (i * 257) as u16;
            let at = LIGHT.partition_point(|l| *l < v).min(255);
            let below = at.saturating_sub(1);
            let far = |n: usize| LIGHT.get(n).map_or(u16::MAX, |l| l.abs_diff(v));
            (if far(below) < far(at) { below } else { at }) as u8
        } else {
            LIGHT
                .get(i)
                .map_or(0, |l| ((u32::from(*l) + 128) / 257) as u8)
        }
    });
    let mut px = pic.px.clone();
    for q in px.as_chunks_mut::<4>().0 {
        let [r, g, b, a] = *q;
        if a == 0 {
            continue;
        }
        let one = |c: u8| {
            let whole = whole(c, a);
            div255(u32::from(table.get(whole).copied().unwrap_or(0)) * u32::from(a)) as u8
        };
        *q = [one(r), one(g), one(b), a];
    }
    px
}

/// A colour that is not times how solid it is.
fn whole(c: u8, a: u8) -> usize {
    let a = usize::from(a.max(1));
    ((usize::from(c) * 255 + a / 2) / a).min(255)
}

fn times(c: [u8; 4]) -> [u8; 4] {
    let a = u32::from(c[3]);
    [c[0], c[1], c[2], 255].map(|v| div255(u32::from(v) * a) as u8)
}

fn unit_table() -> Table {
    let mut t = [[Q::ZERO; 5]; 4];
    for (i, row) in t.iter_mut().enumerate() {
        for (j, v) in row.iter_mut().enumerate() {
            *v = if i == j { Q::ONE } else { Q::ZERO };
        }
    }
    t
}

/// A table for the colours alone, from its nine numbers.
fn table_of(nine: [Q; 9]) -> Table {
    let mut t = unit_table();
    for (row, from) in t.iter_mut().zip(nine.as_chunks::<3>().0) {
        for (v, n) in row.iter_mut().zip(from) {
            *v = *n;
        }
    }
    t
}

fn milli(n: i64) -> Q {
    Q::ratio(n, 1000)
}

/// How much each colour counts for how light it is.
const LUMA: [i64; 3] = [213, 715, 72];

/// `feColorMatrix type=saturate`: `s` of the colours and the rest grey.
fn saturate(s: Q) -> Table {
    table_of(std::array::from_fn(|i| {
        let grey = milli(LUMA.get(i % 3).copied().unwrap_or(0)) * (Q::ONE - s);
        if i % 4 == 0 { grey + s } else { grey }
    }))
}

/// `feColorMatrix type=hueRotate`, by degrees.
fn turn(degrees: Q) -> Table {
    let (sin, cos) = sincos(super::fixed::deg_to_rad(degrees));
    const COS: [i64; 9] = [787, -715, -72, -213, 285, -72, -213, -715, 928];
    const SIN: [i64; 9] = [-213, -715, 928, 143, 140, -283, -787, 715, 72];
    table_of(std::array::from_fn(|i| {
        let of = |t: &[i64; 9]| milli(t.get(i).copied().unwrap_or(0));
        milli(LUMA.get(i % 3).copied().unwrap_or(0)) + cos * of(&COS) + sin * of(&SIN)
    }))
}

/// Every colour times `by` and `more` of it added.
fn each(by: Q, more: Q) -> Table {
    let mut t = unit_table();
    for (i, row) in t.iter_mut().take(3).enumerate() {
        for (j, v) in row.iter_mut().enumerate() {
            *v = match j {
                4 => more,
                j if i == j => by,
                _ => Q::ZERO,
            };
        }
    }
    t
}

fn sepia(by: Q) -> Table {
    const FULL: [i64; 9] = [393, 769, 189, 349, 686, 168, 272, 534, 131];
    let left = Q::ONE - by;
    table_of(std::array::from_fn(|i| {
        let own = if i % 4 == 0 { left } else { Q::ZERO };
        milli(FULL.get(i).copied().unwrap_or(0)) * by + own
    }))
}

fn faded(by: Q) -> Table {
    let mut t = unit_table();
    let [_, _, _, [_, _, _, a, _]] = &mut t;
    *a = by;
    t
}

/// A picture with its colours put through a table.
fn colored(px: &mut [u8], t: &Table) {
    for q in px.as_chunks_mut::<4>().0 {
        let [r, g, b, a] = *q;
        let was = [r, g, b].map(|c| whole(c, a) as i64);
        let was = [was[0], was[1], was[2], i64::from(a), 255];
        let mut made = [0u8; 4];
        for (m, row) in made.iter_mut().zip(t) {
            let sum: i64 = row
                .iter()
                .zip(was)
                .map(|(k, v)| k.0.clamp(-FAR, FAR) * v)
                .sum();
            *m = ((sum + (1 << 15)) >> 16).clamp(0, 255) as u8;
        }
        *q = times(made);
    }
}

/// The most that a number of a table counts for.
const FAR: i64 = 1 << 32;

/// Boxes for a blur, or how much of a pixel its neighbours get where it is a slight one.
enum Soft {
    Boxes(blur::Boxes),
    Little(u32),
    Not,
}

fn soft(deviation: Q) -> Soft {
    let s = deviation.0.clamp(0, MAX_DEVIATION << 16);
    // d = s * 3 * sqrt(2 pi) / 4 + 1/2.
    let d = usize::try_from((s * 187_997 / 100_000 + (1 << 15)) >> 16).unwrap_or(0);
    if let Some(b) = blur::boxes(d) {
        return Soft::Boxes(b);
    }
    // Three pixels that are as wide apart as the curve is: half its variance to each side.
    match (s * s) >> 25 {
        0 => Soft::Not,
        n => Soft::Little(u32::try_from(n.min(77)).unwrap_or(0)),
    }
}

fn soften(line: &mut [u32], scratch: &mut Vec<u32>, by: &Soft) {
    match by {
        Soft::Boxes(b) => blur::line(line, scratch, b),
        Soft::Little(k) => {
            let mut before = 0;
            let mut all = line.iter_mut().peekable();
            while let Some(v) = all.next() {
                let was = *v;
                let after = all.peek().map_or(0, |n| **n);
                *v = (was * (256 - 2 * k) + (before + after) * k + 128) >> 8;
                before = was;
            }
        }
        Soft::Not => {}
    }
}

fn blurred(px: &mut [u8], w: usize, (sx, sy): (Q, Q)) {
    let (sx, sy) = (soft(sx), soft(sy));
    if matches!((&sx, &sy), (Soft::Not, Soft::Not)) {
        return;
    }
    let mut plane = vec![0u32; px.len() / 4];
    let mut scratch = Vec::new();
    for channel in 0..4 {
        for (v, q) in plane.iter_mut().zip(px.as_chunks::<4>().0) {
            *v = u32::from(q.get(channel).copied().unwrap_or(0)) << 8;
        }
        blur::rows(&mut plane, w, |row| soften(row, &mut scratch, &sx));
        blur::columns(&mut plane, w, |column| soften(column, &mut scratch, &sy));
        for (q, v) in px.as_chunks_mut::<4>().0.iter_mut().zip(&plane) {
            if let Some(q) = q.get_mut(channel) {
                *q = ((v + 128) >> 8).min(255) as u8;
            }
        }
    }
    // Rounding can leave a colour a little over how solid it is.
    for q in px.as_chunks_mut::<4>().0 {
        let a = q[3];
        *q = q.map(|c| c.min(a));
    }
}

/// The pixel at a place, and nothing outside.
fn at(px: &[u8], w: usize, x: i64, y: i64) -> [u8; 4] {
    let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
        return [0; 4];
    };
    if x >= w {
        return [0; 4];
    }
    let found = px
        .as_chunks::<4>()
        .0
        .get(y.saturating_mul(w).saturating_add(x));
    found.copied().unwrap_or_default()
}

fn moved(px: &[u8], out: &mut [u8], w: usize, (dx, dy): (i64, i64)) {
    for (i, q) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        *q = at(px, w, (i % w) as i64 - dx, (i / w) as i64 - dy);
    }
}

/// `a` on `b`, both times how solid they are.
fn joined(how: Join, a: [u8; 4], b: [u8; 4]) -> [u8; 4] {
    let (sa, sb) = (i64::from(a[3]), i64::from(b[3]));
    let mut out = [0u8; 4];
    for (i, (o, (a, b))) in out.iter_mut().zip(a.into_iter().zip(b)).enumerate() {
        let (a, b) = (i64::from(a), i64::from(b));
        let part = |x: i64, y: i64| (x * y + 127) / 255;
        let over = a + part(b, 255 - sa);
        // What both have that the other has not.
        let rest = part(a, 255 - sb) + part(b, 255 - sa);
        let light = |a: i64, sa: i64, b: i64, sb: i64| {
            if 2 * a <= sa {
                2 * part(a, b)
            } else {
                part(sa, sb) - 2 * part(sa - a, sb - b)
            }
        };
        let v = match how {
            _ if i == 3
                && !matches!(
                    how,
                    Join::In | Join::Out | Join::Atop | Join::Xor | Join::Lighter | Join::Sum(_)
                ) =>
            {
                over
            }
            Join::Over => over,
            Join::In => part(a, sb),
            Join::Out => part(a, 255 - sb),
            Join::Atop => part(a, sb) + part(b, 255 - sa),
            Join::Xor => rest,
            Join::Lighter => a + b,
            Join::Sum(k) => {
                let [k1, k2, k3, k4] = k.map(|k| k.0.clamp(-FAR, FAR));
                (k1 * a * b / 255 + k2 * a + k3 * b + k4 * 255 + (1 << 15)) >> 16
            }
            Join::Multiply => rest + part(a, b),
            Join::Screen => a + b - part(a, b),
            Join::Darken => over.min(b + part(a, 255 - sb)),
            Join::Lighten => over.max(b + part(a, 255 - sb)),
            Join::Overlay => rest + light(b, sb, a, sa),
            Join::HardLight => rest + light(a, sa, b, sb),
            Join::Difference => a + b - 2 * part(a, sb).min(part(b, sa)),
            Join::Exclusion => a + b - 2 * part(a, b),
        };
        *o = v.clamp(0, 255) as u8;
    }
    let solid = out[3];
    out.map(|c| c.min(solid))
}

/// The most or the least of what is within `r` of each value of a line.
fn thickened(line: &mut [u32], scratch: &mut Vec<u32>, (r, grows): (usize, bool)) {
    scratch.clear();
    // Nothing is outside.
    scratch.resize(r, 0);
    scratch.extend_from_slice(line);
    scratch.resize(line.len() + 2 * r, 0);
    for (v, near) in line.iter_mut().zip(scratch.windows(2 * r + 1)) {
        let found = if grows {
            near.iter().max()
        } else {
            near.iter().min()
        };
        *v = found.copied().unwrap_or(0);
    }
}

/// A word or a function with its brackets, from a list that spaces are between.
fn words(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut start) = (0u32, None);
    for (i, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            c if c.is_ascii_whitespace() && depth == 0 => {
                out.extend(start.take().and_then(|s| text.get(s..i)));
                continue;
            }
            _ => {}
        }
        start = start.or(Some(i));
    }
    out.extend(start.and_then(|s| text.get(s..)));
    out
}

/// An angle in degrees.
fn angle(v: &str) -> Option<Q> {
    let v = v.trim();
    for (unit, n, d) in [
        ("grad", 9, 10),
        ("rad", 57_296, 1000),
        ("turn", 360, 1),
        ("deg", 1, 1),
    ] {
        if let Some(v) = v.strip_suffix(unit) {
            return Some(parse_number(v)?.scale(n, d));
        }
    }
    parse_number(v).filter(|v| *v == Q::ZERO)
}

/// `in`, `in2` and the like, in the space that a step counts in.
struct Made {
    named: BTreeMap<String, Rc<Pic>>,
    last: Option<Rc<Pic>>,
    source: Rc<Pic>,
}

/// Where a filter is done, and how its numbers become pixels.
struct Place<'e> {
    env: &'e Env,
    bb: Option<Box4>,
    of: Box4,
    room: Room,
    in_box: bool,
}

impl Place<'_> {
    /// Lengths along x and y, in pixels.
    fn sizes(&self, x: Q, y: Q) -> (Q, Q) {
        let m = &self.env.ctm;
        let (x, y) = self.said(x, y);
        (x * Q::hypot(m.a, m.b), y * Q::hypot(m.c, m.d))
    }

    /// What a pair of numbers is in the space of the element.
    fn said(&self, x: Q, y: Q) -> (Q, Q) {
        match self.bb {
            Some((_, _, w, h)) if self.in_box => (x * w, y * h),
            _ => (x, y),
        }
    }

    /// A way to go, in whole pixels.
    fn way(&self, x: Q, y: Q) -> (i64, i64) {
        let m = &self.env.ctm;
        let (x, y) = self.said(x, y);
        ((m.a * x + m.c * y).round(), (m.b * x + m.d * y).round())
    }
}

fn number(el: &El, name: &str, usual: Q) -> Q {
    el.attr(name).and_then(parse_number).unwrap_or(usual)
}

/// One number or two, the second as the first.
fn pair(el: &El, name: &str) -> (Q, Q) {
    let all = el.attr(name).map(number_list).unwrap_or_default();
    let first = all.first().copied().unwrap_or(Q::ZERO);
    (first, all.get(1).copied().unwrap_or(first))
}

impl Renderer<'_> {
    /// Do to what `id` drew on `sub` as its `filter` says.
    pub fn filtered(
        &mut self,
        id: u32,
        el: &El,
        said: &str,
        env: &Env,
        sub: &mut Layer,
    ) -> Result<(), DecodeError> {
        for word in words(said).into_iter().take(MAX_STEPS) {
            let Some((name, rest)) = word.split_once('(') else {
                return Ok(());
            };
            let arg = rest.strip_suffix(')').unwrap_or(rest).trim();
            if name.eq_ignore_ascii_case("url") {
                let at = arg.trim_matches(['"', '\'']).strip_prefix('#');
                let at = at.and_then(|i| self.doc.by_id(i));
                self.by_element(id, el, at, env, sub)?;
                continue;
            }
            let whole = Room {
                x0: 0,
                y0: 0,
                x1: self.w,
                y1: self.h,
            };
            let place = Place {
                env,
                bb: None,
                of: (Q::ZERO, Q::ZERO, env.vp.0, env.vp.1),
                room: whole,
                in_box: false,
            };
            let Some(step) = function(name, arg, &place) else {
                return Ok(());
            };
            self.pay_for(whole.pixels() * 4)?;
            let px = std::mem::take(&mut sub.px);
            let pic = Rc::new(Pic { px, linear: false });
            sub.px = make(&step, &pic, &pic, &place, &mut self.budget)?;
            self.budget.release(pic.px.len());
        }
        Ok(())
    }

    /// The same for a `<filter>`.
    fn by_element(
        &mut self,
        id: u32,
        el: &El,
        at: Option<u32>,
        env: &Env,
        sub: &mut Layer,
    ) -> Result<(), DecodeError> {
        let doc = self.doc;
        let Some((at, f)) = at.and_then(|at| Some((at, doc.get(at)?))) else {
            return Ok(());
        };
        // One that is empty shows nothing, and one that is not known is left out.
        let known = |k: &&u32| doc.get(**k).is_some_and(|k| k.name.starts_with("fe"));
        let steps: Vec<u32> = f.kids.iter().filter(known).copied().collect();
        if f.name != "filter" || steps.len() > MAX_STEPS {
            return Ok(());
        }
        let by_box = f.attr("filterUnits") != Some("userSpaceOnUse");
        let in_box = f.attr("primitiveUnits") == Some("objectBoundingBox");
        let bb = if by_box || in_box {
            self.extent(id, el, env)?
        } else {
            None
        };
        let of = region(f, by_box, bb, env, [-10, -10, 120, 120]);
        let room = of.and_then(|of| self.room_of(of, env));
        let (Some(of), Some(room)) = (of, room) else {
            sub.px.fill(0);
            return Ok(());
        };
        let place = Place {
            env,
            bb,
            of,
            room,
            in_box,
        };
        let had = self.budget.used();
        let done = self.steps(at, &steps, &place, sub);
        self.budget.give_back_to(had);
        let Some(pic) = done? else {
            return Ok(());
        };
        let px = if pic.linear {
            converted(&pic)
        } else {
            pic.px.clone()
        };
        let mut from = px.chunks_exact(room.w() * 4);
        for (y, row) in sub.px.chunks_exact_mut(self.w * 4).enumerate() {
            row.fill(0);
            if (room.y0..room.y1).contains(&y)
                && let Some(from) = from.next()
                && let Some(to) = row.get_mut(room.x0 * 4..room.x1 * 4)
            {
                to.copy_from_slice(from);
            }
        }
        Ok(())
    }

    /// The pixels of the canvas that a box of an element is on.
    fn room_of(&self, (x, y, w, h): Box4, env: &Env) -> Option<Room> {
        let corners = [p(x, y), p(x + w, y), p(x + w, y + h), p(x, y + h)];
        let all = corners.map(|c| env.ctm.apply(c));
        let on = |v: i64, most: usize| usize::try_from(v.max(0)).map_or(0, |v| v.min(most));
        let ends = |get: fn(super::geom::P) -> Q, most: usize| {
            let (mut a, mut b) = (i64::MAX, i64::MIN);
            for c in all {
                (a, b) = (a.min(get(c).round()), b.max(get(c).round()));
            }
            (on(a, most), on(b, most))
        };
        let ((x0, x1), (y0, y1)) = (ends(|c| c.x, self.w), ends(|c| c.y, self.h));
        (x1 > x0 && y1 > y0).then_some(Room { x0, y0, x1, y1 })
    }

    /// The last picture of a filter, or none where it has a step that is not known.
    fn steps(
        &mut self,
        at: u32,
        steps: &[u32],
        place: &Place,
        sub: &Layer,
    ) -> Result<Option<Rc<Pic>>, DecodeError> {
        let doc = self.doc;
        let room = place.room;
        let w = room.w();
        let mut px = self.budget.with_capacity(room.pixels() * 4)?;
        for row in sub.px.chunks_exact(self.w * 4).take(room.y1).skip(room.y0) {
            px.extend_from_slice(row.get(room.x0 * 4..room.x1 * 4).unwrap_or_default());
        }
        let source = Rc::new(Pic { px, linear: false });
        let mut made = Made {
            named: BTreeMap::new(),
            last: None,
            source,
        };
        let filter_style = self.style_there(at, place.env.style.color);
        let mut boxes: BTreeMap<String, Room> = BTreeMap::new();
        let mut last_box = room;
        for id in steps {
            let Some(e) = doc.get(*id) else { continue };
            let st = style::compute(doc, self.rules, *id, &filter_style);
            let linear = st.linear_filters;
            self.pay_for(room.pixels() * 4)?;
            let one = self.input(&made, e.attr("in"), linear, room)?;
            let two = self.input(&made, e.attr("in2"), linear, room)?;
            let of_first = match e.attr("in") {
                Some(n) => boxes.get(n).copied().unwrap_or(room),
                None => last_box,
            };
            let step = match e.name.as_str() {
                "feMerge" => {
                    let nodes = e.kids.iter().filter_map(|k| doc.get(*k));
                    let nodes = nodes.filter(|n| n.name == "feMergeNode");
                    let mut all = Vec::new();
                    for n in nodes.take(MAX_MERGED) {
                        self.pay_for(room.pixels())?;
                        all.push(self.input(&made, n.attr("in"), linear, room)?);
                    }
                    Step::Merge(all)
                }
                "feComponentTransfer" => {
                    let mut all = [[0u8; 256]; 4];
                    for (table, name) in all
                        .iter_mut()
                        .zip(["feFuncR", "feFuncG", "feFuncB", "feFuncA"])
                    {
                        let mut kids = e.kids.iter().filter_map(|k| doc.get(*k));
                        curve(table, kids.rfind(|k| k.name == name));
                    }
                    Step::Curves(Box::new(all))
                }
                "feTile" => Step::Tile(of_first),
                _ => match step_of(e, &st, linear, place) {
                    Some(step) => step,
                    None => return Ok(None),
                },
            };
            match &step {
                Step::Noise(n) => self.pay_for(room.pixels() * 40 * n.octaves())?,
                Step::Thick { x, y, .. } => {
                    let far = usize::try_from(x + y).unwrap_or(0);
                    self.pay_for(room.pixels().saturating_mul(far))?;
                }
                _ => {}
            }
            let mut px = make(&step, &one, &two, place, &mut self.budget)?;
            // Outside of its own part of the region a step has nothing.
            let mut own = room;
            if ["x", "y", "width", "height"]
                .iter()
                .any(|n| e.attr(n).is_some())
            {
                let own_of = part_of(e, place);
                match self.room_of(own_of, place.env) {
                    Some(r) => {
                        own = r;
                        for (i, q) in px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                            let (x, y) = (room.x0 + i % w, room.y0 + i / w);
                            if !(r.x0..r.x1).contains(&x) || !(r.y0..r.y1).contains(&y) {
                                *q = [0; 4];
                            }
                        }
                    }
                    None => px.fill(0),
                }
            }
            let pic = Rc::new(Pic { px, linear });
            if let Some(name) = e.attr("result") {
                made.named.insert(name.to_string(), pic.clone());
                boxes.insert(name.to_string(), own);
            }
            made.last = Some(pic);
            last_box = own;
        }
        // A filter without steps makes nothing.
        Ok(Some(match made.last {
            Some(pic) => pic,
            None => Rc::new(Pic {
                px: self.budget.zeroed(room.pixels() * 4)?,
                linear: false,
            }),
        }))
    }

    /// The picture that a step names, in the space it counts in.
    fn input(
        &mut self,
        made: &Made,
        name: Option<&str>,
        linear: bool,
        room: Room,
    ) -> Result<Rc<Pic>, DecodeError> {
        let before = || made.last.clone().unwrap_or_else(|| made.source.clone());
        let pic = match name {
            Some("SourceGraphic") => made.source.clone(),
            Some("SourceAlpha") => {
                let mut px = self.budget.with_capacity(room.pixels() * 4)?;
                for q in made.source.px.as_chunks::<4>().0 {
                    px.extend_from_slice(&[0, 0, 0, q[3]]);
                }
                Rc::new(Pic { px, linear })
            }
            Some(n) => made.named.get(n).cloned().unwrap_or_else(before),
            None => before(),
        };
        if pic.linear == linear {
            return Ok(pic);
        }
        self.budget.charge(pic.px.len())?;
        let px = converted(&pic);
        Ok(Rc::new(Pic { px, linear }))
    }
}

/// The part of the region that a step says is its own.
fn part_of(e: &El, place: &Place) -> Box4 {
    let (x, y, w, h) = place.of;
    let get = |name: &str, usual: Q, (start, side): (Q, Q)| {
        let Some(v) = e.attr(name) else { return usual };
        if place.in_box {
            parse_fraction(v).map_or(usual, |f| start + f * side)
        } else {
            parse_length(v).map_or(usual, |l| l.resolve(side))
        }
    };
    let (vw, vh) = place.env.vp;
    let bb = place.bb.filter(|_| place.in_box);
    let (bx, by, bw, bh) = bb.unwrap_or((Q::ZERO, Q::ZERO, vw, vh));
    (
        get("x", x, (bx, bw)),
        get("y", y, (by, bh)),
        get("width", w, (Q::ZERO, bw)),
        get("height", h, (Q::ZERO, bh)),
    )
}

/// `flood-color` with its opacity, in the space that a step counts in.
fn flood(st: &style::Style, linear: bool) -> [u8; 4] {
    let [r, g, b, a] = match st.flood_color {
        Color::Rgba(c) => c,
        Color::Current => st.color,
    };
    let a = div255(u32::from(a) * to255(st.flood_opacity)) as u8;
    if !linear {
        return [r, g, b, a];
    }
    let one = |c: u8| {
        let light = LIGHT.get(usize::from(c)).copied().unwrap_or(0);
        ((u32::from(light) + 128) / 257) as u8
    };
    [one(r), one(g), one(b), a]
}

fn step_of(e: &El, st: &style::Style, linear: bool, place: &Place) -> Option<Step> {
    let zero = Q::ZERO;
    Some(match e.name.as_str() {
        "feFlood" => Step::Flood(flood(st, linear)),
        "feOffset" => {
            let (x, y) = place.way(number(e, "dx", zero), number(e, "dy", zero));
            Step::Move(x, y)
        }
        "feGaussianBlur" => {
            let (x, y) = pair(e, "stdDeviation");
            let (x, y) = place.sizes(x, y);
            Step::Blur(x, y)
        }
        "feDropShadow" => {
            let two = Q::int(2);
            let (x, y) = match e.attr("stdDeviation") {
                Some(_) => pair(e, "stdDeviation"),
                None => (two, two),
            };
            Step::Shadow {
                by: place.way(number(e, "dx", two), number(e, "dy", two)),
                blur: place.sizes(x, y),
                color: flood(st, linear),
            }
        }
        "feColorMatrix" => {
            let all = e.attr("values").map(number_list).unwrap_or_default();
            let first = all.first().copied();
            Step::Colors(Box::new(match e.attr("type") {
                Some("saturate") => saturate(first.unwrap_or(Q::ONE)),
                Some("hueRotate") => turn(first.unwrap_or(zero)),
                Some("luminanceToAlpha") => {
                    let mut t = [[zero; 5]; 4];
                    if let Some(row) = t.last_mut() {
                        for (v, n) in row.iter_mut().zip([2125, 7154, 721]) {
                            *v = Q::ratio(n, 10_000);
                        }
                    }
                    t
                }
                _ => {
                    let mut t = unit_table();
                    if let Some(all) = all.first_chunk::<20>().filter(|_| all.len() == 20) {
                        for (row, from) in t.iter_mut().zip(all.as_chunks::<5>().0) {
                            *row = *from;
                        }
                    }
                    t
                }
            }))
        }
        "feComposite" => Step::Join(match e.attr("operator") {
            Some("in") => Join::In,
            Some("out") => Join::Out,
            Some("atop") => Join::Atop,
            Some("xor") => Join::Xor,
            Some("lighter") => Join::Lighter,
            Some("arithmetic") => Join::Sum(["k1", "k2", "k3", "k4"].map(|k| number(e, k, zero))),
            _ => Join::Over,
        }),
        "feBlend" => Step::Join(match e.attr("mode") {
            Some("multiply") => Join::Multiply,
            Some("screen") => Join::Screen,
            Some("darken") => Join::Darken,
            Some("lighten") => Join::Lighten,
            Some("overlay") => Join::Overlay,
            Some("hard-light") => Join::HardLight,
            Some("difference") => Join::Difference,
            Some("exclusion") => Join::Exclusion,
            None | Some("normal") => Join::Over,
            Some(_) => return None,
        }),
        "feMorphology" => {
            let (x, y) = pair(e, "radius");
            let (x, y) = place.sizes(x, y);
            Step::Thick {
                grows: e.attr("operator") == Some("dilate"),
                x: x.round().clamp(0, 256),
                y: y.round().clamp(0, 256),
            }
        }
        "feTurbulence" => Step::Noise(Box::new(Noise::new(
            pair(e, "baseFrequency"),
            number(e, "numOctaves", Q::ONE).round(),
            number(e, "seed", zero).round(),
            e.attr("type") == Some("fractalNoise"),
        ))),
        "feDisplacementMap" => {
            let (x, y) = place.sizes(number(e, "scale", zero), number(e, "scale", zero));
            let channel = |name: &str| match e.attr(name) {
                Some("R") => 0,
                Some("G") => 1,
                Some("B") => 2,
                _ => 3,
            };
            Step::Push {
                by: (x, y),
                from: [channel("xChannelSelector"), channel("yChannelSelector")],
            }
        }
        _ => return None,
    })
}

/// What a `<feFuncR>` and its like make of a colour.
fn curve(table: &mut [u8; 256], e: Option<&El>) {
    let points = e.and_then(|e| e.attr("tableValues")).map(number_list);
    let points = points.unwrap_or_default();
    let of = |n: usize| points.get(n).or(points.last()).copied().unwrap_or(Q::ZERO);
    let kind = e.and_then(|e| e.attr("type"));
    let get = |name: &str, usual: Q| e.map_or(usual, |e| number(e, name, usual));
    for (i, v) in table.iter_mut().enumerate() {
        let c = Q::ratio(i as i64, 255);
        let made = match kind {
            Some("table") if points.len() > 1 => {
                let n = points.len() - 1;
                let at = c * Q::int(n as i64);
                let k = usize::try_from(at.floor()).unwrap_or(0).min(n - 1);
                let part = at - Q::int(k as i64);
                of(k) + part * (of(k + 1) - of(k))
            }
            Some("table") if !points.is_empty() => of(0),
            Some("discrete") if !points.is_empty() => {
                let k = (c * Q::int(points.len() as i64)).floor();
                of(usize::try_from(k).unwrap_or(0))
            }
            Some("linear") => get("slope", Q::ONE) * c + get("intercept", Q::ZERO),
            Some("gamma") => {
                let bent = power(c, get("exponent", Q::ONE));
                get("amplitude", Q::ONE) * bent + get("offset", Q::ZERO)
            }
            _ => c,
        };
        *v = to255(made) as u8;
    }
}

/// `c` in `0..=1` to the power of `e`, by squares and roots.
fn power(c: Q, e: Q) -> Q {
    if e <= Q::ZERO {
        return Q::ONE;
    }
    let mut out = Q::ONE;
    let mut square = c;
    let mut whole = e.floor().min(255);
    while whole > 0 {
        if whole & 1 == 1 {
            out = out * square;
        }
        square = square * square;
        whole >>= 1;
    }
    let (mut root, mut bit) = (c, 1i64 << 15);
    while bit > 1 << 7 {
        root = root.sqrt();
        if e.0 & bit != 0 {
            out = out * root;
        }
        bit >>= 1;
    }
    out
}

/// One of the functions that CSS has.
fn function(name: &str, arg: &str, place: &Place) -> Option<Step> {
    let amount = || {
        let v = if arg.is_empty() {
            Q::ONE
        } else {
            parse_fraction(arg)?
        };
        (v >= Q::ZERO).then_some(v)
    };
    let part = || amount().map(|v| v.min(Q::ONE));
    let size = |v: &str| parse_length(v).filter(|l| !l.pct).map(|l| l.v);
    let half = Q::ONE.half();
    Some(match name.to_ascii_lowercase().as_str() {
        "blur" => {
            let s = if arg.is_empty() { Q::ZERO } else { size(arg)? };
            let (x, y) = place.sizes(s, s);
            Step::Blur(x, y)
        }
        "drop-shadow" => {
            let mut color = Color::Current;
            let mut long = Vec::new();
            for word in words(arg) {
                match size(word) {
                    Some(l) => long.push(l),
                    None => color = parse_color(word)?,
                }
            }
            let [x, y, rest @ ..] = long.as_slice() else {
                return None;
            };
            let s = rest.first().copied().unwrap_or(Q::ZERO);
            Step::Shadow {
                by: place.way(*x, *y),
                blur: place.sizes(s, s),
                color: match color {
                    Color::Rgba(c) => c,
                    Color::Current => place.env.style.color,
                },
            }
        }
        "brightness" => Step::Colors(Box::new(each(amount()?, Q::ZERO))),
        "contrast" => {
            let v = amount()?;
            Step::Colors(Box::new(each(v, half - half * v)))
        }
        "invert" => {
            let v = part()?;
            Step::Colors(Box::new(each(Q::ONE - v - v, v)))
        }
        "opacity" => Step::Colors(Box::new(faded(part()?))),
        "grayscale" => Step::Colors(Box::new(saturate(Q::ONE - part()?))),
        "saturate" => Step::Colors(Box::new(saturate(amount()?))),
        "sepia" => Step::Colors(Box::new(sepia(part()?))),
        "hue-rotate" => Step::Colors(Box::new(turn(angle(arg)?))),
        _ => return None,
    })
}

/// Do a step to one picture, or to two.
fn make(
    step: &Step,
    one: &Pic,
    two: &Pic,
    place: &Place,
    budget: &mut crate::limits::Budget,
) -> Result<Vec<u8>, DecodeError> {
    let room = place.room;
    let w = room.w();
    let mut out = budget.zeroed(room.pixels() * 4)?;
    match step {
        Step::Flood(c) => {
            let c = times(*c);
            out.as_chunks_mut::<4>().0.fill(c);
        }
        Step::Move(x, y) => moved(&one.px, &mut out, w, (*x, *y)),
        Step::Blur(x, y) => {
            out.copy_from_slice(&one.px);
            blurred(&mut out, w, (*x, *y));
        }
        Step::Colors(t) => {
            out.copy_from_slice(&one.px);
            colored(&mut out, t);
        }
        Step::Curves(all) => {
            let through =
                |i: usize, v: usize| all.get(i).and_then(|t| t.get(v)).copied().unwrap_or(0);
            for (o, q) in out
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(one.px.as_chunks::<4>().0)
            {
                let [r, g, b, a] = *q;
                let of = |i: usize, c: u8| through(i, whole(c, a));
                *o = times([of(0, r), of(1, g), of(2, b), through(3, usize::from(a))]);
            }
        }
        Step::Join(how) => {
            let both = one
                .px
                .as_chunks::<4>()
                .0
                .iter()
                .zip(two.px.as_chunks::<4>().0);
            for (o, (a, b)) in out.as_chunks_mut::<4>().0.iter_mut().zip(both) {
                *o = joined(*how, *a, *b);
            }
        }
        Step::Merge(all) => {
            for pic in all {
                for (o, q) in out
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(pic.px.as_chunks::<4>().0)
                {
                    *o = joined(Join::Over, *q, *o);
                }
            }
        }
        Step::Thick { grows, x, y } => {
            let far = |v: &i64| usize::try_from(*v).unwrap_or(0);
            let (x, y) = (far(x), far(y));
            if x == 0 && y == 0 {
                // It turns the step off.
                out.copy_from_slice(&one.px);
                return Ok(out);
            }
            let mut plane = vec![0u32; room.pixels()];
            let mut scratch = Vec::new();
            for channel in 0..4 {
                for (v, q) in plane.iter_mut().zip(one.px.as_chunks::<4>().0) {
                    *v = u32::from(q.get(channel).copied().unwrap_or(0));
                }
                blur::rows(&mut plane, w, |r| thickened(r, &mut scratch, (x, *grows)));
                blur::columns(&mut plane, w, |c| thickened(c, &mut scratch, (y, *grows)));
                for (q, v) in out.as_chunks_mut::<4>().0.iter_mut().zip(&plane) {
                    if let Some(q) = q.get_mut(channel) {
                        *q = *v as u8;
                    }
                }
            }
        }
        Step::Shadow { by, blur, color } => {
            moved(&one.px, &mut out, w, *by);
            blurred(&mut out, w, *blur);
            for (o, q) in out
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(one.px.as_chunks::<4>().0)
            {
                let [r, g, b, a] = *color;
                let a = div255(u32::from(a) * u32::from(o[3])) as u8;
                *o = joined(Join::Over, *q, times([r, g, b, a]));
            }
        }
        Step::Noise(n) => {
            let Some(back) = place.env.ctm.invert() else {
                return Ok(out);
            };
            for (i, o) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let (x, y) = (room.x0 + i % w, room.y0 + i / w);
                let at = back.apply(p(Q::int(x as i64), Q::int(y as i64)));
                *o = times(n.at(at.x, at.y));
            }
        }
        Step::Push { by, from } => {
            let maps = two.px.as_chunks::<4>().0;
            for (i, (o, m)) in out.as_chunks_mut::<4>().0.iter_mut().zip(maps).enumerate() {
                let far = |which: usize, by: Q| {
                    let v = match which {
                        3 => usize::from(m[3]),
                        n => whole(m.get(n).copied().unwrap_or(0), m[3]),
                    };
                    (by * (Q::ratio(v as i64, 255) - Q::ONE.half())).round()
                };
                let (x, y) = (far(from[0], by.0), far(from[1], by.1));
                *o = at(&one.px, w, (i % w) as i64 + x, (i / w) as i64 + y);
            }
        }
        Step::Tile(from) => {
            // Both are pixels of the canvas.
            let (fw, fh) = ((from.x1 - from.x0) as i64, (from.y1 - from.y0) as i64);
            for (i, o) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let (x, y) = ((room.x0 + i % w) as i64, (room.y0 + i / w) as i64);
                let x = (x - from.x0 as i64).rem_euclid(fw.max(1)) + from.x0 as i64;
                let y = (y - from.y0 as i64).rem_euclid(fh.max(1)) + from.y0 as i64;
                *o = at(&one.px, w, x - room.x0 as i64, y - room.y0 as i64);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_come_back_from_light() {
        let px: Vec<u8> = (0..=255u8).flat_map(|v| [v, v, v, 255]).collect();
        let light = Pic {
            px: converted(&Pic { px, linear: false }),
            linear: true,
        };
        assert_eq!(light.px.get(128 * 4), Some(&55));
        let back = converted(&light);
        // The dark ones are closer together than what eight bits can tell apart.
        for (i, q) in back.as_chunks::<4>().0.iter().enumerate().skip(64) {
            assert!(usize::from(q[0]).abs_diff(i) <= 2, "{i} {q:?}");
        }
        assert_eq!(back.last(), Some(&255));
    }

    #[test]
    fn pictures_are_joined() {
        let (red, half) = ([255, 0, 0, 255], [0, 0, 128, 128]);
        assert_eq!(joined(Join::Over, half, red), [127, 0, 128, 255]);
        assert_eq!(joined(Join::In, red, half), [128, 0, 0, 128]);
        assert_eq!(joined(Join::Out, red, half), [127, 0, 0, 127]);
        assert_eq!(
            joined(Join::Multiply, red, [0, 255, 0, 255]),
            [0, 0, 0, 255]
        );
        assert_eq!(
            joined(Join::Screen, red, [0, 255, 0, 255]),
            [255, 255, 0, 255]
        );
        let sum = Join::Sum([Q::ZERO, Q::ONE.half(), Q::ONE.half(), Q::ZERO]);
        assert_eq!(joined(sum, red, [0, 0, 255, 255]), [128, 0, 128, 255]);
        // Never more of a colour than there is of the picture.
        let more = Join::Sum([Q::ZERO, Q::int(-3), Q::int(2), Q::int(1 << 23)]);
        assert_eq!(joined(more, red, red), [255; 4]);
    }

    #[test]
    fn a_slight_blur_keeps_what_there_is() {
        let mut line = [0, 0, 255 << 8, 0, 0];
        soften(&mut line, &mut Vec::new(), &soft(Q::ONE.half()));
        assert!(
            line[1] > 7000 && line[1] == line[3] && line[2] > 40_000,
            "{line:?}"
        );
        assert_eq!(line.iter().sum::<u32>(), 255 << 8);
    }

    #[test]
    fn powers_and_words() {
        let near = |a: Q, b: i64| (a.0 - b).abs() < 90;
        assert!(near(power(Q::ONE.half(), Q::int(2)), 16384));
        assert!(near(power(Q::ONE.half(), Q::ONE.half()), 46341));
        assert_eq!(
            words("blur(2px)  drop-shadow(rgb(0, 0, 0) 1px 2px)"),
            ["blur(2px)", "drop-shadow(rgb(0, 0, 0) 1px 2px)"]
        );
        assert_eq!(angle("0.5turn"), Some(Q::int(180)));
        assert_eq!(angle("90"), None);
    }
}
