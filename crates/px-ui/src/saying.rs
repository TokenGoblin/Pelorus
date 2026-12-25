//! What a page says to the reader before it goes on (ADR 083): `alert`, `confirm` and
//! `prompt`.
//!
//! The words are the page's, so they stand in a box of their own under who says them, which
//! the window knows by itself. The page waits meanwhile, and the window does not: the
//! reader can go elsewhere, or close the tab. From the second time on the page can be told
//! to stop.
//!
//! It takes the keyboard, because nothing can be typed in the page behind it. A key or a
//! press that was on its way when it appeared is no answer.

use std::time::{Duration, Instant};

use crate::edit::{Did, TextEdit};
use crate::geom::{Point, Rect};
use crate::input::{AppRequest, Effect, Key, KeyEvent, PlatformEffect, Preedit, PrimaryModifier};
use crate::layout::TEXT_CHROME;
use crate::text::{self, TextShaper};

const W: i32 = 440;
const MARGIN: i32 = 14;
const PAD: i32 = 16;
const LINE: i32 = 20;
const BUTTON_H: i32 = 32;
const FIELD_H: i32 = 34;
/// The most lines of what a page says.
const MOST_LINES: usize = 12;
/// How long it has to be there before a press or a key counts.
const SETTLE: Duration = Duration::from_millis(500);
/// The longest answer, in characters.
const MAX_CHARS: usize = 2000;

/// What a page wants of the reader.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wanted {
    /// That they have seen it.
    Nothing,
    Word,
    /// Some text, and what is there already.
    Text(String),
    /// The name that a server knows them by, and then the password (ADR 109). These are the
    /// window's words as well.
    Name,
    Password,
    /// Whether they mean to leave it. These words are the window's, not the page's.
    Leave,
    /// Whether the window may close although files are not saved yet. These as well.
    Close,
    /// Whether a form may go out unencrypted. These are the window's too.
    Plain,
}

impl Wanted {
    /// Whether the words are the window's, and not the page's.
    #[must_use]
    pub fn is_ours(&self) -> bool {
        matches!(
            self,
            Self::Leave | Self::Close | Self::Plain | Self::Name | Self::Password
        )
    }

    /// Whether there is something to type.
    fn is_typed(&self) -> bool {
        matches!(self, Self::Text(_) | Self::Name | Self::Password)
    }

