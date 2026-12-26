//! PNG and APNG decoder.
//!
//! Supported: every colour type at every legal bit depth (1/2/4/8/16), Adam7
//! interlacing, `PLTE`, `tRNS` (palette, grey and RGB colour key), APNG
//! (`acTL`, `fcTL`, `fdAT`, dispose ops none/background/previous, blend ops
//! source/over). Ancillary chunks (`gAMA`, `cHRM`, `sRGB`, `iCCP`, text, ...)
//! are ignored: no colour management is applied.
//!
//! Choices, all deterministic:
//! * 16-bit samples become 8-bit by taking the high byte.
//! * The checksums are not looked at: what a file holds is shown, also where a program
//!   that changed it left them as they were.
//! * A file that is cut off or damaged is as far as it can be read, once some of the
//!   picture was: rows that did not come are transparent. An animation that is not as
//!   the file says it is, is its default image.
//! * A palette index beyond the palette is opaque black.
//! * APNG compositing is in straight alpha with integer arithmetic (see
//!   [`blend_over`]). A file with `acTL` and one frame is returned as a still.
//!   If the first `fcTL` comes after the first `IDAT`, the default image is not
//!   part of the animation and is skipped (as the APNG specification says).
//!
//! Every size is derived from the header and checked against [`Limits`] before
//! any buffer is created; inflate never produces a byte beyond the computed
//! size, so a few bytes claiming a huge image cost nothing.

use crate::limits::{Budget, mul};
use crate::{Animation, DecodeError, Decoded, Frame, Image, Limits, at, be32};
use px_compress::inflate::zlib_so_far;

const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

#[derive(Clone, Copy)]
struct Header {
    width: u32,
    height: u32,
    depth: u8,
    colour: u8,
    interlace: bool,
}

impl Header {
    fn channels(&self) -> usize {
        match self.colour {
            0 | 3 => 1,
            4 => 2,
            2 => 3,
            _ => 4,
        }
    }
    fn bits_per_pixel(&self) -> usize {
        self.channels() * usize::from(self.depth)
    }
}

#[derive(Clone, Copy, Default)]
struct FrameCtl {
    width: u32,
    height: u32,
    x: u32,
    y: u32,
    delay_ms: u32,
    dispose: u8,
    blend: u8,
}

struct FrameData<'a> {
    ctl: FrameCtl,
    chunks: Vec<&'a [u8]>,
}

/// Adam7: (x start, y start, x step, y step).
const ADAM7: [(usize, usize, usize, usize); 7] = [
    (0, 0, 8, 8),
    (4, 0, 8, 8),
    (0, 4, 4, 8),
    (2, 0, 4, 4),
    (0, 2, 2, 4),
    (1, 0, 2, 2),
    (0, 1, 1, 2),
];
const SINGLE: [(usize, usize, usize, usize); 1] = [(0, 0, 1, 1)];
/// How wide and high a pixel of each pass is until the next ones come.
const BLOCKS: [(usize, usize); 7] = [(8, 8), (4, 8), (4, 4), (2, 4), (2, 2), (1, 2), (1, 1)];

fn pass_dim(total: usize, start: usize, step: usize) -> usize {
    if total <= start {
        0
    } else {
        (total - start).div_ceil(step)
    }
}

/// What the chunks of a file have said.
#[derive(Default)]
struct Said<'a> {
    hdr: Option<Header>,
    palette: Vec<[u8; 3]>,
    trns: Vec<u8>,
    idat: Vec<&'a [u8]>,
    // APNG
    actl: Option<(u32, u32)>,
    default_ctl: Option<FrameCtl>,
    frames: Vec<FrameData<'a>>,
}

