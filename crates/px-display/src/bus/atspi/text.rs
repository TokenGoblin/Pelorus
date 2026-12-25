//! Text by the letter, the word and the line, as programs ask for it that read it out in parts.
//! Places in it are counted in characters.

/// How much is asked for around a place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Span {
    Letter,
    Word,
    Sentence,
    Line,
}

impl Span {
    /// By the numbers of `GetStringAtOffset`.
    pub fn of(n: u32) -> Option<Span> {
        Some(match n {
            0 => Span::Letter,
            1 => Span::Word,
            2 => Span::Sentence,
            3 | 4 => Span::Line,
            _ => return None,
        })
    }

    /// By those of `GetTextAtOffset`, which tell from where to where and mean the same.
    pub fn of_old(n: u32) -> Option<Span> {
        Some(match n {
            0 => Span::Letter,
            1 | 2 => Span::Word,
            3 | 4 => Span::Sentence,
            5 | 6 => Span::Line,
            _ => return None,
        })
    }
}

pub fn long(text: &str) -> i32 {
    i32::try_from(text.chars().count()).unwrap_or(i32::MAX)
}

fn at(n: i32) -> usize {
    usize::try_from(n).unwrap_or(0)
}

/// From one place to another; to the end for one that is less than nothing.
pub fn part(text: &str, from: i32, to: i32) -> String {
    let to = if to < 0 { usize::MAX } else { at(to) };
    let from = at(from);
    text.chars()
        .skip(from)
        .take(to.saturating_sub(from))
        .collect()
}

/// Whether a new one begins between these two.
fn begins(span: Span, before: char, c: char) -> bool {
    let in_word = |c: char| c.is_alphanumeric() || c == '_' || c == '\'' || c == '\u{2019}';
    match span {
        Span::Letter => true,
        // What is between two words goes with the one before.
        Span::Word => {
            !c.is_whitespace() && (before.is_whitespace() || !in_word(c) || !in_word(before))
        }
        Span::Sentence => before == '\n',
        Span::Line => before == '\n',
    }
}

/// The one that is around a place, or as many after it as `by` says: from where, to where.
pub fn around(text: &str, place: i32, span: Span, by: i32) -> Option<(i32, i32)> {
    let place = usize::try_from(place).ok()?;
    let mut starts = vec![0usize];
    let mut before = None;
    let mut ended = false;
    let mut count = 0usize;
    for (n, c) in text.chars().enumerate() {
        count = n + 1;
        if let Some(b) = before {
            let is_new =
                begins(span, b, c) || span == Span::Sentence && ended && !c.is_whitespace();
            if is_new {
                starts.push(n);
                ended = false;
            }
            if matches!(b, '.' | '!' | '?' | '\u{2026}') && c.is_whitespace() {
                ended = true;
            } else if !c.is_whitespace() {
                ended = false;
            }
        }
        before = Some(c);
    }
    if place > count {
        return None;
    }
    let nth = starts.partition_point(|s| *s <= place).checked_sub(1)?;
    let nth = nth.checked_add_signed(isize::try_from(by).ok()?)?;
    let from = *starts.get(nth)?;
    let to = starts.get(nth + 1).copied().unwrap_or(count);
    Some((i32::try_from(from).ok()?, i32::try_from(to).ok()?))
}

/// What is another between two texts: from where, what went, and what came.
pub fn change<'a>(old: &'a str, new: &'a str) -> (i32, &'a str, &'a str) {
    let same = |(a, b): &((usize, char), char)| a.1 == *b;
    let first = old.char_indices().zip(new.chars()).take_while(same);
    let (count, bytes) = first.fold((0, 0), |(n, _), ((at, c), _)| (n + 1, at + c.len_utf8()));
    let (old, new) = (
        old.get(bytes..).unwrap_or(""),
        new.get(bytes..).unwrap_or(""),
    );
    let last = old.chars().rev().zip(new.chars().rev());
    let last: usize = last
        .take_while(|(a, b)| a == b)
        .map(|(c, _)| c.len_utf8())
        .sum();
    let cut = |t: &'a str| t.get(..t.len().saturating_sub(last)).unwrap_or("");
    (count, cut(old), cut(new))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_around_a_place() {
        let text = "Good shoes, 45 €.\nNew. Blue!";
        let what = |place, span| around(text, place, span, 0).map(|(a, b)| part(text, a, b));
        assert_eq!(what(0, Span::Letter).unwrap(), "G");
        assert_eq!(what(2, Span::Word).unwrap(), "Good ");
        assert_eq!(what(5, Span::Word).unwrap(), "shoes");
        assert_eq!(what(10, Span::Word).unwrap(), ", ");
        assert_eq!(what(15, Span::Word).unwrap(), "€");
        assert_eq!(what(3, Span::Line).unwrap(), "Good shoes, 45 €.\n");
        assert_eq!(what(20, Span::Line).unwrap(), "New. Blue!");
        assert_eq!(what(20, Span::Sentence).unwrap(), "New. ");
        assert_eq!(what(25, Span::Sentence).unwrap(), "Blue!");
        assert_eq!(what(28, Span::Letter).unwrap(), "!");
        assert_eq!(what(99, Span::Letter), None);
        assert_eq!(what(-1, Span::Letter), None);
        assert_eq!(around("", 0, Span::Word, 0), Some((0, 0)));
        assert_eq!(around("a b", 0, Span::Word, 1), Some((2, 3)));
        assert_eq!(around("a b", 0, Span::Word, 2), None);
        assert_eq!(around("a b", 0, Span::Word, -1), None);
        assert_eq!((part("añb", 1, -1), long("añb")), ("ñb".into(), 3));
        assert_eq!(part("añb", 2, 1), "");
    }

    #[test]
    fn what_is_another_between_two_texts() {
        assert_eq!(change("añb", "añcb"), (2, "", "c"));
        assert_eq!(change("aa", "a"), (1, "a", ""));
        assert_eq!(change("", "ab"), (0, "", "ab"));
        assert_eq!(change("ab", "ab"), (2, "", ""));
        assert_eq!(change("éa", "ea"), (0, "é", "e"));
    }
}
