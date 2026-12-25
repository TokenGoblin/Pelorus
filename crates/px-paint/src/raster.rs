//! The deterministic software rasterizer.
//!
//! This is the `--disable-gpu` fallback and the reason CI rendering is
//! reproducible: the same [`DisplayList`] produces the same bytes on every run and
//! every OS. There is **no floating point anywhere in this module**; geometry is
//! `i64`/`i32` integer arithmetic and blending is integer arithmetic with one
//! documented rounding rule. No hash-ordered container is used.
//!
//! # Rules
//!
//! **Au to device pixels (edge snapping).** `Au` is 1/60 px. Every box *edge* is
//! converted independently with `snap(v) = floor((v + 30) / 60)`, that is round to
//! nearest with halves rounding toward +infinity (so `0.5px -> 1`, `-0.5px -> 0`,
//! `-0.51px -> -1`). A rectangle covers pixels `snap(x) .. snap(x + width)` and
//! `snap(y) .. snap(y + height)`, half-open. Because the far edge is snapped from
//! `x + width` rather than being `snap(x) + snap(width)`, two boxes that touch in
//! layout share exactly one snapped edge: no gap and no overlap, ever. A box that
//! snaps to zero width or height paints nothing.
//!
//! **Blending.** The canvas starts opaque white and stays opaque, so the only
//! operation is source-over onto an opaque destination. With source alpha `a`
//! (0..=255): `a == 255` copies, `a == 0` is skipped, otherwise each channel is
//! `(s*a + d*(255-a) + 127) / 255` in integer arithmetic (round to nearest, halves
//! up). Canvas alpha is always 255. Colours are non-premultiplied sRGB; no gamma
//! handling, by design (that is what browsers do for plain 8-bit blending).
//!
//! **Borders.** The outer box is the snapped rectangle. Each side's inner edge is
//! snapped from the layout position of the inner edge (`x + left_width`, etc.). A
//! side with style `None` has width zero. A side with width > 0 and style `Solid`
//! always covers at least one device pixel (inner edge is pushed out by one if
//! rounding would erase it), and if inner edges cross they meet at their midpoint,
//! so borders can never paint outside the outer box. Where two adjacent sides meet,
//! the corner is *mitred*: the pixels in the corner square are split along the
//! diagonal from the outer corner to the inner corner. A pixel belongs to the
//! horizontal (top/bottom) side if its centre is nearer the horizontal edge in
//! proportion to the band widths, otherwise to the vertical side; a pixel whose
//! centre lies exactly on the diagonal goes to the horizontal side. This is a
//! per-pixel decision with no anti-aliasing, so edges are crisp and reproducible.
//! Sides do not overlap, so translucent borders blend once.
//!
//! **Clips.** `PushClip` intersects the snapped clip rectangle with the current
//! clip; `PopClip` restores the previous one. The initial clip is the canvas.
//!
//! **Opacity groups.** `PushOpacity` keeps a copy of the pixels the group can touch,
//! the group paints over the canvas as usual, and `PopOpacity` mixes the two by the
//! group's alpha with the blending formula above. On an opaque canvas that equals
//! compositing the group on its own and then blending it once: with group colour
//! `C` and coverage `g` over a backdrop `B`, both are `a*g*C + (1 - a*g)*B`. A group
//! is clipped to the union of its items' extents (a glyph's is taken as 4 em each
//! way). At most [`OPACITY_BYTES`] of copies are held; a group that would exceed
//! it paints fully opaque.
//!
//! **Gradients and shadows** are described in [`crate::gradient`] and
//! [`crate::shadow`].
//!
//! **Glyph runs.** An [`Item::GlyphRun`] draws each glyph of its arena window.
//! The glyph origin snaps with the same `snap` as box edges, independently per
//! axis, so every instance of a glyph at one size has the same mask and a mask
//! is cached by `(font, size64, glyph)` for the duration of one call. `size64`
//! is the em size in 1/64 px, `round_half_up(au * 64 / 60)`; a size of zero or
//! less draws nothing. Outlines come from the caller's [`GlyphSource`]
//! (`px-paint` knows no font format); a font the source does not know, a glyph
//! it has no outline for, or an outline the glyph rasterizer refuses (too
//! large) draws nothing and is not an error. Coverage composites in the item's
//! colour through the current clip. The cache is cleared when its masks exceed
//! [`MASK_CACHE_BYTES`], so memory is bounded however many distinct glyphs a
//! list names.
//!
//! # Bounds (fail closed)
//!
//! A glyph arena over [`crate::display_list::MAX_GLYPHS`], a run over
//! [`crate::display_list::MAX_GLYPHS_PER_RUN`], or a run whose window is
//! outside the arena is [`RasterError::BadList`], before anything is drawn.
//! Viewport width and height are each in `1..=`[`MAX_DIMENSION`] and the pixel count
//! is at most [`MAX_PIXELS`] (2^25, the PNG codec's limit, so every canvas is
//! encodable); beyond that [`rasterize`] returns [`RasterError::TooLarge`] *before*
//! allocating. Clip nesting deeper than [`MAX_CLIP_DEPTH`] is an error. A list whose
//! clips are unbalanced is rejected with [`RasterError::UnbalancedClips`]
//! before anything is drawn.

use crate::coloured::Sprite;
use crate::display_list::{Color, DisplayList, FontId, Item, ListError, Rect, RoundedRect};
use crate::glyph::{self, Mask, PathCmd, Scale};
use crate::png;
use crate::round::{Curved, Shape};
use crate::shadow;
use px_layout::geom::Au;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

/// Most bytes of glyph masks that are kept, but for what one run of text adds.
pub const MASK_CACHE_BYTES: usize = 32 * 1024 * 1024;

/// Where glyph outlines come from. Implemented by whoever owns the fonts
/// (`px-paint` does not depend on any font crate).
pub trait GlyphSource {
    /// The font's design grid, or `None` for a font this source does not have.
    fn units_per_em(&self, font: FontId) -> Option<u32>;
    /// The outline of `glyph` in font units, y up, or `None` if the font or the
    /// glyph is unknown or the glyph cannot be outlined. An empty outline (a
    /// space) is `Some(vec![])`.
    fn outline(&self, font: FontId, glyph: u32) -> Option<Vec<PathCmd>>;
    /// `glyph` in this size, if it has colours of its own. `text` is the colour of the
    /// text, which some of its parts may have.
    fn sprite(&self, _: FontId, _glyph: u32, _size64: u32, _text: [u8; 3]) -> Option<Arc<Sprite>> {
        None
    }
    /// How far the next glyph is, in font units.
    fn advance(&self, _: FontId, _glyph: u32) -> Option<u32> {
        None
    }
    /// Whether a number is the same font for as long as this process is there.
    fn is_lasting(&self) -> bool {
        false
    }
    /// Which glyph each character has that the font knows.
    fn characters(&self, _: FontId) -> Vec<(u32, char)> {
        Vec::new()
    }
}

/// A source with no fonts: every glyph run draws nothing.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoFonts;

impl GlyphSource for NoFonts {
    fn units_per_em(&self, _font: FontId) -> Option<u32> {
        None
    }
    fn outline(&self, _font: FontId, _glyph: u32) -> Option<Vec<PathCmd>> {
        None
    }
}

/// Largest canvas width or height.
pub const MAX_DIMENSION: u32 = 16384;
/// Largest canvas pixel count.
pub const MAX_PIXELS: u64 = 1 << 25;
/// Deepest permitted nesting of clips and opacity groups together.
pub const MAX_CLIP_DEPTH: usize = 256;
/// Most bytes of saved pixels held for open opacity groups.
pub const OPACITY_BYTES: usize = 256 * 1024 * 1024;

/// Why rasterization was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RasterError {
    /// Zero width or height.
    EmptyViewport,
    /// Over [`MAX_DIMENSION`] or [`MAX_PIXELS`].
    TooLarge,
    /// A `PopClip` without a `PushClip`, or a `PushClip` never popped.
    UnbalancedClips,
    /// Clip nesting beyond [`MAX_CLIP_DEPTH`].
    ClipTooDeep,
    /// The glyph arena or a glyph run is out of bounds.
    BadList(ListError),
}

