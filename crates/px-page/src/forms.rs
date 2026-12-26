//! A page being filled in: what has the keyboard, the caret and the selection, the menu
//! that is open, and what every press and key does to the controls.
//!
//! The controls themselves are [`Forms`], which knows HTML's rules and nothing of
//! pointers or fonts. [`Filling`] adds the reader. It is told of presses and keys in the
//! coordinates of the page area ([`At`]) and answers with a [`Did`]: what is left for
//! [`crate::shell`], which owns the window, the clipboard and where the tab goes.
//!
//! In a page whose scripts run ([`Filling::asks`]) what a press or a key does to a button,
//! a box or a link is for the page to hear first: the answer is then a [`Did::Click`],
//! and [`Filling::act`] does it if the page lets it. What was changed is in
//! [`Filling::take_news`], for the page to be told.
//!
//! Typing changes no box, so it answers [`Did::Draw`]; what changes how the page is
//! styled (a tick, the focus) answers [`Did::Restyle`].

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use px_css::controls::Focus;
use px_dom::NodeId;
use px_dom::form::{Control, Forms, Kind, Row, Submission, TextKind, Traits};
use px_layout::control::{FieldText, is_hidden, masked, unmasked};
use px_layout::geom::{Au, px};
use px_layout::scroll::Positions;
use px_paint::control::{self, Look, ROW, ROW_PAD, Slot};
use px_paint::{DisplayList, Rect};
use px_ui::edit::{self, TextEdit};
use px_ui::input::{Key, KeyEvent, Modifiers, PrimaryModifier};

use crate::calendar::{self, Act, Calendar, Came};
use crate::page::{Laid, Link};

/// How long letters typed at a list go on being one word.
const TYPING_ON: Duration = Duration::from_millis(900);
/// How soon a second press is a double one.
const DOUBLE: Duration = Duration::from_millis(450);
/// The most rows of a menu shown at once.
const MOST_ROWS: usize = 14;

/// What is left for the shell to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Did {
    /// It was not for the page's controls.
    Nothing,
    /// It was, and nothing shows.
    Taken,
    /// Paint the page again.
    Draw,
    /// Lay it out again: its style depends on what changed.
    Restyle,
    /// Follow this link.
    Follow(Link),
    /// Send a form.
    Send(Submission),
    /// Have this clicked: the page may answer for it.
    Click(NodeId),
    /// Have files picked for this.
    Choose(NodeId),
    /// Send this form, if the page lets it go.
    Submit(NodeId),
    Copy(String),
    /// Ask for the clipboard, and hand it to [`Filling::insert`].
    Paste,
}

/// Something the reader did to a control, as its page is told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum News {
    /// What it holds is another thing.
    Input(NodeId),
    /// And that is what the reader means to leave it at.
    Change(NodeId),
}

/// Where things are: the page as laid out, how far it is scrolled, and how large the
/// page area is.
#[derive(Clone, Copy)]
pub struct At<'a> {
    pub laid: &'a Laid,
    pub scroll: &'a Positions,
    pub view: (i32, i32),
}

impl At<'_> {
    pub(crate) fn slot(&self, node: NodeId) -> Option<Slot> {
        self.laid.slot(node, self.scroll, self.view)
    }

    /// Whether a point is on text of the page itself.
    #[must_use]
    pub fn is_on_text(&self, point: (i32, i32)) -> bool {
        self.laid.is_on_text(point, self.scroll, self.view)
    }

    fn node(&self, point: (i32, i32)) -> Option<NodeId> {
        // What a style puts there (`::before`) is of the element that it puts it in.
        let node = self.laid.node_at(point, self.scroll, self.view)?;
        self.laid.live(node)
    }

    fn area(&self) -> Rect {
        Rect {
            x: Au(0),
            y: Au(0),
            width: px(self.view.0),
            height: px(self.view.1),
        }
    }
}

/// What the pressed button of the pointer holds on to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Held {
    /// Selecting text.
    Text(NodeId),
    Range(NodeId),
    /// A box, a button or a label: letting go on it is what counts.
    Press(NodeId),
    /// So it is for what folds a section.
    Fold(NodeId),
}

/// A menu that is open.
#[derive(Clone, Copy, Debug)]
struct Menu {
    node: NodeId,
    /// The option that Enter would take.
    at: Option<usize>,
    /// The first row shown.
    first: usize,
}

/// Something in a form that is not right yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub node: NodeId,
    pub text: String,
}

/// See the module documentation.
#[derive(Clone)]
pub struct Filling {
    forms: Forms,
    focus: Option<Focus>,
    /// Where Tab goes on from while nothing has the keyboard: what was pressed last, or the
    /// part of the page that was gone to (HTML, "sequential focus navigation starting point").
    from: Option<NodeId>,
    /// The text of the field that has the keyboard.
    edit: TextEdit,
    /// What is chosen in the others, in bytes: from its start to where the caret is.
    chosen: BTreeMap<NodeId, (usize, usize)>,
    /// How far the text or the rows of each control are scrolled.
    scrolls: BTreeMap<NodeId, (Au, Au)>,
    menu: Option<Menu>,
    calendar: Option<Calendar>,
    /// What keeps the form from being sent, said under the control it is about.
    note: Option<Problem>,
    held: Option<Held>,
    /// The last press: where, when, and how many in a row.
    last: Option<((i32, i32), Instant, u32)>,
    /// Letters typed at a list, and when the last was.
    typed: (String, Option<Instant>),
    /// The field that the reader is at work in, which suggestions may open under: a page
    /// may bring them only when it has seen what is typed.
    hinted: Option<NodeId>,
    /// The page has scripts, which hear of what the reader does before it is done.
    pub asks: bool,
    news: Vec<News>,
    /// A field that was typed in, or a range that was dragged, since the page was told
    /// what it holds for good.
    unsaid: Option<NodeId>,
    /// The reader did something with the pointer last, and not with the keyboard.
    by_pointer: bool,
}

impl Filling {
    /// A page nobody has touched, with these controls.
    #[must_use]
    pub fn new(forms: Forms) -> Filling {
        Filling {
            forms,
            focus: None,
            from: None,
            edit: TextEdit::default(),
            chosen: BTreeMap::new(),
            scrolls: BTreeMap::new(),
            menu: None,
            calendar: None,
            note: None,
            held: None,
            last: None,
            typed: (String::new(), None),
            hinted: None,
            asks: false,
            news: Vec::new(),
            unsaid: None,
            by_pointer: false,
        }
    }

    /// The document has changed: these are its controls now. What the reader and the page
    /// put in those that were there stays in them.
    pub fn renew(&mut self, mut forms: Forms) {
        forms.carry(&self.forms);
        self.forms = forms;
        self.chosen.retain(|n, _| self.forms.get(*n).is_some());
        let there = |n: NodeId| self.forms.get(n).is_some_and(|c| !c.disabled);
        if self.focus.is_some_and(|f| !self.forms.takes_focus(f.node)) {
            self.focus = None;
        }
        if self.menu.is_some_and(|m| !there(m.node)) {
            self.menu = None;
        }
        if self.calendar.is_some_and(|m| !there(m.node)) {
            self.calendar = None;
        }
        if self.note.as_ref().is_some_and(|n| !there(n.node)) {
            self.note = None;
        }
        if self.hinted.is_some() && (self.menu.is_none() || self.suggests()) {
            self.suggest();
        }
        self.show_marked();
    }

    #[must_use]
    pub fn forms(&self) -> &Forms {
        &self.forms
    }

    // -- for the page's scripts -----------------------------------------------------

    /// Give a control what a script says. Returns whether there is such a one.
    pub fn hold(&mut self, node: NodeId, change: impl FnOnce(&mut Forms)) -> bool {
        let Some(was) = self.forms.get(node).map(|c| c.value.clone()) else {
            return false;
        };
        change(&mut self.forms);
        if let Some(c) = self.forms.get_mut(node) {
            c.given = true;
            // The caret goes to the end of what is new.
            if c.value != was {
                self.chosen.insert(node, (c.value.len(), c.value.len()));
            }
        }
        let text = self.field().filter(|c| c.node == node);
        if let Some(c) = text.filter(|c| c.value != self.edit.text()) {
            self.edit = TextEdit::new(&c.value);
        }
        true
    }

