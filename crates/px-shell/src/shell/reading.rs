//! What a reader does with a page besides following its links: select and copy its text,
//! find something in it, and make it larger or smaller.

use std::time::{Duration, Instant};

use px_ui::geom::Point;
use px_ui::input::{
    CursorShape, Event, Key, KeyEvent, PointerEvent, PointerKind, PrimaryModifier, ZoomStep,
};
use px_ui::menu::MenuItem;
use px_ui::platform::PlatformWindow;
use px_ui::shortcuts::{Command, keys_of};

use super::{POLL, Shell};
use crate::marks::{Finding, Marks};
use crate::nav::Location;

/// The sizes a page is shown at, in percent.
const ZOOMS: [u32; 15] = [
    30, 50, 67, 80, 90, 100, 110, 125, 150, 175, 200, 250, 300, 400, 500,
];
/// Two presses this close in time and place are one on a word.
const DOUBLE: Duration = Duration::from_millis(500);
const NEAR: i32 = 3;
/// Longest selection that the find bar starts from.
const SEED: usize = 200;

/// Text being selected with the pointer.
pub(super) struct Selecting {
    from: Point,
    /// It has gone far enough to be more than a press on a link.
    begun: bool,
    last: PointerEvent,
}

/// The last press, to tell a double one by.
#[derive(Clone, Copy)]
pub(super) struct Press {
    at: Point,
    when: Instant,
    times: u32,
}

impl Shell {
    // -- selecting ----------------------------------------------------------------

    /// The selected text of the active page.
    #[must_use]
    pub fn selected_text(&self) -> Option<String> {
        let doc = &self.tabs.get(self.active)?.doc;
        let text = &doc.laid.as_ref()?.text;
        Some(text.copied(doc.selection.range(text)?))
    }

    fn text_at(&mut self, p: Point) -> Option<usize> {
        self.ensure_layout();
        let v = self.view();
        let t = self.tabs.get(self.active)?;
        let point = (p.x - v.x, p.y - v.y);
        t.doc.laid.as_ref()?.text_at(point, &t.scroll(), (v.w, v.h))
    }

    /// A press on the page, beside its controls.
    pub(super) fn begin_selecting(&mut self, p: PointerEvent) {
        let now = Instant::now();
        let near = |a: Point| (a.x - p.pos.x).abs() <= NEAR && (a.y - p.pos.y).abs() <= NEAR;
        let times = match self.last_press {
            Some(l) if near(l.at) && now - l.when <= DOUBLE => l.times % 3 + 1,
            _ => 1,
        };
        self.last_press = Some(Press {
            at: p.pos,
            when: now,
            times,
        });
        self.selecting = Some(Selecting {
            from: p.pos,
            begun: false,
            last: p,
        });
        let Some(at) = self.text_at(p.pos) else {
            return;
        };
        if let Some(t) = self.tabs.get_mut(self.active)
            && let Some(laid) = &t.doc.laid
        {
            t.doc.selection.press(&laid.text, at, times, p.mods.shift);
        }
    }

    /// The pointer while text is being selected, wherever in the window it is. Returns
    /// whether it was taken.
    pub(super) fn select_event(&mut self, window: &mut dyn PlatformWindow, ev: &Event) -> bool {
        let Event::Pointer(p) = ev else { return false };
        let Some(s) = &mut self.selecting else {
            return false;
        };
        match p.kind {
            PointerKind::Move => {
                s.last = *p;
                let far = (p.pos.x - s.from.x).abs() > NEAR || (p.pos.y - s.from.y).abs() > NEAR;
                if !s.begun && !far {
                    return true;
                }
                s.begun = true;
                // It is no press on the link it began on any more.
                self.pressed = None;
                self.select_to(p.pos);
                window.set_cursor(CursorShape::Text);
                self.shape = CursorShape::Text;
                window.request_redraw();
                true
            }
            PointerKind::Up(_) => {
                self.selecting = None;
                window.request_redraw();
                false
            }
            _ => false,
        }
    }

    fn select_to(&mut self, p: Point) {
        if let Some(at) = self.text_at(p)
            && let Some(t) = self.tabs.get_mut(self.active)
        {
            t.doc.selection.drag(at);
        }
    }

    /// Go on scrolling while the pointer is held above or below the page. Returns when to
    /// look again.
    pub(super) fn select_on(&mut self, window: &mut dyn PlatformWindow) -> Option<Duration> {
        let (begun, p) = self.selecting.as_ref().map(|s| (s.begun, s.last))?;
        let v = self.view();
        let beyond = (p.pos.y - v.y).min(0) + (p.pos.y - v.bottom()).max(0);
        if !begun || beyond == 0 {
            return None;
        }
        self.scroll_keys((0, (beyond / 2).clamp(-60, 60)));
        self.select_to(p.pos);
        window.request_redraw();
        Some(POLL)
    }

