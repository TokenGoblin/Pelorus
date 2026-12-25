//! Integer geometry in logical pixels, origin at the window's top-left, and how large one of
//! those is on a screen.

/// How many pixels of the screen a logical one is, in 96ths: what the reader has set their
/// screen to. 96 is one to one, 120 is what Windows calls 125 %.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Scale(i32);

impl Scale {
    pub const ONE: Scale = Scale(96);

    /// Dots per inch, as the system says it: from one to one up to four to one.
    #[must_use]
    pub fn from_dpi(dpi: u32) -> Scale {
        Scale(i32::try_from(dpi).unwrap_or(96).clamp(96, 384))
    }

    #[must_use]
    pub fn dpi(self) -> i32 {
        self.0
    }

    /// How thick a line is: never more than it should be, and never nothing.
    #[must_use]
    pub fn line(self, width: i32) -> i32 {
        clamped(i64::from(width) * i64::from(self.0) / 96).max(1)
    }

    /// The nearest logical pixel to one of the screen.
    #[must_use]
    pub fn back(self, v: i32) -> i32 {
        let v = (i64::from(v) * 96 + i64::from(self.0) / 2).div_euclid(i64::from(self.0));
        clamped(v)
    }

    /// A rectangle in pixels of the screen. Its edges are rounded and not its size, so what
    /// touches still does.
    #[must_use]
    pub fn rect(self, r: Rect) -> Rect {
        let (x, y) = (r.x * self, r.y * self);
        Rect::new(x, y, r.right() * self - x, r.bottom() * self - y)
    }

    #[must_use]
    pub fn point(self, p: Point) -> Point {
        Point {
            x: p.x * self,
            y: p.y * self,
        }
    }
}

impl std::ops::Mul<Scale> for i32 {
    type Output = i32;

    /// So many logical pixels in pixels of the screen, the nearest whole number.
    fn mul(self, s: Scale) -> i32 {
        clamped((i64::from(self) * i64::from(s.0) + 48).div_euclid(96))
    }
}

fn clamped(v: i64) -> i32 {
    i32::try_from(v).unwrap_or(if v < 0 { i32::MIN } else { i32::MAX })
}

/// A point.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

/// A size. Never negative: constructors clamp.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Size {
    pub w: i32,
    pub h: i32,
}

impl Size {
    pub fn new(w: i32, h: i32) -> Size {
        Size {
            w: w.max(0),
            h: h.max(0),
        }
    }
}

/// A rectangle with non-negative width and height.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect {
            x,
            y,
            w: w.max(0),
            h: h.max(0),
        }
    }

    pub fn right(&self) -> i32 {
        self.x.saturating_add(self.w)
    }

    pub fn bottom(&self) -> i32 {
        self.y.saturating_add(self.h)
    }

    pub fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }

    /// Half-open: the right and bottom edges are outside.
    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.x < self.right() && p.y >= self.y && p.y < self.bottom()
    }

    /// Shrink by `d` on every side (grow if negative).
    pub fn inset(&self, d: i32) -> Rect {
        Rect::new(
            self.x.saturating_add(d),
            self.y.saturating_add(d),
            self.w.saturating_sub(d.saturating_mul(2)),
            self.h.saturating_sub(d.saturating_mul(2)),
        )
    }

    /// The overlap, or an empty rectangle when there is none.
    pub fn intersect(&self, o: Rect) -> Rect {
        let x0 = self.x.max(o.x);
        let y0 = self.y.max(o.y);
        let x1 = self.right().min(o.right());
        let y1 = self.bottom().min(o.bottom());
        if x1 <= x0 || y1 <= y0 {
            Rect::default()
        } else {
            Rect::new(x0, y0, x1 - x0, y1 - y0)
        }
    }

    pub fn center(&self) -> Point {
        Point {
            x: self.x + self.w / 2,
            y: self.y + self.h / 2,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scale_rounds_to_the_nearest_and_leaves_no_gaps() {
        let s = Scale::from_dpi(120);
        assert_eq!((1 * s, 2 * s, 3 * s, -1 * s, 100 * s), (1, 3, 4, -1, 125));
        assert_eq!((1 * Scale::from_dpi(144), 1 * Scale::ONE), (2, 1));
        let lines = [96, 144, 192, 288].map(|d| Scale::from_dpi(d).line(1));
        assert_eq!(lines, [1, 1, 2, 3]);
        assert_eq!(
            (Scale::from_dpi(0), Scale::from_dpi(9999).dpi()),
            (Scale::ONE, 384)
        );
        for dpi in 96..=384 {
            let s = Scale::from_dpi(dpi);
            assert_eq!(s.back(217 * s), 217, "{dpi}");
            let (a, b) = (Rect::new(3, 5, 7, 9), Rect::new(10, 14, 11, 1));
            assert_eq!(s.rect(a).right(), s.rect(b).x);
            assert_eq!(s.rect(a).bottom(), s.rect(b).y);
        }
    }

    #[test]
    fn contains_is_half_open() {
        let r = Rect::new(2, 3, 4, 5);
        assert!(r.contains(Point { x: 2, y: 3 }));
        assert!(r.contains(Point { x: 5, y: 7 }));
        assert!(!r.contains(Point { x: 6, y: 3 }));
        assert!(!r.contains(Point { x: 2, y: 8 }));
        assert!(!Rect::new(0, 0, 0, 5).contains(Point { x: 0, y: 0 }));
    }

    #[test]
    fn negative_sizes_clamp_and_inset_cannot_go_negative() {
        assert_eq!(Rect::new(0, 0, -4, 3).w, 0);
        assert_eq!(Rect::new(0, 0, 4, 4).inset(5).w, 0);
        assert_eq!(Rect::new(0, 0, 4, 4).inset(-1), Rect::new(-1, -1, 6, 6));
        assert_eq!(Size::new(-1, 2), Size { w: 0, h: 2 });
    }
}
