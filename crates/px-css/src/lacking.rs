//! Properties that every browser has and stylo's Servo half does not parse, and how the
//! cascade carries them all the same: as custom properties under a name no page has.
//!
//! `-webkit-line-clamp: 2` in a sheet, a `style` attribute or a condition is read as
//! `--\u{F8FF}-webkit-line-clamp: 2`. So it takes part in the cascade as every declaration
//! does, with its layer, its importance and its `var()`s, and nothing of stylo is changed.
//! What script is told has the names that the page wrote ([`written`]).
//!
//! A custom property takes any value, so one that cannot be read counts as the initial one
//! and does not leave the declaration before it in place.

use std::borrow::Cow;

use style::properties::ComputedValues;
use style::values::computed::Color;
use style::values::specified::box_::DisplayInside;
use style_traits::ToCss;

/// Before the name of a property that is ours: a character of the private use area.
const MARK: &str = "--\u{F8FF}";

/// A property that stylo lacks.
struct Lacking {
    name: &'static str,
    inherits: bool,
    initial: &'static str,
}

const BOX_ORIENT: &str = "-webkit-box-orient";
const LINE_CLAMP: &str = "-webkit-line-clamp";
const TEXT_FILL: &str = "-webkit-text-fill-color";

const ALL: [Lacking; 3] = [
    Lacking {
        name: BOX_ORIENT,
        inherits: false,
        initial: "horizontal",
    },
    Lacking {
        name: LINE_CLAMP,
        inherits: false,
        initial: "none",
    },
    Lacking {
        name: TEXT_FILL,
        inherits: true,
        initial: "currentcolor",
    },
];

/// Values that stylo does not know, and what they come to where they are used today: a
/// `-webkit-box` is a block whose lines are counted, `break-word` breaks as `anywhere`
/// does (CSS Text 3, section 5.2), and `sticky` once had a prefix.
const VALUES: [(&str, &str, &str); 4] = [
    ("display", "-webkit-box", "display:flow-root"),
    ("display", "-webkit-inline-box", "display:inline-block"),
    ("position", "-webkit-sticky", "position:sticky"),
    ("word-break", "break-word", "overflow-wrap:anywhere"),
];

/// Say to stylo which of them are not inherited.
pub(crate) fn registrations() -> String {
    let one = |p: &Lacking| {
        format!(
            "@property {MARK}{}{{syntax:\"*\";inherits:{}}}",
            p.name, p.inherits
        )
    };
    ALL.iter().map(one).collect()
}

/// The name under which the cascade has a property.
pub(crate) fn name_of(name: &str) -> Cow<'_, str> {
    match ALL.iter().find(|p| p.name.eq_ignore_ascii_case(name)) {
        Some(p) => Cow::Owned(format!("{MARK}{}", p.name)),
        None => Cow::Borrowed(name),
    }
}

/// The names of all.
pub(crate) fn names() -> impl Iterator<Item = &'static str> {
    ALL.iter().map(|p| p.name)
}

/// Text that stylo wrote, with the names that a page knows.
pub(crate) fn written(text: String) -> String {
    if text.contains(MARK) {
        text.replace(MARK, "")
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

/// A stylesheet, the text of a `style` attribute or a condition as stylo can read it.
pub(crate) fn readable(css: &str) -> Cow<'_, str> {
    let bytes = css.as_bytes();
    let mut out = String::new();
    // What is in `out` already.
    let mut copied = 0;
    let mut at = 0;
    // Whether a declaration may start here.
    let mut may_start = true;
    while let Some(b) = bytes.get(at) {
        if let Some(next) = past(bytes, at) {
            may_start &= *b == b'/';
            at = next;
            continue;
        }
        if !is_name(*b) {
            may_start = matches!(b, b'{' | b'}' | b';' | b'(') || may_start && b.is_ascii_whitespace();
            at += 1;
            continue;
        }
        let len = bytes.get(at..).unwrap_or_default();
        let len = len.iter().take_while(|b| is_name(**b)).count();
        let end = at + len;
        let name = css.get(at..end).unwrap_or_default();
        let space = bytes.get(end..).unwrap_or_default().iter();
        let colon = end + space.take_while(|b| b.is_ascii_whitespace()).count();
        if std::mem::replace(&mut may_start, false) && bytes.get(colon) == Some(&b':') {
            if ALL.iter().any(|p| p.name.eq_ignore_ascii_case(name)) {
                out.push_str(css.get(copied..at).unwrap_or_default());
                out.push_str(MARK);
                out.push_str(&name.to_ascii_lowercase());
                copied = end;
            } else if let Some((now, until)) = value_at(css, name, colon + 1) {
                out.push_str(css.get(copied..at).unwrap_or_default());
                out.push_str(now);
                copied = until;
                at = until;
                continue;
            }
        }
        at = end;
    }
    if copied == 0 {
        return Cow::Borrowed(css);
    }
    out.push_str(css.get(copied..).unwrap_or_default());
    Cow::Owned(out)
}

/// What stands for the declaration of `name` whose value starts at `at`, and where it ends,
/// when the value is one that stylo does not know.
fn value_at(css: &str, name: &str, at: usize) -> Option<(&'static str, usize)> {
    let mut of = VALUES
        .iter()
        .filter(|v| v.0.eq_ignore_ascii_case(name))
        .peekable();
    of.peek()?;
    let rest = css.get(at..)?;
    let end = rest.find([';', '}', ')', '!', '{']).unwrap_or(rest.len());
    let value = rest.get(..end)?.trim();
    let known = of.find(|v| v.1.eq_ignore_ascii_case(value))?;
    Some((known.2, at + end))
}

/// What the cascade gives a property that is ours, as text.
fn value(style: &ComputedValues, name: &str) -> Option<String> {
    let p = ALL.iter().find(|p| p.name == name)?;
    let all = style.custom_properties();
    let map = if p.inherits {
        &all.inherited
    } else {
        &all.non_inherited
    };
    if map.is_empty() {
        return None;
    }
    let key = style::custom_properties::Name::from(format!("\u{F8FF}{name}"));
    let text = map.get(&key)?.to_css_string();
    Some(text.trim().to_owned()).filter(|t| !t.is_empty())
}

/// The computed value of a property that is ours, for script.
pub(crate) fn computed(style: &ComputedValues, name: &str) -> Option<String> {
    let p = ALL.iter().find(|p| p.name.eq_ignore_ascii_case(name))?;
    if p.name == TEXT_FILL {
        let c = text_fill(style).unwrap_or_else(|| style.get_inherited_text().clone_color());
        return Some(c.to_css_string());
    }
    Some(value(style, p.name).unwrap_or_else(|| p.initial.to_owned()))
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

/// `-webkit-text-fill-color` where it is another than `color` (Compatibility Standard).
#[must_use]
pub fn text_fill(style: &ComputedValues) -> Option<style::color::AbsoluteColor> {
    let text = value(style, TEXT_FILL)?;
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
