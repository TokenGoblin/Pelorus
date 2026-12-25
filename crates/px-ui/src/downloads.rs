//! The downloads panel: a list over the bottom right of the page of what is being saved
//! and what has been.
//!
//! The saving is the browser's. It says what there is ([`Downloads::set_rows`]) in words
//! already made, and is told what the reader wants of a row with
//! [`AppRequest::Download`].

use crate::geom::{Point, Rect};
use crate::input::{AppRequest, Effect, Key, KeyEvent};

const W: i32 = 360;
const MARGIN: i32 = 14;
const HEAD: i32 = 42;
const ROW: i32 = 56;
/// A row with a question under it.
const ASKING: i32 = 92;
const PAD: i32 = 8;
const BUTTON: i32 = 28;
const CHOICE_W: i32 = 84;
/// Room for the longest words on one.
const FOLDER_W: i32 = 124;
/// The most rows seen at once; the wheel brings the others.
const SEEN: usize = 5;

/// What can be done with a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadAct {
    /// Give up on it.
    Stop,
    /// Take it out of the list. The file stays.
    Remove,
    /// Give it its name, though it can do harm.
    Keep,
    /// Delete what arrived.
    Discard,
    /// Have the system open it.
    Open,
    /// Have the system show the folder that it is in.
    Folder,
}

/// How a file is getting on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadState {
    /// Arriving: how much of it is here, in thousandths, if its length is known.
    Running(Option<u16>),
    /// Here, and the reader has to say whether to keep it.
    Asking,
    Saved,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadRow {
    pub id: u64,
    pub name: String,
    /// What there is to say about it.
    pub words: String,
    pub state: DownloadState,
    /// It can be shown in its folder, and `Some(true)` opened from here too.
    pub outside: Option<bool>,
}

impl DownloadRow {
    /// What can be done with it, in the order that the keyboard goes through.
    fn acts(&self) -> &'static [DownloadAct] {
        match (self.state, self.outside) {
            (DownloadState::Running(_), _) => &[DownloadAct::Stop],
            (DownloadState::Asking, _) => &[DownloadAct::Discard, DownloadAct::Keep],
            (DownloadState::Saved, Some(true)) => {
                &[DownloadAct::Open, DownloadAct::Folder, DownloadAct::Remove]
            }
            (DownloadState::Saved, Some(false)) => &[DownloadAct::Folder, DownloadAct::Remove],
            _ => &[DownloadAct::Remove],
        }
    }

    fn height(&self) -> i32 {
        if self.acts().len() > 1 { ASKING } else { ROW }
    }
}

/// A place in the panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadPart {
    Close,
    Act(u64, DownloadAct),
    /// The panel around them.
    Panel,
}

/// Where the parts of one row are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowLayout {
    /// Which of the rows.
    pub index: usize,
    pub name: Rect,
    pub words: Rect,
    /// The line that fills up as the file arrives.
    pub bar: Rect,
    pub acts: Vec<(Rect, DownloadAct)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DownloadsLayout {
    pub panel: Rect,
    pub title: Rect,
    pub close: Rect,
    /// Where it says that there is nothing.
    pub empty: Rect,
    pub rows: Vec<RowLayout>,
}

#[derive(Clone, Debug, Default)]
pub struct Downloads {
    open: bool,
    /// What the keyboard is on, while the panel has it.
    focus: Option<DownloadPart>,
    hover: Option<DownloadPart>,
    rows: Vec<DownloadRow>,
    first: usize,
}

