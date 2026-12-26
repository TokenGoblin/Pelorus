//! Web fonts, system generic families and per-page `@font-face` matching.
//!
//! The registry in [`crate::text`] holds the bundled faces (ids below
//! [`px_text::registry::MAX_FONTS`]). Everything that arrives later, a web font
//! or the face a generic family resolves to on this machine, lives here, under
//! ids from [`WEB_BASE`] up. The two ranges never meet, so a `FontId` in a
//! display list names one face for the life of the process.
//!
//! # Lifetime and bounds
//!
//! A registered face is **leaked on purpose**: layout hands out `&'static Font`
//! and a display list may outlive the page that made it (a tab in the
//! background keeps its list). Instead of reference counting through every
//! consumer, the store is capped hard and deduplicated by content, so the leak
//! is bounded and a page that reloads the same font adds nothing:
//!
//! * [`MAX_WEB_FONTS`] faces (256) and [`MAX_WEB_BYTES`] of unwrapped sfnt
//!   (128 MiB) per process; a registration over either is refused and the page
//!   falls back deterministically.
//! * identical bytes (after unwrapping WOFF/WOFF2) return the same id.
//!
//! # `@font-face` matching
//!
//! A page's faces ([`PageFonts`]) are installed for the duration of a layout
//! pass ([`with_page_fonts`], thread local: layout is single threaded). For a
//! family name, [`PageFonts::candidates`] returns every face declared under it,
//! ordered by CSS Fonts 4 section 5.2: `font-style` preference first, then the
//! weight rules (the desired weight if a face's range holds it; otherwise for
//! 400..=500 first up to 500 then below then above, for under 400 below then
//! above, for over 500 above then below), then **later rules first** so a
//! redeclaration wins. A face with a `unicode-range` is only consulted for the
//! code points it names. Layout takes, per character, the first candidate that
//! both allows and maps it, so several faces with disjoint ranges compose into
//! one family and a missing glyph in the best-weight face falls to the next.
//! A generic family has up to four faces of its family on this machine, chosen among by
//! the same rules.
//!
//! # Cuts
//!
//! What was chosen is then cut to what is asked for ([`wear`]): a font with axes is set to
//! the weight, the width, the slant and the size, and one that has no bold or italic of
//! its own is thickened and leant over (CSS Fonts 4 sections 2.5, 5 and 7). A cut is a face
//! with an id like any other and shares its bytes; there are at most [`MAX_CUTS`].

use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

pub use px_css::font_face::FaceStyle;
use px_text::font::Fit;
use px_text::shaper::HarfrustShaper;
use px_text::sysfonts::GenericFamily;
use px_text::{Axis, Cut, Font, FontId};

/// The first id of a face outside the bundled registry.
pub const WEB_BASE: u32 = 1 << 16;
/// Most faces the process holds outside the bundled set.
pub const MAX_WEB_FONTS: usize = 256;
/// Most unwrapped font bytes the process holds outside the bundled set.
pub const MAX_WEB_BYTES: usize = 128 * 1024 * 1024;
/// Most cuts of the faces there are.
pub const MAX_CUTS: usize = 2048;
/// Most distinct family chains interned.
const MAX_CHAINS: usize = 4096;

/// Why a font was not registered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegisterError {
    /// The bytes are not a font this engine reads.
    Invalid(px_text::FontError),
    /// The face or byte budget is spent.
    Full,
}

/// A registered face, usable for the rest of the process.
#[derive(Clone, Copy)]
pub struct Face {
    pub font: &'static Font,
    pub shaper: Option<&'static HarfrustShaper>,
}

struct Entry {
    face: Face,
    axes: Vec<Axis>,
}

/// The font of a style, whatever fonts there are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Want {
    /// In thousandths of the CSS number (400 is `400_000`).
    pub weight: i32,
    pub style: FaceStyle,
    /// `font-stretch`, in thousandths of a percent.
    pub stretch: i32,
    /// The size to cut the letters for, in whole pixels, if the font may choose.
    pub size: Option<i32>,
    /// `font-variation-settings`, in thousandths.
    pub settings: Vec<([u8; 4], i32)>,
    /// Whether a bold may be made up, and an italic.
    pub synthesis: (bool, bool),
}

impl Want {
    #[must_use]
    pub fn new(weight: i32, style: FaceStyle) -> Self {
        Self {
            weight,
            style,
            stretch: 100_000,
            size: None,
            settings: Vec::new(),
            synthesis: (true, true),
        }
    }
}

/// From here on a weight is a bold one.
const BOLD: i32 = 600_000;
/// How far `oblique` leans, in degrees.
const LEAN: i32 = 14_000;

/// What a face is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Meant {
    /// The weights, in thousandths of the CSS number (400 is `400_000`).
    pub weight: (i32, i32),
    pub style: FaceStyle,
    /// `font-stretch`, in thousandths of a percent.
    pub stretch: (i32, i32),
    pub fit: Fit,
}

impl Meant {
    #[must_use]
    pub fn new(weight: (i32, i32), style: FaceStyle) -> Self {
        Self {
            weight,
            style,
            stretch: (100_000, 100_000),
            fit: Fit::default(),
        }
    }
}

