//! Letters for the words in an SVG picture, out of the fonts that text has (ADR 082).

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use px_image::svg::{Lettering, Letters, Step, Written};
use px_layout::fontset;
use px_layout::geom::Au;
use px_layout::text::{TextStyle, font_of};
use px_layout::words::{self, Glyph};
use px_text::glyf::{PathCmd, Pt};

/// The size that letters are set in, in pixels: large, so that nothing is lost to rounding.
const SIZE: i32 = 512;
/// One em, as the picture counts.
const EM: i64 = 1 << 16;
/// Kinds of letters that are kept.
const MOST: usize = 256;

/// Which fonts a picture may have.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fonts {
    /// It is a part of the page: all that the page has.
    #[default]
    Page,
    /// It is a picture that the page shows, which has no part in what the page loads.
    Own,
    /// And a page may look at what is drawn, which is not to tell which computer this is:
    /// only the bundled ones.
    Bundled,
}

/// Sets the words of pictures.
#[derive(Default)]
pub struct Writer {
    fonts: Fonts,
    styles: RefCell<HashMap<Lettering, Option<TextStyle>>>,
}

impl Writer {
    #[must_use]
    pub fn with(fonts: Fonts) -> Writer {
        Writer {
            fonts,
            ..Writer::default()
        }
    }

    fn style(&self, how: &Lettering) -> Option<TextStyle> {
        if let Some(had) = self.styles.borrow().get(how) {
            return *had;
        }
        let slant = if how.italic { "italic" } else { "normal" };
        let font = format!("{slant} {} {SIZE}px/1 {}", how.weight, how.family);
        let made = match self.fonts {
            Fonts::Page | Fonts::Own => words::style_among_all(&font),
            Fonts::Bundled => words::style_of(&font, "normal"),
        };
        let mut all = self.styles.borrow_mut();
        if all.len() >= MOST {
            all.clear();
        }
        all.insert(how.clone(), made);
        made
    }

    fn set(&self, words: &str, how: &Lettering, spacing: i64) -> Option<Written> {
        let style = self.style(how)?;
        let spacing = i32::try_from(spacing * i64::from(SIZE) * 60 / EM).ok()?;
        let mut line = words::set(
            words,
            TextStyle {
                letter_spacing: px_layout::geom::au(spacing),
                ..style
            },
        );
        if self.fonts == Fonts::Bundled {
            line.glyphs.retain(|g| !fontset::is_found(g.font));
        }
        let mut out = Written {
            advance: em(line.width),
            steps: Vec::new(),
        };
        for g in &line.glyphs {
            outline(g, &mut out.steps);
        }
        Some(out)
    }
}

/// A length of the set line in parts of an em.
fn em(v: Au) -> i64 {
    i64::from(v.0) * EM / (i64::from(SIZE) * 60)
}

/// Add the outline of a glyph where it stands.
fn outline(g: &Glyph, out: &mut Vec<Step>) {
    let Some(font) = font_of(g.font) else { return };
    let Some(outline) = u16::try_from(g.id)
        .ok()
        .and_then(|id| font.outline(id).ok())
    else {
        return;
    };
    let units = i64::from(font.units_per_em().max(1));
    let (x, y) = (em(g.x), em(g.y));
    let to = |p: Pt| {
        [
            x + i64::from(p.x) * EM / units,
            y - i64::from(p.y) * EM / units,
        ]
    };
    let mut now = [x, y];
    for c in &outline.commands {
        out.push(match *c {
            PathCmd::MoveTo(p) => {
                now = to(p);
                Step::Move(now[0], now[1])
            }
            PathCmd::LineTo(p) => {
                now = to(p);
                Step::Line(now[0], now[1])
            }
            PathCmd::QuadTo(m, p) => {
                let (m, end) = (to(m), to(p));
                // The same curve with two points instead of one.
                let near =
                    |a: [i64; 2]| [a[0] + (m[0] - a[0]) * 2 / 3, a[1] + (m[1] - a[1]) * 2 / 3];
                let step = Step::Curve(near(now), near(end), end);
                now = end;
                step
            }
            PathCmd::Close => Step::Close,
        });
    }
}

impl Letters for Writer {
    fn write(&self, words: &str, how: &Lettering, spacing: i64) -> Option<Written> {
        match self.fonts {
            Fonts::Page => self.set(words, how, spacing),
            Fonts::Own | Fonts::Bundled => {
                let none = Arc::<fontset::PageFonts>::default();
                fontset::with_page_fonts(none, || self.set(words, how, spacing))
            }
        }
    }
}