/// Read all chunks, up to the first that cannot be. Of one that is cut off, what came of it
/// counts if it is a part of the picture.
fn read<'a>(data: &'a [u8], said: &mut Said<'a>, budget: &mut Budget) -> Result<(), DecodeError> {
    let mut pos = SIGNATURE.len();
    let mut seen_idat = false;
    let mut idat_ended = false;
    let mut next_seq: u32 = 0;
    let mut pending_ctl: Option<FrameCtl> = None;

    while pos < data.len() {
        let head = data.get(pos..pos + 8).ok_or(DecodeError::Truncated)?;
        let len = be32(head, 0) as usize;
        let kind = [at(head, 4), at(head, 5), at(head, 6), at(head, 7)];
        let body_start = pos + 8;
        let body_end = body_start.checked_add(len).ok_or(DecodeError::Truncated)?;
        let body = match (data.get(body_start..body_end), &kind) {
            (Some(body), _) => body,
            (None, b"IDAT" | b"fdAT") => data.get(body_start..).unwrap_or(&[]),
            (None, _) => return Err(DecodeError::Truncated),
        };
        pos = body_end.checked_add(4).ok_or(DecodeError::Truncated)?;
        if said.hdr.is_none() && &kind != b"IHDR" {
            return Err(DecodeError::Malformed("IHDR must be first"));
        }
        match &kind {
            b"IHDR" => {
                if said.hdr.is_some() || body.len() != 13 {
                    return Err(DecodeError::Malformed("bad IHDR"));
                }
                let (w, h) = (be32(body, 0), be32(body, 4));
                budget.check_dims(u64::from(w), u64::from(h))?;
                let (depth, colour) = (at(body, 8), at(body, 9));
                let ok = match colour {
                    0 => matches!(depth, 1 | 2 | 4 | 8 | 16),
                    3 => matches!(depth, 1 | 2 | 4 | 8),
                    2 | 4 | 6 => matches!(depth, 8 | 16),
                    _ => return Err(DecodeError::Malformed("bad colour type")),
                };
                if !ok {
                    return Err(DecodeError::Malformed("bad bit depth for colour type"));
                }
                if at(body, 10) != 0 || at(body, 11) != 0 {
                    return Err(DecodeError::Malformed("bad compression or filter method"));
                }
                let interlace = match at(body, 12) {
                    0 => false,
                    1 => true,
                    _ => return Err(DecodeError::Malformed("bad interlace method")),
                };
                said.hdr = Some(Header {
                    width: w,
                    height: h,
                    depth,
                    colour,
                    interlace,
                });
            }
            b"PLTE" => {
                if body.is_empty()
                    || !body.len().is_multiple_of(3)
                    || body.len() / 3 > 256
                    || seen_idat
                {
                    return Err(DecodeError::Malformed("bad PLTE"));
                }
                said.palette = body.as_chunks::<3>().0.to_vec();
            }
            b"tRNS" => {
                if body.len() > 256 || seen_idat {
                    return Err(DecodeError::Malformed("bad tRNS"));
                }
                said.trns = body.to_vec();
            }
            b"acTL" => {
                if seen_idat || said.actl.is_some() || body.len() != 8 {
                    return Err(DecodeError::Malformed("bad acTL"));
                }
                let (n, plays) = (be32(body, 0), be32(body, 4));
                if n == 0 {
                    return Err(DecodeError::Malformed("acTL with zero frames"));
                }
                budget.check_frame_count(usize::try_from(n - 1).unwrap_or(usize::MAX))?;
                said.actl = Some((n, plays));
            }
            b"fcTL" => {
                if said.actl.is_none() || body.len() != 26 {
                    return Err(DecodeError::Malformed("bad fcTL"));
                }
                if be32(body, 0) != next_seq {
                    return Err(DecodeError::Malformed("APNG sequence number"));
                }
                next_seq = next_seq.wrapping_add(1);
                let den = u64::from(crate::be16(body, 22));
                let num = u64::from(crate::be16(body, 20));
                let den = if den == 0 { 100 } else { den };
                let ctl = FrameCtl {
                    width: be32(body, 4),
                    height: be32(body, 8),
                    x: be32(body, 12),
                    y: be32(body, 16),
                    delay_ms: u32::try_from(num * 1000 / den).unwrap_or(u32::MAX),
                    dispose: at(body, 24),
                    blend: at(body, 25),
                };
                if ctl.dispose > 2 || ctl.blend > 1 {
                    return Err(DecodeError::Malformed("bad fcTL ops"));
                }
                let h = said
                    .hdr
                    .ok_or(DecodeError::Malformed("IHDR must be first"))?;
                let fits = u64::from(ctl.x) + u64::from(ctl.width) <= u64::from(h.width)
                    && u64::from(ctl.y) + u64::from(ctl.height) <= u64::from(h.height);
                if ctl.width == 0 || ctl.height == 0 || !fits {
                    return Err(DecodeError::Malformed("APNG frame outside canvas"));
                }
                if pending_ctl.is_some() {
                    return Err(DecodeError::Malformed("fcTL without frame data"));
                }
                pending_ctl = Some(ctl);
            }
            b"fdAT" => {
                if body.len() < 4 || said.actl.is_none() {
                    return Err(DecodeError::Malformed("bad fdAT"));
                }
                if be32(body, 0) != next_seq {
                    return Err(DecodeError::Malformed("APNG sequence number"));
                }
                next_seq = next_seq.wrapping_add(1);
                let payload = body.get(4..).unwrap_or(&[]);
                match (pending_ctl.take(), said.frames.last_mut()) {
                    (Some(ctl), _) => {
                        budget.check_frame_count(said.frames.len())?;
                        said.frames.push(FrameData {
                            ctl,
                            chunks: vec![payload],
                        });
                    }
                    (None, Some(f)) => f.chunks.push(payload),
                    (None, None) => return Err(DecodeError::Malformed("fdAT before fcTL")),
                }
            }
            b"IDAT" => {
                if idat_ended {
                    return Err(DecodeError::Malformed("IDAT chunks not consecutive"));
                }
                if !seen_idat {
                    // An fcTL before the first IDAT makes the default image frame 0.
                    said.default_ctl = pending_ctl.take();
                }
                seen_idat = true;
                said.idat.push(body);
            }
            b"IEND" => return Ok(()),
            _ => {
                if at(&kind, 0) & 0x20 == 0 {
                    return Err(DecodeError::Unsupported("unknown critical chunk"));
                }
            }
        }
        if seen_idat && &kind != b"IDAT" {
            idat_ended = true;
        }
    }
    Err(DecodeError::Truncated)
}

