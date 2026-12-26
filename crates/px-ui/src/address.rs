//! The address bar as a state machine: focus, editing, selection, keys.
//!
//! Two modes. *Idle* shows the page's origin as [`UrlDisplay`]: the registrable
//! domain emphasised, the rest de-emphasised, no padlock. *Editing* shows a text
//! buffer with a caret and selection. Focusing selects everything (so typing
//! replaces the URL); Enter submits the raw text as [`AppRequest::Navigate`] and
//! leaves it to the browser to decide URL versus search; Escape first reverts an
//! edit, then leaves.
//!
//! The text itself, its caret and its selection are a [`TextEdit`].

use crate::edit::{Did, TextEdit};
use crate::input::{AppRequest, Effect, Key, KeyEvent, PlatformEffect, Preedit, PrimaryModifier};
use crate::text::{self, TextShaper};

/// Longest address text accepted, in characters. Input past it is cut.
pub const MAX_CHARS: usize = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Emphasis {
    Strong,
    Muted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    pub text: String,
    pub emphasis: Emphasis,
}

/// How the current page's address is shown when the field is not being edited,
/// plus the text editing starts from.
///
/// The browser builds it: it alone has the public-suffix list (to find the
/// registrable domain) and the IDN rules (to turn a mixed-script label into
/// punycode). The chrome draws what it is given and does no parsing of its own,
/// so there is exactly one place that decides what an origin looks like.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UrlDisplay {
    /// What the window says of the address, before it, or nothing. It is not part of it.
    pub note: String,
    pub segments: Vec<Segment>,
    pub edit_text: String,
}

impl UrlDisplay {
    /// `hidden_prefix` (for example a scheme) is in the edit text but not drawn;
    /// `subdomains` and `rest` are muted; `registrable` is the one emphasised
    /// part. Unsafe characters are removed from every part.
    pub fn from_parts(
        hidden_prefix: &str,
        subdomains: &str,
        registrable: &str,
        rest: &str,
    ) -> Self {
        let clean =
            |s: &str| -> String { s.chars().filter(|c| !text::is_unsafe_char(*c)).collect() };
        let (p, s, g, r) = (
            clean(hidden_prefix),
            clean(subdomains),
            clean(registrable),
            clean(rest),
        );
        let mut segments = Vec::new();
        for (t, e) in [
            (&s, Emphasis::Muted),
            (&g, Emphasis::Strong),
            (&r, Emphasis::Muted),
        ] {
            if !t.is_empty() {
                segments.push(Segment {
                    text: t.clone(),
                    emphasis: e,
                });
            }
        }
        UrlDisplay {
            note: String::new(),
            segments,
            edit_text: cap(format!("{p}{s}{g}{r}")),
        }
    }

    /// With a word before it that is not part of the address, and gone when it is edited.
    #[must_use]
    pub fn noted(mut self, word: &str) -> Self {
        self.note = word.to_string();
        self
    }

    pub fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    /// The parts as they are drawn in a field that is this wide. What is after the site's name
    /// goes first when it does not fit, and then the beginning: the end of the name says whose
    /// page it is, and what is before it may be another's.
    #[must_use]
    pub fn fitted(&self, shaper: &dyn TextShaper, size_px: i32, width_px: i32) -> Vec<Segment> {
        let wide = |s: &Segment| text::width_px(shaper, &s.text, size_px);
        let dots = text::width_px(shaper, px_brand::ui::ELLIPSIS, size_px);
        let mut out = self.segments.clone();
        let own = out.iter().position(|s| s.emphasis == Emphasis::Strong);
        let mut left = width_px;
        if let Some(own) = own {
            left -= out.get(own).map_or(0, wide);
            let before: i32 = out.iter().take(own).map(wide).sum();
            if before <= left {
                left -= before;
            } else {
                for (i, s) in out.iter_mut().enumerate().take(own + 1) {
                    let room = if i == own { width_px } else { left.max(0) };
                    s.text = text::fit_end(shaper, &s.text, size_px, room);
                }
                // Where not even a dot has room there is nothing before it, and nothing behind
                // it in any case.
                out.truncate(own + 1);
                if left < dots {
                    out.drain(..own);
                }
                return out;
            }
        }
        for s in out.iter_mut().skip(own.map_or(0, |i| i + 1)) {
            if wide(s) > left {
                s.text = if left < dots {
                    String::new()
                } else {
                    text::fit(shaper, &s.text, size_px, left)
                };
            }
            left -= wide(s);
        }
        out.retain(|s| !s.text.is_empty());
        out
    }
}