    /// What it is about, what says yes and what says no, in the window's words.
    #[must_use]
    pub fn words(&self) -> [&'static str; 3] {
        use px_brand::ui;
        match self {
            Self::Nothing => [ui::PAGE_SAYS, ui::OK, ""],
            Self::Word => [ui::PAGE_ASKS, ui::OK, ui::CANCEL],
            Self::Text(_) => [ui::PAGE_WANTS_TEXT, ui::OK, ui::CANCEL],
            Self::Name => [ui::WANTS_NAME, ui::NEXT, ui::CANCEL],
            Self::Password => [ui::WANTS_PASSWORD, ui::SIGN_IN, ui::CANCEL],
            Self::Leave => [ui::LEAVE_PAGE, ui::LEAVE, ui::STAY],
            Self::Close => [ui::CLOSE_WINDOW, ui::CLOSE, ui::STAY],
            Self::Plain => [ui::SEND_PLAIN, ui::SEND, ui::DO_NOT_SEND],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Said {
    /// Tells one from the next, which may say the same.
    pub number: u64,
    /// Who says it, as the window knows.
    pub site: String,
    /// The page's words.
    pub text: String,
    pub wanted: Wanted,
    /// The page has done this before, so it can be told to stop.
    pub again: bool,
}

/// What came of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    /// Yes, with this.
    Yes(String),
    No,
    /// No, and it is not to ask any more.
    Stop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SayingPart {
    Field,
    No,
    Yes,
    Stop,
    /// The panel around them.
    Panel,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SayingLayout {
    pub panel: Rect,
    pub head: Rect,
    pub site: Rect,
    pub quote: Rect,
    pub lines: Vec<(Rect, String)>,
    pub field: Rect,
    /// Empty when there is nothing to say no to.
    pub no: Rect,
    pub yes: Rect,
    pub stop: Rect,
}

#[derive(Clone, Debug)]
struct Shown {
    said: Said,
    lines: Vec<String>,
    edit: TextEdit,
    since: Instant,
}

#[derive(Clone, Debug, Default)]
pub struct Saying {
    shown: Option<Shown>,
    focus: Option<SayingPart>,
    hover: Option<SayingPart>,
}

fn width(page: Rect) -> i32 {
    W.min(page.w - 2 * MARGIN).max(0)
}

/// One line, without what does not show.
fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if c == '\n' || c == '\t' { ' ' } else { c })
        .filter(|c| !c.is_control())
        .collect()
}

fn ime(on: bool) -> Effect {
    Effect::Platform(PlatformEffect::SetImeAllowed(on))
}

impl Saying {
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.shown.is_some()
    }

    #[must_use]
    pub fn is_focused(&self) -> bool {
        self.focus.is_some()
    }

    #[must_use]
    pub fn focus(&self) -> Option<SayingPart> {
        self.focus
    }

    #[must_use]
    pub fn hover(&self) -> Option<SayingPart> {
        self.hover
    }

    #[must_use]
    pub fn said(&self) -> Option<&Said> {
        self.shown.as_ref().map(|s| &s.said)
    }

    /// The field, when it wants some text.
    #[must_use]
    pub fn edit(&self) -> Option<&TextEdit> {
        let wants = |s: &&Shown| s.said.wanted.is_typed();
        self.shown.as_ref().filter(wants).map(|s| &s.edit)
    }

    /// The field as it may be seen: a password is as many dots.
    #[must_use]
    pub fn seen(&self) -> Option<TextEdit> {
        let edit = self.edit()?;
        Some(if self.is_secret() {
            edit.dotted()
        } else {
            edit.clone()
        })
    }

    fn is_secret(&self) -> bool {
        self.said().is_some_and(|s| s.wanted == Wanted::Password)
    }

    /// The place in what was typed of the place `at` in what is seen of it.
    #[must_use]
    pub fn place_in(&self, at: usize) -> usize {
        match self.edit() {
            Some(edit) if self.is_secret() => edit.under_dots(at),
            _ => at,
        }
    }

    /// Say this, or nothing any more. What is there already stays as it is.
    pub fn set(&mut self, said: Option<Said>, page: Rect, shaper: &dyn TextShaper) -> Vec<Effect> {
        if self.said() == said.as_ref() {
            return Vec::new();
        }
        let out = self.blur();
        *self = Saying::default();
        let room = width(page) - 2 * PAD - 20;
        self.shown = said.map(|said| {
            let mut lines = Vec::new();
            for line in said.text.split('\n').map(clean) {
                if lines.len() > MOST_LINES {
                    break;
                }
                let room_left = MOST_LINES + 1 - lines.len();
                let wrapped = text::wrap(shaper, &line, TEXT_CHROME, room);
                if wrapped.is_empty() {
                    lines.push(String::new());
                }
                lines.extend(wrapped.into_iter().take(room_left));
            }
            while lines.last().is_some_and(|l| l.trim().is_empty()) {
                lines.pop();
            }
            if lines.len() > MOST_LINES {
                lines.truncate(MOST_LINES);
                if let Some(last) = lines.last_mut() {
                    *last = px_brand::ui::ELLIPSIS.to_string();
                }
            }
            let given = match &said.wanted {
                Wanted::Text(t) => clean(t).chars().take(MAX_CHARS).collect(),
                _ => String::new(),
            };
            let mut edit = TextEdit::new(&given);
            edit.select_all();
            Shown {
                lines,
                edit,
                since: Instant::now(),
                said,
            }
        });
        out
    }

    /// The parts that the keyboard goes to, in order.
    fn stops(&self) -> Vec<SayingPart> {
        let Some(s) = &self.shown else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if s.said.wanted.is_typed() {
            out.push(SayingPart::Field);
        }
        if s.said.wanted != Wanted::Nothing {
            out.push(SayingPart::No);
        }
        out.push(SayingPart::Yes);
        if s.said.again {
            out.push(SayingPart::Stop);
        }
        out
    }

    /// Give it the keyboard: its field, or else the answer that does nothing.
    pub fn take_focus(&mut self) -> Vec<Effect> {
        match self.stops().first() {
            Some(first) if self.focus.is_none() => self.go_to(*first),
            _ => Vec::new(),
        }
    }

    fn go_to(&mut self, part: SayingPart) -> Vec<Effect> {
        let had = self.focus.replace(part) == Some(SayingPart::Field);
        let has = part == SayingPart::Field;
        // An input method shows, and may remember, what is typed with it.
        if had == has || self.is_secret() {
            Vec::new()
        } else {
            vec![ime(has)]
        }
    }

    pub fn blur(&mut self) -> Vec<Effect> {
        if let Some(s) = &mut self.shown {
            s.edit.set_preedit(None);
        }
        if self.focus.take() == Some(SayingPart::Field) && !self.is_secret() {
            vec![ime(false)]
        } else {
            Vec::new()
        }
    }

    #[must_use]
    pub fn layout(&self, page: Rect) -> SayingLayout {
        let Some(shown) = &self.shown else {
            return SayingLayout::default();
        };
        let w = width(page);
        let left = page.x + (page.w - w) / 2;
        let top = page.y + MARGIN;
        let (x, room) = (left + PAD, (w - 2 * PAD).max(0));
        let head = Rect::new(x, top + 12, room, LINE);
        let site = Rect::new(x, head.bottom() + 2, room, 24);
        let mut y = site.bottom() + 6;
        let mut quote = Rect::default();
        let mut lines = Vec::new();
        if !shown.lines.is_empty() {
            let from = y;
            y += 8;
            // Whatever it says, the answers are inside the window.
            let under: i32 = [FIELD_H + 12, BUTTON_H, BUTTON_H + 10, PAD + MARGIN]
                .iter()
                .sum();
            let fits = usize::try_from((page.bottom() - y - 20 - under) / LINE).unwrap_or(0);
            let most = shown.lines.len().min(fits.max(1));
            for (i, line) in shown.lines.iter().take(most).enumerate() {
                let line = if i + 1 == most && most < shown.lines.len() {
                    px_brand::ui::ELLIPSIS
                } else {
                    line
                };
                lines.push((Rect::new(x + 10, y, room - 20, LINE), line.to_string()));
                y += LINE;
            }
            y += 8;
            quote = Rect::new(x, from, room, y - from);
            y += 12;
        }
        let stops = self.stops();
        let has = |p: SayingPart| stops.contains(&p);
        let mut field = Rect::default();
        if has(SayingPart::Field) {
            field = Rect::new(x, y, room, FIELD_H);
            y += FIELD_H + 12;
        }
        let half = (room - 10) / 2;
        let mut no = Rect::default();
        if has(SayingPart::No) {
            no = Rect::new(x, y, half, BUTTON_H);
        }
        let yes = Rect::new(x + room - half, y, half, BUTTON_H);
        y += BUTTON_H;
        let mut stop = Rect::default();
        if has(SayingPart::Stop) {
            stop = Rect::new(x, y + 10, room, BUTTON_H);
            y = stop.bottom();
        }
        SayingLayout {
            panel: Rect::new(left, top, w, y + PAD - top),
            head,
            site,
            quote,
            lines,
            field,
            no,
            yes,
            stop,
        }
    }

    #[must_use]
    pub fn hit(&self, p: Point, page: Rect) -> Option<SayingPart> {
        if !self.is_open() {
            return None;
        }
        let l = self.layout(page);
        [
            (l.field, SayingPart::Field),
            (l.no, SayingPart::No),
            (l.yes, SayingPart::Yes),
            (l.stop, SayingPart::Stop),
            (l.panel, SayingPart::Panel),
        ]
        .into_iter()
        .find_map(|(r, part)| r.contains(p).then_some(part))
    }

    pub fn set_hover(&mut self, part: Option<SayingPart>) {
        self.hover = part;
    }

    /// A press on a part. `at` is the byte of the answer that the pointer is nearest to.
    pub fn press(&mut self, part: SayingPart, at: usize, extend: bool) -> Vec<Effect> {
        match part {
            SayingPart::Panel => self.take_focus(),
            SayingPart::Field => {
                let had = self.focus == Some(SayingPart::Field);
                let out = self.go_to(SayingPart::Field);
                if let Some(s) = self.shown.as_mut().filter(|_| had) {
                    s.edit.place(at, extend);
                }
                out
            }
            SayingPart::No | SayingPart::Yes | SayingPart::Stop => self.answer(part),
        }
    }

    fn answer(&mut self, part: SayingPart) -> Vec<Effect> {
        let settled = |s: &mut Shown| s.since.elapsed() >= SETTLE;
        let Some(shown) = self.shown.take_if(settled) else {
            return Vec::new();
        };
        let mut out = self.blur();
        *self = Saying::default();
        let reply = match part {
            SayingPart::Yes => Reply::Yes(shown.edit.text().to_string()),
            SayingPart::Stop => Reply::Stop,
            _ => Reply::No,
        };
        out.push(Effect::App(AppRequest::Reply(reply)));
        out
    }

    pub fn insert(&mut self, s: &str) {
        if self.focus != Some(SayingPart::Field) {
            return;
        }
        if let Some(shown) = &mut self.shown {
            let edit = &mut shown.edit;
            let goes = edit.selected_text().map_or(0, |t| t.chars().count());
            let room = (MAX_CHARS + goes).saturating_sub(edit.text().chars().count());
            let s: String = clean(s).chars().take(room).collect();
            edit.set_preedit(None);
            if !s.is_empty() {
                edit.insert(&s);
            }
        }
    }

    pub fn set_preedit(&mut self, p: Option<Preedit>) {
        if let Some(s) = &mut self.shown {
            s.edit.set_preedit(p.map(|p| clean(&p.text)));
        }
    }

    /// A key while it has the keyboard.
    pub fn key(&mut self, ev: KeyEvent, primary: PrimaryModifier) -> Vec<Effect> {
        let on_field = self.focus == Some(SayingPart::Field);
        let secret = self.is_secret();
        let stops = self.stops();
        let at = stops.iter().position(|s| Some(*s) == self.focus);
        let step = |by: usize| {
            let next = at.map_or(0, |i| i + by) % stops.len().max(1);
            stops.get(next).copied()
        };
        let next = match ev.key {
            Key::Escape => return self.answer(SayingPart::No),
            Key::Enter if on_field => return self.answer(SayingPart::Yes),
            Key::Tab if ev.mods.shift => step(stops.len().saturating_sub(1)),
            Key::Tab => step(1),
            _ if on_field => {
                let Some(s) = &mut self.shown else {
                    return Vec::new();
                };
                let before = secret.then(|| s.edit.clone());
                return match s.edit.key(ev, primary) {
                    // A password is not to be had from here.
                    Did::Copy(_) | Did::Cut(_) if secret => {
                        s.edit = before.unwrap_or_default();
                        Vec::new()
                    }
                    Did::Nothing | Did::Moved | Did::Changed => Vec::new(),
                    Did::Copy(t) | Did::Cut(t) => {
                        vec![Effect::Platform(PlatformEffect::ClipboardWrite(t))]
                    }
                    Did::Paste => vec![Effect::Platform(PlatformEffect::ClipboardRead)],
                };
            }
            Key::Enter | Key::Char(' ') => {
                return self.focus.map(|p| self.answer(p)).unwrap_or_default();
            }
            Key::Left | Key::Up => step(stops.len().saturating_sub(1)),
            Key::Right | Key::Down => step(1),
            _ => None,
        };
        next.map(|n| self.go_to(n)).unwrap_or_default()
    }

    /// As if it had been there for long enough.
    #[cfg(test)]
    pub fn settle(&mut self) {
        if let Some(s) = &mut self.shown {
            s.since = s.since.checked_sub(SETTLE).unwrap_or(s.since);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::testing::Mono;

    const PAGE: Rect = Rect {
        x: 0,
        y: 92,
        w: 900,
        h: 500,
    };
    const PRIMARY: PrimaryModifier = PrimaryModifier::Ctrl;

    fn says(wanted: Wanted, again: bool, text: &str) -> Saying {
        let mut s = Saying::default();
        let said = Said {
            number: 1,
            site: "shop.example".into(),
            text: text.into(),
            wanted,
            again,
        };
        s.set(Some(said), PAGE, &Mono);
        s
    }

    fn reply(e: &[Effect]) -> Option<Reply> {
        e.iter().find_map(|e| match e {
            Effect::App(AppRequest::Reply(r)) => Some(r.clone()),
            _ => None,
        })
    }

    #[test]
    fn what_was_on_its_way_is_no_answer_and_enter_says_no_first() {
        let mut s = says(Wanted::Word, false, "Remove this?");
        s.take_focus();
        assert_eq!(reply(&s.key(KeyEvent::new(Key::Enter), PRIMARY)), None);
        assert!(s.is_open());
        s.settle();
        let said = reply(&s.key(KeyEvent::new(Key::Enter), PRIMARY));
        assert_eq!(said, Some(Reply::No));
        assert!(!s.is_open());

        let mut s = says(Wanted::Word, false, "Remove this?");
        let l = s.layout(PAGE);
        assert!(l.stop.is_empty() && l.field.is_empty());
        assert_eq!((l.no.w, l.no.y), (l.yes.w, l.yes.y));
        s.settle();
        let part = s.hit(l.yes.center(), PAGE).expect("a button");
        assert_eq!(
            reply(&s.press(part, 0, false)),
            Some(Reply::Yes(String::new()))
        );
    }

    #[test]
    fn an_answer_is_typed_over_what_is_there() {
        let mut s = says(Wanted::Text("one".into()), true, "How many?");
        assert_eq!(s.take_focus(), vec![ime(true)]);
        s.insert("t\nwo");
        assert_eq!(s.edit().map(TextEdit::text), Some("t wo"));
        s.settle();
        let out = s.key(KeyEvent::new(Key::Enter), PRIMARY);
        assert!(out.contains(&ime(false)));
        assert_eq!(reply(&out), Some(Reply::Yes("t wo".into())));
    }

    #[test]
    fn a_password_is_dots_that_can_be_pressed_on_and_not_copied() {
        let mut s = says(Wanted::Password, false, "");
        assert_eq!(s.take_focus(), vec![], "no input method sees it");
        s.insert("aé😀b");
        assert_eq!(s.seen().map(|e| e.text().chars().count()), Some(4));
        // A dot is three bytes whatever it stands for.
        assert_eq!([0, 3, 6, 9, 12].map(|i| s.place_in(i)), [0, 1, 3, 7, 8]);
        s.press(SayingPart::Field, 3, false);
        s.press(SayingPart::Field, 7, true);
        let dots = s.seen().and_then(|e| e.selection());
        assert_eq!(dots, Some((6, 9)));
        for k in ['c', 'x'] {
            let mut ev = KeyEvent::new(Key::Char(k));
            ev.mods.ctrl = true;
            assert_eq!(s.key(ev, PRIMARY), vec![]);
        }
        s.settle();
        let out = s.key(KeyEvent::new(Key::Enter), PRIMARY);
        assert_eq!(reply(&out), Some(Reply::Yes("aé😀b".into())));
    }

    #[test]
    fn a_page_that_goes_on_can_be_stopped() {
        let mut s = says(Wanted::Nothing, true, "Hello\n\nthere");
        let l = s.layout(PAGE);
        assert!(l.no.is_empty());
        assert_eq!(l.lines.len(), 3);
        for r in [l.head, l.site, l.quote, l.yes, l.stop] {
            assert!(l.panel.contains(r.center()));
        }
        s.take_focus();
        assert_eq!(s.focus(), Some(SayingPart::Yes));
        s.key(KeyEvent::new(Key::Tab), PRIMARY);
        s.settle();
        let said = reply(&s.key(KeyEvent::new(Key::Enter), PRIMARY));
        assert_eq!(said, Some(Reply::Stop));
    }

    #[test]
    fn a_page_cannot_fill_the_window_with_words() {
        let s = says(Wanted::Word, true, &"many words ".repeat(5000));
        let l = s.layout(PAGE);
        assert_eq!(l.lines.len(), MOST_LINES);
        assert_eq!(l.lines[MOST_LINES - 1].1, px_brand::ui::ELLIPSIS);
        let low = Rect { h: 300, ..PAGE };
        assert!(s.layout(low).panel.bottom() <= low.bottom());
        let s = says(Wanted::Word, true, &"\n".repeat(5000));
        assert!(s.layout(PAGE).quote.is_empty());
    }
}
