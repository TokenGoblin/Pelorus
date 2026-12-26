//! [`Font`]: a validated handle over the bytes of one TrueType or CFF/OpenType font.
//!
//! [`Font::from_bytes`] checks every table it will later read (the table directory,
//! `head`, `hhea`, `maxp`, that `hmtx`, `cmap` and the outline tables are large
//! enough) so the accessors can only fail by returning `None` or an error, never by
//! reading out of bounds. All metrics are integers in font units; scaling to pixels
//! or `Au` is the caller's one documented step.
//!
//! Outlines come from `glyf` (TrueType) or `CFF ` (Type 2 charstrings, see
//! [`crate::cff`]). A `ttcf` collection reads as its first face; use
//! [`crate::woff::to_sfnt_face`] to pick another.

use std::fmt;
use std::sync::Arc;

use skrifa::{GlyphId, Tag};

use crate::cff::Cff;
use crate::cmap::Cmap;
use crate::glyf::{GlyfTables, Outline};
use crate::sfnt::{Directory, FontError, Span, i16_at, u16_at, u32_at};
use crate::variation::{Moves, slant, thicken};

/// Identifies a font within a [`crate::registry::FontRegistry`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FontId(pub u32);

/// Most axes of a font that are looked at.
const MAX_AXES: usize = 32;

/// `head.magicNumber`.
const HEAD_MAGIC: u32 = 0x5F0F_3CF5;

/// Where a font's outlines live.
#[derive(Clone, Debug)]
enum Outlines {
    Glyf {
        glyf: Span,
        loca: Span,
        long_loca: bool,
    },
    Cff(Cff),
    /// Every glyph is a picture.
    None,
}

/// An axis of a variable font. Values are in thousandths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Axis {
    pub tag: [u8; 4],
    pub min: i32,
    pub default: i32,
    pub max: i32,
}

/// What is asked of a font beyond the file it came in.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Cut {
    /// Where on which axis, in thousandths. An axis that is not named, or that the font
    /// does not have, is left where the font has it.
    pub axes: Vec<([u8; 4], i32)>,
    /// Thicken the letters, for a font without a bold.
    pub bold: bool,
    /// Lean them over, for one without an italic.
    pub slant: bool,
    /// How large its letters are, and how high its lines.
    pub fit: Fit,
}

/// What `@font-face` says of the size of a font (CSS Fonts 5, sections 2 and 3), in
/// thousandths of a percent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Fit {
    /// `size-adjust`: of the size that is asked for.
    pub size: i32,
    /// `ascent-override`, `descent-override` and `line-gap-override`, of that size then.
    pub ascent: Option<i32>,
    pub descent: Option<i32>,
    pub line_gap: Option<i32>,
}

/// A whole one, in thousandths of a percent.
const WHOLE: i32 = 100_000;

impl Default for Fit {
    fn default() -> Self {
        Self {
            size: WHOLE,
            ascent: None,
            descent: None,
            line_gap: None,
        }
    }
}

/// A place on the axes of a variable font.
#[derive(Clone)]
struct Place {
    /// F2Dot14, in the order of the axes.
    at: Vec<i16>,
    gvar: Option<Span>,
    /// The reader the shaper has, at that place, for what depends on it but the outlines.
    reader: skrifa::Font,
}

impl fmt::Debug for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.at.fmt(f)
    }
}

/// A parsed TrueType or CFF/OpenType font. Cloning shares the bytes.
#[derive(Clone, Debug)]
pub struct Font {
    data: Arc<[u8]>,
    cmap: Cmap,
    outlines: Outlines,
    hmtx: Span,
    units_per_em: u16,
    /// The same, whatever [`Fit::size`] says.
    grid: u16,
    ascent: i16,
    descent: i16,
    line_gap: i16,
    num_glyphs: u16,
    num_hmetrics: u16,
    place: Option<Place>,
    bold: bool,
    slant: bool,
    /// Whether its letters are bold ones, and whether they lean, as it says itself.
    own: (bool, bool),
    /// Whether any of its glyphs may have colours of its own.
    colours: bool,
}

