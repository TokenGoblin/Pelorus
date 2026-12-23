//! Fonts of many weights in one file: `gvar`, and thickening and slanting a font that has
//! no bold or italic of its own (CSS Fonts 4 section 5, `font-synthesis`).
//!
//! A variable font has one outline for every glyph and says how far each point goes for
//! a place on its axes (OpenType 1.9 `gvar`). Which place that is, after `fvar` and `avar`,
//! comes from the reader that the shaper has; what is here moves the points, in integers:
//!
//! * a place on an axis is F2Dot14, a scalar and a delta are 16.16, and what a point has
//!   moved is rounded once, halves up, when every tuple has been added;
//! * a point that a tuple does not name goes with its neighbours on the contour (`IUP`).
//!
//! What a glyph may ask for is bounded by [`FUEL`].

use crate::glyf::{Outline, PathCmd, Pt};
use crate::sfnt::{FontError, u8_at, u16_at, u32_at};

/// Most points moved for one outline, counted once for each tuple that moves them.
const FUEL: usize = 4_000_000;

/// One, in 16.16.
const ONE: i64 = 1 << 16;

/// `gvar`, and the place on each axis.
pub(crate) struct Moves<'a> {
    pub(crate) gvar: &'a [u8],
    /// F2Dot14, in the order of `fvar`.
    pub(crate) place: &'a [i16],
}

/// How much work is left for an outline.
pub(crate) struct Fuel(usize);

impl Default for Fuel {
    fn default() -> Self {
        Self(FUEL)
    }
}

impl Fuel {
    fn burn(&mut self, n: usize) -> Result<(), FontError> {
        self.0 = self.0.checked_sub(n).ok_or(FontError::TooComplex)?;
        Ok(())
    }
}

/// The value at `v` of the ramp from zero at `from` to one at `to`.
fn ramp(v: i64, from: i64, to: i64) -> i64 {
    match to - from {
        0 => ONE,
        run => (v - from) * ONE / run,
    }
}

/// How much of a tuple applies at `v` of one axis, in 16.16.
fn share(v: i16, peak: i16, between: Option<(i16, i16)>) -> i64 {
    let [v, peak] = [v, peak].map(i64::from);
    if peak == 0 || v == peak {
        return ONE;
    }
    let (start, end) = match between {
        Some((s, e)) => (i64::from(s), i64::from(e)),
        None => (peak.min(0), peak.max(0)),
    };
    // What the specification says to leave out of account.
    if between.is_some() && (start > peak || peak > end || (start < 0 && end > 0)) {
        return ONE;
    }
    if v <= start || v >= end {
        0
    } else if v < peak {
        ramp(v, start, peak)
    } else {
        ramp(v, end, peak)
    }
}

/// Reads one byte after another.
struct Bytes<'a> {
    data: &'a [u8],
    at: usize,
}

impl Bytes<'_> {
    fn u8(&mut self) -> Result<u8, FontError> {
        let v = u8_at(self.data, self.at).ok_or(FontError::Truncated)?;
        self.at += 1;
        Ok(v)
    }

    fn u16(&mut self) -> Result<u16, FontError> {
        let v = u16_at(self.data, self.at).ok_or(FontError::Truncated)?;
        self.at += 2;
        Ok(v)
    }

    /// The points that a tuple names, or none if it is all of them.
    fn points(&mut self) -> Result<Option<Vec<usize>>, FontError> {
        let first = usize::from(self.u8()?);
        let count = if first & 0x80 != 0 {
            (first & 0x7F) << 8 | usize::from(self.u8()?)
        } else {
            first
        };
        if count == 0 {
            return Ok(None);
        }
        let mut out = Vec::with_capacity(count);
        let mut point = 0usize;
        while out.len() < count {
            let control = self.u8()?;
            for _ in 0..=(control & 0x7F) {
                point += if control & 0x80 != 0 {
                    usize::from(self.u16()?)
                } else {
                    usize::from(self.u8()?)
                };
                out.push(point);
            }
        }
        out.truncate(count);
        Ok(Some(out))
    }

    fn deltas(&mut self, count: usize) -> Result<Vec<i32>, FontError> {
        let mut out = Vec::with_capacity(count);
        while out.len() < count {
            let control = self.u8()?;
            for _ in 0..=(control & 0x3F) {
                out.push(match control & 0xC0 {
                    0x80 => 0,
                    0x40 => i32::from(self.u16()? as i16),
                    0xC0 => {
                        let v = u32_at(self.data, self.at).ok_or(FontError::Truncated)?;
                        self.at += 4;
                        v as i32
                    }
                    _ => i32::from(self.u8()? as i8),
                });
            }
        }
        out.truncate(count);
        Ok(out)
    }
}

