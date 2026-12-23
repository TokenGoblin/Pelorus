//! What `transform`, `rotate` and `scale` do to a box besides moving it: turn it, flip it,
//! slant it, make it larger or smaller. Layout has moved the box already; paint, a click and
//! what a script asks for go by this.
//!
//! In integers, as all of layout: factors are in 1/65536.

use crate::geom::{Au, au};

/// One, as a factor.
pub const ONE: i32 = 1 << 16;

/// `x` becomes `m[0] x + m[2] y` and `y` becomes `m[1] x + m[3] y`, counted from `at`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Turn {
    pub m: [i32; 4],
    /// The point that stays where it is, on the page.
    pub at: (Au, Au),
}

/// A point or a length, in Au.
pub type P = (Au, Au);

fn whole(v: i128) -> Au {
    au(i32::try_from(v).unwrap_or(if v < 0 { i32::MIN } else { i32::MAX }))
}

impl Turn {
    /// How many times larger an area becomes, in 1/2^32. Nothing is to be seen of a box when
    /// this is zero.
    #[must_use]
    pub fn determinant(&self) -> i64 {
        let [a, b, c, d] = self.m.map(i64::from);
        (a * d).saturating_sub(b * c)
    }

    /// The factor, when all it does is to make a box larger or smaller.
    #[must_use]
    pub fn scale(&self) -> Option<i32> {
        let [a, b, c, d] = self.m;
        (a == d && a > 0 && b == 0 && c == 0).then_some(a)
    }

    /// Where a point of the box goes.
    #[must_use]
    pub fn apply(&self, (x, y): P) -> P {
        let [a, b, c, d] = self.m.map(i128::from);
        let (dx, dy) = (
            i128::from(x.0) - i128::from(self.at.0.0),
            i128::from(y.0) - i128::from(self.at.1.0),
        );
        let to = |p: i128, q: i128, from: Au| {
            whole(((p * dx + q * dy + i128::from(ONE / 2)) >> 16) + i128::from(from.0))
        };
        (to(a, c, self.at.0), to(b, d, self.at.1))
    }

    /// Which point of the box went there.
    #[must_use]
    pub fn undo(&self, (x, y): P) -> Option<P> {
        let det = i128::from(self.determinant());
        if det == 0 {
            return None;
        }
        let [a, b, c, d] = self.m.map(i128::from);
        let (dx, dy) = (
            i128::from(x.0) - i128::from(self.at.0.0),
            i128::from(y.0) - i128::from(self.at.1.0),
        );
        let to = |p: i128, q: i128, from: Au| {
            whole(((p * dx + q * dy) << 16).div_euclid(det) + i128::from(from.0))
        };
        Some((to(d, -c, self.at.0), to(-b, a, self.at.1)))
    }

    /// What is around the places where the corners of `[left, top, right, bottom]` go.
    #[must_use]
    pub fn around(&self, [left, top, right, bottom]: [Au; 4]) -> [Au; 4] {
        let all = [
            self.apply((left, top)),
            self.apply((right, top)),
            self.apply((right, bottom)),
            self.apply((left, bottom)),
        ];
        let start = [au(i32::MAX), au(i32::MAX), au(i32::MIN), au(i32::MIN)];
        all.iter().fold(start, |[l, t, r, b], (x, y)| {
            [l.min(*x), t.min(*y), r.max(*x), b.max(*y)]
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::px;

    fn at(m: [i32; 4]) -> Turn {
        Turn {
            m,
            at: (px(10), px(20)),
        }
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
}
