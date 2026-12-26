//! Text for layout: fonts, shaping, line breaking and bidi, in app units.
//!
//! Phase 9 unit 3 (ADR 036). This replaces the Phase 6 stub that measured every
//! character as half the font size. Everything here goes through `px-text`:
//! [`px_text::shaper`] for glyphs (integer font units), [`px_text::linebreak`]
//! for the break opportunities CSS Text asks for, and [`px_text::bidi`] for
//! directional runs. The one conversion from font units to [`Au`] is
//! [`px_text::shaper::font_units_to_au`], applied **per glyph** and then summed
//! in `Au`, so the number a line is measured with is exactly the sum of the
//! advances paint will draw.
//!
//! # Font resolution policy (the documented fallback)
//!
//! The registry is `FontRegistry::with_bundled()`: Ahem (id 0) and the Noto faces
//! (`tests/fonts`, ADR 036 (g)). Faces that arrive later (a page's `@font-face`
//! fonts, and the installed faces the browser binary maps the generic families
//! to) are never in the registry: they live in [`crate::fontset`] under ids from
//! `WEB_BASE` up, and reach a style through its `chain` (ADR 050). Nothing reads
//! the machine's fonts unless the embedder installs them. A named family is looked
//! up in the registry (so `font-family: "Noto Sans"` selects it and `Ahem` selects
//! Ahem), and an unknown family, a generic family (`serif`, `sans-serif`,
//! `monospace`, ...) and the initial value all fall back to the first registered
//! font, **Ahem**, so every page that does not name a bundled face keeps its
//! existing geometry and baseline.
//!
//! Per-character fallback applies when the resolved face is not Ahem: each bidi
//! run is split where the face changes (see `split_by_font`), a character the
//! face does not map going to the registry's `fallback_for` (Noto Sans, then
//! Hebrew, Arabic, Devanagari). Ahem is never split: WPT names it and expects its
//! boxes. Line metrics come from the primary face only.
//!
//! The consequence is deliberate and visible: with Ahem every glyph is one em
//! wide, a space included, and the font has ascent 0.8 em and descent 0.2 em, so
//! `line-height: normal` is `1em`. Text in a page that never names Ahem is
//! therefore twice as wide as the Phase 6 stub made it. That is the metric, not a
//! layout defect.
//!
//! # What is and is not done
//!
//! Done: font size and `line-height` (`normal` from `hhea`, a number, a length),
//! `white-space` (all six values), `overflow-wrap`, `word-break`, `line-break`,
//! `direction` and `unicode-bidi: plaintext`, `text-align`, soft hyphens
//! (`hyphens` is not a property of the style engine this build links, so the
//! initial `manual` is used), forced breaks, emergency breaks, bidi reordering at
//! each line, per-run shaping, mirroring of right-to-left runs.
//!
//! Not done, and named: `hyphens: auto`, small capitals for a font that has none, script itemisation finer than a bidi run
//! (one script per run, taken from its first strong character; now per face
//! segment), and shaping across an inline element boundary (a paragraph is
//! shaped one piece per element, directional run and face, so a ligature or a
//! kern pair across a `<span>` is not formed; with Ahem nothing is lost).
//!
//! # Paragraphs of several elements
//!
//! [`Prepared::paragraph`] takes the whole inline run of a block: the text, a
//! [`StyleRange`] per element's stretch of it, the [`Edge`]s inline boxes add (their
//! margin, border and padding), and the [`Atomic`]s (inline-blocks, one `U+FFFC`
//! each whose advance is the margin box). The measure is a prefix sum over the
//! glyph advances plus those edges, so breaking works across element boundaries
//! and a line's width includes the boxes that open and close on it.
//! [`Prepared::line_runs`] returns, besides the glyph runs, where each edge and
//! each glyph's room fell, which is what `crate::inline` builds the inline-box
//! fragments from. Edges follow the *run's* direction: a left-to-right span
//! around right-to-left text has its start edge at the visual right of that run.
//! `font-weight`, `font-style` and `font-family` select between faces, and there
//! is one face (Ahem), so a bold or italic span is the same shapes as plain text.
//!
//! # Integer arithmetic, deliberately
//!
//! No floating point: `cargo xtask layout` forbids it in this crate, and "the
//! box tree must be identical on repeat runs" is a Phase 6 gate item. Widths are
//! prefix sums of per-glyph `Au` advances, so the measure of any byte range is
//! one subtraction.

use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::OnceLock;

use app_units::Au;
use px_dom::NodeId;
use px_text::bidi::{self, BaseDirection};
use px_text::emoji;
use px_text::linebreak::{self, Kind, Opportunity, Options};
use px_text::shaper::{Direction, HarfrustShaper, ShapeInput, Shaper, font_units_to_au};
use px_text::sysfonts::GenericFamily;
use px_text::{Font, FontId, FontRegistry};
use style::font_metrics::FontMetrics;
use style::properties::ComputedValues;
use style::properties::style_structs;
use style::values::CSSFloat;
use style::values::computed::CSSPixelLength;
use style::values::computed::font::QueryFontMetricsFlags;

use crate::features::Features;
use crate::fontset::{self, Cand, ChainId, FaceStyle, Want};
use crate::fragment::GlyphPos;
use crate::geom::{au, px};
use crate::indent::Indent;

pub use px_text::linebreak::WhiteSpace;

/// The fonts layout can use: a registry and a shaper per registered font.
struct Fonts {
    registry: FontRegistry,
    shapers: Vec<Option<HarfrustShaper>>,
}

fn fonts() -> &'static Fonts {
    static FONTS: OnceLock<Fonts> = OnceLock::new();
    FONTS.get_or_init(|| {
        // The bundled set only (Ahem, then the Noto faces): never system fonts.
        let registry = FontRegistry::with_bundled()
            .or_else(|_| FontRegistry::with_ahem())
            .unwrap_or_default();
        let shapers = (0..registry.len())
            .map(|i| {
                let id = FontId(u32::try_from(i).unwrap_or(u32::MAX));
                let font = registry.get(id)?;
                HarfrustShaper::new(font.bytes().clone(), 0).ok()
            })
            .collect();
        Fonts { registry, shapers }
    })
}

/// The family names of the registry layout resolves from, in id order. A test
/// pins that these are exactly the bundled set (no system fonts).
#[must_use]
pub fn registered_families() -> Vec<&'static str> {
    fonts().registry.families().collect()
}

/// The font a `font-family` list resolves to. See the module documentation for
/// the policy: the first listed family the registry has, else the first
/// registered font (Ahem).
#[must_use]
pub fn resolve_font<'a>(families: impl IntoIterator<Item = &'a str>) -> FontId {
    let f = fonts();
    for name in families {
        if let Some(id) = f.registry.resolve(name) {
            return id;
        }
    }
    if web_fallback()
        && let Some(id) = f.registry.resolve("Noto Sans")
    {
        return id;
    }
    FontId(0)
}

static WEB_FALLBACK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Opt in to the browser policy for real web pages: a family list that names no
/// registered face (an unknown family, `sans-serif`, the initial value) resolves
/// to the bundled Noto Sans instead of Ahem. The default (off) is the
/// conformance policy above, which WPT expectations depend on. A browser binary
/// turns it on once at startup; it is process-wide.
pub fn set_web_fallback(on: bool) {
    WEB_FALLBACK.store(on, std::sync::atomic::Ordering::Relaxed);
}

fn web_fallback() -> bool {
    WEB_FALLBACK.load(std::sync::atomic::Ordering::Relaxed)
}

/// The generic family keyword as `px-text`'s enum, for the six this engine maps.
fn generic_of(g: style::values::computed::font::GenericFontFamily) -> Option<GenericFamily> {
    use style::values::computed::font::GenericFontFamily as G;
    match g {
        G::Serif => Some(GenericFamily::Serif),
        G::SansSerif => Some(GenericFamily::SansSerif),
        G::Monospace => Some(GenericFamily::Monospace),
        G::Cursive => Some(GenericFamily::Cursive),
        G::Fantasy => Some(GenericFamily::Fantasy),
        G::SystemUi => Some(GenericFamily::SystemUi),
        _ => None,
    }
}

/// The generic family that a font most systems have is an example of, for a page that
/// names it and nothing else that is here.
pub(crate) fn stands_for(name: &str) -> Option<GenericFamily> {
    let is = |names: &[&str]| names.iter().any(|n| n.eq_ignore_ascii_case(name));
    if is(&[
        "Arial",
        "Helvetica",
        "Helvetica Neue",
        "Verdana",
        "Tahoma",
        "Trebuchet MS",
        "Geneva",
        "Lucida Grande",
        "Lucida Sans Unicode",
        "Calibri",
        "Segoe UI",
        "Roboto",
        "Open Sans",
    ]) {
        Some(GenericFamily::SansSerif)
    } else if is(&[
        "Times",
        "Times New Roman",
        "Georgia",
        "Garamond",
        "Palatino",
        "Palatino Linotype",
        "Book Antiqua",
        "Cambria",
    ]) {
        Some(GenericFamily::Serif)
    } else if is(&[
        "Courier",
        "Courier New",
        "Consolas",
        "Menlo",
        "Monaco",
        "SF Mono",
        "Lucida Console",
        "Andale Mono",
    ]) {
        Some(GenericFamily::Monospace)
    } else if is(&["-apple-system", "BlinkMacSystemFont"]) {
        Some(GenericFamily::SystemUi)
    } else {
        None
    }
}

/// What is there when nothing else is, for a page of the web.
pub(crate) fn bundled() -> Option<FontId> {
    web_fallback().then(|| resolve_font(std::iter::empty()))
}

/// What a style asks of whatever font it gets, and whether one without an italic may be leant
/// over for it.
fn want_of(style: &style_structs::Font, leans: bool) -> Want {
    use style::values::computed::font::FontStyle as S;
    let milli = |v: style::values::CSSFloat| (v * 1000.0).round() as i32;
    let slope = match style.clone_font_style() {
        s if s == S::NORMAL => FaceStyle::Normal,
        s if s == S::ITALIC => FaceStyle::Italic,
        _ => FaceStyle::Oblique,
    };
    use style::values::computed::font::FontSynthesis;
    let settings = style.clone_font_variation_settings();
    let auto =
        style.clone_font_optical_sizing() == style::computed_values::font_optical_sizing::T::Auto;
    Want {
        stretch: milli(style.clone_font_stretch().to_percentage().0) * 100,
        size: auto.then(|| style.clone_font_size().computed_size().px().round() as i32),
        settings: settings
            .0
            .iter()
            .map(|s| (s.tag.0.to_be_bytes(), milli(s.value)))
            .collect(),
        synthesis: (
            style.clone_font_synthesis_weight() == FontSynthesis::Auto,
            leans,
        ),
        ..Want::new(milli(style.clone_font_weight().value()), slope)
    }
}