    pub(super) fn clear_selection(&mut self) {
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.doc.selection.clear();
        }
    }

    /// Keys that are about the text of the page. Returns whether this was one.
    pub(super) fn reading_key(&mut self, window: &mut dyn PlatformWindow, k: KeyEvent) -> bool {
        let cmd = k.mods.primary(self.chrome.config().primary) && !k.mods.alt && !k.mods.shift;
        match k.key {
            Key::Char('c') if cmd => {
                let Some(text) = self.selected_text() else {
                    return false;
                };
                window.clipboard_write(&text);
            }
            Key::Char('a') if cmd => {
                self.ensure_layout();
                if let Some(t) = self.tabs.get_mut(self.active)
                    && let Some(laid) = &t.doc.laid
                {
                    t.doc.selection.all(&laid.text);
                }
            }
            Key::Escape if self.selected_text().is_some() => self.clear_selection(),
            _ => return false,
        }
        true
    }

    // -- finding ------------------------------------------------------------------

    /// What the find bar found, for tests and the binary.
    #[must_use]
    pub fn finding(&self) -> Option<&Finding> {
        self.finding.as_ref()
    }

    /// What the find bar starts with: the selected text, if it is short.
    pub(super) fn seed_find(&mut self) {
        let seed = self
            .selected_text()
            .filter(|t| t.len() <= SEED && !t.trim().is_empty() && !t.contains('\n'));
        self.chrome.set_find_seed(seed);
    }

    pub(super) fn find(&mut self, what: String) {
        // Typing on stays with the place it is at.
        let from = self
            .finding
            .as_ref()
            .and_then(|f| f.shown())
            .map(|r| r.start);
        self.finding = Some(Finding::new(what));
        self.look(from);
        self.show_found();
    }

    pub(super) fn find_step(&mut self, back: bool) {
        self.look(None);
        if let Some(f) = &mut self.finding {
            f.step(back);
        }
        self.show_found();
    }

    /// The bar is gone. What it showed last stays selected.
    pub(super) fn find_closed(&mut self) {
        let shown = self.finding.take().and_then(|f| f.shown().cloned());
        if let (Some(r), Some(t)) = (shown, self.tabs.get_mut(self.active)) {
            t.doc.selection.set(r);
        }
    }

    /// Look in the active page for what the find bar holds, if that is still to be done.
    pub(super) fn look(&mut self, from: Option<usize>) {
        if self.finding.is_none() {
            return;
        }
        self.ensure_layout();
        let view = self.view_size();
        let (Some(t), Some(f)) = (self.tabs.get(self.active), &mut self.finding) else {
            return;
        };
        if let Some(laid) = &t.doc.laid {
            let from = from.unwrap_or_else(|| laid.first_in_sight(&t.scroll(), view));
            f.look(t.doc.id, &laid.text, from);
        }
        self.chrome.set_found(f.count());
    }

    fn show_found(&mut self) {
        let Some(f) = &self.finding else { return };
        self.chrome.set_found(f.count());
        if let Some(r) = f.shown().cloned() {
            self.scroll_with(|laid, at, view| laid.reveal_text(&r, at, view));
        }
    }

    /// What is drawn under the text of the active page, and over it.
    pub(super) fn marks(&self) -> Marks<'_> {
        let doc = self.tabs.get(self.active).map(|t| &t.doc);
        Marks {
            chosen: doc.and_then(|d| {
                let r = d.selection.range(&d.laid.as_ref()?.text)?;
                Some((r.start, r.end))
            }),
            finding: self.finding.as_ref(),
            words: self.words.as_deref(),
        }
    }

    // -- size ---------------------------------------------------------------------

    /// What pages share a size: those of one site, and all that are of none.
    fn zoom_key(at: Option<&Location>) -> String {
        match at {
            Some(Location::Web(url)) => {
                let rest = url.split_once("://").map_or("", |(_, r)| r);
                let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
                rest.get(..end).unwrap_or("").to_string()
            }
            _ => String::new(),
        }
    }

    /// How large the active page is shown, in percent.
    #[must_use]
    pub fn zoom(&self) -> u32 {
        let at = self.tabs.get(self.active).and_then(super::TabState::loc);
        self.zooms.get(&Self::zoom_key(at)).copied().unwrap_or(100)
    }

    pub(super) fn change_zoom(&mut self, step: ZoomStep) {
        let now = self.zoom();
        let next = match step {
            ZoomStep::In => ZOOMS.into_iter().find(|z| *z > now),
            ZoomStep::Out => ZOOMS.into_iter().rev().find(|z| *z < now),
            ZoomStep::Reset => Some(100),
        }
        .unwrap_or(now);
        let at = self.tabs.get(self.active).and_then(super::TabState::loc);
        let key = Self::zoom_key(at);
        if next == 100 {
            self.zooms.remove(&key);
        } else {
            self.zooms.insert(key, next);
        }
        self.words = Some(format!("{next}%"));
        if self.chrome.menu().is_some() {
            let items = self.menu_items();
            self.chrome.open_menu(items);
            self.words = None;
        }
    }

    // -- the menu -----------------------------------------------------------------

    pub(super) fn menu_items(&self) -> Vec<MenuItem> {
        let page = self.page_address();
        let marked = page.as_ref().is_some_and(|u| self.library.is_marked(u));
        let primary: PrimaryModifier = self.chrome.config().primary;
        let row = |label: &str, command: Command| MenuItem::Row {
            label: label.to_string(),
            keys: keys_of(command, primary),
            command,
            enabled: true,
        };
        vec![
            row(px_brand::ui::NEW_TAB, Command::NewTab),
            row(px_brand::ui::FIND, Command::Find),
            row(px_brand::ui::DOWNLOADS, Command::Downloads),
            MenuItem::Gap,
            MenuItem::Row {
                label: if marked {
                    px_brand::ui::REMOVE_BOOKMARK
                } else {
                    px_brand::ui::ADD_BOOKMARK
                }
                .to_string(),
                keys: keys_of(Command::Bookmark, primary),
                command: Command::Bookmark,
                enabled: page.is_some(),
            },
            row(px_brand::ui::BOOKMARKS, Command::Bookmarks),
            row(px_brand::ui::HISTORY, Command::History),
            MenuItem::Gap,
            MenuItem::Steps {
                label: px_brand::ui::ZOOM.to_string(),
                value: format!("{}%", self.zoom()),
                less: Command::ZoomOut,
                more: Command::ZoomIn,
            },
            MenuItem::Gap,
            row(px_brand::ui::SETTINGS, Command::Settings),
        ]
    }
}