impl Moves<'_> {
    /// Move the points of `glyph`: those of its contours, which end at `ends`, or the
    /// offsets of its parts, which have no contours. How far each has gone comes back,
    /// and then the same for the point its left side is measured from.
    pub(crate) fn of(
        &self,
        glyph: u16,
        points: &[Pt],
        ends: &[usize],
        fuel: &mut Fuel,
    ) -> Result<(Vec<Pt>, Pt), FontError> {
        // The last four are where the glyph begins and ends, across and down.
        let count = points.len() + 4;
        let mut sums = vec![(0i64, 0i64); count];
        self.add(glyph, points, ends, &mut sums, fuel)?;
        let mut moved = sums.into_iter().map(|(x, y)| Pt {
            x: round(x),
            y: round(y),
        });
        let points = moved.by_ref().take(points.len()).collect();
        Ok((points, moved.next().unwrap_or_default()))
    }

    fn add(
        &self,
        glyph: u16,
        points: &[Pt],
        ends: &[usize],
        sums: &mut [(i64, i64)],
        fuel: &mut Fuel,
    ) -> Result<(), FontError> {
        let gvar = self.gvar;
        let short = |at| {
            u16_at(gvar, at)
                .map(usize::from)
                .ok_or(FontError::Truncated)
        };
        let long = |at| u32_at(gvar, at).ok_or(FontError::Truncated);
        let axes = short(4)?;
        if axes != self.place.len() {
            return Err(FontError::Malformed("gvar axes"));
        }
        let (shared_count, shared_at) = (short(6)?, long(8)? as usize);
        let glyph = usize::from(glyph);
        if glyph >= short(12)? {
            return Ok(());
        }
        let data_at = long(16)? as usize;
        let (start, end) = if short(14)? & 1 != 0 {
            let at = 20 + glyph * 4;
            (long(at)? as usize, long(at + 4)? as usize)
        } else {
            let at = 20 + glyph * 2;
            (short(at)? * 2, short(at + 2)? * 2)
        };
        if start >= end {
            return Ok(());
        }
        let from = data_at.checked_add(start).ok_or(FontError::Truncated)?;
        let to = data_at.checked_add(end).ok_or(FontError::Truncated)?;
        let data = gvar.get(from..to).ok_or(FontError::Truncated)?;

        let mut head = Bytes { data, at: 0 };
        let flags = head.u16()?;
        let mut body = Bytes {
            data,
            at: usize::from(head.u16()?),
        };
        let shared_points = if flags & 0x8000 != 0 {
            body.points()?
        } else {
            None
        };
        let tuple = |head: &mut Bytes<'_>| -> Result<Vec<i16>, FontError> {
            (0..axes).map(|_| Ok(head.u16()? as i16)).collect()
        };
        for _ in 0..(flags & 0x0FFF) {
            fuel.burn(axes + 1)?;
            let size = usize::from(head.u16()?);
            let index = head.u16()?;
            let peak = if index & 0x8000 != 0 {
                tuple(&mut head)?
            } else {
                let i = usize::from(index & 0x0FFF);
                if i >= shared_count {
                    return Err(FontError::Malformed("gvar shared tuple"));
                }
                let at = shared_at.checked_add(i * axes * 2);
                let mut shared = Bytes {
                    data: gvar,
                    at: at.ok_or(FontError::Truncated)?,
                };
                tuple(&mut shared)?
            };
            let between = if index & 0x4000 != 0 {
                Some((tuple(&mut head)?, tuple(&mut head)?))
            } else {
                None
            };
            let next = body.at.checked_add(size).ok_or(FontError::Truncated)?;
            let mut scalar = ONE;
            for (i, (&v, &p)) in self.place.iter().zip(&peak).enumerate() {
                let between = between.as_ref();
                let between = between.and_then(|(s, e)| Some((*s.get(i)?, *e.get(i)?)));
                scalar = (scalar * share(v, p, between) + ONE / 2) >> 16;
            }
            if scalar != 0 {
                let own = if index & 0x2000 != 0 {
                    Some(body.points()?)
                } else {
                    None
                };
                let named = own.as_ref().unwrap_or(&shared_points).as_deref();
                fuel.burn(sums.len())?;
                let n = named.map_or(sums.len(), <[usize]>::len);
                let (xs, ys) = (body.deltas(n)?, body.deltas(n)?);
                apply(points, ends, named, (&xs, &ys), scalar, sums);
            }
            body.at = next;
        }
        Ok(())
    }
}

