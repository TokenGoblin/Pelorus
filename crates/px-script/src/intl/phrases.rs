//! Words that go with numbers, and lists: `Intl.PluralRules`, `Intl.RelativeTimeFormat`,
//! `Intl.ListFormat` and `Intl.Collator` in English.

use std::cmp::Ordering;

use super::number::{Length, Number, NumberFormat, Part};

/// `one` for a single thing, or which ending has its place in a row (CLDR, "Plural rules").
pub(crate) fn plural(f: &NumberFormat, n: &Number, ordinal: bool) -> &'static str {
    let Number::Finite(d) = n else {
        return "other";
    };
    // What counts is what is written: "1.0 stars".
    let mut shown = d.clone();
    let (_, places) = f.digits.round_to(&mut shown);
    if !ordinal {
        return if shown.is_one() && places == 0 {
            "one"
        } else {
            "other"
        };
    }
    match shown.ends() {
        Some((1, t)) if t != 1 => "one",
        Some((2, t)) if t != 1 => "two",
        Some((3, t)) if t != 1 => "few",
        _ => "other",
    }
}

/// What a length of time is counted in, from the short word for it to the long one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Span {
    Second,
    Minute,
    Hour,
    Day,
    Week,
    Month,
    Quarter,
    Year,
}

impl Span {
    pub fn read(name: &str) -> Option<Span> {
        Some(match name.strip_suffix('s').unwrap_or(name) {
            "second" => Span::Second,
            "minute" => Span::Minute,
            "hour" => Span::Hour,
            "day" => Span::Day,
            "week" => Span::Week,
            "month" => Span::Month,
            "quarter" => Span::Quarter,
            "year" => Span::Year,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Span::Second => "second",
            Span::Minute => "minute",
            Span::Hour => "hour",
            Span::Day => "day",
            Span::Week => "week",
            Span::Month => "month",
            Span::Quarter => "quarter",
            Span::Year => "year",
        }
    }

    fn word(self, long: Length, one: bool) -> &'static str {
        match (self, long, one) {
            (Span::Second, Length::Long, true) => "second",
            (Span::Second, Length::Long, false) => "seconds",
            (Span::Second, Length::Short, _) => "sec.",
            (Span::Second, Length::Narrow, _) => "s",
            (Span::Minute, Length::Long, true) => "minute",
            (Span::Minute, Length::Long, false) => "minutes",
            (Span::Minute, Length::Short, _) => "min.",
            (Span::Minute, Length::Narrow, _) => "min",
            (Span::Hour, Length::Long, true) => "hour",
            (Span::Hour, Length::Long, false) => "hours",
            (Span::Hour, Length::Short, _) => "hr.",
            (Span::Hour, Length::Narrow, _) => "h",
            (Span::Day, Length::Narrow, _) => "d",
            (Span::Day, _, true) => "day",
            (Span::Day, _, false) => "days",
            (Span::Week, Length::Long, true) => "week",
            (Span::Week, Length::Long, false) => "weeks",
            (Span::Week, Length::Short, _) => "wk.",
            (Span::Week, Length::Narrow, _) => "w",
            (Span::Month, Length::Long, true) => "month",
            (Span::Month, Length::Long, false) => "months",
            (Span::Month, Length::Short, _) => "mo.",
            (Span::Month, Length::Narrow, _) => "mo",
            (Span::Quarter, Length::Long, true) => "quarter",
            (Span::Quarter, Length::Long, false) => "quarters",
            (Span::Quarter, Length::Short, true) => "qtr.",
            (Span::Quarter, Length::Short, false) => "qtrs.",
            (Span::Quarter, Length::Narrow, _) => "q",
            (Span::Year, Length::Long, true) => "year",
            (Span::Year, Length::Long, false) => "years",
            (Span::Year, Length::Short, _) => "yr.",
            (Span::Year, Length::Narrow, _) => "y",
        }
    }
}