/// Decode a PNG or APNG.
pub fn decode(data: &[u8], limits: &Limits) -> Result<Decoded, DecodeError> {
    if data.len() < SIGNATURE.len() {
        return Err(DecodeError::Truncated);
    }
    if !data.starts_with(&SIGNATURE) {
        return Err(DecodeError::Malformed("bad signature"));
    }
    let mut budget = Budget::new(limits);
    let mut said = Said::default();
    let whole = match read(data, &mut said, &mut budget) {
        Err(e @ DecodeError::LimitExceeded(_)) => return Err(e),
        Err(e) if said.idat.is_empty() => return Err(e),
        read => read.is_ok(),
    };
    let hdr = said.hdr.ok_or(DecodeError::Truncated)?;
    if said.idat.is_empty() {
        return Err(DecodeError::Malformed("no IDAT"));
    }
    if hdr.colour == 3 && said.palette.is_empty() {
        return Err(DecodeError::Malformed("palette image without PLTE"));
    }
    let ctx = Ctx {
        hdr,
        palette: &said.palette,
        trns: &said.trns,
    };
    if let Some((count, plays)) = said.actl {
        // The frame list is [default image if it has an fcTL] + fdAT frames.
        let mut all: Vec<(FrameCtl, &[&[u8]])> = Vec::new();
        if let Some(c) = said.default_ctl {
            all.push((c, &said.idat));
        }
        all.extend(said.frames.iter().map(|f| (f.ctl, f.chunks.as_slice())));
        let count = usize::try_from(count).unwrap_or(usize::MAX);
        let fills = |c: &FrameCtl| (c.x, c.y, c.width, c.height) == (0, 0, hdr.width, hdr.height);
        if (all.len() == count || !whole && all.len() < count)
            && let [(first, data), others @ ..] = all.as_slice()
            && fills(first)
        {
            if others.is_empty() {
                return still(&ctx, data, &mut budget);
            }
            return animation(&ctx, &all, plays, &mut budget);
        }
    }
    still(&ctx, &said.idat, &mut budget)
}

