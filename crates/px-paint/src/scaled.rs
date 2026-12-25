//! Pictures in the size they are drawn in, kept from one frame to the next.
//!
//! A page that scrolls shows the same pictures in the same sizes many times a second. Each
//! row is worked out when it is first in sight, and what is kept never changes what is drawn:
//! it is what [`crate::image::scale`] says, for as long as the picture is the same one.

use crate::display_list::{Color, ImageData, ImageFilter};
use std::cell::RefCell;
use std::sync::{Arc, Weak};

/// The most bytes that are kept of all pictures together.
const MOST: usize = 48 << 20;
/// The most bytes of a picture that is kept.
const MOST_OF_ONE: usize = 12 << 20;

/// A row of a picture: whether it has been worked out, and whether all of it is solid.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Row {
    Unknown,
    Solid,
    Mixed,
}

struct Scaled {
    /// Which picture. As long as this is held, no other can be at its address.
    of: Weak<ImageData>,
    size: (u32, u32),
    filter: ImageFilter,
    rows: Vec<Row>,
    pixels: Vec<u8>,
    /// When it was last drawn.
    used: u64,
}

#[derive(Default)]
struct Kept {
    pictures: Vec<Scaled>,
    bytes: usize,
    now: u64,
}

thread_local! {
    static KEPT: RefCell<Kept> = RefCell::default();
}

