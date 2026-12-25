//! Texts of a page that are edited in place (`contenteditable`; ADR 089): where the caret
//! goes and what each key means there. What it does to the document is
//! [`px_script::Writing`]'s, once the page has had its say.
//!
//! What is selected in one is the page's selection too, so it is kept there, as places in
//! the document, and only looked up here: the page may have moved it since.

use std::ops::Range;

use px_dom::{EditingHost, NodeId};
use px_layout::geom::Au;
use px_layout::prose::{PageText, Piece};
use px_paint::display_list::Color;
use px_script::{Deleted, Look, Stride, Writing};
use px_ui::input::{Key, KeyEvent, PrimaryModifier};

use crate::live::P;
use crate::marks::Selection;
use crate::view::View;

/// What the caret and the pointer do in a text that is edited.
#[derive(Clone, Debug, Default)]
pub(crate) struct Caret {
    /// What a press began to select.
    pressed: Option<Selection>,
    /// How far from the left going up and down keeps to.
    goal: Option<Au>,
}

/// What is selected in a text that is edited, as bytes of the page's text.
struct Edited {
    host: EditingHost,
    /// All of it.
    within: Range<usize>,
    from: usize,
    to: usize,
}

/// What a key does to a text, if it changes one.
pub(crate) fn writing_of(k: KeyEvent, primary: PrimaryModifier) -> Option<Writing> {
    let words = if primary == PrimaryModifier::Ctrl {
        k.mods.ctrl
    } else {
        k.mods.alt
    };
    let delete = |what| Some(Writing::Delete { what, to: None });
    let cmd = k.mods.primary(primary) && !k.mods.alt;
    match k.key {
        Key::Backspace if words => delete(Deleted::WordBefore),
        Key::Backspace => delete(Deleted::Before),
        Key::Delete if words => delete(Deleted::WordAfter),
        Key::Delete => delete(Deleted::After),
        Key::Enter if k.mods.shift => Some(Writing::Line),
        Key::Enter if !cmd => Some(Writing::Paragraph),
        Key::Char('x') if cmd => delete(Deleted::Cut),
        Key::Char('z') if cmd && k.mods.shift => Some(Writing::Redo),
        Key::Char('z') if cmd => Some(Writing::Undo),
        Key::Char('y') if cmd => Some(Writing::Redo),
        Key::Char('b') if cmd => Some(Writing::Look(Look::Bold)),
        Key::Char('i') if cmd => Some(Writing::Look(Look::Italic)),
        Key::Char('u') if cmd => Some(Writing::Look(Look::Underline)),
        _ => None,
    }
}

impl View {
    /// The text that is edited in place and has the keyboard.
    fn edited_host(&self) -> Option<EditingHost> {
        self.scripts.as_ref()?;
        let focus = self.live.filling.as_ref()?.focus()?.node;
        let arena = self.live.doc.as_ref()?.arena.borrow();
        px_dom::editing_host_of(&arena, focus).filter(|h| h.node == focus)
    }

    fn edited(&self) -> Option<Edited> {
        let host = self.edited_host()?;
        let laid = self.live.laid.as_ref()?;
        let within = laid.text_of(host.node)?;
        let [from, to] = self.scripts.as_ref()?.host().chosen()?;
        let place = |(node, offset): (NodeId, usize)| {
            let at = laid.text_place(node, offset)?;
            (within.start <= at && at <= within.end).then_some(at)
        };
        Some(Edited {
            from: place(from)?,
            to: place(to)?,
            host,
            within,
        })
    }

    /// What is selected of the page's text.
    pub(crate) fn chosen_range(&self) -> Option<Range<usize>> {
        if self.edited_host().is_some() {
            let e = self.edited()?;
            let range = e.from.min(e.to)..e.from.max(e.to);
            return (!range.is_empty()).then_some(range);
        }
        self.selection.range(self.live.laid.as_ref()?.text())
    }

    /// Before which byte the caret is, in a text that is edited in place, and its color.
    pub(crate) fn caret_shown(&self) -> Option<(usize, Color)> {
        let e = self.edited().filter(|e| e.from == e.to)?;
        let [r, g, b, a] = self.live.laid.as_ref()?.caret_color(e.host.node)?;
        Some((e.to, Color { r, g, b, a }))
    }

    /// Where that is, for what helps to type.
    pub(crate) fn caret_on_screen(&self) -> Option<(i32, i32, i32)> {
        let e = self.edited()?;
        let laid = self.live.laid.as_ref()?;
        let at = laid.caret_at(e.to, &self.live.scroll, self.view())?;
        let px = crate::page::px_of;
        Some((px(at.x), px(at.y), px(at.height)))
    }