/// What text a page has, by the fonts it asks for. A control counts as one with whatever
/// can be typed on an English keyboard.
#[must_use]
pub fn font_uses(dom: px_css::view::Dom<'_>, arena: &px_dom::Arena) -> Vec<fontset::Use> {
    let mut out: Vec<fontset::Use> = Vec::new();
    for id in arena.descendants(arena.document()) {
        let Some(node) = arena.get(id) else { continue };
        let (of, text) = if let Some(text) = node.text() {
            (node.parent(), Some(text))
        } else if let Some(name) = node.element_name() {
            if !matches!(&*name.local, "input" | "textarea" | "select") {
                continue;
            }
            (Some(id), None)
        } else {
            continue;
        };
        if text.is_some_and(|t| t.trim_ascii().is_empty()) {
            continue;
        }
        let Some(style) = of.and_then(|n| crate::block::computed_style(dom, n)) else {
            continue;
        };
        if style.clone_display().is_none() {
            continue;
        }
        let families: Vec<String> = style
            .clone_font_family()
            .families
            .iter()
            .filter_map(|f| match f {
                style::values::computed::font::SingleFontFamily::FamilyName(n) => {
                    Some(n.name.to_ascii_lowercase().to_string())
                }
                style::values::computed::font::SingleFontFamily::Generic(_) => None,
            })
            .collect();
        if families.is_empty() {
            continue;
        }
        let want = want_of(style.get_font(), true);
        let same = |u: &&mut fontset::Use| {
            let of = |w: &Want| (w.weight, w.style, w.stretch);
            of(&u.want) == of(&want) && u.families == families
        };
        let at = match out.iter_mut().find(same) {
            Some(at) => at,
            None => {
                out.push(fontset::Use {
                    families,
                    want,
                    chars: BTreeSet::new(),
                });
                let Some(at) = out.last_mut() else { continue };
                at
            }
        };
        match text {
            Some(text) => at.chars.extend(text.chars().filter(|c| !c.is_control())),
            None => at.chars.extend(' '..='~'),
        }
    }
    out
}

/// Resolve `style`'s `font-family` list to the primary face and the chain.
///
/// In list order, a family name is looked up first among the page's `@font-face`
/// rules (weight and style matched, see [`crate::fontset`]), then in the bundled
/// registry; a generic family is looked up in the page's overrides, then in the
/// faces installed for this machine ([`fontset::set_system_generic`]). A name or
/// generic nothing provides is skipped. Nothing found at all is the policy of
/// [`resolve_font`] (Ahem, or Noto Sans with the web fallback on). The chain is
/// left empty when it would hold exactly one bundled face, so a page that never
/// uses a web font or an installed generic is laid out exactly as it was before
/// either existed.
fn resolve_family(style: &style_structs::Font, leans: bool) -> (FontId, ChainId) {
    use style::values::computed::font::SingleFontFamily as F;
    let family = style.clone_font_family();
    let want = want_of(style, leans);
    let own = |id: FontId| Cand {
        // What is bundled is one weight, and tests rely on it being drawn as it is.
        font: if web_fallback() {
            fontset::wear(
                id,
                &fontset::Meant::new((400_000, 400_000), FaceStyle::Normal),
                &want,
            )
        } else {
            id
        },
        ranges: None,
    };
    let page = fontset::current_page_fonts();
    let f = fonts();
    let mut chain: Vec<Cand> = Vec::new();
    for item in family.families.iter() {
        match item {
            F::FamilyName(n) => {
                let name = n.name.to_string();
                let web = page
                    .as_ref()
                    .map(|p| p.candidates(&name, &want))
                    .unwrap_or_default();
                if !web.is_empty() {
                    chain.extend(web);
                } else if let Some(id) = f.registry.resolve(&name) {
                    chain.push(own(id));
                }
            }
            F::Generic(g) => {
                let id = generic_of(*g).and_then(|g| fontset::resolve_generic(g, &want));
                if let Some(id) = id {
                    chain.push(Cand {
                        font: id,
                        ranges: None,
                    });
                }
            }
        }
    }
    if chain.is_empty() {
        // Everybody's names for what a generic is here. They are taken from this table
        // and never looked up, so a page learns nothing about the machine from them.
        let like = family.families.iter().find_map(|item| match item {
            F::FamilyName(n) => stands_for(n.name.as_ref()),
            F::Generic(_) => None,
        });
        let like = like.or(web_fallback().then_some(GenericFamily::SansSerif));
        if let Some(id) = like.and_then(|g| fontset::resolve_generic(g, &want)) {
            chain.push(Cand {
                font: id,
                ranges: None,
            });
        }
    }
    if chain.is_empty() && web_fallback() {
        chain.push(own(resolve_font(std::iter::empty())));
    }
    let font = chain
        .first()
        .map_or_else(|| resolve_font(std::iter::empty()), |c| c.font);
    let plain = chain
        .iter()
        .all(|c| c.ranges.is_none() && c.font.0 < fontset::WEB_BASE)
        && chain.len() <= 1;
    (
        font,
        if plain {
            ChainId::NONE
        } else {
            fontset::intern_chain(chain)
        },
    )
}

/// The value of `text-align`, with `start` and `end` already resolved against
/// `direction` by [`TextStyle::of`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Align {
    /// Lines start at the left edge.
    Left,
    /// Lines end at the right edge.
    Right,
    /// Lines are centred.
    Center,
    /// Lines other than the last (and than one ended by a forced break) are
    /// stretched to the available width by widening spaces; the others align to
    /// the start edge of `direction`.
    Justify,
}

/// Everything layout reads from computed style to measure and break text.
///
/// Plain `Copy` data, so it travels in the same places `font_size: Au` used to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextStyle {
    /// The resolved font: the first face of [`TextStyle::chain`], or the registry's
    /// default when the chain is empty.
    pub font: FontId,
    /// Every face the `font-family` list named, in order, with web fonts matched
    /// against `font-weight` and `font-style` (see [`crate::fontset`]); per
    /// character, layout takes the first that allows and maps it. Empty when the
    /// list named only bundled faces (or none).
    pub chain: ChainId,
    /// `font-size`.
    pub size: Au,
    /// The used `line-height`.
    pub line_height: Au,
    /// `white-space`, `overflow-wrap`, `word-break`, `line-break`, `hyphens`.
    pub breaking: Options,
    /// `direction: rtl`.
    pub rtl: bool,
    /// `unicode-bidi: plaintext`: the paragraph direction comes from the text.
    pub plaintext: bool,
    /// `text-align`.
    pub align: Align,
    /// `text-align-last`, where it says another thing.
    pub align_last: Option<Align>,
    /// `tab-size`.
    pub tab: Tab,
    /// What is asked of the features of the font.
    pub features: Features,
    /// `letter-spacing`, added after every glyph; zero for `normal`.
    pub letter_spacing: Au,
    /// `word-spacing`, added to every word separator (U+0020 and U+00A0).
    pub word_spacing: Au,
    /// `text-transform`'s case mapping, applied when the run's text is built.
    pub transform: Transform,
    /// `font-variant-caps: small-caps`: small letters are capitals of a smaller size,
    /// whatever the font has of its own.
    pub small_caps: bool,
    /// Bold and italic, for the characters another font has to be found for.
    pub heavy: bool,
    /// `text-wrap: balance`: its lines are about as long as each other.
    pub balance: bool,
    pub slanted: bool,
}

impl TextStyle {
    /// The parts of a text, by the byte each begins at, and how each is written: small
    /// capitals are not of the size that the rest is.
    pub(crate) fn parts(self, raw: &str) -> Vec<(usize, TextStyle)> {
        if !self.small_caps || self.transform == Transform::Uppercase {
            return vec![(0, self)];
        }
        let small = Self {
            size: self.size * 4 / 5,
            transform: Transform::Uppercase,
            ..self
        };
        let mut out: Vec<(usize, TextStyle)> = Vec::new();
        for (i, c) in raw.char_indices() {
            let style = if c.is_lowercase() { small } else { self };
            if out.last().is_none_or(|(_, s)| *s != style) {
                out.push((i, style));
            }
        }
        out
    }
}

/// The case mapping of `text-transform` (`full-width` and `full-size-kana` are
/// not implemented).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Transform {
    /// `none`.
    #[default]
    None,
    /// `uppercase`.
    Uppercase,
    /// `lowercase`.
    Lowercase,
    /// `capitalize`.
    Capitalize,
}

impl Transform {
    /// Map `raw`. `prev` is the character before it in the same run, which
    /// decides whether the first letter of `raw` starts a word.
    #[must_use]
    pub fn apply(self, raw: &str, prev: Option<char>) -> String {
        match self {
            Transform::None => raw.to_owned(),
            Transform::Uppercase => raw.to_uppercase(),
            Transform::Lowercase => raw.to_lowercase(),
            Transform::Capitalize => {
                let mut out = String::with_capacity(raw.len());
                // A letter starts a word unless a letter, digit or (inside a
                // word) an apostrophe comes right before it.
                let mut before = prev;
                let mut before_that: Option<char> = None;
                for c in raw.chars() {
                    let inside = before.is_some_and(|b| {
                        b.is_alphanumeric()
                            || (matches!(b, '\'' | '\u{2019}')
                                && before_that.is_some_and(char::is_alphanumeric))
                    });
                    if c.is_alphabetic() && !inside {
                        out.extend(c.to_uppercase());
                    } else {
                        out.push(c);
                    }
                    before_that = before;
                    before = Some(c);
                }
                out
            }
        }
    }
}

/// Which of `text-decoration`'s lines apply to a stretch of text, each with the
/// element whose `text-decoration-color` draws it: the innermost element, among
/// the box and the in-flow ancestors it propagates from, that declared it
/// (CSS Text Decoration 3, section 2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Deco {
    /// `underline`.
    pub under: Option<NodeId>,
    /// `overline`.
    pub over: Option<NodeId>,
    /// `line-through`.
    pub through: Option<NodeId>,
    /// Whether the text is aligned to the line box's edge rather than a baseline
    /// (`vertical-align: top | bottom` on it or an ancestor).
    pub pin: Pin,
}

