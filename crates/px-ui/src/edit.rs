//! A line or a page of text being edited: caret, selection, words, undo, and the text
//! an input method is composing.
//!
//! Used by the address bar and by the fields of a page. It knows no fonts and no lines
//! on the screen, so Up, Down, Home and End over several lines are the caller's, who
//! moves the caret with [`TextEdit::place`].
//!
//! Positions are byte offsets on `char` boundaries. The caret moves by what a reader sees as
//! one character or word ([`px_text::parts`]) and ignores bidi order.

use px_text::emoji;
use px_text::parts::{self, Parts};

use crate::input::{Key, KeyEvent, PrimaryModifier};

/// How many steps back can be taken.
const MAX_UNDO: usize = 200;
/// The most text kept for that, in bytes.
const MAX_UNDO_BYTES: usize = 4 << 20;

/// What a key did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Did {
    /// It is not one of an editor's.
    Nothing,
    /// The caret or the selection moved, or could not.
    Moved,
    /// The text changed.
    Changed,
    /// This is to go to the clipboard.
    Copy(String),
    /// This is to go to the clipboard, and is gone from the text.
    Cut(String),
    /// The clipboard is to come: hand it to [`TextEdit::insert`].
    Paste,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Then {
    text: String,
    cursor: usize,
    anchor: usize,
}

/// The kind of the last change, to tell where one step back ends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Doing {
    #[default]
    Other,
    Typing,
    Erasing,
}

#[derive(Clone, Debug, Default)]
pub struct TextEdit {
    text: String,
    cursor: usize,
    anchor: usize,
    preedit: Option<String>,
    back: Vec<Then>,
    forward: Vec<Then>,
    doing: Doing,
}

const DOT: &str = "\u{2022}";

/// The lines of a text before and after byte `at`, which is in the first of both.
fn line_from(text: &str, at: usize) -> usize {
    let head = text.get(..at).unwrap_or("");
    head.rfind('\n').map_or(0, |i| i + 1)
}

/// The words of the line that begins at `from`, and what is between them. Unlike the standard
/// has it, a full stop between letters is between words: a site's name has several.
fn words(text: &str, from: usize) -> Vec<(usize, usize, bool)> {
    let line = text.get(from..).unwrap_or("");
    let line = line.split('\n').next().unwrap_or("");
    let mut start = 0;
    let mut found = Vec::new();
    for (end, word) in parts::ends(line, Parts::Words) {
        let whole = line.get(start..end).unwrap_or("");
        if word && whole.contains('.') && !whole.contains(char::is_numeric) {
            for (at, dot) in whole.match_indices('.') {
                let at = from + start + at;
                let begin = found.last().map_or(from, |w: &(usize, usize, bool)| w.1);
                found.push((begin, at, true));
                found.push((at, at + dot.len(), false));
            }
        }
        let begin = found.last().map_or(from, |w| w.1);
        found.push((begin, from + end, word));
        start = end;
    }
    found
}

