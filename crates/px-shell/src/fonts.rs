//! Fonts: the bundled Noto Sans through `px-layout`'s registry, behind the
//! chrome's `TextShaper` and the rasterizer's `GlyphSource`. The page and the
//! chrome use one registry, so one `GlyphSource` serves both. Advances only (no
//! shaping) for the chrome, like the px-ui render baselines.
//!
//! # Web fonts (ADR 050)
//!
//! A page's `@font-face` rules are read from its stylesheets ([`crate::page::font_plan`]),
//! each `url()` source is fetched ([`load_web`] through `px-net`, [`load_local`]
//! next to a local page's file), unwrapped and validated by `px-text` (TTF,
//! WOFF, WOFF2), registered in `px-layout::fontset` and handed to layout as
//! [`Resources::fonts`]. Limits: at most [`px_layout::fontset::MAX_FACE_RULES`]
//! rules, [`px_net::browse::MAX_FONT_BYTES`] per file, [`PHASE_BUDGET`] for the
//! whole phase.
//!
//! **First paint is never blocked indefinitely and the outcome is deterministic.**
//! The page is laid out once, after the font phase, so `font-display` reduces to
//! "is the font in hand by then": a font that has not arrived within
//! [`PHASE_BUDGET`] (the 3 s block period of CSS Fonts 4) is dropped and text
//! uses the next family in its `font-family` list; `font-display: optional` is
//! stricter, a font that took longer than [`OPTIONAL_BUDGET`] (100 ms, its block
//! period) is dropped too. Nothing is swapped in later, so no page ever relays
//! out on a late font. A failed, refused (CSP `font-src`, mixed content, CORS),
//! oversized or invalid font is the same as an absent one.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use px_css::font_face::{FontDisplay, FontFaceDecl, FontSource};
use px_layout::fontset::build_page_fonts;
use px_layout::fontset::{FaceStyle, GenericFace};
use px_paint::FontId;
use px_paint::glyph::{PathCmd, Pt};
use px_paint::raster::GlyphSource;
use px_text::sysfonts::{GenericFamily, SystemFace, SystemFonts};

use crate::page::Resources;
use px_ui::text::{AU_PER_PX, FontMetrics, Shaped, ShapedGlyph, TextShaper};

/// Glyph outlines from the registry layout shaped with. Layout's `FontId`
/// numbers are the display list's.
pub struct LayoutFonts;

impl GlyphSource for LayoutFonts {
    fn units_per_em(&self, font: FontId) -> Option<u32> {
        px_layout::text::font_of(px_text::FontId(font.0)).map(|f| u32::from(f.units_per_em()))
    }

    fn outline(&self, font: FontId, glyph: u32) -> Option<Vec<PathCmd>> {
        let f = px_layout::text::font_of(px_text::FontId(font.0))?;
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
}

/// The chrome's text: Noto Sans from the shared registry.
pub struct ChromeFont {
    id: px_text::FontId,
}

impl Default for ChromeFont {
    fn default() -> Self {
        ChromeFont::new()
    }
}

impl ChromeFont {
    pub fn new() -> ChromeFont {
        ChromeFont {
            id: px_layout::text::resolve_font(["Noto Sans"]),
        }
    }

    fn scale(id: px_text::FontId, units: i32, size_px: i32) -> i32 {
        let upem = px_layout::text::font_of(id).map_or(1000, |f| i64::from(f.units_per_em()));
        let upem = upem.max(1);
        let v = i64::from(units) * i64::from(size_px) * i64::from(AU_PER_PX);
        ((v * 2 + upem) / (2 * upem)) as i32
    }
}

impl TextShaper for ChromeFont {
    fn shape(&self, text: &str, size_px: i32) -> Shaped {
        let mut glyphs = Vec::new();
        let mut x = 0;
        for (i, c) in text.char_indices() {
            // `None` draws nothing: a joiner in the title of a page.
            let Some(id) = px_layout::text::face_for(self.id, c) else {
                continue;
            };
            let font = px_layout::text::font_of(id);
            let g = font.and_then(|f| f.glyph_index(c)).unwrap_or(0);
            glyphs.push(ShapedGlyph {
                font: FontId(id.0),
                glyph_id: u32::from(g),
                x,
                cluster: i,
            });
            let adv = font.and_then(|f| f.advance(g)).unwrap_or(0);
            x += Self::scale(id, i32::from(adv), size_px);
        }
        Shaped {
            size_px,
            glyphs,
            width: x,
        }
    }