/// What a face with these axes has to be cut to for `want`.
fn cut_for(axes: &[Axis], of: &Meant, want: &Want) -> Cut {
    let ((low, high), style) = (of.weight, of.style);
    let leans = want.style != FaceStyle::Normal;
    let own = style != FaceStyle::Normal;
    let mut set = vec![(*b"wght", want.weight.clamp(low, high.max(low)))];
    if want.stretch != 100_000 {
        set.push((*b"wdth", want.stretch));
    }
    if leans && own {
        set.extend([(*b"ital", 1000), (*b"slnt", -LEAN)]);
    }
    if let Some(size) = want.size {
        set.push((*b"opsz", size.saturating_mul(1000)));
    }
    set.extend(&want.settings);
    let place = |a: &Axis| {
        let (_, v) = set.iter().rfind(|(tag, _)| *tag == a.tag)?;
        let v = (*v).max(a.min).min(a.max);
        (v != a.default).then_some((a.tag, v))
    };
    Cut {
        axes: axes.iter().filter_map(place).collect(),
        bold: want.synthesis.0 && want.weight >= BOLD && high < BOLD,
        slant: want.synthesis.1 && leans && !own,
        fit: of.fit,
    }
}

/// The face to show `want` with, given that `font` was chosen for it.
#[must_use]
pub fn wear(font: FontId, of: &Meant, want: &Want) -> FontId {
    let entry = |s: &Store| {
        let i = font.0.checked_sub(WEB_BASE)?;
        s.entries.get(i as usize).copied()
    };
    let known = store().read().ok().and_then(|s| entry(&s));
    let axes = known.map_or(&[][..], |e| &e.axes);
    let mut cut = cut_for(axes, of, want);
    // A page may say nothing of a file that is a bold one: it is not made bolder still.
    let (bold, leans) = known.map_or((false, false), |e| e.face.font.is_bold_or_leans());
    (cut.bold, cut.slant) = (cut.bold && !bold, cut.slant && !leans);
    if cut == Cut::default() {
        return font;
    }
    let key = (font, cut);
    if let Ok(s) = store().read()
        && let Some(i) = s.cuts.get(&key)
    {
        return FontId(WEB_BASE + i);
    }
    make_cut(key).unwrap_or(font)
}

fn make_cut(key: (FontId, Cut)) -> Option<FontId> {
    let (from, cut) = &key;
    let font = crate::text::font_of(*from)?.cut(cut);
    let shaper = HarfrustShaper::cut(font.bytes().clone(), 0, &cut.axes).ok();
    let shaper = shaper.map(|s| s.on_grid(font.units_per_em()));
    let mut s = store().write().ok()?;
    if let Some(i) = s.cuts.get(&key) {
        return Some(FontId(WEB_BASE + i));
    }
    if s.cuts.len() >= MAX_CUTS {
        return None;
    }
    let i = s.push(font, shaper, Vec::new())?;
    s.cuts.insert(key, i);
    Some(FontId(WEB_BASE + i))
}

#[derive(Default)]
struct Store {
    entries: Vec<&'static Entry>,
    /// How many of them are files of their own, and how large those are.
    files: usize,
    bytes: usize,
    by_hash: HashMap<u64, Vec<u32>>,
    cuts: HashMap<(FontId, Cut), u32>,
}

impl Store {
    fn push(&mut self, font: Font, shaper: Option<HarfrustShaper>, axes: Vec<Axis>) -> Option<u32> {
        let i = u32::try_from(self.entries.len()).ok()?;
        // Leaked deliberately; bounded by the caps on what is pushed.
        let font: &'static Font = Box::leak(Box::new(font));
        let shaper: Option<&'static HarfrustShaper> = shaper.map(|x| &*Box::leak(Box::new(x)));
        let face = Face { font, shaper };
        self.entries.push(Box::leak(Box::new(Entry { face, axes })));
        Some(i)
    }
}

fn store() -> &'static RwLock<Store> {
    static S: std::sync::OnceLock<RwLock<Store>> = std::sync::OnceLock::new();
    S.get_or_init(|| RwLock::new(Store::default()))
}

/// FNV-1a over words of eight bytes, since the fonts of some scripts are many megabytes. What
/// has the same number is compared as well.
fn fnv(data: &[u8]) -> u64 {
    let step = |h: u64, w: u64| (h ^ w).wrapping_mul(0x0000_0100_0000_01b3).rotate_left(29);
    let (words, rest) = data.as_chunks::<8>();
    let h = words.iter().fold(0xcbf2_9ce4_8422_2325, |h, w| {
        step(h, u64::from_le_bytes(*w))
    });
    rest.iter().fold(h, |h, b| step(h, u64::from(*b)))
}

/// Unwrap (WOFF, WOFF2), validate and register a font file (TrueType or CFF
/// outlines; the first face of a collection). The same bytes registered twice
/// give the same id.
pub fn register_font(file: &[u8]) -> Result<FontId, RegisterError> {
    register_font_face(file, 0)
}

/// [`register_font`] for face `index` of a `ttcf` collection. The face is copied
/// out as a standalone font, so the same face of the same file always gets the
/// same id and a collection's other faces cost nothing.
pub fn register_font_face(file: &[u8], index: u32) -> Result<FontId, RegisterError> {
    let sfnt = px_text::woff::to_sfnt_face(file, index).map_err(RegisterError::Invalid)?;
    let hash = fnv(&sfnt) ^ (sfnt.len() as u64).rotate_left(32);
    if let Ok(s) = store().read()
        && let Some(ids) = s.by_hash.get(&hash)
    {
        for &i in ids {
            let same = s
                .entries
                .get(i as usize)
                .is_some_and(|e| e.face.font.bytes()[..] == sfnt[..]);
            if same {
                return Ok(FontId(WEB_BASE + i));
            }
        }
    }
    let len = sfnt.len();
    let font = Font::from_bytes(sfnt).map_err(RegisterError::Invalid)?;
    let shaper = HarfrustShaper::new(font.bytes().clone(), 0).ok();
    let axes = font.axes();
    let mut s = store().write().map_err(|_| RegisterError::Full)?;
    if s.files >= MAX_WEB_FONTS || s.bytes.saturating_add(len) > MAX_WEB_BYTES {
        return Err(RegisterError::Full);
    }
    let idx = s.push(font, shaper, axes).ok_or(RegisterError::Full)?;
    s.files += 1;
    s.bytes += len;
    s.by_hash.entry(hash).or_default().push(idx);
    Ok(FontId(WEB_BASE + idx))
}