    /// The selection in a field, in bytes: from its start to its end. One without the keyboard
    /// keeps it, and has it again with the keyboard.
    #[must_use]
    pub fn chosen_text(&self, node: NodeId) -> Option<(usize, usize)> {
        if self.field().is_some_and(|c| c.node == node) {
            let caret = self.edit.cursor();
            return Some(self.edit.selection().unwrap_or((caret, caret)));
        }
        let text = &self.forms.get(node)?.value;
        let (from, to) = self.chosen.get(&node).copied().unwrap_or_default();
        let near = |at: usize| {
            (0..=at.min(text.len()))
                .rev()
                .find(|i| text.is_char_boundary(*i))
        };
        Some((near(from).unwrap_or(0), near(to).unwrap_or(0)))
    }

    /// The field that is typed in, and what is chosen of what is in it: from where that began
    /// to where the caret is, in characters.
    #[must_use]
    pub(crate) fn typed_at(&self) -> Option<(NodeId, [u32; 2])> {
        let node = self.field()?.node;
        let caret = self.edit.cursor();
        let (from, to) = self.edit.selection().unwrap_or((caret, caret));
        let from = if from == caret { to } else { from };
        let count = |at: usize| {
            let before = self.edit.text().get(..at).unwrap_or("");
            u32::try_from(before.chars().count()).unwrap_or(u32::MAX)
        };
        Some((node, [count(from), count(caret)]))
    }

    /// Choose text in a field.
    pub fn choose_text(&mut self, node: NodeId, from: usize, to: usize) {
        if self.field().is_some_and(|c| c.node == node) {
            self.edit.choose(from, to);
        } else {
            self.chosen.insert(node, (from, to));
        }
    }

    /// Put a form back to how its markup has it.
    pub fn reset(&mut self, form: NodeId) {
        self.forms.reset(form);
        self.scrolls.clear();
        self.note = None;
        let now = self.field().map(|c| c.value.clone());
        if let Some(now) = now.filter(|n| *n != self.edit.text()) {
            self.edit = TextEdit::new(&now);
        }
    }

    /// Whether something can have the keyboard.
    #[must_use]
    pub fn takes_focus(&self, n: NodeId) -> bool {
        self.forms.takes_focus(n)
    }

    /// Give something the keyboard, or nothing. Returns whether that is another thing
    /// than before. Without `shown` it is shown where what had it was, and at first where the
    /// reader has not used the pointer (Selectors, "`:focus-visible`").
    pub fn give_focus(&mut self, node: Option<NodeId>, shown: Option<bool>) -> bool {
        let shown = shown.unwrap_or_else(|| self.focus.map_or(!self.by_pointer, |f| f.visible));
        let edit = self.focus_on(node, false);
        match self.focus.as_mut().filter(|f| edit && f.visible != shown) {
            Some(f) if self.forms.get(f.node).is_none_or(|c| !c.kind.is_text()) => {
                f.visible = shown;
            }
            _ => {}
        }
        edit
    }

    /// Show the reader what is wrong with a control.
    pub fn complain(&mut self, node: NodeId) {
        let Some((_, text)) = self.forms.flaws(node) else {
            return;
        };
        self.focus_on(Some(node), true);
        self.note = (!text.is_empty()).then_some(Problem { node, text });
    }

    #[must_use]
    pub fn focus(&self) -> Option<Focus> {
        self.focus
    }

    fn focused(&self) -> Option<&Control> {
        self.forms.get(self.focus?.node)
    }

    /// The field that has the keyboard, if that is one text can be typed in.
    #[must_use]
    pub fn field(&self) -> Option<&Control> {
        self.focused().filter(|c| c.kind.is_text())
    }

    /// Whether typed letters go somewhere.
    #[must_use]
    pub fn is_typing(&self) -> bool {
        self.field().is_some_and(Control::is_writable)
    }

    /// Whether nobody is to see what is typed.
    #[must_use]
    pub fn is_secret(&self) -> bool {
        let is = |c: &Control| c.kind == Kind::Text(TextKind::Password);
        self.field().is_some_and(is)
    }

    // -- focus --------------------------------------------------------------------

    /// What has the keyboard does not show it itself.
    pub fn focus_unseen(&mut self) -> Did {
        match self.focus.as_mut().filter(|f| f.visible) {
            Some(f) => {
                f.visible = false;
                Did::Restyle
            }
            None => Did::Nothing,
        }
    }

    /// The keyboard is in what is in the frame `node`. Returns whether that is news.
    pub fn is_in_frame(&mut self, node: NodeId) -> bool {
        self.focus.is_none_or(|f| f.node != node) && self.focus_on(Some(node), false)
    }

    /// Go in with Tab, at the beginning or the end.
    pub fn come_in(&mut self, back: bool, at: At<'_>) -> Did {
        self.from = None;
        self.focus_on(None, false);
        match self.tab(back, at) {
            Did::Taken => Did::Restyle,
            did => did,
        }
    }

    /// Give `node` the keyboard, or take it from whatever has it.
    fn focus_on(&mut self, node: Option<NodeId>, by_key: bool) -> bool {
        self.menu = None;
        self.hinted = None;
        self.calendar = None;
        self.typed.0.clear();
        if self.unsaid.is_some() && self.unsaid != node {
            self.settle_text();
        }
        let left = self.field().map(|c| c.node);
        let left = left.and_then(|n| Some((n, self.chosen_text(n)?)));
        let back = node.and_then(|n| self.chosen_text(n));
        let text = node
            .and_then(|n| self.forms.get(n))
            .filter(|c| c.kind.is_text());
        let focus = node.map(|node| Focus {
            node,
            visible: by_key || text.is_some(),
        });
        if focus == self.focus {
            return false;
        }
        if focus.map(|f| f.node) != self.focus.map(|f| f.node) {
            self.edit = TextEdit::new(text.map_or("", |c| &c.value));
            if by_key && !matches!(text.map(|c| c.kind), Some(Kind::Area { .. })) {
                self.edit.select_all();
            } else if by_key {
                self.edit.place(0, false);
            } else if let Some((from, to)) = back.filter(|_| text.is_some()) {
                self.edit.choose(from, to);
            }
            self.chosen.extend(left);
            self.note = None;
        }
        self.focus = focus;
        true
    }

    /// The control that asks to have the keyboard when the page opens.
    pub fn take_autofocus(&mut self, laid: &Laid) -> bool {
        let wants = self
            .forms
            .controls()
            .iter()
            .find(|c| c.autofocus && !c.disabled && laid.is_stop(c.node))
            .map(|c| c.node);
        self.focus.is_none() && wants.is_some() && self.focus_on(wants, true)
    }

    /// Go to the next place Tab stops at, or the one before; past the last, to none.
    pub fn tab(&mut self, back: bool, at: At<'_>) -> Did {
        let stops: Vec<NodeId> = self
            .forms
            .stops()
            .into_iter()
            .filter(|n| at.laid.is_stop(*n) && at.laid.is_within_modal(*n))
            .collect();
        let here = self
            .focus
            .and_then(|f| stops.iter().position(|n| *n == f.node));
        let next = match (here, back) {
            (Some(i), false) => i.checked_add(1),
            (Some(i), true) => i.checked_sub(1),
            (None, false) => Some(0),
            (None, true) => stops.len().checked_sub(1),
        };
        let mut next = next.and_then(|i| stops.get(i)).copied();
        // From something that a script gave the keyboard it goes on from there.
        if let (None, Some(f)) = (here, self.focus) {
            let (before, after) = self.forms.stops_around(f.node, &stops);
            next = if back { before } else { after };
        }
        if let (None, None, Some(from)) = (here, self.focus, self.from) {
            let [before, after] = Self::stops_beside(from, &stops, at.laid);
            next = if back { before } else { after };
        }
        self.from = None;
        // Out of a dialog that has to be answered there is only the way around in it.
        if at.laid.has_modal() {
            let end = if back { stops.last() } else { stops.first() };
            next = next.or(end.copied());
        }
        if self.focus_on(next, true) {
            Did::Restyle
        } else {
            Did::Taken
        }
    }

    // -- changes ------------------------------------------------------------------

    /// A part of the page has been gone to: it has the keyboard if it can, and Tab goes on from
    /// there in any case.
    /// Whether what has the keyboard is another than before.
    pub fn go_on_from(&mut self, node: NodeId) -> bool {
        let it = Some(node).filter(|n| self.takes_focus(*n));
        self.from = Some(node);
        self.give_focus(it, None)
    }

