//! `box-shadow` coverage: a rounded rectangle, blurred. Integer only.
//!
//! CSS asks for a Gaussian whose standard deviation is half the blur radius. As in
//! SVG's `feGaussianBlur`, three successive box blurs of
//! `d = floor(sigma * 3 * sqrt(2 pi) / 4 + 1/2)` pixels stand in for it (for an even
//! `d`: two of `d`, off centre in opposite directions, and one of `d + 1`), which is
//! within 3% of the real curve.
//!
//! A shape without rounded corners is the product of a horizontal and a vertical
//! profile, and so is its blur; only a rounded one needs the whole mask blurred.

use crate::round::{Curved, Shape};
use px_image::blur;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

/// Largest blur radius drawn, in pixels; a larger one is drawn as this. It bounds
/// the margin around the visible part that has to be computed.
pub const MAX_BLUR_PX: i64 = 300;

/// Coverage is kept with this many extra bits between passes, so that three
/// roundings do not show as bands.
const FULL: u32 = 255 << 8;

/// A half-open pixel window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Window {
    pub x0: i64,
    pub y0: i64,
    pub x1: i64,
    pub y1: i64,
}

/// The three passes for a blur.
fn passes(blur_au: i64) -> Option<blur::Boxes> {
    let blur = blur_au.clamp(0, MAX_BLUR_PX * 60);
    // sigma = blur / 2; 3 * sqrt(2 pi) / 4 = 1.87997.
    blur::boxes(usize::try_from((blur * 187_997 / 120 + 50_000) / 100_000).unwrap_or(0))
}

/// How far past its edge a shape with this blur reaches, in pixels.
pub(crate) fn reach(blur_au: i64) -> i64 {
    passes(blur_au).map_or(0, |p| p.iter().map(|(a, b)| a.max(b)).sum::<usize>() as i64)
}

/// Blur a plane of values, `w` to a row, as much as a shadow with this blur is. There is
/// nothing past its edges.
pub(crate) fn blur_plane(plane: &mut [u32], w: usize, blur_au: i64) {
    let Some(p) = passes(blur_au).filter(|_| w > 0) else {
        return;
    };
    let mut scratch = Vec::new();
    blur::rows(plane, w, |row| blur::line(row, &mut scratch, &p));
    blur::every_column(plane, w, &p);
}

/// Blur a picture of four values a pixel, `w` pixels to a row, as much as a shadow with this
/// blur is. There is nothing past its edges.
pub(crate) fn blur_picture(plane: &mut [[u32; 4]], w: usize, blur_au: i64) {
    let Some(p) = passes(blur_au).filter(|_| w > 0) else {
        return;
    };
    blur::every_row(plane, w, &p);
    blur::every_column(plane.as_flattened_mut(), w * 4, &p);
}

/// The coverage (`0..=255`) of `shape` blurred by `blur_au`, for every pixel of
/// `win`, row by row. Pixels outside `win` count: the result is a window onto the
/// whole blurred shape.
pub(crate) fn blurred(shape: &Curved, blur_au: i64, win: Window) -> Vec<u8> {
    let (w, h) = (win.x1 - win.x0, win.y1 - win.y0);
    if w <= 0 || h <= 0 {
        return Vec::new();
    }
    let (w, h) = (w as usize, h as usize);
    let Some(p) = passes(blur_au) else {
        let mut out = Vec::with_capacity(w * h);
        for y in win.y0..win.y1 {
            for x in win.x0..win.x1 {
                out.push(shape.coverage(x, y) as u8);
            }
        }
        return out;
    };
    let m = reach(blur_au);
    let mut scratch = Vec::new();
    let round = |v: u32| ((v + 128) >> 8).min(255) as u8;
    // The margin is needed only while filtering.
    let (ex, ey) = (w + 2 * m as usize, h + 2 * m as usize);
    if !shape.is_rounded() {
        let mut profile = |from: i64, n: usize, a: i64, b: i64| -> Vec<u32> {
            let mut line: Vec<u32> = (0..n as i64)
                .map(|i| {
                    if (a..b).contains(&(from + i)) {
                        FULL
                    } else {
                        0
                    }
                })
                .collect();
            blur::line(&mut line, &mut scratch, &p);
            line
        };
        let px = profile(win.x0 - m, ex, shape.x0, shape.x1);
        let py = profile(win.y0 - m, ey, shape.y0, shape.y1);
        let mut out = Vec::with_capacity(w * h);
        for v in py.iter().skip(m as usize).take(h) {
            for u in px.iter().skip(m as usize).take(w) {
                out.push(round(
                    ((u64::from(*u) * u64::from(*v) + u64::from(FULL) / 2) / u64::from(FULL))
                        as u32,
                ));
            }
        }
        return out;
    }
    // Rows first: only the rows of the extended window that the shape touches hold
    // anything, and of each only the wanted columns are kept.
    let mut kept = vec![0u32; w * ey];
    let mut line = vec![0u32; ex];
    for (j, out) in kept.chunks_exact_mut(w).enumerate() {
        let y = win.y0 - m + j as i64;
        if y < shape.y0 || y >= shape.y1 {
            continue;
        }
        for (i, v) in line.iter_mut().enumerate() {
            *v = shape.coverage(win.x0 - m + i as i64, y) << 8;
        }
        blur::line(&mut line, &mut scratch, &p);
        out.copy_from_slice(line.get(m as usize..m as usize + w).unwrap_or_default());
    }
    // Then columns.
    blur::every_column(&mut kept, w, &p);
    let seen = kept.iter().skip(w * m as usize).take(w * h);
    seen.map(|v| round(*v)).collect()
}

