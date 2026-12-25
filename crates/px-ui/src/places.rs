//! Places to go: the panel that lists bookmarks and history, and what is offered under
//! the address field while something is typed in it.
//!
//! What they hold is the browser's, which looks through its own lists and nothing else:
//! what is typed goes nowhere until it is entered (invariant 4).

use crate::geom::{Point, Rect};
use crate::input::{AppRequest, Effect, Key, KeyEvent};
use crate::layout;
use crate::text::{self, TextShaper};

const W: i32 = 420;
const MARGIN: i32 = 14;
const HEAD: i32 = 46;
const PAD: i32 = 7;
const ROW: i32 = 46;
const BUTTON: i32 = 28;
const LINE: i32 = 18;
const FOOT: i32 = 40;
/// The line that says how long ago what is under it was.
const HEADING: i32 = 26;
/// The most rows seen at once; the wheel brings the others.
const SEEN: usize = 8;
/// The size of an address, and of what is said about a list.
pub const TEXT_SMALL: i32 = 12;
/// The most that is offered under the address field.
pub const OFFERED: usize = 6;
const OFFER_ROW: i32 = 34;

/// Which list the panel shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlacesTab {
    #[default]
    Bookmarks,
    History,
}

/// Somewhere to go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub url: String,
    pub title: String,
}

impl Place {
    /// What to call it: its title, or its address if it has none.
    #[must_use]
    pub fn name(&self) -> &str {
        if self.title.is_empty() {
            &self.url
        } else {
            &self.title
        }
    }
}

/// How far back something goes, in steps that need no calendar: the browser knows how long
/// ago a visit was, and not where the reader's days begin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Past {
    Hour,
    Day,
    Week,
    /// Further than that, or all of it.
    All,
}

impl Past {
    /// Which it is after so many seconds.
    #[must_use]
    pub fn of(seconds: u64) -> Past {
        const HOUR: u64 = 60 * 60;
        match seconds {
            0..=HOUR => Past::Hour,
            s if s <= 24 * HOUR => Past::Day,
            s if s <= 7 * 24 * HOUR => Past::Week,
            _ => Past::All,
        }
    }

    /// The line above what is that long ago.
    #[must_use]
    pub fn words(self) -> &'static str {
        match self {
            Past::Hour => px_brand::ui::WITHIN_AN_HOUR,
            Past::Day => px_brand::ui::WITHIN_A_DAY,
            Past::Week => px_brand::ui::WITHIN_A_WEEK,
            Past::All => px_brand::ui::LONGER_AGO,
        }
    }
}

/// What the buttons under a list do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FootAct {
    /// Take bookmarks from a file that another browser wrote.
    Import,
    /// Have them as they were before that.
    Undo,
    /// Put the bookmarks in a file that another browser reads.
    Export,
    /// Take what is no longer ago than this out of the history.
    Forget(Past),
}

impl FootAct {
    #[must_use]
    pub fn words(self) -> &'static str {
        match self {
            FootAct::Import => px_brand::ui::IMPORT_BOOKMARKS,
            FootAct::Undo => px_brand::ui::UNDO_IMPORT,
            FootAct::Export => px_brand::ui::EXPORT_BOOKMARKS,
            FootAct::Forget(Past::Hour) => px_brand::ui::FORGET_HOUR,
            FootAct::Forget(Past::Day) => px_brand::ui::FORGET_DAY,
            FootAct::Forget(Past::Week) => px_brand::ui::FORGET_WEEK,
            FootAct::Forget(Past::All) => px_brand::ui::FORGET_ALL,
        }
    }
}

/// What a list holds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlacesView {
    pub tab: PlacesTab,
    /// The newest first.
    pub list: Vec<Place>,
    /// Which of the list is the first that is so long ago, in the order of the list.
    pub ages: Vec<(usize, Past)>,
    /// Where it is kept, or why there is nothing in it.
    pub about: String,
    /// The buttons under it.
    pub foot: Vec<FootAct>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlacesPart {
    Tab(PlacesTab),
    Close,
    /// Go to the one with this number.
    Go(usize),
    /// Take it out of the list.
    Forget(usize),
    /// A button under the list.
    Foot(FootAct),
    /// The panel around them.
    Panel,
}