    /// The stops before and after a node in the document.
    fn stops_beside(node: NodeId, stops: &[NodeId], laid: &Laid) -> [Option<NodeId>; 2] {
        let arena = &laid.kept.arena;
        let (mut before, mut is_past) = (None, false);
        for n in arena.descendants(arena.document()) {
            is_past |= n == node;
            if !stops.contains(&n) {
                continue;
            }
            if is_past {
                return [before, Some(n)];
            }
            before = Some(n);
        }
        [before, None]
    }

    /// What was changed since this was last asked.
    pub fn take_news(&mut self) -> Vec<News> {
        std::mem::take(&mut self.news)
    }

    /// What was typed is what the reader means to leave.
    fn settle_text(&mut self) {
        self.news.extend(self.unsaid.take().map(News::Change));
    }

    /// Run `f`, which changes what is in `node`, and say what it takes to show it.
    fn change(&mut self, node: NodeId, at: At<'_>, f: impl FnOnce(&mut Forms)) -> Did {
        let before = self.traits(node);
        let grows = at.laid.fits_text(node);
        self.note = None;
        let held = |forms: &Forms| {
            let c = forms.get(node)?;
            let on: Vec<bool> = c.choices.iter().map(|o| o.selected).collect();
            Some((c.value.clone(), c.checked, on))
        };
        let was = self.asks.then(|| held(&self.forms));
        f(&mut self.forms);
        if was.is_some_and(|w| w != held(&self.forms)) {
            self.news.push(News::Input(node));
            let kind = self.forms.get(node).map(|c| c.kind);
            if kind.is_some_and(|k| k.is_text() || k == Kind::Range) {
                self.unsaid = Some(node);
            } else {
                self.news.push(News::Change(node));
            }
        }
        if grows || at.laid.reacts && before != self.traits(node) {
            Did::Restyle
        } else {
            Did::Draw
        }
    }

    fn traits(&self, node: NodeId) -> Option<Traits> {
        self.forms.traits(node)
    }

    /// Take the edited text over into the field, and keep the caret in sight.
    fn store(&mut self, at: At<'_>) -> Did {
        let Some(node) = self.field().map(|c| c.node) else {
            return Did::Nothing;
        };
        let text = self.edit.text().to_string();
        let did = self.change(node, at, |f| {
            if let Some(c) = f.get_mut(node) {
                c.value = text;
                c.touched = true;
            }
        });
        self.keep_caret(at);
        self.hinted = Some(node);
        self.suggest();
        did
    }

    /// The text of the field with the keyboard as it shows, laid out.
    fn laid_text(&self, slot: &Slot) -> Option<(FieldText, usize)> {
        let c = self.field()?;
        let (shown, caret) = self.edit.visible_text();
        let place = if is_hidden(c.kind) {
            masked(&shown, caret).1
        } else {
            caret
        };
        Some((slot.text(c, Some(&shown)), place))
    }

    /// Scroll the field so that its caret is in it.
    fn keep_caret(&mut self, at: At<'_>) {
        let Some(node) = self.field().map(|c| c.node) else {
            return;
        };
        let Some(slot) = at.slot(node) else { return };
        let Some((text, caret)) = self.laid_text(&slot) else {
            return;
        };
        let was = self.scrolls.get(&node).copied().unwrap_or_default();
        self.scrolls
            .insert(node, slot.scrolled(&text, Some(caret), was));
    }

    /// Where the caret is, for an input method to put its window at.
    #[must_use]
    pub fn caret_rect(&self, at: At<'_>) -> Option<Rect> {
        let node = self.field()?.node;
        let slot = at.slot(node)?;
        let (text, caret) = self.laid_text(&slot)?;
        let (x, y) = slot.origin(&text);
        let (left, line) = text.caret(caret);
        let scroll = self.scrolls.get(&node).copied().unwrap_or_default();
        Some(Rect {
            x: x + left - scroll.0,
            y: y + text.line_height * i32::try_from(line).unwrap_or(0) - scroll.1,
            width: px(1),
            height: text.line_height,
        })
    }

    /// Text typed, pasted or composed.
    pub fn insert(&mut self, text: &str, at: At<'_>) -> Did {
        // A calendar is there to help: who types goes on typing.
        self.type_past_calendar();
        if (self.menu.is_some() && !self.suggests())
            || self.focused().is_some_and(|c| !c.kind.is_text())
        {
            return self.type_ahead(text, at);
        }
        let Some(c) = self.field().filter(|c| c.is_writable()) else {
            return if self.field().is_some() {
                Did::Taken
            } else {
                Did::Nothing
            };
        };
        let many = matches!(c.kind, Kind::Area { .. });
        let number = c.kind == Kind::Text(TextKind::Number);
        let colour = c.kind == Kind::Text(TextKind::Color);
        let clean: String = text
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .chars()
            .filter(|c| match c {
                '\n' | '\t' => many,
                c if colour => c.is_ascii_hexdigit(),
                c if number => c.is_ascii_digit() || matches!(c, '-' | '+' | '.' | 'e' | 'E'),
                c => !c.is_control(),
            })
            .collect();
        // What is chosen goes, so it makes room.
        let long = |s: &str| s.encode_utf16().count();
        let goes = self.edit.selected_text().map_or(0, long);
        let has = long(self.edit.text()) - goes;
        let most = if colour {
            Some("#rrggbb".len())
        } else {
            c.max_length
        };
        let room = most.unwrap_or(px_dom::form::MAX_TEXT);
        let mut room = room.saturating_sub(has);
        let fits: String = clean
            .chars()
            .take_while(|c| match room.checked_sub(c.len_utf16()) {
                Some(left) => {
                    room = left;
                    true
                }
                None => false,
            })
            .collect();
        self.edit.set_preedit(None);
        if fits.is_empty() {
            return Did::Draw;
        }
        let chosen = self.edit.selected_text().unwrap_or_default();
        let whole = colour && (chosen.starts_with('#') || self.edit.text().is_empty());
        let first = if whole { "#" } else { "" };
        let fits = if colour {
            fits.to_ascii_lowercase()
        } else {
            fits
        };
        self.edit.insert(&format!("{first}{fits}"));
        self.store(at)
    }

    /// What an input method is composing.
    pub fn compose(&mut self, text: Option<String>, at: At<'_>) -> Did {
        if !self.is_typing() {
            return Did::Nothing;
        }
        self.edit.set_preedit(text);
        self.keep_caret(at);
        Did::Draw
    }

    /// Letters typed at a list go to the option that starts with them.
    fn type_ahead(&mut self, text: &str, at: At<'_>) -> Did {
        let Some(c) = self
            .focused()
            .filter(|c| matches!(c.kind, Kind::Menu | Kind::List { .. }))
        else {
            return Did::Nothing;
        };
        let (node, chosen) = (c.node, c.chosen());
        let now = Instant::now();
        if self.typed.1.is_none_or(|t| now - t > TYPING_ON) {
            self.typed.0.clear();
        }
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        // A space alone opens the menu; one after letters is part of the word.
        if text.is_empty() || (self.typed.0.is_empty() && text.trim().is_empty()) {
            return Did::Taken;
        }
        self.typed.0.push_str(&text);
        self.typed.1 = Some(now);
        let from = self.menu.map_or(chosen, |m| m.at);
        let to = self
            .forms
            .get(node)
            .and_then(|c| c.choice_like(from, &self.typed.0));
        self.go_to_choice(node, to, at)
    }

    /// Move to option `to`: the mark in an open menu, and the choice itself otherwise.
    fn go_to_choice(&mut self, node: NodeId, to: Option<usize>, at: At<'_>) -> Did {
        let Some(to) = to else { return Did::Taken };
        if let Some(m) = &mut self.menu {
            m.at = Some(to);
            self.show_marked();
            return Did::Draw;
        }
        let did = self.change(node, at, |f| {
            f.choose(node, to, false);
        });
        self.show_row(node, to, at);
        did
    }

    /// Take option `i` of a `<select>`: that one, or that one as well where it takes several.
    pub fn pick(&mut self, node: NodeId, i: usize, at: At<'_>) -> Did {
        if self.menu.is_some_and(|m| m.node == node) {
            self.menu = None;
        }
        self.change(node, at, |f| {
            f.choose(node, i, true);
        })
    }

