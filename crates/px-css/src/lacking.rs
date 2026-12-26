//! Properties that every browser has and stylo's Servo half does not parse, and how the
//! cascade carries them all the same: as custom properties under a name no page has.
//!
//! `-webkit-line-clamp: 2` in a sheet, a `style` attribute or a condition is read as
//! `--\u{F8FF}-webkit-line-clamp: 2`. So it takes part in the cascade as every declaration
//! does, with its layer, its importance and its `var()`s, and nothing of stylo is changed.
//! What script is told has the names that the page wrote ([`written`]).
//!
//! `@container` is gone about in the same way: see [`readable`].
//!
//! A custom property takes any value, so one that cannot be read counts as the initial one
//! and does not leave the declaration before it in place.

use std::borrow::Cow;
use std::sync::LazyLock;

use app_units::Au;
use style::properties::ComputedValues;
use style::values::computed::Color;
use style::values::specified::box_::DisplayInside;
use style_traits::ToCss;

use crate::paint::LineStyle;

/// Before the name of a property that is ours: a character of the private use area.
const MARK: &str = "--\u{F8FF}";

/// A property that stylo lacks.
struct Lacking {
    name: &'static str,
    inherits: bool,
    initial: &'static str,
    /// What `@property` says of its values.
    syntax: &'static str,
}

const BOX_ORIENT: &str = "-webkit-box-orient";
const LINE_CLAMP: &str = "-webkit-line-clamp";
const TEXT_FILL: &str = "-webkit-text-fill-color";
const STROKE_COLOR: &str = "-webkit-text-stroke-color";
const STROKE_WIDTH: &str = "-webkit-text-stroke-width";
const RULE_WIDTH: &str = "column-rule-width";
const RULE_STYLE: &str = "column-rule-style";
const RULE_COLOR: &str = "column-rule-color";
const RESIZE: &str = "resize";
const BARS: &str = "scrollbar-width";
const ANCHOR: &str = "overflow-anchor";
const BAR_COLOR: &str = "scrollbar-color";
const ACCENT: &str = "accent-color";

const INSIDE: &str = "break-inside";

const WRAP: &str = "text-wrap-style";
const SKIP: &str = "text-decoration-skip-ink";
const PIECES: &str = "box-decoration-break";
const FIELD: &str = "field-sizing";
const LEANT: &str = "font-synthesis-style";

/// What `@page` rules say of the paper. Stylo has them in its other half only, so they are
/// read as rules for the root, whose cascade is the one that they have among themselves.
/// Nothing says to a page that there are such properties.
const PAPER: [Lacking; 6] = [
    any("page-size", false, "auto"),
    any("page-margin", false, "auto"),
    any("page-margin-top", false, "auto"),
    any("page-margin-right", false, "auto"),
    any("page-margin-bottom", false, "auto"),
    any("page-margin-left", false, "auto"),
];

/// The widths of a line.
const WIDTH: &str = "<length>|thin|medium|thick";

const ALL: [Lacking; 48] = [
    any(LEANT, true, "auto"),
    any(PIECES, false, "slice"),
    any(FIELD, false, "fixed"),
    any(SKIP, true, "auto"),
    any(WRAP, true, "auto"),
    any(INSIDE, false, "auto"),
    any("break-before", false, "auto"),
    any("break-after", false, "auto"),
    any(BOX_ORIENT, false, "horizontal"),
    any(LINE_CLAMP, false, "none"),
    any(TEXT_FILL, true, "currentcolor"),
    any(RULE_STYLE, false, "none"),
    any(RULE_COLOR, false, "currentcolor"),
    Lacking {
        name: RULE_WIDTH,
        inherits: false,
        initial: "medium",
        syntax: WIDTH,
    },
    any(STROKE_COLOR, true, "currentcolor"),
    Lacking {
        name: STROKE_WIDTH,
        inherits: true,
        initial: "0px",
        syntax: WIDTH,
    },
    any(BARS, false, "auto"),
    any(ANCHOR, false, "auto"),
    any(BAR_COLOR, true, "auto"),
    any(ACCENT, true, "auto"),
    any(RESIZE, false, "none"),
    any("scroll-behavior", false, "auto"),
    any("scroll-snap-type", false, "none"),
    any("scroll-snap-align", false, "none"),
    any("scroll-snap-stop", false, "normal"),
    room("scroll-margin-top"),
    room("scroll-margin-right"),
    room("scroll-margin-bottom"),
    room("scroll-margin-left"),
    room("scroll-padding-top"),
    room("scroll-padding-right"),
    room("scroll-padding-bottom"),
    room("scroll-padding-left"),
    // Of what is in an `<svg>`; `px-image` reads their values.
    any("text-anchor", true, "start"),
    any("dominant-baseline", true, "auto"),
    any("alignment-baseline", false, "baseline"),
    any("paint-order", true, "normal"),
    any("clip-rule", true, "nonzero"),
    any("stop-color", false, "black"),
    any("stop-opacity", false, "1"),
    any("vector-effect", false, "none"),
    any("flood-color", false, "black"),
    any("flood-opacity", false, "1"),
    any("color-interpolation-filters", true, "linearRGB"),
    any("transform-box", false, "view-box"),
    any("marker-start", true, "none"),
    any("marker-mid", true, "none"),
    any("marker-end", true, "none"),
];

/// Properties that stylo parses for its other half and that nothing here does. Under a name
/// that nobody knows, so that neither a sheet nor a script that asks is told that they are
/// there (ADR 055): a page then does without, or has a way of its own.
const NOT_DONE: [&str; 13] = [
    "animation-timeline",
    "animation-range-start",
    "animation-range-end",
    "font-size-adjust",
    "math-depth",
    "math-style",
    "offset-path",
    "position-area",
    "position-try-fallbacks",
    "text-decoration-inset",
    "text-orientation",
    "view-transition-class",
    "view-transition-name",
];

/// Before the name of one of them.
const NOBODYS: &str = "-\u{F8FF}-";

/// One whose value is only read here.
const fn any(name: &'static str, inherits: bool, initial: &'static str) -> Lacking {
    Lacking {
        name,
        inherits,
        initial,
        syntax: "*",
    }
}

/// One that is a length, which stylo then works out.
const fn room(name: &'static str) -> Lacking {
    Lacking {
        name,
        inherits: false,
        initial: "0px",
        syntax: "<length-percentage>",
    }
}

/// What sizes were called before the names were settled.
const OLD_SIZES: [(&str, &str); 7] = [
    ("-webkit-fit-content", "fit-content"),
    ("-moz-fit-content", "fit-content"),
    ("-webkit-max-content", "max-content"),
    ("-moz-max-content", "max-content"),
    ("-webkit-min-content", "min-content"),
    ("-moz-min-content", "min-content"),
    ("-moz-available", "-webkit-fill-available"),
];

/// A `filter` that names a `<filter>`, as it was written: stylo has none of those in this
/// half. The property itself is then [`BY_NAME`], so that a later one takes its place.
const FILTER: Lacking = any("filter-by-name", false, "none");

/// Which part of a shape in a drawing takes the pointer, where `pointer-events` is not `none`
/// (SVG 2, section 15.6): of the property itself stylo has only the two words that boxes know.
const TOUCHED: Lacking = any("touched", true, "auto");
const TOUCH: &str = "pointer-events";

/// What says so: as many turns as nobody has a reason to write.
const BY_NAME: &str = "hue-rotate(7200deg)";

