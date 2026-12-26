//! A line of words in a font that is written out in CSS, for whoever has no element for
//! them: what a page draws on a canvas (ADR 069).

use app_units::Au;
use px_css::engine::{QuirksMode, StyleEngine};
use px_text::FontId;

use crate::fontset;
use crate::text::{LineBreak, Prepared, TextStyle};

/// A glyph, from where the line starts: to the right, and down from the baseline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Glyph {
    pub font: FontId,
    pub id: u32,
    pub x: Au,
    pub y: Au,
}

/// The words as they are set.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Line {
    pub width: Au,
    pub glyphs: Vec<Glyph>,
    /// Some of them are out of a font that happens to be on this machine, because no other
    /// had them.
    pub found: bool,
}

/// How text looks with this `font` and this `letter-spacing`, among the fonts of the page
/// that are there now ([`crate::fontset::with_page_fonts`]) and the bundled ones: a page
/// can look at what it draws, and is not to learn from it which computer this is.
#[must_use]
pub fn style_of(font: &str, spacing: &str) -> Option<TextStyle> {
    let css = format!("font: {font}; letter-spacing: {spacing}");
    fontset::without_installed(|| written_in(&css))
}

/// The same among all fonts, for what no page can look at.
#[must_use]
pub fn style_among_all(font: &str) -> Option<TextStyle> {
    written_in(&format!("font: {font}"))
}

fn written_in(css: &str) -> Option<TextStyle> {
    let mut html = String::from("<html style=\"");
    for c in css.chars() {
        match c {
            '"' => html.push_str("&quot;"),
            '&' => html.push_str("&amp;"),
            c => html.push(c),
        }
    }
    html.push_str("\">");
    let arena = px_dom::parse(&html).arena;
    let engine = StyleEngine::new(1024.0, 768.0, QuirksMode::NoQuirks);
    let root = engine.style_root_for(&arena);
    engine.resolve(&arena, &root)?;
    let top = arena
        .children(arena.document())?
        .into_iter()
        .find(|n| arena.get(*n).is_some_and(px_dom::Node::is_element))?;
    let style = px_css::view::with_dom(&arena, &root, |dom| {
        let style = crate::block::computed_style(dom, top)?;
        Some(TextStyle::of(&style))
    });
    style.flatten()
}

/// Set `text` in one line, whatever is in it.
#[must_use]
pub fn set(text: &str, style: TextStyle) -> Line {
    if text.is_empty() {
        return Line::default();
    }
    let all = Prepared::new(text, style);
    let line = LineBreak {
        start: 0,
        content_end: text.len(),
        gone: (text.len(), text.len()),
        shown: text.len(),
        origin: Au(0),
        next: text.len(),
        width: Au(0),
        hyphen: false,
        forced: false,
        last: true,
    };
    let mut out = Line::default();
    for run in all.line_runs(&line, Au(0), Au(0)).runs {
        out.width = out.width.max(run.inline_offset + run.width);
        out.glyphs.extend(run.glyphs.iter().map(|g| Glyph {
            font: run.font,
            id: g.glyph_id,
            x: run.inline_offset + g.x,
            y: g.y,
        }));
    }
    let mut last = None;
    for g in &out.glyphs {
        if last != Some(g.font) {
            out.found |= fontset::is_found(g.font);
            last = Some(g.font);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_as_wide_as_their_font_makes_them() {
        let style = style_of("italic bold 20px/1 Ahem", "normal").expect("a font");
        assert_eq!(style.size, crate::geom::px(20));
        assert!(style.heavy && style.slanted);
        // Every letter of Ahem is a square, and a space at an end counts.
        assert_eq!(set("abc", style).width, crate::geom::px(60));
        assert_eq!(set(" ab ", style).width, crate::geom::px(80));
        assert_eq!(set("", style).width, Au(0));
        let wide = style_of("20px \"Ahem\"", "2px").expect("a font");
        assert_eq!(set("abc", wide).width, crate::geom::px(66));
        let line = set("ab", style);
        let at: Vec<Au> = line.glyphs.iter().map(|g| g.x).collect();
        assert_eq!(at, [Au(0), crate::geom::px(20)]);
    }
}