/// The font reader over `data`, set to these places on its axes.
pub(crate) fn reader(
    data: &Arc<[u8]>,
    index: u32,
    axes: &[([u8; 4], i32)],
) -> Option<skrifa::Font> {
    let shared: Arc<dyn AsRef<[u8]> + Send + Sync> = Arc::new(Arc::clone(data));
    let font = skrifa::Font::new(shared, index)?;
    if axes.is_empty() {
        return Some(font);
    }
    let axes = axes
        .iter()
        .map(|(tag, v)| (Tag::new(tag), *v as f32 / 1000.0));
    Some(font.instance_builder().variations(axes).build())
}

impl Font {
    /// Validate and wrap `data`. Never panics, whatever the bytes.
    pub fn from_bytes(data: impl Into<Arc<[u8]>>) -> Result<Font, FontError> {
        let data: Arc<[u8]> = data.into();
        let dir = Directory::parse(&data)?;
        let head = dir.require("head")?;
        let hhea = dir.require("hhea")?;
        let maxp = dir.require("maxp")?;
        let hmtx = dir.require("hmtx")?;
        let cmap_span = dir.require("cmap")?;
        let has_glyf = dir.find(b"glyf").is_some();
        if !has_glyf && dir.find(b"CFF2").is_some() {
            return Err(FontError::Unsupported("CFF2 outlines"));
        }

        let h = head.slice(&data);
        if head.len < 54 || u32_at(h, 12) != Some(HEAD_MAGIC) {
            return Err(FontError::Malformed("head"));
        }
        let units_per_em = u16_at(h, 18).ok_or(FontError::Truncated)?;
        if !(16..=16384).contains(&units_per_em) {
            return Err(FontError::Malformed("unitsPerEm out of range"));
        }

        let hh = hhea.slice(&data);
        if hhea.len < 36 {
            return Err(FontError::Malformed("hhea"));
        }
        let ascent = i16_at(hh, 4).ok_or(FontError::Truncated)?;
        let descent = i16_at(hh, 6).ok_or(FontError::Truncated)?;
        let line_gap = i16_at(hh, 8).ok_or(FontError::Truncated)?;
        let num_hmetrics = u16_at(hh, 34).ok_or(FontError::Truncated)?;

        let num_glyphs = u16_at(maxp.slice(&data), 4).ok_or(FontError::Truncated)?;
        if num_glyphs == 0 || num_hmetrics == 0 || num_hmetrics > num_glyphs {
            return Err(FontError::Malformed("glyph counts"));
        }
        if hmtx.len < usize::from(num_hmetrics) * 4 {
            return Err(FontError::Malformed("hmtx too short"));
        }
        let pictures = dir.find(b"CBDT").is_some() || dir.find(b"sbix").is_some();
        let painted = dir.find(b"COLR").is_some();
        let outlines = if !has_glyf && pictures && dir.find(b"CFF ").is_none() {
            Outlines::None
        } else if has_glyf {
            let loca = dir.require("loca")?;
            let glyf = dir.require("glyf")?;
            let long_loca = match i16_at(h, 50) {
                Some(0) => false,
                Some(1) => true,
                _ => return Err(FontError::Malformed("indexToLocFormat")),
            };
            let loca_entry = if long_loca { 4 } else { 2 };
            if loca.len < (usize::from(num_glyphs) + 1) * loca_entry {
                return Err(FontError::Malformed("loca too short"));
            }
            Outlines::Glyf {
                glyf,
                loca,
                long_loca,
            }
        } else {
            let cff = Cff::parse(&data, dir.require("CFF ")?)?;
            if cff.num_glyphs() < usize::from(num_glyphs) {
                return Err(FontError::Malformed("CharStrings shorter than maxp"));
            }
            Outlines::Cff(cff)
        };
        // By `head.macStyle`, and by the weight and `fsSelection` in `OS/2`.
        let mac = u16_at(h, 44).unwrap_or(0);
        let os2 = dir.find(b"OS/2").map(|s| s.slice(&data)).unwrap_or(&[]);
        let (weight, says) = (u16_at(os2, 4).unwrap_or(400), u16_at(os2, 62).unwrap_or(0));
        let own = (
            mac & 1 != 0 || says & (1 << 5) != 0 || (600..=1000).contains(&weight),
            mac & 2 != 0 || says & (1 | 1 << 9) != 0,
        );
        let cmap = Cmap::parse(&data, cmap_span)?;
        Ok(Font {
            data,
            cmap,
            outlines,
            hmtx,
            units_per_em,
            grid: units_per_em,
            ascent,
            descent,
            line_gap,
            num_glyphs,
            num_hmetrics,
            place: None,
            bold: false,
            slant: false,
            own,
            colours: painted || pictures,
        })
    }