/// Values that stylo does not know, and what they come to where they are used today: a
/// `-webkit-box` is a block whose lines are counted, `break-word` breaks as `anywhere`
/// does (CSS Text 3, section 5.2), and `sticky` once had a prefix.
const VALUES: [(&str, &str, &str); 26] = [
    ("display", "-webkit-box", "display:flow-root"),
    ("display", "-webkit-inline-box", "display:inline-block"),
    ("position", "-webkit-sticky", "position:sticky"),
    // `always` was about pages when it had this name.
    ("page-break-before", "always", "--\u{F8FF}break-before:page"),
    ("page-break-after", "always", "--\u{F8FF}break-after:page"),
    ("word-break", "break-word", "overflow-wrap:anywhere"),
    // The last lines of a text are not looked at twice here, so `pretty` is as `auto`.
    (
        "text-wrap",
        "wrap",
        "text-wrap-mode:wrap;--\u{F8FF}text-wrap-style:auto",
    ),
    (
        "text-wrap",
        "nowrap",
        "text-wrap-mode:nowrap;--\u{F8FF}text-wrap-style:auto",
    ),
    (
        "text-wrap",
        "auto",
        "text-wrap-mode:wrap;--\u{F8FF}text-wrap-style:auto",
    ),
    (
        "text-wrap",
        "balance",
        "text-wrap-mode:wrap;--\u{F8FF}text-wrap-style:balance",
    ),
    (
        "text-wrap",
        "wrap balance",
        "text-wrap-mode:wrap;--\u{F8FF}text-wrap-style:balance",
    ),
    (
        "text-wrap",
        "balance wrap",
        "text-wrap-mode:wrap;--\u{F8FF}text-wrap-style:balance",
    ),
    (
        "text-wrap",
        "stable",
        "text-wrap-mode:wrap;--\u{F8FF}text-wrap-style:auto",
    ),
    (
        "text-wrap",
        "pretty",
        "text-wrap-mode:wrap;--\u{F8FF}text-wrap-style:auto",
    ),
    (
        "text-wrap",
        "initial",
        "text-wrap-mode:initial;--\u{F8FF}text-wrap-style:initial",
    ),
    (
        "text-wrap",
        "inherit",
        "text-wrap-mode:inherit;--\u{F8FF}text-wrap-style:inherit",
    ),
    // Which part of a drawing takes the pointer: said a second time, as [`TOUCHED`].
    (
        "pointer-events",
        "auto",
        "pointer-events:auto;--\u{F8FF}touched:auto",
    ),
    (
        "pointer-events",
        "all",
        "pointer-events:auto;--\u{F8FF}touched:all",
    ),
    (
        "pointer-events",
        "fill",
        "pointer-events:auto;--\u{F8FF}touched:fill",
    ),
    (
        "pointer-events",
        "stroke",
        "pointer-events:auto;--\u{F8FF}touched:stroke",
    ),
    (
        "pointer-events",
        "visible",
        "pointer-events:auto;--\u{F8FF}touched:visible",
    ),
    (
        "pointer-events",
        "visibleFill",
        "pointer-events:auto;--\u{F8FF}touched:visibleFill",
    ),
    (
        "pointer-events",
        "visibleStroke",
        "pointer-events:auto;--\u{F8FF}touched:visibleStroke",
    ),
    (
        "pointer-events",
        "visiblePainted",
        "pointer-events:auto;--\u{F8FF}touched:visiblePainted",
    ),
    (
        "pointer-events",
        "painted",
        "pointer-events:auto;--\u{F8FF}touched:painted",
    ),
    (
        "pointer-events",
        "bounding-box",
        "pointer-events:auto;--\u{F8FF}touched:bounding-box",
    ),
];

/// The first line of a list of tracks that stands for `subgrid`: stylo has the word only in
/// its other half. The names of lines that come after it are kept, with a track of nothing
/// after each, since a list has to have tracks. Whoever lays grids out looks for this.
pub const SUBGRID: &str = "--\u{F8FF}subgrid";

/// Names from before a property had one of its own.
const OLD_NAMES: [(&str, &str); 18] = [
    ("-webkit-box-decoration-break", PIECES),
    ("-webkit-margin-start", "margin-inline-start"),
    ("-webkit-margin-end", "margin-inline-end"),
    ("-webkit-padding-start", "padding-inline-start"),
    ("-webkit-padding-end", "padding-inline-end"),
    ("-webkit-columns", "columns"),
    ("-webkit-column-count", "column-count"),
    ("-webkit-column-width", "column-width"),
    ("-webkit-column-gap", "column-gap"),
    ("-webkit-column-rule-width", RULE_WIDTH),
    ("-webkit-column-rule-style", RULE_STYLE),
    ("-webkit-column-rule-color", RULE_COLOR),
    ("-webkit-column-break-inside", "break-inside"),
    ("page-break-inside", "break-inside"),
    ("page-break-before", "break-before"),
    ("page-break-after", "break-after"),
    ("-webkit-backdrop-filter", "backdrop-filter"),
    ("-moz-tab-size", "tab-size"),
];

/// Every property that is only another way to say others which are ours: what it says, in
/// the order in which it says them.
const TOGETHER: [(&str, &[&str]); 21] = [
    ("font-synthesis", &["font-synthesis-weight", LEANT]),
    ("container", &["container-name", "container-type"]),
    ("text-wrap", &["text-wrap-mode", WRAP]),
    ("column-rule", &[RULE_WIDTH, RULE_STYLE, RULE_COLOR]),
    ("-webkit-column-rule", &[RULE_WIDTH, RULE_STYLE, RULE_COLOR]),
    ("-webkit-text-stroke", &[STROKE_WIDTH, STROKE_COLOR]),
    ("marker", &["marker-start", "marker-mid", "marker-end"]),
    ("scroll-margin", &ROOM_OUTSIDE),
    (
        "scroll-margin-block",
        &["scroll-margin-top", "scroll-margin-bottom"],
    ),
    (
        "scroll-margin-inline",
        &["scroll-margin-left", "scroll-margin-right"],
    ),
    ("scroll-margin-block-start", &["scroll-margin-top"]),
    ("scroll-margin-block-end", &["scroll-margin-bottom"]),
    ("scroll-margin-inline-start", &["scroll-margin-left"]),
    ("scroll-margin-inline-end", &["scroll-margin-right"]),
    ("scroll-padding", &ROOM_INSIDE),
    (
        "scroll-padding-block",
        &["scroll-padding-top", "scroll-padding-bottom"],
    ),
    (
        "scroll-padding-inline",
        &["scroll-padding-left", "scroll-padding-right"],
    ),
    ("scroll-padding-block-start", &["scroll-padding-top"]),
    ("scroll-padding-block-end", &["scroll-padding-bottom"]),
    ("scroll-padding-inline-start", &["scroll-padding-left"]),
    ("scroll-padding-inline-end", &["scroll-padding-right"]),
];

const ROOM_OUTSIDE: [&str; 4] = [
    "scroll-margin-top",
    "scroll-margin-right",
    "scroll-margin-bottom",
    "scroll-margin-left",
];
const ROOM_INSIDE: [&str; 4] = [
    "scroll-padding-top",
    "scroll-padding-right",
    "scroll-padding-bottom",
    "scroll-padding-left",
];

/// The names that are only another way to say others.
pub(crate) fn other_names() -> impl Iterator<Item = &'static str> {
    let old = OLD_NAMES.iter().map(|o| o.0);
    // Nobody but one browser has those.
    let old = old.filter(|n| !n.starts_with("-moz-"));
    TOGETHER.iter().map(|t| t.0).chain(old)
}

/// What a property says that is only another way to say others.
pub(crate) fn said_by(name: &str) -> Option<Vec<&'static str>> {
    if let Some(t) = TOGETHER.iter().find(|t| t.0.eq_ignore_ascii_case(name)) {
        return Some(t.1.to_vec());
    }
    let old = OLD_NAMES.iter().find(|o| o.0.eq_ignore_ascii_case(name))?;
    Some(vec![old.1])
}

/// Such a property out of the values of what it says. Empty where it cannot say them.
pub(crate) fn together(name: &str, values: &[String], computed: bool) -> String {
    if values.iter().any(String::is_empty) {
        return String::new();
    }
    let name = name.to_ascii_lowercase();
    match values {
        [one] => one.clone(),
        [mode, how] if name == "text-wrap" => match (&**mode, &**how) {
            (_, "auto") => mode.clone(),
            ("wrap", _) => how.clone(),
            _ => format!("{mode} {how}"),
        },
        [is, kind] if name == "container" && kind == "normal" => is.clone(),
        [is, kind] if name == "container" => format!("{is} / {kind}"),
        [start, end] if name.starts_with("scroll-") && start == end => start.clone(),
        [a, b, c] if name == "marker" => {
            if a == b && b == c {
                a.clone()
            } else {
                String::new()
            }
        }
        [top, right, bottom, left] => {
            let most = match (left == right, top == bottom, top == right) {
                (false, _, _) => 4,
                (_, false, _) => 3,
                (_, _, false) => 2,
                _ => 1,
            };
            let all = [top, right, bottom, left].map(String::as_str);
            all.get(..most).unwrap_or_default().join(" ")
        }
        _ if computed => values.join(" "),
        _ => {
            // What it would be anyway is not said.
            let usual = ["medium", "none", "currentcolor", "0px"];
            let mut all: Vec<&str> = values.iter().map(String::as_str).collect();
            all.retain(|v| !usual.iter().any(|u| v.eq_ignore_ascii_case(u)));
            match all.is_empty() {
                true => values.first().cloned().unwrap_or_default(),
                false => all.join(" "),
            }
        }
    }
}

