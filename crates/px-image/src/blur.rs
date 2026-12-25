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
#[derive(Clone, Copy)]
struct Mean {
    half: u32,
    size: u32,
    m: u64,
}

const LONGEST: u32 = 1 << 12;

impl Mean {
    fn of(size: usize) -> Mean {
        let size = u32::try_from(size).unwrap_or(u32::MAX).max(1);
        Mean {
            half: size / 2,
            size,
            m: (1u64 << 40).div_ceil(u64::from(size)),
        }
    }

    fn get(self, sum: u32) -> u32 {
        if self.size >= LONGEST {
            return (sum + self.half) / self.size;
        }
        ((u64::from(sum) + u64::from(self.half)).wrapping_mul(self.m) >> 40) as u32
    }
}

/// One averaging pass over `line`, with zeros beyond its ends.
fn average(line: &mut [u32], scratch: &mut Vec<u32>, (before, after): (usize, usize)) {
    // Zeros before and after it, so that no step has to look where it is.
    scratch.clear();
    scratch.resize(before + 1, 0);
    scratch.extend_from_slice(line);
    scratch.resize(before + 1 + line.len() + after, 0);
    let mean = Mean::of(before + after + 1);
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

/// Blur every row of a picture, `w` pixels of four values to a row, each below `1 << 16`:
/// what [`line`] makes of each of the four.
pub fn every_row(plane: &mut [[u32; 4]], w: usize, by: &Boxes) {
    let mut scratch: Vec<[u32; 4]> = Vec::new();
    for row in plane.chunks_exact_mut(w.max(1)) {
        for &(before, after) in by {
            scratch.clear();
            scratch.resize(before + 1, [0; 4]);
            scratch.extend_from_slice(row);
            scratch.resize(before + 1 + row.len() + after, [0; 4]);
            let mean = Mean::of(before + after + 1);
            let mut sum = [0u32; 4];
            for v in scratch.iter().skip(before + 1).take(after) {
                for (s, v) in sum.iter_mut().zip(v) {
                    *s += v;
                }
            }
            let coming = scratch.get(before + 1 + after..).unwrap_or_default();
            for ((out, new), old) in row.iter_mut().zip(coming).zip(&scratch) {
                for (((o, s), new), old) in out.iter_mut().zip(&mut sum).zip(new).zip(old) {
                    // What goes was there: the sum is of values that are all in it.
                    *s = s.wrapping_add(*new).wrapping_sub(*old);
                    *o = mean.get(*s);
                }
            }
        }
    }
}

/// How many columns are blurred side by side.
const SIDE: usize = 16;

/// Blur every column of a plane, `w` values to a row, each below `1 << 16`: what [`line`]
/// makes of each, many at a time.
pub fn every_column(plane: &mut [u32], w: usize, by: &Boxes) {
    let w = w.max(1);
    let mut scratch: Vec<[u32; SIDE]> = Vec::new();
    for x in (0..w).step_by(SIDE) {
        let wide = SIDE.min(w - x);
        for &(before, after) in by {
            scratch.clear();
            scratch.resize(before + 1, [0; SIDE]);
            let mut any = 0;
            scratch.extend(plane.chunks_exact(w).map(|row| {
                let mut own = [0; SIDE];
                for (o, v) in own.iter_mut().zip(row.iter().skip(x).take(wide)) {
                    *o = *v;
                    any |= *v;
                }
                own
            }));
            if any == 0 {
                break;
            }
            let high = scratch.len() - before - 1;
            scratch.resize(before + 1 + high + after, [0; SIDE]);
            let mean = Mean::of(before + after + 1);
            let mut sum = [0u32; SIDE];
            for row in scratch.iter().skip(before + 1).take(after) {
                for (s, v) in sum.iter_mut().zip(row) {
                    *s += v;
                }
            }
            let coming = scratch.get(before + 1 + after..).unwrap_or_default();
            for ((row, new), old) in plane.chunks_exact_mut(w).zip(coming).zip(&scratch) {
                let mut out = [0u32; SIDE];
                for (((o, s), new), old) in out.iter_mut().zip(&mut sum).zip(new).zip(old) {
                    // What goes was there: the sum is of values that are all in it.
                    *s = s.wrapping_add(*new).wrapping_sub(*old);
                    *o = mean.get(*s);
                }
                for (v, o) in row.iter_mut().skip(x).take(wide).zip(out) {
                    *v = o;
                }
            }
        }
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
        for size in [1u32, 2, 3, 7, 100, 4095, 4096, 9999] {
            let m = Mean::of(size as usize);
            for n in [0, 1, size / 2, size, size * 65_535 / 3, size * 65_535] {
                for near in [n.saturating_sub(1), n, n + 1] {
                    assert_eq!(m.get(near), (near + size / 2) / size, "{near} / {size}");
                }
            }
        }
    }
}