/// The registered face for `id`, if `id` is a web id.
#[must_use]
pub fn web_face(id: FontId) -> Option<Face> {
    let i = id.0.checked_sub(WEB_BASE)?;
    let s = store().read().ok()?;
    s.entries.get(i as usize).map(|e| e.face)
}

/// How many faces and unwrapped bytes the store holds (for tests and limits).
#[must_use]
pub fn web_usage() -> (usize, usize) {
    store().read().map(|s| (s.files, s.bytes)).unwrap_or((0, 0))
}

// ------------------------------------------------------------------- generics

fn generic_index(g: GenericFamily) -> usize {
    match g {
        GenericFamily::Serif => 0,
        GenericFamily::SansSerif => 1,
        GenericFamily::Monospace => 2,
        GenericFamily::Cursive => 3,
        GenericFamily::Fantasy => 4,
        GenericFamily::SystemUi => 5,
    }
}

/// One face of the family a generic resolves to on this machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GenericFace {
    /// In thousandths of the CSS number (400 is `400_000`).
    pub weight: i32,
    pub style: FaceStyle,
    pub font: FontId,
}

/// Where the faces of a family come from that nobody has asked for yet.
pub type GenericSource = dyn Fn(GenericFamily) -> Vec<GenericFace> + Send + Sync;

#[derive(Default)]
struct Generics {
    faces: [Vec<GenericFace>; 6],
    /// Has whatever is not in `faces`, and which of the six it was asked for.
    source: Option<Box<GenericSource>>,
    asked: [bool; 6],
}

/// Goes up when a character may be in another face than before.
static CHANGES: AtomicU64 = AtomicU64::new(0);

/// A number that is another one once this machine's fonts are others.
#[must_use]
pub fn changes() -> u64 {
    CHANGES.load(Ordering::Relaxed)
}

fn changed() {
    CHANGES.fetch_add(1, Ordering::Relaxed);
}

fn system_generics() -> &'static RwLock<Generics> {
    static G: std::sync::OnceLock<RwLock<Generics>> = std::sync::OnceLock::new();
    G.get_or_init(RwLock::default)
}

/// Have the faces of a generic family brought by `source` when a page first uses it, for
/// a process that has to ask another for them.
pub fn set_system_source(source: Option<Box<GenericSource>>) {
    changed();
    if let Ok(mut g) = system_generics().write() {
        *g = Generics {
            source,
            ..Generics::default()
        };
    }
}

/// Make `family` resolve to these faces for every page (the family found on this
/// machine, chosen by the browser binary at startup). None at all removes it.
pub fn set_system_family(family: GenericFamily, faces: Vec<GenericFace>) {
    changed();
    if let Ok(mut g) = system_generics().write()
        && let Some(slot) = g.faces.get_mut(generic_index(family))
    {
        *slot = faces;
    }
}

/// As [`set_system_family`], with one face for every weight and style.
pub fn set_system_generic(family: GenericFamily, font: Option<FontId>) {
    let faces = font.map(|font| GenericFace {
        weight: 400_000,
        style: FaceStyle::Normal,
        font,
    });
    set_system_family(family, faces.into_iter().collect());
}

/// The faces installed for `family`.
#[must_use]
pub fn system_faces(family: GenericFamily) -> Vec<GenericFace> {
    let all = system_generics().read();
    all.ok()
        .and_then(|g| g.faces.get(generic_index(family)).cloned())
        .unwrap_or_default()
}

std::thread_local! {
    static WITHOUT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Find fonts as if none were installed on this machine: among the page's own and the
/// bundled ones, which are the same everywhere. What [`fallback`] finds for a character
/// that none of those has is still found; see [`is_found`].
pub fn without_installed<R>(f: impl FnOnce() -> R) -> R {
    let before = WITHOUT.replace(true);
    let out = f();
    WITHOUT.set(before);
    out
}

/// Whether [`fallback`] found this face, so that what is drawn with it says something about
/// this machine.
#[must_use]
pub fn is_found(font: FontId) -> bool {
    let all = others().lock();
    all.is_ok_and(|o| o.answers.values().any(|f| *f == Some(font)))
}

/// The face installed for `family` that is nearest to a weight and a style, by the rules
/// that choose among a page's own.
#[must_use]
pub fn system_generic(family: GenericFamily, want: &Want) -> Option<FontId> {
    if WITHOUT.get() {
        return None;
    }
    let i = generic_index(family);
    let mut all = system_generics().read().ok()?;
    if all.source.is_some() && all.asked.get(i) == Some(&false) {
        drop(all);
        let mut g = system_generics().write().ok()?;
        let Generics {
            faces,
            source,
            asked,
        } = &mut *g;
        if let (Some(slot), Some(source), Some(asked)) =
            (faces.get_mut(i), source, asked.get_mut(i))
            && !std::mem::replace(asked, true)
        {
            *slot = source(family);
        }
        drop(g);
        all = system_generics().read().ok()?;
    }
    all.faces
        .get(i)?
        .iter()
        .min_by_key(|f| {
            (
                style_rank(want.style, f.style),
                weight_rank(want.weight, f.weight, f.weight),
            )
        })
        .map(|f| wear(f.font, &Meant::new((f.weight, f.weight), f.style), want))
}

// ------------------------------------------------------------------ any other face

/// Finds a face for a character, given whether bold and italic are wanted.
pub type Fallback = dyn Fn(char, bool, bool) -> Option<FontId> + Send + Sync;

/// Most answers of the fallback remembered; past it, it starts afresh.
const MAX_ANSWERS: usize = 16_384;

#[derive(Default)]
struct Others {
    find: Option<Box<Fallback>>,
    answers: HashMap<(char, bool, bool), Option<FontId>>,
}

fn others() -> &'static Mutex<Others> {
    static O: std::sync::OnceLock<Mutex<Others>> = std::sync::OnceLock::new();
    O.get_or_init(Mutex::default)
}