/// `vertical-align: top | bottom` on an inline box: the box and everything inside
/// it is one aligned subtree, placed against the line box once the line's height
/// is known. The number is the index of the subtree's root box in the run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pin {
    /// Aligned on the baseline.
    #[default]
    None,
    /// The subtree's top is the line's top.
    Top(usize),
    /// The subtree's bottom is the line's bottom.
    Bottom(usize),
}

impl Pin {
    /// The subtree this belongs to, if pinned.
    #[must_use]
    pub fn id(self) -> Option<usize> {
        match self {
            Pin::None => None,
            Pin::Top(i) | Pin::Bottom(i) => Some(i),
        }
    }

    /// How far a pinned box's baseline is raised, given the subtree's extent
    /// above and below the root's baseline and the line's own (`line_above` is the
    /// baseline's distance from the top, `line_below` from the bottom). Zero when
    /// not pinned.
    #[must_use]
    pub fn raise(self, extent: (Au, Au), line_above: Au, line_below: Au) -> Au {
        match self {
            Pin::None => Au(0),
            Pin::Top(_) => line_above - extent.0,
            Pin::Bottom(_) => extent.1 - line_below,
        }
    }
}

/// How far up a letter goes in a font, in the units of that.
fn top_of(font: &px_text::font::Font, letter: char) -> Option<i16> {
    let outline = font.outline(font.glyph_index(letter)?).ok()?;
    let (_, _, _, top) = outline.bounds()?;
    i16::try_from(top).ok().filter(|top| *top > 0)
}

/// Have the lengths that are given in letters go by the fonts that text is laid out in.
pub fn measure_letters() {
    px_css::letters::are_measured_by(letters_of);
}

/// See [`px_css::letters::Measure`].
fn letters_of(
    of: &style_structs::Font,
    size: CSSPixelLength,
    asked: QueryFontMetricsFlags,
) -> FontMetrics {
    let (first, chain) = resolve_family(of, true);
    let chain = fontset::chain(chain);
    // The width of a letter is that in the font that it is written in.
    let wide = |letter: char| {
        let all = chain.iter().filter(|c| c.allows(letter)).map(|c| c.font);
        all.chain([first]).find_map(|id| {
            let font = font_of(id)?;
            let units = font.advance(font.glyph_index(letter)?)?;
            Some(in_size(units.into(), font, size))
        })
    };
    let mut out = FontMetrics::default();
    if asked.contains(QueryFontMetricsFlags::NEEDS_CH) {
        out.zero_advance_measure = wide('0');
        return out;
    }
    if asked.contains(QueryFontMetricsFlags::NEEDS_IC) {
        out.ic_width = wide('\u{6C34}');
        return out;
    }
    if let Some(font) = font_of(first) {
        let high = |letter| Some(in_size(top_of(font, letter)?.into(), font, size));
        out.x_height = high('x');
        out.cap_height = high('H');
        out.ascent = in_size(font.ascent().into(), font, size);
    }
    out
}

fn in_size(units: i32, font: &px_text::font::Font, size: CSSPixelLength) -> CSSPixelLength {
    size * (units as CSSFloat / CSSFloat::from(font.units_per_em()))
}

impl Deco {
    /// Whether no line applies.
    #[must_use]
    pub fn is_none(&self) -> bool {
        self.under.is_none() && self.over.is_none() && self.through.is_none()
    }

    /// `self` with the lines `style` declares on `node` added, `node` winning.
    #[must_use]
    pub fn with(self, style: &ComputedValues, node: NodeId) -> Self {
        use style::values::specified::text::TextDecorationLine as L;
        let line = style.get_text().clone_text_decoration_line();
        let pick =
            |flag: L, old: Option<NodeId>| if line.contains(flag) { Some(node) } else { old };
        Deco {
            under: pick(L::UNDERLINE, self.under),
            over: pick(L::OVERLINE, self.over),
            through: pick(L::LINE_THROUGH, self.through),
            pin: self.pin,
        }
    }
}

impl TextStyle {
    /// The style of text with no element around it (the document node): 16px,
    /// every initial value.
    #[must_use]
    pub fn initial() -> Self {
        let mut s = TextStyle {
            font: FontId(0),
            chain: ChainId::NONE,
            size: px(16),
            line_height: Au(0),
            breaking: Options::default(),
            rtl: false,
            plaintext: false,
            align: Align::Left,
            align_last: None,
            tab: Tab::Spaces(8000),
            features: Features::NONE,
            letter_spacing: Au(0),
            word_spacing: Au(0),
            transform: Transform::None,
            small_caps: false,
            heavy: false,
            balance: false,
            slanted: false,
        };
        s.line_height = s.metrics().normal_line_height();
        s
    }

    /// Read the text properties out of `style`.
    #[must_use]
    pub fn of(style: &ComputedValues) -> Self {
        crate::pass::text_style(style, || Self::read(style))
    }

    fn read(style: &ComputedValues) -> Self {
        use style::computed_values::direction::T as Direction;
        use style::computed_values::unicode_bidi::T as UnicodeBidi;
        use style::values::generics::font::LineHeight;

        let size = Au::from(style.clone_font_size().computed_size());
        let leans = px_css::lacking::leans_without(style);
        let (font, chain) = resolve_family(style.get_font(), leans);

        let rtl = matches!(style.clone_direction(), Direction::Rtl);
        let plaintext = matches!(style.clone_unicode_bidi(), UnicodeBidi::Plaintext);
        let letter_spacing = style.clone_letter_spacing().0.to_used_value(size);

        let mut out = TextStyle {
            font,
            chain,
            size,
            line_height: Au(0),
            breaking: breaking_options(style),
            rtl,
            plaintext,
            align: align_of(style, rtl),
            align_last: align_last_of(style, rtl),
            tab: tab_of(style),
            features: Features::of(style, letter_spacing != Au(0)),
            letter_spacing,
            word_spacing: style.clone_word_spacing().to_used_value(size),
            transform: transform_of(style),
            small_caps: style.clone_font_variant_caps()
                == style::computed_values::font_variant_caps::T::SmallCaps,
            balance: px_css::lacking::balances(style),
            heavy: style.clone_font_weight().value() >= 600.0,
            slanted: style.clone_font_style() != style::values::computed::FontStyle::NORMAL,
        };
        out.line_height = match style.clone_line_height() {
            LineHeight::Normal => out.metrics().normal_line_height(),
            // A number is a multiplier of the font size. `scale_by` does the one
            // deterministic conversion inside `app_units`; nothing accumulates.
            LineHeight::Number(number) => size.scale_by(number.0),
            LineHeight::Length(length) => Au::from(length.0),
        };
        out
    }

    /// The x-height at this size: the top of the face's `x`, or half an em when
    /// it has none. `vertical-align: middle` uses it.
    #[must_use]
    pub fn x_height(&self) -> Au {
        let Some(font) = font_of(self.font) else {
            return self.size / 2;
        };
        let top = top_of(font, 'x');
        match top {
            Some(units) => au(font_units_to_au(
                i32::from(units),
                font.units_per_em(),
                self.size.0,
            )),
            None => self.size / 2,
        }
    }

    /// The font's vertical metrics at this size.
    #[must_use]
    pub fn metrics(&self) -> Metrics {
        let Some(font) = font_of(self.font) else {
            return Metrics::default();
        };
        let upem = font.units_per_em();
        let conv = |units: i16| au(font_units_to_au(i32::from(units), upem, self.size.0));
        Metrics {
            ascent: conv(font.ascent()),
            descent: conv(font.descent().saturating_neg()),
            line_gap: conv(font.line_gap()),
        }
    }
}

/// Whether a character is one that words are apart by (CSS Text 3, section 8.1).
fn parts_words(c: char) -> bool {
    matches!(
        c,
        ' ' | '\u{a0}' | '\u{1361}' | '\u{10100}' | '\u{10101}' | '\u{1039f}' | '\u{1091f}'
    )
}

/// Whether a character is a space of another width than the usual one, which does not
/// collapse with those next to it.
fn is_wide_space(c: char) -> bool {
    matches!(
        c,
        '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
    )
}

/// Whether a character says something of those around it and is not to be seen itself.
fn is_unseen(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}'
    )
}

fn transform_of(style: &ComputedValues) -> Transform {
    use style::values::specified::text::TextTransformCase as C;
    match style.clone_text_transform().case() {
        C::None => Transform::None,
        C::Uppercase => Transform::Uppercase,
        C::Lowercase => Transform::Lowercase,
        C::Capitalize => Transform::Capitalize,
    }
}

fn breaking_options(style: &ComputedValues) -> Options {
    use linebreak::{LineBreak, OverflowWrap, WordBreak};
    use style::computed_values::line_break::T as Lb;
    use style::computed_values::overflow_wrap::T as Ow;
    use style::computed_values::text_wrap_mode::T as Wrap;
    use style::computed_values::white_space_collapse::T as Collapse;
    use style::computed_values::word_break::T as Wb;

    let wrap = matches!(style.clone_text_wrap_mode(), Wrap::Wrap);
    let white_space = match (style.clone_white_space_collapse(), wrap) {
        (Collapse::Collapse, true) => WhiteSpace::Normal,
        (Collapse::Collapse, false) => WhiteSpace::Nowrap,
        (Collapse::Preserve, true) => WhiteSpace::PreWrap,
        (Collapse::Preserve, false) => WhiteSpace::Pre,
        (Collapse::PreserveBreaks, _) => WhiteSpace::PreLine,
        (Collapse::BreakSpaces, _) => WhiteSpace::BreakSpaces,
    };
    Options {
        line_break: match style.clone_line_break() {
            Lb::Auto => LineBreak::Auto,
            Lb::Loose => LineBreak::Loose,
            Lb::Normal => LineBreak::Normal,
            Lb::Strict => LineBreak::Strict,
            Lb::Anywhere => LineBreak::Anywhere,
        },
        word_break: match style.clone_word_break() {
            Wb::Normal => WordBreak::Normal,
            Wb::BreakAll => WordBreak::BreakAll,
            Wb::KeepAll => WordBreak::KeepAll,
        },
        overflow_wrap: match style.clone_overflow_wrap() {
            Ow::Normal => OverflowWrap::Normal,
            Ow::BreakWord => OverflowWrap::BreakWord,
            Ow::Anywhere => OverflowWrap::Anywhere,
        },
        white_space,
        hyphens: linebreak::Hyphens::Manual,
    }
}