impl fmt::Display for RasterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RasterError::EmptyViewport => f.write_str("empty viewport"),
            RasterError::TooLarge => f.write_str("viewport exceeds raster limits"),
            RasterError::UnbalancedClips => f.write_str("unbalanced clip stack"),
            RasterError::ClipTooDeep => f.write_str("clip nesting too deep"),
            RasterError::BadList(e) => write!(f, "malformed display list: {e}"),
        }
    }
}

impl std::error::Error for RasterError {}

/// An RGBA8 raster, row-major, `pixels.len() == width * height * 4`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Canvas {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl Canvas {
    /// An opaque white canvas, or an error if the size is out of bounds.
    pub fn new(width: u32, height: u32) -> Result<Canvas, RasterError> {
        if width == 0 || height == 0 {
            return Err(RasterError::EmptyViewport);
        }
        if width > MAX_DIMENSION
            || height > MAX_DIMENSION
            || width as u64 * height as u64 > MAX_PIXELS
        {
            return Err(RasterError::TooLarge);
        }
        Ok(Canvas {
            width,
            height,
            pixels: vec![255; width as usize * height as usize * 4],
        })
    }

    /// The RGBA bytes at `(x, y)`, or `None` outside the canvas.
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let i = (y as usize * self.width as usize + x as usize) * 4;
        let p = self.pixels.get(i..i + 4)?;
        Some([p[0], p[1], p[2], p[3]])
    }

    /// Encode as a PNG (see [`png::encode`]).
    pub fn to_png(&self) -> Result<Vec<u8>, png::PngError> {
        png::encode(self.width, self.height, &self.pixels)
    }
}

/// A half-open pixel rectangle `[x0, x1) x [y0, y1)`; empty when `x0 >= x1` or
/// `y0 >= y1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PxRect {
    pub x0: i64,
    pub y0: i64,
    pub x1: i64,
    pub y1: i64,
}

impl PxRect {
    pub(crate) fn intersect(self, o: PxRect) -> PxRect {
        PxRect {
            x0: self.x0.max(o.x0),
            y0: self.y0.max(o.y0),
            x1: self.x1.min(o.x1),
            y1: self.y1.min(o.y1),
        }
    }
    pub(crate) fn is_empty(self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }
}

/// Snap one edge, in Au (1/60 px), to a device pixel boundary. See the module docs.
pub(crate) fn snap(au: i64) -> i64 {
    (au + 30).div_euclid(60)
}

pub(crate) fn snap_rect(r: &Rect) -> PxRect {
    let (x, y) = (r.x.0 as i64, r.y.0 as i64);
    PxRect {
        x0: snap(x),
        y0: snap(y),
        x1: snap(x + r.width.0 as i64),
        y1: snap(y + r.height.0 as i64),
    }
}

/// `(s*a + d*(255-a) + 127) / 255`
fn mix(s: u8, d: u8, a: u32) -> u8 {
    ((s as u32 * a + d as u32 * (255 - a) + 127) / 255) as u8
}

pub(crate) fn blend_px(px: &mut [u8], c: Color) {
    match c.a {
        0 => {}
        255 => {
            px[0] = c.r;
            px[1] = c.g;
            px[2] = c.b;
            px[3] = 255;
        }
        a => {
            let a = a as u32;
            px[0] = mix(c.r, px[0], a);
            px[1] = mix(c.g, px[1], a);
            px[2] = mix(c.b, px[2], a);
            px[3] = mix(255, px[3], a);
        }
    }
}

/// Pieces of finished pictures.
impl Canvas {
    /// What of this is within `width` by `height` px from `(x, y)`, if any.
    #[must_use]
    pub fn cut(&self, (x, y): (i32, i32), (width, height): (i32, i32)) -> Option<Canvas> {
        let within = |at: i32, long: i32, most: u32| {
            let most = i32::try_from(most).unwrap_or(i32::MAX);
            let (from, to) = (at.clamp(0, most), at.saturating_add(long).clamp(0, most));
            Some((from as usize, to as usize)).filter(|(from, to)| from < to)
        };
        let (left, right) = within(x, width, self.width)?;
        let (top, bottom) = within(y, height, self.height)?;
        let rows = self.pixels.chunks_exact(self.width as usize * 4);
        let rows = rows.skip(top).take(bottom - top);
        let pixels = rows.filter_map(|row| row.get(left * 4..right * 4));
        Some(Canvas {
            width: (right - left) as u32,
            height: (bottom - top) as u32,
            pixels: pixels.flatten().copied().collect(),
        })
    }

    /// Lay another over this with its corner at `(x, y)`, so that this is seen through it.
    pub fn lay(&mut self, other: &Canvas, (x, y): (i32, i32), alpha: u8) {
        let wide = self.width as usize * 4;
        let rows = other.pixels.chunks_exact(other.width.max(1) as usize * 4);
        for (row, y) in rows.zip(y..) {
            let Ok(y) = usize::try_from(y) else { continue };
            let Some(under) = self.pixels.get_mut(y * wide..(y + 1) * wide) else {
                return;
            };
            for (from, x) in row.as_chunks::<4>().0.iter().zip(x..) {
                let to = usize::try_from(x).ok();
                let to = to.and_then(|x| under.get_mut(x * 4..x * 4 + 4));
                if let (Some(to), [r, g, b, _]) = (to, from) {
                    let (r, g, b) = (*r, *g, *b);
                    blend_px(to, Color { r, g, b, a: alpha });
                }
            }
        }
    }
}

impl Canvas {
    /// Blend `c` over the pixels of `r` (already clipped to the canvas by caller).
    fn fill(&mut self, r: PxRect, c: Color) {
        if r.is_empty() || c.a == 0 {
            return;
        }
        let w = self.width as usize;
        for y in r.y0..r.y1 {
            let start = (y as usize * w + r.x0 as usize) * 4;
            let end = (y as usize * w + r.x1 as usize) * 4;
            if let Some(row) = self.pixels.get_mut(start..end) {
                let row = row.as_chunks_mut::<4>().0;
                if c.a == 255 {
                    row.fill([c.r, c.g, c.b, 255]);
                    continue;
                }
                for px in row {
                    blend_px(px, c);
                }
            }
        }
    }

    /// The pixels `[a, b)` of a row.
    pub(crate) fn part(&self, y: i64, a: i64, b: i64) -> &[u8] {
        let at = |x: i64| (y as usize * self.width as usize + x as usize) * 4;
        self.pixels.get(at(a)..at(b)).unwrap_or_default()
    }

    /// What is at `(x, y)` from here on.
    pub(crate) fn set(&mut self, x: i64, y: i64, px: [u8; 4]) {
        let i = (y as usize * self.width as usize + x as usize) * 4;
        if let Some(own) = self.pixels.get_mut(i..i + 4) {
            own.copy_from_slice(&px);
        }
    }

    fn put(&mut self, x: i64, y: i64, c: Color) {
        let i = (y as usize * self.width as usize + x as usize) * 4;
        if let Some(px) = self.pixels.get_mut(i..i + 4) {
            blend_px(px, c);
        }
    }
}

/// The current clip: a pixel rectangle and any number of rounded shapes (from
/// [`Item::PushRoundedClip`]) whose coverages multiply into it.
#[derive(Clone, Debug)]
pub(crate) struct Clip {
    pub(crate) rect: PxRect,
    rounds: Vec<Curved>,
}

impl Clip {
    /// All of a canvas.
    pub(crate) fn of(cv: &Canvas) -> Clip {
        Clip {
            rect: PxRect {
                x0: 0,
                y0: 0,
                x1: i64::from(cv.width),
                y1: i64::from(cv.height),
            },
            rounds: Vec::new(),
        }
    }

    /// The clip's coverage of pixel `(x, y)` from its rounded shapes, `0..=255`
    /// (255 if there are none). The rectangle is checked by the caller.
    fn factor(&self, x: i64, y: i64) -> u32 {
        let mut f = 255u32;
        for s in &self.rounds {
            let c = s.coverage(x, y);
            f = (f * c + 127) / 255;
            if f == 0 {
                break;
            }
        }
        f
    }

    /// The pixels `[a, b)` of row `y` of the rectangle that no rounded shape takes anything
    /// from.
    pub(crate) fn plain(&self, y: i64) -> (i64, i64) {
        let all = (self.rect.x0, self.rect.x1);
        let (a, b) = self.rounds.iter().fold(all, |(a, b), s| {
            let (from, to) = s.solid_span(y);
            (a.max(from), b.min(to))
        });
        (a, b.max(a))
    }