/// Where to look for a character that neither the fonts a page names nor the bundled
/// ones have: the other fonts of this machine, for the browser binary. With none set,
/// which is how every test and the render corpus run, there is nowhere.
pub fn set_fallback(find: Option<Box<Fallback>>) {
    changed();
    if let Ok(mut o) = others().lock() {
        *o = Others {
            find,
            answers: HashMap::new(),
        };
    }
}

/// The face to draw `c` with when nothing nearer has it.
#[must_use]
pub fn fallback(c: char, bold: bool, italic: bool) -> Option<FontId> {
    // Private characters mean something in one font only: another font's glyph there is
    // a wrong picture, not a missing one.
    let private = matches!(u32::from(c), 0xE000..=0xF8FF | 0xF_0000..=0x10_FFFF);
    if private || c.is_control() {
        return None;
    }
    let mut o = others().lock().ok()?;
    let Others { find, answers } = &mut *o;
    let find = find.as_ref()?;
    let key = (c, bold, italic);
    if let Some(known) = answers.get(&key) {
        return *known;
    }
    if answers.len() >= MAX_ANSWERS {
        answers.clear();
    }
    let found = find(c, bold, italic);
    answers.insert(key, found);
    found
}

// ------------------------------------------------------------------ page faces

/// One `@font-face` rule that loaded.
#[derive(Clone, Debug, PartialEq)]
pub struct PageFace {
    /// Lowercased family name.
    pub family: String,
    pub of: Meant,
    /// Empty means every code point.
    pub ranges: Vec<(u32, u32)>,
    pub font: Source,
}

/// Where the letters of a page's face come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// A file of the page's.
    File(FontId),
    /// What a generic is, which another font is an example of (`local("Arial")`). That is
    /// found where it is used: see [`without_installed`].
    Like(GenericFamily),
}

impl From<FontId> for Source {
    fn from(font: FontId) -> Self {
        Self::File(font)
    }
}

impl PageFace {
    fn worn(&self, want: &Want) -> Option<FontId> {
        let font = match self.font {
            Source::File(font) => font,
            Source::Like(family) => {
                let (low, high) = self.of.weight;
                let own = Want::new(low.max(400_000).min(high), self.of.style);
                system_generic(family, &own).or_else(crate::text::bundled)?
            }
        };
        Some(wear(font, &self.of, want))
    }
}

/// The fonts a page declared, in rule order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageFonts {
    pub faces: Vec<PageFace>,
    /// Per-page generic overrides (tests, and a future per-profile setting).
    pub generics: [Option<FontId>; 6],
}

/// One face in a resolved family chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cand {
    pub font: FontId,
    /// `None`: every code point.
    pub ranges: Option<Arc<[(u32, u32)]>>,
}

impl Cand {
    /// Whether `c` is in this candidate's `unicode-range`.
    #[must_use]
    pub fn allows(&self, c: char) -> bool {
        match &self.ranges {
            None => true,
            Some(r) => r.iter().any(|&(a, b)| (a..=b).contains(&u32::from(c))),
        }
    }
}

/// `(bucket, distance)`: smaller is better (CSS Fonts 4 section 5.2.2).
fn weight_rank(want: i32, lo: i32, hi: i32) -> (u8, i32) {
    if lo <= want && want <= hi {
        return (0, 0);
    }
    let w = if hi < want { hi } else { lo };
    if want < 400_000 {
        if w < want {
            (1, want - w)
        } else {
            (2, w - want)
        }
    } else if want > 500_000 {
        if w > want {
            (1, w - want)
        } else {
            (2, want - w)
        }
    } else if w > want && w <= 500_000 {
        (1, w - want)
    } else if w < want {
        (2, want - w)
    } else {
        (3, w - 500_000)
    }
}

/// The same for how wide it is: a narrow one is wanted narrower rather than wider.
fn stretch_rank(want: i32, (lo, hi): (i32, i32)) -> (u8, i32) {
    if lo <= want && want <= hi {
        return (0, 0);
    }
    let w = if hi < want { hi } else { lo };
    let narrower = w < want;
    (
        if narrower == (want <= 100_000) { 1 } else { 2 },
        (w - want).abs(),
    )
}

fn style_rank(want: FaceStyle, have: FaceStyle) -> u8 {
    use FaceStyle::{Italic, Normal, Oblique};
    let order: [FaceStyle; 3] = match want {
        Italic => [Italic, Oblique, Normal],
        Oblique => [Oblique, Italic, Normal],
        Normal => [Normal, Oblique, Italic],
    };
    order.iter().position(|s| *s == have).unwrap_or(3) as u8
}