    /// Whether a field of the page has the keyboard and takes text.
    pub(crate) fn is_typing(&mut self) -> bool {
        self.fill(|f, _| f.is_typing()) == Some(true)
    }

    // -- typing --------------------------------------------------------------------

    /// Ask the page whether a field may be changed so.
    pub(crate) fn may_type(&mut self, what: &Writing) -> bool {
        let field = self.fill(|f, _| f.field().map(|c| c.node)).flatten();
        let Some(field) = field.filter(|_| self.scripts.is_some()) else {
            return true;
        };
        self.acts.typed = Some(what.clone());
        let may = self.with_scripts(|h| h.before_input(field, what)) != Some(false);
        if !may {
            self.acts.typed = None;
        }
        may
    }

    /// Text from the keyboard or the clipboard.
    pub(crate) fn type_in(&mut self, what: Writing) {
        if self.edited_host().is_some() {
            self.do_write(&what);
            return;
        }
        if self.is_typing() && !self.may_type(&what) {
            return;
        }
        if let Writing::Text(t) | Writing::Paste(t) | Writing::Drop(t) = &what {
            self.fill_in(|f, at| f.insert(t, at));
        }
        self.acts.typed = None;
    }

    fn do_write(&mut self, what: &Writing) {
        let Some(host) = self.edited_host() else {
            return;
        };
        let laid = self.live.laid.as_ref();
        let keeps = laid.is_some_and(|l| l.keeps_white_space(host.node));
        self.caret.goal = None;
        self.with_scripts(|h| h.write(host.node, what, keeps));
        self.show_caret();
    }

    /// Scroll to where the caret is now.
    fn show_caret(&mut self) {
        self.live.dirty = true;
        self.ensure_layout();
        if let Some(e) = self.edited() {
            self.scroll_with(|laid, at, view| laid.reveal_caret(e.to, at, view));
        }
    }

    /// Have the selection go from one byte of the page's text to another.
    fn choose_from(&mut self, host: NodeId, from: usize, to: usize) {
        let Some(laid) = &self.live.laid else { return };
        let place = |at| laid.document_place(at, host);
        let (Some(a), Some(b)) = (place(from), place(to)) else {
            return;
        };
        self.with_scripts(|h| h.choose(a, b));
        self.live.dirty = true;
    }

    // -- the pointer ---------------------------------------------------------------

    /// Whether a point is on the text that is edited now.
    pub(crate) fn is_in_edited(&self, point: P) -> bool {
        let (Some(host), Some(laid)) = (self.edited_host(), &self.live.laid) else {
            return false;
        };
        let on = laid.node_at(point, &self.live.scroll, self.view());
        let on = on.and_then(|n| laid.live(n));
        let Some(doc) = &self.live.doc else {
            return false;
        };
        let arena = doc.arena.borrow();
        let up = |n: NodeId| arena.get(n).and_then(px_dom::Node::parent);
        // Around a body that is edited is nothing else to press.
        let root = up(host.node).filter(|n| up(*n) == Some(arena.document()));
        let is_around = |n: Option<NodeId>| root.is_some() && (n.is_none() || n == root);
        let is_in = |n: NodeId| n == host.node || arena.ancestors(n).any(|a| a == host.node);
        on.is_some_and(is_in) || is_around(on)
    }

    fn byte_near(&self, host: NodeId, point: P) -> Option<usize> {
        let laid = self.live.laid.as_ref()?;
        let within = laid.text_of(host)?;
        laid.text_near(point, &within, &self.live.scroll, self.view())
    }

    /// A press on the text that has the keyboard, or got it by this press. Returns whether
    /// it was one.
    pub(crate) fn press_in_edited(&mut self, point: P, times: u32, extend: bool) -> bool {
        self.caret = Caret::default();
        self.ensure_layout();
        if !self.is_in_edited(point) {
            return false;
        }
        let Some(host) = self.edited_host() else {
            return false;
        };
        self.selection.clear();
        let Some(at) = self.byte_near(host.node, point) else {
            return true;
        };
        let from = self.edited().map(|e| e.from).filter(|_| extend);
        let mut chosen = Selection::default();
        let Some(laid) = &self.live.laid else {
            return true;
        };
        if let Some(from) = from {
            chosen.set(from, at);
        } else {
            chosen.press(laid.text(), at, times, false);
        }
        self.caret.pressed = Some(chosen);
        self.choose_pressed(host.node);
        true
    }

    pub(crate) fn drag_in_edited(&mut self, point: P) -> bool {
        let (Some(host), Some(mut pressed)) = (self.edited_host(), self.caret.pressed.take())
        else {
            return false;
        };
        if let Some(at) = self.byte_near(host.node, point) {
            pressed.drag(at);
        }
        self.caret.pressed = Some(pressed);
        self.choose_pressed(host.node);
        true
    }