fn still(ctx: &Ctx, chunks: &[&[u8]], budget: &mut Budget) -> Result<Decoded, DecodeError> {
    let (width, height) = (ctx.hdr.width, ctx.hdr.height);
    let rgba = decode_pixels(ctx, width, height, chunks, budget)?;
    Ok(Decoded::Still(Image {
        width,
        height,
        rgba,
    }))
}

fn animation(
    ctx: &Ctx,
    all: &[(FrameCtl, &[&[u8]])],
    plays: u32,
    budget: &mut Budget,
) -> Result<Decoded, DecodeError> {
    let (w, h) = (ctx.hdr.width, ctx.hdr.height);
    let canvas_bytes = mul(budget.check_dims(u64::from(w), u64::from(h))?, 4)?;
    let mut canvas = budget.zeroed(canvas_bytes)?;
    let mut saved = budget.zeroed(canvas_bytes)?;
    let mut out_frames: Vec<Frame> = Vec::new();
    let mut prev: Option<FrameCtl> = None;
    for (ctl, chunks) in all {
        // Dispose of the previous frame first.
        if let Some(p) = prev {
            match p.dispose {
                1 => clear_rect(&mut canvas, w, &p),
                2 => canvas.copy_from_slice_checked(&saved),
                _ => {}
            }
        }
        if ctl.dispose == 2 {
            saved.copy_from_slice_checked(&canvas);
        }
        let px = match decode_pixels(ctx, ctl.width, ctl.height, chunks, budget) {
            Ok(px) => px,
            Err(e @ DecodeError::LimitExceeded(_)) => return Err(e),
            Err(e) if out_frames.is_empty() => return Err(e),
            // One of which nothing came ends it.
            Err(_) => break,
        };
        draw(&mut canvas, w, ctl, &px);
        budget.release(px.len());
        drop(px);
        budget.check_frame_count(out_frames.len())?;
        let mut copy = budget.with_capacity(canvas.len())?;
        copy.extend_from_slice(&canvas);
        out_frames.push(Frame {
            image: Image {
                width: w,
                height: h,
                rgba: copy,
            },
            delay_ms: ctl.delay_ms,
        });
        prev = Some(*ctl);
    }
    Ok(Decoded::Animated(Animation {
        width: w,
        height: h,
        frames: out_frames,
        loop_count: plays,
    }))
}

trait CopyChecked {
    fn copy_from_slice_checked(&mut self, src: &[u8]);
}
impl CopyChecked for Vec<u8> {
    fn copy_from_slice_checked(&mut self, src: &[u8]) {
        if self.len() == src.len() {
            self.clear();
            self.extend_from_slice(src);
        }
    }
}

fn clear_rect(canvas: &mut [u8], cw: u32, c: &FrameCtl) {
    for row in 0..c.height as usize {
        let start = ((c.y as usize + row) * cw as usize + c.x as usize) * 4;
        let len = c.width as usize * 4;
        if let Some(s) = canvas.get_mut(start..).and_then(|s| s.get_mut(..len)) {
            s.fill(0);
        }
    }
}