    /// The `<select>` whose options are shown.
    pub fn opened(&self) -> Option<NodeId> {
        self.menu.filter(|_| !self.suggests()).map(|m| m.node)
    }

    // -- menus and lists ------------------------------------------------------------

    pub(crate) fn open_menu(&mut self, node: NodeId) -> Did {
        if self.open_calendar(node) {
            return Did::Draw;
        }
        let is_menu = |c: &&Control| !c.disabled && c.kind == Kind::Menu;
        let Some(c) = self.forms.get(node).filter(is_menu) else {
            return Did::Taken;
        };
        self.note = None;
        self.menu = Some(Menu {
            node,
            at: c.chosen(),
            first: 0,
        });
        self.show_marked();
        Did::Draw
    }

    /// Whether the open menu is one of suggestions for the field that has the keyboard,
    /// which goes on being typed in.
    fn suggests(&self) -> bool {
        let field = self.menu.and_then(|m| self.forms.get(m.node));
        field.is_some_and(|c| c.kind.is_text())
    }

    /// Show what the page suggests for what is typed in the field that has the keyboard, if
    /// it suggests anything (`<datalist>`). None is marked: Enter means what is typed.
    fn suggest(&mut self) -> bool {
        self.menu = self
            .field()
            .filter(|c| c.is_writable() && self.hinted == Some(c.node) && !c.rows().is_empty())
            .map(|c| Menu {
                node: c.node,
                at: None,
                first: 0,
            });
        self.menu.is_some()
    }

    /// Put `text` into a field in place of what is in it.
    fn put(&mut self, node: NodeId, text: &str, at: At<'_>) -> Did {
        let did = self.change(node, at, |f| {
            if let Some(c) = f.get_mut(node) {
                c.set_text(text);
            }
        });
        if self.focused().is_some_and(|c| c.node == node) {
            self.edit = TextEdit::new(text);
        }
        did
    }

    // -- the calendar ---------------------------------------------------------------

    /// Open the calendar of a field for a date.
    fn open_calendar(&mut self, node: NodeId) -> bool {
        self.calendar = self.forms.get(node).and_then(Calendar::open);
        if let Some(cal) = self.calendar {
            self.note = None;
            self.menu = None;
            if cal.is_palette() && self.focused().is_some_and(|c| c.node == node) {
                // Six digits typed take the place of those that are there.
                let end = self.edit.text().len();
                self.edit.place(end.min(1), false);
                self.edit.place(end, true);
            }
        }
        self.calendar.is_some()
    }

    /// The reader types something in the field that it hangs from. Colours stay, and show it.
    fn type_past_calendar(&mut self) {
        self.calendar = self.calendar.filter(Calendar::is_palette);
        if let Some(cal) = &mut self.calendar {
            cal.unmark();
        }
    }

    fn calendar_rect(&self, at: At<'_>) -> Option<Rect> {
        let cal = self.calendar?;
        let (c, slot) = (self.forms.get(cal.node)?, at.slot(cal.node)?);
        Some(cal.rect(c, slot.frame, at.area(), slot.style.zoom))
    }

    /// What pressing the open calendar at a point does; `None` outside it.
    fn calendar_at(&self, point: (i32, i32), at: At<'_>) -> Option<Option<Act>> {
        let rect = self.calendar_rect(at).filter(|r| inside(*r, point))?;
        let cal = self.calendar?;
        let (c, slot) = (self.forms.get(cal.node)?, at.slot(cal.node)?);
        let parts = cal.parts(c, rect, slot.style.zoom);
        Some(calendar::part_at(&parts, (px(point.0), px(point.1))))
    }

    /// Do to the calendar what `f` does, and to its field what comes of it.
    fn with_calendar(
        &mut self,
        at: At<'_>,
        f: impl FnOnce(&mut Calendar, &Control) -> Option<Came>,
    ) -> Option<Did> {
        let cal = self.calendar.as_mut()?;
        let node = cal.node;
        match f(cal, self.forms.get(node)?)? {
            Came::Nothing => Some(Did::Taken),
            Came::Shows => Some(Did::Draw),
            Came::Value(text) => {
                self.calendar = None;
                let did = self.put(node, &text, at);
                if self.focused().is_some_and(|c| c.node == node) {
                    // The time beside the day is ready to be typed over.
                    if let Some(t) = text.find('T') {
                        self.edit.place(t + 1, false);
                        self.edit.place(text.len(), true);
                    }
                    self.keep_caret(at);
                }
                self.settle_text();
                Some(did)
            }
        }
    }

    /// The row of option `i`.
    fn row_of(c: &Control, i: usize) -> usize {
        c.rows()
            .iter()
            .position(|r| matches!(r, Row::Choice(n, _) if *n == i))
            .unwrap_or(0)
    }

    /// How many rows of a menu show.
    fn shown_rows(c: &Control) -> usize {
        c.rows().len().clamp(1, MOST_ROWS)
    }

    /// Scroll the open menu so that its marked option shows.
    fn show_marked(&mut self) {
        let Some(m) = &mut self.menu else { return };
        let Some(c) = self.forms.get(m.node) else {
            return;
        };
        let shown = Self::shown_rows(c);
        if let Some(at) = m.at {
            let row = Self::row_of(c, at);
            m.first = m.first.max((row + 1).saturating_sub(shown)).min(row);
        }
        m.first = m.first.min(c.rows().len().saturating_sub(shown));
    }

    /// Where the open menu is: under its control, or over it when there is more room.
    fn menu_rect(&self, at: At<'_>) -> Option<(Rect, usize)> {
        let m = self.menu?;
        let c = self.forms.get(m.node)?;
        let slot = at.slot(m.node)?;
        let (frame, k) = (slot.frame, |n| slot.style.zoom.px(n));
        let view = at.area();
        let gap = k(3);
        let below = view.height - frame.y - frame.height - gap - gap;
        let above = frame.y - gap - gap;
        let wants = k(ROW) * i32::try_from(Self::shown_rows(c)).unwrap_or(1) + k(ROW_PAD) * 2;
        let up = wants > below && above > below;
        let room = if up { above } else { below }.max(k(ROW) + k(ROW_PAD) * 2);
        let rows =
            ((wants.min(room) - k(ROW_PAD) * 2).to_nearest_px() / k(ROW).to_nearest_px()).max(1);
        let height = k(ROW) * rows + k(ROW_PAD) * 2;
        // As wide as the control and a little for what our rows have around them.
        let width = (frame.width + k(24)).min(view.width - k(8)).max(k(60));
        let x = (frame.x - k(6)).min(view.width - k(4) - width).max(k(4));
        let y = if up {
            frame.y - gap - height
        } else {
            frame.y + frame.height + gap
        };
        Some((
            Rect {
                x,
                y,
                width,
                height,
            },
            usize::try_from(rows).unwrap_or(1),
        ))
    }

    /// The option of the open menu at a point: `None` outside it.
    fn menu_choice_at(&self, point: (i32, i32), at: At<'_>) -> Option<Option<usize>> {
        let (rect, rows) = self.menu_rect(at)?;
        if !inside(rect, point) {
            return None;
        }
        let m = self.menu?;
        let c = self.forms.get(m.node)?;
        let zoom = at.slot(m.node)?.style.zoom;
        let down = (px(point.1) - rect.y - zoom.px(ROW_PAD)).to_nearest_px();
        let row = usize::try_from(down.div_euclid(zoom.px(ROW).to_nearest_px())).ok();
        let row = row.filter(|r| *r < rows).map(|r| r + m.first);
        Some(row.and_then(|r| match c.rows().get(r) {
            Some(Row::Choice(i, o)) if !o.disabled => Some(*i),
            _ => None,
        }))
    }

    fn take_marked(&mut self, at: At<'_>) -> Did {
        let Some(m) = self.menu.take() else {
            return Did::Nothing;
        };
        self.hinted = None;
        if let Some(c) = self.forms.get(m.node).filter(|c| c.kind.is_text()) {
            let Some(hint) = m.at.and_then(|i| c.hints.get(i)) else {
                return Did::Draw;
            };
            let text = hint.value.clone();
            let did = self.put(m.node, &text, at);
            self.keep_caret(at);
            self.settle_text();
            return did;
        }
        match m.at {
            Some(i) => self.change(m.node, at, |f| {
                f.choose(m.node, i, false);
            }),
            None => Did::Draw,
        }
    }

