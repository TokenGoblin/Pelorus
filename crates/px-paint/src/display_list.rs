//! The display list: what to draw, in paint order, with no layout left in it.
//!
//! Layout produces boxes; the rasterizer (software, deterministic, and the
//! `--disable-gpu` fallback) and later the GPU process both consume *this*. Keeping
//! a flat, ordered, `Copy`-able list between them is the whole design: either
//! backend can be killed, replaced or fuzzed without the other noticing, and a
//! display list can be hashed, which is what makes pixel baselines meaningful.
//!
//! Coordinates are [`Au`], in page space with the origin at the top-left of the
//! document. Rounding to device pixels is the rasterizer's job and happens once.
//!
//! Text is [`Item::GlyphRun`] (Phase 9 unit 4): a font, a size, a colour and a
//! window `start..start + len` into the list's glyph arena
//! ([`DisplayList::glyphs`]). The arena holds the variable-length data so that
//! [`Item`] stays `Copy`. [`Item::TextRun`], a placeholder rectangle, remains
//! until the builder emits glyph runs. A page whose text paints as blocks is
//! honest about where the engine is; a page whose text is silently missing is
//! not.

use px_layout::geom::Au;
use px_layout::turn::Turn;

/// A rectangle in page space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: Au,
    pub y: Au,
    pub width: Au,
    pub height: Au,
}

/// Non-premultiplied sRGB with 8-bit alpha.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const TRANSPARENT: Color = Color {
        r: 0,
        g: 0,
        b: 0,
        a: 0,
    };
    pub const WHITE: Color = Color {
        r: 255,
        g: 255,
        b: 255,
        a: 255,
    };
    pub const BLACK: Color = Color {
        r: 0,
        g: 0,
        b: 0,
        a: 255,
    };
}

/// Border line style (CSS Backgrounds 3 section 3.2); `hidden` is `None` here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BorderStyle {
    None,
    Solid,
    Double,
    Dotted,
    Dashed,
    Groove,
    Ridge,
    Inset,
    Outset,
}

/// One border side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BorderSide {
    pub width: Au,
    pub style: BorderStyle,
    pub color: Color,
}

/// The shape of one corner: `superellipse(K)` of CSS Borders 4 (`corner-shape`),
/// carried as an integer so that no float reaches the rasterizer.
///
/// The curve is `u^n + v^n = 1` with `n = 2^K`, where `u` and `v` run from 0 at
/// the corner box's inner edges to 1 at its outer edges. `n16` is `n` in 1/16
/// (so `round`, `K = 1`, `n = 2`, is 32; `squircle`, `K = 2`, `n = 4`, is 64;
/// `bevel`, `K = 0`, `n = 1`, is 16). [`CornerShape::INFINITE`] stands for
/// `K = infinity` (`square`) or `-infinity` (`notch`) and every `n` the
/// rasterizer cannot tell from it. `Concave` is `K < 0`: the same curve mirrored,
/// bulging into the box (`scoop` is `K = -1`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CornerShape {
    /// `K >= 0`.
    Convex(u16),
    /// `K < 0`, with `n = 2^-K`.
    Concave(u16),
}

impl CornerShape {
    /// `n16` standing for an infinite exponent.
    pub const INFINITE: u16 = u16::MAX;
    /// `round`, the initial value of `corner-shape`.
    pub const ROUND: CornerShape = CornerShape::Convex(32);
    /// `squircle`.
    pub const SQUIRCLE: CornerShape = CornerShape::Convex(64);
    /// `bevel`.
    pub const BEVEL: CornerShape = CornerShape::Convex(16);
    /// `scoop`.
    pub const SCOOP: CornerShape = CornerShape::Concave(32);
    /// `square`: the corner is not cut at all.
    pub const SQUARE: CornerShape = CornerShape::Convex(Self::INFINITE);
    /// `notch`: the whole corner box is cut away.
    pub const NOTCH: CornerShape = CornerShape::Concave(Self::INFINITE);

    /// Is this corner a plain right angle whatever its radii?
    pub fn is_square(self) -> bool {
        self == Self::SQUARE
    }
}

/// One corner of a [`RoundedRect`]: an elliptical radius and a shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Corner {
    /// Horizontal radius.
    pub rx: Au,
    /// Vertical radius.
    pub ry: Au,
    pub shape: CornerShape,
}