/// Tell `put` of the rows `y0..y1` of `img` drawn `size` big, from column `x0` to `x1`: which,
/// its pixels as RGBA, and whether all of them are solid.
pub(crate) fn each_row(
    img: &Arc<ImageData>,
    size: (u32, u32),
    filter: ImageFilter,
    (x0, x1): (u32, u32),
    (y0, y1): (u32, u32),
    mut put: impl FnMut(u32, &[u8], bool),
) {
    let bytes = (size.0 as usize)
        .saturating_mul(size.1 as usize)
        .saturating_mul(4);
    let (from, to) = (x0 as usize * 4, x1 as usize * 4);
    let known = bytes <= MOST_OF_ONE
        && KEPT.with(|k| {
            let Ok(mut k) = k.try_borrow_mut() else {
                return false;
            };
            let Some(it) = k.of(img, size, filter, bytes) else {
                return false;
            };
            it.work_out(img, (y0, y1));
            let wide = size.0 as usize * 4;
            for y in y0..y1 {
                let at = y as usize * wide;
                let row = it.pixels.get(at + from..at + to).unwrap_or_default();
                put(y, row, it.rows.get(y as usize) == Some(&Row::Solid));
            }
            true
        });
    if known {
        return;
    }
    // Too big to keep: only what is in sight, one row at a time.
    let mut row = Vec::with_capacity(to.saturating_sub(from));
    let mut scaler = crate::image::Scaler::new(img, size.0, size.1, (x0, x1), (y0, y1), filter);
    for y in y0..y1 {
        row.clear();
        let Some(s) = &mut scaler else { return };
        s.row(y, |c| row.extend_from_slice(&bytes_of(c)));
        put(y, &row, row.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
    }
}

fn bytes_of(c: Color) -> [u8; 4] {
    [c.r, c.g, c.b, c.a]
}

impl Kept {
    /// Where a picture is kept in a size, if it can be.
    fn of(
        &mut self,
        img: &Arc<ImageData>,
        size: (u32, u32),
        filter: ImageFilter,
        bytes: usize,
    ) -> Option<&mut Scaled> {
        self.now += 1;
        let now = self.now;
        let same = |s: &Scaled| {
            std::ptr::eq(s.of.as_ptr(), Arc::as_ptr(img)) && s.size == size && s.filter == filter
        };
        if let Some(at) = self.pictures.iter().position(same) {
            let it = self.pictures.get_mut(at)?;
            it.used = now;
            return Some(it);
        }
        self.make_room(bytes);
        self.bytes += bytes;
        self.pictures.push(Scaled {
            of: Arc::downgrade(img),
            size,
            filter,
            rows: vec![Row::Unknown; size.1 as usize],
            pixels: vec![0; bytes],
            used: now,
        });
        self.pictures.last_mut()
    }

    /// Forget pictures that are gone, and those drawn longest ago for as long as `bytes` more
    /// do not fit.
    fn make_room(&mut self, bytes: usize) {
        self.pictures.retain(|s| s.of.strong_count() > 0);
        self.bytes = self.pictures.iter().map(|s| s.pixels.len()).sum();
        if self.bytes + bytes <= MOST {
            return;
        }
        // Half of it at once, so that not every new picture has to look.
        self.pictures.sort_by_key(|s| std::cmp::Reverse(s.used));
        let mut held = 0;
        self.pictures.retain(|s| {
            held += s.pixels.len();
            held + bytes <= MOST / 2
        });
        self.bytes = self.pictures.iter().map(|s| s.pixels.len()).sum();
    }
}

impl Scaled {
    fn work_out(&mut self, img: &ImageData, (y0, y1): (u32, u32)) {
        let unknown = |y: &u32| self.rows.get(*y as usize) == Some(&Row::Unknown);
        let (Some(from), Some(to)) = ((y0..y1).find(unknown), (y0..y1).rev().find(unknown)) else {
            return;
        };
        let (w, h) = self.size;
        let Some(mut s) = crate::image::Scaler::new(img, w, h, (0, w), (from, to + 1), self.filter)
        else {
            return;
        };
        let wide = w as usize * 4;
        for y in from..=to {
            let at = y as usize;
            let (Some(state), Some(row)) = (
                self.rows.get_mut(at),
                self.pixels.get_mut(at * wide..(at + 1) * wide),
            ) else {
                return;
            };
            if *state != Row::Unknown {
                continue;
            }
            let mut solid = true;
            let mut out = row.as_chunks_mut::<4>().0.iter_mut();
            s.row(y, |c| {
                solid &= c.a == 255;
                if let Some(o) = out.next() {
                    *o = bytes_of(c);
                }
            });
            *state = if solid { Row::Solid } else { Row::Mixed };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(w: u32, h: u32, by: u32) -> Arc<ImageData> {
        let rgba = (0..h).flat_map(|y| {
            (0..w).flat_map(move |x| {
                let solid = y % 7 != 3 || !(x + by).is_multiple_of(5);
                let a = if solid { 255 } else { (x * 40) as u8 };
                [(x * by) as u8, (y * 30) as u8, (x ^ y) as u8, a]
            })
        });
        Arc::new(ImageData {
            width: w,
            height: h,
            natural: (w, h),
            rgba: rgba.collect(),
        })
    }

    /// What is kept is what scaling it says, whichever part is asked for first.
    #[test]
    fn a_kept_picture_is_the_scaled_one() {
        for (w, h) in [(9, 40), (40, 90), (31, 21), (100, 7)] {
            let img = picture(31, 21, 9);
            for filter in [ImageFilter::Smooth, ImageFilter::Nearest] {
                for (x, y) in [((3, 8), (2, 6)), ((0, w), (0, h)), ((1, 5), (4, 7))] {
                    let mut want = crate::image::scale(&img, w, h, x, y, filter).into_iter();
                    each_row(&img, (w, h), filter, x, y, |_, row, solid| {
                        assert_eq!(row.len(), (x.1 - x.0) as usize * 4);
                        for p in row.as_chunks::<4>().0 {
                            assert_eq!(want.next().map(bytes_of).as_ref(), Some(p));
                            assert!(!solid || p[3] == 255);
                        }
                    });
                    assert!(want.next().is_none());
                }
            }
        }
    }

    #[test]
    fn no_more_is_kept_than_there_is_room_for() {
        for n in 0..40u32 {
            let img = picture(4, 4, n);
            for size in [(1000, 1000), (1700, 1700), (4000, 4000)] {
                let mut rows = 0;
                each_row(
                    &img,
                    size,
                    ImageFilter::Smooth,
                    (0, 9),
                    (5, 9),
                    |_, _, _| rows += 1,
                );
                assert_eq!(rows, 4);
                let held = KEPT.with(|k| {
                    let k = k.borrow();
                    assert_eq!(
                        k.bytes,
                        k.pictures.iter().map(|s| s.pixels.len()).sum::<usize>()
                    );
                    k.bytes
                });
                assert!(held <= MOST);
            }
        }
        // Those that are gone go when another comes.
        let img = picture(4, 4, 1);
        each_row(
            &img,
            (8, 8),
            ImageFilter::Smooth,
            (0, 8),
            (0, 8),
            |_, _, _| {},
        );
        assert_eq!(KEPT.with(|k| k.borrow().pictures.len()), 1);
    }
}