fn draw(canvas: &mut [u8], cw: u32, c: &FrameCtl, px: &[u8]) {
    let fw = c.width as usize;
    for (row, src) in px.chunks_exact(fw * 4).enumerate() {
        let start = ((c.y as usize + row) * cw as usize + c.x as usize) * 4;
        let Some(dst) = canvas.get_mut(start..).and_then(|s| s.get_mut(..fw * 4)) else {
            continue;
        };
        if c.blend == 0 {
            dst.copy_from_slice(src);
        } else {
            let (dp, sp) = (dst.as_chunks_mut::<4>().0, src.as_chunks::<4>().0);
            for (d, s) in dp.iter_mut().zip(sp) {
                let r = blend_over(
                    [at(s, 0), at(s, 1), at(s, 2), at(s, 3)],
                    [at(d, 0), at(d, 1), at(d, 2), at(d, 3)],
                );
                d.copy_from_slice(&r);
            }
        }
    }
}

/// Source-over in straight alpha, integer, rounding half up:
/// `a = as*255 + ad*(255-as)`, `c = (cs*as*255 + cd*ad*(255-as)) / a`,
/// output alpha `(a + 127) / 255`. Opaque or fully transparent sources are
/// exact (copy / keep).
pub fn blend_over(src: [u8; 4], dst: [u8; 4]) -> [u8; 4] {
    let (sa, da) = (u32::from(src[3]), u32::from(dst[3]));
    if sa == 255 {
        return src;
    }
    if sa == 0 {
        return dst;
    }
    let a = sa * 255 + da * (255 - sa);
    if a == 0 {
        return [0; 4];
    }
    let ch = |s: u8, d: u8| -> u8 {
        let num = u32::from(s) * sa * 255 + u32::from(d) * da * (255 - sa);
        ((num + a / 2) / a).min(255) as u8
    };
    [
        ch(src[0], dst[0]),
        ch(src[1], dst[1]),
        ch(src[2], dst[2]),
        ((a + 127) / 255).min(255) as u8,
    ]
}

struct Ctx<'a> {
    hdr: Header,
    palette: &'a [[u8; 3]],
    trns: &'a [u8],
}

