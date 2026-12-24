//! Which characters are drawn as emoji, and how many of them make one picture (UTS #51).

use icu_properties::CodePointSetData;
use icu_properties::props::{Emoji, EmojiModifier, EmojiPresentation, ExtendedPictographic};

/// Asks for the picture, where a character has a plain look as well.
const PICTURE: char = '\u{FE0F}';
/// Asks for the plain look.
const PLAIN: char = '\u{FE0E}';
const JOINER: char = '\u{200D}';
const KEYCAP: char = '\u{20E3}';

fn is_flag_letter(c: char) -> bool {
    ('\u{1F1E6}'..='\u{1F1FF}').contains(&c)
}

fn is_modifier(c: char) -> bool {
    CodePointSetData::new::<EmojiModifier>().contains(c)
}

/// Whether `c` is a picture where nothing says otherwise.
#[must_use]
pub fn is_picture(c: char) -> bool {
    u32::from(c) >= 0x231A && CodePointSetData::new::<EmojiPresentation>().contains(c)
}

/// How long in bytes the emoji is that `text` starts with. `None` if it starts with
/// something else, or with a character that has its plain look there.
#[must_use]
pub fn sequence(text: &str) -> Option<usize> {
    let mut chars = text.chars();
    let first = chars.next()?;
    let second = chars.next();
    // Nearly all text ends here.
    if first.is_ascii() && !matches!(second, Some(PICTURE | KEYCAP)) {
        return None;
    }
    let upto = |n: usize| text.chars().take(n).map(char::len_utf8).sum();
    if first.is_ascii() {
        let can = first.is_ascii_digit() || matches!(first, '#' | '*');
        return match (second, chars.next()) {
            _ if !can => None,
            (Some(KEYCAP), _) => Some(upto(2)),
            (Some(PICTURE), Some(KEYCAP)) => Some(upto(3)),
            _ => None,
        };
    }
    if is_flag_letter(first) {
        return second.is_some_and(is_flag_letter).then(|| upto(2));
    }
    if !CodePointSetData::new::<Emoji>().contains(first) {
        return None;
    }
    let shown = match second {
        Some(PLAIN) => false,
        Some(PICTURE) => true,
        Some(c) if is_modifier(c) => true,
        Some(JOINER) => is_picture(first) || chars.next().is_some_and(is_pictured),
        _ => is_picture(first),
    };
    shown.then(|| {
        let mut end = 0;
        // Each part, and what it is joined to.
        while let Some(part) = text.get(end..).and_then(element) {
            end += part;
            let joined = text.get(end..).and_then(|t| t.strip_prefix(JOINER));
            if !joined.is_some_and(|t| t.starts_with(is_pictured)) {
                break;
            }
            end += JOINER.len_utf8();
        }
        end
    })
}

fn is_pictured(c: char) -> bool {
    CodePointSetData::new::<ExtendedPictographic>().contains(c)
}

/// How long one character is with what is said of its look.
fn element(text: &str) -> Option<usize> {
    let mut chars = text.chars();
    let mut len = chars.next()?.len_utf8();
    for c in chars {
        // Tags spell which flag of a country's parts it is.
        let more = c == PICTURE || is_modifier(c) || ('\u{E0020}'..='\u{E007F}').contains(&c);
        if !more {
            break;
        }
        len += c.len_utf8();
    }
    Some(len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_one_picture() {
        let whole = [
            "😀",
            "⭐",
            "❤\u{FE0F}",
            "👍🏽",
            "🇩🇪",
            "1\u{FE0F}\u{20E3}",
            "#\u{20E3}",
            "👩\u{200D}👩\u{200D}👧\u{200D}👦",
            "❤\u{FE0F}\u{200D}🔥",
            "👩🏽\u{200D}💻",
            "🏴\u{E0067}\u{E0062}\u{E0073}\u{E0063}\u{E0074}\u{E007F}",
        ];
        for s in whole {
            assert_eq!(sequence(s), Some(s.len()), "{s}");
            assert_eq!(sequence(&format!("{s}a😀")), Some(s.len()), "{s} and more");
        }
        for s in [
            "",
            "a",
            "1",
            "1a",
            "❤",
            "©",
            "⭐\u{FE0E}",
            "é",
            "中",
            "🇩",
            "\u{FE0F}",
            "a\u{20E3}",
        ] {
            assert_eq!(sequence(s), None, "{s}");
        }
        assert_eq!(sequence("🇩🇪🇫🇷"), Some(8));
        assert_eq!(sequence("😀😀"), Some(4));
        assert_eq!(sequence("😀\u{200D}"), Some(4));
    }
}