impl Corner {
    pub const SQUARE_CORNER: Corner = Corner {
        rx: Au(0),
        ry: Au(0),
        shape: CornerShape::ROUND,
    };

    /// Does this corner cut anything?
    pub fn is_rounded(&self) -> bool {
        self.rx.0 > 0 && self.ry.0 > 0 && !self.shape.is_square()
    }
}

/// A rectangle with four independently shaped corners, in the order top-left,
/// top-right, bottom-right, bottom-left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoundedRect {
    pub rect: Rect,
    pub corners: [Corner; 4],
}

impl RoundedRect {
    /// `rect` with `corners`, radii made non-negative and scaled down so that
    /// they do not overlap (see [`RoundedRect::clamped`]).
    pub fn new(rect: Rect, corners: [Corner; 4]) -> RoundedRect {
        RoundedRect { rect, corners }.clamped()
    }

    /// Does any corner cut anything? A list item whose shape is not rounded is
    /// better emitted as its plain rectangle form.
    pub fn is_rounded(&self) -> bool {
        self.corners.iter().any(Corner::is_rounded)
    }

    /// CSS Backgrounds 3 section 5.5 (overlapping curves): negative radii become
    /// zero; then, with `f = min(L_i / S_i)` over the four sides (`L` the side's
    /// length, `S` the sum of the two radii along it), if `f < 1` every radius is
    /// multiplied by `f`. Integer arithmetic, each radius `r` becoming
    /// `floor(r * L / S)` for the binding side, so the sums never exceed the
    /// sides. Idempotent.
    #[must_use]
    pub fn clamped(self) -> RoundedRect {
        let mut c = self.corners;
        for k in &mut c {
            k.rx = Au(k.rx.0.max(0));
            k.ry = Au(k.ry.0.max(0));
        }
        let w = i64::from(self.rect.width.0.max(0));
        let h = i64::from(self.rect.height.0.max(0));
        let sums = [
            (w, i64::from(c[0].rx.0) + i64::from(c[1].rx.0)),
            (w, i64::from(c[3].rx.0) + i64::from(c[2].rx.0)),
            (h, i64::from(c[0].ry.0) + i64::from(c[3].ry.0)),
            (h, i64::from(c[1].ry.0) + i64::from(c[2].ry.0)),
        ];
        // The binding side: the smallest L / S, compared by cross-multiplication.
        let mut best: Option<(i64, i64)> = None;
        for (l, s) in sums {
            if s > l && best.is_none_or(|(bl, bs)| l * bs < bl * s) {
                best = Some((l, s));
            }
        }
        if let Some((l, s)) = best {
            for k in &mut c {
                k.rx = Au(scale(k.rx.0, l, s));
                k.ry = Au(scale(k.ry.0, l, s));
            }
        }
        RoundedRect {
            rect: self.rect,
            corners: c,
        }
    }

    /// The same shape shrunk by border widths `[top, right, bottom, left]`: the
    /// padding edge, with each radius reduced by the width of the adjacent
    /// sides (never below zero), as CSS Backgrounds 3 section 5.2 does for the
    /// inner border edge.
    #[must_use]
    pub fn inset(self, widths: [Au; 4]) -> RoundedRect {
        let [t, r, b, l] = widths.map(|w| w.0.max(0));
        let sub = |v: Au, d: i32| Au(v.0.saturating_sub(d).max(0));
        let mut c = self.corners;
        c[0].rx = sub(c[0].rx, l);
        c[0].ry = sub(c[0].ry, t);
        c[1].rx = sub(c[1].rx, r);
        c[1].ry = sub(c[1].ry, t);
        c[2].rx = sub(c[2].rx, r);
        c[2].ry = sub(c[2].ry, b);
        c[3].rx = sub(c[3].rx, l);
        c[3].ry = sub(c[3].ry, b);
        RoundedRect {
            rect: Rect {
                x: Au(self.rect.x.0.saturating_add(l)),
                y: Au(self.rect.y.0.saturating_add(t)),
                width: Au((self.rect.width.0 - l - r).max(0)),
                height: Au((self.rect.height.0 - t - b).max(0)),
            },
            corners: c,
        }
    }

