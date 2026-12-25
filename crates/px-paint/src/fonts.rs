//! Glyph outlines of the faces that layout shapes with.

use px_layout::text::font_of;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::FontId;
use crate::coloured::{Sprite, sprite};
use crate::glyph::{PathCmd, Pt, Scale};
use crate::raster::GlyphSource;

/// Most bytes of glyphs with colours of their own that are kept from one picture of a page
/// to the next. Making one again takes much longer than drawing it.
const KEPT_BYTES: usize = 16 << 20;

/// Which font, glyph and size, and the colour of the text.
type Key = (u32, u32, u32, [u8; 3]);

#[derive(Default)]
struct Kept {
    sprites: HashMap<Key, Option<Arc<Sprite>>>,
    bytes: usize,
}

fn kept() -> &'static Mutex<Kept> {
    static K: OnceLock<Mutex<Kept>> = OnceLock::new();
    K.get_or_init(Mutex::default)
}

/// Glyph outlines from the registry layout shaped with. Layout's `FontId`
/// numbers are the display list's.
pub struct LayoutFonts;

impl GlyphSource for LayoutFonts {
    fn units_per_em(&self, font: FontId) -> Option<u32> {
        font_of(px_text::FontId(font.0)).map(|f| u32::from(f.units_per_em()))
    }

    fn outline(&self, font: FontId, glyph: u32) -> Option<Vec<PathCmd>> {
        let f = font_of(px_text::FontId(font.0))?;
        let o = f.outline(u16::try_from(glyph).ok()?).ok()?;
        let p = |p: px_text::Pt| Pt { x: p.x, y: p.y };
        Some(
            o.commands
                .iter()
                .map(|c| match *c {
                    px_text::PathCmd::MoveTo(a) => PathCmd::MoveTo(p(a)),
                    px_text::PathCmd::LineTo(a) => PathCmd::LineTo(p(a)),
                    px_text::PathCmd::QuadTo(a, b) => PathCmd::QuadTo(p(a), p(b)),
                    px_text::PathCmd::Close => PathCmd::Close,
                })
                .collect(),
        )
    }

    fn sprite(&self, font: FontId, glyph: u32, size64: u32, text: [u8; 3]) -> Option<Arc<Sprite>> {
        let f = font_of(px_text::FontId(font.0)).filter(|f| f.has_colours())?;
        let key = (font.0, glyph, size64, text);
        let known = |k: &Kept| k.sprites.get(&key).cloned();
        if let Some(s) = kept().lock().ok().and_then(|k| known(&k)) {
            return s;
        }
        let scale = Scale {
            size64,
            units_per_em: u32::from(f.units_per_em()),
        };
        let own = f.coloured(u16::try_from(glyph).ok()?);
        let s = own.and_then(|c| sprite(&c, scale, text)).map(Arc::new);
        if let Ok(mut k) = kept().lock() {
            let cost = 64 + s.as_ref().map_or(0, |s| s.rgba.len());
            if k.bytes.saturating_add(cost) > KEPT_BYTES {
                *k = Kept::default();
            }
            k.bytes += cost;
            k.sprites.insert(key, s.clone());
        }
        s
    }

    fn is_lasting(&self) -> bool {
        true
    }

    fn advance(&self, font: FontId, glyph: u32) -> Option<u32> {
        let f = font_of(px_text::FontId(font.0))?;
        f.advance(u16::try_from(glyph).ok()?).map(u32::from)
    }

    fn characters(&self, font: FontId) -> Vec<(u32, char)> {
        let f = font_of(px_text::FontId(font.0));
        f.map(|f| f.characters()).unwrap_or_default()
    }
}