    /// The axes of a variable font; none of any other.
    pub fn axes(&self) -> Vec<Axis> {
        let Some(reader) = reader(&self.data, 0, &[]) else {
            return Vec::new();
        };
        let milli = |v: f32| (v * 1000.0).round() as i32;
        let axes = reader.axes();
        let axes = axes.iter().take(MAX_AXES).map(|a| Axis {
            tag: a.tag().to_be_bytes(),
            min: milli(a.min_value()),
            default: milli(a.default_value()),
            max: milli(a.max_value()),
        });
        axes.collect()
    }

    /// This font, cut another way. The bytes are shared.
    #[must_use]
    pub fn cut(&self, cut: &Cut) -> Font {
        let mut out = self.clone();
        out.bold = cut.bold;
        out.slant = cut.slant;
        let part = |of: i64, by: i64, whole: i64| (of * by + whole / 2) / whole.max(1);
        // Letters are larger for being on a coarser grid.
        let units = part(
            i64::from(self.grid),
            i64::from(WHOLE),
            cut.fit.size.max(1).into(),
        );
        out.units_per_em = u16::try_from(units.max(1)).unwrap_or(u16::MAX);
        let units = i64::from(out.units_per_em);
        let height = |own: i16, said: Option<i32>, sign: i64| {
            said.map_or(own, |by| {
                let by = sign * part(units, i64::from(by.max(0)), WHOLE.into());
                i16::try_from(by).unwrap_or(if sign < 0 { i16::MIN } else { i16::MAX })
            })
        };
        out.ascent = height(self.ascent, cut.fit.ascent, 1);
        out.descent = height(self.descent, cut.fit.descent, -1);
        out.line_gap = height(self.line_gap, cut.fit.line_gap, 1);
        out.place = reader(&self.data, 0, &cut.axes).and_then(|reader| {
            let at: Vec<i16> = reader
                .normalized_coords()
                .iter()
                .map(|c| c.to_bits())
                .collect();
            let gvar = Directory::parse(&self.data).ok()?.find(b"gvar");
            at.iter()
                .any(|v| *v != 0)
                .then_some(Place { at, gvar, reader })
        });
        out
    }

    /// The raw font bytes.
    pub fn bytes(&self) -> &Arc<[u8]> {
        &self.data
    }

    /// `head.unitsPerEm`, in `16..=16384`, or what that comes to with [`Fit::size`].
    pub fn units_per_em(&self) -> u16 {
        self.units_per_em
    }

    /// `hhea.ascender` in font units (positive above the baseline).
    pub fn ascent(&self) -> i16 {
        self.ascent
    }

    /// `hhea.descender` in font units (negative below the baseline).
    pub fn descent(&self) -> i16 {
        self.descent
    }

    /// `hhea.lineGap` in font units.
    pub fn line_gap(&self) -> i16 {
        self.line_gap
    }

    /// `maxp.numGlyphs`.
    pub fn num_glyphs(&self) -> u16 {
        self.num_glyphs
    }

    /// The glyph for `c`, or `None` if the font does not map it.
    pub fn glyph_index(&self, c: char) -> Option<u16> {
        self.cmap
            .glyph(&self.data, c)
            .filter(|&g| g < self.num_glyphs)
    }