/// `in 3 days`, `yesterday`. The number is as it was given, with its sign. A part's second
/// is whether it is of the number.
pub(crate) fn relative(
    f: &NumberFormat,
    n: f64,
    span: Span,
    long: Length,
    auto: bool,
) -> Vec<(Part, bool)> {
    let literal = |text: &str| (("literal", text.to_owned()), false);
    if auto && let Some(word) = by_name(n, span, long) {
        return vec![literal(&word)];
    }
    let past = n.is_sign_negative();
    let parts = f.parts(Number::of(n.abs()));
    let one = parts.iter().map(|p| p.1.as_str()).collect::<String>() == "1";
    let word = span.word(long, one);
    let gap = if long == Length::Narrow { "" } else { " " };
    let mut out = Vec::new();
    if !past {
        out.push(literal("in "));
    }
    out.extend(parts.into_iter().map(|p| (p, true)));
    let after = if past { " ago" } else { "" };
    out.push(literal(&format!("{gap}{word}{after}")));
    out
}

fn by_name(n: f64, span: Span, long: Length) -> Option<String> {
    let at = [-1.0, 0.0, 1.0].iter().position(|x| *x == n)?;
    let name = |all: [&str; 3]| {
        all.get(at)
            .filter(|s| !s.is_empty())
            .map(|s| (*s).to_owned())
    };
    let long = |span: Span| {
        let word = if long == Length::Long {
            span.name()
        } else {
            match span {
                Span::Week => "wk.",
                Span::Month => "mo.",
                Span::Quarter => "qtr.",
                Span::Year => "yr.",
                other => other.name(),
            }
        };
        let first = ["last", "this", "next"].get(at).copied()?;
        Some(format!("{first} {word}"))
    };
    match span {
        Span::Second => name(["", "now", ""]),
        Span::Minute => name(["", "this minute", ""]),
        Span::Hour => name(["", "this hour", ""]),
        Span::Day => name(["yesterday", "today", "tomorrow"]),
        _ => long(span),
    }
}

/// How a list is put together.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Join {
    And,
    Or,
    /// Measures of one thing: `5 feet, 3 inches`.
    Unit,
}

/// The things of a list and what is between them.
pub(crate) fn list(all: Vec<String>, join: Join, long: Length, comma: bool) -> Vec<Part> {
    let word = match (join, long) {
        (Join::And, Length::Long) => "and",
        (Join::And, Length::Short) if !comma => "and",
        (Join::And, Length::Short) => "&",
        (Join::Or, _) => "or",
        (Join::And, Length::Narrow) | (Join::Unit, _) => "",
    };
    let between = if join == Join::Unit && long == Length::Narrow {
        " "
    } else {
        ", "
    };
    let (len, two) = (all.len(), all.len() == 2);
    let mut out = Vec::new();
    for (i, one) in all.into_iter().enumerate() {
        if i > 0 {
            let last = i + 1 == len;
            let gap = match (last, word) {
                (true, "") | (false, _) => between.to_owned(),
                (true, w) if two || !comma => format!(" {w} "),
                (true, w) => format!(", {w} "),
            };
            out.push(("literal", gap));
        }
        out.push(("element", one));
    }
    out
}

/// What two letters may differ in and still be the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Sensitivity {
    Base,
    Accent,
    Case,
    Variant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Collator {
    pub sensitivity: Sensitivity,
    /// Numbers in it are compared as numbers.
    pub numeric: bool,
    pub upper_first: bool,
    pub skip_punctuation: bool,
}

impl Default for Collator {
    fn default() -> Collator {
        Collator {
            sensitivity: Sensitivity::Variant,
            numeric: false,
            upper_first: false,
            skip_punctuation: false,
        }
    }
}

/// What a letter is compared by: its place among all, what is on it, and its case.
type Weight = (u32, u8, u8);

/// The Latin letter under what is on it, and which that is.
fn plain(c: char) -> (char, u8) {
    const MARKED: &[(&str, char)] = &[
        ("àáâãäåāăą", 'a'),
        ("çćĉċč", 'c'),
        ("ďđð", 'd'),
        ("èéêëēĕėęě", 'e'),
        ("ĝğġģ", 'g'),
        ("ĥħ", 'h'),
        ("ìíîïĩīĭįı", 'i'),
        ("ĵ", 'j'),
        ("ķ", 'k'),
        ("ĺļľŀł", 'l'),
        ("ñńņňŋ", 'n'),
        ("òóôõöøōŏő", 'o'),
        ("ŕŗř", 'r'),
        ("śŝşšș", 's'),
        ("ţťŧț", 't'),
        ("ùúûüũūŭůűų", 'u'),
        ("ŵ", 'w'),
        ("ýÿŷ", 'y'),
        ("źżž", 'z'),
    ];
    for (all, letter) in MARKED {
        if let Some(i) = all.chars().position(|m| m == c) {
            return (*letter, u8::try_from(i + 1).unwrap_or(u8::MAX));
        }
    }
    (c, 0)
}

