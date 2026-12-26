//! What the reader does: whose it is, the window's or the page's, and what of it a page
//! is told.

use px_ipc::page::{
    Edit, Input, Key as WireKey, LongText, Mods, Other, Pointer, ShortText, ToPage,
};
use px_ui::geom::Point;
use px_ui::input::{Button, Event, Key, KeyEvent, Modifiers, PointerKind, Stroke, ZoomStep};
use px_ui::platform::{PlatformWindow, pump};

use super::Shell;
use super::frames::Turning;
use super::pages::{DocId, Errand, Grants, Side};
use crate::Location;

fn mods_of(m: Modifiers) -> Mods {
    Mods {
        shift: m.shift,
        alt: m.alt,
        ctrl: m.ctrl,
        meta: m.meta,
    }
}

fn stroke_of(s: Stroke) -> px_ipc::page::Stroke {
    px_ipc::page::Stroke {
        types: s.types,
        place: s.place,
        repeats: s.repeats,
    }
}

fn key_of(k: Key) -> WireKey {
    match k {
        Key::Char(c) => WireKey::Char(c),
        Key::Enter => WireKey::Enter,
        Key::Escape => WireKey::Escape,
        Key::Backspace => WireKey::Backspace,
        Key::Delete => WireKey::Delete,
        Key::Tab => WireKey::Tab,
        Key::Left => WireKey::Left,
        Key::Right => WireKey::Right,
        Key::Up => WireKey::Up,
        Key::Down => WireKey::Down,
        Key::Home => WireKey::Home,
        Key::End => WireKey::End,
        Key::PageUp => WireKey::PageUp,
        Key::PageDown => WireKey::PageDown,
        Key::F(n) => WireKey::F(n),
        Key::Shift => WireKey::Shift,
        Key::Control => WireKey::Control,
        Key::Alt => WireKey::Alt,
        Key::Meta => WireKey::Meta,
        Key::Menu => WireKey::Menu,
    }
}

impl Shell {
    pub fn handle(&mut self, window: &mut dyn PlatformWindow, ev: Event) {
        self.fit(window);
        self.input(window, &ev);
        self.turn();
        self.run_errands(window);
        self.tell_input_method(window);
        // What only goes over the window changes nothing.
        if !matches!(&ev, Event::Pointer(p) if p.kind == PointerKind::Move) {
            self.tell_what_there_is(window);
        }
    }

    fn input(&mut self, window: &mut dyn PlatformWindow, ev: &Event) {
        if *ev == Event::WindowFocus(true) {
            self.seat.is_in_front();
        }
        if let Event::Files(what) = ev {
            return self.bring(what);
        }
        if *ev == Event::Listened {
            return self.is_listened_to();
        }
        if self.drift_hears(ev) {
            return;
        }
        // What was pressed in the page is let go in it, wherever the pointer is by then.
        if let (Some(doc), Event::Pointer(p)) = (self.held, ev) {
            match p.kind {
                PointerKind::Move => {
                    self.tell_pointer(doc, Pointer::Move, p.pos, p.mods);
                    return;
                }
                PointerKind::Up(Button::Primary) => {
                    self.held = None;
                    self.words = None;
                    let primary = p.mods.primary(self.chrome.config().primary);
                    let beside = match (primary, p.mods.shift) {
                        (true, true) => Some(Side::Front),
                        (true, false) => Some(Side::Behind),
                        (false, true) => Some(Side::Window),
                        (false, false) => None,
                    };
                    self.grant(doc, |g| {
                        g.acted();
                        g.beside = beside;
                    });
                    self.tell_pointer(doc, Pointer::Up, p.pos, p.mods);
                    return;
                }
                _ => {}
            }
        }
        let idle = match ev {
            Event::Pointer(p) => matches!(p.kind, PointerKind::Move | PointerKind::Leave),
            Event::Key(k) => k.key.is_modifier(),
            _ => false,
        };
        if matches!(ev, Event::Key(_) | Event::Pointer(_)) && !idle && self.words.take().is_some() {
            self.errands.push(Errand::Redraw);
        }
        if matches!(ev, Event::Key(_)) && !idle {
            self.seed_find();
        }
        let (requests, is_page) = pump(window, &mut self.chrome, &self.font, ev.clone());
        if !requests.is_empty() {
            for r in requests {
                self.request(r);
            }
            self.sync();
        }
        // The page of a new tab has nothing of its own to press.
        if is_page && matches!(ev, Event::Pointer(p) if matches!(p.kind, PointerKind::Down(_))) {
            self.be_ready_for_address();
        }
        let (Some(top), Some(doc)) = (self.active_doc_id(), self.focused_id()) else {
            return;
        };
        if let (true, Event::Used(id, how)) = (is_page, ev) {
            self.use_in_page(*id, how.clone());
        } else if is_page {
            self.page_input(top, doc, ev);
        } else if matches!(ev, Event::Pointer(p) if matches!(p.kind, PointerKind::Down(_))) {
            self.tell_input(doc, Input::Elsewhere);
        }
    }

