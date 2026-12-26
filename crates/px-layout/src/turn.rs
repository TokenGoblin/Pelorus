//! What `transform`, `rotate` and `scale` do to a box besides moving it: turn it, flip it,
//! slant it, make it larger or smaller. Layout has moved the box already; paint, a click and
//! what a script asks for go by this.
//!
//! In integers, as all of layout: factors are in 1/65536.

use crate::geom::{Au, au};

/// One, as a factor.
pub const ONE: i32 = 1 << 16;

/// `x` becomes `m[0] x + m[2] y` and `y` becomes `m[1] x + m[3] y`, counted from `at`, and
/// then all of it moves by `to`. What goes away from the reader is smaller there: both, with
/// `to`, are divided by `1 + far[0] x + far[1] y` (css-transforms-2, section 7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Turn {
    pub m: [i32; 4],
    /// The point that all is counted from, on the page: where the box has it.
    pub at: (Au, Au),
    /// Where that goes, from there.
    pub to: (Au, Au),
    /// How much further away a place is for each Au that it is right of `at` and below it,
    /// in 1/2^32.
    pub far: [i32; 2],
}

/// A point or a length, in Au.
pub type P = (Au, Au);

/// How near a place is that goes anywhere: 1/2^32 of how near `at` is.
const NEAR: i128 = 1 << 32;

/// A point as two lengths that are still to be divided by the third. What is not more than
/// nothing there is behind the reader.
type Far = (i128, i128, i128);

fn whole(v: i128) -> Au {
    au(i32::try_from(v).unwrap_or(if v < 0 { i32::MIN } else { i32::MAX }))
}

fn from((x, y): P, at: P) -> (i128, i128) {
    (
        i128::from(x.0) - i128::from(at.0.0),
        i128::from(y.0) - i128::from(at.1.0),
    )
}

/// What is around the corners of a rectangle, where each goes, with what is nearer than
/// `least` cut off before. `None` if that is all of it.
fn around(corners: [Far; 4], least: i128) -> Option<[i128; 4]> {
    let mut out: Option<[i128; 4]> = None;
    let mut add = |(x, y, w): Far| {
        let (x, y) = (x.div_euclid(w), y.div_euclid(w));
        out = Some(out.map_or([x, y, x, y], |[l, t, r, b]| {
            [l.min(x), t.min(y), r.max(x), b.max(y)]
        }));
    };
    let next = corners.iter().cycle().skip(1);
    for (one, two) in corners.iter().zip(next) {
        if one.2 >= least {
            add(*one);
        }
        if (one.2 >= least) != (two.2 >= least) {
            // How far on the way there it is as near as that.
            let part = ((least - one.2) << 24) / (two.2 - one.2);
            let on = |a: i128, b: i128| a + ((b - a).saturating_mul(part) >> 24);
            add((on(one.0, two.0), on(one.1, two.1), least));
        }
    }
    out
}

impl Turn {
    /// One in the plane of the page, about a point that stays.
    #[must_use]
    pub fn flat(m: [i32; 4], at: P) -> Self {
        Self {
            m,
            at,
            to: (Au(0), Au(0)),
            far: [0, 0],
        }
    }

    /// Whether nothing in the box is further away than the rest of it.
    #[must_use]
    pub fn is_flat(&self) -> bool {
        self.far == [0, 0]
    }

    /// Where `at` is in the end.
    #[must_use]
    pub fn there(&self) -> P {
        let sum = |a: Au, b: Au| au(a.0.saturating_add(b.0));
        (sum(self.at.0, self.to.0), sum(self.at.1, self.to.1))
    }

    /// How many times larger an area becomes near `at`, in 1/2^32. Nothing is to be seen of a
    /// box when this is zero.
    #[must_use]
    pub fn determinant(&self) -> i64 {
        let whole = self.back(self.there()).2 >> 16;
        i64::try_from(whole).unwrap_or(if whole < 0 { i64::MIN } else { i64::MAX })
    }