    /// The glyph of each character that the font maps, up to the last plane with letters.
    pub fn characters(&self) -> Vec<(u32, char)> {
        let all = ('\u{20}'..='\u{3FFFF}').filter(|c| !c.is_control());
        all.filter_map(|c| Some((self.glyph_index(c)?.into(), c)))
            .collect()
    }

    /// The horizontal advance of `glyph` in font units, or `None` for a glyph id
    /// outside the font. Glyphs past `numberOfHMetrics` share the last advance.
    pub fn advance(&self, glyph: u16) -> Option<u16> {
        if glyph >= self.num_glyphs {
            return None;
        }
        if let Some(place) = &self.place {
            let metrics = place.reader.glyph_metrics();
            let width = metrics.h_advance(GlyphId::from(glyph));
            // The shaper rounds in the same way.
            return Some((width + 0.5).floor() as u16);
        }
        let hmtx = self.hmtx.slice(&self.data);
        let index = glyph.min(self.num_hmetrics.checked_sub(1)?);
        u16_at(hmtx, usize::from(index) * 4)
    }

    /// The outline of `glyph` in font units. CFF cubics come back as the
    /// quadratics [`crate::cff`] documents.
    pub fn outline(&self, glyph: u16) -> Result<Outline, FontError> {
        let mut outline = self.drawn(glyph)?;
        if self.bold {
            thicken(&mut outline, i32::from(self.grid) / 56);
        }
        if self.slant {
            slant(&mut outline);
        }
        Ok(outline)
    }

    /// Whether its letters are bold ones, and whether they lean, by what the file says.
    pub fn is_bold_or_leans(&self) -> (bool, bool) {
        self.own
    }

    /// Whether glyphs of it may have colours of their own.
    pub fn has_colours(&self) -> bool {
        self.colours
    }

    /// Where on its axes it is, for the reader.
    pub(crate) fn coords(&self) -> Vec<skrifa::instance::NormalizedCoord> {
        let at = self.place.as_ref().map(|p| p.at.as_slice());
        let bits = at.unwrap_or_default().iter();
        bits.map(|v| skrifa::instance::NormalizedCoord::from_bits(*v))
            .collect()
    }

    fn drawn(&self, glyph: u16) -> Result<Outline, FontError> {
        match &self.outlines {
            Outlines::None if glyph < self.num_glyphs => Ok(Outline::default()),
            Outlines::None => Err(FontError::NoSuchGlyph),
            Outlines::Glyf {
                glyf,
                loca,
                long_loca,
            } => GlyfTables {
                glyf: glyf.slice(&self.data),
                loca: loca.slice(&self.data),
                long_loca: *long_loca,
                num_glyphs: self.num_glyphs,
                moves: self.place.as_ref().and_then(|p| {
                    Some(Moves {
                        gvar: p.gvar?.slice(&self.data),
                        place: &p.at,
                    })
                }),
            }
            .outline(glyph),
            Outlines::Cff(cff) => {
                if glyph >= self.num_glyphs {
                    return Err(FontError::NoSuchGlyph);
                }
                cff.glyph(&self.data, usize::from(glyph)).map(|(o, _)| o)
            }
        }
    }

    /// `true` when the outlines are CFF charstrings rather than `glyf`.
    pub fn is_cff(&self) -> bool {
        matches!(self.outlines, Outlines::Cff(_))
    }

    /// The width a CFF charstring declares for `glyph` (`None` for a `glyf` font
    /// or a bad glyph). Layout uses `hmtx` ([`Font::advance`]); this is for checks.
    pub fn charstring_width(&self, glyph: u16) -> Option<i32> {
        match &self.outlines {
            Outlines::Cff(cff) if glyph < self.num_glyphs => cff
                .glyph(&self.data, usize::from(glyph))
                .ok()
                .map(|(_, w)| w),
            _ => None,
        }
    }
}