/// Say to stylo which of them are not inherited.
pub(crate) fn registrations() -> String {
    let one = |p: &Lacking| {
        let (name, syntax, inherits) = (p.name, p.syntax, p.inherits);
        let initial = match syntax {
            "*" => String::new(),
            _ => format!(";initial-value:{}", p.initial),
        };
        format!("@property {MARK}{name}{{syntax:\"{syntax}\";inherits:{inherits}{initial}}}")
    };
    ALL.iter()
        .chain([&FILTER, &TOUCHED])
        .chain(&PAPER)
        .map(one)
        .collect()
}

/// The name under which the cascade has a property.
pub(crate) fn name_of(name: &str) -> Cow<'_, str> {
    match ALL.iter().find(|p| p.name.eq_ignore_ascii_case(name)) {
        Some(p) => Cow::Owned(format!("{MARK}{}", p.name)),
        None => Cow::Borrowed(name),
    }
}

/// Whether nothing here does what a property says.
pub(crate) fn is_not_done(name: &str) -> bool {
    NOT_DONE.iter().any(|n| n.eq_ignore_ascii_case(name))
}

/// The names of all.
pub(crate) fn names() -> impl Iterator<Item = &'static str> {
    ALL.iter().map(|p| p.name)
}

/// Text that stylo wrote, with the names and the units that a page knows.
pub(crate) fn written(mut text: String) -> String {
    let unit = format!("var({MARK}cq");
    while let Some(at) = text.find(&unit) {
        // `calc(10 * var(--?cqw,1vw))`, as `readable` wrote it.
        let start = text.get(..at).and_then(|t| t.rfind("calc("));
        let end = text.get(at..).and_then(|t| t.find("))")).map(|n| at + n);
        let (Some(start), Some(end)) = (start, end) else {
            break;
        };
        let number = text.get(start + 5..at).unwrap_or_default();
        let number = number.trim_end_matches([' ', '*']).to_owned();
        let name = text.get(at + 4 + MARK.len()..end).unwrap_or_default();
        let name = name.split(',').next().unwrap_or_default().to_owned();
        text.replace_range(start..end + 2, &(number + &name));
    }
    let marked = format!("[{SUBGRID}] 0px");
    while let Some(at) = text.find(&marked) {
        let after = at + marked.len();
        let end = text.get(after..).and_then(|t| t.find(['/', ';', '}']));
        let end = end.map_or(text.len(), |n| after + n);
        let names = text.get(after..end).unwrap_or_default();
        let names = names.replace(" 0px", "");
        text.replace_range(at..end, &format!("subgrid{names}"));
    }
    // One declaration of the page's that is two here.
    let mark = format!("{MARK}{}:", FILTER.name);
    while let Some(at) = text.find(&mark) {
        let end = end_of_value(&text, at + mark.len());
        let named = text.get(at + mark.len()..end).unwrap_or_default();
        let named = named.trim().to_owned();
        let after = text.get(end..).unwrap_or_default();
        let kept = after.trim_start_matches(';').trim_start().len();
        let end = text.len() - kept;
        text.replace_range(at..end, "");
        let before = text.get(..at).and_then(|t| t.rfind(BY_NAME));
        if let Some(one) = before {
            text.replace_range(one..one + BY_NAME.len(), &named);
        }
        text.truncate(text.trim_end().len());
    }
    let mark = format!("{MARK}{}:", TOUCHED.name);
    while let Some(at) = text.find(&mark) {
        let end = end_of_value(&text, at + mark.len());
        let said = text.get(at + mark.len()..end).unwrap_or_default();
        let said = said.trim().to_owned();
        let after = text.get(end..).unwrap_or_default();
        let kept = after.trim_start_matches(';').trim_start().len();
        text.replace_range(at..text.len() - kept, "");
        let first = text.get(..at).and_then(|t| t.rfind("pointer-events: auto"));
        if let Some(one) = first {
            text.replace_range(
                one..one + "pointer-events: auto".len(),
                &format!("{TOUCH}: {said}"),
            );
        }
        text.truncate(text.trim_end().len());
    }
    crate::behind::written(&mut text);
    let text = crate::media::written(text);
    if text.contains(MARK) || text.contains(NOBODYS) {
        text.replace(MARK, "").replace(NOBODYS, "")
    } else {
        text
    }
}

fn is_name(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'\\' || b >= 0x80
}

/// Past the comment, the string or the address that starts here, if one does.
fn past(css: &[u8], at: usize) -> Option<usize> {
    let rest = css.get(at..)?;
    let end_of = |from: usize, with: &[u8]| {
        let inside = rest.get(from..).unwrap_or_default();
        let found = inside.windows(with.len()).position(|w| w == with);
        found.map_or(css.len(), |n| at + from + n + with.len())
    };
    if rest.starts_with(b"/*") {
        return Some(end_of(2, b"*/"));
    }
    let quote = *rest.first()?;
    if quote == b'"' || quote == b'\'' {
        let mut i = 1;
        while let Some(b) = rest.get(i) {
            match *b {
                b'\\' => i += 1,
                b'\n' => break,
                b if b == quote => return Some(at + i + 1),
                _ => {}
            }
            i += 1;
        }
        return Some((at + i).min(css.len()));
    }
    let head = rest.get(..4)?;
    let after = rest.get(4..)?.iter().find(|b| !b.is_ascii_whitespace());
    let quoted = after.is_some_and(|b| matches!(b, b'"' | b'\''));
    (head.eq_ignore_ascii_case(b"url(") && !quoted).then(|| end_of(4, b")"))
}

/// What a block that is open is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Block {
    /// Rules, as in `@media`, and how many of the conditions around it hold for them.
    Rules(usize),
    /// Declarations, and rules nested in them.
    Style,
    /// What sheets of paper are like (`@page`).
    Page,
    /// Something that has no elements, like `@keyframes`.
    Other,
}

/// Units of the height of a line, which stylo takes for nothing when the line has the
/// height that its font wants (`line-height: normal`), and about what fonts want then.
const LINES: [(&str, &str); 2] = [("lh", "1.15em"), ("rlh", "1.15rem")];

/// The units that are parts of a container's box, and what they are where there is none.
const UNITS: [(&str, &str); 6] = [
    ("cqw", "1vw"),
    ("cqh", "1vh"),
    ("cqi", "1vw"),
    ("cqb", "1vh"),
    ("cqmin", "1vmin"),
    ("cqmax", "1vmax"),
];

/// The declarations that say how long those units are inside a box this large. Its height
/// is `None` where only its width may be asked about.
pub(crate) fn units_in((wide, high): (Au, Option<Au>)) -> String {
    let part = |v: Au| f64::from(v.0) / 6000.0;
    let mut out = String::new();
    let mut say = |name: &str, v: f64| out.push_str(&format!("{MARK}{name}:{v}px;"));
    let w = part(wide);
    say("cqw", w);
    say("cqi", w);
    if let Some(h) = high.map(part) {
        say("cqh", h);
        say("cqb", h);
        say("cqmin", w.min(h));
        say("cqmax", w.max(h));
    }
    out
}