impl Downloads {
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.open
    }

    #[must_use]
    pub fn is_focused(&self) -> bool {
        self.focus.is_some()
    }

    #[must_use]
    pub fn focus(&self) -> Option<DownloadPart> {
        self.focus
    }

    #[must_use]
    pub fn hover(&self) -> Option<DownloadPart> {
        self.hover
    }

    #[must_use]
    pub fn rows(&self) -> &[DownloadRow] {
        &self.rows
    }

    /// What is in the list, the newest first.
    pub fn set_rows(&mut self, rows: Vec<DownloadRow>) {
        self.rows = rows;
        self.first = self.first.min(self.rows.len().saturating_sub(1));
        // A row that changed may no longer have what the keyboard was on.
        if let Some(DownloadPart::Act(id, act)) = self.focus
            && !self.acts().any(|p| p == DownloadPart::Act(id, act))
        {
            let same = self
                .acts()
                .find(|p| matches!(p, DownloadPart::Act(i, _) if *i == id));
            self.focus = Some(same.unwrap_or(DownloadPart::Close));
        }
    }

    /// Show it. The keyboard goes to it only when the reader asked.
    pub fn open(&mut self, asked: bool) {
        self.open = true;
        self.first = 0;
        if asked {
            let first = self.acts().next();
            self.focus = first.or(Some(DownloadPart::Close));
        }
    }

    pub fn close(&mut self) {
        self.open = false;
        self.focus = None;
        self.hover = None;
    }

    pub fn blur(&mut self) {
        self.focus = None;
    }

    /// Nothing in it is arriving or waits for an answer.
    #[must_use]
    pub fn is_over(&self) -> bool {
        self.rows
            .iter()
            .all(|r| matches!(r.state, DownloadState::Saved | DownloadState::Failed))
    }

    #[must_use]
    pub fn layout(&self, page: Rect) -> DownloadsLayout {
        let w = W.min(page.w - 2 * MARGIN).max(0);
        let room = page.h - 2 * MARGIN - HEAD - PAD;
        let (mut tall, mut seen) = (0, 0);
        for r in self.rows.iter().skip(self.first).take(SEEN) {
            if tall + r.height() > room && seen > 0 {
                break;
            }
            tall += r.height();
            seen += 1;
        }
        let list = if self.rows.is_empty() { ROW } else { tall };
        let h = HEAD + list + PAD;
        let panel = Rect::new(page.right() - MARGIN - w, page.bottom() - MARGIN - h, w, h);
        let x = panel.x + 16;
        let button = |y: i32| Rect::new(panel.right() - 9 - BUTTON, y, BUTTON, BUTTON);
        let mut y = panel.y + HEAD;
        let rows = self
            .rows
            .iter()
            .enumerate()
            .skip(self.first)
            .take(seen)
            .map(|(index, r)| {
                let top = y;
                y += r.height();
                let side = button(top + 12);
                let right = side.x - 8;
                let mut at = x;
                let place = |act: &DownloadAct| {
                    let w = match act {
                        DownloadAct::Stop | DownloadAct::Remove => return (side, *act),
                        DownloadAct::Folder => FOLDER_W,
                        _ => CHOICE_W,
                    };
                    let here = Rect::new(at, top + 54, w, BUTTON);
                    at += w + 8;
                    (here, *act)
                };
                let acts = r.acts().iter().map(place).collect();
                RowLayout {
                    index,
                    name: Rect::new(x, top + 6, (right - x).max(0), 20),
                    words: Rect::new(x, top + 25, (right - x).max(0), 18),
                    bar: Rect::new(x, top + 47, (right - x).max(0), 3),
                    acts,
                }
            })
            .collect();
        DownloadsLayout {
            panel,
            title: Rect::new(x, panel.y, w - 32 - BUTTON, HEAD),
            close: button(panel.y + 8),
            empty: Rect::new(x, panel.y + HEAD, w - 32, ROW),
            rows,
        }
    }

    /// The part at a point, when it is there to be seen.
    #[must_use]
    pub fn hit(&self, p: Point, page: Rect) -> Option<DownloadPart> {
        if !self.open {
            return None;
        }
        let l = self.layout(page);
        if !l.panel.contains(p) {
            return None;
        }
        if l.close.contains(p) {
            return Some(DownloadPart::Close);
        }
        let act = l.rows.iter().find_map(|r| {
            let id = self.rows.get(r.index)?.id;
            let (_, act) = r.acts.iter().find(|(at, _)| at.contains(p))?;
            Some(DownloadPart::Act(id, *act))
        });
        Some(act.unwrap_or(DownloadPart::Panel))
    }

    pub fn set_hover(&mut self, part: Option<DownloadPart>) {
        self.hover = part;
    }

    /// Turn the list by one row.
    pub fn wheel(&mut self, down: bool, page: Rect) {
        if !down {
            self.first = self.first.saturating_sub(1);
        } else if self
            .layout(page)
            .rows
            .last()
            .is_some_and(|r| r.index + 1 < self.rows.len())
        {
            self.first += 1;
        }
    }

    /// Everything that can be pressed, in the order the keyboard goes through it.
    fn acts(&self) -> impl Iterator<Item = DownloadPart> {
        self.rows
            .iter()
            .flat_map(|r| {
                let acts = r.acts().iter();
                acts.map(|a| DownloadPart::Act(r.id, *a))
            })
            .chain([DownloadPart::Close])
    }

    pub fn press(&mut self, part: DownloadPart) -> Vec<Effect> {
        match part {
            DownloadPart::Close => {
                self.close();
                Vec::new()
            }
            DownloadPart::Act(id, act) => {
                vec![Effect::App(AppRequest::Download { id, act })]
            }
            DownloadPart::Panel => Vec::new(),
        }
    }

    /// A key while the panel has the keyboard.
    pub fn key(&mut self, ev: KeyEvent, page: Rect) -> Vec<Effect> {
        let back = match ev.key {
            Key::Escape => {
                self.close();
                return Vec::new();
            }
            Key::Enter | Key::Char(' ') => {
                return self.focus.map(|p| self.press(p)).unwrap_or_default();
            }
            Key::Tab => ev.mods.shift,
            Key::Up | Key::Left => true,
            Key::Down | Key::Right => false,
            _ => return Vec::new(),
        };
        let all: Vec<DownloadPart> = self.acts().collect();
        let at = all.iter().position(|p| Some(*p) == self.focus).unwrap_or(0);
        let to = if back {
            at.checked_sub(1).unwrap_or(all.len() - 1)
        } else {
            (at + 1) % all.len()
        };
        self.focus = all.get(to).copied();
        self.reveal(page);
        Vec::new()
    }

    /// Bring the row that the keyboard is on into view.
    fn reveal(&mut self, page: Rect) {
        let Some(DownloadPart::Act(id, _)) = self.focus else {
            return;
        };
        let Some(i) = self.rows.iter().position(|r| r.id == id) else {
            return;
        };
        self.first = self.first.min(i);
        while self.first < i && !self.layout(page).rows.iter().any(|r| r.index == i) {
            self.first += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: Rect = Rect {
        x: 0,
        y: 88,
        w: 900,
        h: 480,
    };

    fn row(id: u64, state: DownloadState) -> DownloadRow {
        DownloadRow {
            id,
            name: format!("{id}.zip"),
            words: String::new(),
            state,
            outside: None,
        }
    }

    fn with(states: &[DownloadState]) -> Downloads {
        let mut d = Downloads::default();
        d.set_rows((1..).zip(states).map(|(i, s)| row(i, *s)).collect());
        d.open(true);
        d
    }

    fn press(k: Key) -> KeyEvent {
        KeyEvent::new(k)
    }

    #[test]
    fn each_row_offers_what_can_be_done_with_it() {
        use DownloadState::*;
        let d = with(&[Running(Some(500)), Asking, Saved]);
        let l = d.layout(PAGE);
        let at = |r: usize, a: usize| d.hit(l.rows[r].acts[a].0.center(), PAGE);
        assert_eq!(at(0, 0), Some(DownloadPart::Act(1, DownloadAct::Stop)));
        assert_eq!(at(1, 0), Some(DownloadPart::Act(2, DownloadAct::Discard)));
        assert_eq!(at(1, 1), Some(DownloadPart::Act(2, DownloadAct::Keep)));
        assert_eq!(at(2, 0), Some(DownloadPart::Act(3, DownloadAct::Remove)));
        assert_eq!(d.hit(l.close.center(), PAGE), Some(DownloadPart::Close));
        assert_eq!(d.hit(l.title.center(), PAGE), Some(DownloadPart::Panel));
        assert_eq!(d.hit(Point { x: 1, y: 90 }, PAGE), None);
        assert!(PAGE.contains(Point {
            x: l.panel.x,
            y: l.panel.y
        }));
    }

    #[test]
    fn a_saved_file_is_opened_or_shown_by_the_system() {
        let mut d = Downloads::default();
        let mut rows = vec![row(1, DownloadState::Saved), row(2, DownloadState::Saved)];
        (rows[0].outside, rows[1].outside) = (Some(true), Some(false));
        d.set_rows(rows);
        d.open(true);
        let l = d.layout(PAGE);
        let acts = |r: usize| l.rows[r].acts.iter().map(|a| a.1).collect::<Vec<_>>();
        use DownloadAct::{Folder, Open, Remove};
        assert_eq!(
            (acts(0), acts(1)),
            (vec![Open, Folder, Remove], vec![Folder, Remove])
        );
        for r in &l.rows {
            for (at, act) in &r.acts {
                let id = d.rows()[r.index].id;
                assert_eq!(d.hit(at.center(), PAGE), Some(DownloadPart::Act(id, *act)));
                assert!(at.right() < l.panel.right());
            }
        }
        assert!(l.rows[0].acts[0].0.bottom() < l.rows[1].name.y);
        let act = Open;
        assert_eq!(
            d.key(press(Key::Enter), PAGE),
            vec![Effect::App(AppRequest::Download { id: 1, act })]
        );
    }

    #[test]
    fn the_keyboard_goes_round_and_comes_out() {
        let mut d = with(&[DownloadState::Asking, DownloadState::Saved]);
        // It starts on what does no harm.
        assert_eq!(d.focus(), Some(DownloadPart::Act(1, DownloadAct::Discard)));
        d.key(press(Key::Down), PAGE);
        assert_eq!(
            d.key(press(Key::Enter), PAGE),
            vec![Effect::App(AppRequest::Download {
                id: 1,
                act: DownloadAct::Keep
            })]
        );
        // The answer changes the row, and the keyboard stays on it.
        d.set_rows(vec![
            row(1, DownloadState::Saved),
            row(2, DownloadState::Saved),
        ]);
        assert_eq!(d.focus(), Some(DownloadPart::Act(1, DownloadAct::Remove)));
        d.key(press(Key::Up), PAGE);
        assert_eq!(d.focus(), Some(DownloadPart::Close));
        d.key(press(Key::Enter), PAGE);
        assert!(!d.is_open() && !d.is_focused());
    }

    #[test]
    fn a_long_list_turns() {
        let mut d = with(&[DownloadState::Saved; 9]);
        let seen =
            |d: &Downloads| -> Vec<usize> { d.layout(PAGE).rows.iter().map(|r| r.index).collect() };
        assert_eq!(seen(&d), [0, 1, 2, 3, 4]);
        for _ in 0..20 {
            d.wheel(true, PAGE);
        }
        assert_eq!(seen(&d), [4, 5, 6, 7, 8]);
        d.wheel(false, PAGE);
        assert_eq!(seen(&d), [3, 4, 5, 6, 7]);
        d.open(true);
        for _ in 0..7 {
            d.key(press(Key::Down), PAGE);
        }
        assert!(seen(&d).contains(&7));
        // In a window with no room there is still one.
        let low = Rect { h: 60, ..PAGE };
        assert_eq!(d.layout(low).rows.len(), 1);
    }
}