/// Inflate, unfilter, de-interlace and expand one image or frame of `w` x `h`
/// to RGBA8. The caller has validated the canvas; `w` x `h` is re-checked. Rows that did not
/// come are transparent. It is an error if none did.
fn decode_pixels(
    ctx: &Ctx,
    w: u32,
    h: u32,
    chunks: &[&[u8]],
    budget: &mut Budget,
) -> Result<Vec<u8>, DecodeError> {
    let px = budget.check_dims(u64::from(w), u64::from(h))?;
    let (wu, hu) = (w as usize, h as usize);
    let bpp_bits = ctx.hdr.bits_per_pixel();
    let passes: &[(usize, usize, usize, usize)] = if ctx.hdr.interlace { &ADAM7 } else { &SINGLE };
    // Inflated size, with checked arithmetic.
    let mut expect: usize = 0;
    for &(x0, y0, dx, dy) in passes {
        let (pw, ph) = (pass_dim(wu, x0, dx), pass_dim(hu, y0, dy));
        if pw == 0 || ph == 0 {
            continue;
        }
        let rb = mul(pw, bpp_bits)?.div_ceil(8);
        expect = expect
            .checked_add(mul(rb + 1, ph)?)
            .ok_or(DecodeError::LimitExceeded("size"))?;
    }
    let out_bytes = mul(px, 4)?;
    budget.charge(expect)?;
    // Concatenate the zlib stream (bounded by the input size).
    let total: usize = chunks.iter().map(|c| c.len()).sum();
    let mut z = Vec::new();
    z.try_reserve_exact(total)
        .map_err(|_| DecodeError::LimitExceeded("allocation"))?;
    for c in chunks {
        z.extend_from_slice(c);
    }
    let mut raw = zlib_so_far(&z, expect);
    drop(z);
    let short = raw.len() < expect;
    let mut rows = 0usize;
    let mut out = Vec::new();

    let colors = colors(ctx);
    let bpp = (bpp_bits / 8).max(1);
    let mut left = raw.as_mut_slice();
    let mut prev: Vec<u8> = Vec::new();
    'all: for (&(x0, y0, dx, dy), &block) in passes.iter().zip(&BLOCKS) {
        let (pw, ph) = (pass_dim(wu, x0, dx), pass_dim(hu, y0, dy));
        if pw == 0 || ph == 0 {
            continue;
        }
        let rb = pw * bpp_bits / 8 + usize::from(!(pw * bpp_bits).is_multiple_of(8));
        let size = ((rb + 1) * ph).min(left.len());
        let (pass_buf, rest) = std::mem::take(&mut left).split_at_mut(size);
        left = rest;
        prev.clear();
        prev.resize(rb, 0);
        for (ry, row) in pass_buf.chunks_exact_mut(rb + 1).enumerate() {
            let Some((ft, data)) = row.split_first_mut() else {
                continue;
            };
            if unfilter(*ft, bpp, data, &prev).is_err() {
                break 'all;
            }
            if out.is_empty() {
                out = budget.zeroed(out_bytes)?;
            }
            rows += 1;
            prev.clear();
            prev.extend_from_slice(data);
            let y = y0 + ry * dy;
            if dx == 1
                && let Some(o) = out.get_mut(y * wu * 4..(y + 1) * wu * 4)
                && whole_row(ctx, &colors, data, o)
            {
                continue;
            }
            for rx in 0..pw {
                let x = x0 + rx * dx;
                let px = pixel(ctx, data, rx);
                // Where nothing else will come, it stands for those around it too.
                let (wide, high) = if short && dx > 1 { block } else { (1, 1) };
                for y in y..(y + high).min(hu) {
                    let row = (y * wu + x) * 4..(y * wu + (x + wide).min(wu)) * 4;
                    for o in out.get_mut(row).unwrap_or_default().as_chunks_mut::<4>().0 {
                        *o = px;
                    }
                }
            }
        }
    }
    if rows == 0 {
        return Err(DecodeError::Truncated);
    }
    budget.release(expect);
    Ok(out)
}

/// What each sample of up to 8 bits stands for, in the kinds that have one to a pixel. Of a
/// palette, those past its end are black.
fn colors(ctx: &Ctx) -> Vec<[u8; 4]> {
    let depth = ctx.hdr.depth;
    let count = 1usize.checked_shl(u32::from(depth)).unwrap_or(0);
    match ctx.hdr.colour {
        0 | 3 if depth <= 8 => {
            let row = |i: usize| (i << (8 - depth)) as u8;
            let all = (0..count).map(|i| pixel(ctx, &[row(i)], 0));
            all.collect()
        }
        _ => Vec::new(),
    }
}

/// A row of the kinds that nearly all pictures are, all at once. Returns whether it is one,
/// and everything in it stands for something.
fn whole_row(ctx: &Ctx, colors: &[[u8; 4]], row: &[u8], out: &mut [u8]) -> bool {
    let depth = ctx.hdr.depth;
    match (ctx.hdr.colour, depth) {
        (6, 8) if row.len() == out.len() => out.copy_from_slice(row),
        (2, 8) if ctx.trns.is_empty() => {
            let from = row.as_chunks::<3>().0;
            for (o, [r, g, b]) in out.as_chunks_mut::<4>().0.iter_mut().zip(from) {
                *o = [*r, *g, *b, 255];
            }
        }
        (4, 8) => {
            let from = row.as_chunks::<2>().0;
            for (o, [g, a]) in out.as_chunks_mut::<4>().0.iter_mut().zip(from) {
                *o = [*g, *g, *g, *a];
            }
        }
        (0 | 3, 8) => {
            for (o, i) in out.as_chunks_mut::<4>().0.iter_mut().zip(row) {
                let Some(c) = colors.get(usize::from(*i)) else {
                    return false;
                };
                *o = *c;
            }
        }
        (0 | 3, 1 | 2 | 4) => {
            let each = 8 / usize::from(depth);
            let mask = (1u8 << depth) - 1;
            let out = out.as_chunks_mut::<4>().0;
            for (many, byte) in out.chunks_mut(each).zip(row) {
                let mut shift = 8;
                for o in many {
                    shift -= depth;
                    let Some(c) = colors.get(usize::from((byte >> shift) & mask)) else {
                        return false;
                    };
                    *o = *c;
                }
            }
        }
        _ => return false,
    }
    true
}