/// The state that an element has when a `@container` with this prelude goes for it.
fn state_of(prelude: &str) -> String {
    let mut out = String::from("\u{F8FF}");
    for b in prelude.trim().bytes() {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// The prelude that such a state stands for.
pub(crate) fn asked_by(state: &str) -> Option<String> {
    let hex = state.strip_prefix('\u{F8FF}')?.as_bytes();
    let digit = |b: &u8| char::from(*b).to_digit(16);
    let byte = |p: &[u8; 2]| {
        let [high, low] = p;
        u8::try_from(digit(high)? * 16 + digit(low)?).ok()
    };
    let (pairs, []) = hex.as_chunks::<2>() else {
        return None;
    };
    String::from_utf8(pairs.iter().map(byte).collect::<Option<_>>()?).ok()
}

/// Selectors that go only for elements with these states: `a, b::before` is
/// `a:where(…), b:where(…)::before`.
fn only_in(selectors: &str, states: &[String]) -> String {
    let which: String = states
        .iter()
        .map(|s| format!(":where(:state({s}))"))
        .collect();
    let bytes = selectors.as_bytes();
    let mut out = String::new();
    let (mut at, mut copied, mut depth) = (0, 0, 0_usize);
    // Where the pseudo-element of the selector starts, or where its last name ends.
    let mut pseudo = None;
    let mut last = 0;
    loop {
        let b = bytes.get(at).copied();
        if b.is_none() || (b == Some(b',') && depth == 0) {
            let put = pseudo.take().unwrap_or(last);
            out.push_str(selectors.get(copied..put).unwrap_or_default());
            out.push_str(&which);
            copied = put;
        }
        let Some(b) = b else { break };
        if let Some(next) = past(bytes, at) {
            if b != b'/' {
                last = next;
            }
            at = next;
            continue;
        }
        match b {
            b'\\' => at += 1,
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b':' if depth == 0 && pseudo.is_none() => {
                let rest = bytes.get(at + 1..).unwrap_or_default();
                let old = [
                    b"before".as_slice(),
                    b"after",
                    b"first-line",
                    b"first-letter",
                ];
                let starts = |n: &&[u8]| {
                    let head = rest.get(..n.len());
                    head.is_some_and(|h| h.eq_ignore_ascii_case(n))
                        && !rest.get(n.len()).is_some_and(|b| is_name(*b))
                };
                if rest.first() == Some(&b':') || old.iter().any(starts) {
                    pseudo = Some(at);
                }
            }
            _ => {}
        }
        at += 1;
        if !b.is_ascii_whitespace() && b != b',' {
            last = at;
        }
    }
    out.push_str(selectors.get(copied..).unwrap_or_default());
    out
}

/// Names of pseudo-classes and pseudo-elements that other browsers have or had, and what
/// they are called here.
const NAMES: [(&str, &str); 16] = [
    (":-webkit-any-link", ":any-link"),
    (":-webkit-autofill", ":autofill"),
    (":-webkit-any", ":is"),
    (":-moz-any", ":is"),
    (":-webkit-full-screen", ":fullscreen"),
    (
        ":in-range",
        ":not(:out-of-range):where(input):where([min],[max])",
    ),
    ("::-webkit-input-placeholder", "::placeholder"),
    ("::-webkit-file-upload-button", "::file-selector-button"),
    ("::-webkit-slider-thumb", "::slider-thumb"),
    ("::-webkit-slider-runnable-track", "::slider-track"),
    ("::-webkit-progress-bar", "::slider-track"),
    ("::-webkit-progress-value", "::slider-fill"),
    ("::-moz-progress-bar", "::slider-fill"),
    ("::-webkit-meter-bar", "::slider-track"),
    ("::-webkit-meter-optimum-value", "::slider-fill"),
    (":host-context", ":not(*):is"),
];

/// What a selector may ask for that nothing here is, so that it matches nothing. A selector
/// that cannot be read would take all the others of its rule with it.
const NEVER: [&str; 26] = [
    ":first-line",
    "::first-line",
    ":picture-in-picture",
    ":playing",
    ":paused",
    ":seeking",
    ":buffering",
    ":stalled",
    ":muted",
    ":volume-locked",
    ":target-within",
    ":active-view-transition",
    "::cue",
    "::cue-region",
    "::view-transition",
    "::highlight",
    "::target-text",
    "::spelling-error",
    "::grammar-error",
    "::search-text",
    "::picker",
    "::picker-icon",
    "::checkmark",
    "::column",
    "::scroll-marker",
    "::scroll-button",
];

/// Right to left is what says so, and what is in it.
const RTL: &str = ":is([dir=rtl i],[dir=rtl i] *)";

/// Past what is in the parentheses that open at `at`.
fn past_group(css: &[u8], mut at: usize) -> usize {
    let mut depth = 0_usize;
    while let Some(b) = css.get(at) {
        if let Some(next) = past(css, at) {
            at = next;
            continue;
        }
        at += 1;
        match b {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 {
            break;
        }
    }
    at
}

/// Selectors as stylo can read them, with what other browsers call by another name, and
/// with something that matches nothing for what is not to be had.
pub(crate) fn selectors(text: &str) -> Cow<'_, str> {
    let bytes = text.as_bytes();
    let mut to = Reader {
        css: text,
        out: String::new(),
        copied: 0,
    };
    let mut at = 0;
    while let Some(b) = bytes.get(at) {
        if let Some(next) = past(bytes, at) {
            at = next;
            continue;
        }
        if *b != b':' {
            // A name may have any character in it after one of these.
            at += if *b == b'\\' { 2 } else { 1 };
            continue;
        }
        let rest = bytes.get(at..).unwrap_or_default();
        let colons = rest.iter().take_while(|b| **b == b':').count();
        let name = rest.iter().skip(colons).take_while(|b| is_name(**b));
        let end = at + colons + name.count();
        let name = text.get(at..end).unwrap_or_default().to_ascii_lowercase();
        if name == ":dir" && bytes.get(end) == Some(&b'(') {
            let end = past_group(bytes, end);
            let is_rtl = text.get(at..end).is_some_and(|t| {
                let t = t.to_ascii_lowercase();
                t.contains("rtl")
            });
            let now = if is_rtl {
                RTL.to_owned()
            } else {
                format!(":not({RTL})")
            };
            to.put(at, end, &now);
            at = end;
            continue;
        }
        // Nothing is said here of a thumb that the pointer is on.
        let more = name.starts_with("::") && bytes.get(end) == Some(&b':');
        if let Some((_, now)) = NAMES.iter().find(|n| n.0 == name && !more) {
            to.put(at, end, now);
        } else if name.starts_with("::-webkit-")
            || name.starts_with("::view-transition-")
            || NEVER.contains(&&*name)
        {
            // And all that is said of it.
            let mut last = end;
            while let Some(b) = bytes.get(last) {
                last = match b {
                    b'(' | b'[' => past_group(bytes, last).max(last + 1),
                    b if is_name(*b) || matches!(b, b':' | b'.' | b'#') => last + 1,
                    _ => break,
                };
            }
            to.put(at, last, ":not(*)");
            at = last;
            continue;
        }
        at = end;
    }
    to.done()
}

/// A rule that takes the scrollbars from a box in the way of another browser
/// (`::-webkit-scrollbar { display: none }`): the selectors of the boxes, whose
/// `scrollbar-width` that is, and where the rule ends.
fn without_bars(css: &str, prelude: &str, open: usize) -> Option<(String, usize)> {
    const BAR: &str = "::-webkit-scrollbar";
    let end = css.get(open..)?.find('}')? + open + 1;
    let body = css.get(open + 1..end - 1)?;
    let all = prelude.split(',').map(str::trim);
    let all: Option<Vec<&str>> = all.map(|s| s.strip_suffix(BAR)).collect();
    let gone = body.split(';').filter_map(|d| d.split_once(':')).any(|d| {
        let value = d.1.trim().trim_end_matches("!important").trim();
        match d.0.trim() {
            "display" => value == "none",
            "width" | "height" => matches!(value, "0" | "0px"),
            _ => false,
        }
    });
    let all = all.filter(|_| gone && !body.contains(['{', '/']))?;
    let any = |s: &str| s.is_empty() || s.ends_with([' ', '>', '+', '~']);
    let all = all.into_iter();
    let all: Vec<String> = all
        .map(|s| s.to_owned() + if any(s) { "*" } else { "" })
        .collect();
    Some((all.join(","), end))
}

/// Reads a text once, and writes only what is different.
struct Reader<'a> {
    css: &'a str,
    out: String,
    /// What is in `out` already.
    copied: usize,
}

impl<'a> Reader<'a> {
    /// Put this in place of what is from `from` to `to`.
    fn put(&mut self, from: usize, to: usize, text: &str) {
        self.out
            .push_str(self.css.get(self.copied..from).unwrap_or_default());
        self.out.push_str(text);
        self.copied = to;
    }

    fn done(mut self) -> Cow<'a, str> {
        if self.copied == 0 && self.out.is_empty() {
            return Cow::Borrowed(self.css);
        }
        self.put(self.css.len(), self.css.len(), "");
        Cow::Owned(self.out)
    }
}