fn align_of(style: &ComputedValues, rtl: bool) -> Align {
    use style::values::specified::text::TextAlignKeyword as K;
    // The computed value is the keyword; `match-parent` is resolved by stylo
    // against the parent already.
    let keyword = style.clone_text_align();
    match keyword {
        K::Left | K::MozLeft => Align::Left,
        K::Right | K::MozRight => Align::Right,
        K::Center | K::MozCenter => Align::Center,
        K::Justify => Align::Justify,
        K::Start => {
            if rtl {
                Align::Right
            } else {
                Align::Left
            }
        }
        K::End => {
            if rtl {
                Align::Left
            } else {
                Align::Right
            }
        }
    }
}

/// `text-align-last`, which is for the last line and for those that a break ends.
fn align_last_of(style: &ComputedValues, rtl: bool) -> Option<Align> {
    use style::values::specified::text::TextAlignLast as L;
    Some(match (style.clone_text_align_last(), rtl) {
        (L::Auto, _) => return None,
        (L::Left, _) | (L::Start, false) | (L::End, true) => Align::Left,
        (L::Right, _) | (L::End, false) | (L::Start, true) => Align::Right,
        (L::Center, _) => Align::Center,
        (L::Justify, _) => Align::Justify,
    })
}

/// `tab-size`: how far it is from one place that a tab goes to, to the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tab {
    /// As wide as so many thousandths of a space.
    Spaces(i32),
    Long(Au),
}

fn tab_of(style: &ComputedValues) -> Tab {
    use style::values::generics::length::LengthOrNumber as T;
    match style.clone_tab_size() {
        T::Number(n) => Tab::Spaces((n.0.clamp(0.0, 1000.0) * 1000.0).round() as i32),
        T::Length(l) => Tab::Long(l.0.into()),
    }
}

/// Where tabs go to in a paragraph (CSS Text 3, section 4.2).
#[derive(Clone, Copy, Debug, Default)]
struct Stops {
    /// How far they are from each other, counted from the side of the block.
    every: Au,
    /// A tab is at least so wide.
    least: Au,
}

impl Stops {
    /// Those of an element that says `tab`, in a block of this style.
    fn of(style: &TextStyle, tab: Tab) -> Self {
        let wide = |c: char| {
            let font = font_of(style.font)?;
            let advance = i32::from(font.advance(font.glyph_index(c)?)?);
            let units = font_units_to_au(advance, font.units_per_em(), style.size.0);
            Some(au(units))
        };
        let every = match tab {
            Tab::Long(every) => every,
            Tab::Spaces(n) => {
                let space = wide(' ').unwrap_or(style.size / 2);
                let Au(one) = space + style.letter_spacing + style.word_spacing;
                au(i32::try_from(i64::from(one) * i64::from(n) / 1000).unwrap_or(i32::MAX))
            }
        };
        let least = wide('0').unwrap_or(style.size / 2) / 2;
        Self { every, least }
    }

    /// How wide a tab is that begins `at` from the side of the block.
    fn wide(self, at: Au) -> Au {
        let (Au(at), Au(every), Au(least)) = (at, self.every, self.least);
        if every <= 0 {
            return Au(0);
        }
        let wide = every - at.rem_euclid(every);
        au(if wide < least {
            wide.saturating_add(every)
        } else {
            wide
        })
    }
}

/// A font's vertical metrics at a size, in app units.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Metrics {
    /// `hhea.ascender`, above the baseline.
    pub ascent: Au,
    /// `hhea.descender` negated: below the baseline, positive.
    pub descent: Au,
    /// `hhea.lineGap`.
    pub line_gap: Au,
}

impl Metrics {
    /// `line-height: normal`: ascent plus descent plus line gap (CSS Inline 3,
    /// section 4.1: the font's own recommended line spacing).
    #[must_use]
    pub fn normal_line_height(&self) -> Au {
        self.ascent + self.descent + self.line_gap
    }

    /// The distance from the top of a line box `line_height` tall to the
    /// baseline of text in this font. The content area (ascent plus descent) is
    /// centred in the line box: half-leading goes above and below (CSS Inline 3,
    /// section 4.1). An odd leading puts the extra app unit below.
    #[must_use]
    pub fn baseline_in(&self, line_height: Au) -> Au {
        let leading = line_height - (self.ascent + self.descent);
        self.ascent + leading / 2
    }
}

/// A stretch of a paragraph's text drawn with one element's style.
///
/// The ranges handed to [`Prepared::paragraph`] tile the text in order; each one
/// is shaped on its own, with its own font and size, and its `node` is the
/// element whose `color` paints the glyphs.
#[derive(Clone, Copy, Debug)]
pub struct StyleRange {
    /// First byte.
    pub start: usize,
    /// One past the last byte.
    pub end: usize,
    /// The text style of the element the text belongs to.
    pub style: TextStyle,
    /// That element.
    pub node: Option<NodeId>,
    /// How far the text is raised above the line's baseline by `vertical-align`
    /// (`sub`, `super`, a length or percentage), the sum over its inline
    /// ancestors. Negative lowers.
    pub raise: Au,
    /// The `text-decoration` lines drawn over this text.
    pub deco: Deco,
    /// How far to the right and down it is drawn from its place in the line, which stays as it
    /// is (`position: relative`).
    pub moved: (Au, Au),
}

/// The start or end edge of an inline box: its margin, border and padding on
/// that side, which take room on the line.
///
/// Edges are given in document order (so at one offset, ends of inner boxes come
/// before ends of outer ones, and starts of outer boxes before inner ones). An
/// open edge sits immediately before the character at `offset`, a close edge
/// immediately after the character before it.
#[derive(Clone, Copy, Debug)]
pub struct Edge {
    /// The byte offset in the paragraph text.
    pub offset: usize,
    /// A start edge (`true`) or an end edge.
    pub open: bool,
    /// Margin plus border plus padding on this side.
    pub width: Au,
    /// The margin alone: the part outside the border box.
    pub outer: Au,
    /// Which inline box this belongs to, for the caller.
    pub owner: usize,
    /// How the text in it breaks.
    pub breaking: Options,
    /// It is a place where a line may end (`<wbr>`).
    pub gives: bool,
}

/// An atomic inline (an `inline-block`): one object character in the text whose
/// advance is the margin box's width.
#[derive(Clone, Copy, Debug)]
pub struct Atomic {
    /// The byte offset of its `U+FFFC` in the paragraph text.
    pub offset: usize,
    /// The margin box's inline size.
    pub width: Au,
}

/// The character that stands for an atomic inline in a paragraph's text.
pub const OBJECT: char = '\u{fffc}';

/// One shaped glyph, with the advance already in app units.
#[derive(Clone, Copy, Debug)]
struct Glyph {
    /// The face the glyph id belongs to (per-character fallback can change it
    /// within a line).
    font: FontId,
    id: u32,
    /// Byte offset in the whole text of the glyph's cluster.
    cluster: usize,
    /// One past the cluster's last byte.
    end: usize,
    advance: Au,
    x_offset: Au,
    y_offset: Au,
    /// The glyph stands for an atomic inline: advance, draw nothing.
    atomic: bool,
}

/// One bidi run, cut at style boundaries, shaped.
#[derive(Debug)]
struct ShapedRun {
    range: std::ops::Range<usize>,
    rtl: bool,
    /// Index into the paragraph's style ranges.
    style: usize,
    /// Visual order, left to right, as the shaper returns them.
    glyphs: Vec<Glyph>,
}

const SOFT_HYPHEN: char = '\u{ad}';

/// Text prepared for measuring and breaking: shaped, with a prefix sum of
/// advances and the break opportunities.
pub struct Prepared<'a> {
    text: &'a str,
    style: TextStyle,
    ranges: Vec<StyleRange>,
    edges: Vec<Edge>,
    bidi: Option<bidi::Runs<'a>>,
    measured: Rc<Measured>,
}

/// What measuring a paragraph comes to, which is the same whenever the same words are
/// measured in the same styles.
#[derive(Debug)]
struct Measured {
    runs: Vec<ShapedRun>,
    /// `prefix[i]` is the sum of the advances of glyphs whose cluster starts
    /// before byte `i`, plus the open edges before it. Length is `text.len() + 1`.
    prefix: Vec<Au>,
    /// `close_prefix[i]` is the sum of the close edges at offsets up to and
    /// including `i`.
    close_prefix: Vec<Au>,
    opps: Vec<Opportunity>,
    hyphen: Option<(u32, Au)>,
    /// Where there is a tab, in order, and where it goes to.
    tabs: Vec<(usize, Stops)>,
}

mod breaks;
mod memo;

pub(crate) use memo::{begin_pass, end_pass};

/// A script tag for a run, from its first character that says anything.
fn script_of(text: &str) -> px_text::shaper::Script {
    use px_text::shaper::Script;
    for c in text.chars() {
        let u = u32::from(c);
        let s = match u {
            0x0590..=0x05FF | 0xFB1D..=0xFB4F => Script::HEBREW,
            0x0600..=0x06FF
            | 0x0750..=0x077F
            | 0x08A0..=0x08FF
            | 0xFB50..=0xFDFF
            | 0xFE70..=0xFEFF => Script::ARABIC,
            0x0900..=0x097F => Script::DEVANAGARI,
            0x0E00..=0x0E7F => Script::THAI,
            0x0400..=0x052F => Script::CYRILLIC,
            0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF => Script::HAN,
            _ if c.is_alphabetic() => Script::LATIN,
            _ => continue,
        };
        return s;
    }
    Script::COMMON
}

/// Whether the face `id` maps `c` (bundled or web).
fn covers(id: FontId, c: char) -> bool {
    font_of(id).is_some_and(|f| f.glyph_index(c).is_some())
}

/// Characters that stay in the current face when it maps them: they carry no
/// script of their own, and splitting a run at every space would only cost
/// shaping context.
fn is_weak(c: char) -> bool {
    c.is_whitespace() || c.is_ascii_punctuation() || c.is_ascii_digit()
}

