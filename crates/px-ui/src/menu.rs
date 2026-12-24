//! The menus: a panel with one command to a row, under the overflow button or where the
//! reader presses the page with the second button (ADR 086).
//!
//! The browser says what is in it ([`crate::Chrome::open_menu`]); a row runs the same
//! [`Command`] that its shortcut does.

use crate::geom::{Point, Rect};
use crate::shortcuts::Command;

const W: i32 = 256;
const PAD: i32 = 7;
const ROW: i32 = 34;
const GAP: i32 = 9;
const BUTTON: i32 = 28;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuItem {
    Row {
        label: String,
        /// Its shortcut, as it is shown.
        keys: String,
        command: Command,
        enabled: bool,
    },
    /// A label with a value that two buttons change.
    Steps {
        label: String,
        value: String,
        less: Command,
        more: Command,
    },
    /// A thin line.
    Gap,
}

impl MenuItem {
    fn height(&self) -> i32 {
        match self {
            MenuItem::Gap => GAP,
            _ => ROW,
        }
    }

    fn takes(&self) -> bool {
        match self {
            MenuItem::Gap => false,
            MenuItem::Row { enabled, .. } => *enabled,
            MenuItem::Steps { .. } => true,
        }
    }
}

/// What a press on the menu means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuHit {
    /// Run it and close.
    Run(Command),
    /// Run it and stay.
    Step(Command),
    Nothing,
}

#[derive(Clone, Debug)]
pub struct Menu {
    items: Vec<MenuItem>,
    panel: Rect,
    at: Option<usize>,
    /// It is about what is in the page there.
    here: bool,
}

/// How tall a menu with these items is.
fn height_of(items: &[MenuItem]) -> i32 {
    2 * PAD + items.iter().map(MenuItem::height).sum::<i32>()
}

impl Menu {
    /// Under `button`, inside `window`.
    pub(crate) fn new(items: Vec<MenuItem>, button: Rect, window: Rect) -> Menu {
        let h = height_of(&items);
        let w = W.min(window.w - 16);
        let x = (button.right() - w).max(window.x + 8);
        Menu {
            items,
            panel: Rect::new(x, button.bottom() + 6, w, h),
            at: None,
            here: false,
        }
    }

    /// With a corner at a point of `room`: to the right of it and below, or on the other
    /// side where that has no room.
    pub(crate) fn at_point(items: Vec<MenuItem>, p: Point, room: Rect) -> Menu {
        let h = height_of(&items).min(room.h);
        let w = W.min(room.w);
        let beside = |at: i32, long: i32, from: i32, to: i32| {
            let to = if at + long <= to { at } else { at - long };
            to.max(from)
        };
        let x = beside(p.x, w, room.x, room.right());
        let y = beside(p.y, h, room.y, room.bottom());
        Menu {
            items,
            panel: Rect::new(x, y, w, h),
            at: None,
            here: true,
        }
    }

    /// Whether it is about what is in the page where it was opened.
    #[must_use]
    pub fn is_here(&self) -> bool {
        self.here
    }

    #[must_use]
    pub fn panel(&self) -> Rect {
        self.panel
    }

    /// The items and where each is.
    pub fn rows(&self) -> impl Iterator<Item = (&MenuItem, Rect, bool)> {
        let mut y = self.panel.y + PAD;
        self.items.iter().enumerate().map(move |(i, item)| {
            let h = item.height();
            let r = Rect::new(self.panel.x + PAD, y, self.panel.w - 2 * PAD, h);
            y += h;
            (item, r, self.at == Some(i))
        })
    }

    /// The two buttons of a [`MenuItem::Steps`] row, and the room between them.
    #[must_use]
    pub fn step_parts(row: Rect) -> [Rect; 3] {
        let y = row.y + (row.h - BUTTON) / 2;
        let more = Rect::new(row.right() - 4 - BUTTON, y, BUTTON, BUTTON);
        let value = Rect::new(more.x - 52, row.y, 52, row.h);
        let less = Rect::new(value.x - BUTTON, y, BUTTON, BUTTON);
        [less, value, more]
    }

    /// New words for the same menu, which stays where it is.
    pub(crate) fn set_items(&mut self, items: Vec<MenuItem>) {
        if items.len() == self.items.len() {
            self.items = items;
        }
    }

    pub(crate) fn hover(&mut self, p: Point) {
        let at = self
            .rows()
            .position(|(item, r, _)| item.takes() && r.contains(p));
        self.at = at;
    }

    pub(crate) fn hit(&self, p: Point) -> MenuHit {
        let Some((item, r, _)) = self.rows().find(|(_, r, _)| r.contains(p)) else {
            return MenuHit::Nothing;
        };
        match item {
            MenuItem::Row {
                command,
                enabled: true,
                ..
            } => MenuHit::Run(*command),
            MenuItem::Steps { less, more, .. } => {
                let [l, _, m] = Menu::step_parts(r);
                if l.contains(p) {
                    MenuHit::Step(*less)
                } else if m.contains(p) {
                    MenuHit::Step(*more)
                } else {
                    MenuHit::Nothing
                }
            }
            _ => MenuHit::Nothing,
        }
    }

    /// Mark the next item that can be taken, round the ends.
    pub(crate) fn step(&mut self, back: bool) {
        let n = self.items.len();
        let mut i = self
            .at
            .unwrap_or(if back { 0 } else { n.saturating_sub(1) });
        for _ in 0..n {
            i = if back { i + n - 1 } else { i + 1 } % n;
            if self.items.get(i).is_some_and(MenuItem::takes) {
                self.at = Some(i);
                return;
            }
        }
    }

    /// Enter on the marked item, or an arrow to the side of it.
    pub(crate) fn take(&self, side: Option<bool>) -> MenuHit {
        match (self.at.and_then(|i| self.items.get(i)), side) {
            (Some(MenuItem::Row { command, .. }), None) => MenuHit::Run(*command),
            (Some(MenuItem::Steps { less, more, .. }), Some(right)) => {
                MenuHit::Step(if right { *more } else { *less })
            }
            _ => MenuHit::Nothing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_menu_at_a_point_stays_in_its_room() {
        let row = |label: &str| MenuItem::Row {
            label: label.to_string(),
            keys: String::new(),
            command: Command::Reload,
            enabled: true,
        };
        let room = Rect::new(0, 80, 900, 520);
        let at = |x, y| {
            Menu::at_point(
                vec![row("one"), MenuItem::Gap, row("two")],
                Point { x, y },
                room,
            )
        };
        let h = 2 * PAD + 2 * ROW + GAP;
        assert_eq!(at(10, 100).panel(), Rect::new(10, 100, W, h));
        assert_eq!(at(890, 590).panel(), Rect::new(890 - W, 590 - h, W, h));
        assert_eq!(at(100, 80).panel().y, 80);
        // One with no room anywhere begins where the room does.
        let small = Rect::new(0, 80, 200, 60);
        let menu = Menu::at_point(
            vec![row("one"), row("two")],
            Point { x: 150, y: 120 },
            small,
        );
        assert_eq!(menu.panel(), small);
        assert!(menu.is_here());
    }
}
