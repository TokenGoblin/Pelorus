//! Where a line under text stops for the letters that it would go through
//! (`text-decoration-skip-ink`, CSS Text Decoration 4 section 2.7).
//!
//! A letter's shape is looked at where the line is: along three rows of it, and along each of
//! its edges there. What the line leaves out is that, and as much on both sides as the line is
//! thick.

use std::collections::HashMap;

use px_layout::geom::Au;
use px_layout::text::font_of;
use px_text::FontId;
use px_text::glyf::{PathCmd, Pt};

/// From where to where, in units of the font or of the page.
type Span = (i64, i64);

/// Of the letters that were looked at, which of them is where the line is.
#[derive(Default)]
pub(super) struct Shapes {
    known: HashMap<(FontId, u32, Span), Vec<Span>>,
}

/// A line under one run of text.
pub(super) struct Under {
    pub font: FontId,
    pub size: Au,
    /// How far its upper and its lower edge are below the baseline.
    pub band: (Au, Au),
    /// How much is left out on both sides of a letter.
    pub room: Au,
}

impl Shapes {
    /// What is left of a line from `from` to `to`. `glyphs` are the letters, where each
    /// begins, and how wide it is.
    pub(super) fn left(
        &mut self,
        of: &Under,
        glyphs: impl Iterator<Item = (u32, Au, Au)>,
        (from, to): (Au, Au),
    ) -> Vec<(Au, Au)> {
        let whole = vec![(from, to)];
        let size = i64::from(of.size.0);
        let Some(font) = font_of(of.font).filter(|_| size > 0) else {
            return whole;
        };
        let units = i64::from(font.units_per_em().max(1));
        // Up is up in a font.
        let row = |v: Au| -(i64::from(v.0) * units).div_euclid(size);
        let band = (row(of.band.1), row(of.band.0));
        let room = i64::from(of.room.0);
        let mut gaps: Vec<Span> = Vec::new();
        for (id, x, wide) in glyphs {
            // Those as wide as they are high fill their square, which the line is to be under.
            if wide >= of.size {
                continue;
            }
            let ink = self.known.entry((of.font, id, band)).or_insert_with(|| {
                let id = u16::try_from(id).ok();
                let shape = id.and_then(|id| font.outline(id).ok());
                shape.map_or_else(Vec::new, |s| ink_in(&s.commands, band))
            });
            let at = |v: i64| i64::from(x.0) + (v * size).div_euclid(units);
            gaps.extend(ink.iter().map(|(a, b)| (at(*a) - room, at(*b) + room)));
        }
        if gaps.is_empty() {
            return whole;
        }
        let mut out = Vec::new();
        let mut on = i64::from(from.0);
        let au = |v: i64| Au(i32::try_from(v).unwrap_or(0));
        let end = i64::from(to.0);
        for (a, b) in union(gaps).into_iter().chain([(end, end)]) {
            // Less than a dot of it is left out too.
            if a.min(end) - on > room {
                out.push((au(on), au(a.min(end))));
            }
            on = on.max(b);
        }
        out
    }
}

/// Those that touch each other as one, from the left.
fn union(mut all: Vec<Span>) -> Vec<Span> {
    all.sort_unstable();
    let mut out: Vec<Span> = Vec::new();
    for s in all {
        match out.last_mut().filter(|last| s.0 <= last.1) {
            Some(last) => last.1 = last.1.max(s.1),
            None => out.push(s),
        }
    }
    out
}

type P = (i64, i64);

