//! What media queries ask that stylo's Servo half does not know, and asking them where
//! there is no style engine: of a `<source media>` and a `sizes` attribute.
//!
//! A feature that is not known is neither there nor not there, so that a rule inside of
//! `@media (prefers-reduced-motion: no-preference)` goes for nobody, and one inside of
//! `not (…)` neither. So every such question is written as one of the width of the window
//! that has the same answer, and a number that says which one it was: no page asks for less
//! than no width. What script is told has the question again ([`written`]).
//!
//! The answers are the same for everybody. None is what the system of the reader says, as
//! that would tell sites about it.

use std::borrow::Cow;
use std::cell::RefCell;

use style::context::QuirksMode;
use style::device::Device;
use style::media_queries::MediaList;
use style::parser::ParserContext;
use style::stylesheets::{CssRuleType, CustomMediaEvaluator, Origin};
use style::values::specified::source_size_list::SourceSizeList;
use style_traits::ParsingMode;

/// A feature, the values it can have, and the one that it has.
struct Feature {
    name: &'static str,
    values: &'static [&'static str],
    is: &'static str,
    /// Whether asking for the name alone is true.
    alone: bool,
}

const fn feature(
    name: &'static str,
    values: &'static [&'static str],
    is: &'static str,
    alone: bool,
) -> Feature {
    Feature {
        name,
        values,
        is,
        alone,
    }
}

const FEATURES: [Feature; 21] = [
    feature(
        "prefers-reduced-motion",
        &["no-preference", "reduce"],
        "no-preference",
        false,
    ),
    feature(
        "prefers-reduced-transparency",
        &["no-preference", "reduce"],
        "no-preference",
        false,
    ),
    feature(
        "prefers-reduced-data",
        &["no-preference", "reduce"],
        "no-preference",
        false,
    ),
    feature(
        "prefers-contrast",
        &["no-preference", "more", "less", "custom"],
        "no-preference",
        false,
    ),
    feature("forced-colors", &["none", "active"], "none", false),
    feature("inverted-colors", &["none", "inverted"], "none", false),
    feature(
        "display-mode",
        &[
            "browser",
            "fullscreen",
            "standalone",
            "minimal-ui",
            "picture-in-picture",
            "window-controls-overlay",
        ],
        "browser",
        true,
    ),
    feature("update", &["none", "slow", "fast"], "fast", true),
    feature(
        "scripting",
        &["none", "initial-only", "enabled"],
        "enabled",
        true,
    ),
    feature(
        "overflow-block",
        &["none", "scroll", "paged"],
        "scroll",
        true,
    ),
    feature("overflow-inline", &["none", "scroll"], "scroll", true),
    feature("dynamic-range", &["standard", "high"], "standard", true),
    feature(
        "video-dynamic-range",
        &["standard", "high"],
        "standard",
        true,
    ),
    feature("color-gamut", &["srgb", "p3", "rec2020"], "srgb", true),
    feature("color", &["8"], "8", true),
    feature("min-color", &["1", "2", "4", "8"], "", false),
    feature("color-index", &["0"], "0", false),
    feature("monochrome", &["0"], "0", false),
    feature("grid", &["0", "1"], "0", false),
    feature("-webkit-transform-3d", &["1", "0"], "1", true),
    feature("transform-3d", &["1", "0"], "1", true),
];

/// What the numbers start with.
const FROM: usize = 900_000;

/// Which one this question is, and its answer.
fn asked(name: &str, value: Option<&str>) -> Option<(usize, bool)> {
    let row = FEATURES
        .iter()
        .position(|f| f.name.eq_ignore_ascii_case(name))?;
    let f = FEATURES.get(row)?;
    let Some(value) = value else {
        return Some((row * 10, f.alone));
    };
    let at = f
        .values
        .iter()
        .position(|v| v.eq_ignore_ascii_case(value))?;
    // The one that has no value of its own is for each of them.
    Some((row * 10 + at + 1, f.is.is_empty() || f.values[at] == f.is))
}

/// The question that has this number.
fn question(number: usize) -> Option<String> {
    let f = FEATURES.get(number / 10)?;
    match number % 10 {
        0 => Some(f.name.to_owned()),
        n => Some(format!("{}: {}", f.name, f.values.get(n - 1)?)),
    }
}

/// A list of media queries as stylo can read it.
pub(crate) fn readable(queries: &str) -> Cow<'_, str> {
    let mut out = String::new();
    let mut copied = 0;
    for (open, _) in queries.match_indices('(') {
        let before = queries[..open].bytes().next_back();
        // `url(…)` and `supports(…)` have something else in them. `and(` is not a query.
        if before.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
            continue;
        }
        let inside = &queries[open + 1..];
        let Some(len) = inside
            .find(['(', ')'])
            .filter(|n| inside[*n..].starts_with(')'))
        else {
            continue;
        };
        let (name, value) = match inside[..len].split_once(':') {
            Some((name, value)) => (name.trim(), Some(value.trim())),
            None => (inside[..len].trim(), None),
        };
        if let Some((which, answer)) = asked(name, value) {
            let end = if answer { "min" } else { "max" };
            out.push_str(&queries[copied..=open]);
            out.push_str(&format!("{end}-width: -{}px", FROM + which));
            copied = open + 1 + len;
        }
    }
    if copied == 0 {
        return Cow::Borrowed(queries);
    }
    out.push_str(&queries[copied..]);
    Cow::Owned(out)
}