/// Characters that shape what is beside them and draw nothing (joiners, direction marks,
/// variation selectors): they go with the face before them, whether it has them or not.
fn is_invisible(c: char) -> bool {
    matches!(u32::from(c),
        0xAD | 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x206F | 0xFE00..=0xFE0F | 0xFEFF
            | 0xE_0100..=0xE_01EF)
}

/// The face to draw `c` with where `primary` is what the text is in: the first that has
/// it of that one, the bundled ones and what [`fontset::fallback`] finds; `primary` if
/// none has. `None` for a character that draws nothing.
#[must_use]
pub fn face_for(primary: FontId, c: char) -> Option<FontId> {
    if is_invisible(c) {
        return None;
    }
    if covers(primary, c) {
        return Some(primary);
    }
    let bundled = fonts().registry.fallback_for(c, &[]);
    bundled
        .or_else(|| fontset::fallback(c, false, false))
        .or(Some(primary))
}

/// What every font of emoji has.
const EMOJI: char = '\u{1F600}';

/// Split `text` into maximal ranges drawn by one face (per-character fallback).
///
/// The rule, pure and deterministic. With no chain (bundled faces only): start in
/// `primary`; a character the current face maps stays in it (so spaces, digits
/// and marks do not fragment a run); otherwise `primary` if it maps the
/// character; otherwise the registry's `fallback_for(c, &[])` (Noto Sans first,
/// then Hebrew, Arabic, Devanagari); otherwise what [`fontset::fallback`] finds, which
/// is nothing unless a browser installed it; otherwise `primary` again, which draws
/// `.notdef`. With a chain (web fonts, installed generics): a weak character
/// (space, ASCII punctuation, digit) stays in the current face when that face
/// maps it and a candidate for it allows it by `unicode-range`; any other
/// character goes to the first candidate that allows and maps it, and failing
/// that to the same fallback as above. **Ahem is exempt**: it is the test font,
/// WPT names it explicitly and expects its own box for every character, so a
/// primary of Ahem is never split. **Emoji** go, each as a whole, to the first of these with
/// colours of its own that has them.
fn split_by_font(
    registry: &FontRegistry,
    style: &TextStyle,
    chain: &[Cand],
    text: &str,
) -> Vec<(std::ops::Range<usize>, FontId)> {
    let primary = style.font;
    let mut out: Vec<(std::ops::Range<usize>, FontId)> = Vec::new();
    if registry.family(primary) == Some("Ahem") {
        out.push((0..text.len(), primary));
        return out;
    }
    let allows =
        |id: FontId, c: char| covers(id, c) && chain.iter().any(|k| k.font == id && k.allows(c));
    let elsewhere = |c: char| {
        registry
            .fallback_for(c, &[])
            .or_else(|| fontset::fallback(c, style.heavy, style.slanted))
            .unwrap_or(primary)
    };
    let coloured =
        |id: FontId, c: char| covers(id, c) && font_of(id).is_some_and(|f| f.has_colours());
    let mut cur = primary;
    // Up to where an emoji goes, which is one picture of several characters.
    let mut whole = 0;
    for (i, c) in text.char_indices() {
        if i < whole {
            continue;
        }
        if let Some(len) = text.get(i..).and_then(emoji::sequence) {
            let own = chain.iter().filter(|k| k.allows(c)).map(|k| k.font);
            let known = own.chain([primary]).find(|id| coloured(*id, c));
            let any = || fontset::fallback(EMOJI, false, false);
            if let Some(face) = known.or_else(any).filter(|id| coloured(*id, c)) {
                whole = i + len;
                match out.last_mut() {
                    Some((range, font)) if *font == face => range.end = whole,
                    _ => out.push((i..whole, face)),
                }
                continue;
            }
        }
        let stay = if is_invisible(c) {
            true
        } else if chain.is_empty() {
            covers(cur, c)
        } else {
            is_weak(c) && (allows(cur, c) || (cur == primary && covers(cur, c)))
        };
        if !stay {
            cur = if chain.is_empty() {
                if covers(primary, c) {
                    primary
                } else {
                    elsewhere(c)
                }
            } else if let Some(k) = chain.iter().find(|k| k.allows(c) && covers(k.font, c)) {
                k.font
            } else if covers(primary, c) {
                primary
            } else {
                elsewhere(c)
            };
        }
        let end = i + c.len_utf8();
        match out.last_mut() {
            Some((range, font)) if *font == cur => range.end = end,
            _ => out.push((i..end, cur)),
        }
    }
    out
}

/// Shape the bytes `piece` of `text` as one directional run in `style`'s font
/// (and, for a face other than Ahem, the fallback faces its characters need).
fn shape_piece(
    text: &str,
    piece: std::ops::Range<usize>,
    rtl: bool,
    style: &TextStyle,
    atomics: &[Atomic],
) -> Option<(std::ops::Range<usize>, Vec<Glyph>)> {
    let f = fonts();
    // The primary face must exist; fallback faces are looked up per segment.
    font_of(style.font)?;
    let chain = fontset::chain(style.chain);
    let features = style.features.list();
    let size = style.size.0;
    let slice = text.get(piece.clone())?;
    // The shaper turns the brackets of what is read from the right (UAX 9, rule L4).
    // Per face segment, in logical order; each in the shaper's visual order.
    let mut segments: Vec<Vec<Glyph>> = Vec::new();
    // One shaping call per (directional run, element, face): per-character
    // fallback splits the piece where the face changes.
    for (seg, seg_font) in split_by_font(&f.registry, style, &chain, slice) {
        let Some(seg_text) = slice.get(seg.clone()) else {
            continue;
        };
        let (Some(sfont), Some(sshaper)) = (font_of(seg_font), shaper_of(seg_font)) else {
            continue;
        };
        let upem = sfont.units_per_em();
        // A tab is not to be seen, and how wide it is goes by where it is on its line.
        let spaced = if seg_text.contains('\t') {
            std::borrow::Cow::Owned(seg_text.replace('\t', " "))
        } else {
            std::borrow::Cow::Borrowed(seg_text)
        };
        let input = ShapeInput {
            text: &spaced,
            script: script_of(seg_text),
            language: None,
            direction: if rtl {
                Direction::RightToLeft
            } else {
                Direction::LeftToRight
            },
            features: &features,
        };
        let Ok(out) = sshaper.shape(&input) else {
            continue;
        };
        let base = piece.start + seg.start;
        segments.push(
            out.glyphs
                .iter()
                .enumerate()
                .map(|(i, g)| {
                    let before = i.checked_sub(1).and_then(|i| out.glyphs.get(i));
                    let first = before.is_none_or(|b| b.cluster != g.cluster);
                    let cluster = base + usize::try_from(g.cluster).unwrap_or(0);
                    let atomic = atomics.binary_search_by_key(&cluster, |a| a.offset).ok();
                    let atomic = atomic.filter(|_| first);
                    // `letter-spacing` follows every glyph and `word-spacing` every
                    // word separator; an atomic inline is neither.
                    let from = seg_text
                        .get(usize::try_from(g.cluster).unwrap_or(usize::MAX)..)
                        .and_then(|t| t.chars().next());
                    // Not after a part of a letter, nor after what is not seen (CSS Text 3,
                    // section 8.2).
                    let more = out
                        .glyphs
                        .get(i + 1)
                        .is_some_and(|n| n.cluster == g.cluster);
                    let from = from.filter(|c| *c != OBJECT);
                    let spacing = if from.is_none_or(is_unseen) || more {
                        Au(0)
                    } else if from.is_some_and(parts_words) {
                        style.letter_spacing + style.word_spacing
                    } else {
                        style.letter_spacing
                    };
                    Glyph {
                        font: seg_font,
                        id: g.glyph_id,
                        cluster,
                        end: piece.end,
                        advance: match atomic.and_then(|i| atomics.get(i)) {
                            Some(a) => a.width,
                            None => {
                                if from == Some('\t') {
                                    Au(0)
                                } else {
                                    au(font_units_to_au(g.x_advance, upem, size)) + spacing
                                }
                            }
                        },
                        x_offset: au(font_units_to_au(g.x_offset, upem, size)),
                        y_offset: au(font_units_to_au(g.y_offset, upem, size)),
                        atomic: atomic.is_some(),
                    }
                })
                .collect(),
        );
    }
    // Visual order, left to right: a right-to-left piece draws its last segment
    // first.
    if rtl {
        segments.reverse();
    }
    let mut glyphs: Vec<Glyph> = segments.into_iter().flatten().collect();
    if glyphs.is_empty() {
        return None;
    }
    // A cluster ends where the next one (in logical order) begins.
    let mut starts: Vec<usize> = glyphs.iter().map(|g| g.cluster).collect();
    starts.sort_unstable();
    starts.dedup();
    for g in &mut glyphs {
        let i = starts.partition_point(|s| *s <= g.cluster);
        g.end = starts.get(i).copied().unwrap_or(piece.end);
    }
    Some((piece, glyphs))
}

/// A paragraph to measure: see [`Prepared::paragraph`].
struct Asked<'a> {
    text: &'a str,
    style: &'a TextStyle,
    ranges: &'a [StyleRange],
    edges: &'a [Edge],
    atomics: &'a [Atomic],
}