/// A blurred shape, of which only as much is worked out as differs from what is beside it.
#[derive(Clone)]
pub(crate) struct Soft {
    mask: Rc<[u8]>,
    /// How far around the shape it goes, and how wide a row of it is.
    reach: i64,
    wide: i64,
    x: Along,
    y: Along,
}

/// Where along the mask a place along the shape is.
#[derive(Clone, Copy)]
struct Along {
    /// Where the shape starts, and how long it is.
    from: i64,
    long: i64,
    /// How long the one that was blurred is, and which place of it stands for all between.
    short: i64,
    mid: i64,
}

impl Along {
    fn at(self, v: i64) -> i64 {
        let v = v - self.from;
        let after = self.short - 1 - self.mid;
        if self.long == self.short || v <= self.mid {
            v
        } else if v >= self.long - after {
            v - (self.long - self.short)
        } else {
            self.mid
        }
    }
}

/// Bytes of a mask that is kept, and of all of them.
const MASK: i64 = 1 << 18;
const MASKS: usize = 1 << 22;

type Masks = BTreeMap<(Shape, i64), Rc<[u8]>>;

/// `shape` blurred, from those that were before or for the next that is like it. Boxes in all
/// sizes with the same corners are alike. `None` for one that is too big for that.
pub(crate) fn soft(shape: &Shape, blur_au: i64) -> Option<Soft> {
    thread_local! {
        static KNOWN: RefCell<(usize, Masks)> = const { RefCell::new((0, Masks::new())) };
    }
    let m = reach(blur_au);
    let (short, mx, my) = shape.shrunk(m);
    let (wide, high) = (short.x1 + 2 * m, short.y1 + 2 * m);
    if short.x1 <= 0 || short.y1 <= 0 || wide.checked_mul(high)? > MASK {
        return None;
    }
    let mask = KNOWN.with(|k| {
        let (held, known) = &mut *k.borrow_mut();
        if let Some(mask) = known.get(&(short, blur_au)) {
            return mask.clone();
        }
        let win = Window {
            x0: -m,
            y0: -m,
            x1: short.x1 + m,
            y1: short.y1 + m,
        };
        let mask: Rc<[u8]> = blurred(&short.curved(), blur_au, win).into();
        if *held + mask.len() > MASKS {
            known.clear();
            *held = 0;
        }
        *held += mask.len();
        known.insert((short, blur_au), mask.clone());
        mask
    });
    let along = |from, to, short, mid| Along {
        from,
        long: to - from,
        short,
        mid,
    };
    Some(Soft {
        mask,
        reach: m,
        wide,
        x: along(shape.x0, shape.x1, short.x1, mx),
        y: along(shape.y0, shape.y1, short.y1, my),
    })
}