    fn choose_pressed(&mut self, host: NodeId) {
        let (Some(pressed), Some(laid)) = (&self.caret.pressed, &self.live.laid) else {
            return;
        };
        let (from, to) = pressed.ends(laid.text());
        let Some(within) = laid.text_of(host) else {
            return;
        };
        let keep = |at: usize| at.clamp(within.start, within.end);
        self.choose_from(host, keep(from), keep(to));
    }

    // -- keys ----------------------------------------------------------------------

    /// A key while a text is edited in place. Returns whether it was for that.
    pub(crate) fn write_key(&mut self, k: KeyEvent) -> bool {
        let Some(host) = self.edited_host() else {
            return false;
        };
        let primary = self.primary;
        let cmd = k.mods.primary(primary) && !k.mods.alt;
        if cmd && matches!(k.key, Key::Char('c' | 'x')) {
            if let Some(text) = self.selected_text() {
                self.copy(text);
                if k.key == Key::Char('x') {
                    self.do_write(&Writing::Delete {
                        what: Deleted::Cut,
                        to: None,
                    });
                }
            }
            return true;
        }
        if cmd && k.key == Key::Char('v') {
            self.ask_paste();
            return true;
        }
        if let Some(mut what) = writing_of(k, primary) {
            if let Writing::Delete { what, to } = &mut what {
                *to = self.place_beyond(host.node, *what);
            }
            self.do_write(&what);
            return true;
        }
        let Some(e) = self.edited() else {
            return false;
        };
        if cmd && k.key == Key::Char('a') {
            self.choose_from(host.node, e.within.start, e.within.end);
            return true;
        }
        let Some(to) = self.moved(k, &e.within, (e.from, e.to)) else {
            return false;
        };
        let from = if k.mods.shift { e.from } else { to };
        self.choose_from(host.node, from, to);
        self.show_caret();
        true
    }

    /// Shift with a key that moves a caret takes the end of what is selected in the page
    /// along, from where the reader last pressed. Returns whether this was one.
    pub(crate) fn extend_by_key(&mut self, k: KeyEvent) -> bool {
        // With Alt or the Windows key it is something else, but on a Mac they are the way.
        let other = self.primary == PrimaryModifier::Ctrl && (k.mods.alt || k.mods.meta);
        if !k.mods.shift || other || !self.selection.is_begun() {
            return false;
        }
        self.ensure_layout();
        let Some(laid) = &self.live.laid else {
            return false;
        };
        let text = laid.text();
        let ends = self.selection.ends(text);
        let Some(to) = self.moved(k, &(0..text.text().len()), ends) else {
            return false;
        };
        self.selection.set(ends.0, to);
        self.live.dirty = true;
        self.scroll_with(|laid, at, view| laid.reveal_caret(to, at, view));
        true
    }

    /// Where the caret goes by a key that moves it, in a part of the page's text of which
    /// this is selected.
    fn moved(
        &mut self,
        k: KeyEvent,
        within: &Range<usize>,
        (from, now): (usize, usize),
    ) -> Option<usize> {
        let words = if self.primary == PrimaryModifier::Ctrl {
            k.mods.ctrl
        } else {
            k.mods.alt
        };
        let goal = self.caret.goal.take();
        let (first, last) = (from.min(now), from.max(now));
        // Without Shift a selection ends at the side that it is left by.
        let whole = first != last && !k.mods.shift;
        let text = self.live.laid.as_ref()?.text();
        let line = |by: i32| line_beside(text.pieces(), within, now, by, goal);
        let page = self.view().1 * 9 / 10;
        let (to, goal) = match k.key {
            Key::Left if whole && !words => (first, None),
            Key::Right if whole && !words => (last, None),
            Key::Left => (beyond(text, within, now, true, words)?, None),
            Key::Right => (beyond(text, within, now, false, words)?, None),
            Key::Up => line(-1)?,
            Key::Down => line(1)?,
            Key::PageUp => line(-page)?,
            Key::PageDown => line(page)?,
            Key::Home if words => (within.start, None),
            Key::End if words => (within.end, None),
            Key::Home | Key::End => {
                let start = k.key == Key::Home;
                (end_of_line(text, within, now, start)?, None)
            }
            _ => return None,
        };
        self.caret.goal = goal;
        Some(to)
    }

