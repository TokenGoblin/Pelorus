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