impl Asked<'_> {
    /// Shape it in its runs of one direction.
    fn measure(&self, logical: Vec<bidi::Run>) -> Measured {
        let Asked {
            text,
            style,
            ranges,
            edges,
            atomics,
        } = *self;
        let font = font_of(style.font);
        let mut runs = Vec::with_capacity(logical.len());
        for run in logical {
            let rtl = run.is_rtl();
            // The style ranges this directional run crosses, found by binary
            // search so a paragraph of many spans costs its length, not its
            // length times its span count.
            let first = ranges.partition_point(|r| r.end <= run.range.start);
            for (k, sr) in ranges.iter().enumerate().skip(first) {
                if sr.start >= run.range.end {
                    break;
                }
                let piece = sr.start.max(run.range.start)..sr.end.min(run.range.end);
                if piece.start >= piece.end {
                    continue;
                }
                let Some((range, glyphs)) = shape_piece(text, piece, rtl, &sr.style, atomics)
                else {
                    continue;
                };
                runs.push(ShapedRun {
                    range,
                    rtl,
                    style: k,
                    glyphs,
                });
            }
        }

        // Prefix sums. A soft hyphen is invisible unless a line ends on it, so it
        // advances nothing here; a line that does end on it adds the hyphen's
        // width back (`hyphen_advance`).
        let mut at = vec![Au(0); text.len() + 1];
        for run in &runs {
            for g in &run.glyphs {
                let soft = text
                    .get(g.cluster..)
                    .and_then(|s| s.chars().next())
                    .is_some_and(|c| c == SOFT_HYPHEN);
                if !soft && let Some(slot) = at.get_mut(g.cluster) {
                    *slot += g.advance;
                }
            }
        }
        let mut closes = vec![Au(0); text.len() + 1];
        for e in edges {
            let slot = if e.open { &mut at } else { &mut closes };
            if let Some(s) = slot.get_mut(e.offset) {
                *s += e.width;
            }
        }
        let mut prefix = Vec::with_capacity(text.len() + 1);
        let mut sum = Au(0);
        prefix.push(sum);
        for slot in at.iter().take(text.len()) {
            sum += *slot;
            prefix.push(sum);
        }
        let mut close_prefix = Vec::with_capacity(text.len() + 1);
        let mut sum = Au(0);
        for slot in &closes {
            sum += *slot;
            close_prefix.push(sum);
        }

        let hyphen = font.and_then(|font| {
            let id = font.glyph_index('-')?;
            let adv = font.advance(id)?;
            let upem = font.units_per_em();
            Some((
                u32::from(id),
                au(font_units_to_au(i32::from(adv), upem, style.size.0)),
            ))
        });

        let opps = breaks::of(self);
        let mut tabs: Vec<(usize, Stops)> = Vec::new();
        let mut last = None;
        for (at, _) in text.match_indices('\t') {
            let of = ranges.get(ranges.partition_point(|r| r.end <= at));
            let tab = of.map_or(style.tab, |r| r.style.tab);
            let stops = match last {
                Some((t, stops)) if t == tab => stops,
                _ => Stops::of(style, tab),
            };
            last = Some((tab, stops));
            tabs.push((at, stops));
        }

        Measured {
            runs,
            prefix,
            close_prefix,
            opps,
            hyphen,
            tabs,
        }
    }
}

impl<'a> Prepared<'a> {
    /// Shape `text` (already white-space processed) in one style and find its
    /// break opportunities.
    #[must_use]
    pub fn new(text: &'a str, style: TextStyle) -> Self {
        Self::paragraph(text, style, &[], &[], &[])
    }

    /// Shape a paragraph of several styles.
    ///
    /// `ranges` tile `text` (empty means all of it in `style`); `style` is the
    /// block container's, and decides the paragraph direction, `white-space` and
    /// the breaking options for the whole paragraph. Bidi is resolved over the
    /// whole text and each directional run is then cut at style boundaries, so a
    /// span in the middle of a Hebrew phrase does not split the paragraph's
    /// reordering. Line breaking sees the concatenated text, so a break may fall
    /// at a span boundary. `edges` and `atomics` (sorted by offset) add
    /// inline-box edge widths and object advances to the measure.
    #[must_use]
    pub fn paragraph(
        text: &'a str,
        style: TextStyle,
        ranges: &[StyleRange],
        edges: &[Edge],
        atomics: &[Atomic],
    ) -> Self {
        let needs_bidi = style.rtl || style.plaintext || !text.is_ascii();
        let analysis = needs_bidi.then(|| {
            bidi::analyze(
                text,
                if style.plaintext {
                    BaseDirection::Auto
                } else if style.rtl {
                    BaseDirection::Rtl
                } else {
                    BaseDirection::Ltr
                },
            )
        });
        let ranges: Vec<StyleRange> = if ranges.is_empty() {
            vec![StyleRange {
                start: 0,
                end: text.len(),
                style,
                node: None,
                raise: Au(0),
                deco: Deco::default(),
                moved: (Au(0), Au(0)),
            }]
        } else {
            ranges.to_vec()
        };

        let asked = Asked {
            text,
            style: &style,
            ranges: &ranges,
            edges,
            atomics,
        };
        let measured = memo::of(&asked, || {
            let logical = match &analysis {
                Some(a) => a.runs(),
                None => vec![bidi::Run {
                    range: 0..text.len(),
                    level: 0,
                }],
            };
            asked.measure(logical)
        });
        let mut edges = edges.to_vec();
        edges.sort_by_key(|e| e.offset);
        Prepared {
            text,
            style,
            ranges,
            edges,
            bidi: analysis,
            measured,
        }
    }

    /// How wide the byte range `a..b` is (on cluster boundaries), of a line whose start is
    /// `origin` from the side of the block: glyph advances, the start edges of boxes opening
    /// in `a..b` and the end edges of boxes closing in `a+1..=b`.
    fn width(&self, a: usize, b: usize, origin: Au) -> Au {
        let sum = |of: &[Au], a: usize, b: usize| match (of.get(a), of.get(b)) {
            (Some(lo), Some(hi)) => *hi - *lo,
            _ => Au(0),
        };
        let plain = |a: usize, b: usize| {
            sum(&self.measured.prefix, a, b) + sum(&self.measured.close_prefix, a, b)
        };
        if self.measured.tabs.is_empty() {
            return plain(a, b);
        }
        let mut wide = Au(0);
        let mut from = a;
        let first = self.measured.tabs.partition_point(|t| t.0 < a);
        for &(tab, stops) in self.measured.tabs.get(first..).unwrap_or(&[]) {
            if tab >= b {
                break;
            }
            // Boxes that open there do so before the tab, and those that close after it.
            wide += plain(from, tab) + sum(&self.measured.prefix, tab, tab + 1);
            wide += stops.wide(origin + wide);
            wide += sum(&self.measured.close_prefix, tab, tab + 1);
            from = tab + 1;
        }
        wide + plain(from, b)
    }

    /// The same of `x..y` in a line that begins at `from`, without the edges of any box.
    fn bare(&self, from: usize, x: usize, y: usize, origin: Au) -> Au {
        if x >= y {
            return Au(0);
        }
        let all = self.width(from, y, origin) - self.width(from, x, origin);
        let lo = self.edges.partition_point(|e| e.offset < x);
        let edges = self.edges.iter().skip(lo).take_while(|e| e.offset <= y);
        let within = edges.filter(|e| if e.open { e.offset < y } else { e.offset > x });
        within.fold(all, |w, e| w - e.width)
    }

    /// Whether the paragraph goes from right to left.
    fn is_rtl(&self) -> bool {
        self.style.rtl
    }

    fn hyphen_advance(&self) -> Au {
        self.measured.hyphen.map_or(Au(0), |(_, w)| w)
    }

    /// What `white-space` says of the character at `at`.
    fn space_at(&self, at: usize) -> WhiteSpace {
        let range = self.ranges.partition_point(|r| r.end <= at);
        self.ranges
            .get(range)
            .map_or(self.style, |r| r.style)
            .breaking
            .white_space
    }

    /// Whether spaces at `at` collapse. What `pre` and `pre-wrap` indent with stays.
    fn collapses_at(&self, at: usize) -> bool {
        matches!(
            self.space_at(at),
            WhiteSpace::Normal | WhiteSpace::Nowrap | WhiteSpace::PreLine
        )
    }

    /// How a line that runs `from..to` ends (CSS Text 3, section 4.1.3).
    fn tail(&self, from: usize, to: usize) -> Tail {
        let Some(slice) = self.text.get(from..to) else {
            return Tail {
                counts: to,
                gone: (to, to),
                shown: to,
                stays: false,
            };
        };
        let shown = slice.trim_end_matches(crate::inline::is_forced_break);
        let goes = |c| matches!(c, ' ' | '\u{1680}');
        // An empty box, or a sign that turns text, may come after the space.
        let holds = |c| c == crate::inline::HOLDS;
        let text = shown.trim_end_matches(|c| holds(c) || crate::inline::turns(c));
        let after = text.len();
        let mut end = after;
        for (i, _) in text.char_indices().rev().take_while(|(_, c)| goes(*c)) {
            if !self.collapses_at(from + i) {
                break;
            }
            end = i;
        }
        let gone = (from + end, from + after);
        let mut counts = end;
        let mut stays = false;
        if !shown.get(after..).is_some_and(|s| s.contains(holds)) {
            for (i, c) in text.get(..end).unwrap_or_default().char_indices().rev() {
                if !(matches!(c, ' ' | '\t') || is_wide_space(c)) {
                    break;
                }
                match self.space_at(from + i) {
                    WhiteSpace::Pre | WhiteSpace::BreakSpaces => break,
                    WhiteSpace::PreWrap => stays = true,
                    _ => {}
                }
                counts = i;
            }
        }
        Tail {
            counts: from + counts,
            gone,
            shown: from + shown.len(),
            stays,
        }
    }

    /// How wide `from..to` is as a line: without the spaces that hang over its end, and with
    /// the hyphen when the break is at a soft hyphen.
    fn line_width(&self, from: usize, to: usize, hyphen: bool, origin: Au) -> (Au, Tail) {
        let tail = self.tail(from, to);
        let all = self.width(from, tail.shown, origin);
        let w = all - self.bare(from, tail.counts, tail.gone.1, origin);
        let w = if hyphen { w + self.hyphen_advance() } else { w };
        (w, tail)
    }

    /// The preferred minimum and maximum widths of the text (CSS 2.1 section
    /// 10.3.5): the widest unbreakable run, and the whole text on one line per
    /// forced break.
    #[must_use]
    pub(crate) fn intrinsic(&self, indent: Indent) -> (Au, Au) {
        let mut min = Au(0);
        let mut max = Au(0);
        let mut seg_start = 0usize; // since the last break of either kind
        let mut line_start = 0usize; // since the last forced break
        let emergency = self.style.breaking.emergency_breaks_in_min_content();
        // What need not hang where there is room has it.
        let whole = |from: usize, to: usize| {
            let from_in = indent.after((from > 0).then_some(true));
            let (w, tail) = self.line_width(from, to, false, Au(0));
            let hangs = self.bare(from, tail.counts, tail.gone.0, Au(0));
            from_in + if tail.stays { w + hangs } else { w }
        };
        let part = |from: usize, to: usize, hyphen: bool, broke: bool| {
            let from_in = indent.after((from > 0).then_some(broke));
            from_in + self.line_width(from, to, hyphen, Au(0)).0
        };
        for o in &self.measured.opps {
            let counts = match o.kind {
                Kind::Hard | Kind::Soft => true,
                Kind::Emergency => emergency,
            };
            if !counts {
                continue;
            }
            min = min.max(part(seg_start, o.offset, o.hyphen, line_start == seg_start));
            seg_start = o.offset;
            if o.kind == Kind::Hard {
                max = max.max(whole(line_start, o.offset));
                line_start = o.offset;
            }
        }
        if seg_start < self.text.len() {
            min = min.max(part(
                seg_start,
                self.text.len(),
                false,
                line_start == seg_start,
            ));
        }
        if line_start < self.text.len() {
            max = max.max(whole(line_start, self.text.len()));
        }
        (min, max)
    }