/// How near a face is to what is wanted (CSS Fonts 4 section 5.2): less is nearer.
fn rank(want: &Want, of: &Meant) -> ((u8, i32), u8, (u8, i32)) {
    (
        stretch_rank(want.stretch, of.stretch),
        style_rank(want.style, of.style),
        weight_rank(want.weight, of.weight.0, of.weight.1),
    )
}

/// What a rule says that its face is for.
fn meant(d: &px_css::font_face::FontFaceDecl) -> Meant {
    let milli = |w: style::values::CSSFloat| (w * 1000.0).round() as i32;
    let part = |w: Option<style::values::CSSFloat>| w.map(|w| (w * 100_000.0).round() as i32);
    Meant {
        weight: (milli(d.weight.0), milli(d.weight.1)),
        style: d.style,
        stretch: (milli(d.stretch.0), milli(d.stretch.1)),
        fit: Fit {
            size: part(Some(d.size_adjust)).unwrap_or(100_000),
            ascent: part(d.ascent),
            descent: part(d.descent),
            line_gap: part(d.line_gap),
        },
    }
}

impl PageFonts {
    /// Every face declared under `family` (ASCII case-insensitive), best match
    /// first for the requested weight and style. Empty if the page declares none.
    #[must_use]
    pub fn candidates(&self, family: &str, want: &Want) -> Vec<Cand> {
        let lc = family.to_ascii_lowercase();
        let all = self.faces.iter().enumerate();
        let mut hits: Vec<(usize, &PageFace)> = all.filter(|(_, f)| f.family == lc).collect();
        // Later rules win over earlier ones.
        hits.sort_by_key(|(i, f)| (rank(want, &f.of), Reverse(*i)));
        let cand = |(_, f): (usize, &PageFace)| {
            let ranges = (!f.ranges.is_empty()).then(|| Arc::from(f.ranges.as_slice()));
            let font = f.worn(want)?;
            Some(Cand { font, ranges })
        };
        hits.into_iter().filter_map(cand).collect()
    }

    /// Override a generic family for this page only.
    pub fn set_generic(&mut self, g: GenericFamily, font: FontId) {
        if let Some(slot) = self.generics.get_mut(generic_index(g)) {
            *slot = Some(font);
        }
    }

    /// The face a generic family resolves to on this page: the page's override,
    /// else the installed system face.
    #[must_use]
    pub fn generic(&self, g: GenericFamily, want: &Want) -> Option<FontId> {
        self.generics
            .get(generic_index(g))
            .copied()
            .flatten()
            .or_else(|| system_generic(g, want))
    }
}

/// Most `@font-face` rules a page may have loaded; rules past it are ignored.
pub const MAX_FACE_RULES: usize = 64;

/// The text that a page shows in one style.
#[derive(Clone, Debug)]
pub struct Use {
    /// The names its `font-family` lists, lowercased.
    pub families: Vec<String>,
    pub want: Want,
    pub chars: BTreeSet<char>,
}

/// Those of `decls` that some text needs: for each character the best face there is, of
/// each family its style names (CSS Fonts 4 section 5.3 has a browser load no others). A
/// family is often declared in dozens of files, one for each weight and script.
#[must_use]
pub fn needed(
    decls: Vec<px_css::font_face::FontFaceDecl>,
    uses: &[Use],
) -> Vec<px_css::font_face::FontFaceDecl> {
    let names: Vec<String> = decls
        .iter()
        .map(|d| d.family.to_ascii_lowercase())
        .collect();
    let mut keep = vec![false; decls.len()];
    for of in uses {
        for family in &of.families {
            let mut hits: Vec<usize> = (0..decls.len())
                .filter(|i| names.get(*i) == Some(family))
                .collect();
            let rank = |i: &usize| Some((rank(&of.want, &meant(decls.get(*i)?)), Reverse(*i)));
            hits.sort_by_key(rank);
            let mut left = of.chars.clone();
            for i in hits {
                let Some(d) = decls.get(i) else { continue };
                let had = left.len();
                left.retain(|c| {
                    let c = u32::from(*c);
                    !d.ranges.is_empty() && !d.ranges.iter().any(|&(a, b)| (a..=b).contains(&c))
                });
                if left.len() < had
                    && let Some(k) = keep.get_mut(i)
                {
                    *k = true;
                }
            }
        }
    }
    let kept = decls.into_iter().zip(keep);
    kept.filter(|(_, k)| *k).map(|(d, _)| d).collect()
}

/// Load a page's declared fonts.
///
/// `fetch` is called for each `url()` source of each rule, in order, until one
/// yields bytes that register as a font; it is where the embedder applies its
/// network policy, its time budget and `font-display`. Whatever fails is simply
/// absent, and text falls back along the `font-family` list (deterministic: the
/// outcome depends only on which fetches succeeded, never on timing inside this
/// function). The same URL is fetched once per call, and the same bytes
/// register once per process.
pub fn build_page_fonts(
    decls: &[px_css::font_face::FontFaceDecl],
    fetch: &mut dyn FnMut(
        &px_css::font_face::FontFaceDecl,
        &px_css::font_face::FontSource,
    ) -> Option<Vec<u8>>,
) -> PageFonts {
    let mut out = PageFonts::default();
    let mut by_url: HashMap<String, Option<FontId>> = HashMap::new();
    for d in decls.iter().take(MAX_FACE_RULES) {
        let mut found = None;
        for src in &d.sources {
            let id = match by_url.get(&src.url) {
                Some(id) => *id,
                None => {
                    let id = fetch(d, src).and_then(|b| register_font(&b).ok());
                    by_url.insert(src.url.clone(), id);
                    id
                }
            };
            if id.is_some() {
                found = id;
                break;
            }
        }
        let of = meant(d);
        // Something to stand in until the other is there, with sizes that make it alike.
        let like = || {
            let mut names = d.local.iter();
            names.find_map(|name| crate::text::stands_for(name))
        };
        if let Some(font) = found
            .map(From::from)
            .or_else(|| Some(Source::Like(like()?)))
        {
            out.faces.push(PageFace {
                family: d.family.to_ascii_lowercase(),
                of,
                ranges: d.ranges.clone(),
                font,
            });
        }
    }
    out
}