impl Soft {
    /// Its coverage of the pixels `x0..x1` of row `y`.
    pub(crate) fn row(&self, y: i64, x0: i64, x1: i64) -> impl Iterator<Item = u32> + '_ {
        let from = (self.y.at(y) + self.reach) * self.wide;
        let row = usize::try_from(from).ok();
        let row = row.and_then(|f| self.mask.get(f..f + self.wide as usize));
        (x0..x1).map(move |x| {
            let at = usize::try_from(self.x.at(x) + self.reach).ok();
            let v = at.and_then(|at| row?.get(at));
            v.copied().map_or(0, u32::from)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display_list::{Corner, CornerShape, Rect, RoundedRect};
    use px_layout::geom::{Au, px};

    fn shape(x: i32, y: i32, w: i32, h: i32, r: i32) -> Curved {
        let k = Corner {
            rx: px(r),
            ry: px(r),
            shape: CornerShape::ROUND,
        };
        Shape::from_item(&RoundedRect::new(
            Rect {
                x: px(x),
                y: px(y),
                width: px(w),
                height: px(h),
            },
            [k; 4],
        ))
        .curved()
    }
    const WIN: Window = Window {
        x0: -40,
        y0: -40,
        x1: 140,
        y1: 100,
    };
    fn at(m: &[u8], x: i64, y: i64) -> u8 {
        m[((y - WIN.y0) * (WIN.x1 - WIN.x0) + x - WIN.x0) as usize]
    }

    /// What is kept of a shadow says the same of every pixel as blurring all of it, and boxes
    /// of all sizes with the same corners share it.
    #[test]
    fn a_kept_shadow_is_the_blurred_shape() {
        for (w, h, r, blur) in [
            (90, 70, 8, 6),
            (90, 70, 0, 6),
            (30, 70, 15, 20),
            (12, 9, 3, 30),
            (99, 20, 40, 5),
            (60, 40, 10, 0),
        ] {
            let s = shape(7, -3, w, h, r);
            let blur = i64::from(px(blur).0);
            let whole = blurred(&s, blur, WIN);
            let soft = soft(&s, blur).unwrap();
            let m = reach(blur);
            for y in (s.y0 - m).max(WIN.y0)..(s.y1 + m).min(WIN.y1) {
                let (x0, x1) = ((s.x0 - m).max(WIN.x0), (s.x1 + m).min(WIN.x1));
                for (x, v) in (x0..x1).zip(soft.row(y, x0, x1)) {
                    assert_eq!(
                        v,
                        u32::from(at(&whole, x, y)),
                        "{w}x{h} {r} {blur}: {x},{y}"
                    );
                }
            }
        }
        let (a, b) = (shape(0, 0, 400, 300, 8), shape(5, 5, 900, 70, 8));
        let (a, b) = (soft(&a, 300).unwrap(), soft(&b, 300).unwrap());
        assert!(Rc::ptr_eq(&a.mask, &b.mask));
        assert!(soft(&shape(0, 0, 4000, 4000, 900), 300).is_none());
    }

    #[test]
    fn no_blur_is_the_shape_itself() {
        let s = shape(0, 0, 100, 60, 12);
        let m = blurred(&s, 0, WIN);
        for y in WIN.y0..WIN.y1 {
            for x in WIN.x0..WIN.x1 {
                assert_eq!(u32::from(at(&m, x, y)), s.coverage(x, y));
            }
        }
    }

    #[test]
    fn a_straight_edge_is_half_covered_and_fades_both_ways() {
        let m = blurred(&shape(0, 0, 100, 60, 0), i64::from(px(20).0), WIN);
        let (inside, outside) = (at(&m, 0, 30), at(&m, -1, 30));
        assert!(inside > 127 && outside < 128 && inside - outside < 16);
        assert_eq!(
            at(&m, 50, 30),
            254.max(at(&m, 50, 30)),
            "the middle is full"
        );
        assert_eq!(at(&m, -30, 30), 0, "beyond the reach");
        // One standard deviation out, a Gaussian edge is at 16%.
        let one = f64::from(at(&m, -10, 30)) / 255.0;
        assert!((0.13..0.19).contains(&one), "{one}");
        for x in -39..50 {
            assert!(at(&m, x, 30) >= at(&m, x - 1, 30), "monotone at {x}");
        }
        assert_eq!(at(&m, -5, 30), at(&m, 104, 30), "symmetric");
    }

    #[test]
    fn the_two_routes_agree_on_a_square_corner() {
        // A radius too small to change a pixel's samples much, through the full
        // mask, against the separable product.
        for blur in [4, 5, 13, 20] {
            let a = blurred(&shape(0, 0, 100, 60, 0), i64::from(px(blur).0), WIN);
            let b = blurred(&shape(0, 0, 100, 60, 1), i64::from(px(blur).0), WIN);
            let worst = a.iter().zip(&b).map(|(a, b)| a.abs_diff(*b)).max();
            assert!(worst <= Some(8), "blur {blur}: {worst:?}");
        }
    }

    #[test]
    fn a_window_is_a_window() {
        for r in [0, 20] {
            let s = shape(0, 0, 100, 60, r);
            let blur = i64::from(px(15).0);
            let whole = blurred(&s, blur, WIN);
            let part = Window {
                x0: 3,
                y0: -7,
                x1: 9,
                y1: 2,
            };
            let mut it = blurred(&s, blur, part).into_iter();
            for y in part.y0..part.y1 {
                for x in part.x0..part.x1 {
                    assert_eq!(it.next(), Some(at(&whole, x, y)), "{x},{y} r={r}");
                }
            }
        }
    }

    #[test]
    fn extremes_are_bounded() {
        assert!(reach(i64::from(i32::MAX)) < 500);
        let s = Shape::from_item(&RoundedRect::new(
            Rect {
                x: Au(i32::MIN / 2),
                y: Au(i32::MIN / 2),
                width: Au(i32::MAX),
                height: Au(i32::MAX),
            },
            [Corner::SQUARE_CORNER; 4],
        ))
        .curved();
        let m = blurred(&s, i64::from(i32::MAX), WIN);
        assert!(m.iter().all(|v| *v >= 254));
        assert!(blurred(&s, 0, Window { x1: WIN.x0, ..WIN }).is_empty());
    }
}