    /// How far a key takes away.
    fn place_beyond(&self, host: NodeId, what: Deleted) -> Option<(NodeId, usize)> {
        let e = self.edited()?;
        let laid = self.live.laid.as_ref()?;
        let by = match what {
            Deleted::Before | Deleted::After => Stride::Letter,
            Deleted::WordBefore | Deleted::WordAfter => Stride::Word,
            Deleted::LineBefore | Deleted::LineAfter => Stride::LineEdge,
            Deleted::Cut => return None,
        };
        let back = matches!(
            what,
            Deleted::Before | Deleted::WordBefore | Deleted::LineBefore
        );
        let to = stride(laid.text(), &e.within, e.to, by, back)?;
        laid.document_place(to, host)
    }
}

/// Where one comes to from a byte of a part of the page's text.
pub(crate) fn stride(
    text: &PageText,
    within: &Range<usize>,
    from: usize,
    by: Stride,
    back: bool,
) -> Option<usize> {
    let sign = if back { -1 } else { 1 };
    match by {
        Stride::Letter => beyond(text, within, from, back, false),
        Stride::Word => beyond(text, within, from, back, true),
        Stride::Line => Some(line_beside(text.pieces(), within, from, sign, None)?.0),
        Stride::LineEdge => end_of_line(text, within, from, back),
        Stride::All => Some(if back { within.start } else { within.end }),
    }
}

/// The next place for the caret, or the next edge of a word.
fn beyond(
    text: &PageText,
    within: &Range<usize>,
    from: usize,
    back: bool,
    words: bool,
) -> Option<usize> {
    let stops = text.stops(within);
    let next = |at: usize| {
        if back {
            stops.iter().rev().find(|s| **s < at).copied()
        } else {
            stops.iter().find(|s| **s > at).copied()
        }
    };
    let mut at = next(from).unwrap_or(from);
    if !words {
        return Some(at);
    }
    let is_word = |r: &Range<usize>| {
        let letters = text.text().get(r.clone()).unwrap_or_default();
        letters.chars().any(char::is_alphanumeric)
    };
    // Over what is no word, and then over the word.
    loop {
        let word = text.word_at(at);
        let edge = if back { word.start } else { word.end };
        if is_word(&word) && edge != from {
            return Some(edge.clamp(within.start, within.end));
        }
        match next(at) {
            Some(n) => at = n,
            None => return Some(at),
        }
    }
}

fn end_of_line(text: &PageText, within: &Range<usize>, from: usize, start: bool) -> Option<usize> {
    let mut on = text.pieces().iter();
    let piece =
        on.find(|p| p.range.start <= from && from <= p.range.end && !text.is_wrapped(p, from))?;
    let line = text
        .on_line(piece.line)
        .filter(|p| within.start <= p.range.start && p.range.end <= within.end);
    if start {
        return line.map(|p| p.range.start).min();
    }
    let last = line.max_by_key(|p| p.range.end)?;
    let end = last.range.end;
    // The space that a line is broken at stays behind the caret.
    let wrapped = text.is_wrapped(last, end);
    let shown = text.text().get(last.range.clone()).unwrap_or_default();
    let space = shown.len() - shown.trim_end_matches(' ').len();
    Some(if wrapped { end - space.min(1) } else { end })
}

/// The place on the next line above or below, or a page away: the byte, and how far from
/// the left to keep to.
fn line_beside(
    pieces: &[Piece],
    all: &Range<usize>,
    from: usize,
    by: i32,
    goal: Option<Au>,
) -> Option<(usize, Option<Au>)> {
    let within = |p: &&Piece| all.start <= p.range.start && p.range.end <= all.end;
    let lines: Vec<&Piece> = pieces.iter().filter(within).collect();
    let (now, x) = lines
        .iter()
        .rev()
        .find_map(|p| Some((*p, p.caret(from)?)))?;
    let goal = goal.unwrap_or(x);
    let down = by > 0;
    let beyond = |p: &&&Piece| {
        if down {
            p.y >= now.y + now.height / 2 && p.y > now.y
        } else {
            p.y + p.height <= now.y + now.height / 2 && p.y < now.y
        }
    };
    let far = |p: &Piece| if down { p.y - now.y } else { now.y - p.y };
    let next = if by.abs() == 1 {
        lines.iter().filter(beyond).map(|p| far(p)).min()
    } else {
        let page = px_layout::geom::px(by.abs());
        let near = lines.iter().filter(beyond).filter(|p| far(p) <= page);
        near.map(|p| far(p)).max()
    };
    let Some(next) = next else {
        // Past the last line is its end, and past the first its start.
        let to = if down { all.end } else { all.start };
        return Some((to, Some(goal)));
    };
    let on = lines.iter().filter(|p| beyond(p) && far(p) == next);
    let on = on.min_by_key(|p| {
        let (left, right) = p.span();
        if goal < left {
            left - goal
        } else {
            (goal - right).max(Au(0))
        }
    })?;
    Some((on.at(goal), Some(goal)))
}