    /// Scroll a list box so that option `i` shows.
    fn show_row(&mut self, node: NodeId, i: usize, at: At<'_>) {
        let (Some(c), Some(slot)) = (self.forms.get(node), at.slot(node)) else {
            return;
        };
        if !matches!(c.kind, Kind::List { .. }) {
            return;
        }
        let height = slot.row_height();
        let top = height * i32::try_from(Self::row_of(c, i)).unwrap_or(0);
        let now = self.scrolls.entry(node).or_default();
        now.1 = now.1.max(top + height - slot.content.height).min(top);
    }

    /// The option of a list box at a point.
    fn list_choice_at(&self, node: NodeId, point: (i32, i32), at: At<'_>) -> Option<usize> {
        let (c, slot) = (self.forms.get(node)?, at.slot(node)?);
        let scroll = self.scrolls.get(&node).copied().unwrap_or_default().1;
        let down = px(point.1) - slot.content.y + scroll;
        let row = usize::try_from(down.to_nearest_px() / slot.row_height().to_nearest_px().max(1));
        match c.rows().get(row.ok()?) {
            Some(Row::Choice(i, _)) => Some(*i),
            _ => None,
        }
    }

    // -- the pointer ----------------------------------------------------------------

    /// The control that a point is on, or whose label it is on.
    #[must_use]
    pub fn control_at(&self, point: (i32, i32), at: At<'_>) -> Option<NodeId> {
        self.forms.touched_by(at.node(point)?)
    }

    /// Whether the pointer at `point` is over text that can be selected in a field.
    #[must_use]
    pub fn is_over_text(&self, point: (i32, i32), at: At<'_>) -> bool {
        (self.menu.is_none() || self.suggests())
            && !self.covers(point, at)
            && at
                .node(point)
                .and_then(|n| self.forms.control_of(n))
                .and_then(|n| self.forms.get(n))
                .is_some_and(|c| c.kind.is_text() && !c.disabled)
    }

    /// Whether an open menu is under the pointer, which nothing below it gets then.
    #[must_use]
    pub fn covers(&self, point: (i32, i32), at: At<'_>) -> bool {
        self.menu_rect(at).is_some_and(|(r, _)| inside(r, point))
            || self.calendar_rect(at).is_some_and(|r| inside(r, point))
    }

    /// Whether a press at `point` is for the open menu alone. One beside a menu of options
    /// closes it and does no more; a calendar and suggestions are only there to help.
    #[must_use]
    pub fn keeps_press(&self, point: (i32, i32), at: At<'_>) -> bool {
        self.covers(point, at) || (self.menu.is_some() && !self.suggests())
    }

    /// The byte of the text of the focused field at a point.
    fn byte_at(&self, slot: &Slot, point: (i32, i32)) -> usize {
        let Some(c) = self.field() else { return 0 };
        let text = slot.text(c, None);
        let (x, y) = slot.origin(&text);
        let scroll = self.scrolls.get(&c.node).copied().unwrap_or_default();
        let at = text.byte_at(px(point.0) - x + scroll.0, px(point.1) - y + scroll.1);
        if is_hidden(c.kind) {
            unmasked(&c.value, at)
        } else {
            at
        }
    }

    /// The primary button went down.
    pub fn press(&mut self, point: (i32, i32), mods: Modifiers, at: At<'_>) -> Did {
        self.held = None;
        if self.menu.is_some() {
            return match self.menu_choice_at(point, at) {
                Some(Some(i)) => {
                    if let Some(m) = &mut self.menu {
                        m.at = Some(i);
                    }
                    self.take_marked(at)
                }
                // Between options.
                Some(None) => Did::Taken,
                // Suggestions are there to help: a press beside them does what it would.
                None if self.suggests() => {
                    let had = self.menu.take().map(|m| m.node);
                    let again = self.last.take().is_some_and(|(p, ..)| p == point);
                    let did = self.press_on(point, mods, at);
                    if again || self.menu.is_some_and(|m| had == Some(m.node)) {
                        self.menu = None;
                    }
                    match did {
                        Did::Nothing | Did::Taken => Did::Draw,
                        did => did,
                    }
                }
                None => {
                    self.menu = None;
                    Did::Draw
                }
            };
        }
        let had = self.calendar;
        if had.is_some() {
            // The next press is no second one of the last on the field.
            self.last = None;
            if let Some(act) = self.calendar_at(point, at) {
                let did = act.and_then(|a| self.with_calendar(at, |cal, c| Some(cal.act(c, a))));
                return did.unwrap_or(Did::Taken);
            }
            // A press beside it closes it and does what it would have done.
            self.calendar = None;
        }
        let did = self.press_on(point, mods, at);
        // One on its own field stops there: it doesn't open it once more.
        match (had, did) {
            (Some(cal), Did::Draw) if self.calendar.is_some_and(|c| c.node == cal.node) => {
                self.calendar = None;
                Did::Draw
            }
            (Some(_), Did::Nothing | Did::Taken) => Did::Draw,
            (_, did) => did,
        }
    }

    fn press_on(&mut self, point: (i32, i32), mods: Modifiers, at: At<'_>) -> Did {
        self.by_pointer = true;
        let now = Instant::now();
        let near = |a: (i32, i32)| (a.0 - point.0).abs() <= 3 && (a.1 - point.1).abs() <= 3;
        let times = match self.last {
            Some((p, t, n)) if near(p) && now - t <= DOUBLE => n + 1,
            _ => 1,
        };
        self.last = Some((point, now, times));

        let node = at.node(point);
        let on = node.and_then(|n| self.forms.control_of(n));
        let Some(c) = on.and_then(|n| self.forms.get(n)) else {
            // A label's control is pressed with it, when it is let go.
            let label = node
                .filter(|n| at.laid.link(*n).is_none())
                .and_then(|n| self.forms.touched_by(n));
            if let Some(to) = label {
                self.held = Some(Held::Press(to));
                return Did::Taken;
            }
            if let Some(summary) = self.summary_at(point, at) {
                self.note = None;
                self.held = Some(Held::Fold(summary));
                return if self.focus_on(Some(summary), false) {
                    Did::Restyle
                } else {
                    Did::Taken
                };
            }
            let had = self.note.take().is_some();
            self.from = node;
            // What is pressed has the keyboard, or whatever around it can. A press on nothing
            // in particular takes it back to the page.
            let near = match node {
                Some(n) => self.forms.focus_near(n),
                None => self.forms.focus_beside_all(),
            };
            let moved = self.focus_on(near, false);
            return match (moved, had) {
                (true, _) => Did::Restyle,
                (false, true) => Did::Draw,
                (false, false) => Did::Nothing,
            };
        };
        if c.disabled {
            return Did::Taken;
        }
        let (node, kind) = (c.node, c.kind);
        let noted = self.note.take().is_some();
        let moved = self.focus_on(Some(node), false);
        let did = match kind {
            Kind::Text(_) | Kind::Area { .. } => {
                if let Some(slot) = at.slot(node) {
                    let byte = self.byte_at(&slot, point);
                    match times {
                        1 => self.edit.place(byte, mods.shift && !moved),
                        2 => self.edit.select_word(byte),
                        _ => self.select_line(&slot, byte),
                    }
                    if times == 1 {
                        self.held = Some(Held::Text(node));
                    }
                    self.keep_caret(at);
                }
                if times == 1 && !mods.shift {
                    self.open_calendar(node);
                    self.hinted = Some(node);
                    self.suggest();
                }
                Did::Draw
            }
            Kind::Menu => self.open_menu(node),
            Kind::List { .. } => match self.list_choice_at(node, point, at) {
                Some(i) => self.change(node, at, |f| {
                    f.choose(node, i, mods.ctrl);
                }),
                None => Did::Taken,
            },
            Kind::Range => {
                self.held = Some(Held::Range(node));
                self.slide(node, point, at)
            }
            _ => {
                self.held = Some(Held::Press(node));
                Did::Taken
            }
        };
        match did {
            _ if moved => Did::Restyle,
            Did::Taken if noted => Did::Draw,
            did => did,
        }
    }

    fn slide(&mut self, node: NodeId, point: (i32, i32), at: At<'_>) -> Did {
        let Some(slot) = at.slot(node) else {
            return Did::Taken;
        };
        let to = control::range_at(&slot, px(point.0));
        self.change(node, at, |f| {
            if let Some(c) = f.get_mut(node) {
                c.slide_to(to);
            }
        })
    }