    /// It with only what is in `shape`.
    pub(crate) fn within(&self, shape: &RoundedRect) -> Clip {
        let sh = Shape::from_item(shape);
        let mut clip = self.clone();
        clip.rect = clip.rect.intersect(PxRect {
            x0: sh.x0,
            y0: sh.y0,
            x1: sh.x1,
            y1: sh.y1,
        });
        if sh.is_rounded() {
            clip.rounds.push(sh.curved());
        }
        clip
    }
}

/// Blend `color` at pixel `(x, y)` with coverage `cov` (0..=255) and the clip's
/// rounded shapes. `(x, y)` is inside the canvas and the clip rectangle.
pub(crate) fn plot(cv: &mut Canvas, clip: &Clip, x: i64, y: i64, color: Color, cov: u32) {
    let cov = if clip.rounds.is_empty() {
        cov
    } else {
        (cov * clip.factor(x, y) + 127) / 255
    };
    if cov == 0 {
        return;
    }
    let a = if cov >= 255 {
        u32::from(color.a)
    } else {
        (u32::from(color.a) * cov + 127) / 255
    };
    cv.put(
        x,
        y,
        Color {
            a: a as u8,
            ..color
        },
    );
}

/// Blend the rows of `r` with one colour through the clip. `r` is inside the canvas and the
/// clip's rectangle.
fn fill_through(cv: &mut Canvas, clip: &Clip, r: PxRect, color: Color) {
    if clip.rounds.is_empty() {
        cv.fill(r, color);
        return;
    }
    if r.is_empty() || color.a == 0 {
        return;
    }
    for y in r.y0..r.y1 {
        let (a, b) = clip.plain(y);
        let (a, b) = (a.clamp(r.x0, r.x1), b.clamp(r.x0, r.x1));
        for x in (r.x0..a).chain(b..r.x1) {
            plot(cv, clip, x, y, color, 255);
        }
        let row = PxRect {
            x0: a,
            y0: y,
            x1: b,
            y1: y + 1,
        };
        cv.fill(row, color);
    }
}

/// Lay a row of a picture over what is at `(x0, y)` and right of it, through the clip.
/// `solid` says that nothing is seen through any of it.
fn lay_row(cv: &mut Canvas, clip: &Clip, (x0, y): (i64, i64), row: &[u8], solid: bool) {
    let x1 = x0 + (row.len() / 4) as i64;
    let (a, b) = clip.plain(y);
    let (a, b) = (a.clamp(x0, x1), b.clamp(x0, x1));
    let color = |[r, g, b, a]: [u8; 4]| Color { r, g, b, a };
    for x in (x0..a).chain(b..x1) {
        let from = (x - x0) as usize;
        if let Some(px) = row.as_chunks::<4>().0.get(from) {
            plot(cv, clip, x, y, color(*px), 255);
        }
    }
    let from = row.get((a - x0) as usize * 4..(b - x0) as usize * 4);
    let at = |x: i64| (y as usize * cv.width as usize + x as usize) * 4;
    let to = at(a)..at(b);
    if let (Some(from), Some(to)) = (from, cv.pixels.get_mut(to)) {
        if solid {
            to.copy_from_slice(from);
            return;
        }
        let (from, to) = (from.as_chunks::<4>().0, to.as_chunks_mut::<4>().0);
        for (from, to) in from.iter().zip(to) {
            blend_px(to, color(*from));
        }
    }
}

/// Put a pixel of a picture over the one at `(x, y)`, through the clip's rounded shapes. Its
/// colours are times how solid it is.
pub(crate) fn plot_layer(cv: &mut Canvas, clip: &Clip, x: i64, y: i64, mut px: [u8; 4]) {
    if !clip.rounds.is_empty() {
        let f = clip.factor(x, y);
        px = px.map(|v| ((u32::from(v) * f + 127) / 255) as u8);
    }
    let i = (y as usize * cv.width as usize + x as usize) * 4;
    if let Some(under) = cv.pixels.get_mut(i..i + 4) {
        let through = 255 - u32::from(px[3]);
        for (u, p) in under.iter_mut().zip(px) {
            let v = u32::from(p) + (u32::from(*u) * through + 127) / 255;
            *u = v.min(255) as u8;
        }
    }
}

/// Put a pixel in the place of the one at `(x, y)`, as far as the clip's rounded shapes go.
pub(crate) fn plot_instead(cv: &mut Canvas, clip: &Clip, x: i64, y: i64, px: [u8; 4]) {
    let f = clip.factor(x, y);
    let i = (y as usize * cv.width as usize + x as usize) * 4;
    if let Some(was) = cv.pixels.get_mut(i..i + 4) {
        for (w, p) in was.iter_mut().zip(px) {
            *w = mix(p, *w, f);
        }
    }
}

/// Draw a glyph with colours of its own, whose origin is at `at`, this solid.
fn draw_sprite(cv: &mut Canvas, clip: &Clip, s: &Sprite, at: (i32, i32), alpha: u8) {
    let x0 = i64::from(at.0) + i64::from(s.left);
    let y0 = i64::from(at.1) + i64::from(s.top);
    let all = PxRect {
        x0,
        y0,
        x1: x0 + i64::from(s.width),
        y1: y0 + i64::from(s.height),
    };
    let vis = all.intersect(clip.rect);
    for y in vis.y0..vis.y1 {
        for x in vis.x0..vis.x1 {
            let i = ((y - y0) * i64::from(s.width) + x - x0) as usize * 4;
            let Some(&[r, g, b, a]) = s.rgba.get(i..i + 4) else {
                continue;
            };
            if a > 0 {
                let by = |v: u8| ((u32::from(v) * u32::from(alpha) + 127) / 255) as u8;
                plot_layer(cv, clip, x, y, [r, g, b, a].map(by));
            }
        }
    }
}

fn fill_rounded(cv: &mut Canvas, clip: &Clip, shape: &Shape, color: Color) {
    if color.a == 0 {
        return;
    }
    let vis = PxRect {
        x0: shape.x0,
        y0: shape.y0,
        x1: shape.x1,
        y1: shape.y1,
    }
    .intersect(clip.rect);
    if vis.is_empty() {
        return;
    }
    let shape = shape.curved();
    for py in vis.y0..vis.y1 {
        let (a, b) = shape.solid_span(py);
        let a = a.clamp(vis.x0, vis.x1);
        let b = b.clamp(a, vis.x1);
        for px in vis.x0..a {
            plot(cv, clip, px, py, color, shape.coverage(px, py));
        }
        let row = PxRect {
            x0: a,
            y0: py,
            x1: b,
            y1: py + 1,
        };
        fill_through(cv, clip, row, color);
        for px in b..vis.x1 {
            plot(cv, clip, px, py, color, shape.coverage(px, py));
        }
    }
}

const NOTHING: PxRect = PxRect {
    x0: i64::MAX,
    y0: i64::MAX,
    x1: i64::MIN,
    y1: i64::MIN,
};

pub(crate) fn union(a: PxRect, b: PxRect) -> PxRect {
    PxRect {
        x0: a.x0.min(b.x0),
        y0: a.y0.min(b.y0),
        x1: a.x1.max(b.x1),
        y1: a.y1.max(b.y1),
    }
}

/// The pixels that an item can touch, clips aside; `None` for one that draws nothing.
pub(crate) fn item_extent(list: &DisplayList, item: &Item) -> Option<PxRect> {
    Some(match item {
        Item::FillRect { rect, .. }
        | Item::TextRun { rect, .. }
        | Item::Border { rect, .. }
        | Item::Image { rect, .. }
        | Item::Gradient { rect, .. } => snap_rect(rect),
        Item::FillRoundedRect { shape, .. }
        | Item::RoundedBorder { shape, .. }
        | Item::Behind { shape, .. } => snap_rect(&shape.rect),
        Item::Shadow {
            shape,
            edge,
            blur,
            inset,
            ..
        } => shadow_extent(shape, edge, *blur, *inset),
        Item::GlyphRun {
            size, start, len, ..
        } => {
            let em = 4 * i64::from(size.0.max(0));
            list.run_glyphs(*start, *len)
                .unwrap_or_default()
                .iter()
                .fold(NOTHING, |r, g| {
                    let (x, y) = (i64::from(g.x.0), i64::from(g.y.0));
                    union(
                        r,
                        PxRect {
                            x0: snap(x - em),
                            y0: snap(y - em),
                            x1: snap(x + em),
                            y1: snap(y + em),
                        },
                    )
                })
        }
        Item::PushClip { .. }
        | Item::PushRoundedClip { .. }
        | Item::PopClip
        | Item::PushOpacity { .. }
        | Item::PopOpacity
        | Item::PushTurn { .. }
        | Item::PopTurn
        | Item::PushEffect { .. }
        | Item::PopEffect => return None,
    })
}