    /// The factor, when all it does is to make a box larger or smaller.
    #[must_use]
    pub fn scale(&self) -> Option<i32> {
        let [a, b, c, d] = self.m;
        (a == d && a > 0 && b == 0 && c == 0 && self.is_flat()).then_some(a)
    }

    /// Where a point of the box goes, from `at`.
    fn forth(&self, p: P) -> Far {
        let [a, b, c, d] = self.m.map(i128::from);
        let [g, h] = self.far.map(i128::from);
        let (dx, dy) = from(p, self.at);
        let to = |p: i128, q: i128, by: Au| (p * dx + q * dy + (i128::from(by.0) << 16)) << 16;
        (
            to(a, c, self.to.0),
            to(b, d, self.to.1),
            NEAR + g * dx + h * dy,
        )
    }

    /// How many times nearer a point of the box is than `at`, in 1/65536.
    #[must_use]
    pub fn nearer(&self, p: P) -> i32 {
        let near = self.forth(p).2.max(1);
        i32::try_from((NEAR << 16) / near).unwrap_or(i32::MAX)
    }

    /// Which point of the box goes there, from `at`. How near that is has the sign that it has
    /// for `at` itself, or it is behind the reader.
    #[must_use]
    pub fn back(&self, p: P) -> (i128, i128, i128) {
        let [a, b, c, d] = self.m.map(i128::from);
        let [g, h] = self.far.map(i128::from);
        let (e, f) = (i128::from(self.to.0.0), i128::from(self.to.1.0));
        let (x, y) = from(p, self.at);
        (
            ((d << 32) - ((f * h) << 16)) * x
                + (((e * h) << 16) - (c << 32)) * y
                + ((c * f - e * d) << 32),
            (((f * g) << 16) - (b << 32)) * x
                + ((a << 32) - ((e * g) << 16)) * y
                + ((e * b - a * f) << 32),
            (b * h - d * g) * x + (c * g - a * h) * y + ((a * d - c * b) << 16),
        )
    }

    /// Where a point of the box goes.
    #[must_use]
    pub fn apply(&self, p: P) -> P {
        let (x, y, w) = self.forth(p);
        // What is behind the reader is as far off as anything is.
        let w = w.max(NEAR >> 10);
        let to = |v: i128, from: Au| whole((v + w / 2).div_euclid(w) + i128::from(from.0));
        (to(x, self.at.0), to(y, self.at.1))
    }

    /// Which point of the box went there.
    #[must_use]
    pub fn undo(&self, p: P) -> Option<P> {
        let at = self.back(self.there()).2;
        let (x, y, w) = self.back(p);
        if w == 0 || at == 0 || (w < 0) != (at < 0) {
            return None;
        }
        let to = |v: i128, from: Au| whole(v.div_euclid(w) + i128::from(from.0));
        Some((to(x, self.at.0), to(y, self.at.1)))
    }

    /// What is around the places where the corners of `[left, top, right, bottom]` go.
    #[must_use]
    pub fn around(&self, [left, top, right, bottom]: [Au; 4]) -> [Au; 4] {
        let corners = [(left, top), (right, top), (right, bottom), (left, bottom)];
        if self.is_flat() {
            let all = corners.map(|p| self.apply(p));
            let start = [au(i32::MAX), au(i32::MAX), au(i32::MIN), au(i32::MIN)];
            return all.iter().fold(start, |[l, t, r, b], (x, y)| {
                [l.min(*x), t.min(*y), r.max(*x), b.max(*y)]
            });
        }
        self.bounds(around(corners.map(|p| self.forth(p)), NEAR >> 8))
    }

    /// What of the box may be seen in this rectangle.
    #[must_use]
    pub fn around_back(&self, [left, top, right, bottom]: [Au; 4]) -> [Au; 4] {
        let at = self.back(self.there()).2;
        let of = |p: P| {
            let (x, y, w) = self.back(p);
            if at < 0 { (-x, -y, -w) } else { (x, y, w) }
        };
        let corners = [(left, top), (right, top), (right, bottom), (left, bottom)];
        self.bounds(around(corners.map(of), (at.abs() >> 12).max(1)))
    }