    /// Have a range be at a value.
    pub fn slide_to(&mut self, node: NodeId, value: f64, at: At<'_>) -> Did {
        if self.forms.get(node).is_none_or(|c| c.kind != Kind::Range) {
            return Did::Nothing;
        }
        let did = self.change(node, at, |f| {
            if let Some(c) = f.get_mut(node) {
                c.slide_to_value(value);
            }
        });
        // Nobody holds it, so that is all there is to it.
        self.settle_text();
        did
    }

    /// Select the line on the screen that byte `at` is on.
    fn select_line(&mut self, slot: &Slot, at: usize) {
        let Some(c) = self.field() else { return };
        if !matches!(c.kind, Kind::Area { .. }) {
            self.edit.select_all();
            return;
        }
        let text = slot.text(c, None);
        if let Some(l) = text.lines.get(text.line_of(at)) {
            self.edit.place(l.start, false);
            self.edit.place(l.end, true);
        }
    }

    /// The pointer moved.
    pub fn drag(&mut self, point: (i32, i32), at: At<'_>) -> Did {
        if self.held.is_none()
            && let Some(act) = self.calendar_at(point, at)
        {
            let moves = |act| self.calendar.as_mut().is_some_and(|cal| cal.point(act));
            return if act.is_some_and(moves) {
                Did::Draw
            } else {
                Did::Taken
            };
        }
        if self.menu.is_some() {
            let to = self.menu_choice_at(point, at).flatten();
            return match &mut self.menu {
                Some(m) if to.is_some() && m.at != to => {
                    m.at = to;
                    Did::Draw
                }
                _ => Did::Taken,
            };
        }
        match self.held {
            Some(Held::Text(node)) => {
                let Some(slot) = at.slot(node) else {
                    return Did::Taken;
                };
                let byte = self.byte_at(&slot, point);
                self.edit.place(byte, true);
                self.keep_caret(at);
                Did::Draw
            }
            Some(Held::Range(node)) => self.slide(node, point, at),
            Some(Held::Press(_) | Held::Fold(_)) | None => Did::Nothing,
        }
    }

    /// The primary button was let go.
    pub fn release(&mut self, point: (i32, i32), at: At<'_>) -> Did {
        match self.held.take() {
            Some(Held::Range(_)) => {
                self.settle_text();
                Did::Taken
            }
            // The page hears of the click, and then it is done.
            Some(Held::Press(_) | Held::Fold(_)) if self.asks => Did::Nothing,
            Some(Held::Press(node)) if self.control_at(point, at) == Some(node) => {
                let direct = at.node(point).and_then(|n| self.forms.control_of(n)) == Some(node);
                let pressed = at.slot(node).map_or((0, 0), |s| {
                    (
                        point.0 - s.content.x.to_nearest_px(),
                        point.1 - s.content.y.to_nearest_px(),
                    )
                });
                self.activate(node, pressed, direct, at)
            }
            Some(Held::Fold(summary)) if self.summary_at(point, at) == Some(summary) => {
                self.fold(summary)
            }
            Some(_) => Did::Taken,
            None => Did::Nothing,
        }
    }

    /// The summary of a `<details>` that a click at `point` is for: not one on a link in it.
    #[must_use]
    pub fn summary_at(&self, point: (i32, i32), at: At<'_>) -> Option<NodeId> {
        // One that the page does not have has been put into what is laid out.
        let own = at.laid.node_at(point, at.scroll, at.view)?;
        let node = at.node(point).filter(|n| at.laid.link(*n).is_none())?;
        let folds = &self.forms.folds;
        folds.summary_at(own).or_else(|| folds.summary_at(node))
    }

    fn fold(&mut self, summary: NodeId) -> Did {
        if self.forms.folds.toggle(summary) {
            Did::Restyle
        } else {
            Did::Taken
        }
    }

    /// Open the sections that hide what an address names. Whether any was closed.
    pub fn reveal(&mut self, name: &str) -> bool {
        self.forms.folds.reveal(name)
    }

    /// Of a control with text or options in it, how much more there is of them than it has
    /// room for, across and down, and how far they are scrolled.
    #[must_use]
    pub fn beyond(&self, node: NodeId, at: At<'_>) -> Option<[(Au, Au); 2]> {
        let c = self.forms.get(node)?;
        if !(c.kind.is_text() || matches!(c.kind, Kind::List { .. })) {
            return None;
        }
        let slot = at.slot(node)?;
        let end = (Au::from_px(1 << 20), Au::from_px(1 << 20));
        let most = if c.kind.is_text() {
            let text = slot.text(c, None);
            let (x, y) = slot.scrolled(&text, None, end);
            // The caret has room of its own at the end.
            ((x - px(1)).max(Au(0)), y)
        } else {
            let rows = i32::try_from(c.rows().len()).unwrap_or(i32::MAX);
            let whole = slot.row_height() * rows;
            (Au(0), (whole - slot.content.height).max(Au(0)))
        };
        Some([most, self.scrolls.get(&node).copied().unwrap_or_default()])
    }

    /// Scroll what is in such a control. Returns whether it is one.
    pub fn scroll_inside(&mut self, node: NodeId, to: (Au, Au), at: At<'_>) -> bool {
        let Some([most, _]) = self.beyond(node, at) else {
            return false;
        };
        let to = (to.0.min(most.0).max(Au(0)), to.1.min(most.1).max(Au(0)));
        self.scrolls.insert(node, to);
        true
    }

    /// The wheel over a list or a page of text that scrolls. `None` when there is
    /// nothing of it left to scroll that way.
    pub fn wheel(&mut self, point: (i32, i32), by: i32, at: At<'_>) -> Option<Did> {
        if self.calendar.is_some() {
            if self.calendar_at(point, at).is_none() {
                // The page goes from under it.
                self.calendar = None;
                return None;
            }
            if let Some(cal) = &mut self.calendar {
                cal.turn(i64::from(by.signum()));
            }
            return Some(Did::Draw);
        }
        if self.suggests() && !self.covers(point, at) {
            self.menu = None;
            return None;
        }
        if let Some(m) = &mut self.menu {
            let c = self.forms.get(m.node)?;
            let most = c.rows().len().saturating_sub(Self::shown_rows(c));
            let row = at.slot(m.node)?.style.zoom.px(ROW).to_nearest_px();
            let rows = usize::try_from((by.abs() + row - 1) / row).unwrap_or(1);
            m.first = if by > 0 {
                (m.first + rows).min(most)
            } else {
                m.first.saturating_sub(rows)
            };
            return Some(Did::Draw);
        }
        let node = self.forms.control_of(at.node(point)?)?;
        let (c, slot) = (self.forms.get(node)?, at.slot(node)?);
        let whole = match c.kind {
            Kind::Area { .. } => slot.text(c, None).height(),
            Kind::List { .. } => {
                slot.row_height() * i32::try_from(c.rows().len()).unwrap_or(i32::MAX)
            }
            _ => return None,
        };
        let most = (whole - slot.content.height).max(Au(0));
        let now = self.scrolls.entry(node).or_default();
        let to = (now.1 + px(by)).min(most).max(Au(0));
        if to == now.1 {
            return None;
        }
        now.1 = to;
        Some(Did::Draw)
    }

    // -- the keyboard ---------------------------------------------------------------

    /// Do what a click on a control or a summary does, now that the page has had its say.
    pub fn act(&mut self, node: NodeId, at: At<'_>) -> Did {
        let asks = std::mem::replace(&mut self.asks, false);
        let did = if self.forms.folds.is_summary(node) {
            self.fold(node)
        } else {
            self.activate(node, (0, 0), true, at)
        };
        self.asks = asks;
        did
    }

    /// Give the keyboard to what a label is of, as a press on the label does.
    pub fn focus_labelled(&mut self, node: NodeId) -> Did {
        let text = self.forms.get(node).is_some_and(|c| c.kind.is_text());
        if self.focus_on(Some(node), text) {
            Did::Restyle
        } else {
            Did::Taken
        }
    }