/// Where signs begin among all that is written, and digits.
const SIGNS: u32 = 0x1000;
const DIGITS: u32 = 0x40_0000;

impl Collator {
    fn weigh(self, text: &str) -> Vec<Weight> {
        let mut out: Vec<Weight> = Vec::with_capacity(text.len());
        let mut rest = text.chars().peekable();
        while let Some(c) = rest.next() {
            // A mark by itself belongs to the letter before it.
            if ('\u{300}'..='\u{36F}').contains(&c) {
                if let Some(w) = out.last_mut() {
                    let mark = (u32::from(c) - 0x300 + 1).min(255);
                    w.1 = u8::try_from(mark).unwrap_or(u8::MAX);
                }
                continue;
            }
            if self.numeric && c.is_ascii_digit() {
                let mut n = c.to_digit(10).unwrap_or(0);
                while let Some(d) = rest.peek().and_then(|c| c.to_digit(10)) {
                    n = n.saturating_mul(10).saturating_add(d).min(u32::MAX / 4);
                    rest.next();
                }
                out.push((DIGITS + n, 0, 0));
                continue;
            }
            let small: Vec<char> = c.to_lowercase().collect();
            let upper = u8::from(small.first() != Some(&c));
            for (i, s) in small.into_iter().enumerate() {
                let two = match s {
                    'æ' => Some("ae"),
                    'œ' => Some("oe"),
                    'ß' => Some("ss"),
                    'þ' => Some("th"),
                    _ => None,
                };
                if let Some(t) = two {
                    out.extend(t.chars().map(|c| (self.place(c), 1, upper)));
                    continue;
                }
                let (letter, mark) = plain(s);
                let place = self.place(letter);
                if place > 0 {
                    out.push((place, mark, if i == 0 { upper } else { 0 }));
                }
            }
        }
        out
    }

    /// Spaces, then marks, signs and pictures, money, digits, and letters last. 0 for what is
    /// passed over.
    fn place(self, c: char) -> u32 {
        const MARKS: &str = "_-‐‑–—,;:!¡?¿.…·'‘’\"“”«»()[]{}@*/\\&#%‰•`´^°©®→+±÷×<=>|~";
        const MONEY: &str = "¤¢$£¥€";
        let at = |all: &str| {
            let at = all.chars().position(|m| m == c);
            at.and_then(|at| u32::try_from(at).ok())
        };
        let code = u32::from(c);
        match c {
            c if c.is_whitespace() => u32::from(!self.skip_punctuation),
            c if c.is_ascii_digit() => DIGITS + code - 0x30,
            c if c.is_ascii_control() => 0,
            _ if at(MONEY).is_some() => SIGNS + 0x20_0000 + at(MONEY).unwrap_or(0),
            _ if at(MARKS).is_some() || c.is_ascii_punctuation() => {
                if self.skip_punctuation {
                    return 0;
                }
                at(MARKS).unwrap_or(0) + 2
            }
            c if !c.is_alphanumeric() => SIGNS + code,
            _ => (u32::MAX / 2).saturating_add(code),
        }
    }