/// What the items of a list can touch, clips aside.
pub(crate) fn extent(list: &DisplayList) -> PxRect {
    let mut all = group_bounds(list, true);
    all.remove(&usize::MAX).map_or(NOTHING, |g| g.0)
}

/// The extent of each opacity group's and each turn's items, by the index of its push, and
/// the index of its pop. That of a turn's are as they are in it. One pass, whatever the
/// nesting. With `whole`, those of the list are at the very end.
pub(crate) fn group_bounds(list: &DisplayList, whole: bool) -> BTreeMap<usize, (PxRect, usize)> {
    let mut done = BTreeMap::new();
    let mut open: Vec<(usize, PxRect)> = Vec::new();
    if whole {
        open.push((usize::MAX, NOTHING));
    }
    for (i, item) in list.items.iter().enumerate() {
        let r = match item {
            Item::PushOpacity { .. } | Item::PushTurn { .. } | Item::PushEffect { .. } => {
                open.push((i, NOTHING));
                continue;
            }
            Item::PopOpacity | Item::PopTurn | Item::PopEffect => {
                let Some((at, r)) = open.pop() else { continue };
                done.insert(at, (r, i));
                match list.items.get(at) {
                    Some(Item::PushTurn { turn }) => crate::turned::around(turn, r),
                    Some(Item::PushEffect { effect, .. }) => {
                        let reach = list.effects.get(*effect as usize).map_or(0, |e| e.reach());
                        crate::effects::outset(r, reach)
                    }
                    _ => r,
                }
            }
            _ if open.is_empty() => continue,
            other => match item_extent(list, other) {
                Some(r) => r,
                None => continue,
            },
        };
        if let Some((_, u)) = open.last_mut() {
            *u = union(*u, r);
        }
    }
    if let Some((at, r)) = open.pop().filter(|_| whole) {
        done.insert(at, (r, list.items.len()));
    }
    done
}

/// The pixels a shadow can touch: the blurred shape for an outer one, the inside
/// of the box for an inset one.
fn shadow_extent(shape: &RoundedRect, edge: &RoundedRect, blur: Au, inset: bool) -> PxRect {
    if inset {
        return snap_rect(&edge.rect);
    }
    let r = snap_rect(&shape.rect);
    if r.is_empty() {
        return r;
    }
    let m = shadow::reach(i64::from(blur.0));
    PxRect {
        x0: r.x0 - m,
        y0: r.y0 - m,
        x1: r.x1 + m,
        y1: r.y1 + m,
    }
}

fn draw_shadow(
    cv: &mut Canvas,
    clip: &Clip,
    shape: &RoundedRect,
    edge: &RoundedRect,
    blur: Au,
    color: Color,
    inset: bool,
) {
    let vis = shadow_extent(shape, edge, blur, inset).intersect(clip.rect);
    if vis.is_empty() || color.a == 0 {
        return;
    }
    let edge = Shape::from_item(edge).curved();
    let caster = Shape::from_item(shape);
    let blur = i64::from(blur.0);
    if let Some(soft) = shadow::soft(&caster, blur) {
        draw_soft(cv, clip, vis, &edge, color, inset, |y, x0, x1| {
            soft.row(y, x0, x1)
        });
        return;
    }
    let win = shadow::Window {
        x0: vis.x0,
        y0: vis.y0,
        x1: vis.x1,
        y1: vis.y1,
    };
    let mask = shadow::blurred(&caster.curved(), blur, win);
    let wide = (vis.x1 - vis.x0) as usize;
    draw_soft(cv, clip, vis, &edge, color, inset, |y, x0, x1| {
        let at = (y - vis.y0) as usize * wide;
        let part = at + (x0 - vis.x0) as usize..at + (x1 - vis.x0) as usize;
        let row = mask.get(part).unwrap_or_default();
        row.iter().map(|v| u32::from(*v))
    });
}

/// Draw a shadow, of which `row` says how much of the pixels `[x0, x1)` of a row it covers.
fn draw_soft<R: Iterator<Item = u32>>(
    cv: &mut Canvas,
    clip: &Clip,
    vis: PxRect,
    edge: &Curved,
    color: Color,
    inset: bool,
    row: impl Fn(i64, i64, i64) -> R,
) {
    for y in vis.y0..vis.y1 {
        // All of these are within the edge.
        let (from, to) = if (edge.y0..edge.y1).contains(&y) {
            edge.solid_span(y)
        } else {
            (vis.x1, vis.x1)
        };
        let (from, to) = (from.clamp(vis.x0, vis.x1), to.clamp(vis.x0, vis.x1));
        for (x0, x1, solid) in [(vis.x0, from, false), (from, to, true), (to, vis.x1, false)] {
            if solid && !inset {
                continue;
            }
            for (x, m) in (x0..x1).zip(row(y, x0, x1)) {
                let cov = match (solid, inset) {
                    (true, _) => 255 - m,
                    (false, true) => ((255 - m) * edge.coverage(x, y) + 127) / 255,
                    (false, false) if m == 0 => 0,
                    (false, false) => (m * (255 - edge.coverage(x, y)) + 127) / 255,
                };
                if cov > 0 {
                    plot(cv, clip, x, y, color, cov);
                }
            }
        }
    }
}

/// An open opacity group: its alpha, the clip to restore, and the pixels that were
/// there (`None` when the budget was spent).
struct Group {
    alpha: u8,
    rect: PxRect,
    before: Option<Vec<u8>>,
}

impl Canvas {
    /// The byte ranges of `r`'s rows. `r` lies on the canvas.
    fn rows(&self, r: PxRect) -> impl Iterator<Item = std::ops::Range<usize>> + use<> {
        let w = self.width as usize;
        (r.y0..r.y1).map(move |y| {
            let at = |x: i64| (y as usize * w + x as usize) * 4;
            at(r.x0)..at(r.x1)
        })
    }

    /// End a group: every pixel becomes `alpha` parts itself, the rest what it was.
    fn blend_back(&mut self, g: &Group) {
        let Some(before) = &g.before else { return };
        let mut old = before.iter();
        for range in self.rows(g.rect) {
            if let Some(row) = self.pixels.get_mut(range) {
                for (now, was) in row.iter_mut().zip(&mut old) {
                    *now = mix(*now, *was, u32::from(g.alpha));
                }
            }
        }
    }
}

/// Rasterize `list` onto a fresh white `viewport_width_px` by `viewport_height_px`
/// canvas. Page-space origin (0, 0) maps to the canvas's top-left pixel.
pub fn rasterize(
    list: &DisplayList,
    viewport_width_px: u32,
    viewport_height_px: u32,
) -> Result<Canvas, RasterError> {
    rasterize_with(list, viewport_width_px, viewport_height_px, &NoFonts)
}

/// Em size in 1/64 px from an em size in Au (1/60 px), half up.
fn size64_of(size: i32) -> Option<u32> {
    let v = (i64::from(size) * 64 + 30).div_euclid(60);
    u32::try_from(v).ok().filter(|&v| v > 0)
}

/// How a glyph is drawn in a size.
enum Drawn {
    /// In the colour of the text.
    Mask(Mask),
    /// In its own, each time for a text of this colour.
    Sprite([u8; 3], Arc<Sprite>),
    Nothing,
}

/// The glyphs of one font in one size that have been drawn.
#[derive(Default)]
struct Drawings {
    /// Where each glyph is in `all`, and one more; nought when it has not been drawn.
    at: Vec<u32>,
    all: Vec<Drawn>,
}

impl Drawings {
    /// How a glyph is drawn, if that is known for text of this colour.
    fn get(&self, glyph: u32, text: [u8; 3]) -> Option<&Drawn> {
        let at = self.at.get(glyph as usize)?.checked_sub(1)?;
        let is = |d: &&Drawn| !matches!(d, Drawn::Sprite(of, _) if *of != text);
        self.all.get(at as usize).filter(is)
    }