fn round(v: i64) -> i32 {
    ((v + ONE / 2) >> 16).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// Add the deltas of one tuple.
fn apply(
    points: &[Pt],
    ends: &[usize],
    named: Option<&[usize]>,
    (xs, ys): (&[i32], &[i32]),
    scalar: i64,
    sums: &mut [(i64, i64)],
) {
    let deltas = xs.iter().zip(ys);
    let deltas = deltas.map(|(x, y)| (i64::from(*x) * scalar, i64::from(*y) * scalar));
    let Some(named) = named else {
        for (sum, (x, y)) in sums.iter_mut().zip(deltas) {
            *sum = (sum.0.saturating_add(x), sum.1.saturating_add(y));
        }
        return;
    };
    let mut told: Vec<Option<(i64, i64)>> = vec![None; sums.len()];
    for (&i, d) in named.iter().zip(deltas) {
        if let Some(t) = told.get_mut(i) {
            *t = Some(d);
        }
    }
    let mut begin = 0;
    for &end in ends {
        if let (Some(told), Some(points)) = (told.get_mut(begin..end), points.get(begin..end)) {
            follow(told, points);
        }
        begin = end;
    }
    for (sum, t) in sums.iter_mut().zip(told) {
        let (x, y) = t.unwrap_or_default();
        *sum = (sum.0.saturating_add(x), sum.1.saturating_add(y));
    }
}

/// Every point of a contour that nothing is told of goes with the nearest before it and
/// the nearest after it that are.
fn follow(told: &mut [Option<(i64, i64)>], points: &[Pt]) {
    let named: Vec<usize> = (0..told.len())
        .filter(|i| told.get(*i).is_some_and(Option::is_some))
        .collect();
    let at = |told: &[Option<(i64, i64)>], i: usize| {
        let delta = told.get(i).copied().flatten().unwrap_or_default();
        (points.get(i).copied().unwrap_or_default(), delta)
    };
    let nexts = named.iter().skip(1).chain(named.first());
    let pairs: Vec<_> = named.iter().zip(nexts).map(|(a, b)| (*a, *b)).collect();
    for (a, b) in pairs {
        let (before, after) = (at(told, a), at(told, b));
        let mut i = a;
        loop {
            i = if i + 1 >= points.len() { 0 } else { i + 1 };
            if i == b {
                break;
            }
            let p = points.get(i).copied().unwrap_or_default();
            let one = |v: i32, [a, b]: [(i32, i64); 2]| -> i64 {
                let (low, high) = if a.0 <= b.0 { (a, b) } else { (b, a) };
                if low.0 == high.0 {
                    if low.1 == high.1 { low.1 } else { 0 }
                } else if v <= low.0 {
                    low.1
                } else if v >= high.0 {
                    high.1
                } else {
                    let run = i64::from(high.0) - i64::from(low.0);
                    let far = i64::from(v) - i64::from(low.0);
                    let step = i128::from(high.1 - low.1) * i128::from(far) / i128::from(run);
                    low.1 + i64::try_from(step).unwrap_or(0)
                }
            };
            let x = one(p.x, [(before.0.x, before.1.0), (after.0.x, after.1.0)]);
            let y = one(p.y, [(before.0.y, before.1.1), (after.0.y, after.1.1)]);
            if let Some(t) = told.get_mut(i) {
                *t = Some((x, y));
            }
        }
    }
}

// ------------------------------------------------------------------ made up

/// Lean to the right by a quarter of the height, as the other browsers do.
pub(crate) fn slant(outline: &mut Outline) {
    let lean = |p: &mut Pt| p.x = p.x.saturating_add(p.y >> 2);
    for c in &mut outline.commands {
        match c {
            PathCmd::MoveTo(p) | PathCmd::LineTo(p) => lean(p),
            PathCmd::QuadTo(a, p) => {
                lean(a);
                lean(p);
            }
            PathCmd::Close => {}
        }
    }
}

/// A direction of length one, in 16.16, and the length it had.
fn unit(from: Pt, to: Pt) -> ((i64, i64), i64) {
    let x = i64::from(to.x) - i64::from(from.x);
    let y = i64::from(to.y) - i64::from(from.y);
    let square = u128::from(x.unsigned_abs()).pow(2) + u128::from(y.unsigned_abs()).pow(2);
    // In 24.8, so that a short one is not off by much.
    let length = i64::try_from((square << 16).isqrt()).unwrap_or(i64::MAX);
    if length == 0 {
        return ((0, 0), 0);
    }
    let of = |v: i64| {
        let v = i128::from(v) * (1 << 24) / i128::from(length);
        i64::try_from(v).unwrap_or(0)
    };
    ((of(x), of(y)), length)
}

/// Move every side of an outline outwards by `by` font units.
///
/// Each point goes along the line that halves its corner, so far that both sides that
/// meet there have moved by `by`; at a sharp corner and beside a short side it goes no
/// further than the side is long, so that nothing turns inside out.
pub(crate) fn thicken(outline: &mut Outline, by: i32) {
    let mut contours: Vec<Vec<Pt>> = Vec::new();
    for c in &outline.commands {
        match *c {
            PathCmd::MoveTo(p) => contours.push(vec![p]),
            PathCmd::LineTo(p) => {
                if let Some(c) = contours.last_mut() {
                    c.push(p);
                }
            }
            PathCmd::QuadTo(a, p) => {
                if let Some(c) = contours.last_mut() {
                    c.extend([a, p]);
                }
            }
            PathCmd::Close => {}
        }
    }
    // Which way round an outer contour goes, which TrueType and CFF do not agree on.
    let area = |c: &Vec<Pt>| -> i128 {
        let next = c.iter().skip(1).chain(c.first());
        c.iter()
            .zip(next)
            .map(|(a, b)| i128::from(a.x) * i128::from(b.y) - i128::from(b.x) * i128::from(a.y))
            .sum()
    };
    let clockwise = contours.iter().map(area).sum::<i128>() < 0;
    let mut moved = contours.iter().flat_map(|c| outwards(c, clockwise, by));
    for c in &mut outline.commands {
        match c {
            PathCmd::MoveTo(p) | PathCmd::LineTo(p) => *p = moved.next().unwrap_or(*p),
            PathCmd::QuadTo(a, p) => {
                *a = moved.next().unwrap_or(*a);
                *p = moved.next().unwrap_or(*p);
            }
            PathCmd::Close => {}
        }
    }
}

/// The points of one contour, moved.
fn outwards(contour: &[Pt], clockwise: bool, by: i32) -> Vec<Pt> {
    // One after another in the same place is one point, and so are the first and the last.
    let mut places: Vec<Pt> = Vec::with_capacity(contour.len());
    let mut of: Vec<usize> = Vec::with_capacity(contour.len());
    for p in contour {
        if places.last() != Some(p) {
            places.push(*p);
        }
        of.push(places.len() - 1);
    }
    if places.len() > 1 && places.first() == places.last() {
        places.pop();
    }
    let n = places.len();
    if n < 3 {
        return contour.to_vec();
    }
    let point = |i: usize| places.get(i % n).copied().unwrap_or_default();
    let shifted: Vec<Pt> = (0..n)
        .map(|i| {
            let p = point(i);
            let ((ax, ay), before) = unit(point(i + n - 1), p);
            let ((bx, by_), after) = unit(p, point(i + 1));
            // One and the cosine of the turn.
            let d = ONE + ((ax * bx + ay * by_) >> 16);
            // It goes back on itself: leave it.
            if d < ONE / 16 {
                return p;
            }
            let out = if clockwise { -1 } else { 1 };
            let (x, y) = ((ay + by_) * out, -(ax + bx) * out);
            let sine = ((ax * by_ - ay * bx) >> 16).abs();
            let room = before.min(after);
            let by = i64::from(by);
            // `by / d` along the sum of both normals, or `room / sine`.
            let (num, den) =
                if i128::from(by * 256) * i128::from(sine) <= i128::from(room) * i128::from(d) {
                    (by * 256, d)
                } else {
                    (room, sine.max(1))
                };
            let far = |v: i64| {
                let v = i128::from(v) * i128::from(num) / i128::from(den);
                let v = (v + 128) >> 8;
                i32::try_from(v).unwrap_or(0)
            };
            Pt {
                x: p.x.saturating_add(far(x)),
                y: p.y.saturating_add(far(y)),
            }
        })
        .collect();
    of.iter()
        .map(|i| shifted.get(i % n).copied().unwrap_or_default())
        .collect()
}
