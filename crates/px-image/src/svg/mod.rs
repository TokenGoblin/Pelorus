//! Static SVG rendering (ADR 049).
//!
//! An SVG used as an image is a picture, not a program: this module parses
//! the document, resolves its style, and draws it to RGBA8 at a given size.
//! It never runs script, never reads an event attribute, and never loads
//! anything: `<image>`, `<foreignObject>`, `<script>`, `<animate>` and
//! friends are not rendered; `href` and `url()` are followed only when they
//! name an element of the same document (`#id`; what a page puts into it from another one is
//! part of it by then, see [`Document::lend`]); stylesheet at-rules are
//! skipped, so `@import` fetches nothing. See [`xml`] for the parser's entity
//! rules and [`render`] for the work bounds.
//!
//! # Supported
//!
//! `svg` (nested too), `g`, `a`, `switch`, `defs`, `symbol`, `use`, `rect`,
//! `circle`, `ellipse`, `line`, `polyline`, `polygon`, `path` (every command,
//! arcs included); `fill`, `fill-opacity`, `fill-rule`, `stroke` and its
//! width, cap, join, miter limit, dash array and offset; `opacity` (as a
//! group); `transform`; `viewBox` with `preserveAspectRatio`; solid colours
//! (hex, `rgb()`, `hsl()`, names), `currentColor`; `linearGradient` and
//! `radialGradient` (units, transform, spread, `href` inheritance, focal
//! point); `clip-path`, `mask`, `pattern` and `image` ([`over`]); `marker` ([`marker`]);
//! `filter` ([`filter`]);
//! presentation attributes, `style=""` and a `<style>` element with simple
//! selectors; `display` and `visibility`; `text` and `tspan`, with letters of whoever has
//! fonts ([`text`]).
//!
//! # Not (yet)
//!
//! `textPath`, `foreignObject`, nested-`svg` overflow clipping,
//! animation, a picture that is somewhere else.
//! Those are skipped, not approximated.
//!
//! # Numbers
//!
//! No floating point. Lengths and matrices are Q16.16 in an `i64`
//! ([`fixed::Q`]) that saturates, angles are Q30 radians from a CORDIC, and
//! the rasterizer samples 16 scanlines per pixel with exact 1/256 pixel
//! spans. The same document gives the same pixels everywhere.

mod css;
mod doc;
mod filter;
mod fixed;
mod geom;
mod lend;
mod marker;
mod noise;
mod over;
mod own;
mod paint;
mod path;
mod raster;
mod render;
mod stroke;
mod style;
mod text;
mod values;
mod xml;

/// Paths, what is in them and along them, for whoever draws pixels of its own: see the
/// board of `px-paint`.
pub mod vector {
    pub use super::fixed::{Q, TWO_PI, atan2};
    pub use super::geom::{Mat, P, p};
    pub use super::paint::{Gradient, Kind, Spread, div255};
    pub use super::path::{Arc, Poly, Seg, flatten, parse_path};
    pub use super::raster::{Edges, fill};
    pub use super::stroke::{Cap, Join, StrokeStyle, dash, stroke};
    pub use super::values::parse_color;
}

pub use doc::{Builder, MAX_DEPTH, MAX_ELEMENTS};
pub use lend::MAX_LENT;
pub use text::{Lettering, Letters, MAX_LETTERS, Step, Written};

use crate::limits::Budget;
use crate::{DecodeError, Image, Limits};
use fixed::Q;
use render::{Renderer, ViewBox, view_box};
use values::parse_length;

/// Largest SVG source accepted, in bytes.
pub const MAX_SOURCE_BYTES: usize = 16 << 20;

/// The size used when a document gives none (the CSS default object size).
const DEFAULT_SIZE: (i64, i64) = (300, 150);

/// The same shape in numbers that can be multiplied.
fn simple((mut w, mut h): (i64, i64)) -> Option<(i64, i64)> {
    while w.max(h) > 1 << 24 {
        (w, h) = (w >> 1, h >> 1);
    }
    (w > 0 && h > 0).then_some((w, h))
}

/// What a drawing says of its size ([`Document::own_size`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OwnSize {
    /// In CSS pixels.
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// So wide for so high.
    pub shape: Option<(i64, i64)>,
}

/// A parsed SVG document, ready to render at any size.
#[derive(Debug)]
pub struct Document {
    doc: doc::Doc,
    rules: Vec<css::Rule>,
}