    /// Remember it. Returns how many bytes that takes.
    fn put(&mut self, glyph: u32, drawn: Drawn) -> usize {
        let cost = 64
            + match &drawn {
                Drawn::Mask(m) => m.data.len(),
                Drawn::Sprite(_, s) => s.rgba.len(),
                Drawn::Nothing => 0,
            };
        // No font has more glyphs.
        let Some(glyph) = usize::try_from(glyph).ok().filter(|g| *g <= 0xffff) else {
            return 0;
        };
        let more = (glyph + 1).saturating_sub(self.at.len());
        self.at.resize(self.at.len() + more, 0);
        self.all.push(drawn);
        if let (Some(at), Ok(n)) = (self.at.get_mut(glyph), u32::try_from(self.all.len())) {
            *at = n;
        }
        cost + more * 4
    }
}

#[derive(Default)]
struct MaskCache {
    fonts: BTreeMap<(u32, u32), Drawings>,
    bytes: usize,
}

thread_local! {
    /// What was drawn for the last picture, for sources whose fonts are the same as long as
    /// this process is there. Most of a page is there again in the next.
    static LAST: RefCell<MaskCache> = RefCell::default();
}

impl MaskCache {
    /// That of the last picture, for as long as this one is drawn.
    fn begin(source: &dyn GlyphSource) -> MaskCache {
        if !source.is_lasting() {
            return MaskCache::default();
        }
        LAST.with(|l| l.try_borrow_mut().map(|mut l| std::mem::take(&mut *l)))
            .unwrap_or_default()
    }

    /// Keep it for the next.
    fn end(self, source: &dyn GlyphSource) {
        if source.is_lasting() {
            LAST.with(|l| {
                if let Ok(mut l) = l.try_borrow_mut() {
                    *l = self;
                }
            });
        }
    }

    /// Have all these glyphs drawn, and give back how.
    fn of(
        &mut self,
        source: &dyn GlyphSource,
        (font, size64): (FontId, u32),
        glyphs: &[crate::display_list::PositionedGlyph],
        text: [u8; 3],
    ) -> &Drawings {
        if self.bytes > MASK_CACHE_BYTES {
            self.fonts.clear();
            self.bytes = 0;
        }
        let of = self.fonts.entry((font.0, size64)).or_default();
        for g in glyphs {
            if of.get(g.glyph_id, text).is_none() {
                let drawn = draw_glyph(source, font, size64, g.glyph_id, text);
                self.bytes = self.bytes.saturating_add(of.put(g.glyph_id, drawn));
            }
        }
        of
    }
}

fn draw_glyph(
    source: &dyn GlyphSource,
    font: FontId,
    size64: u32,
    glyph_id: u32,
    text: [u8; 3],
) -> Drawn {
    let Some(units_per_em) = source.units_per_em(font) else {
        return Drawn::Nothing;
    };
    let scale = Scale {
        size64,
        units_per_em,
    };
    if let Some(s) = source.sprite(font, glyph_id, size64, text) {
        return Drawn::Sprite(text, s);
    }
    source
        .outline(font, glyph_id)
        .and_then(|o| glyph::rasterize_glyph(&o, scale, (0, 0)).ok())
        .map_or(Drawn::Nothing, Drawn::Mask)
}

/// [`rasterize`] with glyph outlines from `source`.
pub fn rasterize_with(
    list: &DisplayList,
    viewport_width_px: u32,
    viewport_height_px: u32,
    source: &dyn GlyphSource,
) -> Result<Canvas, RasterError> {
    let mut cv = Canvas::new(viewport_width_px, viewport_height_px)?;
    rasterize_over(&mut cv, list, source)?;
    Ok(cv)
}

/// Draw `list` over what is on `cv` already. On an error the canvas may be partly drawn.
pub fn rasterize_over(
    cv: &mut Canvas,
    list: &DisplayList,
    source: &dyn GlyphSource,
) -> Result<(), RasterError> {
    if !list.clips_balanced() {
        return Err(RasterError::UnbalancedClips);
    }
    list.validate().map_err(RasterError::BadList)?;
    let clip = Clip::of(cv);
    let mut on = Drawing {
        source,
        cache: MaskCache::begin(source),
        held: 0,
        depth: 0,
    };
    let done = on.draw(cv, list, clip);
    on.cache.end(source);
    done
}

/// What is kept while lists are drawn that are in each other.
pub(crate) struct Drawing<'a> {
    source: &'a dyn GlyphSource,
    cache: MaskCache,
    /// Bytes of pixels kept for open groups.
    held: usize,
    /// How many pictures of turned boxes this is in.
    pub(crate) depth: usize,
}