/// A stylesheet, the text of a `style` attribute or a condition as stylo can read it.
pub(crate) fn readable(css: &str) -> Cow<'_, str> {
    let bytes = css.as_bytes();
    let mut to = Reader {
        css,
        out: String::new(),
        copied: 0,
    };
    let mut at = 0;
    // Whether a declaration may start here.
    let mut may_start = true;
    // Where what may be the prelude of a block starts.
    let mut head = 0;
    let mut open: Vec<Block> = Vec::new();
    let mut states: Vec<String> = Vec::new();
    while let Some(b) = bytes.get(at) {
        if let Some(next) = past(bytes, at) {
            may_start &= *b == b'/';
            at = next;
            continue;
        }
        if !is_name(*b) {
            may_start =
                matches!(b, b'{' | b'}' | b';' | b'(') || may_start && b.is_ascii_whitespace();
            if *b == b'{' {
                let around = open.last().copied().unwrap_or(Block::Rules(0));
                let prelude = css.get(head..at).unwrap_or_default();
                // Not in one that has been changed already.
                let whole = to.copied <= head;
                if whole && let Some((text, end)) = without_bars(css, prelude, at) {
                    let all = if states.is_empty() {
                        text
                    } else {
                        only_in(&text, &states)
                    };
                    to.put(head, end, &format!("{all}{{{MARK}{BARS}:none}}"));
                    head = end;
                    at = end;
                    may_start = true;
                    continue;
                }
                let block = opened(prelude, around, &mut states, |text| {
                    if whole {
                        to.put(head, at, text);
                    }
                });
                open.push(block);
            } else if *b == b'}' {
                open.pop();
                if let Some(Block::Rules(n)) = open.last() {
                    states.truncate(*n);
                } else if open.is_empty() {
                    states.clear();
                }
            }
            if *b == b';'
                && to.copied <= head
                && let Some(rule) = css.get(head..at)
                && rule.trim_start().starts_with("@import")
                && let Cow::Owned(known) = crate::media::readable(rule)
            {
                to.put(head, at, &known);
            }
            at += 1;
            if matches!(b, b'{' | b'}' | b';') {
                head = at;
            }
            continue;
        }
        let len = bytes.get(at..).unwrap_or_default();
        let len = len.iter().take_while(|b| is_name(**b)).count();
        let end = at + len;
        let name = css.get(at..end).unwrap_or_default();
        let space = bytes.get(end..).unwrap_or_default().iter();
        let colon = end + space.take_while(|b| b.is_ascii_whitespace()).count();
        if std::mem::replace(&mut may_start, false) && bytes.get(colon) == Some(&b':') {
            if open.last() == Some(&Block::Page) {
                to.put(at, end, &on_page(name));
            } else if ALL.iter().any(|p| p.name.eq_ignore_ascii_case(name)) {
                let name = format!("{MARK}{}", name.to_ascii_lowercase());
                to.put(at, end, &name);
            } else if is_not_done(name) {
                to.put(at, at, NOBODYS);
            } else if let Some((now, until)) = value_at(css, name, colon + 1) {
                let before = css.get(..at).unwrap_or_default().trim_end();
                if before.ends_with('(') && now.contains(';') {
                    // A condition, which asks for all of them.
                    let all = now.split(';').collect::<Vec<_>>().join(") and (");
                    to.put(at, until, &format!("({all})"));
                } else {
                    to.put(at, until, &now);
                }
                at = until;
                continue;
            } else if let Some(now) = OLD_NAMES.iter().find(|o| o.0.eq_ignore_ascii_case(name)) {
                to.put(at, end, &name_of(now.1));
            }
        } else if b.is_ascii_digit()
            && !matches!(open.last(), Some(Block::Rules(_)))
            && let digits = name.trim_end_matches(|c: char| c.is_ascii_alphabetic())
            && let unit = name.get(digits.len()..).unwrap_or_default()
            && let Some((unit, or)) = UNITS
                .iter()
                .chain(&LINES)
                .find(|u| u.0.eq_ignore_ascii_case(unit))
        {
            // `-1.5` is not a name.
            let before = css.get(..at).unwrap_or_default();
            let whole = before.trim_end_matches(|c: char| c == '.' || c.is_ascii_digit());
            let sign = whole.ends_with(['-', '+']);
            let from = whole.len() - usize::from(sign);
            let number = css.get(from..end - unit.len()).unwrap_or_default();
            if from >= to.copied {
                let text = if LINES.iter().any(|l| l.0 == *unit) {
                    // Nothing of a line's height, but when that is nothing.
                    let or = format!("clamp(0px,{or} - 1000{unit},{or})");
                    format!("calc({number}{unit} + {number} * {or})")
                } else {
                    format!("calc({number} * var({MARK}{unit},{or}))")
                };
                to.put(from, end, &text);
            }
        }
        at = end;
    }
    to.done()
}

/// The name that a declaration in an `@page` rule has as one of the root.
fn on_page(name: &str) -> String {
    let of = |name: &str| format!("{MARK}page-{}", name.to_ascii_lowercase());
    let name = of(name);
    if !PAPER
        .iter()
        .any(|p| name.ends_with(p.name) && name.len() == MARK.len() + p.name.len())
    {
        // Something that the root is not to have.
        return format!("{NOBODYS}{name}");
    }
    if name.ends_with("-margin") {
        let sides = ["top", "right", "bottom", "left"];
        let all = sides.map(|s| format!("{name}-{s}:initial;"));
        return all.concat() + &name;
    }
    name
}

/// The kind of the block after this prelude, which `put` may write in another way:
/// stylo's Servo half has no `@container`. Its rules go for elements with a state of ours,
/// and whether an element has that is for the condition to say (see
/// [`crate::view::StyleRoot`]).
fn opened(
    prelude: &str,
    around: Block,
    states: &mut Vec<String>,
    mut put: impl FnMut(&str),
) -> Block {
    let mut text = prelude.trim_start();
    while let Some(rest) = text.strip_prefix("/*") {
        text = rest.split_once("*/").map_or("", |(_, t)| t).trim_start();
    }
    if let Some(at_rule) = text.strip_prefix('@') {
        let len = at_rule.bytes().take_while(|b| is_name(*b)).count();
        let (name, rest) = at_rule.split_at_checked(len).unwrap_or((at_rule, ""));
        let name = name.to_ascii_lowercase();
        if name == "container" {
            let state = state_of(rest);
            return if let Block::Rules(_) = around {
                states.push(state);
                put("@media all");
                Block::Rules(states.len())
            } else {
                put(&format!("&:where(:state({state}))"));
                Block::Style
            };
        }
        let group = matches!(
            &*name,
            "media" | "supports" | "layer" | "scope" | "starting-style"
        );
        if name == "media"
            && let Cow::Owned(known) = crate::media::readable(prelude)
        {
            put(&known);
        }
        if name == "supports"
            && let Cow::Owned(known) = selectors(prelude)
        {
            put(&known);
        }
        return match around {
            Block::Rules(_) if name == "page" => {
                // Not one that is for some of the sheets.
                let all = rest.trim().is_empty();
                put(if all { ":root" } else { ":not(*)" });
                Block::Page
            }
            _ if !group => Block::Other,
            Block::Rules(_) => Block::Rules(states.len()),
            other => other,
        };
    }
    let known = selectors(prelude);
    if around == Block::Rules(states.len()) && !states.is_empty() {
        put(&only_in(&known, states));
    } else if let Cow::Owned(known) = known
        && around != Block::Other
    {
        put(&known);
    }
    if around == Block::Other {
        Block::Other
    } else {
        Block::Style
    }
}