/// The one of the three around a byte that is nearest to where they lead.
fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (ia, ib, ic) = (i16::from(a), i16::from(b), i16::from(c));
    let (across, down) = (ib - ic, ia - ic);
    let (pa, pb, pc) = (across.abs(), down.abs(), (across + down).abs());
    let other = if pb <= pc { b } else { c };
    if pa <= pb && pa <= pc { a } else { other }
}

fn unfilter(ft: u8, bpp: usize, cur: &mut [u8], prev: &[u8]) -> Result<(), DecodeError> {
    match (ft, bpp) {
        (0, _) => {}
        (2, _) => {
            for (v, up) in cur.iter_mut().zip(prev) {
                *v = v.wrapping_add(*up);
            }
        }
        (1 | 3 | 4, 1) => unfilter_by::<1>(ft, cur, prev),
        (1 | 3 | 4, 2) => unfilter_by::<2>(ft, cur, prev),
        (1 | 3 | 4, 3) => unfilter_by::<3>(ft, cur, prev),
        (1 | 3 | 4, 4) => unfilter_by::<4>(ft, cur, prev),
        (1 | 3 | 4, 6) => unfilter_by::<6>(ft, cur, prev),
        (1 | 3 | 4, 8) => unfilter_by::<8>(ft, cur, prev),
        _ => return Err(DecodeError::Malformed("bad filter type")),
    }
    Ok(())
}

/// The filters that look at the pixel to the left, which has `B` bytes. A row is whole pixels.
fn unfilter_by<const B: usize>(ft: u8, cur: &mut [u8], prev: &[u8]) {
    match ft {
        1 => each_pixel::<B>(cur, prev, |a, _, _| a),
        3 => each_pixel::<B>(cur, prev, |a, b, _| {
            u16::midpoint(u16::from(a), u16::from(b)) as u8
        }),
        _ => each_pixel::<B>(cur, prev, paeth),
    }
}

/// Add to every byte what `of` makes of those to its left, above it and between the two.
#[inline(always)]
fn each_pixel<const B: usize>(cur: &mut [u8], prev: &[u8], of: impl Fn(u8, u8, u8) -> u8) {
    let (mut left, mut corner) = ([0u8; B], [0u8; B]);
    let rows = cur.as_chunks_mut::<B>().0.iter_mut();
    for (v, up) in rows.zip(prev.as_chunks::<B>().0) {
        let around = left.iter().zip(up).zip(&corner);
        for (v, ((a, b), c)) in v.iter_mut().zip(around) {
            *v = v.wrapping_add(of(*a, *b, *c));
        }
        (left, corner) = (*v, *up);
    }
}

/// Sample `idx` (counted in samples across the row) of the given depth.
fn sample(row: &[u8], depth: u8, idx: usize) -> u16 {
    match depth {
        8 => u16::from(at(row, idx)),
        16 => u16::from_be_bytes([at(row, idx * 2), at(row, idx * 2 + 1)]),
        d => {
            let bit = idx * usize::from(d);
            let byte = at(row, bit / 8);
            let shift = 8 - usize::from(d) - (bit % 8);
            u16::from((byte >> shift) & ((1u8 << d) - 1))
        }
    }
}