thread_local! {
    static PAGE: RefCell<Option<Arc<PageFonts>>> = const { RefCell::new(None) };
}

/// While alive, `fonts` are the page's declared faces on this thread; dropping it
/// restores the previous ones.
#[must_use = "the fonts apply only while the guard lives"]
pub struct PageFontsGuard(Option<Arc<PageFonts>>);

impl Drop for PageFontsGuard {
    fn drop(&mut self) {
        let prev = self.0.take();
        PAGE.with(|p| *p.borrow_mut() = prev);
    }
}

/// Install `fonts` as the page's declared faces on this thread until the guard
/// drops.
pub fn enter_page_fonts(fonts: Arc<PageFonts>) -> PageFontsGuard {
    PageFontsGuard(PAGE.with(|p| p.borrow_mut().replace(fonts)))
}

/// Run `f` with `fonts` as the page's declared faces on this thread.
pub fn with_page_fonts<R>(fonts: Arc<PageFonts>, f: impl FnOnce() -> R) -> R {
    let _guard = enter_page_fonts(fonts);
    f()
}

/// The faces installed on this thread, if any.
#[must_use]
pub fn current_page_fonts() -> Option<Arc<PageFonts>> {
    PAGE.with(|p| p.borrow().clone())
}

/// Resolve a generic family on the current page.
#[must_use]
pub fn resolve_generic(g: GenericFamily, want: &Want) -> Option<FontId> {
    match current_page_fonts() {
        Some(p) => p.generic(g, want),
        None => system_generic(g, want),
    }
}

// ----------------------------------------------------------------------- chains

/// An interned family chain, `Copy` so that `TextStyle` stays `Copy`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ChainId(u32);

impl ChainId {
    /// No chain: the style's primary face alone.
    pub const NONE: ChainId = ChainId(0);
}

fn chains() -> &'static Mutex<Vec<Arc<[Cand]>>> {
    static C: std::sync::OnceLock<Mutex<Vec<Arc<[Cand]>>>> = std::sync::OnceLock::new();
    C.get_or_init(|| Mutex::new(vec![Arc::from(Vec::new())]))
}

/// Intern `chain`; identical chains share an id. At the cap, [`ChainId::NONE`].
pub fn intern_chain(chain: Vec<Cand>) -> ChainId {
    if chain.is_empty() {
        return ChainId::NONE;
    }
    let Ok(mut all) = chains().lock() else {
        return ChainId::NONE;
    };
    if let Some(i) = all.iter().position(|c| c[..] == chain[..]) {
        return ChainId(u32::try_from(i).unwrap_or(0));
    }
    if all.len() >= MAX_CHAINS {
        return ChainId::NONE;
    }
    all.push(Arc::from(chain));
    ChainId(u32::try_from(all.len() - 1).unwrap_or(0))
}

