//! Where in the document each character of a laid out paragraph comes from.
//!
//! Layout works on text whose white space is collapsed and whose letters may be of
//! another case (`text-transform`). A caret in a text that the reader edits, and what a
//! page selects by nodes, need the way back. A paragraph keeps for each of its text nodes
//! where its text begins and what was done to it, and the rest is worked out again from
//! the node when somebody asks: hardly any page ever does.

use px_dom::NodeId;

use crate::text::{Transform, WhiteSpace};

/// What was done to the text of one node on its way into a paragraph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Whence {
    /// Where it begins in the paragraph, in bytes.
    pub at: usize,
    /// The text, or the `<br>` or box on the line that stands there for one character.
    pub node: NodeId,
    /// `None` for what is no text.
    pub how: Option<How>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct How {
    pub white_space: WhiteSpace,
    pub transform: Transform,
    pub tab: u8,
    /// The character before it in the paragraph.
    pub before: Option<char>,
    /// Which bytes of the text it is.
    pub part: (usize, usize),
}

/// One character that is laid out: where it is in the paragraph, counted from the
/// beginning of its node, and the bytes of the node that it is there for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    pub at: usize,
    pub from: usize,
    pub to: usize,
}

fn is_break(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

impl How {
    /// The characters that `raw` was laid out as. It says the same as
    /// [`crate::inline::InlineRunData::push_text`], which a test holds it to.
    pub fn places(&self, raw: &str) -> Vec<(char, Place)> {
        let (start, end) = self.part;
        let raw = raw.get(start..end.min(raw.len())).unwrap_or_default();
        let mut out: Vec<(char, usize, usize)> = Vec::with_capacity(raw.len());
        let cased = self.cased(raw);
        match self.white_space {
            WhiteSpace::Normal | WhiteSpace::Nowrap => {
                let mut space = self.before.is_none_or(|c| c == ' ' || is_break(c));
                for (c, from, to) in cased {
                    let blank = matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}');
                    if !blank {
                        out.push((c, from, to));
                    } else if !space {
                        out.push((' ', from, to));
                    } else if let Some(last) = out.last_mut().filter(|l| l.0 == ' ') {
                        last.2 = to;
                    }
                    space = blank;
                }
            }
            WhiteSpace::PreLine => {
                let mut pending: Option<(usize, usize)> = None;
                let mut all = cased.into_iter().peekable();
                while let Some((c, from, to)) = all.next() {
                    match c {
                        '\r' if all.peek().is_some_and(|n| n.0 == '\n') => {}
                        '\n' | '\r' => {
                            pending = None;
                            while out.last().is_some_and(|l| l.0 == ' ') {
                                out.pop();
                            }
                            out.push(('\n', from, to));
                        }
                        ' ' | '\t' => {
                            pending = Some((pending.map_or(from, |p| p.0), to));
                        }
                        c => {
                            if let Some((a, b)) = pending.take()
                                && out.last().is_some_and(|l| l.0 != '\n')
                            {
                                out.push((' ', a, b));
                            }
                            out.push((c, from, to));
                        }
                    }
                }
            }
            WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::BreakSpaces => {
                let tab = usize::from(self.tab);
                let mut column = 0;
                let mut all = cased.into_iter().peekable();
                while let Some((c, from, to)) = all.next() {
                    match c {
                        '\t' if tab == 0 => column += 1,
                        '\t' => {
                            let next = (column / tab + 1) * tab;
                            out.extend(std::iter::repeat_n((' ', from, to), next - column));
                            column = next;
                        }
                        '\r' if all.peek().is_some_and(|n| n.0 == '\n') => column = 0,
                        '\n' | '\r' => {
                            out.push(('\n', from, to));
                            column = 0;
                        }
                        c => {
                            out.push((c, from, to));
                            column += 1;
                        }
                    }
                }
            }
        }
        let mut at = 0;
        out.into_iter()
            .map(|(c, from, to)| {
                let (from, to) = (from + start, to + start);
                let place = Place { at, from, to };
                at += c.len_utf8();
                (c, place)
            })
            .collect()
    }

    /// Each character of `raw` in its case, and the bytes it stands for.
    fn cased(&self, raw: &str) -> Vec<(char, usize, usize)> {
        let plain = raw
            .char_indices()
            .map(|(i, c)| (c, i, i + c.len_utf8()))
            .collect();
        if self.transform == Transform::None {
            return plain;
        }
        let mut out = Vec::with_capacity(raw.len());
        let (mut before, mut before_that) = (self.before, None);
        for (i, c) in raw.char_indices() {
            // Within a word an apostrophe is a letter to the one after it.
            let near = match (before, before_that) {
                (Some('\'' | '\u{2019}'), Some(b)) if char::is_alphanumeric(b) => before_that,
                _ => before,
            };
            let new = self.transform.apply(c.encode_utf8(&mut [0; 4]), near);
            out.extend(new.chars().map(|n| (n, i, i + c.len_utf8())));
            (before_that, before) = (before, Some(c));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inline::InlineRunData;
    use crate::text::{Deco, TextStyle};

    #[test]
    fn it_finds_what_layout_made_of_a_text() {
        let raw = [
            "",
            " ",
            "a",
            " a  b\t\tc ",
            "a\r\nb\rc\n\n d",
            "\n\ta \n \t b",
            "stra\u{df}e don't 'tis \u{130}i",
            "\t\tx\ty",
            "\u{1f600} e\u{301}\u{a0} ",
        ];
        for white_space in [WhiteSpace::Normal, WhiteSpace::PreLine, WhiteSpace::PreWrap] {
            for transform in [
                Transform::None,
                Transform::Uppercase,
                Transform::Lowercase,
                Transform::Capitalize,
            ] {
                for tab in [0, 4, 8] {
                    for before in ["", "a", "b ", "c'"] {
                        for raw in raw {
                            let mut style = TextStyle::initial();
                            style.tab = tab;
                            style.transform = transform;
                            let node = Some(px_dom::Arena::new().document());
                            let mut run = InlineRunData::plain(before.to_owned());
                            run.push_text(
                                raw,
                                white_space,
                                style,
                                node,
                                Default::default(),
                                Deco::default(),
                            );
                            let how = How {
                                white_space,
                                transform,
                                tab,
                                before: before.chars().next_back(),
                                part: (0, usize::MAX),
                            };
                            let places = how.places(raw);
                            let text: String = places.iter().map(|p| p.0).collect();
                            let want = run.text.get(before.len()..).unwrap_or_default();
                            assert_eq!(text, want, "{raw:?} {how:?}");
                            let mut last = 0;
                            for (c, p) in places {
                                assert!(want.get(p.at..).unwrap_or_default().starts_with(c));
                                assert!(p.from >= last && p.to > p.from, "{raw:?} {how:?}");
                                last = p.from;
                            }
                        }
                    }
                }
            }
        }
    }
}