/// Where the parts of one row are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaceLayout {
    /// Which of the list.
    pub index: usize,
    pub row: Rect,
    pub title: Rect,
    pub address: Rect,
    pub forget: Rect,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlacesLayout {
    pub panel: Rect,
    pub tabs: [(Rect, PlacesTab); 2],
    pub close: Rect,
    pub about: Vec<(Rect, String)>,
    pub rows: Vec<PlaceLayout>,
    /// How long ago those under each line were.
    pub ages: Vec<(Rect, Past)>,
    /// The buttons under the list.
    pub foot: Vec<(Rect, FootAct)>,
}

#[derive(Clone, Debug, Default)]
pub struct Places {
    open: bool,
    view: PlacesView,
    about: Vec<String>,
    /// How wide the words on the buttons under the list are.
    words: Vec<i32>,
    first: usize,
    focus: Option<PlacesPart>,
    hover: Option<PlacesPart>,
}

fn width(page: Rect) -> i32 {
    W.min(page.w - 2 * MARGIN).max(0)
}

impl Places {
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.open
    }

    #[must_use]
    pub fn is_focused(&self) -> bool {
        self.focus.is_some()
    }

    #[must_use]
    pub fn focus(&self) -> Option<PlacesPart> {
        self.focus
    }

    #[must_use]
    pub fn hover(&self) -> Option<PlacesPart> {
        self.hover
    }

    #[must_use]
    pub fn view(&self) -> &PlacesView {
        &self.view
    }

    /// Open it with this, or say how it is now.
    pub fn set_view(&mut self, view: PlacesView, page: Rect, shaper: &dyn TextShaper) {
        let room = width(page) - 4 * PAD;
        self.about = text::wrap(shaper, &view.about, TEXT_SMALL, room);
        let wide = |act: &FootAct| {
            let words = shaper.shape(act.words(), layout::TEXT_CHROME).width;
            words / text::AU_PER_PX
        };
        self.words = view.foot.iter().map(wide).collect();
        if !self.open || view.tab != self.view.tab {
            self.first = 0;
            self.focus = Some(if view.list.is_empty() {
                PlacesPart::Tab(view.tab)
            } else {
                PlacesPart::Go(0)
            });
        }
        self.open = true;
        self.view = view;
        let last = self.view.list.len().saturating_sub(1);
        self.first = self.first.min(last);
        if let Some(PlacesPart::Go(i) | PlacesPart::Forget(i)) = self.focus
            && i > last
        {
            self.focus = Some(PlacesPart::Go(last));
        }
        if self.view.list.is_empty()
            && !matches!(
                self.focus,
                None | Some(PlacesPart::Close | PlacesPart::Foot(_))
            )
        {
            self.focus = Some(PlacesPart::Tab(self.view.tab));
        }
        // The button that was pressed may be another one now.
        if let Some(PlacesPart::Foot(act)) = self.focus
            && !self.view.foot.contains(&act)
        {
            let first = self.view.foot.first().copied();
            self.focus = Some(first.map_or(PlacesPart::Tab(self.view.tab), PlacesPart::Foot));
        }
    }

    pub fn close(&mut self) {
        *self = Places::default();
    }

    #[must_use]
    pub fn layout(&self, page: Rect) -> PlacesLayout {
        let w = width(page);
        let left = page.right() - MARGIN - w;
        let top = page.y + MARGIN;
        let x = left + 2 * PAD;
        let mut y = top + HEAD;
        let about = self
            .about
            .iter()
            .map(|line| {
                let r = Rect::new(x, y, (w - 4 * PAD).max(0), LINE);
                y += LINE;
                (r, line.clone())
            })
            .collect();
        y += 6;
        let list = &self.view.list;
        let foot = if self.view.foot.is_empty() { 0 } else { FOOT };
        let last = page.bottom() - MARGIN - PAD - foot;
        let mut ages: Vec<(Rect, Past)> = Vec::new();
        let rows: Vec<PlaceLayout> = (self.first..list.len())
            .take(SEEN)
            .map_while(|index| {
                // The first one in sight has its line too, or nobody would know.
                let mut of = self.view.ages.iter().rev();
                let age = of.find(|(from, _)| *from <= index).map(|(_, age)| *age);
                let new = age.filter(|a| ages.last().is_none_or(|(_, b)| a != b));
                let line = if new.is_some() { HEADING } else { 0 };
                if index > self.first && y + line + ROW > last {
                    return None;
                }
                if let Some(age) = new {
                    ages.push((Rect::new(x, y, (w - 4 * PAD).max(0), HEADING), age));
                    y += HEADING;
                }
                let row = Rect::new(left + PAD, y, (w - 2 * PAD).max(0), ROW);
                y += ROW;
                let forget = Rect::new(
                    row.right() - 6 - BUTTON,
                    row.y + (ROW - BUTTON) / 2,
                    BUTTON,
                    BUTTON,
                );
                let wide = (forget.x - 8 - x).max(0);
                Some(PlaceLayout {
                    index,
                    row,
                    title: Rect::new(x, row.y + 4, wide, 20),
                    address: Rect::new(x, row.y + 23, wide, 18),
                    forget,
                })
            })
            .collect();
        let mut at = x;
        let buttons = self.view.foot.iter().zip(&self.words).map(|(act, wide)| {
            let room = (left + w - 2 * PAD - at).max(0);
            let r = Rect::new(at, y + 6, (wide + 24).min(room), BUTTON);
            at += r.w + PAD;
            (r, *act)
        });
        let buttons = buttons.collect();
        y += foot;
        let tab = |n: i32| Rect::new(left + PAD + n * 100, top + PAD, 96, 32);
        PlacesLayout {
            panel: Rect::new(left, top, w, y + PAD - top),
            tabs: [(tab(0), PlacesTab::Bookmarks), (tab(1), PlacesTab::History)],
            close: Rect::new(left + w - 9 - BUTTON, top + 9, BUTTON, BUTTON),
            about,
            rows,
            ages,
            foot: buttons,
        }
    }

    /// The part at a point, when it is there to be seen.
    #[must_use]
    pub fn hit(&self, p: Point, page: Rect) -> Option<PlacesPart> {
        if !self.open {
            return None;
        }
        let l = self.layout(page);
        if !l.panel.contains(p) {
            return None;
        }
        if l.close.contains(p) {
            return Some(PlacesPart::Close);
        }
        if let Some((_, act)) = l.foot.iter().find(|(r, _)| r.contains(p)) {
            return Some(PlacesPart::Foot(*act));
        }
        if let Some((_, tab)) = l.tabs.iter().find(|(r, _)| r.contains(p)) {
            return Some(PlacesPart::Tab(*tab));
        }
        let on = l.rows.iter().find(|r| r.row.contains(p));
        Some(on.map_or(PlacesPart::Panel, |r| {
            if r.forget.contains(p) {
                PlacesPart::Forget(r.index)
            } else {
                PlacesPart::Go(r.index)
            }
        }))
    }

    pub fn set_hover(&mut self, part: Option<PlacesPart>) {
        self.hover = part;
    }

    /// Turn the list.
    pub fn wheel(&mut self, down: bool, page: Rect) {
        let more = |s: &Places| {
            let l = s.layout(page);
            l.rows
                .last()
                .is_some_and(|r| r.index + 1 < s.view.list.len())
        };
        for _ in 0..2 {
            if !down {
                self.first = self.first.saturating_sub(1);
            } else if more(self) {
                self.first += 1;
            }
        }
    }

    pub fn press(&mut self, part: PlacesPart) -> Vec<Effect> {
        let place = |i: usize| self.view.list.get(i).map(|p| p.url.clone());
        match part {
            PlacesPart::Close => {
                self.close();
                Vec::new()
            }
            PlacesPart::Tab(tab) => {
                self.focus = Some(part);
                vec![Effect::App(AppRequest::OpenPlaces(tab))]
            }
            PlacesPart::Go(i) => {
                let url = place(i);
                self.close();
                url.map(|u| vec![Effect::App(AppRequest::Navigate(u))])
                    .unwrap_or_default()
            }
            PlacesPart::Forget(i) => place(i)
                .map(|url| {
                    vec![Effect::App(AppRequest::ForgetPlace {
                        tab: self.view.tab,
                        url,
                    })]
                })
                .unwrap_or_default(),
            PlacesPart::Foot(act) => vec![Effect::App(match act {
                FootAct::Import => AppRequest::ImportBookmarks,
                FootAct::Undo => AppRequest::UndoImport,
                FootAct::Export => AppRequest::ExportBookmarks,
                FootAct::Forget(past) => AppRequest::ForgetHistory(past),
            })],
            PlacesPart::Panel => Vec::new(),
        }
    }

    /// A key while the panel has the keyboard. Up and down go through the list, Tab from
    /// one kind of thing to the next, and Delete takes a row out.
    pub fn key(&mut self, ev: KeyEvent, page: Rect) -> Vec<Effect> {
        let n = self.view.list.len();
        let at = match self.focus {
            Some(PlacesPart::Go(i) | PlacesPart::Forget(i)) => Some(i),
            _ => None,
        };
        match ev.key {
            Key::Escape => self.close(),
            Key::Enter | Key::Char(' ') => {
                return self.focus.map(|p| self.press(p)).unwrap_or_default();
            }
            Key::Delete => {
                return at
                    .map(|i| self.press(PlacesPart::Forget(i)))
                    .unwrap_or_default();
            }
            Key::Down if n > 0 => {
                self.focus = Some(PlacesPart::Go(at.map_or(0, |i| (i + 1).min(n - 1))));
            }
            Key::Up if n > 0 => {
                self.focus = Some(PlacesPart::Go(at.map_or(0, |i| i.saturating_sub(1))));
            }
            Key::Left | Key::Right => {
                let other = match self.view.tab {
                    PlacesTab::Bookmarks => PlacesTab::History,
                    PlacesTab::History => PlacesTab::Bookmarks,
                };
                return self.press(PlacesPart::Tab(other));
            }
            Key::Tab => {
                let mut stops = vec![PlacesPart::Tab(self.view.tab)];
                if n > 0 {
                    let i = at.unwrap_or(self.first);
                    stops.extend([PlacesPart::Go(i), PlacesPart::Forget(i)]);
                }
                stops.extend(self.view.foot.iter().map(|act| PlacesPart::Foot(*act)));
                stops.push(PlacesPart::Close);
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

    /// Bring the row that the keyboard is on into view.
    fn reveal(&mut self, page: Rect) {
        let Some(PlacesPart::Go(i) | PlacesPart::Forget(i)) = self.focus else {
            return;
        };
        self.first = self.first.min(i);
        while self.first < i && !self.layout(page).rows.iter().any(|r| r.index == i) {
            self.first += 1;
        }
    }
}

/// What is offered for what is typed.
#[derive(Clone, Debug, Default)]
pub struct Offers {
    list: Vec<Place>,
    /// The one the keyboard or the pointer is on.
    at: Option<usize>,
}

impl Offers {
    pub fn set(&mut self, mut list: Vec<Place>) {
        list.truncate(OFFERED);
        self.at = None;
        self.list = list;
    }

    #[must_use]
    pub fn list(&self) -> &[Place] {
        &self.list
    }

    #[must_use]
    pub fn at(&self) -> Option<usize> {
        self.at
    }

    /// The panel under `field`, and a row for each.
    #[must_use]
    pub fn layout(&self, field: Rect) -> (Rect, Vec<Rect>) {
        if self.list.is_empty() {
            return (Rect::default(), Vec::new());
        }
        let mut y = field.bottom() + 6 + PAD;
        let rows: Vec<Rect> = self
            .list
            .iter()
            .map(|_| {
                let r = Rect::new(field.x + PAD, y, (field.w - 2 * PAD).max(0), OFFER_ROW);
                y += OFFER_ROW;
                r
            })
            .collect();
        let top = field.bottom() + 6;
        (Rect::new(field.x, top, field.w, y + PAD - top), rows)
    }

    /// Whether a point is on the panel, and the row there.
    #[must_use]
    pub fn hit(&self, p: Point, field: Rect) -> Option<Option<usize>> {
        let (panel, rows) = self.layout(field);
        panel
            .contains(p)
            .then(|| rows.iter().position(|r| r.contains(p)))
    }

    pub fn mark(&mut self, at: Option<usize>) {
        self.at = at.filter(|i| *i < self.list.len());
    }

    /// Up and down go round through the offers and what was typed.
    pub fn step(&mut self, back: bool) {
        let n = self.list.len();
        self.at = match (self.at, back) {
            (None, false) => Some(0),
            (None, true) => n.checked_sub(1),
            (Some(i), false) => Some(i + 1),
            (Some(i), true) => i.checked_sub(1),
        }
        .filter(|i| *i < n);
    }

    /// The address of the one that is marked.
    #[must_use]
    pub fn chosen(&self) -> Option<&str> {
        Some(self.list.get(self.at?)?.url.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::testing::Mono;

    const PAGE: Rect = Rect {
        x: 0,
        y: 88,
        w: 900,
        h: 480,
    };

    fn view(tab: PlacesTab, n: usize) -> PlacesView {
        PlacesView {
            tab,
            list: (0..n)
                .map(|i| Place {
                    url: format!("https://{i}.example/"),
                    title: format!("Place {i}"),
                })
                .collect(),
            ages: match tab {
                PlacesTab::Bookmarks => Vec::new(),
                PlacesTab::History => vec![(0, Past::Hour), (2, Past::Week), (12, Past::All)],
            },
            about: "Where these are kept.".into(),
            foot: match tab {
                PlacesTab::Bookmarks => vec![FootAct::Import, FootAct::Export],
                PlacesTab::History if n > 0 => {
                    vec![FootAct::Forget(Past::All), FootAct::Forget(Past::Hour)]
                }
                PlacesTab::History => Vec::new(),
            },
        }
    }

    fn open(tab: PlacesTab, n: usize) -> Places {
        let mut p = Places::default();
        p.set_view(view(tab, n), PAGE, &Mono);
        p
    }

    fn key(p: &mut Places, k: Key) -> Vec<Effect> {
        p.key(KeyEvent::new(k), PAGE)
    }

    #[test]
    fn a_row_goes_there_and_its_button_forgets_it() {
        let mut p = open(PlacesTab::Bookmarks, 3);
        let l = p.layout(PAGE);
        assert_eq!(
            p.hit(l.rows[1].title.center(), PAGE),
            Some(PlacesPart::Go(1))
        );
        assert_eq!(
            p.hit(l.rows[1].forget.center(), PAGE),
            Some(PlacesPart::Forget(1))
        );
        assert_eq!(
            p.press(PlacesPart::Forget(1)),
            vec![Effect::App(AppRequest::ForgetPlace {
                tab: PlacesTab::Bookmarks,
                url: "https://1.example/".into()
            })]
        );
        assert!(p.is_open());
        assert_eq!(
            p.press(PlacesPart::Go(2)),
            vec![Effect::App(AppRequest::Navigate(
                "https://2.example/".into()
            ))]
        );
        assert!(!p.is_open());
    }

    #[test]
    fn the_keyboard_reaches_every_row_and_every_button() {
        let mut p = open(PlacesTab::History, 30);
        assert_eq!(p.focus(), Some(PlacesPart::Go(0)));
        for _ in 0..40 {
            key(&mut p, Key::Down);
        }
        assert_eq!(p.focus(), Some(PlacesPart::Go(29)));
        assert!(p.layout(PAGE).rows.iter().any(|r| r.index == 29));
        let l = p.layout(PAGE);
        assert!(l.panel.bottom() <= PAGE.bottom(), "{:?}", l.panel);
        key(&mut p, Key::Tab);
        assert_eq!(p.focus(), Some(PlacesPart::Forget(29)));
        key(&mut p, Key::Tab);
        assert_eq!(
            key(&mut p, Key::Enter),
            vec![Effect::App(AppRequest::ForgetHistory(Past::All))]
        );
        // What is left keeps the keyboard somewhere that is there.
        p.set_view(view(PlacesTab::History, 0), PAGE, &Mono);
        assert_eq!(p.focus(), Some(PlacesPart::Tab(PlacesTab::History)));
        assert_eq!(
            key(&mut p, Key::Right),
            vec![Effect::App(AppRequest::OpenPlaces(PlacesTab::Bookmarks))]
        );
        key(&mut p, Key::Escape);
        assert!(!p.is_open());
    }

    #[test]
    fn a_line_says_how_long_ago_what_is_under_it_was() {
        let mut p = open(PlacesTab::History, 30);
        let l = p.layout(PAGE);
        let said: Vec<Past> = l.ages.iter().map(|(_, a)| *a).collect();
        assert_eq!(said, [Past::Hour, Past::Week]);
        assert_eq!(l.ages[0].0.bottom(), l.rows[0].row.y);
        assert_eq!(l.rows[1].row.bottom(), l.ages[1].0.y);
        assert_eq!(l.ages[1].0.bottom(), l.rows[2].row.y);
        assert_eq!(p.hit(l.ages[1].0.center(), PAGE), Some(PlacesPart::Panel));
        assert!(l.panel.bottom() <= PAGE.bottom(), "{:?}", l.panel);
        // Also when the first of them is out of sight.
        for _ in 0..5 {
            key(&mut p, Key::Down);
        }
        p.wheel(true, PAGE);
        p.wheel(true, PAGE);
        let l = p.layout(PAGE);
        assert_eq!((l.rows[0].index, l.ages.len()), (4, 1));
        assert_eq!(l.ages[0].1, Past::Week);
        for (seconds, past) in [
            (0, Past::Hour),
            (3601, Past::Day),
            (90_000, Past::Week),
            (700_000, Past::All),
        ] {
            assert_eq!(Past::of(seconds), past);
        }
    }

    #[test]
    fn the_buttons_under_the_bookmarks_are_there_without_any() {
        let mut p = open(PlacesTab::Bookmarks, 0);
        let l = p.layout(PAGE);
        assert!(l.foot[0].0.right() < l.foot[1].0.x && l.foot[1].0.right() < l.panel.right());
        assert!(l.foot[1].0.bottom() < l.panel.bottom());
        assert_eq!(
            p.hit(l.foot[1].0.center(), PAGE),
            Some(PlacesPart::Foot(FootAct::Export))
        );
        assert_eq!(p.focus(), Some(PlacesPart::Tab(PlacesTab::Bookmarks)));
        key(&mut p, Key::Tab);
        assert_eq!(
            key(&mut p, Key::Enter),
            vec![Effect::App(AppRequest::ImportBookmarks)]
        );
        // The button is another one after that, and has the keyboard.
        let mut now = view(PlacesTab::Bookmarks, 3);
        now.foot = vec![FootAct::Undo, FootAct::Export];
        p.set_view(now, PAGE, &Mono);
        assert_eq!(p.focus(), Some(PlacesPart::Foot(FootAct::Undo)));
        assert_eq!(
            key(&mut p, Key::Enter),
            vec![Effect::App(AppRequest::UndoImport)]
        );
    }

    #[test]
    fn offers_go_round_through_what_was_typed() {
        let mut o = Offers::default();
        o.step(false);
        assert_eq!(o.chosen(), None);
        o.set(view(PlacesTab::History, 9).list);
        assert_eq!(o.list().len(), OFFERED);
        o.step(false);
        assert_eq!(o.chosen(), Some("https://0.example/"));
        o.step(true);
        assert_eq!(o.chosen(), None);
        o.step(true);
        assert_eq!(o.chosen(), Some("https://5.example/"));
        o.step(false);
        assert_eq!(o.chosen(), None);
        let field = Rect::new(150, 50, 600, 34);
        let (panel, rows) = o.layout(field);
        assert_eq!(o.hit(rows[2].center(), field), Some(Some(2)));
        assert_eq!(
            o.hit(
                Point {
                    x: panel.x,
                    y: panel.y
                },
                field
            ),
            Some(None)
        );
        assert_eq!(o.hit(field.center(), field), None);
    }
}