    /// The same shape grown by `d` on every side, or shrunk for a negative `d`
    /// (`box-shadow` spread, `outline-offset`). A square corner stays square; a
    /// rounded one's radii change by `d`, never below zero, and by less if they are smaller
    /// than `d`, so that a little round corner grows into a little round corner (CSS
    /// Backgrounds 3, section 6.1.1).
    #[must_use]
    pub fn outset(self, d: Au) -> RoundedRect {
        let grow = |v: Au| {
            let by = if v.0 >= 0 && v.0 < d.0 {
                let (all, less) = (i128::from(d.0), i128::from(d.0 - v.0));
                i32::try_from(all - less * less * less / (all * all)).unwrap_or(d.0)
            } else {
                d.0
            };
            Au(v.0.saturating_add(by).max(0))
        };
        let twice = d.0.saturating_mul(2);
        let side = |v: Au| Au(v.0.saturating_add(twice).max(0));
        RoundedRect {
            rect: Rect {
                x: Au(self.rect.x.0.saturating_sub(d.0)),
                y: Au(self.rect.y.0.saturating_sub(d.0)),
                width: side(self.rect.width),
                height: side(self.rect.height),
            },
            corners: self.corners.map(|c| {
                if c.is_rounded() {
                    Corner {
                        rx: grow(c.rx),
                        ry: grow(c.ry),
                        ..c
                    }
                } else {
                    c
                }
            }),
        }
        .clamped()
    }
}

/// `floor(v * l / s)` for `0 <= v <= s`, `s > 0`; never above `v`.
fn scale(v: i32, l: i64, s: i64) -> i32 {
    i32::try_from((i64::from(v) * l.max(0)) / s.max(1)).unwrap_or(0)
}

/// A font as the display list names it. The number is meaningful only between
/// the producer of a list and whoever supplies glyph outlines for it (the
/// [`crate::raster::GlyphSource`]); `px-paint` does not know what a font is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FontId(pub u32);

/// One glyph of a run: which glyph, and where its origin (the pen position on
/// the baseline) sits in page space, in [`Au`]. Positions are absolute, not
/// relative to the run, so a run needs no rectangle and a glyph can be drawn
/// without knowing its neighbours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PositionedGlyph {
    /// The font's glyph index.
    pub glyph_id: u32,
    /// Origin x, page space.
    pub x: Au,
    /// Origin y (baseline), page space.
    pub y: Au,
}

/// Most glyphs in one list's arena. 262,144 glyphs at 12 bytes is 3 MiB: far
/// more than a page of text needs, small enough that a hostile list cannot buy
/// unbounded memory.
pub const MAX_GLYPHS: usize = 1 << 18;

/// Most glyphs one run may name. A single line of text is nowhere near this;
/// the cap bounds the work one item can ask for.
pub const MAX_GLYPHS_PER_RUN: u32 = 1 << 16;

/// Why a list is not well formed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListError {
    /// The glyph arena is longer than [`MAX_GLYPHS`].
    TooManyGlyphs,
    /// A glyph run is longer than [`MAX_GLYPHS_PER_RUN`].
    RunTooLong,
    /// A glyph run's `start + len` lies beyond the arena.
    RunOutOfBounds,
    /// More than [`MAX_IMAGES`] images, or one whose bytes do not match its size.
    BadImage,
    /// An [`Item::Image`] names an image the list does not have.
    ImageOutOfBounds,
    /// Too many gradients, or an [`Item::Gradient`] naming one the list does not
    /// have.
    BadGradient,
    /// Too many effects, an item naming one the list does not have, or one with a mask that
    /// has effects itself.
    BadEffect,
}

impl std::fmt::Display for ListError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ListError::TooManyGlyphs => "glyph arena too large",
            ListError::RunTooLong => "glyph run too long",
            ListError::RunOutOfBounds => "glyph run outside the arena",
            ListError::BadImage => "malformed or too many images",
            ListError::ImageOutOfBounds => "image index outside the table",
            ListError::BadGradient => "gradient index outside the table, or too many",
            ListError::BadEffect => "effect outside the table, or too many",
        })
    }
}

impl std::error::Error for ListError {}

/// A decoded raster image: non-premultiplied sRGB RGBA, row-major, `width *
/// height * 4` bytes. Lives in [`DisplayList::images`] behind an `Arc`, so cloning
/// a list (the shell clones one per frame) never copies pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageData {
    pub width: u32,
    pub height: u32,
    /// The size it has in a page, which is more where there were too many pixels to keep.
    pub natural: (u32, u32),
    pub rgba: Vec<u8>,
}