    pub fn compare(self, a: &str, b: &str) -> Ordering {
        if a == b {
            return Ordering::Equal;
        }
        let (a, b) = (self.weigh(a), self.weigh(b));
        let by = |f: fn(&Weight) -> u32| {
            let (mut a, mut b) = (a.iter().map(f), b.iter().map(f));
            loop {
                match (a.next(), b.next()) {
                    (None, None) => return Ordering::Equal,
                    (x, y) if x == y => {}
                    (x, y) => return x.cmp(&y),
                }
            }
        };
        let letters = by(|w| w.0);
        let marks = by(|w| u32::from(w.1));
        let case = by(|w| u32::from(w.2));
        let case = if self.upper_first {
            case.reverse()
        } else {
            case
        };
        match self.sensitivity {
            Sensitivity::Base => letters,
            Sensitivity::Accent => letters.then(marks),
            Sensitivity::Case => letters.then(case),
            Sensitivity::Variant => letters.then(marks).then(case),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intl::locale::English;
    use crate::intl::number::Digits;

    #[test]
    fn one_and_many() {
        let f = NumberFormat::plain(English::Us);
        let say = |n: f64, ordinal| plural(&f, &Number::of(n), ordinal);
        assert_eq!(say(1.0, false), "one");
        assert_eq!(say(0.0, false), "other");
        assert_eq!(say(1.5, false), "other");
        let ends: Vec<&str> = [1, 2, 3, 4, 11, 12, 13, 21, 102, 113]
            .map(|n| say(f64::from(n), true))
            .to_vec();
        assert_eq!(
            ends,
            [
                "one", "two", "few", "other", "other", "other", "other", "one", "two", "other"
            ]
        );
        let stars = NumberFormat {
            digits: Digits {
                fraction: (1, 1),
                ..Digits::default()
            },
            ..f
        };
        assert_eq!(plural(&stars, &Number::of(1.0), false), "other");
    }

    #[test]
    fn then_and_now() {
        let f = NumberFormat::plain(English::Us);
        let say = |n, span, long, auto| {
            let all = relative(&f, n, span, long, auto);
            all.into_iter().map(|p| p.0.1).collect::<String>()
        };
        assert_eq!(say(-1.0, Span::Day, Length::Long, false), "1 day ago");
        assert_eq!(say(-1.0, Span::Day, Length::Long, true), "yesterday");
        assert_eq!(say(3.0, Span::Week, Length::Long, true), "in 3 weeks");
        assert_eq!(say(1.0, Span::Month, Length::Long, true), "next month");
        assert_eq!(
            say(-0.0, Span::Second, Length::Long, false),
            "0 seconds ago"
        );
        assert_eq!(say(2.0, Span::Hour, Length::Short, false), "in 2 hr.");
        assert_eq!(
            say(-1500.0, Span::Year, Length::Narrow, false),
            "1,500y ago"
        );
    }

    #[test]
    fn lists_are_joined() {
        let say = |n: usize, join, long, comma| {
            let all = ["a", "b", "c"].iter().take(n).map(|s| (*s).to_owned());
            let all = list(all.collect(), join, long, comma);
            all.into_iter().map(|p| p.1).collect::<String>()
        };
        assert_eq!(say(3, Join::And, Length::Long, true), "a, b, and c");
        assert_eq!(say(3, Join::And, Length::Long, false), "a, b and c");
        assert_eq!(say(2, Join::And, Length::Short, true), "a & b");
        assert_eq!(say(3, Join::Or, Length::Narrow, true), "a, b, or c");
        assert_eq!(say(3, Join::Unit, Length::Narrow, true), "a b c");
        assert_eq!(say(1, Join::And, Length::Long, true), "a");
        assert_eq!(say(0, Join::And, Length::Long, true), "");
    }

    #[test]
    fn words_have_an_order() {
        let c = Collator::default();
        let mut all = vec![
            "Zebra", "apple", "Éclair", "eclair", "Apple", "banana", "item 10", "item 2", "_x",
        ];
        all.sort_by(|a, b| c.compare(a, b));
        assert_eq!(
            all,
            [
                "_x", "apple", "Apple", "banana", "eclair", "Éclair", "item 10", "item 2", "Zebra"
            ]
        );
        let n = Collator { numeric: true, ..c };
        assert_eq!(n.compare("item 10", "item 2"), Ordering::Greater);
        let base = Collator {
            sensitivity: Sensitivity::Base,
            ..c
        };
        assert_eq!(base.compare("RÉSUMÉ", "resume"), Ordering::Equal);
        assert_eq!(c.compare("e\u{301}", "e"), Ordering::Greater);
        let accent = Collator {
            sensitivity: Sensitivity::Accent,
            ..c
        };
        assert_eq!(accent.compare("a", "A"), Ordering::Equal);
        assert_eq!(accent.compare("a", "á"), Ordering::Less);
    }
}