impl TextEdit {
    /// `text`, with the caret at its end.
    pub fn new(text: &str) -> TextEdit {
        TextEdit {
            text: text.to_string(),
            cursor: text.len(),
            anchor: text.len(),
            ..TextEdit::default()
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Selected byte range, ordered, if non-empty.
    pub fn selection(&self) -> Option<(usize, usize)> {
        let (a, b) = (self.anchor.min(self.cursor), self.anchor.max(self.cursor));
        (a != b).then_some((a, b))
    }

    pub fn selected_text(&self) -> Option<&str> {
        self.selection().and_then(|(a, b)| self.text.get(a..b))
    }

    /// The same with a dot for each character.
    #[must_use]
    pub fn dotted(&self) -> TextEdit {
        let dots = |s: &str| DOT.repeat(s.chars().count());
        let at = |i: usize| dots(self.text.get(..i).unwrap_or("")).len();
        TextEdit {
            text: dots(&self.text),
            cursor: at(self.cursor),
            anchor: at(self.anchor),
            preedit: self.preedit.as_deref().map(dots),
            ..TextEdit::default()
        }
    }

    /// Which byte byte `at` of [`TextEdit::dotted`] stands for.
    #[must_use]
    pub fn under_dots(&self, at: usize) -> usize {
        let mut all = self.text.char_indices().map(|(i, _)| i);
        all.nth(at / DOT.len()).unwrap_or(self.text.len())
    }

    /// The text with what is being composed in it at the caret, and where the caret is
    /// drawn in that.
    pub fn visible_text(&self) -> (String, usize) {
        match &self.preedit {
            Some(p) => {
                let (head, tail) = self.text.split_at(self.cursor);
                (format!("{head}{p}{tail}"), self.cursor + p.len())
            }
            _ => (self.text.clone(), self.cursor),
        }
    }

    /// Byte range of what is being composed inside [`TextEdit::visible_text`].
    pub fn preedit_range(&self) -> Option<(usize, usize)> {
        let p = self.preedit.as_ref()?;
        Some((self.cursor, self.cursor + p.len()))
    }

    pub fn set_preedit(&mut self, p: Option<String>) {
        self.preedit = p.filter(|t| !t.is_empty());
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.text.len();
        self.doing = Doing::Other;
    }

    /// Put the caret before the character that byte `at` is in; with `extend` the selection
    /// goes on to there.
    pub fn place(&mut self, at: usize, extend: bool) {
        let at = self.whole(at);
        let at = match parts::around(&self.text, at) {
            (_, true, _) => at,
            (before, ..) => before,
        };
        self.cursor = at;
        if !extend {
            self.anchor = at;
        }
        self.doing = Doing::Other;
    }

    /// Select from byte `from` to `to`, also from the middle of what looks like one character:
    /// that is what a script has asked for.
    pub fn choose(&mut self, from: usize, to: usize) {
        self.anchor = self.whole(from);
        self.cursor = self.whole(to);
        self.doing = Doing::Other;
    }

    fn whole(&self, at: usize) -> usize {
        let mut at = at.min(self.text.len());
        while !self.text.is_char_boundary(at) {
            at -= 1;
        }
        at
    }

    /// Select the word around byte `at`, or what is between words there.
    pub fn select_word(&mut self, at: usize) {
        let at = self.whole(at);
        let words = words(&self.text, line_from(&self.text, at));
        let here = words.iter().find(|w| w.1 > at).or(words.last());
        let (from, to) = here.map_or((at, at), |w| (w.0, w.1));
        self.choose(from, to);
    }

    /// Replace the selection with `s`, as it is: the caller decides what may go in.
    pub fn insert(&mut self, s: &str) {
        self.preedit = None;
        if s.is_empty() {
            return;
        }
        // Typing on is one step back, up to a space.
        let one = s.chars().nth(1).is_none();
        let goes_on = one && self.doing == Doing::Typing && self.selection().is_none();
        if !goes_on {
            self.keep();
        }
        if let Some((a, b)) = self.selection() {
            self.cut_out(a, b);
        }
        self.text.insert_str(self.cursor, s);
        self.cursor += s.len();
        self.anchor = self.cursor;
        self.doing = if one && !s.starts_with(char::is_whitespace) {
            Doing::Typing
        } else {
            Doing::Other
        };
    }

    /// Remember how things are, to come back to.
    fn keep(&mut self) {
        self.forward.clear();
        self.back.push(self.now());
        let size = |v: &Vec<Then>| v.iter().map(|t| t.text.len()).sum::<usize>();
        while self.back.len() > MAX_UNDO
            || (self.back.len() > 1 && size(&self.back) > MAX_UNDO_BYTES)
        {
            self.back.remove(0);
        }
    }

    fn now(&self) -> Then {
        Then {
            text: self.text.clone(),
            cursor: self.cursor,
            anchor: self.anchor,
        }
    }

    fn undo(&mut self, redo: bool) -> Did {
        let from = if redo {
            &mut self.forward
        } else {
            &mut self.back
        };
        let Some(then) = from.pop() else {
            return Did::Moved;
        };
        let now = self.now();
        if redo {
            self.back.push(now);
        } else {
            self.forward.push(now);
        }
        (self.text, self.cursor, self.anchor) = (then.text, then.cursor, then.anchor);
        self.preedit = None;
        self.doing = Doing::Other;
        Did::Changed
    }

    fn cut_out(&mut self, a: usize, b: usize) {
        if a < b && b <= self.text.len() {
            self.text.replace_range(a..b, "");
            self.cursor = a;
            self.anchor = a;
        }
    }

    /// Delete what is selected, or else from the caret to `to`.
    fn erase(&mut self, to: usize) -> Did {
        let (a, b) = self
            .selection()
            .unwrap_or((self.cursor.min(to), self.cursor.max(to)));
        if a == b {
            return Did::Moved;
        }
        if self.doing != Doing::Erasing || self.selection().is_some() {
            self.keep();
        }
        self.cut_out(a, b);
        self.doing = Doing::Erasing;
        Did::Changed
    }

    fn prev_char(&self, i: usize) -> usize {
        parts::around(&self.text, i).0
    }

    fn next_char(&self, i: usize) -> usize {
        parts::around(&self.text, i).2
    }

    /// What Backspace takes away: an emoji as a whole, and of a letter with marks the last mark,
    /// which was typed last.
    fn before_last(&self, i: usize) -> usize {
        let from = self.prev_char(i);
        let last = self.text.get(from..i).unwrap_or("");
        if emoji::sequence(last).is_some() || last == "\r\n" {
            return from;
        }
        last.char_indices()
            .next_back()
            .map_or(from, |(j, _)| from + j)
    }

    fn prev_word(&self, i: usize) -> usize {
        let mut line = line_from(&self.text, i);
        loop {
            let words = words(&self.text, line);
            if let Some(w) = words.iter().rev().find(|w| w.2 && w.0 < i) {
                return w.0;
            }
            if line == 0 {
                return 0;
            }
            line = line_from(&self.text, line - 1);
        }
    }

    fn next_word(&self, i: usize) -> usize {
        let mut line = line_from(&self.text, i);
        loop {
            let words = words(&self.text, line);
            if let Some(w) = words.iter().find(|w| w.2 && w.0 > i) {
                return w.0;
            }
            let rest = self.text.get(line..).unwrap_or("");
            let Some(end) = rest.find('\n') else {
                return self.text.len();
            };
            line += end + 1;
        }
    }

    /// A key while editing.
    pub fn key(&mut self, ev: KeyEvent, primary: PrimaryModifier) -> Did {
        let m = ev.mods;
        let cmd = m.primary(primary);
        let word = cmd || m.alt;
        match ev.key {
            Key::Backspace => {
                let to = if word {
                    self.prev_word(self.cursor)
                } else {
                    self.before_last(self.cursor)
                };
                self.erase(to)
            }
            Key::Delete => {
                let to = if word {
                    self.next_word(self.cursor)
                } else {
                    self.next_char(self.cursor)
                };
                self.erase(to)
            }
            Key::Left | Key::Right => {
                let left = ev.key == Key::Left;
                let to = match (self.selection(), m.shift, word) {
                    // An arrow leaves a selection at its end on that side.
                    (Some((a, b)), false, false) => {
                        if left {
                            a
                        } else {
                            b
                        }
                    }
                    (_, _, true) if left => self.prev_word(self.cursor),
                    (_, _, true) => self.next_word(self.cursor),
                    _ if left => self.prev_char(self.cursor),
                    _ => self.next_char(self.cursor),
                };
                self.place(to, m.shift);
                Did::Moved
            }
            Key::Home | Key::Up => {
                self.place(0, m.shift);
                Did::Moved
            }
            Key::End | Key::Down => {
                self.place(self.text.len(), m.shift);
                Did::Moved
            }
            Key::Char('a') if cmd => {
                self.select_all();
                Did::Moved
            }
            Key::Char('c') if cmd => match self.selected_text() {
                Some(t) => Did::Copy(t.to_string()),
                None => Did::Moved,
            },
            Key::Char('x') if cmd => match self.selected_text().map(str::to_string) {
                Some(t) => {
                    self.erase(self.cursor);
                    Did::Cut(t)
                }
                None => Did::Moved,
            },
            Key::Char('v') if cmd => Did::Paste,
            Key::Char('z' | 'Z') if cmd => self.undo(m.shift || ev.key == Key::Char('Z')),
            Key::Char('y') if cmd => self.undo(true),
            _ => Did::Nothing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Modifiers;

    fn press(e: &mut TextEdit, key: Key, how: &str) -> Did {
        let mods = Modifiers {
            ctrl: how.contains('c'),
            shift: how.contains('s'),
            ..Modifiers::default()
        };
        e.key(KeyEvent::with(key, mods), PrimaryModifier::Ctrl)
    }

    fn typed(e: &mut TextEdit, s: &str) {
        for c in s.chars() {
            e.insert(&c.to_string());
        }
    }

    #[test]
    fn undo_goes_back_a_word_at_a_time_and_forward_again() {
        let mut e = TextEdit::new("");
        typed(&mut e, "one two");
        assert_eq!(press(&mut e, Key::Char('z'), "c"), Did::Changed);
        assert_eq!(e.text(), "one ");
        press(&mut e, Key::Char('z'), "c");
        assert_eq!(e.text(), "");
        assert_eq!(press(&mut e, Key::Char('z'), "c"), Did::Moved);
        press(&mut e, Key::Char('y'), "c");
        assert_eq!(e.text(), "one ");
        press(&mut e, Key::Char('z'), "cs");
        assert_eq!(e.text(), "one two");
        press(&mut e, Key::Char('z'), "c");
        // Something new forgets what was undone.
        typed(&mut e, "x");
        assert_eq!(press(&mut e, Key::Char('y'), "c"), Did::Moved);
        assert_eq!(e.text(), "one x");
    }

    #[test]
    fn erasing_is_one_step_and_a_selection_goes_whole() {
        let mut e = TextEdit::new("hello there");
        for _ in 0..5 {
            press(&mut e, Key::Backspace, "");
        }
        assert_eq!(e.text(), "hello ");
        press(&mut e, Key::Char('z'), "c");
        assert_eq!(e.text(), "hello there");
        e.select_word(2);
        assert_eq!(e.selected_text(), Some("hello"));
        assert_eq!(press(&mut e, Key::Char('x'), "c"), Did::Cut("hello".into()));
        assert_eq!((e.text(), e.cursor()), (" there", 0));
        press(&mut e, Key::Char('z'), "c");
        assert_eq!(e.selection(), Some((0, 5)));
    }

    #[test]
    fn words_and_places() {
        let mut e = TextEdit::new("caf\u{e9}  au_lait, oui");
        press(&mut e, Key::Home, "");
        press(&mut e, Key::Right, "c");
        assert_eq!(e.cursor(), 7);
        press(&mut e, Key::Right, "cs");
        assert_eq!(e.selected_text(), Some("au_lait, "));
        press(&mut e, Key::Left, "");
        assert_eq!((e.cursor(), e.selection()), (7, None));
        press(&mut e, Key::Left, "c");
        assert_eq!(e.cursor(), 0);
        e.place(4, false);
        assert_eq!(e.cursor(), 3, "not in the middle of a letter");
        e.select_word(5);
        assert_eq!(e.selected_text(), Some("  "));
    }

    /// What looks like one character is one, and only its last mark goes by itself.
    #[test]
    fn a_character_is_what_the_reader_sees() {
        let (rocket, flags, accent) = ("👩‍🚀", "🇳🇱🇫🇷", "e\u{301}");
        let mut e = TextEdit::new(&format!("a{rocket}{flags}{accent}b"));
        let stops = [0, 1, 1 + rocket.len()];
        let stops = stops
            .into_iter()
            .chain([8, 16, 19].map(|n| 1 + rocket.len() + n));
        let stops: Vec<usize> = stops.chain([e.text().len()]).collect();
        press(&mut e, Key::Home, "");
        for at in &stops {
            assert_eq!(e.cursor(), *at);
            press(&mut e, Key::Right, "");
        }
        for at in stops.iter().rev() {
            assert_eq!(e.cursor(), *at);
            press(&mut e, Key::Left, "");
        }
        e.place(5, false);
        assert_eq!(e.cursor(), 1);
        press(&mut e, Key::Delete, "");
        assert_eq!(e.text(), format!("a{flags}{accent}b"));
        press(&mut e, Key::End, "");
        for left in [
            format!("a{flags}{accent}"),
            format!("a{flags}e"),
            format!("a{flags}"),
        ] {
            press(&mut e, Key::Backspace, "");
            assert_eq!(e.text(), left);
        }
        press(&mut e, Key::Backspace, "");
        assert_eq!(e.text(), "a🇳🇱");

        // A script may choose a part of one.
        let mut e = TextEdit::new(accent);
        e.choose(1, 3);
        assert_eq!(e.selected_text(), Some("\u{301}"));
    }

    #[test]
    fn words_are_those_of_the_language() {
        let mut e = TextEdit::new("It's  你好世界\n\n  ok.");
        e.select_word(3);
        assert_eq!(e.selected_text(), Some("It's"));
        e.select_word(7);
        assert_eq!(e.selected_text(), Some("你好"));
        press(&mut e, Key::Home, "");
        for at in [6, 12, 22, 25, 25] {
            press(&mut e, Key::Right, "c");
            assert_eq!(e.cursor(), at);
        }
        for at in [22, 12, 6, 0, 0] {
            press(&mut e, Key::Left, "c");
            assert_eq!(e.cursor(), at);
        }
        // An empty line has no word.
        e.select_word(19);
        assert_eq!(e.selection(), None);
    }

    #[test]
    fn what_is_composed_shows_and_is_not_in_the_text() {
        let mut e = TextEdit::new("ab");
        e.place(1, false);
        e.set_preedit(Some("xy".into()));
        assert_eq!(e.visible_text(), ("axyb".to_string(), 3));
        assert_eq!((e.text(), e.preedit_range()), ("ab", Some((1, 3))));
        e.insert("z");
        assert_eq!((e.text(), e.preedit_range()), ("azb", None));
    }
}
