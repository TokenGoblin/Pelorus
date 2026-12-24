//! The glyphs of a file. Each is a drawing that is in it once (a Type 3 font), whatever kind
//! of font it comes from: one with axes, one whose curves are cubic and one that the page
//! brought are all the same here, and only what is used of a font is in the file.

use std::collections::BTreeMap;

use crate::display_list::{FontId, PositionedGlyph};
use crate::glyph::PathCmd;
use crate::raster::GlyphSource;

use super::file::{File, part};

/// How many glyphs one font of a file has: they go by one byte.
const MOST: usize = 255;

/// A coordinate in a file is a third of one of the font's units, so that a curve with one
/// control point is one with two exactly.
const FINER: i64 = 3;

/// What is used of a font.
struct Used {
    em: i64,
    /// Which part a glyph is in and how it goes there.
    codes: BTreeMap<u32, (usize, u8)>,
    parts: Vec<Part>,
}

struct Part {
    /// The number of its object.
    number: usize,
    glyphs: Vec<u32>,
}

#[derive(Default)]
pub(super) struct Letters {
    fonts: BTreeMap<FontId, Option<Used>>,
    /// The numbers of all parts.
    pub numbers: Vec<usize>,
}

impl Letters {
    /// Which font of the file a glyph is in, and its number there.
    fn code(
        &mut self,
        file: &mut File,
        source: &dyn GlyphSource,
        font: FontId,
        glyph: u32,
    ) -> Option<(usize, u8, i64)> {
        let used = self.fonts.entry(font).or_insert_with(|| {
            let em = source.units_per_em(font).filter(|em| *em > 0)?;
            Some(Used {
                em: em.into(),
                codes: BTreeMap::new(),
                parts: Vec::new(),
            })
        });
        let used = used.as_mut()?;
        if !used.codes.contains_key(&glyph) {
            if used.parts.last().is_none_or(|p| p.glyphs.len() >= MOST) {
                let number = file.reserve();
                self.numbers.push(number);
                used.parts.push(Part {
                    number,
                    glyphs: Vec::new(),
                });
            }
            let at = used.parts.len() - 1;
            let part = used.parts.last_mut()?;
            part.glyphs.push(glyph);
            let code = u8::try_from(part.glyphs.len()).ok()?;
            used.codes.insert(glyph, (at, code));
        }
        let (at, code) = used.codes.get(&glyph).copied()?;
        Some((used.parts.get(at)?.number, code, used.em))
    }

    /// What draws glyphs in a size, where they are. Those that go on where the last one ends
    /// are said together, so that whoever reads the file finds words in it.
    pub fn draw(
        &mut self,
        file: &mut File,
        source: &dyn GlyphSource,
        (font, size): (FontId, i64),
        glyphs: &[PositionedGlyph],
        out: &mut String,
    ) {
        if size <= 0 {
            return;
        }
        // The font, the height, and where the pen is in 1/1000 of a unit of the page.
        let mut now: Option<(usize, i32, i64)> = None;
        for g in glyphs {
            let Some((number, code, em)) = self.code(file, source, font, g.glyph_id) else {
                continue;
            };
            let (x, y) = (i64::from(g.x.0), g.y.0);
            let same = now.filter(|n| n.0 == number && n.1 == y);
            let pen = match same {
                Some((.., pen)) => {
                    // In 1/1000 of the size, to the left.
                    let back = (pen - x * 1000).div_euclid(size);
                    if back != 0 {
                        out.push_str(&format!("> {back} <"));
                    }
                    pen - back * size
                }
                None => {
                    if now.is_some() {
                        out.push_str(">] TJ\n");
                    } else {
                        out.push_str("BT\n");
                    }
                    out.push_str(&format!("/F{number} {size} Tf 1 0 0 -1 {x} {y} Tm [<"));
                    x * 1000
                }
            };
            out.push_str(&format!("{code:02X}"));
            let wide = i64::from(source.advance(font, g.glyph_id).unwrap_or(0));
            now = Some((number, y, pen + wide * size * 1000 / em));
        }
        if now.is_some() {
            out.push_str(">] TJ\nET\n");
        }
    }

    /// Write the fonts.
    pub fn write(self, file: &mut File, source: &dyn GlyphSource) {
        for (font, used) in self.fonts {
            let Some(used) = used else { continue };
            let read: BTreeMap<u32, char> = {
                let mut all = source.characters(font);
                // The first character that has a glyph is what it says.
                all.sort_unstable_by_key(|&(_, c)| std::cmp::Reverse(c));
                all.into_iter().collect()
            };
            for p in used.parts {
                write_part(file, source, font, used.em, &p, &read);
            }
        }
    }
}

