//! Blurring a plane of values. Integers only.
//!
//! As SVG's `feGaussianBlur` allows, three successive box blurs of
//! `d = floor(sigma * 3 * sqrt(2 pi) / 4 + 1/2)` pixels stand in for a Gaussian (for an even
//! `d`: two of `d`, off centre in opposite directions, and one of `d + 1`), which is within 3%
//! of the real curve.

/// The box sizes of the three passes as `(before, after)`: how many pixels each averages on
/// either side of the one it writes.
pub type Boxes = [(usize, usize); 3];

/// Those for boxes of `d` pixels. One of a pixel does nothing.
#[must_use]
pub fn boxes(d: usize) -> Option<Boxes> {
    if d < 2 {
        return None;
    }
    let h = d / 2;
    Some(if d % 2 == 1 {
        [(h, h); 3]
    } else {
        [(h, h - 1), (h - 1, h), (h, h)]
    })
}

/// Division by a box's size, rounded: what a sum of that many values comes to.
///
/// It is a multiplication by `m`, which is `2^40 / size` rounded up, so what is multiplied may
/// be over by less than `sum / 2^40` of one. That never reaches the next whole number as long
/// as `sum * size < 2^40`, and a sum is of `size` values below `2^16`: a box can be `2^12`.
/// None that is drawn is longer; one that was would be a little off.
#[derive(Clone, Copy)]
struct Mean {
    half: u64,
    m: u64,
}

impl Mean {
    fn of((before, after): (usize, usize)) -> Mean {
        let size = (before + after + 1) as u64;
        Mean {
            half: size / 2,
            m: (1u64 << 40).div_ceil(size),
        }
    }

    #[inline(always)]
    fn get(self, sum: u32) -> u32 {
        // Below 2^29 times below 2^40: neither step can pass an end.
        (u64::from(sum).wrapping_add(self.half).wrapping_mul(self.m) >> 40) as u32
    }
}

/// One averaging pass over `line`, with zeros beyond its ends.
fn average(line: &mut [u32], scratch: &mut Vec<u32>, (before, after): (usize, usize)) {
    // Zeros before and after it, so that no step has to look where it is.
    scratch.clear();
    scratch.resize(before + 1, 0);
    scratch.extend_from_slice(line);
    scratch.resize(before + 1 + line.len() + after, 0);
    let mean = Mean::of((before, after));
    let mut sum: u32 = scratch.iter().skip(before + 1).take(after).sum();
    let coming = scratch.get(before + 1 + after..).unwrap_or_default();
    for ((out, new), old) in line.iter_mut().zip(coming).zip(scratch.iter()) {
        sum = sum + new - old;
        *out = mean.get(sum);
    }
}

/// Blur a line of values, each below `1 << 16`.
pub fn line(line: &mut [u32], scratch: &mut Vec<u32>, by: &Boxes) {
    for pass in by {
        average(line, scratch, *pass);
    }
}

/// How many rows are blurred side by side.
const SIDE: usize = 8;

/// Blur every row of a picture, `w` pixels of four values to a row, each below `1 << 16`:
/// what [`line`] makes of each of the four. A few rows are stood on end at a time and are
/// columns then, of which many go at once.
pub fn every_row(plane: &mut [[u32; 4]], w: usize, by: &Boxes) {
    let w = w.max(1);
    let mut stood = vec![[[0u32; 4]; SIDE]; w];
    for rows in plane.chunks_mut(w * SIDE) {
        for (y, row) in rows.chunks_exact(w).enumerate() {
            for (across, v) in stood.iter_mut().zip(row) {
                if let Some(at) = across.get_mut(y) {
                    *at = *v;
                }
            }
        }
        let flat = stood.as_flattened_mut().as_flattened_mut();
        every_column(flat, SIDE * 4, by);
        for (y, row) in rows.chunks_exact_mut(w).enumerate() {
            for (across, v) in stood.iter().zip(row) {
                if let Some(at) = across.get(y) {
                    *v = *at;
                }
            }
        }
    }
}

/// Blur every column of a plane, `w` values to a row, each below `1 << 16`: what [`line`]
/// makes of each, all of them side by side.
pub fn every_column(plane: &mut [u32], w: usize, by: &Boxes) {
    let w = w.max(1);
    let high = plane.len() / w;
    let nothing = vec![0u32; w];
    let mut was = Vec::with_capacity(plane.len());
    for &(before, after) in by {
        was.clear();
        was.extend_from_slice(plane);
        let row = |y: Option<usize>| {
            let y = y.filter(|y| *y < high);
            y.and_then(|y| was.get(y * w..(y + 1) * w))
                .unwrap_or(&nothing)
        };
        let mean = Mean::of((before, after));
        let mut sum = vec![0u32; w];
        for y in 0..after {
            add(&mut sum, row(Some(y)));
        }
        for (y, out) in plane.chunks_exact_mut(w).enumerate() {
            let (new, old) = (row(Some(y + after)), row(y.checked_sub(before + 1)));
            step(&mut sum, new, old);
            for (o, s) in out.iter_mut().zip(&sum) {
                *o = mean.get(*s);
            }
        }
    }
}