fn cap(s: String) -> String {
    match s.char_indices().nth(MAX_CHARS) {
        Some((i, _)) => s[..i].to_string(),
        None => s,
    }
}

#[derive(Clone, Debug, Default)]
pub struct AddressBar {
    display: UrlDisplay,
    editing: bool,
    edit: TextEdit,
    /// The user changed the text since focus; Escape reverts instead of leaving.
    edited: bool,
    isolated: bool,
}

impl AddressBar {
    pub fn new() -> AddressBar {
        AddressBar::default()
    }

    // -- state in -------------------------------------------------------------

    pub fn set_display(&mut self, display: UrlDisplay) {
        self.display = display;
        if self.editing && !self.edited {
            self.start_over();
        }
    }

    pub fn set_isolated(&mut self, isolated: bool) {
        self.isolated = isolated;
    }

    // -- state out ------------------------------------------------------------

    pub fn is_editing(&self) -> bool {
        self.editing
    }

    pub fn is_isolated(&self) -> bool {
        self.isolated
    }

    pub fn display(&self) -> &UrlDisplay {
        &self.display
    }

    pub fn text(&self) -> &str {
        self.edit.text()
    }

    pub(crate) fn edit(&self) -> &TextEdit {
        &self.edit
    }

    pub fn cursor(&self) -> usize {
        self.edit.cursor()
    }

    pub fn is_edited(&self) -> bool {
        self.edited
    }

    /// Selected byte range, ordered, if non-empty.
    pub fn selection(&self) -> Option<(usize, usize)> {
        self.edit.selection()
    }

    pub fn selected_text(&self) -> Option<&str> {
        self.edit.selected_text()
    }

    /// The text as drawn while editing: the buffer with the IME preedit spliced
    /// in at the caret, and the byte offset where the caret is drawn.
    pub fn visible_text(&self) -> (String, usize) {
        self.edit.visible_text()
    }

    /// Byte range of the preedit inside [`AddressBar::visible_text`].
    pub fn preedit_range(&self) -> Option<(usize, usize)> {
        self.edit.preedit_range()
    }

    // -- focus ----------------------------------------------------------------

    /// Ctrl+L, F6, or the first click: edit, with everything selected.
    pub fn focus(&mut self) -> Vec<Effect> {
        let was = self.editing;
        self.editing = true;
        self.edited = false;
        self.start_over();
        if was {
            Vec::new()
        } else {
            vec![Effect::Platform(PlatformEffect::SetImeAllowed(true))]
        }
    }

    pub fn blur(&mut self) -> Vec<Effect> {
        if !self.editing {
            return Vec::new();
        }
        self.editing = false;
        self.edited = false;
        self.edit = TextEdit::default();
        vec![Effect::Platform(PlatformEffect::SetImeAllowed(false))]
    }

    // -- editing primitives ---------------------------------------------------

    /// The address as it was, all of it selected.
    fn start_over(&mut self) {
        self.edit = TextEdit::new(&self.display.edit_text);
        self.edit.select_all();
    }

    /// Replace the selection with `s`, filtered and cut to [`MAX_CHARS`].
    /// Controls (so newlines in a paste) and bidi overrides are dropped.
    pub fn insert_text(&mut self, s: &str) {
        if !self.editing {
            return;
        }
        self.edit.set_preedit(None);
        let clean: String = s.chars().filter(|c| !text::is_unsafe_char(*c)).collect();
        let goes = self.selected_text().map_or(0, |t| t.chars().count());
        let room = (MAX_CHARS + goes).saturating_sub(self.text().chars().count());
        let clean: String = clean.chars().take(room).collect();
        if !clean.is_empty() {
            self.edit.insert(&clean);
            self.edited = true;
        }
    }

    pub fn set_preedit(&mut self, p: Option<Preedit>) {
        if !self.editing {
            return;
        }
        self.edit.set_preedit(p.map(|p| {
            p.text
                .chars()
                .filter(|c| !text::is_unsafe_char(*c))
                .collect()
        }));
    }

    /// Caret placement by pointer: `index` is a byte boundary the platform-free
    /// caller found with [`crate::text::Shaped::boundary_at`].
    pub fn place_caret(&mut self, index: usize, extend: bool) {
        if self.editing {
            self.edit.place(index, extend);
        }
    }