fn write_part(
    file: &mut File,
    source: &dyn GlyphSource,
    font: FontId,
    em: i64,
    used: &Part,
    read: &BTreeMap<u32, char>,
) {
    let (mut drawings, mut names, mut widths) = (String::new(), String::new(), String::new());
    let mut said = String::new();
    let mut count = 0;
    for (i, glyph) in used.glyphs.iter().enumerate() {
        let code = i + 1;
        let wide = i64::from(source.advance(font, *glyph).unwrap_or(0)) * FINER;
        let outline = source.outline(font, *glyph).unwrap_or_default();
        let number = file.stream("", drawing(&outline, wide).as_bytes());
        drawings.push_str(&format!("/g{code} {number} 0 R "));
        names.push_str(&format!("/g{code} "));
        widths.push_str(&format!("{wide} "));
        if let Some(c) = read.get(glyph) {
            let hex: String = apart(*c)
                .encode_utf16()
                .map(|u| format!("{u:04X}"))
                .collect();
            said.push_str(&format!("<{code:02X}> <{hex}>\n"));
            count += 1;
        }
    }
    // No more than a hundred at a time (Adobe technical note 5014).
    let mut map = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n\
         /CMapName /Own def\n/CMapType 2 def\n\
         1 begincodespacerange\n<00> <FF>\nendcodespacerange\n",
    );
    let lines: Vec<&str> = said.lines().collect();
    for some in lines.chunks(100) {
        map.push_str(&format!("{} beginbfchar\n", some.len()));
        for line in some {
            map.push_str(line);
            map.push('\n');
        }
        map.push_str("endbfchar\n");
    }
    map.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    let map = if count > 0 {
        let number = file.stream("", map.as_bytes());
        format!(" /ToUnicode {number} 0 R")
    } else {
        String::new()
    };
    let one = part(1, em * FINER);
    let last = used.glyphs.len();
    file.put(
        used.number,
        &format!(
            "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 0 0] /FontMatrix [{one} 0 0 {one} 0 0] \
             /FirstChar 1 /LastChar {last} /Widths [{widths}] \
             /Encoding << /Type /Encoding /Differences [1 {names}] >> \
             /CharProcs << {drawings}>> /Resources << >>{map} >>"
        ),
    );
}

/// The letters that are drawn as one.
fn apart(c: char) -> String {
    match c {
        '\u{FB00}' => "ff".to_owned(),
        '\u{FB01}' => "fi".to_owned(),
        '\u{FB02}' => "fl".to_owned(),
        '\u{FB03}' => "ffi".to_owned(),
        '\u{FB04}' => "ffl".to_owned(),
        c => c.to_string(),
    }
}

/// A glyph as its font's units have it, in the colour of the text.
fn drawing(outline: &[PathCmd], wide: i64) -> String {
    let mut edges: Option<[i64; 4]> = None;
    let mut out = String::new();
    let mut from = (0, 0);
    let mut see = |x: i64, y: i64| {
        let e = edges.get_or_insert([x, y, x, y]);
        *e = [e[0].min(x), e[1].min(y), e[2].max(x), e[3].max(y)];
    };
    for step in outline {
        let at = |p: &crate::glyph::Pt| (i64::from(p.x), i64::from(p.y));
        match step {
            PathCmd::MoveTo(p) | PathCmd::LineTo(p) => {
                from = at(p);
                let (x, y) = (from.0 * FINER, from.1 * FINER);
                let how = if matches!(step, PathCmd::MoveTo(_)) {
                    'm'
                } else {
                    'l'
                };
                see(x, y);
                out.push_str(&format!("{x} {y} {how}\n"));
            }
            PathCmd::QuadTo(q, p) => {
                let (q, p) = (at(q), at(p));
                let near = |a: (i64, i64)| (a.0 + 2 * q.0, a.1 + 2 * q.1);
                let (a, b) = (near(from), near(p));
                let (x, y) = (p.0 * FINER, p.1 * FINER);
                for (x, y) in [a, b, (x, y)] {
                    see(x, y);
                }
                out.push_str(&format!("{} {} {} {} {x} {y} c\n", a.0, a.1, b.0, b.1));
                from = p;
            }
            PathCmd::CubicTo(a, b, p) => {
                for q in [a, b, p] {
                    let (x, y) = at(q);
                    see(x * FINER, y * FINER);
                    out.push_str(&format!("{} {} ", x * FINER, y * FINER));
                }
                out.push_str("c\n");
                from = at(p);
            }
            PathCmd::Close => out.push_str("h\n"),
        }
    }
    let [l, b, r, t] = edges.unwrap_or_default();
    let fill = if out.is_empty() { "" } else { "f\n" };
    format!("{wide} 0 {l} {b} {r} {t} d1\n{out}{fill}")
}
