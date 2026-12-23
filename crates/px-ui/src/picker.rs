//! The panel in which the reader picks files for a page (ADR 077).
//!
//! It is the window's own, over the page that asked: a page is told what was picked, and
//! nothing of what else there is to pick from, or that anybody looked.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use crate::geom::{Point, Rect};
use crate::input::{AppRequest, Effect, Key, KeyEvent};
use crate::text::{self, TextShaper};

const W: i32 = 560;
const MARGIN: i32 = 14;
const PAD: i32 = 7;
const HEAD: i32 = 42;
const BAR: i32 = 36;
const ROW: i32 = 34;
const BUTTON: i32 = 28;
const LINE: i32 = 18;
const FOOT: i32 = 46;
/// The most rows seen at once.
const SEEN: usize = 12;
/// The size of what is said about the panel and of the sizes of files.
pub const TEXT_SMALL: i32 = 12;
/// How soon a second press has to come to pick a file at once.
const TWICE: Duration = Duration::from_millis(500);
/// How long what is typed goes on looking for one name.
const TYPING: Duration = Duration::from_millis(900);

/// Something in a folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Item {
    pub name: String,
    pub is_folder: bool,
    /// How large it is, as it is shown.
    pub size: String,
}

/// What the panel shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PickerView {
    /// Who asks, and for what.
    pub title: String,
    /// The folder that is open, as it is shown.
    pub folder: String,
    /// What the page gets, or why there is nothing to see.
    pub about: String,
    pub list: Vec<Item>,
    /// Several can be picked.
    pub many: bool,
    /// Whether files of other kinds than the page asks for are listed too; nothing when it
    /// asks for no kind.
    pub every: Option<bool>,
    /// There is a folder around this one.
    pub has_above: bool,
}

/// What the reader does there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PickerAct {
    /// Open the folder around this one.
    Above,
    /// Open the folder with this number.
    Open(usize),
    /// List files of every kind, or only of those that the page asks for.
    Every(bool),
    /// Give the page these.
    Pick(Vec<usize>),
    /// Nothing.
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickerPart {
    Close,
    Above,
    Row(usize),
    Every,
    Pick,
    /// The panel around them.
    Panel,
}

/// Where one row is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowLayout {
    pub index: usize,
    pub row: Rect,
    /// The mark that it is picked, or that it is a folder.
    pub mark: Rect,
    pub name: Rect,
    pub size: Rect,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PickerLayout {
    pub panel: Rect,
    pub title: Rect,
    pub close: Rect,
    pub above: Rect,
    pub folder: Rect,
    pub about: Vec<(Rect, String)>,
    pub rows: Vec<RowLayout>,
    /// How far down the list this is, when it is longer than what is seen.
    pub thumb: Option<Rect>,
    pub every: Rect,
    pub pick: Rect,
}

#[derive(Clone, Debug, Default)]
pub struct Picker {
    open: bool,
    view: PickerView,
    about: Vec<String>,
    first: usize,
    picked: BTreeSet<usize>,
    focus: Option<PickerPart>,
    hover: Option<PickerPart>,
    last: Option<(usize, Instant)>,
    typed: Option<(String, Instant)>,
}

fn width(page: Rect) -> i32 {
    W.min(page.w - 2 * MARGIN).max(0)
}

fn app(act: PickerAct) -> Vec<Effect> {
    vec![Effect::App(AppRequest::Files(act))]
}

fn thumb(rows: &[RowLayout], all: usize) -> Option<Rect> {
    let (top, end) = (rows.first()?, rows.last()?);
    let all = i32::try_from(all).ok().filter(|n| *n > 0)?;
    let first = i32::try_from(top.index).ok()?;
    let seen = i32::try_from(rows.len()).ok().filter(|n| *n < all)?;
    let track = end.row.bottom() - top.row.y;
    let long = (track * seen / all).max(20).min(track);
    let y = top.row.y + (track - long) * first / (all - seen);
    Some(Rect::new(top.row.right() + 2, y, 3, long))
}

