//! Something of the page that the reader drags to another place in it (HTML, "Drag and
//! drop"): what says `draggable="true"`, and nothing else.
//!
//! The page is told of each step and does everything itself. What is dragged never leaves it:
//! no other page, tab or program is told that there is something.

use std::time::{Duration, Instant};

use px_dom::NodeId;
use px_ipc::page::{Cursor, Mods, Pointer};
use px_paint::raster::Canvas;
use px_script::{Carried, Carry, Fired, Member, Writing};

use px_ui::input::Modifiers;

use crate::view::View;

type P = (i32, i32);

/// How far the pointer goes before what it has hold of comes along, in px.
const FAR: i32 = 4;
/// How often a page hears of something that is held still over it.
const AGAIN: Duration = Duration::from_millis(100);
/// How much of what is under it is covered by what is dragged, of 255.
const OPAQUE: u8 = 150;

/// What the reader has hold of, before it moves.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Grasp {
    node: NodeId,
    from: P,
    mods: Mods,
}

/// What is on its way.
pub(crate) struct Carrying {
    from: NodeId,
    what: Carried,
    /// What it is over, and whether that would take it, and by itself.
    over: Option<NodeId>,
    takes: bool,
    types: bool,
    mods: Mods,
    told: Instant,
    /// How it looks, and where in that the pointer is.
    looks: Option<(Canvas, P)>,
}

impl View {
    /// The first button went down at a point, and the page left it to us.
    pub(crate) fn grasp(&mut self, point: P, mods: Mods) {
        self.grasped = self.draggable_at(point).map(|node| Grasp {
            node,
            from: point,
            mods,
        });
        if self.grasped.is_some() {
            self.let_go_of_text();
        }
    }

    fn draggable_at(&mut self, point: P) -> Option<NodeId> {
        // In a field the text is what the reader means.
        if self.fill(|f, at| f.is_over_text(point, at)) == Some(true) {
            return None;
        }
        let node = self.live.element_at(self.live.node_at(point)?)?;
        let arena = self.live.doc.as_ref()?.arena.borrow();
        let is = |n: &NodeId| {
            let said = arena.attribute(*n, "draggable");
            said.is_some_and(|d| d.eq_ignore_ascii_case("true"))
        };
        std::iter::once(node).chain(arena.on_the_way(node)).find(is)
    }

    /// The pointer has moved. Returns whether something comes along with it.
    pub(crate) fn drags_along(&mut self, point: P) -> bool {
        let Some(g) = self.grasped else { return false };
        let (dx, dy) = (point.0 - g.from.0, point.1 - g.from.1);
        if dx.abs().max(dy.abs()) < FAR {
            return false;
        }
        self.grasped = None;
        let before = self.picture_of(g.node, g.from);
        let mut what = Carried::default();
        let event = self.carry_event("dragstart", g.from, g.mods, true);
        let left = self.with_scripts(|h| h.carry(g.node, &event, &mut what, Carry::Begins));
        if left != Some(true) || !self.is_in_page(g.node) {
            return false;
        }
        let looks = match what.image() {
            // One that cannot be seen is how a page has nothing go along.
            Some((node, x, y)) => self.picture_of(node, g.from).map(|(p, _)| (p, (x, y))),
            None => before,
        };
        self.stop_pointer(g.from, g.mods);
        self.carrying = Some(Carrying {
            from: g.node,
            what,
            over: None,
            takes: false,
            types: false,
            mods: g.mods,
            told: Instant::now(),
            looks,
        });
        self.carry_to(point);
        true
    }

    /// An element as it is seen now, and where in it a point is.
    fn picture_of(&mut self, node: NodeId, point: P) -> Option<(Canvas, P)> {
        self.ensure_layout();
        let zoom = self.live.zoom();
        let [x, y, w, h] = self.live.boxed(node)?.placed;
        let corner = ((x * zoom).floor() as i32, (y * zoom).floor() as i32);
        let size = ((w * zoom).ceil() as i32, (h * zoom).ceil() as i32);
        let all = self.picture()?;
        let cut = all.cut(corner, size)?;
        let corner = (corner.0.max(0), corner.1.max(0));
        Some((cut, (point.0 - corner.0, point.1 - corner.1)))
    }

    fn carry_event(&self, kind: &str, point: P, mods: Mods, cancelable: bool) -> Fired {
        let e = Fired {
            cancelable,
            ..Fired::of("DragEvent", kind)
        };
        self.mouse(e, point, mods, true)
    }

