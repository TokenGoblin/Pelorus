//! The find bar: a small panel over the top right of the page.
//!
//! It holds what is looked for and shows how much of it there is. The looking is the
//! browser's: it is told of every change with [`AppRequest::Find`] and answers with
//! [`FindBar::set_found`].

use crate::edit::{Did, TextEdit};
use crate::geom::{Point, Rect};
use crate::input::{AppRequest, Effect, Key, KeyEvent, PlatformEffect, Preedit, PrimaryModifier};
use crate::text;

const W: i32 = 356;
const H: i32 = 46;
const MARGIN: i32 = 14;
const BUTTON: i32 = 28;
/// Room for "9999 of 9999".
const COUNT_W: i32 = 84;
/// Longest text looked for, in characters.
const MAX_CHARS: usize = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FindPart {
    Field,
    Previous,
    Next,
    Close,
    /// The panel around them.
    Panel,
}

/// How much was found, and which of it is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    /// Counted from 1; 0 with none.
    pub at: usize,
    pub of: usize,
    /// There is more than was counted.
    pub more: bool,
}

/// Where its parts are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FindLayout {
    pub panel: Rect,
    pub field: Rect,
    pub count: Rect,
    pub previous: Rect,
    pub next: Rect,
    pub close: Rect,
}

impl FindLayout {
    fn over(page: Rect) -> FindLayout {
        let w = W.min(page.w - 2 * MARGIN).max(0);
        let panel = Rect::new(page.right() - MARGIN - w, page.y + MARGIN, w, H);
        let button =
            |n: i32| Rect::new(panel.right() - 9 - n * BUTTON, panel.y + 9, BUTTON, BUTTON);
        let (close, next, previous) = (button(1), button(2), button(3));
        let count = Rect::new(previous.x - 6 - COUNT_W, panel.y, COUNT_W, H);
        let x = panel.x + 16;
        FindLayout {
            panel,
            field: Rect::new(x, panel.y, (count.x - 6 - x).max(0), H),
            count,
            previous,
            next,
            close,
        }
    }

    fn hit(&self, p: Point) -> Option<FindPart> {
        [
            (self.previous, FindPart::Previous),
            (self.next, FindPart::Next),
            (self.close, FindPart::Close),
            (self.field, FindPart::Field),
            (self.panel, FindPart::Panel),
        ]
        .into_iter()
        .find_map(|(r, part)| r.contains(p).then_some(part))
    }
}

#[derive(Clone, Debug, Default)]
pub struct FindBar {
    open: bool,
    focused: bool,
    edit: TextEdit,
    found: Option<Found>,
    hover: Option<FindPart>,
}

impl FindBar {
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.open
    }

    #[must_use]
    pub fn is_focused(&self) -> bool {
        self.focused
    }

    #[must_use]
    pub fn edit(&self) -> &TextEdit {
        &self.edit
    }

    #[must_use]
    pub fn found(&self) -> Option<Found> {
        self.found
    }

    #[must_use]
    pub fn hover(&self) -> Option<FindPart> {
        self.hover
    }

    #[must_use]
    pub fn layout(&self, page: Rect) -> FindLayout {
        FindLayout::over(page)
    }

    /// What the browser found of it; `None` while nothing is looked for.
    pub fn set_found(&mut self, found: Option<Found>) {
        self.found = found;
    }

    /// The part at a point, when it is there to be seen.
    #[must_use]
    pub fn hit(&self, p: Point, page: Rect) -> Option<FindPart> {
        self.open.then(|| self.layout(page).hit(p)).flatten()
    }

    /// Open it, with `text` to look for if there is any, and what is there selected.
    pub fn open(&mut self, text: Option<&str>) -> Vec<Effect> {
        let mut out = Vec::new();
        if let Some(t) = text.map(clean).filter(|t| !t.is_empty()) {
            self.edit = TextEdit::new(&t);
        }
        if !self.focused {
            out.push(Effect::Platform(PlatformEffect::SetImeAllowed(true)));
        }
        self.open = true;
        self.focused = true;
        self.edit.select_all();
        if !self.edit.text().is_empty() {
            out.push(self.look());
        }
        out
    }

    pub fn close(&mut self) -> Vec<Effect> {
        if !self.open {
            return Vec::new();
        }
        let mut out = self.blur();
        self.open = false;
        self.found = None;
        self.hover = None;
        out.push(Effect::App(AppRequest::FindClosed));
        out
    }

    /// The keyboard goes elsewhere; what was found stays marked.
    pub fn blur(&mut self) -> Vec<Effect> {
        if !std::mem::take(&mut self.focused) {
            return Vec::new();
        }
        self.edit.set_preedit(None);
        vec![Effect::Platform(PlatformEffect::SetImeAllowed(false))]
    }

    fn look(&self) -> Effect {
        Effect::App(AppRequest::Find(self.edit.text().to_string()))
    }

    pub fn insert(&mut self, s: &str) -> Vec<Effect> {
        let goes = self.edit.selected_text().map_or(0, |t| t.chars().count());
        let room = (MAX_CHARS + goes).saturating_sub(self.edit.text().chars().count());
        let s: String = clean(s).chars().take(room).collect();
        self.edit.set_preedit(None);
        if s.is_empty() {
            return Vec::new();
        }
        self.edit.insert(&s);
        vec![self.look()]
    }

    pub fn set_preedit(&mut self, p: Option<Preedit>) {
        self.edit.set_preedit(p.map(|p| clean(&p.text)));
    }

    pub fn key(&mut self, ev: KeyEvent, primary: PrimaryModifier) -> Vec<Effect> {
        match ev.key {
            Key::Enter => vec![Effect::App(AppRequest::FindStep {
                back: ev.mods.shift,
            })],
            Key::Escape => self.close(),
            Key::Tab => self.blur(),
            _ => match self.edit.key(ev, primary) {
                Did::Nothing | Did::Moved => Vec::new(),
                Did::Changed => vec![self.look()],
                Did::Copy(t) => vec![Effect::Platform(PlatformEffect::ClipboardWrite(t))],
                Did::Cut(t) => vec![
                    Effect::Platform(PlatformEffect::ClipboardWrite(t)),
                    self.look(),
                ],
                Did::Paste => vec![Effect::Platform(PlatformEffect::ClipboardRead)],
            },
        }
    }

    pub fn set_hover(&mut self, part: Option<FindPart>) {
        self.hover = part;
    }

    /// A press on a part. `at` is the byte of the text the pointer is nearest to.
    pub fn press(&mut self, part: FindPart, at: usize, extend: bool) -> Vec<Effect> {
        match part {
            FindPart::Previous => vec![Effect::App(AppRequest::FindStep { back: true })],
            FindPart::Next => vec![Effect::App(AppRequest::FindStep { back: false })],
            FindPart::Close => self.close(),
            FindPart::Field | FindPart::Panel if !self.focused => {
                self.focused = true;
                self.edit.select_all();
                vec![Effect::Platform(PlatformEffect::SetImeAllowed(true))]
            }
            FindPart::Field => {
                self.edit.place(at, extend);
                Vec::new()
            }
            FindPart::Panel => Vec::new(),
        }
    }

    /// The pointer moved on with the button down in the field.
    pub fn drag(&mut self, at: usize) {
        self.edit.place(at, true);
    }
}

/// One line of it, as it can be looked for.
fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if matches!(c, '\n' | '\t') { ' ' } else { c })
        .filter(|c| !text::is_unsafe_char(*c))
        .collect()
}