impl Picker {
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.open
    }

    #[must_use]
    pub fn focus(&self) -> Option<PickerPart> {
        self.focus
    }

    #[must_use]
    pub fn hover(&self) -> Option<PickerPart> {
        self.hover
    }

    #[must_use]
    pub fn view(&self) -> &PickerView {
        &self.view
    }

    #[must_use]
    pub fn is_picked(&self, index: usize) -> bool {
        self.picked.contains(&index)
    }

    /// Whether there is anything to give.
    #[must_use]
    pub fn can_pick(&self) -> bool {
        !self.picked.is_empty()
    }

    /// Open it with this, or show another folder.
    pub fn set_view(&mut self, view: PickerView, page: Rect, shaper: &dyn TextShaper) {
        let room = width(page) - 4 * PAD;
        *self = Picker {
            open: true,
            about: text::wrap(shaper, &view.about, TEXT_SMALL, room),
            focus: Some(if view.list.is_empty() {
                PickerPart::Close
            } else {
                PickerPart::Row(0)
            }),
            view,
            ..Picker::default()
        };
    }

    /// Put it away. Nobody is told.
    pub fn close(&mut self) {
        *self = Picker::default();
    }

    #[must_use]
    pub fn layout(&self, page: Rect) -> PickerLayout {
        let w = width(page);
        let left = page.x + (page.w - w) / 2;
        let top = page.y + MARGIN;
        let x = left + 2 * PAD;
        let wide = (w - 4 * PAD).max(0);
        let mut y = top + HEAD;
        let about = self
            .about
            .iter()
            .map(|line| {
                let r = Rect::new(x, y, wide, LINE);
                y += LINE;
                (r, line.clone())
            })
            .collect();
        y += 6;
        let above = Rect::new(left + PAD, y + 4, 2 * BUTTON, BUTTON);
        let folder_x = above.right() + 8;
        let folder = Rect::new(
            folder_x,
            y + 4,
            (left + w - 2 * PAD - folder_x).max(0),
            BUTTON,
        );
        y += BAR;
        let room = (page.bottom() - MARGIN - FOOT - y) / ROW;
        let seen = usize::try_from(room).unwrap_or(0).clamp(1, SEEN);
        let rows: Vec<RowLayout> = (self.first..self.view.list.len())
            .take(seen)
            .map(|index| {
                let row = Rect::new(left + PAD, y, (w - 2 * PAD).max(0), ROW);
                y += ROW;
                let size = Rect::new(row.right() - 88, row.y, 80, ROW);
                let name_x = x + 24;
                RowLayout {
                    index,
                    row,
                    mark: Rect::new(x, row.y + (ROW - 16) / 2, 16, 16),
                    name: Rect::new(name_x, row.y, (size.x - 8 - name_x).max(0), ROW),
                    size,
                }
            })
            .collect();
        let thumb = thumb(&rows, self.view.list.len());
        let button = y + (FOOT - 32) / 2;
        let every = if self.view.every.is_some() {
            Rect::new(left + PAD, button, 210, 32)
        } else {
            Rect::default()
        };
        PickerLayout {
            panel: Rect::new(left, top, w, y + FOOT - top),
            title: Rect::new(x, top + 5, (wide - BUTTON - 8).max(0), HEAD - 8),
            close: Rect::new(left + w - 9 - BUTTON, top + 9, BUTTON, BUTTON),
            above,
            folder,
            about,
            rows,
            thumb,
            every,
            pick: Rect::new(left + w - 2 * PAD - 104, button, 104, 32),
        }
    }

    /// The part at a point, when it is there to be seen.
    #[must_use]
    pub fn hit(&self, p: Point, page: Rect) -> Option<PickerPart> {
        if !self.open {
            return None;
        }
        let l = self.layout(page);
        if !l.panel.contains(p) {
            return None;
        }
        let parts = [
            (l.close, PickerPart::Close),
            (l.above, PickerPart::Above),
            (l.every, PickerPart::Every),
            (l.pick, PickerPart::Pick),
        ];
        if let Some((_, part)) = parts.iter().find(|(r, _)| r.contains(p)) {
            return Some(*part);
        }
        let on = l.rows.iter().find(|r| r.row.contains(p));
        Some(on.map_or(PickerPart::Panel, |r| PickerPart::Row(r.index)))
    }

    pub fn set_hover(&mut self, part: Option<PickerPart>) {
        self.hover = part;
    }

    /// Turn the list.
    pub fn wheel(&mut self, down: bool, page: Rect) {
        for _ in 0..3 {
            let last = self.layout(page).rows.last().map(|r| r.index);
            if !down {
                self.first = self.first.saturating_sub(1);
            } else if last.is_some_and(|i| i + 1 < self.view.list.len()) {
                self.first += 1;
            }
        }
    }

    fn is_folder(&self, i: usize) -> bool {
        self.view.list.get(i).is_some_and(|f| f.is_folder)
    }

    /// Mark a file, or take its mark away.
    fn mark(&mut self, i: usize) {
        if i >= self.view.list.len() {
            return;
        }
        let was = self.picked.remove(&i);
        if !self.view.many {
            self.picked.clear();
        }
        if !was {
            self.picked.insert(i);
        }
    }

    pub fn press(&mut self, part: PickerPart) -> Vec<Effect> {
        let before = self.last.take();
        if part != PickerPart::Panel {
            self.focus = Some(part);
        }
        match part {
            PickerPart::Close => {
                self.close();
                app(PickerAct::Cancel)
            }
            PickerPart::Above if self.view.has_above => app(PickerAct::Above),
            PickerPart::Row(i) if self.is_folder(i) => app(PickerAct::Open(i)),
            PickerPart::Row(i) => {
                let twice = before.is_some_and(|(j, at)| i == j && at.elapsed() < TWICE);
                if twice {
                    self.picked.insert(i);
                    return self.give();
                }
                self.mark(i);
                self.last = Some((i, Instant::now()));
                Vec::new()
            }
            PickerPart::Every => app(PickerAct::Every(self.view.every == Some(false))),
            PickerPart::Pick => self.give(),
            PickerPart::Above | PickerPart::Panel => Vec::new(),
        }
    }

    fn give(&mut self) -> Vec<Effect> {
        let picked = std::mem::take(&mut self.picked);
        if picked.is_empty() {
            return Vec::new();
        }
        self.close();
        app(PickerAct::Pick(picked.into_iter().collect()))
    }

    /// A key while the panel is there, which has the keyboard then. Enter opens a folder
    /// and gives a file, the space bar marks one, and letters look for a name.
    pub fn key(&mut self, ev: KeyEvent, page: Rect) -> Vec<Effect> {
        let n = self.view.list.len();
        let at = match self.focus {
            Some(PickerPart::Row(i)) => Some(i),
            _ => None,
        };
        let plain = !ev.mods.ctrl && !ev.mods.alt && !ev.mods.meta;
        match ev.key {
            Key::Escape => return self.press(PickerPart::Close),
            Key::Backspace => return self.press(PickerPart::Above),
            Key::Up if ev.mods.alt => return self.press(PickerPart::Above),
            Key::Enter => match at {
                Some(i) if !self.is_folder(i) => {
                    if self.picked.is_empty() {
                        self.picked.insert(i);
                    }
                    return self.give();
                }
                _ => return self.focus.map(|p| self.press(p)).unwrap_or_default(),
            },
            Key::Char(' ') if self.typed_lately().is_none() => {
                let e = self.focus.map(|p| self.press(p)).unwrap_or_default();
                self.last = None;
                return e;
            }
            Key::Char(c) if plain && n > 0 => self.look_for(c),
            Key::Down if n > 0 => {
                self.focus = Some(PickerPart::Row(at.map_or(0, |i| (i + 1).min(n - 1))));
            }
            Key::Up if n > 0 => {
                self.focus = Some(PickerPart::Row(at.map_or(0, |i| i.saturating_sub(1))));
            }
            Key::Home if n > 0 => self.focus = Some(PickerPart::Row(0)),
            Key::End if n > 0 => self.focus = Some(PickerPart::Row(n - 1)),
            Key::Tab => {
                let mut stops = Vec::new();
                if self.view.has_above {
                    stops.push(PickerPart::Above);
                }
                if n > 0 {
                    stops.push(PickerPart::Row(at.unwrap_or(self.first)));
                }
                if self.view.every.is_some() {
                    stops.push(PickerPart::Every);
                }
                stops.extend([PickerPart::Pick, PickerPart::Close]);
                let now = stops.iter().position(|p| Some(*p) == self.focus);
                let step = if ev.mods.shift { stops.len() - 1 } else { 1 };
                let to = now.map_or(0, |i| (i + step) % stops.len());
                self.focus = stops.get(to).copied();
            }
            _ => {}
        }
        self.reveal(page);
        Vec::new()
    }

    fn typed_lately(&self) -> Option<&str> {
        let (text, at) = self.typed.as_ref()?;
        (at.elapsed() < TYPING).then_some(text.as_str())
    }

    /// Go to the first name that begins with what is typed.
    fn look_for(&mut self, c: char) {
        let mut typed = self.typed_lately().unwrap_or_default().to_string();
        typed.extend(c.to_lowercase());
        let found = self
            .view
            .list
            .iter()
            .position(|f| f.name.to_lowercase().starts_with(&typed));
        if let Some(i) = found {
            self.focus = Some(PickerPart::Row(i));
        }
        self.typed = Some((typed, Instant::now()));
    }

    /// Bring the row that the keyboard is on into view.
    fn reveal(&mut self, page: Rect) {
        let Some(PickerPart::Row(i)) = self.focus else {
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
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;
    use crate::text::testing::Mono;

    const PAGE: Rect = Rect {
        x: 0,
        y: 80,
        w: 900,
        h: 500,
    };

    fn open(many: bool) -> Picker {
        let mut list = vec![Item {
            name: "Holidays".into(),
            is_folder: true,
            size: String::new(),
        }];
        list.extend((0..30).map(|i| Item {
            name: format!("photo {i}.jpg"),
            is_folder: false,
            size: "2 MB".into(),
        }));
        let mut p = Picker::default();
        let view = PickerView {
            list,
            many,
            every: Some(false),
            has_above: true,
            ..PickerView::default()
        };
        p.set_view(view, PAGE, &Mono);
        p
    }

    fn does(e: &[Effect]) -> Option<PickerAct> {
        match e {
            [Effect::App(AppRequest::Files(act))] => Some(act.clone()),
            [] => None,
            other => panic!("{other:?}"),
        }
    }

    fn at(p: &Picker, part: PickerPart) -> Point {
        let l = p.layout(PAGE);
        let r = match part {
            PickerPart::Row(i) => l.rows.iter().find(|r| r.index == i).unwrap().row,
            PickerPart::Every => l.every,
            PickerPart::Pick => l.pick,
            PickerPart::Close => l.close,
            _ => l.above,
        };
        Point {
            x: r.x + r.w / 2,
            y: r.y + r.h / 2,
        }
    }

    fn click(p: &mut Picker, part: PickerPart) -> Option<PickerAct> {
        let hit = p.hit(at(p, part), PAGE);
        assert_eq!(hit, Some(part));
        does(&p.press(part))
    }

    #[test]
    fn one_file_is_marked_and_given() {
        let mut p = open(false);
        assert_eq!(
            click(&mut p, PickerPart::Pick),
            None,
            "there is nothing yet"
        );
        assert_eq!(click(&mut p, PickerPart::Row(0)), Some(PickerAct::Open(0)));
        assert_eq!(click(&mut p, PickerPart::Row(2)), None);
        assert_eq!(click(&mut p, PickerPart::Row(4)), None);
        assert!(p.is_picked(4) && !p.is_picked(2));
        assert_eq!(
            click(&mut p, PickerPart::Pick),
            Some(PickerAct::Pick(vec![4]))
        );
        assert!(!p.is_open());
        let mut p = open(false);
        assert_eq!(click(&mut p, PickerPart::Row(3)), None);
        assert_eq!(
            click(&mut p, PickerPart::Row(3)),
            Some(PickerAct::Pick(vec![3]))
        );
        let mut p = open(false);
        assert_eq!(click(&mut p, PickerPart::Close), Some(PickerAct::Cancel));
    }

    #[test]
    fn several_are_marked_one_after_the_other() {
        let mut p = open(true);
        for i in [5, 2, 7, 2] {
            assert_eq!(click(&mut p, PickerPart::Row(i)), None);
        }
        assert_eq!(
            click(&mut p, PickerPart::Pick),
            Some(PickerAct::Pick(vec![5, 7]))
        );
        let mut p = open(true);
        assert_eq!(
            click(&mut p, PickerPart::Every),
            Some(PickerAct::Every(true))
        );
        assert_eq!(click(&mut p, PickerPart::Above), Some(PickerAct::Above));
    }

    #[test]
    fn it_shows_how_far_down_the_list_it_is() {
        let mut p = open(false);
        let first = p.layout(PAGE).thumb.unwrap();
        assert_eq!(first.y, p.layout(PAGE).rows[0].row.y);
        for _ in 0..20 {
            p.wheel(true, PAGE);
        }
        let l = p.layout(PAGE);
        assert_eq!(l.rows.last().unwrap().index, 30);
        assert_eq!(
            l.thumb.unwrap().bottom(),
            l.rows.last().unwrap().row.bottom()
        );
        let view = PickerView::default();
        p.set_view(view, PAGE, &Mono);
        assert_eq!(p.layout(PAGE).thumb, None);
    }

    #[test]
    fn the_keyboard_does_all_of_it() {
        let mut p = open(true);
        let key = |p: &mut Picker, k| does(&p.key(KeyEvent::new(k), PAGE));
        assert_eq!(key(&mut p, Key::Enter), Some(PickerAct::Open(0)));
        for c in "photo 25".chars() {
            assert_eq!(key(&mut p, Key::Char(c)), None);
        }
        assert_eq!(p.focus(), Some(PickerPart::Row(26)));
        assert!(
            p.layout(PAGE).rows.iter().any(|r| r.index == 26),
            "it is seen"
        );
        assert_eq!(key(&mut p, Key::Enter), Some(PickerAct::Pick(vec![26])));
        let mut p = open(true);
        assert_eq!(key(&mut p, Key::Backspace), Some(PickerAct::Above));
        key(&mut p, Key::End);
        assert_eq!(key(&mut p, Key::Char(' ')), None);
        assert!(p.is_picked(30));
        key(&mut p, Key::Up);
        assert_eq!(key(&mut p, Key::Char(' ')), None);
        for _ in 0..2 {
            key(&mut p, Key::Tab);
        }
        assert_eq!(p.focus(), Some(PickerPart::Pick));
        assert_eq!(key(&mut p, Key::Enter), Some(PickerAct::Pick(vec![29, 30])));
        let mut p = open(true);
        assert_eq!(key(&mut p, Key::Escape), Some(PickerAct::Cancel));
        assert!(!p.is_open());
    }
}