/// `<svg ...>` in the first bytes, after optional BOM, whitespace, comments,
/// an XML declaration or a doctype. A cheap check; [`Document::parse`] is the
/// real test.
pub fn looks_like_svg(data: &[u8]) -> bool {
    let d = data.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(data);
    let d = match d.iter().position(|b| !b.is_ascii_whitespace()) {
        Some(i) => d.get(i..).unwrap_or(&[]),
        None => return false,
    };
    if !d.starts_with(b"<") {
        return false;
    }
    let head = d.get(..d.len().min(4096)).unwrap_or(d);
    head.windows(4).any(|w| w == b"<svg")
}

impl Document {
    /// Parse SVG source bytes (UTF-8).
    pub fn parse(data: &[u8]) -> Result<Document, DecodeError> {
        if data.len() > MAX_SOURCE_BYTES {
            return Err(DecodeError::LimitExceeded("svg source"));
        }
        let data = data.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(data);
        if data.starts_with(&[0xFF, 0xFE]) || data.starts_with(&[0xFE, 0xFF]) {
            return Err(DecodeError::Unsupported("UTF-16 SVG"));
        }
        let text = String::from_utf8_lossy(data);
        Document::from_doc(xml::parse(&text)?)
    }

    /// Finish a document built by a [`Builder`] (the HTML DOM's inline SVG).
    pub fn from_builder(b: Builder) -> Result<Document, DecodeError> {
        Document::from_doc(b.finish()?)
    }

    fn from_doc(doc: doc::Doc) -> Result<Document, DecodeError> {
        let mut rules = Vec::new();
        for el in &doc.els {
            if el.name == "style" && matches!(el.attr("type"), None | Some("" | "text/css")) {
                css::parse_sheet(&el.text, &mut rules);
            }
        }
        Ok(Document { doc, rules })
    }

    fn root(&self) -> Option<&doc::El> {
        self.doc.get(0)
    }

    /// Whether the document has a `viewBox` but no absolute `width` or
    /// `height`: it has an aspect ratio and no size, so a replaced element
    /// showing it fills the width it is given (CSS Sizing 3 section 5.1)
    /// instead of taking [`Document::intrinsic_size`].
    pub fn is_ratio_only(&self) -> bool {
        let Some(root) = self.root() else {
            return false;
        };
        let abs = |n: &str| {
            root.attr(n)
                .and_then(parse_length)
                .is_some_and(|l| !l.pct && l.v.0 > 0)
        };
        !abs("width") && !abs("height") && view_box(root).is_some()
    }

    /// Whether it has no shape of its own: no `viewBox`, and not both a `width` and a `height`.
    /// Then one side of it says nothing of the other (CSS Images 3 section 4.1).
    pub fn is_shapeless(&self) -> bool {
        let Some(root) = self.root() else {
            return true;
        };
        let abs = |n: &str| {
            root.attr(n)
                .and_then(parse_length)
                .is_some_and(|l| !l.pct && l.v.0 > 0)
        };
        view_box(root).is_none() && !(abs("width") && abs("height"))
    }

    /// What it says of its size: the width and the height, and how those go together.
    pub fn own_size(&self) -> OwnSize {
        let Some(root) = self.root() else {
            return OwnSize::default();
        };
        let abs = |n: &str| {
            let own = root.attr(n).and_then(parse_length);
            own.filter(|l| !l.pct && l.v.0 >= 0).map(|l| l.v)
        };
        let (width, height) = (abs("width"), abs("height"));
        let from_box = view_box(root).map(|(_, _, w, h)| (w.0, h.0));
        let both = width.zip(height).map(|(w, h)| (w.0, h.0));
        let px = |q: Q| u32::try_from(q.round().clamp(0, 1 << 16)).unwrap_or(0);
        OwnSize {
            width: width.map(px),
            height: height.map(px),
            shape: both.or(from_box).and_then(simple),
        }
    }

    /// Whether anything is written in it, which looks another way with other fonts.
    pub fn has_words(&self) -> bool {
        self.doc.els.iter().any(|e| !e.words.is_empty())
    }

    /// The intrinsic size in CSS pixels: the root's `width` and `height` when
    /// absolute lengths, else derived from the `viewBox` ratio, else 300x150.
    pub fn intrinsic_size(&self) -> (u32, u32) {
        let (w, h) = self.intrinsic_q();
        let px = |q: Q| u32::try_from(q.round().clamp(1, 1 << 16)).unwrap_or(1);
        (px(w), px(h))
    }

