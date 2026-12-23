//! A line or a page of text being edited: caret, selection, words, undo, and the text
//! an input method is composing.
//!
//! Used by the address bar and by the fields of a page. It knows no fonts and no lines
//! on the screen, so Up, Down, Home and End over several lines are the caller's, who
//! moves the caret with [`TextEdit::place`].
//!
//! Positions are byte offsets on `char` boundaries. Caret movement is by `char`, not by
//! grapheme cluster, and ignores bidi order: both need segmentation and reordering
//! tables that this crate does not carry.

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

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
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

    /// Put the caret before byte `at`, or the nearest before it that is a boundary;
    /// with `extend` the selection goes on to there.
    pub fn place(&mut self, at: usize, extend: bool) {
        let mut at = at.min(self.text.len());
        while !self.text.is_char_boundary(at) {
            at -= 1;
        }
        self.cursor = at;
        if !extend {
            self.anchor = at;
        }
        self.doing = Doing::Other;
    }

    /// Select the word around byte `at`, or the run of other characters there.
    pub fn select_word(&mut self, at: usize) {
        let head = self.text.get(..at).unwrap_or("");
        let tail = self.text.get(at..).unwrap_or("");
        let word = tail
            .chars()
            .next()
            .or_else(|| head.chars().next_back())
            .is_some_and(is_word);
        let same = |c: &char| is_word(*c) == word && *c != '\n';
        let before: usize = head
            .chars()
            .rev()
            .take_while(same)
            .map(char::len_utf8)
            .sum();
        let after: usize = tail.chars().take_while(same).map(char::len_utf8).sum();
        self.anchor = at.min(self.text.len()) - before;
        self.cursor = at.min(self.text.len()) + after;
        self.doing = Doing::Other;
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
        self.text
            .get(..i)
            .and_then(|s| s.char_indices().next_back())
            .map_or(0, |(j, _)| j)
    }

    fn next_char(&self, i: usize) -> usize {
        self.text
            .get(i..)
            .and_then(|s| s.chars().next())
            .map_or(self.text.len(), |c| i + c.len_utf8())
    }

    fn prev_word(&self, i: usize) -> usize {
        let head = self.text.get(..i).unwrap_or("");
        let rest = head.trim_end_matches(|c| !is_word(c));
        rest.trim_end_matches(is_word).len()
    }

    fn next_word(&self, i: usize) -> usize {
        let tail = self.text.get(i..).unwrap_or("");
        let rest = tail.trim_start_matches(is_word);
        let rest = rest.trim_start_matches(|c| !is_word(c));
        self.text.len() - rest.len()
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
                    self.prev_char(self.cursor)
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