    /// Whether `from` is at or past the end of the text.
    #[must_use]
    pub fn is_done(&self, from: usize) -> bool {
        from >= self.text.len()
    }

    /// Break one line, starting at byte `from`, into `available` of inline size.
    ///
    /// Greedy, per CSS Text 3 section 5: the line takes everything up to the last
    /// wrap opportunity that fits; an unbreakable run wider than the line gets a
    /// line to itself and overflows (or is broken at a grapheme boundary when
    /// `overflow-wrap` allows it and nothing better fits).
    #[must_use]
    pub fn next_line(&self, from: usize, available: Au) -> Option<LineBreak> {
        self.next_line_at(from, available, Au(0))
    }

    /// The same of a line whose start is `origin` from the side of the block, which is what
    /// tabs are counted from.
    #[must_use]
    pub fn next_line_at(&self, from: usize, available: Au, origin: Au) -> Option<LineBreak> {
        let mut from = from;
        // Collapsible spaces at the start of a line are removed.
        while self.text.as_bytes().get(from) == Some(&b' ') && self.collapses_at(from) {
            from += 1;
        }
        if from >= self.text.len() {
            return None;
        }
        let start = self.measured.opps.partition_point(|o| o.offset <= from);
        let mut soft: Option<&Opportunity> = None;
        let mut emergency: Option<&Opportunity> = None;
        let mut chosen: Option<&Opportunity> = None;
        for o in self.measured.opps.get(start..).unwrap_or(&[]) {
            let fits = self.line_width(from, o.offset, o.hyphen, origin).0 <= available;
            match o.kind {
                Kind::Hard => {
                    chosen = Some(if fits {
                        o
                    } else {
                        soft.or(emergency).unwrap_or(o)
                    });
                }
                Kind::Soft => {
                    if fits {
                        soft = Some(o);
                    } else {
                        chosen = Some(soft.or(emergency).unwrap_or(o));
                    }
                }
                Kind::Emergency => {
                    if fits {
                        emergency = Some(o);
                    } else {
                        chosen = Some(soft.or(emergency).unwrap_or(o));
                    }
                }
            }
            if chosen.is_some() {
                break;
            }
        }
        let end = chosen.or(soft).or(emergency)?;
        let forced = matches!(end.kind, Kind::Hard)
            && self.text.get(from..end.offset).is_some_and(|s| {
                s.ends_with([
                    '\n', '\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}',
                ])
            });
        let last = end.offset >= self.text.len();
        let (mut width, mut tail) = self.line_width(from, end.offset, end.hyphen, origin);
        if tail.stays && (forced || last) {
            // Before the end of a paragraph such spaces hang only where there is no room.
            let all = width + self.bare(from, tail.counts, tail.gone.0, origin);
            if all <= available {
                (width, tail.counts) = (all, tail.gone.0);
            } else {
                width = width.max(available);
            }
        }
        Some(LineBreak {
            start: from,
            content_end: tail.counts,
            gone: tail.gone,
            shown: tail.shown,
            next: end.offset,
            origin,
            width,
            hyphen: end.hyphen,
            forced,
            last,
        })
    }

    /// Whether there is nothing on a line but what goes from its end.
    pub(crate) fn is_nothing(&self, line: &LineBreak) -> bool {
        let of = |a: usize, b: usize| self.text.get(a..b).unwrap_or_default();
        let all = of(line.start, line.gone.0).chars();
        let mut all = all.chain(of(line.gone.1, line.shown).chars());
        !line.forced && all.all(crate::inline::turns)
    }

    /// How many places of a line are made wider to justify it: those behind its last tab.
    pub(crate) fn gaps(&self, line: &LineBreak) -> usize {
        let from = self.wider_from(line);
        let text = self.text.get(from..line.content_end).unwrap_or_default();
        text.chars().filter(|c| parts_words(*c)).count()
    }

    fn wider_from(&self, line: &LineBreak) -> usize {
        let tabs = &self.measured.tabs;
        let n = tabs.partition_point(|t| t.0 < line.content_end);
        let last = n.checked_sub(1).and_then(|n| tabs.get(n));
        last.map_or(line.start, |t| line.start.max(t.0 + 1))
    }

    /// The content of one line, in visual order, left to right, positioned from
    /// the line's start edge. `extra_space` is added to every space, and `remainder` as
    /// well to the first one
    /// (justification).
    #[must_use]
    pub fn line_runs(&self, line: &LineBreak, extra_space: Au, remainder: Au) -> LineContent {
        let mut remainder = remainder;
        let (a, e) = (line.start, line.shown);
        let wider = self.wider_from(line)..line.content_end;
        let visual: Vec<bidi::Run> = match &self.bidi {
            Some(analysis) => analysis.reorder_line(a..e).unwrap_or_else(|| {
                vec![bidi::Run {
                    range: a..e,
                    level: 0,
                }]
            }),
            None => vec![bidi::Run {
                range: a..e,
                level: 0,
            }],
        };
        let mut content = LineContent::default();
        // What hangs is over the end of the line, which is its left where it goes there.
        let mut pen = if self.is_rtl() {
            Au(0) - self.bare(a, line.content_end, line.gone.0, line.origin)
        } else {
            Au(0)
        };
        for vr in visual {
            let rtl = vr.is_rtl();
            // The shaped runs that this visual run overlaps, in the order they
            // are drawn: logical order for left to right, reversed for right to
            // left.
            let first = self
                .measured
                .runs
                .partition_point(|r| r.range.end <= vr.range.start);
            let mut sources: Vec<&ShapedRun> = self
                .measured
                .runs
                .iter()
                .skip(first)
                .take_while(|r| r.range.start < vr.range.end)
                .filter(|r| vr.range.start < r.range.end)
                .collect();
            if rtl {
                sources.reverse();
            }
            for src in sources {
                // (face, pen before the glyph, glyph); split by face below.
                let mut placed: Vec<(FontId, Au, GlyphPos)> = Vec::new();
                let mut items: Vec<Item> = Vec::new();
                let mut picked: Vec<&Glyph> = src
                    .glyphs
                    .iter()
                    .filter(|g| g.cluster >= vr.range.start && g.cluster < vr.range.end)
                    .collect();
                if src.rtl != rtl {
                    picked.reverse();
                }
                placed.reserve(picked.len());
                content.slots.reserve(picked.len());
                for g in picked {
                    // What this glyph carries with it, in logical order: the
                    // start edges of boxes opening in its cluster, the glyph,
                    // the end edges of boxes closing after it. Mirrored for a
                    // right-to-left run, where logical order runs leftward.
                    let lo = self.edges.partition_point(|x| x.offset < g.cluster);
                    let hi = self.edges.partition_point(|x| x.offset <= g.end);
                    items.clear();
                    for (i, x) in self.edges.iter().enumerate().take(hi).skip(lo) {
                        if x.open && x.offset < g.end {
                            items.push(Item::Edge(i));
                        }
                    }
                    items.push(Item::Glyph);
                    for (i, x) in self.edges.iter().enumerate().take(hi).skip(lo) {
                        if !x.open && x.offset > g.cluster {
                            items.push(Item::Edge(i));
                        }
                    }
                    if rtl {
                        items.reverse();
                    }
                    for item in items.drain(..) {
                        match item {
                            Item::Edge(i) => {
                                let Some(x) = self.edges.get(i) else { continue };
                                let outside_left = x.open != rtl;
                                let (x0, x1) = if outside_left {
                                    (pen + x.outer, pen + x.width)
                                } else {
                                    (pen, pen + x.width - x.outer)
                                };
                                content.edges.push(EdgeOut {
                                    edge: i,
                                    owner: x.owner,
                                    open: x.open,
                                    left: outside_left,
                                    x0,
                                    x1,
                                });
                                pen += x.width;
                            }
                            Item::Glyph => {
                                let ch = self.text.get(g.cluster..).and_then(|s| s.chars().next());
                                if (line.gone.0..line.gone.1).contains(&g.cluster) {
                                    continue;
                                }
                                let mut advance = g.advance;
                                if ch == Some('\t') {
                                    let at = g.cluster;
                                    advance = self.bare(a, at, at + 1, line.origin);
                                }
                                if ch == Some(SOFT_HYPHEN) {
                                    // Only the soft hyphen that ends the line is
                                    // drawn.
                                    if line.hyphen
                                        && g.cluster + SOFT_HYPHEN.len_utf8() == line.content_end
                                        && let Some((hid, hadv)) = self.measured.hyphen
                                    {
                                        // The hyphen glyph is the primary face's.
                                        placed.push((
                                            self.style.font,
                                            pen,
                                            GlyphPos {
                                                glyph_id: hid,
                                                x: pen + g.x_offset,
                                                y: Au(0) - g.y_offset,
                                                advance: hadv,
                                            },
                                        ));
                                        pen += hadv;
                                    }
                                    continue;
                                }
                                if ch.is_some_and(parts_words) && wider.contains(&g.cluster) {
                                    advance += extra_space;
                                    // What did not divide evenly goes to the first space.
                                    advance += std::mem::replace(&mut remainder, Au(0));
                                }
                                if !g.atomic {
                                    placed.push((
                                        g.font,
                                        pen,
                                        GlyphPos {
                                            glyph_id: g.id,
                                            x: pen + g.x_offset,
                                            // Positive y_offset is up; layout y
                                            // grows down.
                                            y: Au(0) - g.y_offset,
                                            advance,
                                        },
                                    ));
                                }
                                content.slots.push(Slot {
                                    cluster: g.cluster,
                                    x0: pen,
                                    x1: pen + advance,
                                    atomic: g.atomic,
                                });
                                pen += advance;
                            }
                        }
                    }
                }
                // One `LineRun` per maximal stretch drawn in one face, because a text
                // run names exactly one font. Positions are relative to the run.
                let mut i = 0;
                while i < placed.len() {
                    let Some(&(face, first_pen, _)) = placed.get(i) else {
                        break;
                    };
                    let mut j = i;
                    while placed.get(j).is_some_and(|(f, _, _)| *f == face) {
                        j += 1;
                    }
                    let group = placed.get(i..j).unwrap_or(&[]);
                    let end_pen = placed.get(j).map_or(pen, |(_, p, _)| *p);
                    content.runs.push(LineRun {
                        font: face,
                        rtl,
                        inline_offset: first_pen,
                        width: end_pen - first_pen,
                        glyphs: group
                            .iter()
                            .map(|(_, _, g)| GlyphPos {
                                x: g.x - first_pen,
                                ..*g
                            })
                            .collect(),
                        style: src.style,
                    });
                    i = j;
                }
            }
        }
        content
    }