/// The candidates of an interned chain.
#[must_use]
pub fn chain(id: ChainId) -> Arc<[Cand]> {
    chains()
        .lock()
        .ok()
        .and_then(|c| c.get(id.0 as usize).cloned())
        .unwrap_or_else(|| Arc::from(Vec::new()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face(
        family: &str,
        w: (i32, i32),
        style: FaceStyle,
        ranges: &[(u32, u32)],
        id: u32,
    ) -> PageFace {
        PageFace {
            family: family.to_string(),
            of: Meant::new(w, style),
            ranges: ranges.to_vec(),
            font: FontId(id).into(),
        }
    }

    /// With nothing made up, so that what is chosen can be told apart.
    fn plain(weight: i32, style: FaceStyle) -> Want {
        Want {
            synthesis: (false, false),
            ..Want::new(weight, style)
        }
    }

    fn ids(c: &[Cand]) -> Vec<u32> {
        c.iter().map(|c| c.font.0).collect()
    }

    #[test]
    fn weight_matching_follows_css_fonts_4() {
        let p = PageFonts {
            faces: vec![
                face("f", (300_000, 300_000), FaceStyle::Normal, &[], 1),
                face("f", (400_000, 400_000), FaceStyle::Normal, &[], 2),
                face("f", (700_000, 700_000), FaceStyle::Normal, &[], 3),
                face("f", (900_000, 900_000), FaceStyle::Normal, &[], 4),
            ],
            ..PageFonts::default()
        };
        // 400: exact, then (400..500 up) nothing, then below (300), then above.
        assert_eq!(
            ids(&p.candidates("F", &plain(400_000, FaceStyle::Normal))),
            [2, 1, 3, 4]
        );
        // 500: nothing in 500..=500 up, below: 400 then 300, then above 500.
        assert_eq!(
            ids(&p.candidates("f", &plain(500_000, FaceStyle::Normal))),
            [2, 1, 3, 4]
        );
        // 600: above first (700, 900), then below (400, 300).
        assert_eq!(
            ids(&p.candidates("f", &plain(600_000, FaceStyle::Normal))),
            [3, 4, 2, 1]
        );
        // 200: below (none), then above ascending.
        assert_eq!(
            ids(&p.candidates("f", &plain(200_000, FaceStyle::Normal))),
            [1, 2, 3, 4]
        );
        // 700 exact.
        assert_eq!(
            ids(&p.candidates("f", &plain(700_000, FaceStyle::Normal)))[0],
            3
        );
        assert!(
            p.candidates("other", &plain(400_000, FaceStyle::Normal))
                .is_empty()
        );
    }

    #[test]
    fn ranges_cover_weights_and_style_beats_weight() {
        let p = PageFonts {
            faces: vec![
                face("v", (100_000, 900_000), FaceStyle::Normal, &[], 1),
                face("v", (400_000, 400_000), FaceStyle::Italic, &[], 2),
            ],
            ..PageFonts::default()
        };
        assert_eq!(
            ids(&p.candidates("v", &plain(650_000, FaceStyle::Normal)))[0],
            1
        );
        // Asking for italic prefers the italic face even though the weight
        // range of the other holds 400 too.
        assert_eq!(
            ids(&p.candidates("v", &plain(400_000, FaceStyle::Italic)))[0],
            2
        );
        // Asking for oblique falls to italic before normal.
        assert_eq!(
            ids(&p.candidates("v", &plain(400_000, FaceStyle::Oblique)))[0],
            2
        );
    }

    #[test]
    fn a_later_rule_wins_a_tie_and_ranges_travel_with_the_face() {
        let p = PageFonts {
            faces: vec![
                face(
                    "x",
                    (400_000, 400_000),
                    FaceStyle::Normal,
                    &[(0x41, 0x5a)],
                    1,
                ),
                face(
                    "x",
                    (400_000, 400_000),
                    FaceStyle::Normal,
                    &[(0xe000, 0xe0ff)],
                    2,
                ),
                face("x", (400_000, 400_000), FaceStyle::Normal, &[], 3),
            ],
            ..PageFonts::default()
        };
        let c = p.candidates("x", &plain(400_000, FaceStyle::Normal));
        assert_eq!(ids(&c), [3, 2, 1]);
        assert!(c[0].allows('a'));
        assert!(c[1].allows('\u{e001}') && !c[1].allows('a'));
        assert!(c[2].allows('Q') && !c[2].allows('q'));
    }

    #[test]
    fn chains_intern_by_value_and_the_page_scope_is_restored() {
        let a = intern_chain(vec![Cand {
            font: FontId(7),
            ranges: None,
        }]);
        let b = intern_chain(vec![Cand {
            font: FontId(7),
            ranges: None,
        }]);
        assert_eq!(a, b);
        assert_ne!(a, ChainId::NONE);
        assert_eq!(intern_chain(Vec::new()), ChainId::NONE);
        assert_eq!(chain(a).len(), 1);

        assert!(current_page_fonts().is_none());
        let p = Arc::new(PageFonts::default());
        with_page_fonts(p, || assert!(current_page_fonts().is_some()));
        assert!(current_page_fonts().is_none());
    }

    fn axis(tag: &[u8; 4], min: i32, default: i32, max: i32) -> Axis {
        Axis {
            tag: *tag,
            min,
            default,
            max,
        }
    }

    #[test]
    fn axes_are_set_to_what_is_asked_and_the_face_allows() {
        let axes = [
            axis(b"wght", 100_000, 100_000, 900_000),
            axis(b"wdth", 75_000, 100_000, 100_000),
            axis(b"slnt", -10_000, 0, 0),
            axis(b"opsz", 14_000, 14_000, 32_000),
        ];
        let (all, normal) = ((100_000, 900_000), FaceStyle::Normal);
        let cut = |want: &Want| cut_for(&axes, &Meant::new(all, normal), want).axes;
        // One that starts at its thinnest is not left there.
        let regular = Want::new(400_000, normal);
        assert_eq!(cut(&regular), [(*b"wght", 400_000)]);
        let mut want = Want {
            stretch: 50_000,
            size: Some(100),
            ..Want::new(950_000, normal)
        };
        let most = [(*b"wght", 900_000), (*b"wdth", 75_000), (*b"opsz", 32_000)];
        assert_eq!(cut(&want), most);
        // What the page says of an axis itself comes last.
        want.settings = vec![(*b"wght", 150_000), (*b"opsz", 14_000), (*b"none", 1)];
        assert_eq!(cut(&want), [(*b"wght", 150_000), (*b"wdth", 75_000)]);
        // A face for one weight is at that weight, and is thickened if it is a thin one.
        let bold = Want::new(700_000, normal);
        let one = cut_for(&axes, &Meant::new((400_000, 400_000), normal), &bold);
        assert_eq!((one.axes, one.bold), (vec![(*b"wght", 400_000)], true));
        assert!(!cut_for(&axes, &Meant::new(all, normal), &bold).bold);
        // An axis for the slant is used by a face that says it is slanted, and by no other.
        let italic = Want::new(100_000, FaceStyle::Italic);
        let own = cut_for(&axes, &Meant::new(all, FaceStyle::Oblique), &italic);
        assert_eq!((own.axes, own.slant), (vec![(*b"slnt", -10_000)], false));
        assert!(cut_for(&axes, &Meant::new(all, normal), &italic).slant);
    }

    #[test]
    fn the_width_counts_before_the_style_and_the_weight() {
        let wide = |lo: i32, hi: i32, id: u32| {
            let mut f = face("f", (400_000, 400_000), FaceStyle::Normal, &[], id);
            f.of.stretch = (lo * 1000, hi * 1000);
            f
        };
        let p = PageFonts {
            faces: vec![wide(75, 75, 1), wide(100, 100, 2), wide(125, 150, 3)],
            ..PageFonts::default()
        };
        let first = |stretch: i32| {
            let want = Want {
                stretch: stretch * 1000,
                ..plain(700_000, FaceStyle::Normal)
            };
            ids(&p.candidates("f", &want))[0]
        };
        assert_eq!((first(100), first(130), first(75)), (2, 3, 1));
        // Of two that it is between, the narrower for a narrow one.
        assert_eq!((first(90), first(110), first(50)), (1, 3, 1));
    }

    #[test]
    fn a_cut_is_a_face_of_its_own_and_made_once() {
        let file = include_bytes!("../../../tests/fonts/PxVar.ttf");
        let id = register_font(file).unwrap();
        let used = web_usage();
        let all = (100_000, 900_000);
        let of = Meant::new(all, FaceStyle::Normal);
        let at = |w| wear(id, &of, &Want::new(w, FaceStyle::Normal));
        assert_eq!(at(100_000), id);
        let heavy = at(900_000);
        assert!(heavy != id && heavy == at(900_000) && heavy != at(500_000));
        let width = |id: FontId| {
            let f = web_face(id).unwrap().font;
            f.advance(f.glyph_index('n').unwrap())
        };
        assert_eq!((width(id), width(heavy)), (Some(500), Some(800)));
        assert_eq!(web_usage().1, used.1, "no bytes of its own");
        // One that the page wants half as large, with lines that go by what it says.
        let fit = Fit {
            size: 50_000,
            ascent: Some(120_000),
            line_gap: Some(10_000),
            ..Fit::default()
        };
        let small = Meant { fit, ..of };
        let small = wear(id, &small, &Want::new(100_000, FaceStyle::Normal));
        let (own, of) = (web_face(id).unwrap(), web_face(small).unwrap());
        let em = own.font.units_per_em();
        assert_eq!(of.font.units_per_em(), 2 * em);
        assert_eq!(of.font.ascent(), (2 * em / 10 * 12) as i16);
        assert_eq!(of.font.line_gap(), (2 * em / 10) as i16);
        assert_eq!(of.font.descent(), own.font.descent());
        assert_eq!(
            px_text::shaper::Shaper::units_per_em(of.shaper.unwrap()),
            2 * em
        );
        // One that is not there is left alone.
        let gone = FontId(WEB_BASE + 50_000);
        let bold = Want::new(700_000, FaceStyle::Italic);
        assert_eq!(
            wear(
                gone,
                &Meant::new((400_000, 400_000), FaceStyle::Normal),
                &bold
            ),
            gone
        );
    }

    #[test]
    fn only_the_files_that_a_text_needs_are_loaded() {
        use px_css::font_face::{FontDisplay, FontFaceDecl, FontSource, FormatHint};
        let latin = vec![(0, 0xFF)];
        let greek = vec![(0x370, 0x3FF)];
        let decl = |family: &str,
                    weight: style::values::CSSFloat,
                    style,
                    ranges: &[(u32, u32)],
                    url: &str| {
            let source = FontSource {
                url: url.to_owned(),
                format: FormatHint::Any,
            };
            FontFaceDecl {
                family: family.to_owned(),
                sources: vec![source],
                local: Vec::new(),
                weight: (weight, weight),
                style,
                stretch: (100.0, 100.0),
                size_adjust: 1.0,
                ascent: None,
                descent: None,
                line_gap: None,
                ranges: ranges.to_vec(),
                display: FontDisplay::Auto,
            }
        };
        let mut all = Vec::new();
        for (weight, name) in [(400.0, "regular"), (700.0, "bold")] {
            for (script, ranges) in [("greek", &greek), ("latin", &latin)] {
                let url = format!("{name}-{script}");
                all.push(decl("Shop Sans", weight, FaceStyle::Normal, ranges, &url));
            }
        }
        all.push(decl(
            "Shop Sans",
            400.0,
            FaceStyle::Italic,
            &latin,
            "italic-latin",
        ));
        all.push(decl("Never Used", 400.0, FaceStyle::Normal, &[], "never"));
        let of = |weight, style, text: &str| Use {
            families: vec!["shop sans".to_owned(), "missing".to_owned()],
            want: Want::new(weight, style),
            chars: text.chars().collect(),
        };
        let urls = |uses: &[Use]| -> Vec<String> {
            let needed = needed(all.clone(), uses);
            needed.iter().map(|d| d.sources[0].url.clone()).collect()
        };
        let regular = of(400_000, FaceStyle::Normal, "Bike");
        assert_eq!(urls(std::slice::from_ref(&regular)), ["regular-latin"]);
        // The nearest weight, and each script that is there.
        let bold = of(600_000, FaceStyle::Normal, "Bike \u{3B1}");
        assert_eq!(
            urls(&[regular, bold]),
            ["regular-latin", "bold-greek", "bold-latin"]
        );
        // What the best face does not have comes from the next best.
        let italic = of(400_000, FaceStyle::Italic, "Bike \u{3B1}");
        assert_eq!(urls(&[italic]), ["regular-greek", "italic-latin"]);
        assert!(urls(&[of(400_000, FaceStyle::Normal, "\u{4E00}")]).is_empty());
    }
}
