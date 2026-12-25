//! A text in its parts, as the reader sees them: characters, words or sentences (UAX #29).
//! It is what `Intl.Segmenter` is asked for.

use icu_segmenter::options::{SentenceBreakInvariantOptions, WordBreakInvariantOptions};
use icu_segmenter::{GraphemeClusterSegmenter, SentenceSegmenter, WordSegmenter};

/// Into what a text is taken apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Parts {
    Characters,
    Words,
    Sentences,
}

/// The byte after each part, in order, and whether it is a word and not what is between
/// words. An empty text has none.
#[must_use]
pub fn ends(text: &str, of: Parts) -> Vec<(usize, bool)> {
    let after = |at: &usize| *at != 0;
    match of {
        Parts::Characters => GraphemeClusterSegmenter::new()
            .segment_str(text)
            .filter(after)
            .map(|at| (at, false))
            .collect(),
        Parts::Words => WordSegmenter::new_auto(WordBreakInvariantOptions::default())
            .segment_str(text)
            .iter_with_word_type()
            .filter(|(at, _)| after(at))
            .map(|(at, kind)| (at, kind.is_word_like()))
            .collect(),
        Parts::Sentences => SentenceSegmenter::new(SentenceBreakInvariantOptions::default())
            .segment_str(text)
            .filter(after)
            .map(|at| (at, false))
            .collect(),
    }
}

/// The characters as a reader sees them around byte `at`: where the last one begins that
/// begins before it, whether one begins there, and where the next one begins.
#[must_use]
pub fn around(text: &str, at: usize) -> (usize, bool, usize) {
    let head = text.as_bytes().get(..at).unwrap_or_default();
    // A plain letter begins one whatever is before it, so nothing before that matters.
    let from = head.iter().rposition(u8::is_ascii).unwrap_or(0);
    let mut found = (from, at == from, text.len());
    let rest = text.get(from..).unwrap_or_default();
    for begins in GraphemeClusterSegmenter::new().segment_str(rest) {
        let begins = from.saturating_add(begins);
        if begins > at {
            found.2 = begins;
            break;
        }
        if begins == at {
            found.1 = true;
        } else {
            found.0 = begins;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(text: &str, of: Parts) -> Vec<&str> {
        let mut from = 0;
        let cut = |(to, _): (usize, bool)| {
            let part = &text[from..to];
            from = to;
            part
        };
        ends(text, of).into_iter().map(cut).collect()
    }

    #[test]
    fn what_is_around_a_place_is_whole() {
        let text = "a e\u{301}👩‍🚀🇳🇱🇳🇱!";
        let ends: Vec<usize> = ends(text, Parts::Characters).iter().map(|e| e.0).collect();
        for at in (0..=text.len()).filter(|i| text.is_char_boundary(*i)) {
            let before = ends.iter().rev().find(|e| **e < at).copied().unwrap_or(0);
            let next = ends
                .iter()
                .find(|e| **e > at)
                .copied()
                .unwrap_or(text.len());
            let is = at == 0 || ends.contains(&at);
            assert_eq!(around(text, at), (before, is, next), "{at}");
        }
        assert_eq!(around("", 0), (0, true, 0));
        assert_eq!(around("ab", 9), (2, false, 2));
    }

    #[test]
    fn a_text_is_taken_apart() {
        let characters = parts("e\u{301}👩‍🚀🇳🇱!", Parts::Characters);
        assert_eq!(characters, ["e\u{301}", "👩‍🚀", "🇳🇱", "!"]);
        assert_eq!(
            parts("It's $5, ok", Parts::Words),
            ["It's", " ", "$", "5", ",", " ", "ok"]
        );
        let words = ends("It's $5, ok", Parts::Words);
        let words = words.iter().filter(|w| w.1).count();
        assert_eq!(words, 3);
        assert_eq!(parts("你好世界", Parts::Words), ["你好", "世界"]);
        assert_eq!(
            parts("One. Two? No", Parts::Sentences),
            ["One. ", "Two? ", "No"]
        );
        for of in [Parts::Characters, Parts::Words, Parts::Sentences] {
            assert!(ends("", of).is_empty());
        }
    }
}