/// What stands for the declaration of `name` whose value starts at `at`, and where it ends,
/// when the value is one that stylo does not know.
fn value_at(css: &str, name: &str, at: usize) -> Option<(Cow<'static, str>, usize)> {
    let mut of = VALUES
        .iter()
        .filter(|v| v.0.eq_ignore_ascii_case(name))
        .peekable();
    if name.eq_ignore_ascii_case("filter") {
        let end = end_of_value(css, at);
        let value = css.get(at..end)?.trim();
        let long = named_filter(value)?;
        return Some((long.into(), end));
    }
    if let Some((long, end)) = crate::behind::declared(css, name, at) {
        return Some((long.into(), end));
    }
    if name.eq_ignore_ascii_case("content") {
        return without_words(css, at);
    }
    if name.eq_ignore_ascii_case("-webkit-text-stroke") {
        return stroke(css, at);
    }
    if name.eq_ignore_ascii_case("column-rule") || name.eq_ignore_ascii_case("-webkit-column-rule")
    {
        return rule(css, at);
    }
    if name.eq_ignore_ascii_case("font-synthesis") {
        let end = end_of_value(css, at);
        let value = css.get(at..end)?.trim().to_ascii_lowercase();
        let words: Vec<&str> = value.split_whitespace().collect();
        let is_known = |w: &&str| matches!(*w, "weight" | "style" | "small-caps" | "position");
        let wide = matches!(
            &*value,
            "inherit" | "initial" | "unset" | "revert" | "revert-layer"
        );
        if !wide && value != "none" && (words.is_empty() || !words.iter().all(is_known)) {
            return None;
        }
        let one = |what: &str| {
            let on = if words.contains(&what) {
                "auto"
            } else {
                "none"
            };
            format!("font-synthesis-{what}:{}", if wide { &value } else { on })
        };
        let long = format!("{};{MARK}{}", one("weight"), one("style"));
        return Some((long.into(), end));
    }
    if name.eq_ignore_ascii_case("marker") {
        let end = end_of_value(css, at);
        let value = css.get(at..end)?.trim();
        let one = |which| format!("{MARK}marker-{which}:{value}");
        return Some((["start", "mid", "end"].map(one).join(";").into(), end));
    }
    if name.eq_ignore_ascii_case("-webkit-mask-composite") {
        return composites(css, at);
    }
    if name
        .get(..4)
        .is_some_and(|n| n.eq_ignore_ascii_case("grid"))
    {
        return with_subgrid(css, name, at);
    }
    let old = css.get(at..).map(str::trim_start);
    if old.is_some_and(|v| v.starts_with("-webkit-") || v.starts_with("-moz-"))
        && let Some(size) = old_size(css, name, at)
    {
        return Some(size);
    }
    let rooms = sides_of(name);
    let both = name.eq_ignore_ascii_case("container");
    if of.peek().is_none() && !both && rooms.is_none() {
        return None;
    }
    let rest = css.get(at..)?;
    if let Some((kind, sides)) = rooms {
        let end = end_of_value(css, at);
        let value = css.get(at..end)?.trim();
        return Some((four(kind, sides, value).into(), end));
    }
    let end = rest.find([';', '}', ')', '!', '{']).unwrap_or(rest.len());
    let value = rest.get(..end)?.trim();
    if both {
        // A shorthand that is left out with the rule it is for.
        let (name, kind) = value.split_once('/').unwrap_or((value, "normal"));
        let long = format!("container-name:{};container-type:{kind}", name.trim());
        return Some((long.into(), at + end));
    }
    let known = of.find(|v| v.1.eq_ignore_ascii_case(value))?;
    Some((known.2.into(), at + end))
}

/// The declarations for a `filter` that names a `<filter>`.
pub(crate) fn named_filter(value: &str) -> Option<String> {
    let start = value.get(..value.find("(")?)?;
    let names = start.eq_ignore_ascii_case("url") || value.contains(" url(");
    names.then(|| format!("filter:{BY_NAME};{MARK}{}:{value}", FILTER.name))
}

/// The name of the property that says which, where a `filter` has this value.
pub(crate) fn names_filter(value: &str) -> Option<String> {
    (value == BY_NAME).then(|| format!("{MARK}{}", FILTER.name))
}

/// Whether it is that property.
pub(crate) fn is_second(name: &str) -> bool {
    name.strip_prefix(MARK)
        .is_some_and(|n| n == FILTER.name || n == TOUCHED.name)
}

/// The name of the property that says more of another.
pub(crate) fn second_of(name: &str) -> Option<String> {
    name.eq_ignore_ascii_case(TOUCH)
        .then(|| format!("{MARK}{}", TOUCHED.name))
}

/// The filters of an element in a drawing as `px-image` reads them, where it has any.
pub(crate) fn filter(style: &ComputedValues) -> Option<String> {
    let own = &style.get_effects().filter;
    if own.0.is_empty() {
        return None;
    }
    let text = own.to_css_string();
    if text == BY_NAME {
        return value(style, FILTER.name);
    }
    Some(text)
}

/// `content: "\2192" / "Next"` without the words for those who hear the page, which stylo
/// has only in its other half. Icons are written so.
fn without_words(css: &str, at: usize) -> Option<(Cow<'static, str>, usize)> {
    let mut slash = None;
    let end = scan(css, at, |i, b| {
        if b == b'/' {
            slash = slash.or(Some(i));
        }
    });
    let shown = css.get(at..slash?)?.trim();
    Some((format!("content:{shown}").into(), end))
}

/// Styles of a line.
const LINES_OF: [&str; 10] = [
    "none", "hidden", "solid", "dotted", "dashed", "double", "groove", "ridge", "inset", "outset",
];

/// `-webkit-text-stroke: 2px red`, in any order.
fn stroke(css: &str, at: usize) -> Option<(Cow<'static, str>, usize)> {
    let (width, _, color, end) = line_of(css, at)?;
    let long = format!(
        "{MARK}{STROKE_WIDTH}:{};{MARK}{STROKE_COLOR}:{}",
        width.unwrap_or("0px"),
        color.unwrap_or("currentcolor")
    );
    Some((long.into(), end))
}

/// `column-rule: 1px solid red`, in any order.
fn rule(css: &str, at: usize) -> Option<(Cow<'static, str>, usize)> {
    let (width, line, color, end) = line_of(css, at)?;
    let long = format!(
        "{MARK}{RULE_WIDTH}:{};{MARK}{RULE_STYLE}:{};{MARK}{RULE_COLOR}:{}",
        width.unwrap_or("medium"),
        line.unwrap_or("none"),
        color.unwrap_or("currentcolor")
    );
    Some((long.into(), end))
}

type LineOf<'a> = (Option<&'a str>, Option<&'a str>, Option<&'a str>, usize);

/// The width, the style and the colour that are said in one value, and where it ends.
fn line_of(css: &str, at: usize) -> Option<LineOf<'_>> {
    let end = end_of_value(css, at);
    let value = css.get(at..end)?.trim();
    let (mut width, mut line, mut color) = (None, None, None);
    for part in parts_of(value) {
        let wide = match part.to_ascii_lowercase().as_str() {
            "thin" | "medium" | "thick" => Some(part),
            "inherit" | "initial" | "unset" => {
                (width, line, color) = (Some(part), Some(part), Some(part));
                continue;
            }
            p if LINES_OF.contains(&p) => {
                line = Some(part);
                continue;
            }
            "0" => Some("0px"),
            p if p.starts_with(|c: char| c.is_ascii_digit() || c == '.')
                || p.starts_with("calc(")
                || p.starts_with("max(")
                || p.starts_with("min(")
                || p.starts_with("clamp(") =>
            {
                Some(part)
            }
            // The width is said first when it cannot be told.
            p if p.starts_with("var(") && width.is_none() && color.is_none() => Some(part),
            _ => None,
        };
        match wide {
            Some(w) => width = Some(w),
            None => color = Some(part),
        }
    }
    Some((width, line, color, end))
}

/// The parts of a value that have spaces between them.
pub(crate) fn parts_of(value: &str) -> Vec<&str> {
    let (mut out, mut from, mut deep) = (Vec::new(), 0, 0);
    for (i, b) in value.bytes().enumerate() {
        match b {
            b'(' => deep += 1,
            b')' => deep -= 1,
            b' ' | b'\n' | b'\t' if deep == 0 => {
                out.extend(value.get(from..i).filter(|p| !p.is_empty()));
                from = i + 1;
            }
            _ => {}
        }
    }
    out.extend(value.get(from..).filter(|p| !p.is_empty()));
    out
}