impl ImageData {
    /// Whether `rgba` is exactly `width * height * 4` bytes and neither side is 0.
    #[must_use]
    pub fn is_well_formed(&self) -> bool {
        u64::from(self.width) * u64::from(self.height) * 4 == self.rgba.len() as u64
            && self.width > 0
            && self.height > 0
    }
}

/// How an image is resampled to its destination. Both are integer-only and
/// deterministic; see [`crate::image`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageFilter {
    /// The source pixel under the destination pixel's centre.
    Nearest,
    /// Bilinear when magnifying, a box filter when minifying, per axis.
    Smooth,
}

/// One colour stop of a [`GradientFill`]: `at` is in
/// [`crate::gradient::UNIT`]ths of the gradient line (or of a turn).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GradientStop {
    pub at: i32,
    pub color: Color,
}

/// Where the gradient line runs, in Au from the corner of the tile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GradientGeometry {
    Linear {
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
    },
    /// Radii are at least 1.
    Radial {
        cx: i32,
        cy: i32,
        rx: i32,
        ry: i32,
    },
    /// `from` is the start angle in [`crate::gradient::UNIT`]ths of a turn,
    /// clockwise from the top.
    Conic {
        cx: i32,
        cy: i32,
        from: i32,
    },
}

/// A gradient sized for one tile: geometry and stops in position order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GradientFill {
    pub geometry: GradientGeometry,
    pub stops: Vec<GradientStop>,
    pub repeating: bool,
}

/// Most distinct gradient fills one list may carry.
pub const MAX_GRADIENTS: usize = 4096;

/// Most distinct images one list may carry.
pub const MAX_IMAGES: usize = 4096;

/// One paint operation. `Copy`, so a list never owns another list and dropping or
/// walking one cannot recurse over nesting depth.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    /// Fill a rectangle (a background).
    FillRect {
        rect: Rect,
        color: Color,
    },
    /// A border around `rect`, sides in CSS order: top, right, bottom, left.
    Border {
        rect: Rect,
        sides: [BorderSide; 4],
    },
    /// Placeholder for a run of text until Phase 9: a solid block in the text colour.
    TextRun {
        rect: Rect,
        color: Color,
    },
    /// Draw `len` glyphs of `font` at `size`, taken from the list's glyph arena
    /// starting at `start`, in `color`. `size` is the em size in [`Au`].
    GlyphRun {
        font: FontId,
        size: Au,
        color: Color,
        start: u32,
        len: u32,
    },
    /// Restrict everything until the matching [`Item::PopClip`] to `rect`.
    PushClip {
        rect: Rect,
    },
    PopClip,
    /// Fill a rounded rectangle (a background with `border-radius`): anti-aliased
    /// coverage on an integer grid, see [`crate::raster`].
    FillRoundedRect {
        shape: RoundedRect,
        color: Color,
    },
    /// A border around a rounded `shape`: the ring between the shape and the
    /// shape inset by the side widths. Sides in CSS order.
    RoundedBorder {
        shape: RoundedRect,
        sides: [BorderSide; 4],
    },
    /// As [`Item::PushClip`], but the clip is a rounded rectangle. Closed by the
    /// same [`Item::PopClip`].
    PushRoundedClip {
        shape: RoundedRect,
    },
    /// Draw image number `image` of [`DisplayList::images`] stretched over
    /// `rect` (snapped like any box), resampled with `filter`, composited
    /// source-over through the current clip, rounded clips included. A tile of a
    /// repeating background is one item. The caller clips what must not show
    /// (`object-fit: cover`, a background's painting area) with a clip.
    Image {
        rect: Rect,
        image: u32,
        filter: ImageFilter,
    },
    /// Fill `rect` with gradient number `gradient` of [`DisplayList::gradients`],
    /// whose geometry is relative to `rect`'s corner.
    Gradient {
        rect: Rect,
        gradient: u32,
    },
    /// A `box-shadow`. `shape` casts it (already offset and spread) and `edge` is
    /// the box's own edge: an outer shadow is drawn only outside `edge`, an
    /// inset one only inside it, where `shape` does *not* cover. `blur` is the
    /// CSS blur radius.
    Shadow {
        shape: RoundedRect,
        edge: RoundedRect,
        blur: Au,
        color: Color,
        inset: bool,
    },
    /// Everything until the matching [`Item::PopOpacity`] is one group, composited
    /// with this alpha (`opacity`).
    PushOpacity {
        alpha: u8,
    },
    PopOpacity,
    /// Everything until the matching [`Item::PopTurn`] is drawn where this puts it
    /// (`transform`), clips in it included, and what is outside of it is not.
    PushTurn {
        turn: Turn,
    },
    PopTurn,
    /// Everything until the matching [`Item::PopEffect`] is drawn by itself, and then what
    /// effect number `effect` of [`DisplayList::effects`] says is done to it. Places in the
    /// effect are from `at`.
    PushEffect {
        effect: u32,
        at: (Au, Au),
    },
    PopEffect,
    /// The filters of effect number `effect` are for what is drawn already where `shape` is
    /// (`backdrop-filter`).
    Behind {
        shape: RoundedRect,
        effect: u32,
    },
}