    fn intrinsic_q(&self) -> (Q, Q) {
        let Some(root) = self.root() else {
            return (Q::int(DEFAULT_SIZE.0), Q::int(DEFAULT_SIZE.1));
        };
        let abs = |n: &str| {
            root.attr(n)
                .and_then(parse_length)
                .filter(|l| !l.pct && l.v.0 > 0)
                .map(|l| l.v)
        };
        let (w, h, vb) = (abs("width"), abs("height"), view_box(root));
        match (w, h, vb) {
            (Some(w), Some(h), _) => (w, h),
            (Some(w), None, Some((_, _, bw, bh))) => (w, w * bh / bw),
            (None, Some(h), Some((_, _, bw, bh))) => (h * bw / bh, h),
            (Some(w), None, None) => (w, Q::int(DEFAULT_SIZE.1)),
            (None, Some(h), None) => (Q::int(DEFAULT_SIZE.0), h),
            (None, None, Some((_, _, bw, bh))) => {
                // Only a ratio: fit inside the default object size.
                let (dw, dh) = (Q::int(DEFAULT_SIZE.0), Q::int(DEFAULT_SIZE.1));
                if dw * bh <= dh * bw {
                    (dw, dw * bh / bw)
                } else {
                    (dh * bw / bh, dh)
                }
            }
            (None, None, None) => (dw_q(), dh_q()),
        }
    }

    /// Render at `width` by `height` pixels. `current_color` is what
    /// `currentColor` means at the root.
    pub fn render(
        &self,
        width: u32,
        height: u32,
        current_color: [u8; 4],
        limits: &Limits,
    ) -> Result<Image, DecodeError> {
        self.render_written(width, height, current_color, limits, None)
    }

    /// The same, with its words, when somebody has letters for them.
    pub fn render_written(
        &self,
        width: u32,
        height: u32,
        current_color: [u8; 4],
        limits: &Limits,
        letters: Option<&dyn Letters>,
    ) -> Result<Image, DecodeError> {
        let own = self.intrinsic_q();
        self.render_in((width, height), own, current_color, limits, letters)
    }

    /// The same for one that is a part of a page, which is shown at `zoom` percent. Without
    /// a `viewBox` it is not made to fit: what it says is in pixels of the page, and a
    /// percentage is one of the room that it has (SVG 2 section 8.2).
    pub fn render_on_page(
        &self,
        width: u32,
        height: u32,
        zoom: u32,
        current_color: [u8; 4],
        limits: &Limits,
        letters: Option<&dyn Letters>,
    ) -> Result<Image, DecodeError> {
        let zoom = if zoom == 0 { 100 } else { zoom };
        let of = |v: u32| Q::int(i64::from(v)).scale(100, i64::from(zoom));
        let room = (of(width), of(height));
        self.render_in((width, height), room, current_color, limits, letters)
    }

    /// The third is what it is drawn in when it has no `viewBox`.
    fn render_in(
        &self,
        (width, height): (u32, u32),
        (iw, ih): (Q, Q),
        current_color: [u8; 4],
        limits: &Limits,
        letters: Option<&dyn Letters>,
    ) -> Result<Image, DecodeError> {
        let budget = Budget::new(limits);
        budget.check_dims(u64::from(width), u64::from(height))?;
        let view: ViewBox = self
            .root()
            .and_then(view_box)
            .unwrap_or((Q::ZERO, Q::ZERO, iw, ih));
        let (w, h) = (width as usize, height as usize);
        let mut r = Renderer::new(&self.doc, &self.rules, budget, w, h, letters);
        let layer = r.render(view, current_color)?;
        Ok(Image {
            width,
            height,
            rgba: layer.unpremultiplied(),
        })
    }
}

fn dw_q() -> Q {
    Q::int(DEFAULT_SIZE.0)
}
fn dh_q() -> Q {
    Q::int(DEFAULT_SIZE.1)
}

/// Parse and render at the intrinsic size, `currentColor` black.
pub fn decode(data: &[u8], limits: &Limits) -> Result<Image, DecodeError> {
    let doc = Document::parse(data)?;
    let (w, h) = doc.intrinsic_size();
    doc.render(w, h, [0, 0, 0, 255], limits)
}