/// What the ways to put masks together were called before.
fn composites(css: &str, at: usize) -> Option<(Cow<'static, str>, usize)> {
    let end = end_of_value(css, at);
    let now = css.get(at..end)?.split(',').map(|v| {
        match v.trim().to_ascii_lowercase().as_str() {
            "source-over" | "add" => "add",
            "source-in" | "source-atop" | "destination-in" | "intersect" => "intersect",
            "source-out" | "destination-out" | "subtract" => "subtract",
            "xor" | "exclude" => "exclude",
            // It is not known, and the declaration is to be none.
            _ => "?",
        }
    });
    let now = now.collect::<Vec<_>>().join(",");
    Some((format!("mask-composite:{now}").into(), end))
}

/// A size that is one of [`OLD_SIZES`].
fn old_size(css: &str, name: &str, at: usize) -> Option<(Cow<'static, str>, usize)> {
    let sizes = ["width", "height", "inline-size", "block-size"];
    let name = name.to_ascii_lowercase();
    let of = name.strip_prefix("min-").or(name.strip_prefix("max-"));
    let of = of.unwrap_or(&name);
    if !sizes.contains(&of) {
        return None;
    }
    let end = end_of_value(css, at);
    let value = css.get(at..end)?.trim();
    let now = OLD_SIZES.iter().find(|o| o.0.eq_ignore_ascii_case(value))?;
    Some((format!("{name}:{}", now.1).into(), end))
}

/// `subgrid [a] [b]`, on either side of a `/`, as a list of tracks: see [`SUBGRID`].
fn with_subgrid(css: &str, name: &str, at: usize) -> Option<(Cow<'static, str>, usize)> {
    let end = end_of_value(css, at);
    let value = css.get(at..end)?;
    let mut any = false;
    let one = |list: &str| {
        let word = "subgrid";
        let list = list.trim();
        let after = list
            .get(..word.len())
            .filter(|w| w.eq_ignore_ascii_case(word))
            .and_then(|_| list.get(word.len()..))
            .filter(|t| !t.bytes().next().is_some_and(is_name));
        let Some(names) = after else {
            return list.to_owned();
        };
        // Nothing but names, and how often.
        let bare = names.split('[');
        let mut bare = bare.map(|n| n.split_once(']').map_or(n, |(_, after)| after));
        let sizes = |b: &str| {
            let mut words = b.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'));
            let known = |w: &str| {
                let digits = w.bytes().all(|b| b.is_ascii_digit());
                digits || w.eq_ignore_ascii_case("repeat") || w.eq_ignore_ascii_case("auto-fill")
            };
            !words.all(known)
        };
        if bare.any(sizes) {
            return list.to_owned();
        }
        any = true;
        format!("[{SUBGRID}] 0px{}", names.replace(']', "] 0px"))
    };
    let lists: Vec<String> = value.split('/').map(one).collect();
    any.then(|| (format!("{name}:{}", lists.join("/")).into(), end))
}

/// Where the value that starts here ends. What is in it and not in brackets, a string or
/// an address is for `see`.
fn scan(css: &str, at: usize, mut see: impl FnMut(usize, u8)) -> usize {
    let bytes = css.as_bytes();
    let (mut i, mut deep) = (at, 0_usize);
    while let Some(b) = bytes.get(i) {
        if let Some(next) = past(bytes, i) {
            i = next;
            continue;
        }
        match b {
            b'(' => deep += 1,
            b')' if deep > 0 => deep -= 1,
            b';' | b'}' | b'{' | b')' | b'!' if deep == 0 => break,
            b if deep == 0 => see(i, *b),
            _ => {}
        }
        i += 1;
    }
    i
}

pub(crate) fn end_of_value(css: &str, at: usize) -> usize {
    scan(css, at, |_, _| {})
}

/// The sides that a shorthand of the room for scrolling is for, in the order that it has
/// its values. The start of a line counts as the left.
fn sides_of(name: &str) -> Option<(&'static str, &'static [&'static str])> {
    let name = name.to_ascii_lowercase();
    let (kind, rest) = ["scroll-margin", "scroll-padding"]
        .into_iter()
        .find_map(|k| Some((k, name.strip_prefix(k)?)))?;
    let sides: &[&str] = match rest {
        "" => &["top", "right", "bottom", "left"],
        "-block" => &["top", "bottom"],
        "-inline" => &["left", "right"],
        "-block-start" => &["top"],
        "-block-end" => &["bottom"],
        "-inline-start" => &["left"],
        "-inline-end" => &["right"],
        _ => return None,
    };
    Some((kind, sides))
}

/// The longhands of such a shorthand.
fn four(kind: &str, sides: &[&str], value: &str) -> String {
    let mut parts = vec![0];
    scan(value, 0, |i, b| {
        if b.is_ascii_whitespace() {
            parts.push(i);
        }
    });
    parts.push(value.len());
    let parts: Vec<&str> = parts
        .windows(2)
        .filter_map(|w| Some(value.get(*w.first()?..*w.get(1)?)?.trim()))
        .filter(|p| !p.is_empty())
        .collect();
    let of = |i: usize| {
        // What is not said is as the other side is, or as the first.
        let found = parts.get(i).or_else(|| parts.get(i.checked_sub(2)?));
        found.or(parts.first()).copied().unwrap_or("0px")
    };
    let one = |(i, side): (usize, &&str)| {
        let v = of(i);
        let v = if v.eq_ignore_ascii_case("auto") {
            "0px"
        } else {
            v
        };
        format!("{MARK}{kind}-{side}:{v}")
    };
    let all: Vec<String> = sides.iter().enumerate().map(one).collect();
    all.join(";")
}

/// All that the cascade carries.
fn kept() -> impl Iterator<Item = &'static Lacking> {
    ALL.iter().chain([&FILTER, &TOUCHED]).chain(&PAPER)
}

/// What the cascade gives a property that is ours, as text.
fn value(style: &ComputedValues, name: &str) -> Option<String> {
    static KEYS: LazyLock<Vec<style::custom_properties::Name>> = LazyLock::new(|| {
        let key = |p: &Lacking| format!("\u{F8FF}{}", p.name).into();
        kept().map(key).collect()
    });
    let (p, key) = kept().zip(KEYS.iter()).find(|(p, _)| p.name == name)?;
    let all = style.custom_properties();
    let map = if p.inherits {
        &all.inherited
    } else {
        &all.non_inherited
    };
    if map.is_empty() {
        return None;
    }
    let text = map.get(key)?.to_css_string();
    Some(text.trim().to_owned()).filter(|t| !t.is_empty())
}

/// The computed value of a property that is ours, for script.
pub(crate) fn computed(style: &ComputedValues, name: &str) -> Option<String> {
    if name.eq_ignore_ascii_case("filter") {
        return filter(style);
    }
    if name.eq_ignore_ascii_case(TOUCH) {
        let none = style.clone_pointer_events() == style::values::computed::PointerEvents::None;
        return (!none).then(|| value(style, TOUCHED.name)).flatten();
    }
    let p = ALL.iter().find(|p| p.name.eq_ignore_ascii_case(name))?;
    if [TEXT_FILL, STROKE_COLOR, RULE_COLOR].contains(&p.name) {
        let c = color(style, p.name).unwrap_or_else(|| style.get_inherited_text().clone_color());
        return Some(c.to_css_string());
    }
    if p.name == RULE_WIDTH {
        // One of no style is 0 wide.
        let line = value(style, RULE_STYLE).unwrap_or_else(|| "none".to_owned());
        let none = ["none", "hidden"]
            .iter()
            .any(|n| line.eq_ignore_ascii_case(n));
        let wide = wide(style, RULE_WIDTH).unwrap_or(Au::from_px(3));
        let wide = if none { Au(0) } else { wide };
        return Some(format!("{}px", wide.to_f32_px()));
    }
    Some(value(style, p.name).unwrap_or_else(|| p.initial.to_owned()))
}

/// What an element in an `<svg>` has of the properties that are for those, where `around`
/// is what it is in: the inherited ones when they are another than there, the others when
/// they are said.
pub(crate) fn in_svg(
    style: &ComputedValues,
    around: Option<&ComputedValues>,
) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    for p in ALL.iter().skip_while(|p| p.name != "text-anchor") {
        let now = value(style, p.name);
        if p.inherits && now == around.and_then(|a| value(a, p.name)) {
            continue;
        }
        out.extend(now.map(|v| (p.name, v)));
    }
    out
}