/// Items in paint order, back to front.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DisplayList {
    pub items: Vec<Item>,
    /// The glyphs [`Item::GlyphRun`] windows into. At most [`MAX_GLYPHS`].
    pub glyphs: Vec<PositionedGlyph>,
    /// The images [`Item::Image`] names, by index. At most [`MAX_IMAGES`].
    pub images: Vec<std::sync::Arc<ImageData>>,
    /// The gradients [`Item::Gradient`] names, by index. At most
    /// [`MAX_GRADIENTS`]. Behind `Arc` for the same reason as the images.
    pub gradients: Vec<std::sync::Arc<GradientFill>>,
    /// The effects [`Item::PushEffect`] and [`Item::Behind`] name, by index. At most
    /// [`crate::effects::MAX_EFFECTS`].
    pub effects: Vec<std::sync::Arc<crate::effects::Effect>>,
}

impl DisplayList {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, item: Item) {
        self.items.push(item);
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Append a glyph run: the glyphs go into the arena and an
    /// [`Item::GlyphRun`] naming them into the list. Returns `false`, changing
    /// nothing, if either bound would be exceeded.
    pub fn push_glyph_run(
        &mut self,
        font: FontId,
        size: Au,
        color: Color,
        glyphs: &[PositionedGlyph],
    ) -> bool {
        let Ok(len) = u32::try_from(glyphs.len()) else {
            return false;
        };
        let start = self.glyphs.len();
        let Ok(start32) = u32::try_from(start) else {
            return false;
        };
        if len > MAX_GLYPHS_PER_RUN || start + glyphs.len() > MAX_GLYPHS {
            return false;
        }
        self.glyphs.extend_from_slice(glyphs);
        self.items.push(Item::GlyphRun {
            font,
            size,
            color,
            start: start32,
            len,
        });
        true
    }

    /// Add an image to the list's table (the same `Arc` twice is one entry) and
    /// return its index, or `None` when the table is full.
    pub fn add_image(&mut self, image: &std::sync::Arc<ImageData>) -> Option<u32> {
        if let Some(i) = self
            .images
            .iter()
            .position(|have| std::sync::Arc::ptr_eq(have, image))
        {
            return u32::try_from(i).ok();
        }
        if self.images.len() >= MAX_IMAGES {
            return None;
        }
        self.images.push(image.clone());
        u32::try_from(self.images.len() - 1).ok()
    }

    /// Add a gradient to the list's table (an equal one already last in it is
    /// reused) and return its index, or `None` when the table is full.
    pub fn add_gradient(&mut self, fill: GradientFill) -> Option<u32> {
        if self.gradients.last().is_none_or(|g| **g != fill) {
            if self.gradients.len() >= MAX_GRADIENTS {
                return None;
            }
            self.gradients.push(std::sync::Arc::new(fill));
        }
        u32::try_from(self.gradients.len() - 1).ok()
    }

    /// Add an effect to the list's table and return its index, or `None` when the table is
    /// full.
    pub fn add_effect(&mut self, effect: crate::effects::Effect) -> Option<u32> {
        if self.effects.len() >= crate::effects::MAX_EFFECTS {
            return None;
        }
        self.effects.push(std::sync::Arc::new(effect));
        u32::try_from(self.effects.len() - 1).ok()
    }