/// Where a shape is between two heights.
fn ink_in(commands: &[PathCmd], (low, high): Span) -> Vec<Span> {
    let edges = edges_of(commands);
    let mut out = Vec::new();
    for (a, b) in &edges {
        let (a, b) = if a.1 <= b.1 { (*a, *b) } else { (*b, *a) };
        if b.1 < low || a.1 > high {
            continue;
        }
        let ends = [a.1.max(low), b.1.min(high)].map(|y| crosses(a, b, y));
        out.push((ends[0].min(ends[1]), ends[0].max(ends[1])));
    }
    for y in [low, (low + high) / 2, high] {
        // Between two edges that go different ways is the inside.
        let mut at: Vec<(i64, i32)> = edges
            .iter()
            .filter(|(a, b)| (a.1 <= y) != (b.1 <= y))
            .map(|(a, b)| (crosses(*a, *b, y), if a.1 <= y { 1 } else { -1 }))
            .collect();
        at.sort_unstable();
        let mut around = 0;
        for pair in at.windows(2) {
            if let [(x, turn), (next, _)] = pair {
                around += turn;
                if around != 0 {
                    out.push((*x, *next));
                }
            }
        }
    }
    union(out)
}

/// Where the line from `a` to `b` is at the height `y`.
fn crosses(a: P, b: P, y: i64) -> i64 {
    if a.1 == b.1 {
        return if y <= a.1 { a.0 } else { b.0 };
    }
    a.0 + (b.0 - a.0) * (y - a.1) / (b.1 - a.1)
}

/// The edges of a shape, with four for each curve.
fn edges_of(commands: &[PathCmd]) -> Vec<(P, P)> {
    let at = |p: Pt| (i64::from(p.x), i64::from(p.y));
    let mut out = Vec::new();
    let (mut first, mut now) = ((0, 0), (0, 0));
    for c in commands {
        let to = match *c {
            PathCmd::MoveTo(p) => {
                (first, now) = (at(p), at(p));
                continue;
            }
            PathCmd::LineTo(p) => at(p),
            PathCmd::QuadTo(m, p) => {
                let (from, m, p) = (now, at(m), at(p));
                for t in 1..4 {
                    let on = |a: i64, m: i64, b: i64| {
                        (a * (4 - t) * (4 - t) + 2 * m * t * (4 - t) + b * t * t) / 16
                    };
                    let next = (on(from.0, m.0, p.0), on(from.1, m.1, p.1));
                    out.push((now, next));
                    now = next;
                }
                p
            }
            PathCmd::Close => first,
        };
        out.push((now, to));
        now = to;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(x: i32, y: i32) -> Pt {
        Pt { x, y }
    }

    /// A box with a box cut out of it, as the bowl of a letter below the line.
    fn ring() -> Vec<PathCmd> {
        let around = |all: [(i32, i32); 4]| {
            let [a, b, c, d] = all.map(|(x, y)| pt(x, y));
            [
                PathCmd::MoveTo(a),
                PathCmd::LineTo(b),
                PathCmd::LineTo(c),
                PathCmd::LineTo(d),
                PathCmd::Close,
            ]
        };
        let out = around([(0, -200), (100, -200), (100, 0), (0, 0)]);
        let hole = around([(20, -180), (20, -20), (80, -20), (80, -180)]);
        out.into_iter().chain(hole).collect()
    }

    #[test]
    fn a_line_stops_for_what_it_meets_and_not_for_what_is_empty() {
        assert_eq!(ink_in(&ring(), (-120, -100)), [(0, 20), (80, 100)]);
        // Along an edge it is all of it, and beside the letter it is nothing.
        assert_eq!(ink_in(&ring(), (-190, -170)), [(0, 100)]);
        assert_eq!(ink_in(&ring(), (-300, -250)), []);
        assert_eq!(ink_in(&ring(), (10, 40)), []);
    }

    #[test]
    fn a_curve_is_met_between_its_ends_too() {
        let bow = [
            PathCmd::MoveTo(pt(0, 0)),
            PathCmd::QuadTo(pt(50, -200), pt(100, 0)),
            PathCmd::Close,
        ];
        let [(a, b)] = ink_in(&bow, (-90, -80))[..] else {
            panic!("one piece");
        };
        assert!(a > 25 && b < 75, "{a} {b}");
    }
}