    pub(super) fn grant(&mut self, doc: DocId, f: impl FnOnce(&mut Grants)) {
        if let Some(d) = self.docs.get_mut(&doc) {
            self.programs.reader_acts(d.tab);
            d.grants = Grants::default();
            f(&mut d.grants);
        }
    }

    /// The reader has done something in this page, or a program has for them.
    pub(super) fn acted_in(&mut self, doc: DocId) {
        let Some(d) = self.docs.get_mut(&doc) else {
            return;
        };
        if std::mem::replace(&mut d.touched, true) {
            return;
        }
        // In a frame it is on the site that has the frame: what is kept is that site's.
        let tab = self.tab_of(doc).and_then(|t| self.tabs.get(t));
        if let Some(Location::Web(url)) = tab.and_then(|t| t.loc()) {
            self.net.used(url);
        }
    }

    pub(super) fn tell_input(&mut self, doc: DocId, input: Input) {
        let page = doc.page();
        let acts = !matches!(
            input,
            Input::Key(
                WireKey::Shift | WireKey::Control | WireKey::Alt | WireKey::Meta,
                ..
            ) | Input::KeyUp(..)
                | Input::Pointer(Pointer::Move | Pointer::Up | Pointer::Leave, ..)
                | Input::Wheel(..)
                | Input::Notch(..)
                | Input::Elsewhere
        );
        if acts {
            self.acted_in(doc);
        }
        self.pages.tell(ToPage::Input { page, input });
    }

    /// Where in the page area a point of the window is.
    pub(super) fn in_view(&self, at: Point) -> (i32, i32) {
        let (v, at) = (self.view(), self.chrome.scale().point(at));
        (at.x - v.x, at.y - v.y)
    }

    pub(super) fn tell_pointer(&mut self, doc: DocId, kind: Pointer, at: Point, mods: Modifiers) {
        let (at, corner) = (self.in_view(at), self.corner_of(doc));
        let at = (at.0 - corner.0, at.1 - corner.1);
        self.tell_input(doc, Input::Pointer(kind, at, mods_of(mods)));
    }

    fn tell_press(&mut self, doc: DocId, which: Other, at: Point, mods: Modifiers) {
        let (at, corner) = (self.in_view(at), self.corner_of(doc));
        let at = (at.0 - corner.0, at.1 - corner.1);
        self.tell_input(doc, Input::Press(which, at, mods_of(mods)));
    }

    /// Have the page do this with its text, as the reader took it from a menu.
    pub(super) fn edit(&mut self, doc: DocId, edit: Edit) {
        self.grant(doc, |g| {
            g.copy = matches!(edit, Edit::Cut | Edit::Copy);
            g.paste = edit == Edit::Paste;
        });
        self.tell_input(doc, Input::Edit(edit));
    }

