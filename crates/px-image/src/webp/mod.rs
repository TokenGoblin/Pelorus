//! WebP (RFC 9649): lossless and lossy pictures, how much is seen of them, and
//! animations.
//!
//! Colors come out as libwebp makes them, to the last bit: chroma is spread over the
//! pixels with weights of 9, 3, 3 and 1, and turned to RGB in 14-bit fixed point.
//!
//! A file that is cut off or damaged is as far as it can be read: rows that did not come are
//! transparent.

mod filter;
mod lossless;
mod lossy;
#[rustfmt::skip]
mod tables;

use crate::limits::Budget;
use crate::{Animation, DecodeError, Decoded, Frame, Image, Limits, le16};
use lossy::Planes;

/// The chunks from the start of `data`: what each is called, and what it holds.
struct Chunks<'a>(&'a [u8]);

impl<'a> Iterator for Chunks<'a> {
    type Item = ([u8; 4], &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        let (name, rest) = self.0.split_first_chunk::<4>()?;
        let (size, rest) = rest.split_first_chunk::<4>()?;
        let size = u32::from_le_bytes(*size) as usize;
        // One that is cut short is left to whoever reads it: some of it may do.
        let (body, rest) = rest.split_at(size.min(rest.len()));
        self.0 = rest.get(size & 1..).unwrap_or(&[]);
        Some((*name, body))
    }
}

/// Three bytes, the lowest first.
fn le24(d: &[u8], at: usize) -> u32 {
    u32::from(crate::at(d, at + 2)) << 16 | u32::from(le16(d, at))
}

/// Decode a WebP file.
pub fn decode(data: &[u8], limits: &Limits) -> Result<Decoded, DecodeError> {
    let mut budget = Budget::new(limits);
    let body = data.get(12..).ok_or(DecodeError::Truncated)?;
    let mut chunks = Chunks(body);
    let Some((name, head)) = chunks.next() else {
        return Err(DecodeError::Truncated);
    };
    if &name != b"VP8X" {
        return picture(body, &mut budget).map(Decoded::Still);
    }
    if head.len() < 10 {
        return Err(DecodeError::Truncated);
    }
    let canvas = (le24(head, 4) + 1, le24(head, 7) + 1);
    if crate::at(head, 0) & 2 != 0 {
        return animation(chunks, canvas, &mut budget).map(Decoded::Animated);
    }
    let image = picture(chunks.0, &mut budget)?;
    if (image.width, image.height) != canvas {
        return Err(DecodeError::Malformed("WebP canvas of another size"));
    }
    Ok(Decoded::Still(image))
}

/// The one picture among `chunks`.
fn picture(chunks: &[u8], budget: &mut Budget) -> Result<Image, DecodeError> {
    let mut alpha = None;
    for (name, body) in Chunks(chunks) {
        match &name {
            b"ALPH" => alpha = alpha.or(Some(body)),
            b"VP8L" => {
                let (width, height, _) = lossless::size(body)?;
                let pixels = lossless::decode(body, budget)?;
                let mut rgba = budget.with_capacity(pixels.len() * 4)?;
                for p in &pixels {
                    let [a, r, g, b] = p.to_be_bytes();
                    rgba.extend([r, g, b, a]);
                }
                budget.release(pixels.len() * 4);
                return Ok(Image {
                    width,
                    height,
                    rgba,
                });
            }
            b"VP8 " => {
                let (width, height) = lossy::size(body)?;
                let planes = lossy::decode(body, budget)?;
                let alpha = match alpha {
                    Some(a) => Some(read_alpha(a, planes.width, planes.height, budget)?),
                    None => None,
                };
                let rgba = to_rgb(&planes, alpha.as_deref(), budget)?;
                for p in [&planes.y, &planes.u, &planes.v] {
                    budget.release(p.px.len());
                }
                budget.release(alpha.map_or(0, |a| a.len()));
                return Ok(Image {
                    width,
                    height,
                    rgba,
                });
            }
            _ => {}
        }
    }
    Err(DecodeError::Truncated)
}