    fn tell_carried(
        &mut self,
        kind: &str,
        at: NodeId,
        related: Option<NodeId>,
        how: Carry,
    ) -> bool {
        let (Some(point), Some(mut c)) = (self.at.or(self.carried_at), self.carrying.take()) else {
            return true;
        };
        let stops = matches!(kind, "dragenter" | "dragover" | "drop" | "drag");
        let mut event = self.carry_event(kind, point, c.mods, stops);
        if let Some(n) = related {
            event = event.with("relatedTarget", Member::Node(n));
        }
        let left = self.with_scripts(|h| h.carry(at, &event, &mut c.what, how));
        self.carrying = Some(c);
        left != Some(false)
    }

    /// The pointer is there with what it carries.
    fn carry_to(&mut self, point: P) {
        self.carried_at = Some(point);
        self.at = Some(point);
        self.live.dirty = true;
        let Some((from, before)) = self.carrying.as_ref().map(|c| (c.from, c.over)) else {
            return;
        };
        if self.is_in_page(from) {
            self.tell_carried("drag", from, None, Carry::Goes);
        }
        let now = self.under(point);
        if now != before {
            if let Some(n) = now {
                self.tell_carried("dragenter", n, before, Carry::Over);
            }
            if let Some(n) = before.filter(|n| self.is_in_page(*n)) {
                self.tell_carried("dragleave", n, now, Carry::Goes);
            }
        }
        let left = now.is_none_or(|n| self.tell_carried("dragover", n, None, Carry::Over));
        // Words are taken by a place for words.
        let types = left && now.is_some() && self.is_for_words(point);
        if let Some(c) = &mut self.carrying {
            (c.over, c.told) = (now, Instant::now());
            c.types = types && c.what.text().is_some();
            c.takes = c.types || !left && c.what.effect() != "none";
            if !c.takes {
                c.what.give_up();
            }
            self.cursor = if c.takes {
                Cursor::Move
            } else {
                Cursor::Forbidden
            };
        }
    }

    fn is_for_words(&mut self, point: P) -> bool {
        self.fill(|f, at| f.is_over_text(point, at)) == Some(true)
    }

    /// The pointer does something while it carries something.
    pub(crate) fn carry_on(&mut self, kind: Pointer, point: P, mods: Mods) {
        if let Some(c) = &mut self.carrying {
            c.mods = mods;
        }
        match kind {
            Pointer::Move | Pointer::Down => self.carry_to(point),
            // It is still held, and may come back.
            Pointer::Leave => {}
            Pointer::Up => {
                self.carry_to(point);
                self.put_down(point);
            }
        }
    }

    /// It is let go of here, or given up when nothing takes it.
    fn put_down(&mut self, point: P) {
        let Some(c) = &self.carrying else { return };
        let (from, over, takes, types) = (c.from, c.over, c.takes, c.types);
        if let Some(over) = over.filter(|n| self.is_in_page(*n)) {
            if takes {
                let left = self.tell_carried("drop", over, None, Carry::Drops);
                let text = self.carrying.as_ref().and_then(|c| c.what.text());
                let text = text.map(str::to_owned).filter(|_| left && types);
                if let Some(text) = text {
                    self.put_words(point, text);
                }
            } else {
                self.tell_carried("dragleave", over, None, Carry::Goes);
            }
        }
        if self.is_in_page(from) {
            self.tell_carried("dragend", from, None, Carry::Goes);
        }
        self.carrying = None;
        self.live.dirty = true;
        self.cursor = Cursor::Default;
        self.see_pointer(Pointer::Move, point);
    }

    fn put_words(&mut self, point: P, text: String) {
        self.press(point, Modifiers::NONE);
        self.let_go_of_text();
        self.type_in(Writing::Paste(text));
    }

    /// Escape: it goes back to where it was.
    pub(crate) fn give_back(&mut self) {
        if let Some(c) = &mut self.carrying {
            c.takes = false;
            c.what.give_up();
        }
        if let Some(point) = self.carried_at {
            self.put_down(point);
        }
    }

    /// How long until the page is to hear again of what is held still over it.
    pub(crate) fn carries_until(&self) -> Option<Duration> {
        let c = self.carrying.as_ref()?;
        Some(AGAIN.saturating_sub(c.told.elapsed()))
    }

    /// Tell it, if it is time.
    pub(crate) fn carry_still(&mut self) {
        if self.carries_until() == Some(Duration::ZERO)
            && let Some(point) = self.carried_at
        {
            let dirty = self.live.dirty;
            self.carry_to(point);
            self.live.dirty = dirty;
        }
    }

    /// Draw what is carried over a picture of the page.
    pub(crate) fn draw_carried(&self, on: &mut Canvas) {
        let looks = self.carrying.as_ref().and_then(|c| c.looks.as_ref());
        if let (Some((picture, within)), Some(at)) = (looks, self.carried_at) {
            on.lay(picture, (at.0 - within.0, at.1 - within.1), OPAQUE);
        }
    }
}