    /// What pressing the control `node` does.
    fn activate(&mut self, node: NodeId, at_px: (i32, i32), direct: bool, at: At<'_>) -> Did {
        let Some(c) = self.forms.get(node).filter(|c| !c.disabled) else {
            return Did::Taken;
        };
        let (kind, form) = (c.kind, c.form);
        if self.asks {
            return Did::Click(node);
        }
        match kind {
            Kind::Checkbox | Kind::Radio => {
                let moved = self.focus_on(Some(node), false);
                match self.change(node, at, |f| {
                    f.toggle(node);
                }) {
                    _ if moved => Did::Restyle,
                    did => did,
                }
            }
            Kind::Submit | Kind::Image => match form {
                Some(f) => self.send(f, Some(node), at_px),
                None => Did::Taken,
            },
            Kind::Reset => {
                if let Some(f) = form {
                    self.forms.reset(f);
                    self.scrolls.clear();
                    self.note = None;
                }
                Did::Restyle
            }
            Kind::File => Did::Choose(node),
            // Through its label.
            _ if !direct => {
                if self.focus_on(Some(node), kind.is_text()) {
                    Did::Restyle
                } else {
                    Did::Taken
                }
            }
            _ => Did::Taken,
        }
    }

    fn send(&mut self, form: NodeId, button: Option<NodeId>, at: (i32, i32)) -> Did {
        if let Some(first) = self.forms.unready(form, button).first() {
            self.complain(*first);
            return Did::Restyle;
        }
        self.note = None;
        match self.forms.submission(form, button, at) {
            Some(s) => Did::Send(s),
            None => Did::Taken,
        }
    }

    /// Enter in a field.
    fn enter(&mut self, node: NodeId) -> Did {
        self.settle_text();
        let Some(button) = self.forms.on_enter(node) else {
            return Did::Taken;
        };
        if self.asks {
            let form = self.forms.get(node).and_then(|c| c.form);
            return match (button, form) {
                (Some(b), _) => Did::Click(b),
                (None, Some(f)) => Did::Submit(f),
                (None, None) => Did::Taken,
            };
        }
        match self.forms.get(node).and_then(|c| c.form) {
            Some(form) => self.send(form, button, (0, 0)),
            None => Did::Taken,
        }
    }

    pub fn key(&mut self, k: KeyEvent, primary: PrimaryModifier, at: At<'_>) -> Did {
        self.by_pointer = false;
        let m = k.mods;
        let plain = !m.ctrl && !m.alt && !m.meta;
        if self.suggests() {
            let along = matches!(k.key, Key::Up | Key::Down | Key::PageUp | Key::PageDown);
            let marked = self.menu.is_some_and(|m| m.at.is_some());
            if plain && (along || k.key == Key::Escape || (k.key == Key::Enter && marked)) {
                if k.key == Key::Escape {
                    self.hinted = None;
                }
                return self.key_in_menu(k, at);
            }
            // Whatever else is typed is for the field. A letter comes again as text, and
            // what is suggested then goes by it.
            if !matches!(k.key, Key::Char(_) | Key::Backspace | Key::Delete) {
                (self.menu, self.hinted) = (None, None);
            }
        }
        if self.menu.is_some() && !self.suggests() {
            return self.key_in_menu(k, at);
        }
        if self.calendar.is_some() && !m.ctrl && !m.meta {
            if k.key == Key::Escape || (m.alt && matches!(k.key, Key::Up | Key::Down)) {
                self.calendar = None;
                return Did::Draw;
            }
            if !m.alt
                && let Some(did) = self.with_calendar(at, |cal, c| cal.key(c, k.key, m.shift))
            {
                return did;
            }
            // Whatever else is typed is for the field.
            self.type_past_calendar();
        }
        if k.key == Key::Tab && plain {
            return self.tab(m.shift, at);
        }
        let Some(focus) = self.focus else {
            return Did::Nothing;
        };
        let node = focus.node;
        if k.key == Key::Escape && plain {
            if self.note.take().is_some() {
                return Did::Draw;
            }
            self.focus_on(None, false);
            return Did::Restyle;
        }
        let Some((kind, disabled)) = self.forms.get(node).map(|c| (c.kind, c.disabled)) else {
            // A link, or something else that Tab stops at.
            if self.forms.folds.is_summary(node)
                && plain
                && matches!(k.key, Key::Enter | Key::Char(' '))
            {
                return if self.asks {
                    Did::Click(node)
                } else {
                    self.fold(node)
                };
            }
            return match (k.key, at.laid.link(node)) {
                (Key::Enter, Some(_)) if !m.alt && self.asks => Did::Click(node),
                (Key::Enter, Some(h)) if !m.alt => Did::Follow(h.clone()),
                _ => Did::Nothing,
            };
        };
        if disabled {
            return Did::Nothing;
        }
        match kind {
            Kind::Text(_) | Kind::Area { .. } => self.key_in_text(k, primary, at),
            _ if m.ctrl || m.meta => Did::Nothing,
            Kind::Checkbox | Kind::Radio if k.key == Key::Char(' ') => {
                self.activate(node, (0, 0), true, at)
            }
            Kind::Radio if matches!(k.key, Key::Up | Key::Left | Key::Down | Key::Right) => {
                self.next_radio(node, matches!(k.key, Key::Down | Key::Right), at)
            }
            Kind::Checkbox | Kind::Radio | Kind::Range if k.key == Key::Enter => self.enter(node),
            Kind::Range => {
                let by = match k.key {
                    Key::Right | Key::Up => 1,
                    Key::Left | Key::Down => -1,
                    Key::PageUp => 10,
                    Key::PageDown => -10,
                    Key::Home => i32::MIN / 2,
                    Key::End => i32::MAX / 2,
                    _ => return Did::Nothing,
                };
                self.change(node, at, |f| {
                    if let Some(c) = f.get_mut(node) {
                        c.step_by(by);
                    }
                })
            }
            Kind::Menu | Kind::List { .. } => self.key_in_choice(k, node, kind, at),
            Kind::Submit | Kind::Reset | Kind::Button | Kind::Image
                if matches!(k.key, Key::Enter | Key::Char(' ')) =>
            {
                self.activate(node, (0, 0), true, at)
            }
            _ => Did::Nothing,
        }
    }

    fn next_radio(&mut self, node: NodeId, on: bool, at: At<'_>) -> Did {
        let group: Vec<NodeId> = self
            .forms
            .group_of(node)
            .into_iter()
            .filter(|n| self.forms.get(*n).is_some_and(|c| !c.disabled) && at.laid.is_stop(*n))
            .collect();
        let Some(here) = group.iter().position(|n| *n == node) else {
            return Did::Taken;
        };
        let step = if on { 1 } else { group.len() - 1 };
        let Some(to) = group.get((here + step) % group.len()).copied() else {
            return Did::Taken;
        };
        self.focus_on(Some(to), true);
        if self.asks {
            return Did::Click(to);
        }
        self.forms.toggle(to);
        Did::Restyle
    }

    /// Keys at a menu that is closed, and at a list.
    fn key_in_choice(&mut self, k: KeyEvent, node: NodeId, kind: Kind, at: At<'_>) -> Did {
        let menu = kind == Kind::Menu;
        let opens = matches!(k.key, Key::Char(' ') | Key::Enter | Key::F(4))
            || (k.mods.alt && matches!(k.key, Key::Down | Key::Up));
        if menu && opens {
            // A space inside a word being typed goes on with the word.
            if k.key == Key::Char(' ')
                && !self.typed.0.is_empty()
                && self.typed.1.is_some_and(|t| t.elapsed() < TYPING_ON)
            {
                return Did::Taken;
            }
            return self.open_menu(node);
        }
        if k.key == Key::Enter {
            return self.enter(node);
        }
        let Some(by) = steps(k.key) else {
            return Did::Nothing;
        };
        let to = self
            .forms
            .get(node)
            .and_then(|c| choice_after(c, c.chosen(), by));
        self.go_to_choice(node, to, at)
    }

    fn key_in_menu(&mut self, k: KeyEvent, at: At<'_>) -> Did {
        let Some(m) = self.menu else {
            return Did::Nothing;
        };
        match k.key {
            Key::Escape => {
                self.menu = None;
                Did::Draw
            }
            Key::Enter | Key::Tab => self.take_marked(at),
            Key::Up | Key::Down if k.mods.alt => self.take_marked(at),
            Key::Char(' ') if self.typed.0.is_empty() => self.take_marked(at),
            key => {
                let Some(by) = steps(key) else {
                    // Nothing else gets through to the page behind it.
                    return Did::Taken;
                };
                let to = self
                    .forms
                    .get(m.node)
                    .and_then(|c| choice_after(c, m.at, by));
                self.go_to_choice(m.node, to, at)
            }
        }
    }