/// RFC 9649 section 2.7.1.2: how much is seen of each pixel of a lossy picture.
fn read_alpha(
    data: &[u8],
    width: usize,
    height: usize,
    budget: &mut Budget,
) -> Result<Vec<u8>, DecodeError> {
    let (&head, data) = data.split_first().ok_or(DecodeError::Truncated)?;
    let mut out = match head & 3 {
        0 => {
            let mut out = budget.with_capacity(width * height)?;
            let all = data.get(..width * height).ok_or(DecodeError::Truncated)?;
            out.extend_from_slice(all);
            out
        }
        1 => lossless::decode_green(data, width, height, budget)?,
        _ => return Err(DecodeError::Malformed("WebP alpha")),
    };
    let filter = head >> 2 & 3;
    if filter == 0 {
        return Ok(out);
    }
    let (first, rest) = out.split_at_mut(width);
    let mut left = 0u8;
    for a in first.iter_mut() {
        *a = a.wrapping_add(left);
        left = *a;
    }
    let mut above: &[u8] = first;
    for row in rest.chunks_mut(width) {
        let mut corner = above.first().copied().unwrap_or(0);
        let mut left = corner;
        for (a, &top) in row.iter_mut().zip(above) {
            let guess = match filter {
                1 => left,
                2 => top,
                _ => (i32::from(left) + i32::from(top) - i32::from(corner)).clamp(0, 255) as u8,
            };
            *a = a.wrapping_add(guess);
            left = *a;
            corner = top;
        }
        above = row;
    }
    Ok(out)
}

/// RGBA out of the planes.
fn to_rgb(
    planes: &Planes,
    alpha: Option<&[u8]>,
    budget: &mut Budget,
) -> Result<Vec<u8>, DecodeError> {
    let (width, height) = (planes.width, planes.height);
    let (across, down) = (width.div_ceil(2), height.div_ceil(2));
    let mut out = budget.with_capacity(width * height * 4)?;
    let mut chroma = [budget.zeroed(width + 2)?, budget.zeroed(width + 2)?];
    for y in 0..height {
        let near = y / 2;
        let far = if y & 1 == 1 {
            (near + 1).min(down - 1)
        } else {
            near.saturating_sub(1)
        };
        for (plane, out) in [&planes.u, &planes.v].into_iter().zip(&mut chroma) {
            let row = |y| {
                let at = plane.at(0, y);
                plane.px.get(at..at + across).unwrap_or(&[])
            };
            spread(row(near), row(far), out);
        }
        let [u, v] = &chroma;
        let at = planes.y.at(0, y);
        let line = planes.y.px.get(at..at + width).unwrap_or(&[]);
        for ((&y, &u), &v) in line.iter().zip(u).zip(v) {
            let [y, u, v] = [y, u, v].map(i32::from);
            let times = |c: i32, by: i32| (c * by) >> 8;
            let y = times(y, 19077);
            let r = y + times(v, 26149) - 14234;
            let g = y - times(u, 6419) - times(v, 13320) + 8708;
            let b = y + times(u, 33050) - 17685;
            let [r, g, b] = [r, g, b].map(|c| (c >> 6).clamp(0, 255) as u8);
            out.extend([r, g, b, 255]);
        }
    }
    if let Some(alpha) = alpha {
        for (p, &a) in out.chunks_mut(4).zip(alpha) {
            if let Some(o) = p.last_mut() {
                *o = a;
            }
        }
    }
    // What did not come is not there to be seen.
    out.get_mut(planes.came * width * 4..)
        .unwrap_or_default()
        .fill(0);
    budget.release(2 * (width + 2));
    Ok(out)
}

/// A row of chroma as wide as the picture, out of the row nearest to it and the next.
fn spread(near: &[u8], far: &[u8], out: &mut [u8]) {
    let edge = |n: u8, f: u8| ((3 * u32::from(n) + u32::from(f) + 2) >> 2) as u8;
    let mut out = out.iter_mut();
    let mut before: Option<(u32, u32)> = None;
    let mut put = |v: u32| {
        if let Some(o) = out.next() {
            *o = v as u8;
        }
    };
    for (&n, &f) in near.iter().zip(far) {
        let (n1, f1) = (u32::from(n), u32::from(f));
        match before {
            None => put(u32::from(edge(n, f))),
            Some((n0, f0)) => {
                let all = n0 + n1 + f0 + f1 + 8;
                put((((all + 2 * (n1 + f0)) >> 3) + n0) >> 1);
                put((((all + 2 * (n0 + f1)) >> 3) + n1) >> 1);
            }
        }
        before = Some((n1, f1));
    }
    if let (Some(&n), Some(&f)) = (near.last(), far.last()) {
        put(u32::from(edge(n, f)));
    }
}