    /// The glyphs of a run, or `None` if the window is outside the arena.
    pub fn run_glyphs(&self, start: u32, len: u32) -> Option<&[PositionedGlyph]> {
        let start = usize::try_from(start).ok()?;
        let end = start.checked_add(usize::try_from(len).ok()?)?;
        self.glyphs.get(start..end)
    }

    /// The glyph arena and every run in it are within bounds. A rasterizer may
    /// assume this holds after it returns `Ok`.
    pub fn validate(&self) -> Result<(), ListError> {
        if self.glyphs.len() > MAX_GLYPHS {
            return Err(ListError::TooManyGlyphs);
        }
        if self.images.len() > MAX_IMAGES || self.images.iter().any(|i| !i.is_well_formed()) {
            return Err(ListError::BadImage);
        }
        if self.gradients.len() > MAX_GRADIENTS {
            return Err(ListError::BadGradient);
        }
        if self.effects.len() > crate::effects::MAX_EFFECTS {
            return Err(ListError::BadEffect);
        }
        for mask in self.effects.iter().flat_map(|e| &e.mask) {
            // One level: a list does not own one that owns another.
            if !mask.picture.effects.is_empty() {
                return Err(ListError::BadEffect);
            }
            mask.picture.validate()?;
        }
        for item in &self.items {
            match item {
                Item::PushEffect { effect, .. } | Item::Behind { effect, .. }
                    if (*effect as usize) >= self.effects.len() =>
                {
                    return Err(ListError::BadEffect);
                }
                Item::Gradient { gradient, .. } if (*gradient as usize) >= self.gradients.len() => {
                    return Err(ListError::BadGradient);
                }
                Item::GlyphRun { start, len, .. } => {
                    if *len > MAX_GLYPHS_PER_RUN {
                        return Err(ListError::RunTooLong);
                    }
                    if self.run_glyphs(*start, *len).is_none() {
                        return Err(ListError::RunOutOfBounds);
                    }
                }
                Item::Image { image, .. } if (*image as usize) >= self.images.len() => {
                    return Err(ListError::ImageOutOfBounds);
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Clips, opacity groups and turns are balanced and properly nested: every push has
    /// its own kind of pop, and none is popped before it is pushed. A rasterizer
    /// may assume this holds.
    pub fn clips_balanced(&self) -> bool {
        // 0 for a clip, 1 for an opacity group, 2 for a turn, 3 for an effect.
        let mut open = Vec::new();
        for item in &self.items {
            match item {
                Item::PushClip { .. } | Item::PushRoundedClip { .. } => open.push(0),
                Item::PushOpacity { .. } => open.push(1),
                Item::PushTurn { .. } => open.push(2),
                Item::PushEffect { .. } => open.push(3),
                Item::PopClip if open.pop() != Some(0) => return false,
                Item::PopOpacity if open.pop() != Some(1) => return false,
                Item::PopTurn if open.pop() != Some(2) => return false,
                Item::PopEffect if open.pop() != Some(3) => return false,
                _ => {}
            }
        }
        open.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r() -> Rect {
        Rect {
            x: px_layout::geom::px(0),
            y: px_layout::geom::px(0),
            width: px_layout::geom::px(1),
            height: px_layout::geom::px(1),
        }
    }

    #[test]
    fn items_are_copy() {
        fn copy<T: Copy>() {}
        copy::<Item>();
    }

    fn g(id: u32) -> PositionedGlyph {
        PositionedGlyph {
            glyph_id: id,
            x: px_layout::geom::px(id as i32),
            y: px_layout::geom::px(7),
        }
    }

    fn run(start: u32, len: u32) -> Item {
        Item::GlyphRun {
            font: FontId(1),
            size: px_layout::geom::px(16),
            color: Color::BLACK,
            start,
            len,
        }
    }

    #[test]
    fn push_glyph_run_fills_the_arena_and_names_the_window() {
        let mut l = DisplayList::new();
        assert!(l.push_glyph_run(
            FontId(1),
            px_layout::geom::px(16),
            Color::BLACK,
            &[g(1), g(2)]
        ));
        assert!(l.push_glyph_run(FontId(2), px_layout::geom::px(10), Color::WHITE, &[g(3)]));
        assert_eq!(l.glyphs.len(), 3);
        // The second run starts where the first ended.
        assert!(matches!(
            l.items[1],
            Item::GlyphRun {
                start: 2,
                len: 1,
                font: FontId(2),
                ..
            }
        ));
        assert_eq!(l.run_glyphs(1, 2), Some(&[g(2), g(3)][..]));
        assert_eq!(l.validate(), Ok(()));
    }

    #[test]
    fn a_run_beyond_the_arena_is_rejected() {
        let mut l = DisplayList::new();
        l.glyphs.push(g(1));
        l.push(run(0, 1));
        assert_eq!(l.validate(), Ok(()));
        for (s, n) in [(0, 2), (1, 1), (2, 0), (u32::MAX, 1), (1, u32::MAX)] {
            let mut bad = l.clone();
            bad.items = vec![run(s, n)];
            assert!(bad.validate().is_err(), "{s}+{n}");
        }
        // An empty run at the very end is in bounds.
        let mut ok = l.clone();
        ok.items = vec![run(1, 0)];
        assert_eq!(ok.validate(), Ok(()));
        assert_eq!(l.run_glyphs(u32::MAX, u32::MAX), None);
    }

    #[test]
    fn the_caps_hold() {
        let mut l = DisplayList::new();
        l.glyphs = vec![g(0); MAX_GLYPHS + 1];
        assert_eq!(l.validate(), Err(ListError::TooManyGlyphs));

        let mut l = DisplayList::new();
        l.glyphs = vec![g(0); MAX_GLYPHS];
        l.push(run(0, MAX_GLYPHS_PER_RUN + 1));
        assert_eq!(l.validate(), Err(ListError::RunTooLong));
        l.items = vec![run(0, MAX_GLYPHS_PER_RUN)];
        assert_eq!(l.validate(), Ok(()));

        // push_glyph_run refuses what validate would, and changes nothing.
        let mut l = DisplayList::new();
        l.glyphs = vec![g(0); MAX_GLYPHS - 1];
        let before = l.clone();
        assert!(!l.push_glyph_run(
            FontId(0),
            px_layout::geom::px(1),
            Color::BLACK,
            &[g(1), g(2)]
        ));
        assert_eq!(l, before);
        let too_long = vec![g(0); MAX_GLYPHS_PER_RUN as usize + 1];
        let mut l = DisplayList::new();
        assert!(!l.push_glyph_run(FontId(0), px_layout::geom::px(1), Color::BLACK, &too_long));
        assert!(l.is_empty() && l.glyphs.is_empty());
    }

    #[test]
    fn glyph_runs_do_not_disturb_clip_balance() {
        let mut l = DisplayList::new();
        l.push(Item::PushClip { rect: r() });
        l.push(run(0, 0));
        l.push(Item::PopClip);
        assert!(l.clips_balanced());
    }

    #[test]
    fn balanced_clips_are_recognised() {
        let mut l = DisplayList::new();
        assert!(l.clips_balanced());
        l.push(Item::PushClip { rect: r() });
        l.push(Item::FillRect {
            rect: r(),
            color: Color::BLACK,
        });
        l.push(Item::PopClip);
        assert!(l.clips_balanced());
    }

    #[test]
    fn clips_and_opacity_groups_must_nest() {
        let list = |items: Vec<Item>| DisplayList {
            items,
            ..DisplayList::default()
        };
        let clip = Item::PushClip { rect: r() };
        let group = Item::PushOpacity { alpha: 9 };
        let (pc, po) = (Item::PopClip, Item::PopOpacity);
        assert!(list(vec![group, clip, pc, po]).clips_balanced());
        assert!(!list(vec![group, clip, po, pc]).clips_balanced());
        assert!(!list(vec![group, pc]).clips_balanced());
        assert!(!list(vec![clip, po]).clips_balanced());
        assert!(!list(vec![group]).clips_balanced());
        assert!(!list(vec![po]).clips_balanced());
    }

    #[test]
    fn unbalanced_clips_are_rejected() {
        let mut l = DisplayList::new();
        l.push(Item::PopClip);
        assert!(!l.clips_balanced());
        let mut l = DisplayList::new();
        l.push(Item::PushClip { rect: r() });
        assert!(!l.clips_balanced());
    }
}