    fn metrics(&self, size_px: i32) -> FontMetrics {
        let (a, d) = px_layout::text::font_of(self.id).map_or((800, 200), |f| {
            (i32::from(f.ascent()), -i32::from(f.descent()))
        });
        FontMetrics {
            ascent: Self::scale(self.id, a, size_px),
            descent: Self::scale(self.id, d, size_px),
        }
    }
}

/// How long the whole font phase of one page load may take.
pub const PHASE_BUDGET: Duration = Duration::from_secs(3);

/// How long a `font-display: optional` font may take to arrive and still be used.
pub const OPTIONAL_BUDGET: Duration = Duration::from_millis(100);

/// Fetch the fonts of a web page through `loader` and attach them to `res`.
pub fn load_web(loader: &px_net::browse::Loader<'_>, source: &str, res: &mut Resources) {
    let decls = crate::page::font_plan(source, res);
    if decls.is_empty() {
        return;
    }
    let start = Instant::now();
    let mut fetch = |decl: &FontFaceDecl, src: &FontSource| -> Option<Vec<u8>> {
        if start.elapsed() > PHASE_BUDGET {
            return None;
        }
        let t = Instant::now();
        let body = loader.font(&src.url).ok()?.body;
        let late = start.elapsed() > PHASE_BUDGET
            || (decl.display == FontDisplay::Optional && t.elapsed() > OPTIONAL_BUDGET);
        (!late).then_some(body)
    };
    res.fonts = Arc::new(build_page_fonts(&decls, &mut fetch));
}

/// Read the fonts of a local page from next to its file (at or below its
/// directory, see `Resources::key`) and attach them to `res`.
pub fn load_local(source: &str, res: &mut Resources) {
    let decls = crate::page::font_plan(source, res);
    if decls.is_empty() {
        return;
    }
    let fonts = {
        let res: &Resources = res;
        let mut fetch = |_: &FontFaceDecl, src: &FontSource| -> Option<Vec<u8>> {
            let key = res.key(&src.url)?;
            if px_net::data_url::is_data_url(&key) {
                return px_net::data_url::decode(&key, px_net::browse::MAX_FONT_BYTES)
                    .map(|d| d.body);
            }
            let path = std::path::Path::new(&key);
            let meta = std::fs::metadata(path).ok()?;
            if !meta.is_file() || meta.len() > px_net::browse::MAX_FONT_BYTES as u64 {
                return None;
            }
            std::fs::read(path).ok()
        };
        build_page_fonts(&decls, &mut fetch)
    };
    res.fonts = Arc::new(fonts);
}

/// The largest system font file read for a generic family.
pub const MAX_SYSTEM_FONT_BYTES: u64 = 16 * 1024 * 1024;

/// The faces for the six generic families found in `sys`: of each, the regular one and
/// its bold, italic and bold italic, where the family has them.
///
/// For each family, its preference list ([`GenericFamily::preferences`], or
/// whatever `prefs` returns) is walked in order; the first name the machine has
/// whose file `read` returns and that `px-text` accepts as a font (TrueType or
/// CFF outlines, in a plain file or as the matched face of a collection) wins.
/// A name that is installed but unreadable or that `px-text` refuses (CFF2, a
/// corrupt file) is skipped in favour of the next. A pure function of its
/// inputs, so two runs on one machine agree.
pub fn resolve_generics(
    sys: &SystemFonts,
    read: &dyn Fn(&SystemFace) -> Option<Vec<u8>>,
    prefs: &dyn Fn(GenericFamily) -> Vec<String>,
) -> Vec<(GenericFamily, Vec<GenericFace>)> {
    use GenericFamily::{Cursive, Fantasy, Monospace, SansSerif, Serif, SystemUi};
    let mut out = Vec::new();
    for g in [Serif, SansSerif, Monospace, Cursive, Fantasy, SystemUi] {
        for name in prefs(g) {
            let mut faces: Vec<GenericFace> = Vec::new();
            for (weight, italic) in [(400, false), (700, false), (400, true), (700, true)] {
                // Without a regular face the name is passed over.
                if faces.is_empty() && (weight, italic) != (400, false) {
                    break;
                }
                let Some(face) = sys.best_match(&name, weight, italic) else {
                    continue;
                };
                let found = GenericFace {
                    weight: i32::from(face.weight) * 1000,
                    style: if face.italic {
                        FaceStyle::Italic
                    } else {
                        FaceStyle::Normal
                    },
                    font: px_text::FontId(0),
                };
                // A family with fewer faces answers with one that is here already.
                if faces
                    .iter()
                    .any(|f| (f.weight, f.style) == (found.weight, found.style))
                {
                    continue;
                }
                let id = read(face).and_then(|bytes| {
                    px_layout::fontset::register_font_face(&bytes, face.index).ok()
                });
                if let Some(font) = id {
                    faces.push(GenericFace { font, ..found });
                }
            }
            if !faces.is_empty() {
                out.push((g, faces));
                break;
            }
        }
    }
    out
}

/// Most fonts opened for characters the others lack, and most bytes read for them: of
/// the room there is for fonts in all ([`px_layout::fontset::MAX_WEB_BYTES`]), so that
/// the pages keep some.
const MAX_OTHERS: usize = 24;
const MAX_OTHER_BYTES: usize = 64 * 1024 * 1024;
/// The largest file opened for them: those for Chinese, Japanese and Korean are large.
const MAX_OTHER_FILE: u64 = 32 * 1024 * 1024;

/// Reads the file of a face.
pub type ReadFace = dyn Fn(&SystemFace) -> Option<Vec<u8>> + Send + Sync;

/// What finds a character among all of `sys`: the first face said to have it that can be
/// read and does. Each is opened once, when a character first asks for it.
#[must_use]
pub fn other_faces(sys: SystemFonts, read: Box<ReadFace>) -> Box<px_layout::fontset::Fallback> {
    #[derive(Default)]
    struct Opened {
        faces: HashMap<(PathBuf, u32), Option<px_text::FontId>>,
        bytes: usize,
    }
    let opened: Mutex<Opened> = Mutex::default();
    Box::new(move |c, bold, italic| {
        let mut o = opened.lock().ok()?;
        for face in sys.having(c, if bold { 700 } else { 400 }, italic) {
            let key = (face.path.clone(), face.index);
            let id = match o.faces.get(&key) {
                Some(id) => *id,
                None if o.faces.len() >= MAX_OTHERS || o.bytes >= MAX_OTHER_BYTES => continue,
                None => {
                    let id = read(face).and_then(|bytes| {
                        o.bytes += bytes.len();
                        px_layout::fontset::register_font_face(&bytes, face.index).ok()
                    });
                    o.faces.insert(key, id);
                    id
                }
            };
            let has = |id: &px_text::FontId| {
                px_layout::text::font_of(*id).is_some_and(|f| f.glyph_index(c).is_some())
            };
            if let Some(id) = id.filter(has) {
                return Some(id);
            }
        }
        None
    })
}

/// Scan this machine's fonts, install the generic families, and leave the rest to be
/// looked in for characters those lack (once, at startup). Returns how many of the six resolved; one that did not keeps its
/// deterministic fallback, the bundled Noto Sans.
pub fn install_system_generics() -> usize {
    use px_broker::system_fonts::FsReader;
    use px_text::sysfonts::DirReader;
    let sys = px_broker::system_fonts::scan_system_fonts();
    let found = resolve_generics(
        &sys,
        &|f| FsReader.read_bytes(&f.path, MAX_SYSTEM_FONT_BYTES).ok(),
        &|g| g.preferences().iter().map(|s| (*s).to_string()).collect(),
    );
    let n = found.len();
    for (g, faces) in found {
        px_layout::fontset::set_system_family(g, faces);
    }
    let read = |f: &SystemFace| FsReader.read_bytes(&f.path, MAX_OTHER_FILE).ok();
    px_layout::fontset::set_fallback(Some(other_faces(sys, Box::new(read))));
    n
}