/// How wide a line is, in a property that says so.
fn wide(style: &ComputedValues, name: &str) -> Option<Au> {
    Some(match value(style, name)?.to_ascii_lowercase().as_str() {
        "thin" => Au::from_px(1),
        "medium" => Au::from_px(3),
        "thick" => Au::from_px(5),
        v => Au::from_f32_px(
            v.strip_suffix("px")?
                .parse::<f32>()
                .ok()?
                .clamp(0.0, 1000.0),
        ),
    })
}

/// `-webkit-text-stroke`: how wide the line around the letters is, and its colour.
pub(crate) fn text_stroke(style: &ComputedValues) -> Option<(Au, style::color::AbsoluteColor)> {
    let wide = wide(style, STROKE_WIDTH)?;
    let own = || style.get_inherited_text().clone_color();
    (wide > Au(0)).then(|| (wide, color(style, STROKE_COLOR).unwrap_or_else(own)))
}

/// `column-rule`: how wide it is, its colour, and how the line is drawn.
#[must_use]
pub fn column_rule(style: &ComputedValues) -> Option<(Au, [u8; 4], LineStyle)> {
    let line = value(style, RULE_STYLE)?;
    if line.eq_ignore_ascii_case("none") || line.eq_ignore_ascii_case("hidden") {
        return None;
    }
    let wide = wide(style, RULE_WIDTH).unwrap_or(Au::from_px(3));
    let own = || style.get_inherited_text().clone_color();
    let color = crate::paint::rgba(color(style, RULE_COLOR).unwrap_or_else(own));
    let line = match &*line.to_ascii_lowercase() {
        "dotted" => LineStyle::Dotted,
        "dashed" => LineStyle::Dashed,
        "double" => LineStyle::Double,
        "ridge" | "inset" => LineStyle::Ridge,
        "groove" | "outset" => LineStyle::Groove,
        _ => LineStyle::Solid,
    };
    (wide > Au(0) && color[3] > 0).then_some((wide, color, line))
}

/// `resize`: whether the reader may make the box wider and higher.
pub(crate) fn resizes(style: &ComputedValues) -> (bool, bool) {
    let own = value(style, RESIZE)
        .unwrap_or_default()
        .to_ascii_lowercase();
    if own.is_empty() || own == "none" {
        return (false, false);
    }
    let both = own == "both";
    (
        both || own == "horizontal" || own == "inline",
        both || own == "vertical" || own == "block",
    )
}

/// `font-synthesis-style` (CSS Fonts 4, section 5.2): letters of a font without an italic may be
/// leant over.
#[must_use]
pub fn leans_without(style: &ComputedValues) -> bool {
    value(style, LEANT).is_none_or(|v| !v.eq_ignore_ascii_case("none"))
}

/// `text-wrap: balance` (CSS Text 4): the lines are about as long as each other.
#[must_use]
pub fn balances(style: &ComputedValues) -> bool {
    value(style, WRAP).is_some_and(|v| v.eq_ignore_ascii_case("balance"))
}

/// `field-sizing: content` (CSS Basic User Interface 4): a control is as large as what is in
/// it.
#[must_use]
pub fn fits_text(style: &ComputedValues) -> bool {
    value(style, FIELD).is_some_and(|v| v.eq_ignore_ascii_case("content"))
}

/// `box-decoration-break: clone` (CSS Fragmentation 4): each piece of a box has the edges of
/// the whole one.
#[must_use]
pub fn clones(style: &ComputedValues) -> bool {
    value(style, PIECES).is_some_and(|v| v.eq_ignore_ascii_case("clone"))
}

/// `text-decoration-skip-ink`: whether a line under text stops for what it meets.
pub(crate) fn skips_ink(style: &ComputedValues) -> bool {
    value(style, SKIP).is_none_or(|v| !v.eq_ignore_ascii_case("none"))
}

/// `-webkit-line-clamp`: after how many lines a block ends, with an ellipsis where there
/// would be more (CSS Overflow 4). It is for a vertical `-webkit-box` only, so a page that
/// shows all of a text by making it `display: block` does so here.
#[must_use]
pub fn line_clamp(style: &ComputedValues) -> Option<usize> {
    let lines = value(style, LINE_CLAMP)?.parse().ok()?;
    let boxed = style.clone_display().inside() == DisplayInside::FlowRoot;
    let vertical = value(style, BOX_ORIENT)?.eq_ignore_ascii_case("vertical");
    (lines > 0 && boxed && vertical).then_some(lines)
}

/// Whether columns may end at a place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Break {
    Auto,
    /// Not if it can be helped.
    Avoid,
    /// One does.
    Always,
}

/// `break-before` and `break-after`, as far as they are about columns.
#[must_use]
pub fn breaks(style: &ComputedValues) -> (Break, Break) {
    let read = |name| match value(style, name).as_deref() {
        Some("avoid" | "avoid-column") => Break::Avoid,
        Some("column" | "always" | "all") => Break::Always,
        _ => Break::Auto,
    };
    (read("break-before"), read("break-after"))
}

/// What the `@page` rules say of this: of the root and of nothing else.
pub(crate) fn of_paper(style: &ComputedValues, what: &str) -> Option<String> {
    value(style, &format!("page-{what}"))
}

/// As [`breaks`], for sheets of paper.
#[must_use]
pub fn sheet_breaks(style: &ComputedValues) -> (Break, Break) {
    let read = |name| match value(style, name).as_deref() {
        Some("avoid" | "avoid-page") => Break::Avoid,
        Some("page" | "always" | "all" | "left" | "right" | "recto" | "verso") => Break::Always,
        _ => Break::Auto,
    };
    (read("break-before"), read("break-after"))
}

/// `break-inside`: whether a box is to be on one sheet of paper.
#[must_use]
pub fn stays_on_sheet(style: &ComputedValues) -> bool {
    let said = value(style, INSIDE);
    matches!(said.as_deref(), Some("avoid" | "avoid-page"))
}

/// `break-inside`: whether a box is to be in one column.
#[must_use]
pub fn stays_whole(style: &ComputedValues) -> bool {
    let said = value(style, INSIDE);
    matches!(said.as_deref(), Some("avoid" | "avoid-column"))
}

/// `-webkit-text-fill-color` where it is another than `color` (Compatibility Standard).
#[must_use]
pub fn text_fill(style: &ComputedValues) -> Option<style::color::AbsoluteColor> {
    color(style, TEXT_FILL)
}

/// `accent-color`: what the parts of controls that a page does not draw are drawn in.
#[must_use]
pub fn accent(style: &ComputedValues) -> Option<style::color::AbsoluteColor> {
    color(style, ACCENT)
}

fn color(style: &ComputedValues, name: &str) -> Option<style::color::AbsoluteColor> {
    let mut text = value(style, name)?;
    // The first, where there are two.
    let mut deep = 0;
    let end = text.find(|c: char| {
        deep += i32::from(c == '(') - i32::from(c == ')');
        deep == 0 && c.is_whitespace()
    });
    text.truncate(end.unwrap_or(text.len()));
    let url = crate::script::nowhere();
    let context = style::parser::ParserContext::new(
        style::stylesheets::Origin::Author,
        &url,
        None,
        style_traits::ParsingMode::DEFAULT,
        style::context::QuirksMode::NoQuirks,
        Default::default(),
        None,
        None,
        Default::default(),
    );
    let mut input = cssparser::ParserInput::new(&text);
    let mut input = cssparser::Parser::new(&mut input);
    let color = style::values::specified::Color::parse_and_compute(&context, &mut input, None);
    let color: Color = color.ok()?;
    Some(color.resolve_to_absolute(&style.get_inherited_text().clone_color()))
}

/// `scrollbar-color`: what the scrollbars of a box are drawn in. The second colour, that of
/// what they run in, is for bars that have such a thing.
#[must_use]
pub fn bar_color(style: &ComputedValues) -> Option<style::color::AbsoluteColor> {
    color(style, BAR_COLOR)
}

/// Whether what is seen may not be kept in its place by an element or what is in it
/// (`overflow-anchor: none`).
#[must_use]
pub fn is_no_anchor(style: &ComputedValues) -> bool {
    computed(style, ANCHOR).is_some_and(|v| v.eq_ignore_ascii_case("none"))
}

/// Whether a box that scrolls is to show no scrollbars (`scrollbar-width: none`).
#[must_use]
pub fn hides_bars(style: &ComputedValues) -> bool {
    computed(style, BARS).is_some_and(|v| v.eq_ignore_ascii_case("none"))
}