/// Frames drawn onto a canvas that starts out empty. What color the file would have
/// behind them is a hint that nobody follows.
fn animation(
    chunks: Chunks<'_>,
    (width, height): (u32, u32),
    budget: &mut Budget,
) -> Result<Animation, DecodeError> {
    let pixels = budget.check_dims(u64::from(width), u64::from(height))?;
    let mut canvas = budget.zeroed(crate::limits::mul(pixels, 4)?)?;
    let mut frames: Vec<Frame> = Vec::new();
    let mut loop_count = 1;
    for (name, body) in chunks {
        if &name == b"ANIM" {
            loop_count = u32::from(le16(body, 4));
        }
        if &name != b"ANMF" {
            continue;
        }
        budget.check_frame_count(frames.len())?;
        let Some((head, data)) = body.split_at_checked(16) else {
            break;
        };
        let (x, y) = (le24(head, 0) * 2, le24(head, 3) * 2);
        let size = (le24(head, 6) + 1, le24(head, 9) + 1);
        let flags = crate::at(head, 15);
        // A file that breaks off shows what it had.
        let image = match picture(data, budget) {
            Err(e @ DecodeError::LimitExceeded(_)) => return Err(e),
            Err(_) if !frames.is_empty() => break,
            other => other?,
        };
        if (image.width, image.height) != size || x + size.0 > width || y + size.1 > height {
            return Err(DecodeError::Malformed("WebP frame off its canvas"));
        }
        let place = Place { x, y, width };
        let over = flags & 2 == 0;
        place.each(&mut canvas, &image, |to, from| {
            if over { blend(from, to) } else { from }
        });
        let mut rgba = budget.with_capacity(canvas.len())?;
        rgba.extend_from_slice(&canvas);
        frames.push(Frame {
            image: Image {
                width,
                height,
                rgba,
            },
            delay_ms: le24(head, 12),
        });
        if flags & 1 != 0 {
            place.each(&mut canvas, &image, |_, _| [0; 4]);
        }
        budget.release(image.rgba.len());
    }
    if frames.is_empty() {
        return Err(DecodeError::Truncated);
    }
    Ok(Animation {
        width,
        height,
        frames,
        loop_count,
    })
}

/// Where on a canvas of some width a frame goes.
struct Place {
    x: u32,
    y: u32,
    width: u32,
}

impl Place {
    /// Every pixel of the canvas there out of what it is and the frame's.
    fn each(&self, canvas: &mut [u8], image: &Image, f: impl Fn([u8; 4], [u8; 4]) -> [u8; 4]) {
        let from = self.x as usize * 4;
        let stride = self.width as usize * 4;
        let wide = image.width as usize * 4;
        let rows = canvas.chunks_mut(stride).skip(self.y as usize);
        for (to, row) in rows.zip(image.rgba.chunks(wide)) {
            let to = to.get_mut(from..from + wide).unwrap_or_default();
            for (to, p) in to
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(row.as_chunks::<4>().0)
            {
                *to = f(*to, *p);
            }
        }
    }
}

/// `src` over `dst`, neither of them multiplied by how much is seen of it.
fn blend(src: [u8; 4], dst: [u8; 4]) -> [u8; 4] {
    let alpha = u32::from(src[3]);
    if alpha == 0 {
        return dst;
    }
    if alpha == 255 {
        return src;
    }
    let under = (u32::from(dst[3]) * (256 - alpha)) >> 8;
    let all = alpha + under;
    let scale = (1u32 << 24) / all;
    let one = |s: u8, d: u8| {
        ((u32::from(s) * alpha + u32::from(d) * under).wrapping_mul(scale) >> 24) as u8
    };
    [
        one(src[0], dst[0]),
        one(src[1], dst[1]),
        one(src[2], dst[2]),
        all as u8,
    ]
}