    // -- keys -----------------------------------------------------------------

    /// A key while editing. Everything is consumed: the page never sees a
    /// keystroke meant for the address field.
    pub fn key(&mut self, ev: KeyEvent, primary: PrimaryModifier) -> Vec<Effect> {
        if !self.editing {
            return Vec::new();
        }
        match ev.key {
            Key::Enter => {
                let text = self.text().trim().to_string();
                let mut out = self.blur();
                if !text.is_empty() {
                    out.push(Effect::App(AppRequest::Navigate(text)));
                }
                return out;
            }
            Key::Escape => {
                if self.edited {
                    self.start_over();
                    self.edited = false;
                } else {
                    return self.blur();
                }
            }
            Key::Tab => return self.blur(),
            _ => match self.edit.key(ev, primary) {
                Did::Nothing | Did::Moved => {}
                Did::Changed => self.edited = true,
                Did::Copy(t) => {
                    return vec![Effect::Platform(PlatformEffect::ClipboardWrite(t))];
                }
                Did::Cut(t) => {
                    self.edited = true;
                    return vec![Effect::Platform(PlatformEffect::ClipboardWrite(t))];
                }
                Did::Paste => return vec![Effect::Platform(PlatformEffect::ClipboardRead)],
            },
        }
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Modifiers;

    const P: PrimaryModifier = PrimaryModifier::Ctrl;

    fn bar(url: &str) -> AddressBar {
        let mut b = AddressBar::new();
        b.set_display(UrlDisplay::from_parts(
            "https://",
            "www.",
            "example.com",
            url,
        ));
        b
    }

    fn k(key: Key) -> KeyEvent {
        KeyEvent::new(key)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::with(
            Key::Char(c),
            Modifiers {
                ctrl: true,
                ..Modifiers::NONE
            },
        )
    }

    fn shift(key: Key) -> KeyEvent {
        KeyEvent::with(
            key,
            Modifiers {
                shift: true,
                ..Modifiers::NONE
            },
        )
    }

    fn app(e: &[Effect]) -> Vec<&AppRequest> {
        e.iter()
            .filter_map(|e| match e {
                Effect::App(a) => Some(a),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_long_address_loses_its_beginning_and_never_whose_it_is() {
        use crate::text::testing::Mono;
        let shown = UrlDisplay::from_parts(
            "https://",
            "www.bank.example.sign-in.",
            "account-check.test",
            "/bank.example",
        );
        let texts = |wide: i32| -> Vec<String> {
            let parts = shown.fitted(&Mono, 10, wide);
            parts.into_iter().map(|s| s.text).collect()
        };
        let dot = px_brand::ui::ELLIPSIS;
        let one = text::width_px(&Mono, "a", 10);
        let own = 18 * one;
        assert_eq!(texts(1000)[0], "www.bank.example.sign-in.");
        assert_eq!(texts(own + 25 * one)[0], "www.bank.example.sign-in.");
        let cut = texts(own + 9 * one);
        assert_eq!(cut[0], format!("{dot}sign-in."));
        assert_eq!(cut[1..], ["account-check.test"]);
        assert_eq!(texts(own + 31 * one)[2], format!("/bank{dot}"));
        assert_eq!(texts(own + one)[0], dot);
        assert_eq!(texts(own)[0], "account-check.test");
        assert_eq!(texts(own - 8 * one)[0], format!("{dot}heck.test"));
        assert_eq!(texts(0)[0], dot);
        for wide in 0..300 {
            let parts = shown.fitted(&Mono, 10, wide);
            let strong = parts.iter().position(|s| s.emphasis == Emphasis::Strong);
            let to = strong.expect("whose it is") + 1;
            let all: i32 = parts[..to]
                .iter()
                .map(|s| text::width_px(&Mono, &s.text, 10))
                .sum();
            assert!(all <= wide.max(one), "{wide}: {all}");
        }
    }

    #[test]
    fn display_marks_the_registrable_domain_and_hides_the_prefix() {
        let d = UrlDisplay::from_parts("https://", "www.", "example.com", "/a");
        assert_eq!(d.edit_text, "https://www.example.com/a");
        let kinds: Vec<_> = d
            .segments
            .iter()
            .map(|s| (s.text.as_str(), s.emphasis))
            .collect();
        assert_eq!(
            kinds,
            vec![
                ("www.", Emphasis::Muted),
                ("example.com", Emphasis::Strong),
                ("/a", Emphasis::Muted)
            ]
        );
        assert!(UrlDisplay::from_parts("", "", "", "").is_empty());
        // A hostile page cannot smuggle an override into the origin line.
        let d = UrlDisplay::from_parts("", "", "ex\u{202E}ample.com", "");
        assert_eq!(d.edit_text, "example.com");
    }

    #[test]
    fn focus_selects_everything_and_typing_replaces_it() {
        let mut b = bar("/path");
        assert!(!b.is_editing());
        let e = b.focus();
        assert_eq!(
            e,
            vec![Effect::Platform(PlatformEffect::SetImeAllowed(true))]
        );
        assert_eq!(b.selected_text(), Some("https://www.example.com/path"));
        b.insert_text("rust");
        assert_eq!(b.text(), "rust");
        assert_eq!(b.cursor(), 4);
        assert!(b.is_edited());
        // Focusing again while editing re-selects without a second IME effect.
        assert!(b.focus().is_empty());
    }

    #[test]
    fn enter_submits_the_raw_text_and_leaves() {
        let mut b = bar("");
        b.focus();
        b.insert_text("  hello world ");
        let e = b.key(k(Key::Enter), P);
        assert_eq!(app(&e), vec![&AppRequest::Navigate("hello world".into())]);
        assert!(!b.is_editing());
        // Enter on an empty field submits nothing.
        b.focus();
        b.insert_text("   ");
        let e = b.key(k(Key::Enter), P);
        assert!(app(&e).is_empty());
    }

    #[test]
    fn escape_reverts_an_edit_then_leaves() {
        let mut b = bar("/x");
        b.focus();
        b.insert_text("typed");
        b.key(k(Key::Escape), P);
        assert!(b.is_editing());
        assert_eq!(b.text(), "https://www.example.com/x");
        assert!(!b.is_edited());
        assert_eq!(b.selected_text(), Some("https://www.example.com/x"));
        b.key(k(Key::Escape), P);
        assert!(!b.is_editing());
    }

    #[test]
    fn caret_movement_collapses_selection_and_extends_with_shift() {
        let mut b = bar("");
        b.focus();
        b.insert_text("abc def");
        b.key(k(Key::Home), P);
        assert_eq!(b.cursor(), 0);
        b.key(shift(Key::Right), P);
        b.key(shift(Key::Right), P);
        assert_eq!(b.selected_text(), Some("ab"));
        b.key(k(Key::Right), P);
        assert_eq!(
            (b.cursor(), b.selection()),
            (2, None),
            "collapses to the right edge"
        );
        b.key(shift(Key::End), P);
        assert_eq!(b.selected_text(), Some("c def"));
        b.key(k(Key::Left), P);
        assert_eq!(b.cursor(), 2, "collapses to the left edge");
    }

    #[test]
    fn word_movement_and_word_deletion() {
        let mut b = bar("");
        b.focus();
        b.insert_text("foo.bar/baz");
        b.key(ctrl_key(Key::Left), P);
        assert_eq!(b.cursor(), 8);
        b.key(ctrl_key(Key::Left), P);
        assert_eq!(b.cursor(), 4);
        b.key(ctrl_key(Key::Right), P);
        assert_eq!(b.cursor(), 8);
        b.key(ctrl_key(Key::Backspace), P);
        assert_eq!(b.text(), "foo.baz");
        b.key(ctrl_key(Key::Delete), P);
        assert_eq!(b.text(), "foo.");
        b.key(ctrl_key(Key::Delete), P);
        assert_eq!(b.text(), "foo.", "nothing to delete at the end");
    }

    fn ctrl_key(key: Key) -> KeyEvent {
        KeyEvent::with(
            key,
            Modifiers {
                ctrl: true,
                ..Modifiers::NONE
            },
        )
    }

    #[test]
    fn backspace_and_delete_work_by_char_not_byte() {
        let mut b = bar("");
        b.focus();
        b.insert_text("aé\u{1F600}z");
        b.key(k(Key::Left), P);
        b.key(k(Key::Backspace), P);
        assert_eq!(b.text(), "aéz");
        b.key(k(Key::Backspace), P);
        assert_eq!(b.text(), "az");
        b.key(k(Key::Home), P);
        b.key(k(Key::Delete), P);
        assert_eq!(b.text(), "z");
        b.key(k(Key::Backspace), P);
        assert_eq!(b.text(), "z", "backspace at the start is a no-op");
    }

    #[test]
    fn clipboard_keys() {
        let mut b = bar("");
        b.focus();
        b.insert_text("hello");
        assert!(
            b.key(ctrl('c'), P).is_empty(),
            "no selection, nothing to copy"
        );
        b.key(ctrl('a'), P);
        let e = b.key(ctrl('c'), P);
        assert_eq!(
            e,
            vec![Effect::Platform(PlatformEffect::ClipboardWrite(
                "hello".into()
            ))]
        );
        assert_eq!(b.text(), "hello");
        let e = b.key(ctrl('x'), P);
        assert_eq!(
            e,
            vec![Effect::Platform(PlatformEffect::ClipboardWrite(
                "hello".into()
            ))]
        );
        assert_eq!(b.text(), "");
        let e = b.key(ctrl('v'), P);
        assert_eq!(e, vec![Effect::Platform(PlatformEffect::ClipboardRead)]);
        // The platform answers with insert_text.
        b.insert_text("a\r\nb\u{202E}c");
        assert_eq!(
            b.text(),
            "abc",
            "newlines and overrides are stripped from a paste"
        );
    }

    #[test]
    fn the_primary_modifier_is_the_platforms_choice() {
        let mut b = bar("");
        b.focus();
        b.insert_text("x");
        let meta_a = KeyEvent::with(
            Key::Char('a'),
            Modifiers {
                meta: true,
                ..Modifiers::NONE
            },
        );
        b.key(meta_a, PrimaryModifier::Ctrl);
        assert_eq!(b.selection(), None, "meta is not primary on Linux/Windows");
        b.key(meta_a, PrimaryModifier::Meta);
        assert_eq!(b.selected_text(), Some("x"));
    }

    #[test]
    fn input_is_capped() {
        let mut b = bar("");
        b.focus();
        b.insert_text(&"a".repeat(MAX_CHARS - 1));
        b.insert_text("bcdef");
        assert_eq!(b.text().chars().count(), MAX_CHARS);
        assert!(b.text().ends_with('b'));
        b.insert_text("more");
        assert_eq!(b.text().chars().count(), MAX_CHARS);
    }

    #[test]
    fn preedit_is_shown_at_the_caret_and_replaced_by_the_commit() {
        let mut b = bar("");
        b.focus();
        b.insert_text("ab");
        b.key(k(Key::Left), P);
        b.set_preedit(Some(Preedit { text: "ni".into() }));
        assert_eq!(b.visible_text(), ("anib".to_string(), 3));
        assert_eq!(b.preedit_range(), Some((1, 3)));
        assert_eq!(b.text(), "ab", "the buffer is untouched until commit");
        b.insert_text("\u{4F60}");
        assert_eq!(b.text(), "a\u{4F60}b");
        assert_eq!(b.preedit_range(), None);
        b.set_preedit(Some(Preedit {
            text: String::new(),
        }));
        assert_eq!(b.preedit_range(), None);
    }

    #[test]
    fn idle_bar_ignores_keys_and_text() {
        let mut b = bar("");
        assert!(b.key(k(Key::Backspace), P).is_empty());
        b.insert_text("x");
        b.set_preedit(Some(Preedit { text: "y".into() }));
        assert_eq!(b.text(), "");
        assert_eq!(b.preedit_range(), None);
    }

    #[test]
    fn a_navigation_while_unedited_refreshes_the_text_but_never_clobbers_an_edit() {
        let mut b = bar("/one");
        b.focus();
        b.set_display(UrlDisplay::from_parts("https://", "", "other.org", ""));
        assert_eq!(b.text(), "https://other.org");
        b.insert_text("mine");
        b.set_display(UrlDisplay::from_parts("https://", "", "third.org", ""));
        assert_eq!(b.text(), "mine");
    }

    #[test]
    fn tab_leaves_the_field() {
        let mut b = bar("");
        b.focus();
        let e = b.key(k(Key::Tab), P);
        assert_eq!(
            e,
            vec![Effect::Platform(PlatformEffect::SetImeAllowed(false))]
        );
        assert!(!b.is_editing());
    }
}