/// What stylo wrote, with the questions that were asked.
pub(crate) fn written(mut text: String) -> String {
    for end in ["(min-width: -", "(max-width: -"] {
        let mut from = 0;
        while let Some(at) = text[from..].find(end).map(|n| from + n) {
            from = at + 1;
            let number = &text[at + end.len()..];
            let Some(len) = number.find("px)") else { break };
            let which = number[..len].parse::<usize>().ok();
            if let Some(q) = which.and_then(|n| n.checked_sub(FROM)).and_then(question) {
                text.replace_range(from..at + end.len() + len + 2, &q);
            }
        }
    }
    text
}

/// What a page is shown on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum On {
    #[default]
    Screen,
    Paper,
}

/// A window of this size, or a sheet of paper, with nothing in it.
pub(crate) fn device(size: (f32, f32), quirks_mode: QuirksMode, dark: bool, on: On) -> Device {
    let size = euclid::Size2D::new(size.0, size.1);
    Device::new(
        match on {
            On::Screen => style::media_queries::MediaType::screen(),
            On::Paper => style::media_queries::MediaType::print(),
        },
        quirks_mode,
        size,
        // Device pixels equal CSS pixels: no HiDPI scaling to model before
        // there is a window (Phase 8 owns the surface).
        euclid::Size2D::new(size.width, size.height),
        euclid::Scale::new(1.0),
        Box::new(crate::engine::InitialFontMetrics),
        style::properties::ComputedValues::initial_values_with_font_override(
            style::properties::style_structs::Font::initial_values(),
        ),
        // Light, and not read from the OS. A user-agent that follows the
        // system theme is a fingerprinting surface (§1's threat model names
        // the cross-site tracker), so this is a deliberate constant until
        // there is a setting for it.
        if dark {
            style::queries::values::PrefersColorScheme::Dark
        } else {
            style::queries::values::PrefersColorScheme::Light
        },
        // A mouse, which can be over a thing and not press it, for everybody.
        Default::default(),
        Default::default(),
    )
}

/// Read something with a parser that knows it is in a list of media queries.
pub(crate) fn read<T>(
    text: &str,
    quirks_mode: QuirksMode,
    with: impl FnOnce(&mut ParserContext, &mut cssparser::Parser<'_, '_>) -> T,
) -> T {
    let url = crate::script::nowhere();
    let mut context = ParserContext::new(
        Origin::Author,
        &url,
        Some(CssRuleType::Media),
        ParsingMode::DEFAULT,
        quirks_mode,
        Default::default(),
        None,
        None,
        Default::default(),
    );
    let mut input = cssparser::ParserInput::new(text);
    with(&mut context, &mut cssparser::Parser::new(&mut input))
}

/// Whether a list of media queries goes for this device.
pub(crate) fn holds(queries: &str, device: &Device, quirks_mode: QuirksMode) -> bool {
    let list = read(&readable(queries), quirks_mode, MediaList::parse);
    list.evaluate(device, quirks_mode, &mut CustomMediaEvaluator::none())
}

thread_local! {
    /// The last window that was asked about: a page asks of the same one for each picture.
    static LAST: RefCell<Option<((u32, u32), Device)>> = const { RefCell::new(None) };
}

fn with_window<T>(size: (u32, u32), ask: impl FnOnce(&Device) -> T) -> T {
    crate::engine::enable_the_css_this_engine_claims_to_support();
    LAST.with_borrow_mut(|last| {
        if last.as_ref().is_none_or(|l| l.0 != size) {
            let of = device(
                (size.0 as f32, size.1 as f32),
                QuirksMode::NoQuirks,
                false,
                On::Screen,
            );
            *last = Some((size, of));
        }
        let (_, device) = last.as_ref().expect("it was put there");
        ask(device)
    })
}

/// Whether a list of media queries goes for a window of this size. An empty one does, and
/// one that cannot be read does not.
#[must_use]
pub fn goes_for(queries: &str, window: (u32, u32)) -> bool {
    queries.trim().is_empty() || with_window(window, |d| holds(queries, d, QuirksMode::NoQuirks))
}

/// How wide a picture is going to be, by its `sizes` attribute: the size of the first entry
/// whose condition holds (HTML, "parse a sizes attribute").
#[must_use]
pub fn slot(sizes: &str, window: (u32, u32)) -> u32 {
    let list = read(&readable(sizes), QuirksMode::NoQuirks, |c, input| {
        SourceSizeList::parse(c, input)
    });
    let wide = with_window(window, |d| list.evaluate(d, QuirksMode::NoQuirks));
    u32::try_from(wide.to_nearest_px()).unwrap_or(0)
}
