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

/// One averaging pass over `line`, with zeros beyond its ends.
fn average(line: &mut [u32], scratch: &mut Vec<u32>, (before, after): (usize, usize)) {
    scratch.clear();
    scratch.extend_from_slice(line);
    let n = scratch.len();
    let size = (before + after + 1) as u32;
    let mut sum: u32 = scratch.iter().take(after).sum();
    for (i, out) in line.iter_mut().enumerate() {
        if let Some(v) = scratch.get(i + after).filter(|_| i + after < n) {
            sum += v;
        }
        *out = (sum + size / 2) / size;
        if let Some(v) = i.checked_sub(before).and_then(|j| scratch.get(j)) {
            sum -= v;
        }
    }
}

/// Blur a line of values, each below `1 << 16`.
pub fn line(line: &mut [u32], scratch: &mut Vec<u32>, by: &Boxes) {
    for pass in by {
        average(line, scratch, *pass);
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