/// Scale a sample of `depth` bits to 8 bits (high byte for 16).
fn to8(v: u16, depth: u8) -> u8 {
    match depth {
        16 => (v >> 8) as u8,
        8 => v as u8,
        d => ((u32::from(v) * 255) / ((1u32 << d) - 1)) as u8,
    }
}

fn pixel(ctx: &Ctx, row: &[u8], x: usize) -> [u8; 4] {
    let d = ctx.hdr.depth;
    let key = |i: usize| -> u16 { crate::be16(ctx.trns, i * 2) };
    match ctx.hdr.colour {
        0 => {
            let v = sample(row, d, x);
            let g = to8(v, d);
            let a = if ctx.trns.len() >= 2 && key(0) == v {
                0
            } else {
                255
            };
            [g, g, g, a]
        }
        2 => {
            let (r, g, b) = (
                sample(row, d, x * 3),
                sample(row, d, x * 3 + 1),
                sample(row, d, x * 3 + 2),
            );
            let a = if ctx.trns.len() >= 6 && key(0) == r && key(1) == g && key(2) == b {
                0
            } else {
                255
            };
            [to8(r, d), to8(g, d), to8(b, d), a]
        }
        3 => {
            let i = usize::from(sample(row, d, x));
            match ctx.palette.get(i) {
                Some(&[r, g, b]) => [r, g, b, ctx.trns.get(i).copied().unwrap_or(255)],
                None => [0, 0, 0, 255],
            }
        }
        4 => {
            let g = to8(sample(row, d, x * 2), d);
            [g, g, g, to8(sample(row, d, x * 2 + 1), d)]
        }
        _ => [
            to8(sample(row, d, x * 4), d),
            to8(sample(row, d, x * 4 + 1), d),
            to8(sample(row, d, x * 4 + 2), d),
            to8(sample(row, d, x * 4 + 3), d),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blend_over_is_exact_at_extremes_and_hand_derived_midpoint() {
        assert_eq!(blend_over([9, 8, 7, 255], [1, 2, 3, 4]), [9, 8, 7, 255]);
        assert_eq!(blend_over([9, 8, 7, 0], [1, 2, 3, 4]), [1, 2, 3, 4]);
        // 50% (128/255) red over opaque blue:
        // a = 128*255 + 255*127 = 65025; r = 255*128*255/65025 = 128 (exact),
        // b = 255*255*127/65025 = 127; alpha = 255.
        assert_eq!(
            blend_over([255, 0, 0, 128], [0, 0, 255, 255]),
            [128, 0, 127, 255]
        );
    }

    #[test]
    fn pass_dims_match_the_adam7_table() {
        // 8x8 image: pass sizes 1x1, 1x1, 2x1, 2x2, 4x2, 4x4, 8x4.
        let dims: Vec<(usize, usize)> = ADAM7
            .iter()
            .map(|&(x0, y0, dx, dy)| (pass_dim(8, x0, dx), pass_dim(8, y0, dy)))
            .collect();
        assert_eq!(
            dims,
            vec![(1, 1), (1, 1), (2, 1), (2, 2), (4, 2), (4, 4), (8, 4)]
        );
        // 1x1: only pass 1 has pixels.
        let n: usize = ADAM7
            .iter()
            .map(|&(x0, y0, dx, dy)| pass_dim(1, x0, dx) * pass_dim(1, y0, dy))
            .sum();
        assert_eq!(n, 1);
    }

    #[test]
    fn sample_unpacks_sub_byte_depths_msb_first() {
        assert_eq!(sample(&[0b1011_0010], 1, 0), 1);
        assert_eq!(sample(&[0b1011_0010], 1, 1), 0);
        assert_eq!(sample(&[0b1011_0010], 2, 1), 0b11);
        assert_eq!(sample(&[0b1011_0010], 4, 1), 0b0010);
        assert_eq!(to8(0b11, 2), 255);
        assert_eq!(to8(0b01, 2), 85);
        assert_eq!(to8(0xABCD, 16), 0xAB);
    }
}