impl Drawing<'_> {
    /// Whether what is drawn now would be drawn the same in the next picture: the fonts stay
    /// what they are, and there is room for the groups in it.
    pub(crate) fn keeps(&self) -> bool {
        self.source.is_lasting() && self.held <= OPACITY_BYTES / 2
    }

    /// Draw `list`, which has been looked at already, through `clip`.
    pub(crate) fn draw(
        &mut self,
        cv: &mut Canvas,
        list: &DisplayList,
        mut clip: Clip,
    ) -> Result<(), RasterError> {
        let mut stack: Vec<Clip> = Vec::new();
        let mut groups: Vec<Group> = Vec::new();
        let bounds = group_bounds(list, false);
        // Past what a turned box has drawn.
        let mut next = 0;
        for (index, item) in list.items.iter().enumerate() {
            if index < next {
                continue;
            }
            match item {
                Item::FillRect { rect, color } | Item::TextRun { rect, color } => {
                    let r = snap_rect(rect).intersect(clip.rect);
                    fill_through(cv, &clip, r, *color);
                }
                Item::Border { rect, sides } => {
                    let shape =
                        RoundedRect::new(*rect, [crate::display_list::Corner::SQUARE_CORNER; 4]);
                    crate::border::draw(cv, &clip, &shape, sides);
                }
                Item::FillRoundedRect { shape, color } => {
                    fill_rounded(cv, &clip, &Shape::from_item(shape), *color);
                }
                Item::RoundedBorder { shape, sides } => {
                    crate::border::draw(cv, &clip, shape, sides);
                }
                Item::PushRoundedClip { shape } => {
                    if stack.len() >= MAX_CLIP_DEPTH {
                        return Err(RasterError::ClipTooDeep);
                    }
                    let next = clip.within(shape);
                    stack.push(std::mem::replace(&mut clip, next));
                }
                Item::GlyphRun {
                    font,
                    size,
                    color,
                    start,
                    len,
                } => {
                    let (Some(size64), Some(glyphs)) =
                        (size64_of(size.0), list.run_glyphs(*start, *len))
                    else {
                        continue;
                    };
                    if clip.rect.is_empty() {
                        continue;
                    }
                    let clip_t = (clip.rect.x0, clip.rect.y0, clip.rect.x1, clip.rect.y1);
                    let shaped = |x: i64, y: i64| clip.factor(x, y);
                    let shape_fn: Option<&dyn Fn(i64, i64) -> u32> = if clip.rounds.is_empty() {
                        None
                    } else {
                        Some(&shaped)
                    };
                    let text = [color.r, color.g, color.b];
                    let drawn = self.cache.of(self.source, (*font, size64), glyphs, text);
                    for g in glyphs {
                        let (Ok(ox), Ok(oy)) = (
                            i32::try_from(snap(g.x.0 as i64)),
                            i32::try_from(snap(g.y.0 as i64)),
                        ) else {
                            continue;
                        };
                        match drawn.get(g.glyph_id, text) {
                            Some(Drawn::Mask(mask)) => glyph::composite_mask_shaped(
                                cv, mask, ox, oy, *color, clip_t, shape_fn,
                            ),
                            Some(Drawn::Sprite(_, s)) => {
                                draw_sprite(cv, &clip, s, (ox, oy), color.a)
                            }
                            Some(Drawn::Nothing) | None => {}
                        }
                    }
                }
                Item::Image {
                    rect,
                    image,
                    filter,
                } => {
                    let Some(img) = list.images.get(*image as usize) else {
                        continue;
                    };
                    let dest = snap_rect(rect);
                    let vis = dest.intersect(clip.rect);
                    if dest.is_empty() || vis.is_empty() {
                        continue;
                    }
                    let (Ok(dw), Ok(dh)) = (
                        u32::try_from(dest.x1 - dest.x0),
                        u32::try_from(dest.y1 - dest.y0),
                    ) else {
                        continue;
                    };
                    // The visible window, relative to the destination's corner.
                    let (Ok(vx0), Ok(vx1), Ok(vy0), Ok(vy1)) = (
                        u32::try_from(vis.x0 - dest.x0),
                        u32::try_from(vis.x1 - dest.x0),
                        u32::try_from(vis.y0 - dest.y0),
                        u32::try_from(vis.y1 - dest.y0),
                    ) else {
                        continue;
                    };
                    let (size, across) = ((dw, dh), (vx0, vx1));
                    crate::scaled::each_row(
                        img,
                        size,
                        *filter,
                        across,
                        (vy0, vy1),
                        |y, row, solid| {
                            let at = (vis.x0, dest.y0 + i64::from(y));
                            lay_row(cv, &clip, at, row, solid);
                        },
                    );
                }
                Item::PushClip { rect } => {
                    if stack.len() >= MAX_CLIP_DEPTH {
                        return Err(RasterError::ClipTooDeep);
                    }
                    let next = Clip {
                        rect: clip.rect.intersect(snap_rect(rect)),
                        rounds: clip.rounds.clone(),
                    };
                    stack.push(std::mem::replace(&mut clip, next));
                }
                Item::PopClip => {
                    clip = stack.pop().ok_or(RasterError::UnbalancedClips)?;
                }
                Item::Gradient { rect, gradient } => {
                    let Some(fill) = list.gradients.get(*gradient as usize) else {
                        continue;
                    };
                    let vis = snap_rect(rect).intersect(clip.rect);
                    if vis.is_empty() {
                        continue;
                    }
                    let x = vis.x0 * 60 + 30 - i64::from(rect.x.0);
                    let wide = (vis.x1 - vis.x0) as usize;
                    let fill = fill.many(wide as i64 * (vis.y1 - vis.y0));
                    let mut row = vec![0; wide * 4];
                    for y in vis.y0..vis.y1 {
                        let ty = y * 60 + 30 - i64::from(rect.y.0);
                        let mut out = row.as_chunks_mut::<4>().0.iter_mut();
                        fill.row(x, ty, wide, |_, c| {
                            if let Some(out) = out.next() {
                                *out = [c.r, c.g, c.b, c.a];
                            }
                        });
                        lay_row(cv, &clip, (vis.x0, y), &row, fill.solid);
                    }
                }
                Item::Shadow {
                    shape,
                    edge,
                    blur,
                    color,
                    inset,
                } => draw_shadow(cv, &clip, shape, edge, *blur, *color, *inset),
                Item::PushOpacity { alpha } => {
                    if stack.len() >= MAX_CLIP_DEPTH {
                        return Err(RasterError::ClipTooDeep);
                    }
                    let mut rect = clip.rect;
                    if let Some(b) = bounds.get(&index) {
                        rect = rect.intersect(b.0);
                    }
                    if rect.is_empty() {
                        rect = PxRect {
                            x0: 0,
                            y0: 0,
                            x1: 0,
                            y1: 0,
                        };
                    }
                    let bytes = ((rect.x1 - rect.x0) * (rect.y1 - rect.y0) * 4) as usize;
                    let before = (self.held.saturating_add(bytes) <= OPACITY_BYTES).then(|| {
                        self.held += bytes;
                        let mut v = Vec::with_capacity(bytes);
                        for range in cv.rows(rect) {
                            v.extend_from_slice(cv.pixels.get(range).unwrap_or_default());
                        }
                        v
                    });
                    let next = Clip {
                        rect,
                        rounds: clip.rounds.clone(),
                    };
                    stack.push(std::mem::replace(&mut clip, next));
                    groups.push(Group {
                        alpha: *alpha,
                        rect,
                        before,
                    });
                }
                Item::PopOpacity => {
                    clip = stack.pop().ok_or(RasterError::UnbalancedClips)?;
                    if let Some(g) = groups.pop() {
                        cv.blend_back(&g);
                        self.held = self.held.saturating_sub(g.before.map_or(0, |b| b.len()));
                    }
                }
                Item::PushTurn { turn } => {
                    let Some((_, end)) = bounds.get(&index).copied() else {
                        continue;
                    };
                    crate::turned::draw(cv, &clip, list, index + 1..end, turn, self)?;
                    next = end;
                }
                Item::PushEffect { effect, at } => {
                    let Some((items, end)) = bounds.get(&index).copied() else {
                        continue;
                    };
                    if let Some(effect) = list.effects.get(*effect as usize) {
                        let part = (index + 1..end, items);
                        crate::effects::draw(cv, &clip, list, part, (effect, *at), self)?;
                    }
                    next = end;
                }
                Item::Behind { shape, effect } => {
                    if let Some(effect) = list.effects.get(*effect as usize) {
                        crate::effects::behind(cv, &clip, shape, &effect.filters);
                    }
                }
                Item::PopTurn | Item::PopEffect => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display_list::{BorderSide, BorderStyle};
    use px_layout::geom::{au, px};

    const RED: Color = Color {
        r: 255,
        g: 0,
        b: 0,
        a: 255,
    };
    const BLUE: Color = Color {
        r: 0,
        g: 0,
        b: 255,
        a: 255,
    };
    const GREEN: Color = Color {
        r: 0,
        g: 255,
        b: 0,
        a: 255,
    };
    const BLACK: Color = Color::BLACK;
    const WHITE_PX: [u8; 4] = [255, 255, 255, 255];

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect {
            x: px(x),
            y: px(y),
            width: px(w),
            height: px(h),
        }
    }

    fn list(items: &[Item]) -> DisplayList {
        DisplayList {
            items: items.to_vec(),
            ..DisplayList::default()
        }
    }

    fn fill(x: i32, y: i32, w: i32, h: i32, color: Color) -> Item {
        Item::FillRect {
            rect: rect(x, y, w, h),
            color,
        }
    }

    #[test]
    fn empty_list_is_white() {
        let c = rasterize(&DisplayList::new(), 4, 4).unwrap();
        assert_eq!(c.pixels, vec![255; 64]);
    }

    #[test]
    fn rect_on_4x4() {
        let c = rasterize(&list(&[fill(1, 1, 2, 2, RED)]), 4, 4).unwrap();
        for y in 0..4 {
            for x in 0..4 {
                let inside = (1..3).contains(&x) && (1..3).contains(&y);
                let want = if inside { [255, 0, 0, 255] } else { WHITE_PX };
                assert_eq!(c.pixel(x, y), Some(want), "({x},{y})");
            }
        }
        assert_eq!(c.pixel(4, 0), None);
    }

    #[test]
    fn half_red_over_white_is_exact() {
        let half = Color {
            r: 255,
            g: 0,
            b: 0,
            a: 128,
        };
        let c = rasterize(&list(&[fill(0, 0, 1, 1, half)]), 1, 1).unwrap();
        // r: (255*128 + 255*127 + 127)/255 = 255; g,b: (0 + 255*127 + 127)/255 = 127
        assert_eq!(c.pixel(0, 0), Some([255, 127, 127, 255]));
        let clear = Color { a: 0, ..RED };
        let c = rasterize(&list(&[fill(0, 0, 1, 1, clear)]), 1, 1).unwrap();
        assert_eq!(c.pixel(0, 0), Some(WHITE_PX));
    }

    #[test]
    fn stacked_translucency_blends_in_order() {
        let a = Color { a: 128, ..BLACK };
        let c = rasterize(&list(&[fill(0, 0, 1, 1, a), fill(0, 0, 1, 1, a)]), 1, 1).unwrap();
        // 255 -> (0*128 + 255*127 + 127)/255 = 127 -> (0 + 127*127 + 127)/255 = 63
        assert_eq!(c.pixel(0, 0), Some([63, 63, 63, 255]));
    }

    #[test]
    fn snapping_rounds_each_edge_half_up() {
        assert_eq!(snap(0), 0);
        assert_eq!(snap(29), 0);
        assert_eq!(snap(30), 1);
        assert_eq!(snap(89), 1);
        assert_eq!(snap(90), 2);
        assert_eq!(snap(-30), 0);
        assert_eq!(snap(-31), -1);
    }

    #[test]
    fn adjacent_boxes_neither_gap_nor_overlap() {
        // 1.5px-wide boxes laid end to end, fractional x: A = [0,1.5), B = [1.5,3.0).
        let a = Item::FillRect {
            rect: Rect {
                x: au(0),
                y: px(0),
                width: au(90),
                height: px(1),
            },
            color: RED,
        };
        let b = Item::FillRect {
            rect: Rect {
                x: au(90),
                y: px(0),
                width: au(90),
                height: px(1),
            },
            color: BLUE,
        };
        let c = rasterize(&list(&[a, b]), 4, 1).unwrap();
        assert_eq!(c.pixel(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(c.pixel(1, 0), Some([255, 0, 0, 255]));
        assert_eq!(c.pixel(2, 0), Some([0, 0, 255, 255]));
        assert_eq!(c.pixel(3, 0), Some(WHITE_PX));
    }

    #[test]
    fn offscreen_and_negative_rects_are_clipped() {
        let c = rasterize(
            &list(&[fill(-5, -5, 7, 7, RED), fill(3, 3, 100, 100, BLUE)]),
            4,
            4,
        )
        .unwrap();
        assert_eq!(c.pixel(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(c.pixel(1, 1), Some([255, 0, 0, 255]));
        assert_eq!(c.pixel(2, 2), Some(WHITE_PX));
        assert_eq!(c.pixel(3, 3), Some([0, 0, 255, 255]));
        // Huge values must not overflow or panic.
        let big = Item::FillRect {
            rect: Rect {
                x: au(i32::MIN),
                y: au(i32::MIN),
                width: au(i32::MAX),
                height: au(i32::MAX),
            },
            color: RED,
        };
        assert!(rasterize(&list(&[big]), 2, 2).is_ok());
    }

    #[test]
    fn text_run_is_a_solid_block() {
        let t = Item::TextRun {
            rect: rect(0, 0, 2, 1),
            color: BLACK,
        };
        let c = rasterize(&list(&[t]), 3, 1).unwrap();
        assert_eq!(c.pixel(1, 0), Some([0, 0, 0, 255]));
        assert_eq!(c.pixel(2, 0), Some(WHITE_PX));
    }

    #[test]
    fn clip_restricts_and_restores() {
        let items = [
            Item::PushClip {
                rect: rect(1, 1, 2, 2),
            },
            fill(0, 0, 4, 4, RED),
            Item::PopClip,
            fill(0, 3, 4, 1, BLUE),
        ];
        let c = rasterize(&list(&items), 4, 4).unwrap();
        assert_eq!(c.pixel(0, 0), Some(WHITE_PX));
        assert_eq!(c.pixel(1, 1), Some([255, 0, 0, 255]));
        assert_eq!(c.pixel(2, 2), Some([255, 0, 0, 255]));
        assert_eq!(c.pixel(3, 3), Some([0, 0, 255, 255]), "restored after pop");
        assert_eq!(c.pixel(0, 3), Some([0, 0, 255, 255]));
    }

    #[test]
    fn nested_clips_intersect_and_inner_pop_restores_outer() {
        let items = [
            Item::PushClip {
                rect: rect(0, 0, 3, 3),
            },
            Item::PushClip {
                rect: rect(2, 2, 5, 5),
            },
            fill(0, 0, 8, 8, RED), // only (2,2)
            Item::PopClip,
            fill(0, 0, 8, 8, GREEN), // x,y in 0..3, over the red pixel
            Item::PopClip,
        ];
        let c = rasterize(&list(&items), 5, 5).unwrap();
        assert_eq!(c.pixel(2, 2), Some([0, 255, 0, 255]));
        assert_eq!(c.pixel(0, 0), Some([0, 255, 0, 255]));
        assert_eq!(c.pixel(3, 3), Some(WHITE_PX));
        // Disjoint clips leave nothing visible.
        let items = [
            Item::PushClip {
                rect: rect(0, 0, 1, 1),
            },
            Item::PushClip {
                rect: rect(3, 3, 1, 1),
            },
            fill(0, 0, 5, 5, RED),
            Item::PopClip,
            Item::PopClip,
        ];
        let c = rasterize(&list(&items), 5, 5).unwrap();
        assert_eq!(c.pixels, vec![255; 100]);
    }

    #[test]
    fn unbalanced_and_deep_clips_are_errors() {
        assert_eq!(
            rasterize(&list(&[Item::PopClip]), 2, 2),
            Err(RasterError::UnbalancedClips)
        );
        assert_eq!(
            rasterize(
                &list(&[Item::PushClip {
                    rect: rect(0, 0, 1, 1)
                }]),
                2,
                2
            ),
            Err(RasterError::UnbalancedClips)
        );
        let mut l = DisplayList::new();
        for _ in 0..=MAX_CLIP_DEPTH {
            l.push(Item::PushClip {
                rect: rect(0, 0, 1, 1),
            });
        }
        for _ in 0..=MAX_CLIP_DEPTH {
            l.push(Item::PopClip);
        }
        assert_eq!(rasterize(&l, 2, 2), Err(RasterError::ClipTooDeep));
    }

    #[test]
    fn size_bounds_fail_before_allocating() {
        let l = DisplayList::new();
        assert_eq!(rasterize(&l, 0, 5), Err(RasterError::EmptyViewport));
        assert_eq!(rasterize(&l, 5, 0), Err(RasterError::EmptyViewport));
        assert_eq!(rasterize(&l, 16385, 1), Err(RasterError::TooLarge));
        assert_eq!(rasterize(&l, 16384, 16384), Err(RasterError::TooLarge));
        assert_eq!(
            rasterize(&l, u32::MAX, u32::MAX),
            Err(RasterError::TooLarge)
        );
        assert!(Canvas::new(16384, 2048).is_ok());
    }

    fn side(w: i32, color: Color) -> BorderSide {
        BorderSide {
            width: px(w),
            style: BorderStyle::Solid,
            color,
        }
    }

    #[test]
    fn border_corners_are_mitred() {
        // 8x8 box, top red 2, right green 2, bottom black 2, left blue 2.
        let sides = [side(2, RED), side(2, GREEN), side(2, BLACK), side(2, BLUE)];
        let l = list(&[Item::Border {
            rect: rect(0, 0, 8, 8),
            sides,
        }]);
        let c = rasterize(&l, 8, 8).unwrap();
        let r = [255, 0, 0, 255];
        let g = [0, 255, 0, 255];
        let k = [0, 0, 0, 255];
        let b = [0, 0, 255, 255];
        // Top-left corner: diagonal pixels go to the horizontal side (top).
        assert_eq!(c.pixel(0, 0), Some(r));
        assert_eq!(c.pixel(1, 1), Some(r));
        assert_eq!(c.pixel(1, 0), Some(r));
        assert_eq!(c.pixel(0, 1), Some(b));
        // Top-right corner.
        assert_eq!(c.pixel(7, 0), Some(r));
        assert_eq!(c.pixel(6, 1), Some(r));
        assert_eq!(c.pixel(7, 1), Some(g));
        // Bottom-right and bottom-left.
        assert_eq!(c.pixel(7, 7), Some(k));
        assert_eq!(c.pixel(6, 6), Some(k));
        assert_eq!(c.pixel(7, 6), Some(g));
        assert_eq!(c.pixel(0, 7), Some(k));
        assert_eq!(c.pixel(0, 6), Some(b));
        // Straight runs and the interior.
        assert_eq!(c.pixel(4, 0), Some(r));
        assert_eq!(c.pixel(7, 4), Some(g));
        assert_eq!(c.pixel(4, 7), Some(k));
        assert_eq!(c.pixel(0, 4), Some(b));
        assert_eq!(c.pixel(3, 3), Some(WHITE_PX));
        assert_eq!(c.pixel(6, 4), Some(g));
        assert_eq!(c.pixel(5, 4), Some(WHITE_PX));
    }

    #[test]
    fn border_corner_with_unequal_widths_follows_the_diagonal() {
        // Left 4px blue, top 2px red, no right/bottom. Corner square is 4 wide, 2 tall.
        let none = BorderSide {
            width: px(0),
            style: BorderStyle::None,
            color: BLACK,
        };
        let l = list(&[Item::Border {
            rect: rect(0, 0, 10, 6),
            sides: [side(2, RED), none, none, side(4, BLUE)],
        }]);
        let c = rasterize(&l, 10, 6).unwrap();
        let r = [255, 0, 0, 255];
        let b = [0, 0, 255, 255];
        // Row 0 (dy=1): top owns while dy*4 <= dx*2, i.e. dx >= 2: px 0 (dx=1) blue.
        assert_eq!(c.pixel(0, 0), Some(b));
        assert_eq!(c.pixel(1, 0), Some(r));
        assert_eq!(c.pixel(3, 0), Some(r));
        // Row 1 (dy=3): top owns while 12 <= 2*dx, i.e. dx >= 6: x >= 3 (dx=7).
        for x in 0..3 {
            assert_eq!(c.pixel(x, 1), Some(b), "x={x}");
        }
        assert_eq!(c.pixel(3, 1), Some(r));
        assert_eq!(c.pixel(4, 0), Some(r));
        assert_eq!(
            c.pixel(4, 1),
            Some(r),
            "straight top band beyond the corner"
        );
        assert_eq!(
            c.pixel(0, 2),
            Some(b),
            "straight left band below the corner"
        );
        assert_eq!(c.pixel(4, 2), Some(WHITE_PX));
        // No bottom/right border painted.
        assert_eq!(c.pixel(9, 5), Some(WHITE_PX));
        assert_eq!(c.pixel(5, 5), Some(WHITE_PX));
    }

    #[test]
    fn thin_borders_cover_at_least_one_pixel_and_never_escape() {
        let thin = BorderSide {
            width: au(10),
            style: BorderStyle::Solid,
            color: RED,
        };
        let l = list(&[Item::Border {
            rect: rect(1, 1, 3, 3),
            sides: [thin; 4],
        }]);
        let c = rasterize(&l, 5, 5).unwrap();
        assert_eq!(c.pixel(1, 1), Some([255, 0, 0, 255]));
        assert_eq!(c.pixel(3, 3), Some([255, 0, 0, 255]));
        assert_eq!(c.pixel(2, 2), Some(WHITE_PX));
        assert_eq!(c.pixel(0, 0), Some(WHITE_PX));
        assert_eq!(c.pixel(4, 4), Some(WHITE_PX));
        // Borders thicker than the box fill it and stay inside it.
        let l = list(&[Item::Border {
            rect: rect(1, 1, 2, 2),
            sides: [side(5, RED); 4],
        }]);
        let c = rasterize(&l, 4, 4).unwrap();
        assert_eq!(c.pixel(1, 1), Some([255, 0, 0, 255]));
        assert_eq!(c.pixel(2, 2), Some([255, 0, 0, 255]));
        assert_eq!(c.pixel(0, 0), Some(WHITE_PX));
        assert_eq!(c.pixel(3, 3), Some(WHITE_PX));
    }

    #[test]
    fn translucent_border_blends_once_per_pixel() {
        let half = Color { a: 128, ..BLACK };
        let l = list(&[Item::Border {
            rect: rect(0, 0, 4, 4),
            sides: [side(1, half); 4],
        }]);
        let c = rasterize(&l, 4, 4).unwrap();
        for (x, y) in [(0, 0), (3, 0), (0, 3), (3, 3), (1, 0), (0, 1)] {
            assert_eq!(c.pixel(x, y), Some([127, 127, 127, 255]), "({x},{y})");
        }
    }

    #[test]
    fn border_respects_clip() {
        let l = list(&[
            Item::PushClip {
                rect: rect(0, 0, 2, 8),
            },
            Item::Border {
                rect: rect(0, 0, 8, 8),
                sides: [side(1, RED); 4],
            },
            Item::PopClip,
        ]);
        let c = rasterize(&l, 8, 8).unwrap();
        assert_eq!(c.pixel(1, 0), Some([255, 0, 0, 255]));
        assert_eq!(c.pixel(2, 0), Some(WHITE_PX));
        assert_eq!(c.pixel(7, 0), Some(WHITE_PX));
        assert_eq!(c.pixel(0, 4), Some([255, 0, 0, 255]));
    }

    fn busy_list(n: usize) -> DisplayList {
        let mut l = DisplayList::new();
        let mut s = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        for i in 0..n {
            let r = next();
            let rc = Rect {
                x: au((r % 76_800) as i32),
                y: au(((r >> 16) % 48_000) as i32),
                width: au(((r >> 32) % 12_000) as i32),
                height: au(((r >> 40) % 6_000) as i32),
            };
            let color = Color {
                r: (r >> 8) as u8,
                g: (r >> 24) as u8,
                b: (r >> 48) as u8,
                a: if i % 3 == 0 { 128 } else { 255 },
            };
            l.push(match i % 4 {
                0 => Item::TextRun { rect: rc, color },
                1 => Item::Border {
                    rect: rc,
                    sides: [BorderSide {
                        width: au(100),
                        style: BorderStyle::Solid,
                        color,
                    }; 4],
                },
                _ => Item::FillRect { rect: rc, color },
            });
        }
        l
    }

    #[test]
    fn deterministic_and_fast_enough() {
        let l = busy_list(2000);
        let a = rasterize(&l, 1280, 800).unwrap();
        let b = rasterize(&l, 1280, 800).unwrap();
        assert_eq!(a, b);
        // And the PNG of it is byte-identical and decodes to the same pixels.
        let p1 = a.to_png().unwrap();
        assert_eq!(p1, b.to_png().unwrap());
        let img = png::decode(&p1).unwrap();
        assert_eq!(img.rgba, a.pixels);
    }

    #[test]
    fn an_opacity_group_blends_once_whatever_it_holds() {
        // Two overlapping opaque squares at half: the overlap is not darker.
        let l = list(&[
            Item::PushOpacity { alpha: 128 },
            fill(0, 0, 3, 3, Color::BLACK),
            fill(1, 1, 3, 3, RED),
            Item::PopOpacity,
        ]);
        let cv = rasterize(&l, 5, 5).unwrap();
        assert_eq!(cv.pixel(0, 0), Some([127, 127, 127, 255]));
        assert_eq!(cv.pixel(1, 1), cv.pixel(3, 3));
        assert_eq!(cv.pixel(1, 1), Some([255, 127, 127, 255]));
        assert_eq!(cv.pixel(4, 4), Some([255; 4]));
        // Nested groups multiply.
        let half = Item::PushOpacity { alpha: 128 };
        let l = list(&[
            half,
            half,
            fill(0, 0, 2, 2, Color::BLACK),
            Item::PopOpacity,
            Item::PopOpacity,
        ]);
        let cv = rasterize(&l, 2, 2).unwrap();
        assert!(cv.pixel(0, 0).unwrap()[0].abs_diff(191) <= 1);
    }

    #[test]
    fn an_empty_or_offscreen_group_is_harmless() {
        let l = list(&[
            Item::PushOpacity { alpha: 1 },
            Item::PopOpacity,
            Item::PushOpacity { alpha: 1 },
            fill(-90, -90, 3, 3, RED),
            Item::PopOpacity,
            fill(0, 0, 1, 1, RED),
        ]);
        let cv = rasterize(&l, 2, 1).unwrap();
        assert_eq!(cv.pixel(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(cv.pixel(1, 0), Some([255; 4]));
    }

    #[test]
    fn a_shadow_stays_outside_its_box_and_an_inset_one_inside() {
        let at = |x: i32, y: i32, w: i32, h: i32| RoundedRect {
            rect: Rect {
                x: px(x),
                y: px(y),
                width: px(w),
                height: px(h),
            },
            corners: [crate::display_list::Corner::SQUARE_CORNER; 4],
        };
        let shadow = |inset| Item::Shadow {
            shape: at(4, 4, 4, 4),
            edge: at(2, 2, 4, 4),
            blur: px(0),
            color: Color::BLACK,
            inset,
        };
        let black = |inset| {
            let cv = rasterize(&list(&[shadow(inset)]), 10, 10).unwrap();
            let mut v = Vec::new();
            for y in 0..10 {
                for x in 0..10 {
                    if cv.pixel(x, y) == Some([0, 0, 0, 255]) {
                        v.push((x, y));
                    }
                }
            }
            v
        };
        let outer = black(false);
        assert_eq!(outer.len(), 16 - 4, "the shape less the box over it");
        assert!(outer.contains(&(7, 7)) && !outer.contains(&(5, 5)));
        let inner = black(true);
        assert_eq!(inner.len(), 16 - 4, "the box less the shape over it");
        assert!(inner.contains(&(2, 2)) && !inner.contains(&(5, 5)));
    }
}
