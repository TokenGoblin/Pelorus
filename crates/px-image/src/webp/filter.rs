//! The loop filter (RFC 6386 section 15), which smooths the edges of blocks once a frame
//! is drawn.

use super::lossy::{Plane, Planes};

/// How strongly the edges of a block are smoothed.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Strength {
    /// Zero is not at all.
    limit: i32,
    inside_limit: i32,
    /// Past this a step is one of the picture's own.
    steep: i32,
    inside: bool,
}

impl Strength {
    pub(super) fn new(level: i32, sharpness: i32) -> Self {
        if level == 0 {
            return Self::default();
        }
        let mut inner = level;
        if sharpness > 0 {
            inner = (inner >> if sharpness > 4 { 2 } else { 1 }).min(9 - sharpness);
        }
        let inner = inner.max(1);
        Strength {
            limit: 2 * level + inner,
            inside_limit: inner,
            steep: match level {
                40.. => 2,
                15.. => 1,
                _ => 0,
            },
            inside: false,
        }
    }

    /// And whether the edges of the small blocks in it are, too.
    pub(super) fn inside(self, inside: bool) -> Self {
        Strength { inside, ..self }
    }
}

pub(super) fn run(planes: &mut Planes, strengths: &[Strength], across: usize, simple: bool) {
    for (y, row) in strengths.chunks(across).enumerate() {
        for (x, s) in row.iter().enumerate().filter(|(_, s)| s.limit > 0) {
            if simple {
                block(&mut planes.y, (x, y), 16, s, simple_edge);
            } else {
                block(&mut planes.y, (x, y), 16, s, edge);
                block(&mut planes.u, (x, y), 8, s, edge);
                block(&mut planes.v, (x, y), 8, s, edge);
            }
        }
    }
}

/// Filters `len` places along an edge: the first of them, how far it is to the next, how
/// far from one side of the edge to the other, the limit, and whether it is inside.
type Edge = fn(&mut [u8], usize, usize, usize, usize, i32, &Strength, bool);

fn block(plane: &mut Plane, (x, y): (usize, usize), size: usize, s: &Strength, edge: Edge) {
    let (at, stride) = (plane.at(x * size, y * size), plane.stride);
    let px = &mut plane.px[..];
    let around = 2 * (s.limit + 4) + 1;
    let within = 2 * s.limit + 1;
    if x > 0 {
        edge(px, at, stride, 1, size, around, s, false);
    }
    if s.inside {
        for i in (4..size).step_by(4) {
            edge(px, at + i, stride, 1, size, within, s, true);
        }
    }
    if y > 0 {
        edge(px, at, 1, stride, size, around, s, false);
    }
    if s.inside {
        for i in (4..size).step_by(4) {
            edge(px, at + i * stride, 1, stride, size, within, s, true);
        }
    }
}

/// The eight samples across an edge, the fourth of which is the last before it.
#[inline]
fn across(px: &[u8], at: usize, step: usize) -> Option<[i32; 8]> {
    let all = px.get(at - 4 * step..=at + 3 * step)?;
    let mut out = [0; 8];
    for (o, &v) in out.iter_mut().zip(all.iter().step_by(step)) {
        *o = i32::from(v);
    }
    Some(out)
}

#[inline]
fn put(px: &mut [u8], at: usize, v: i32) {
    crate::put(px, at, v.clamp(0, 255) as u8);
}

fn signed(v: i32) -> i32 {
    v.clamp(-128, 127)
}

/// Both sides of the edge moved toward each other by a third of the step.
#[inline]
fn move_two(px: &mut [u8], at: usize, step: usize, v: &[i32; 8]) {
    let [_, _, p1, p0, q0, q1, _, _] = *v;
    let a = 3 * (q0 - p0) + signed(p1 - q1);
    put(px, at - step, p0 + ((a + 3) >> 3).clamp(-16, 15));
    put(px, at, q0 - ((a + 4) >> 3).clamp(-16, 15));
}

#[allow(clippy::too_many_arguments)]
fn simple_edge(
    px: &mut [u8],
    at: usize,
    along: usize,
    step: usize,
    len: usize,
    limit: i32,
    _: &Strength,
    _: bool,
) {
    for i in 0..len {
        let at = at + i * along;
        let Some(v) = across(px, at, step) else {
            continue;
        };
        let [_, _, p1, p0, q0, q1, _, _] = v;
        if 4 * (p0 - q0).abs() + (p1 - q1).abs() <= limit {
            move_two(px, at, step, &v);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn edge(
    px: &mut [u8],
    at: usize,
    along: usize,
    step: usize,
    len: usize,
    limit: i32,
    s: &Strength,
    inside: bool,
) {
    for i in 0..len {
        let at = at + i * along;
        let Some(v) = across(px, at, step) else {
            continue;
        };
        let [p3, p2, p1, p0, q0, q1, q2, q3] = v;
        let far = |a: i32, b: i32| (a - b).abs();
        let most = |a: i32, b: i32| far(a, b) > s.inside_limit;
        if 4 * far(p0, q0) + far(p1, q1) > limit
            || most(p3, p2)
            || most(p2, p1)
            || most(p1, p0)
            || most(q3, q2)
            || most(q2, q1)
            || most(q1, q0)
        {
            continue;
        }
        if far(p1, p0) > s.steep || far(q1, q0) > s.steep {
            move_two(px, at, step, &v);
        } else if inside {
            let a = 3 * (q0 - p0);
            let a1 = ((a + 4) >> 3).clamp(-16, 15);
            let a2 = ((a + 3) >> 3).clamp(-16, 15);
            let a3 = (a1 + 1) >> 1;
            put(px, at - 2 * step, p1 + a3);
            put(px, at - step, p0 + a2);
            put(px, at, q0 - a1);
            put(px, at + step, q1 - a3);
        } else {
            let a = signed(3 * (q0 - p0) + signed(p1 - q1));
            let [a1, a2, a3] = [27, 18, 9].map(|n| (n * a + 63) >> 7);
            put(px, at - 3 * step, p2 + a3);
            put(px, at - 2 * step, p1 + a2);
            put(px, at - step, p0 + a1);
            put(px, at, q0 - a1);
            put(px, at + step, q1 - a2);
            put(px, at + 2 * step, q2 - a3);
        }
    }
}