    fn bounds(&self, of: Option<[i128; 4]>) -> [Au; 4] {
        let Some([l, t, r, b]) = of else {
            let (x, y) = self.at;
            return [x, y, x, y];
        };
        let to = |v: i128, from: Au| whole(v + i128::from(from.0));
        let (x, y) = self.at;
        [to(l, x), to(t, y), to(r + 1, x), to(b + 1, y)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::px;

    fn at(m: [i32; 4]) -> Turn {
        Turn::flat(m, (px(10), px(20)))
    }

    #[test]
    fn a_point_goes_there_and_comes_back() {
        let quarter = at([0, ONE, -ONE, 0]);
        assert_eq!(quarter.apply((px(13), px(20))), (px(10), px(23)));
        assert_eq!(quarter.undo((px(10), px(23))), Some((px(13), px(20))));
        assert_eq!(quarter.scale(), None);
        let half = at([ONE / 2, 0, 0, ONE / 2]);
        assert_eq!(half.scale(), Some(ONE / 2));
        assert_eq!(half.apply((px(0), px(0))), (px(5), px(10)));
        assert_eq!(half.undo((px(5), px(10))), Some((px(0), px(0))));
        assert_eq!(at([0, 0, 0, ONE]).undo((px(1), px(1))), None);
        let all = [px(10), px(20), px(14), px(22)];
        assert_eq!(quarter.around(all), [px(8), px(20), px(10), px(24)]);
        // The largest there is does not wrap around.
        let far = at([i32::MAX, i32::MAX, i32::MIN, i32::MIN]);
        let _ = far.apply((au(i32::MAX), au(i32::MIN)));
        let _ = far.undo((au(i32::MAX), au(i32::MIN)));
    }

    #[test]
    fn what_goes_away_is_smaller() {
        // The left is at `at`, and 100 px right of that all is twice as far.
        let far = (NEAR / 6000) as i32;
        let door = Turn {
            to: (px(5), px(0)),
            far: [far, 0],
            ..at([ONE, 0, 0, ONE])
        };
        assert_eq!(door.apply((px(10), px(20))), (px(15), px(20)));
        let near = |(x, y): P, (u, v): P| (x - u).0.abs() < 3 && (y - v).0.abs() < 3;
        let there = door.apply((px(110), px(120)));
        assert!(near(there, (px(10) + au(105 * 30), px(70))), "{there:?}");
        assert!(near(door.undo(there).unwrap(), (px(110), px(120))));
        // What is as far off as anything ends 100 px right of it, and past that is nothing.
        assert_eq!(door.undo((px(10) + px(130), px(20))), None);
        let [l, t, r, b] = door.around([px(-500), px(20), px(10), px(30)]);
        assert!(l.0 < px(-10_000).0 && r == px(15) + au(1), "{l:?} {r:?}");
        assert!(t == px(20) && b.0 > px(1000).0);
        let [l, _, r, _] = door.around_back([px(15), px(20), px(50), px(40)]);
        assert!((l - px(10)).0.abs() < 3 && (r - px(10)).0 > px(58).0);
        // The largest there is does not wrap around.
        let far = Turn {
            m: [i32::MIN; 4],
            at: (au(i32::MIN), au(i32::MIN)),
            to: (au(i32::MIN), au(i32::MAX)),
            far: [i32::MAX, i32::MIN],
        };
        let most = (au(i32::MAX), au(i32::MAX));
        let _ = (far.apply(most), far.undo(most), far.determinant());
        let _ = far.around([au(i32::MIN), au(i32::MIN), most.0, most.1]);
        let _ = far.around_back([au(i32::MIN), au(i32::MIN), most.0, most.1]);
    }
}