#[inline(always)]
fn add(sum: &mut [u32], new: &[u32]) {
    for (s, v) in sum.iter_mut().zip(new) {
        *s += v;
    }
}

/// Go on by one place. What goes was there, and the sums are of values that are all in them,
/// so neither step can pass an end.
#[inline(always)]
fn step(sum: &mut [u32], new: &[u32], old: &[u32]) {
    for ((s, new), old) in sum.iter_mut().zip(new).zip(old) {
        *s = s.wrapping_add(*new).wrapping_sub(*old);
    }
}

/// Do something to every row of a plane, `w` values to a row, that has anything in it.
pub fn rows(plane: &mut [u32], w: usize, mut each: impl FnMut(&mut [u32])) {
    for row in plane.chunks_exact_mut(w.max(1)) {
        if row.iter().any(|v| *v > 0) {
            each(row);
        }
    }
}

/// The same with its columns.
pub fn columns(plane: &mut [u32], w: usize, mut each: impl FnMut(&mut [u32])) {
    let w = w.max(1);
    let mut column = vec![0u32; plane.len() / w];
    for x in 0..w {
        for (v, row) in column.iter_mut().zip(plane.chunks_exact(w)) {
            *v = row.get(x).copied().unwrap_or(0);
        }
        if column.iter().all(|v| *v == 0) {
            continue;
        }
        each(&mut column);
        for (v, row) in column.iter().zip(plane.chunks_exact_mut(w)) {
            if let Some(o) = row.get_mut(x) {
                *o = *v;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As it is said: the mean of a box, rounded, with nothing past the ends.
    fn plain(line: &[u32], (before, after): (usize, usize)) -> Vec<u32> {
        let size = (before + after + 1) as u32;
        let of = |i: usize| {
            let from = i.saturating_sub(before);
            let sum: u32 = line.iter().take(i + after + 1).skip(from).sum();
            (sum + size / 2) / size
        };
        (0..line.len()).map(of).collect()
    }

    fn values(n: usize, seed: u32) -> Vec<u32> {
        let mut v = seed;
        let next = |_| {
            v = v.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            if v & 0x300_0000 == 0 {
                0
            } else {
                (v >> 8) & 0xffff
            }
        };
        (0..n).map(next).collect()
    }

    #[test]
    fn a_blur_is_three_means() {
        for (n, d) in [
            (1, 2),
            (5, 3),
            (40, 2),
            (40, 7),
            (40, 60),
            (300, 128),
            (90, 5000),
        ] {
            let by = boxes(d).unwrap_or([(0, 0); 3]);
            let mut now = values(n, d as u32);
            let want = by.iter().fold(now.clone(), |l, b| plain(&l, *b));
            line(&mut now, &mut Vec::new(), &by);
            assert_eq!(now, want, "{n} {d}");
        }
    }

    #[test]
    fn columns_side_by_side_are_as_one_by_one() {
        for (w, h) in [(1, 9), (16, 30), (37, 21), (20, 0)] {
            for d in [2, 5, 24] {
                let by = boxes(d).unwrap_or([(0, 0); 3]);
                let (mut a, mut b) = (values(w * h, 7), values(w * h, 7));
                every_column(&mut a, w, &by);
                columns(&mut b, w, |c| line(c, &mut Vec::new(), &by));
                assert_eq!(a, b, "{w} {h} {d}");
            }
        }
    }

    #[test]
    fn four_values_side_by_side_are_as_one_by_one() {
        for (w, d) in [(1, 3), (30, 2), (30, 9), (30, 70)] {
            let by = boxes(d).unwrap_or([(0, 0); 3]);
            let four: Vec<Vec<u32>> = (0..4).map(|i| values(w * 3, i)).collect();
            let of = |i: usize| [0, 1, 2, 3].map(|c| four[c][i]);
            let mut a: Vec<[u32; 4]> = (0..w * 3).map(of).collect();
            every_row(&mut a, w, &by);
            for (c, mut one) in four.into_iter().enumerate() {
                rows(&mut one, w, |r| line(r, &mut Vec::new(), &by));
                assert!(a.iter().map(|v| v[c]).eq(one), "{w} {d}");
            }
        }
    }

    #[test]
    fn a_mean_is_a_division() {
        for size in [1u32, 2, 3, 7, 100, 4095] {
            let m = Mean::of((0, size as usize - 1));
            for n in [0, 1, size / 2, size, size * 65_535 / 3, size * 65_535] {
                for near in [n.saturating_sub(1), n, n + 1] {
                    assert_eq!(m.get(near), (near + size / 2) / size, "{near} / {size}");
                }
            }
        }
    }
}