    fn key_in_text(&mut self, k: KeyEvent, primary: PrimaryModifier, at: At<'_>) -> Did {
        let Some(c) = self.field() else {
            return Did::Nothing;
        };
        let (node, kind, writable) = (c.node, c.kind, c.is_writable());
        let many = matches!(kind, Kind::Area { .. });
        let m = k.mods;
        let bare = !m.ctrl && !m.alt && !m.meta;
        if let Kind::Text(is) = kind
            && is.has_panel()
        {
            let along = matches!(k.key, Key::Up | Key::Down);
            let bare = is == TextKind::Color;
            let opens = k.key == Key::F(4)
                || (along && (m.alt || bare || c.value.is_empty()))
                || (bare && k.key == Key::Char(' '));
            if opens && !m.ctrl && !m.meta && self.open_calendar(node) {
                return Did::Draw;
            }
        }
        let steps = matches!(kind, Kind::Text(k) if k == TextKind::Number || k.is_when());
        if k.key == Key::Down && !m.ctrl && !m.meta && (m.alt || !(steps || many)) {
            self.hinted = Some(node);
            if self.suggest() {
                return Did::Draw;
            }
        }
        match k.key {
            Key::Enter if many && bare => return self.insert("\n", at),
            Key::Enter => return self.enter(node),
            Key::Up | Key::Down if steps && bare => {
                let by = if k.key == Key::Up { 1 } else { -1 };
                let did = self.change(node, at, |f| {
                    if let Some(c) = f.get_mut(node) {
                        c.step_by(by);
                    }
                });
                let value = self.field().map(|c| c.value.clone()).unwrap_or_default();
                self.edit = TextEdit::new(&value);
                return did;
            }
            Key::Up | Key::Down | Key::PageUp | Key::PageDown | Key::Home | Key::End
                if many && !m.meta && !(m.ctrl && matches!(k.key, Key::Home | Key::End)) =>
            {
                return self.move_by_lines(k, node, at);
            }
            Key::PageUp | Key::PageDown => return Did::Nothing,
            _ => {}
        }
        let edits = matches!(k.key, Key::Backspace | Key::Delete)
            || (m.primary(primary) && matches!(k.key, Key::Char('x' | 'v' | 'z' | 'Z' | 'y')));
        if edits && !writable {
            return Did::Taken;
        }
        // What is hidden is not handed out either.
        if is_hidden(kind) && m.primary(primary) && matches!(k.key, Key::Char('c' | 'x')) {
            return Did::Taken;
        }
        match self.edit.key(k, primary) {
            edit::Did::Moved => {
                self.keep_caret(at);
                Did::Draw
            }
            edit::Did::Changed => self.store(at),
            edit::Did::Copy(t) => Did::Copy(t),
            edit::Did::Cut(t) => {
                self.store(at);
                Did::Copy(t)
            }
            edit::Did::Paste => Did::Paste,
            // A letter: it comes again as text. Shortcuts are not ours.
            edit::Did::Nothing if bare => Did::Taken,
            edit::Did::Nothing => Did::Nothing,
        }
    }

    /// Up, down, and the ends of a line, in text of several lines.
    fn move_by_lines(&mut self, k: KeyEvent, node: NodeId, at: At<'_>) -> Did {
        let (Some(c), Some(slot)) = (self.forms.get(node), at.slot(node)) else {
            return Did::Taken;
        };
        let text = slot.text(c, None);
        let (x, line) = text.caret(self.edit.cursor());
        let shown = slot.content.height.to_nearest_px() / text.line_height.to_nearest_px().max(1);
        let page = shown.max(2) - 1;
        let go = |by: i32| {
            let to = i32::try_from(line).unwrap_or(0) + by;
            if to < 0 {
                return 0;
            }
            match usize::try_from(to) {
                Ok(n) if n < text.lines.len() => {
                    text.byte_at(x, text.line_height * to + text.line_height / 2)
                }
                _ => c.value.len(),
            }
        };
        let to = match k.key {
            Key::Up => go(-1),
            Key::Down => go(1),
            Key::PageUp => go(-page),
            Key::PageDown => go(page),
            Key::Home => text.lines.get(line).map_or(0, |l| l.start),
            _ => text
                .lines
                .get(line)
                .map_or(0, px_layout::control::FieldLine::last),
        };
        self.edit.place(to, k.mods.shift);
        self.keep_caret(at);
        Did::Draw
    }

    // -- drawing --------------------------------------------------------------------

    /// Draw the inside of a control.
    pub fn draw(&self, list: &mut DisplayList, slot: &Slot, active: bool) {
        let Some(c) = self.forms.drawn_at(slot.node) else {
            return;
        };
        let mut look = Look {
            scroll: self.scrolls.get(&slot.node).copied().unwrap_or_default(),
            ..Look::default()
        };
        if active && self.focus.is_some_and(|f| f.node == slot.node) && c.kind.is_text() {
            let (shown, caret) = self.edit.visible_text();
            look.shown = Some(shown);
            look.composing = self.edit.preedit_range();
            look.chosen = self.edit.selection().filter(|_| look.composing.is_none());
            look.caret = (look.chosen.is_none() && c.is_writable()).then_some(caret);
        }
        control::draw(list, slot, c, &look);
    }

    /// Draw what is over the page: an open menu, or what is wrong with a form.
    pub fn draw_over(
        &self,
        list: &mut DisplayList,
        laid: &Laid,
        scroll: &Positions,
        view: (i32, i32),
    ) {
        let at = At { laid, scroll, view };
        if let Some(m) = self.menu
            && let (Some((rect, _)), Some(slot), Some(c)) =
                (self.menu_rect(at), at.slot(m.node), self.forms.get(m.node))
        {
            control::draw_menu(list, rect, &slot, c, m.first, m.at);
        }
        if let Some(cal) = self.calendar
            && let (Some(rect), Some(slot), Some(c)) = (
                self.calendar_rect(at),
                at.slot(cal.node),
                self.forms.get(cal.node),
            )
        {
            let parts = cal.parts(c, rect, slot.style.zoom);
            control::draw_calendar(list, rect, &slot, parts.iter().map(|(t, _)| t));
        }
        if let Some(p) = &self.note
            && let Some(slot) = at.slot(p.node)
        {
            control::draw_note(list, &slot, at.area(), &p.text);
        }
    }

    /// What is said to be wrong with the form, and about which control.
    #[must_use]
    pub fn note(&self) -> Option<&Problem> {
        self.note.as_ref()
    }

    /// Whether something was pressed and is still to be let go.
    #[must_use]
    pub fn is_held(&self) -> bool {
        self.held.is_some()
    }

    /// Something outside the page was pressed.
    pub fn close_menu(&mut self) -> bool {
        let had = self.has_menu();
        (self.menu, self.calendar) = (None, None);
        had
    }

    /// Whether a menu is open.
    #[must_use]
    pub fn has_menu(&self) -> bool {
        self.menu.is_some() || self.calendar.is_some()
    }

    /// Whether anything is drawn over the page ([`Filling::draw_over`]).
    #[must_use]
    pub fn has_something_over(&self) -> bool {
        self.has_menu() || self.note.is_some()
    }

    /// Whether what is at a node may scroll inside a control ([`Filling::wheel`]).
    #[must_use]
    pub fn scrolls_inside(&self, node: NodeId) -> bool {
        let control = self.forms.control_of(node).and_then(|n| self.forms.get(n));
        control.is_some_and(|c| matches!(c.kind, Kind::Area { .. } | Kind::List { .. }))
    }
}

fn inside(r: Rect, (x, y): (i32, i32)) -> bool {
    let (x, y) = (px(x), px(y));
    x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
}

/// How many options a key goes on or back; the ends are the extremes.
fn steps(key: Key) -> Option<i32> {
    Some(match key {
        Key::Down | Key::Right => 1,
        Key::Up | Key::Left => -1,
        Key::PageDown => 10,
        Key::PageUp => -10,
        Key::End => i32::MIN,
        Key::Home => i32::MAX,
        _ => return None,
    })
}

/// The option that [`steps`] leads to.
fn choice_after(c: &Control, from: Option<usize>, by: i32) -> Option<usize> {
    match by {
        i32::MAX => c.choice_from(None, 1),
        i32::MIN => c.choice_from(Some(c.options()), -1),
        by => c.choice_from(from, by),
    }
}