    /// The style ranges the paragraph was prepared with.
    #[must_use]
    pub fn ranges(&self) -> &[StyleRange] {
        &self.ranges
    }

    /// The text style this was prepared with.
    #[must_use]
    pub fn style(&self) -> &TextStyle {
        &self.style
    }
}

/// How a line ends.
struct Tail {
    /// One past what counts for how wide the line is. What comes then hangs over its end.
    counts: usize,
    /// The spaces that are removed.
    gone: (usize, usize),
    /// One past the last that is not a line break.
    shown: usize,
    /// What hangs would rather not where the paragraph ends.
    stays: bool,
}

/// One line, as the breaker found it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineBreak {
    /// First byte of the line (collapsible leading spaces removed).
    pub start: usize,
    /// One past the last byte that counts for how wide it is (trailing spaces and the
    /// forced break character do not).
    pub content_end: usize,
    /// The spaces before its end that are removed.
    pub gone: (usize, usize),
    /// One past the last byte that is on it, over its end or not.
    pub shown: usize,
    /// How far its start is from the side of the block.
    pub origin: Au,
    /// Where the next line starts.
    pub next: usize,
    /// The line's measure, hyphen included.
    pub width: Au,
    /// The line ends at a soft hyphen, which is drawn as a hyphen.
    pub hyphen: bool,
    /// The line ends at a preserved newline or other forced break.
    pub forced: bool,
    /// No text follows this line.
    pub last: bool,
}

/// One directional run of a line, positioned relative to the line's start edge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineRun {
    /// The face the glyph ids belong to (per-character fallback can give one
    /// line several runs of different faces).
    pub font: FontId,
    /// The run is drawn right to left.
    pub rtl: bool,
    /// Where the run starts, from the line's start edge.
    pub inline_offset: Au,
    /// The run's advance.
    pub width: Au,
    /// Glyphs left to right; `x` is from the run's own start.
    pub glyphs: Vec<GlyphPos>,
    /// The index of the style range the run's text belongs to.
    pub style: usize,
}

/// An inline box edge as placed on a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EdgeOut {
    /// The index in the paragraph's (offset-sorted) edge list.
    pub edge: usize,
    /// The `owner` the edge was given.
    pub owner: usize,
    /// A start edge.
    pub open: bool,
    /// The edge is on the left of the box's contents.
    pub left: bool,
    /// The part of the edge inside the border box, from the line's start edge.
    pub x0: Au,
    /// The far side of that part.
    pub x1: Au,
}

/// One glyph's room on a line, edges excluded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    /// The glyph's cluster, as a byte offset in the paragraph text.
    pub cluster: usize,
    /// Left side, from the line's start edge.
    pub x0: Au,
    /// Right side.
    pub x1: Au,
    /// The slot is an atomic inline's, not a glyph.
    pub atomic: bool,
}

/// What a line holds, in visual order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LineContent {
    /// The glyph runs, one per (directional run, style range).
    pub runs: Vec<LineRun>,
    /// Inline box edges.
    pub edges: Vec<EdgeOut>,
    /// One slot per glyph, atomic inlines included.
    pub slots: Vec<Slot>,
}

/// One thing placed on a line, before it is positioned.
#[derive(Clone, Copy)]
enum Item {
    Edge(usize),
    Glyph,
}

/// The preferred minimum and maximum inline sizes of `text` under `style`.
#[must_use]
pub fn intrinsic_widths(text: &str, style: TextStyle) -> (Au, Au) {
    Prepared::new(text, style).intrinsic(Indent::default())
}

/// The font the style resolved to, for fragments that record it.
#[must_use]
pub fn font_of(font: FontId) -> Option<&'static Font> {
    if font.0 >= fontset::WEB_BASE {
        return fontset::web_face(font).map(|f| f.font);
    }
    fonts().registry.get(font)
}

/// The shaper for `font` (bundled or web), if it could be built.
fn shaper_of(font: FontId) -> Option<&'static HarfrustShaper> {
    if font.0 >= fontset::WEB_BASE {
        return fontset::web_face(font).and_then(|f| f.shaper);
    }
    fonts()
        .shapers
        .get(usize::try_from(font.0).unwrap_or(usize::MAX))
        .and_then(Option::as_ref)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ahem(size_px: i32) -> TextStyle {
        let mut s = TextStyle::initial();
        s.size = px(size_px);
        s.line_height = s.metrics().normal_line_height();
        s
    }

    #[test]
    fn text_ahem_glyphs_are_one_em_wide() {
        let p = Prepared::new("abc", ahem(10));
        assert_eq!(p.width(0, 3, Au(0)), px(30));
        assert_eq!(p.intrinsic(Indent::default()), (px(30), px(30)));
    }

    #[test]
    fn text_normal_line_height_is_ascent_plus_descent_plus_gap() {
        let m = ahem(20).metrics();
        assert_eq!(m.ascent, px(16));
        assert_eq!(m.descent, px(4));
        assert_eq!(m.normal_line_height(), px(20) + m.line_gap);
    }

    fn noto(size_px: i32) -> TextStyle {
        let mut s = ahem(size_px);
        s.font = resolve_font(["Noto Sans"]);
        s.line_height = s.metrics().normal_line_height();
        s
    }

    #[test]
    fn text_render_registry_is_the_bundled_set_and_never_system_fonts() {
        assert_eq!(
            registered_families(),
            px_text::registry::BUNDLED_FAMILIES.to_vec()
        );
        // Layout cannot reach the system scan: px-layout does not depend on
        // px-broker, where the only filesystem reader lives.
        let manifest = include_str!("../Cargo.toml");
        assert!(!manifest.contains("px-broker"));
        assert!(!include_str!("text.rs").contains(concat!("System", "Fonts")));
    }

    #[test]
    fn text_unknown_and_generic_families_stay_ahem() {
        assert_eq!(resolve_font(["serif"]), FontId(0));
        assert_eq!(resolve_font(["Nonexistent"]), FontId(0));
        assert_ne!(resolve_font(["noto sans"]), FontId(0));
    }

    #[test]
    fn text_fallback_splits_a_run_by_face_in_order() {
        let r = &fonts().registry;
        let sans = resolve_font(["Noto Sans"]);
        let hebrew = resolve_font(["Noto Sans Hebrew"]);
        let segs = split_by_font(r, &noto(10), &[], "ab שלום cd");
        // Latin in Noto Sans, the Hebrew word (and the space, which the Hebrew face
        // also maps, if it does) in the Hebrew face, Latin again.
        let faces: Vec<FontId> = segs.iter().map(|(_, f)| *f).collect();
        assert_eq!(faces.first(), Some(&sans));
        assert!(faces.contains(&hebrew));
        assert_eq!(faces.last(), Some(&sans));
        // Segments tile the text exactly.
        let mut at = 0;
        for (range, _) in &segs {
            assert_eq!(range.start, at);
            at = range.end;
        }
        assert_eq!(at, "ab שלום cd".len());
        // Ahem is never split.
        assert_eq!(split_by_font(r, &ahem(10), &[], "ab שלום").len(), 1);

        // An emoji is one piece, in the first font that has its colours.
        let file = include_bytes!("../../../tests/fonts/PxEmoji.ttf");
        let id = fontset::register_font(file).unwrap();
        let chain = [noto(10).font, id].map(|font| Cand { font, ranges: None });
        let split = |text| split_by_font(r, &noto(10), &chain, text);
        assert_eq!(
            split("a⭐b"),
            [(0..1, noto(10).font), (1..4, id), (4..5, noto(10).font)]
        );
        assert_eq!(split("❤\u{fe0f}⭐\u{200d}⛄"), [(0..15, id)]);
    }

    #[test]
    fn text_mixed_line_has_one_run_per_face_with_the_right_ids() {
        let p = Prepared::new("ab שלום", noto(20));
        let l = p.next_line(0, px(1000)).expect("a line");
        let runs = p.line_runs(&l, Au(0), Au(0)).runs;
        let hebrew = resolve_font(["Noto Sans Hebrew"]);
        assert!(
            runs.iter()
                .any(|r| r.font == hebrew && !r.glyphs.is_empty())
        );
        assert!(runs.iter().any(|r| r.font == resolve_font(["Noto Sans"])));
        // Runs abut: each starts where the previous ended (all one direction here
        // except the Hebrew word, which is reordered but still contiguous).
        let total: Au = runs.iter().map(|r| r.width).fold(Au(0), |a, b| a + b);
        assert_eq!(total, l.width);
        assert!(runs.iter().flat_map(|r| &r.glyphs).all(|g| g.glyph_id != 0));
    }

    #[test]
    fn text_transform_maps_case_and_capitalises_words() {
        assert_eq!(Transform::Uppercase.apply("a\u{df}c", None), "ASSC");
        assert_eq!(Transform::Lowercase.apply("ABC", None), "abc");
        assert_eq!(
            Transform::Capitalize.apply("hello wORLD don't a-b 3x", None),
            "Hello WORLD Don't A-B 3x"
        );
        // A word continues across the boundary between two pieces of text.
        assert_eq!(Transform::Capitalize.apply("bc", Some('a')), "bc");
        assert_eq!(Transform::Capitalize.apply("bc", Some(' ')), "Bc");
        assert_eq!(Transform::None.apply("aB", None), "aB");
    }

    #[test]
    fn text_greedy_break_drops_the_trailing_space() {
        let p = Prepared::new("foo bar", ahem(10));
        let l = p.next_line(0, px(50)).expect("a line");
        assert_eq!((l.start, l.content_end, l.next), (0, 3, 4));
        assert_eq!(l.width, px(30));
    }
}
