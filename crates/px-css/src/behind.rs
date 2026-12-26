//! `background-attachment: local` and `background-clip: text`, which stylo's Servo half has no
//! words for, also where `background` says them.
//!
//! They go through the cascade in the property itself, so that whatever is said later takes
//! their place as it takes the place of any other value. A list of such a property may have any
//! length, and entries past the last picture mean nothing: so a list with one of these words in
//! it is written as a beginning that no page has a reason to write, and then two known words for
//! each entry.

use crate::lacking::{end_of_value, parts_of};

/// A property with a word that stylo lacks.
pub(crate) struct Coded {
    pub name: &'static str,
    /// What stylo knows. The word that it does not know stands for one more.
    known: &'static [&'static str],
    lacks: &'static str,
    initial: usize,
}

pub(crate) const ATTACHED: Coded = Coded {
    name: "background-attachment",
    known: &["scroll", "fixed"],
    lacks: "local",
    initial: 0,
};

pub(crate) const CLIPPED: Coded = Coded {
    name: "background-clip",
    known: &["border-box", "padding-box", "content-box"],
    lacks: "text",
    initial: 0,
};

/// How a list begins that is written so.
const BEGINS: [usize; 11] = [1, 0, 0, 1, 1, 0, 1, 1, 1, 0, 1];

impl Coded {
    fn place(&self, word: &str) -> Option<usize> {
        let known = self.known.iter().chain([&self.lacks]);
        { known }.position(|k| k.eq_ignore_ascii_case(word))
    }

    /// The declaration for a list with these entries.
    fn declaration(&self, entries: &[usize]) -> String {
        let extra = self.known.len();
        let word = |n: usize| self.known.get(n).copied().unwrap_or_default();
        let two = |e: &usize| if *e == extra { [1, 1] } else { [0, *e] };
        let all = BEGINS.into_iter().chain(entries.iter().flat_map(two));
        let all: Vec<&str> = all.map(word).collect();
        format!("{}:{}", self.name, all.join(","))
    }

    /// The entries of a list, by their places among the known words. The word that stylo lacks
    /// is past the last of those.
    pub fn entries(&self, all: &[usize]) -> Vec<usize> {
        let Some(coded) = all.strip_prefix(&BEGINS) else {
            return all.to_vec();
        };
        let one = |two: &[usize]| match two {
            [0, e] => *e,
            _ => self.known.len(),
        };
        coded.chunks(2).map(one).collect()
    }

    /// Text that stylo wrote, with the list as the page wrote it.
    fn written(&self, text: &mut String) {
        let word = |n: usize| self.known.get(n).copied().unwrap_or(self.lacks);
        let begin = BEGINS.map(word).join(", ");
        while let Some(at) = text.find(&begin) {
            let words = text.get(at..).unwrap_or_default();
            let (mut entries, mut end) = (Vec::new(), at);
            for part in words.split_inclusive(',') {
                let own = part.trim_end_matches(',').trim_start();
                let long = own.find(|c: char| !(c.is_ascii_alphabetic() || c == '-'));
                let Some(n) = own
                    .get(..long.unwrap_or(own.len()))
                    .and_then(|w| self.place(w))
                else {
                    break;
                };
                entries.push(n);
                let lead = part.len() - part.trim_start().len();
                if let Some(long) = long {
                    end += lead + long;
                    break;
                }
                end += part.len();
            }
            let list: Vec<&str> = self.entries(&entries).into_iter().map(word).collect();
            if entries.len() <= BEGINS.len() {
                return;
            }
            text.replace_range(at..end, &list.join(", "));
        }
    }
}

/// See [`Coded::written`].
pub(crate) fn written(text: &mut String) {
    ATTACHED.written(text);
    CLIPPED.written(text);
}

/// What stylo is given for a declaration of `name` with the value that starts at `at`, if one of
/// the words is in it, and where that ends.
pub(crate) fn declared(css: &str, name: &str, at: usize) -> Option<(String, usize)> {
    const NAMES: [(&str, Option<&Coded>); 4] = [
        ("background", None),
        ("background-attachment", Some(&ATTACHED)),
        ("background-clip", Some(&CLIPPED)),
        ("-webkit-background-clip", Some(&CLIPPED)),
    ];
    let (_, own) = NAMES.iter().find(|n| n.0.eq_ignore_ascii_case(name))?;
    let end = end_of_value(css, at);
    let value = css.get(at..end)?;
    let lower = value.to_ascii_lowercase();
    if !lower.contains(ATTACHED.lacks) && !lower.contains(CLIPPED.lacks) {
        return None;
    }
    let layers = layers_of(value);
    if let Some(own) = own {
        let entries = { layers.iter() }.map(|l| own.place(l.trim()));
        let entries: Vec<usize> = entries.collect::<Option<_>>()?;
        let lacks = entries.contains(&own.known.len());
        return lacks.then(|| (own.declaration(&entries), end));
    }
    let (mut attached, mut clipped, mut rest) = (Vec::new(), Vec::new(), Vec::new());
    for layer in layers {
        let (mut at, mut boxes, mut on_text) = (ATTACHED.initial, Vec::new(), false);
        let mut kept = Vec::new();
        for part in parts_of(layer) {
            if let Some(n) = ATTACHED.place(part) {
                at = n;
            } else if part.eq_ignore_ascii_case(CLIPPED.lacks) {
                on_text = true;
            } else {
                boxes.extend(CLIPPED.place(part));
                kept.push(part);
            }
        }
        attached.push(at);
        clipped.push(match (on_text, boxes.last()) {
            (true, _) => CLIPPED.known.len(),
            (false, Some(n)) => *n,
            (false, None) => CLIPPED.initial,
        });
        rest.push(if kept.is_empty() {
            "none".to_owned()
        } else {
            kept.join(" ")
        });
    }
    let coded = [(&ATTACHED, attached), (&CLIPPED, clipped)];
    if { coded.iter() }.all(|(p, entries)| !entries.contains(&p.known.len())) {
        return None;
    }
    // What makes one of them count for more does so for each.
    let after = css.get(end..).unwrap_or_default().trim_start();
    let is_strong = after.strip_prefix('!').map(str::trim_start);
    let is_strong = is_strong.and_then(|s| s.get(..9));
    let strong = match is_strong {
        Some(s) if s.eq_ignore_ascii_case("important") => "!important;",
        _ => ";",
    };
    let [a, c] = coded.map(|(p, entries)| p.declaration(&entries));
    Some((
        format!("background:{}{strong}{a}{strong}{c}", rest.join(",")),
        end,
    ))
}

/// The parts of a value with commas between them that are in no brackets.
fn layers_of(value: &str) -> Vec<&str> {
    let mut deep = 0_usize;
    let is_between = |c: char| {
        match c {
            '(' => deep += 1,
            ')' => deep = deep.saturating_sub(1),
            _ => {}
        }
        c == ',' && deep == 0
    };
    value.split(is_between).collect()
}

/// Of a list with these entries, the one for a layer: a short list begins again (CSS Backgrounds
/// 3, section 2). The colour is behind the last.
pub(crate) fn entry(entries: &[usize], layer: usize) -> usize {
    let n = layer.checked_rem(entries.len()).unwrap_or(0);
    entries.get(n).copied().unwrap_or(0)
}