    /// An event that is a page's: what is typed goes to `doc`, and what the pointer does to
    /// what it is over in `top`.
    fn page_input(&mut self, top: DocId, doc: DocId, ev: &Event) {
        // What Tab may still do ends with whatever the reader does next.
        match ev {
            Event::Key(k) if k.key.is_modifier() => {}
            Event::Key(k) if k.key == Key::Tab => self.tabs_on = 2 * self.tree_of(top).len(),
            Event::KeyUp(_) => {}
            Event::Pointer(p) if matches!(p.kind, PointerKind::Move) => {}
            _ => self.tabs_on = 0,
        }
        match ev {
            Event::Key(k) => {
                let k = *k;
                if !k.key.is_modifier() {
                    self.allow_key(doc, k);
                }
                self.tell_input(
                    doc,
                    Input::Key(key_of(k.key), mods_of(k.mods), stroke_of(k.stroke)),
                );
            }
            Event::KeyUp(k) => {
                self.tell_input(
                    doc,
                    Input::KeyUp(key_of(k.key), mods_of(k.mods), stroke_of(k.stroke)),
                );
            }
            Event::Text(t) => {
                // A space presses a button.
                self.grant(doc, Grants::acted);
                let text = LongText::truncated(t.clone());
                self.tell_input(doc, Input::Text(text));
            }
            Event::Clipboard(t) => {
                let asked = self.docs.get_mut(&doc);
                if asked.is_some_and(|d| std::mem::take(&mut d.awaits_paste)) {
                    let text = LongText::truncated(t.clone());
                    self.tell_input(doc, Input::Paste(text));
                }
            }
            Event::Preedit(p) => {
                let text = p.as_ref().map(|p| ShortText::truncated(p.text.clone()));
                self.tell_input(doc, Input::Compose(text));
            }
            Event::Wheel(w) => {
                if w.mods.primary(self.chrome.config().primary) {
                    if w.dy != 0 {
                        self.change_zoom(if w.dy < 0 {
                            ZoomStep::In
                        } else {
                            ZoomStep::Out
                        });
                    }
                    return;
                }
                let (at, scale) = (self.in_view(w.pos), self.chrome.scale());
                let mods = mods_of(w.mods);
                let how = if w.notch {
                    Turning::Notch
                } else {
                    Turning::Wheel
                };
                self.wheel_at = Some((at, mods, how));
                let (doc, at) = self.page_at(top, at);
                self.turn_wheel(doc, at, (w.dx * scale, w.dy * scale), (mods, how));
            }
            Event::Pointer(p) => {
                let inside = p.kind != PointerKind::Leave && self.chrome.is_page_point(p.pos);
                if !inside {
                    self.is_over(None, p.pos);
                    return;
                }
                let (doc, _) = self.page_at(top, self.in_view(p.pos));
                self.is_over(Some(doc), p.pos);
                match p.kind {
                    PointerKind::Move => {
                        let far = |a: i32, b: i32| (a - b).abs() > 6;
                        if let Some((d, from)) = self
                            .pressed_middle
                            .filter(|(_, at)| far(at.x, p.pos.x) || far(at.y, p.pos.y))
                            .filter(|_| self.drifts)
                        {
                            self.pressed_middle = None;
                            self.drift(d, from, p.pos, true);
                            return;
                        }
                        self.tell_pointer(doc, Pointer::Move, p.pos, p.mods);
                    }
                    PointerKind::Down(Button::Primary) => {
                        self.held = Some(doc);
                        self.focus_before = self.focused_id().filter(|d| *d != doc);
                        self.focus_on(doc);
                        self.tell_pointer(doc, Pointer::Down, p.pos, p.mods);
                    }
                    PointerKind::Down(Button::Middle) => {
                        self.pressed_middle = Some((doc, p.pos));
                    }
                    PointerKind::Up(Button::Middle) => {
                        let near = |a: i32, b: i32| (a - b).abs() <= 6;
                        let at = self.pressed_middle.take().filter(|(d, at)| {
                            *d == doc && near(at.x, p.pos.x) && near(at.y, p.pos.y)
                        });
                        if at.is_some() {
                            let side = if p.mods.shift {
                                Side::Front
                            } else {
                                Side::Behind
                            };
                            self.grant(doc, |g| {
                                g.go = true;
                                g.beside = Some(side);
                                g.drift = Some(p.pos);
                            });
                            self.tell_press(doc, Other::Middle, p.pos, p.mods);
                        }
                    }
                    PointerKind::Down(Button::Secondary) => {
                        self.focus_on(doc);
                        self.grant(doc, |g| g.menu = Some(p.pos));
                        self.tell_press(doc, Other::Second, p.pos, p.mods);
                    }
                    _ => {}
                }
            }
            Event::WindowFocus(_)
            | Event::Resize(_)
            | Event::Scale(_)
            | Event::Files(_)
            | Event::Listened
            | Event::Used(..) => {}
        }
    }

    /// What a key lets the page do.
    fn allow_key(&mut self, doc: DocId, k: KeyEvent) {
        let cmd = k.mods.primary(self.chrome.config().primary) && !k.mods.alt;
        self.grant(doc, |g| match k.key {
            Key::Enter | Key::Char(' ') => g.acted(),
            Key::Char('c' | 'x') if cmd => g.copy = true,
            Key::Char('v') if cmd => g.paste = true,
            // Shift with Delete and Insert, and Control with Insert, are the old keys for
            // it; the page's fields know only the first.
            Key::Delete if k.mods.shift => g.copy = true,
            _ if k.wants_menu() => g.menu_there = true,
            _ => {}
        });
    }
}
