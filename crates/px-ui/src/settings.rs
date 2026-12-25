//! The settings panel: what the reader can choose, over the top right of the page.
//!
//! Each choice is a switch with a sentence or two on what it does, for better and for
//! worse, that are there before it is touched and do not change with it. The switches
//! stand as they are until the reader moves one: nothing here asks, reminds or
//! recommends (ADR 055). The browser says what they are ([`Settings::set_rows`]) and is
//! told of a press with [`AppRequest::Set`].

use crate::geom::{Point, Rect};
use crate::input::{AppRequest, Effect, Key, KeyEvent, PlatformEffect};
use crate::layout::TEXT_CHROME;
use crate::text::{self, TextShaper};

const W: i32 = 400;
const MARGIN: i32 = 14;
const HEAD: i32 = 42;
const PAD: i32 = 16;
const BUTTON: i32 = 28;
const LINE: i32 = 18;
const SWITCH_W: i32 = 40;
const SWITCH_H: i32 = 22;
/// The size of what is said about a switch.
pub const TEXT_ABOUT: i32 = 12;

/// Something the reader can choose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    /// Sites' cookies are kept when the window closes.
    RememberSites,
    /// Where the reader has been is kept when the window closes.
    KeepHistory,
    /// The tabs are there again when the window is opened the next time.
    KeepTabs,
    /// Words that are no address go to who was picked last.
    SameSearch,
    /// Pages do without what is there to follow the reader.
    BlockTrackers,
    /// Programs on this computer may use the browser.
    LetPrograms,
    /// The window is light and not dark.
    Light,
}

/// One switch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingRow {
    pub setting: Setting,
    pub label: String,
    /// What it does.
    pub about: String,
    pub on: bool,
    /// Why it cannot be changed, or was not.
    pub trouble: Option<String>,
    /// It can be changed.
    pub enabled: bool,
    /// Something to take from here to elsewhere: what the button for it says, and what is
    /// copied.
    pub copy: Option<(String, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingPart {
    Close,
    Switch(Setting),
    /// Copy what it has to be copied.
    Copy(Setting),
    /// The panel around them.
    Panel,
}

/// Where the parts of one switch are, and its text by the line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingLayout {
    /// Which of the rows.
    pub index: usize,
    pub label: Rect,
    /// "On" or "Off", because a color alone does not say.
    pub state: Rect,
    pub switch: Rect,
    pub about: Vec<(Rect, String)>,
    pub trouble: Vec<(Rect, String)>,
    /// The button that copies, when there is one.
    pub copy: Option<Rect>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SettingsLayout {
    pub panel: Rect,
    pub title: Rect,
    pub close: Rect,
    /// Where the switches are seen, which is turned when they are more than fit.
    pub view: Rect,
    /// How far down it is, then.
    pub thumb: Option<Rect>,
    pub rows: Vec<SettingLayout>,
}

#[derive(Clone, Debug, Default)]
pub struct Settings {
    rows: Vec<SettingRow>,
    layout: Option<SettingsLayout>,
    /// How far the switches are turned up, and how far they can be.
    turned: i32,
    most: i32,
    focus: Option<SettingPart>,
    hover: Option<SettingPart>,
}

impl Settings {
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.layout.is_some()
    }

    #[must_use]
    pub fn is_focused(&self) -> bool {
        self.focus.is_some()
    }

    #[must_use]
    pub fn focus(&self) -> Option<SettingPart> {
        self.focus
    }

    #[must_use]
    pub fn hover(&self) -> Option<SettingPart> {
        self.hover
    }

    #[must_use]
    pub fn rows(&self) -> &[SettingRow] {
        &self.rows
    }

    /// Where everything is, while it is open.
    #[must_use]
    pub fn layout(&self) -> Option<&SettingsLayout> {
        self.layout.as_ref()
    }

    /// Open it over `page` with these, or say how they are now.
    pub fn set_rows(&mut self, rows: Vec<SettingRow>, page: Rect, shaper: &dyn TextShaper) {
        if self.layout.is_none() {
            self.focus = Some(
                rows.first()
                    .map_or(SettingPart::Close, |r| SettingPart::Switch(r.setting)),
            );
        }
        let mut l = arrange(&rows, page, shaper);
        let end = page.bottom() - MARGIN;
        self.most = (l.panel.bottom() - end).max(0);
        l.panel.h -= self.most;
        l.view.h -= self.most;
        self.layout = Some(l);
        self.rows = rows;
        let was = std::mem::take(&mut self.turned);
        self.turn(was);
    }

    /// Turn the switches by so many pixels.
    fn turn(&mut self, by: i32) {
        let to = (self.turned + by).clamp(0, self.most);
        let up = self.turned - to;
        self.turned = to;
        let Some(l) = &mut self.layout else { return };
        let mv = |r: &mut Rect| r.y += up;
        for row in &mut l.rows {
            [&mut row.label, &mut row.state, &mut row.switch]
                .into_iter()
                .chain(&mut row.copy)
                .for_each(mv);
            let lines = row.about.iter_mut().chain(&mut row.trouble);
            lines.for_each(|(r, _)| mv(r));
        }
        l.thumb = (self.most > 0).then(|| {
            let all = l.view.h + self.most;
            let long = (l.view.h * l.view.h / all).max(20);
            let y = l.view.y + (l.view.h - long) * to / self.most;
            Rect::new(l.view.right() + PAD - 6, y, 3, long)
        });
    }

    pub fn wheel(&mut self, down: bool) {
        self.turn(if down { 3 * LINE } else { -3 * LINE });
    }

    /// Bring what the keyboard is on into view, with what is said about it as far as it
    /// fits.
    fn reveal(&mut self) {
        let (Some(l), Some(part)) = (&self.layout, self.focus) else {
            return;
        };
        let on = |r: &&SettingLayout| {
            let of = self.rows.get(r.index).map(|r| r.setting);
            of.is_some_and(|s| part == SettingPart::Switch(s) || part == SettingPart::Copy(s))
        };
        let Some(r) = l.rows.iter().find(on) else {
            return;
        };
        let last = r.about.iter().chain(&r.trouble).map(|(r, _)| r.bottom());
        let bottom = last.chain(r.copy.map(|r| r.bottom())).max().unwrap_or(0);
        let top = match (part, r.copy) {
            (SettingPart::Copy(_), Some(copy)) => copy.y,
            _ => r.label.y,
        };
        let down = (bottom - l.view.bottom()).max(0).min(top - l.view.y);
        self.turn(if top < l.view.y {
            top - l.view.y
        } else {
            down.max(0)
        });
    }

    pub fn close(&mut self) {
        *self = Settings::default();
    }

    pub fn blur(&mut self) {
        self.focus = None;
    }

    /// The part at a point, when it is there to be seen. A press on the label is one on
    /// its switch.
    #[must_use]
    pub fn hit(&self, p: Point) -> Option<SettingPart> {
        let l = self.layout.as_ref()?;
        if !l.panel.contains(p) {
            return None;
        }
        if l.close.contains(p) {
            return Some(SettingPart::Close);
        }
        if !l.view.contains(p) {
            return Some(SettingPart::Panel);
        }
        let setting_of = |r: &SettingLayout| Some(self.rows.get(r.index)?.setting);
        let copy = l
            .rows
            .iter()
            .find(|r| r.copy.is_some_and(|c| c.contains(p)));
        if let Some(s) = copy.and_then(setting_of) {
            return Some(SettingPart::Copy(s));
        }
        let on = l
            .rows
            .iter()
            .find(|r| r.label.contains(p) || r.state.contains(p) || r.switch.contains(p));
        let setting = on.and_then(setting_of);
        Some(setting.map_or(SettingPart::Panel, SettingPart::Switch))
    }

    pub fn set_hover(&mut self, part: Option<SettingPart>) {
        self.hover = part;
    }

    pub fn press(&mut self, part: SettingPart) -> Vec<Effect> {
        match part {
            SettingPart::Close => {
                self.close();
                Vec::new()
            }
            SettingPart::Switch(setting) => self
                .rows
                .iter()
                .find(|r| r.setting == setting && r.enabled)
                .map(|r| vec![Effect::App(AppRequest::Set { setting, on: !r.on })])
                .unwrap_or_default(),
            SettingPart::Copy(setting) => {
                let row = self.rows.iter().find(|r| r.setting == setting);
                let text = row.and_then(|r| Some(r.copy.as_ref()?.1.clone()));
                text.map(|t| Effect::Platform(PlatformEffect::ClipboardWrite(t)))
                    .into_iter()
                    .collect()
            }
            SettingPart::Panel => Vec::new(),
        }
    }

    /// A key while the panel has the keyboard.
    pub fn key(&mut self, ev: KeyEvent) -> Vec<Effect> {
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
        let mut all: Vec<SettingPart> = self
            .rows
            .iter()
            .flat_map(|r| {
                let copy = r.copy.is_some().then_some(SettingPart::Copy(r.setting));
                [Some(SettingPart::Switch(r.setting)), copy]
            })
            .flatten()
            .collect();
        all.push(SettingPart::Close);
        let at = all.iter().position(|p| Some(*p) == self.focus).unwrap_or(0);
        let to = if back { at + all.len() - 1 } else { at + 1 } % all.len();
        self.focus = all.get(to).copied();
        self.reveal();
        Vec::new()
    }
}

fn arrange(rows: &[SettingRow], page: Rect, shaper: &dyn TextShaper) -> SettingsLayout {
    let w = W.min(page.w - 2 * MARGIN).max(0);
    let left = page.right() - MARGIN - w;
    let top = page.y + MARGIN;
    let x = left + PAD;
    let inner = (w - 2 * PAD).max(0);
    let mut y = top + HEAD;
    let lines = |s: &str, y: &mut i32| -> Vec<(Rect, String)> {
        text::wrap(shaper, s, TEXT_ABOUT, inner)
            .into_iter()
            .map(|line| {
                let r = Rect::new(x, *y, inner, LINE);
                *y += LINE;
                (r, line)
            })
            .collect()
    };
    let mut out = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        let switch = Rect::new(x + inner - SWITCH_W, y + 4, SWITCH_W, SWITCH_H);
        let state = Rect::new(switch.x - 32, y, 32, 30);
        let label = Rect::new(x, y, (state.x - x).max(0), 30);
        debug_assert!(TEXT_CHROME < label.h);
        y += 32;
        let about = lines(&row.about, &mut y);
        y += 4;
        let trouble = row
            .trouble
            .as_deref()
            .map(|t| lines(t, &mut y))
            .unwrap_or_default();
        let copy = row.copy.as_ref().map(|(words, _)| {
            let w = shaper.shape(words, TEXT_ABOUT).width / text::AU_PER_PX;
            let r = Rect::new(x, y + 2, (w + 24).min(inner), 26);
            y += 32;
            r
        });
        y += 10;
        out.push(SettingLayout {
            index,
            label,
            state,
            switch,
            about,
            trouble,
            copy,
        });
    }
    SettingsLayout {
        panel: Rect::new(left, top, w, y - top + 4),
        title: Rect::new(x, top, inner - BUTTON, HEAD),
        close: Rect::new(left + w - 9 - BUTTON, top + 8, BUTTON, BUTTON),
        view: Rect::new(x, top + HEAD, inner, y - top + 4 - HEAD),
        thumb: None,
        rows: out,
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

    fn row(on: bool) -> SettingRow {
        SettingRow {
            setting: Setting::RememberSites,
            label: "Remember".into(),
            about: "What it does, in enough words that they take more than a line. ".repeat(3),
            on,
            trouble: None,
            enabled: true,
            copy: None,
        }
    }

    #[test]
    fn a_switch_asks_for_what_it_is_not() {
        let mut s = Settings::default();
        assert!(!s.is_open() && s.hit(PAGE.center()).is_none());
        s.set_rows(vec![row(false)], PAGE, &Mono);
        let l = s.layout().expect("open").clone();
        assert!(l.rows[0].about.len() > 1);
        assert!(l.panel.bottom() > l.rows[0].about.last().expect("a line").0.bottom());
        let part = SettingPart::Switch(Setting::RememberSites);
        assert_eq!(s.hit(l.rows[0].switch.center()), Some(part));
        assert_eq!(s.hit(l.rows[0].label.center()), Some(part));
        // What is said about it can be read without a slip changing it.
        assert_eq!(
            s.hit(l.rows[0].about[0].0.center()),
            Some(SettingPart::Panel)
        );
        let set = |on| {
            vec![Effect::App(AppRequest::Set {
                setting: Setting::RememberSites,
                on,
            })]
        };
        assert_eq!(s.press(part), set(true));
        // It stands as it is until the browser says that it is not.
        assert!(!s.rows()[0].on);
        s.set_rows(vec![row(true)], PAGE, &Mono);
        assert_eq!(s.key(KeyEvent::new(Key::Enter)), set(false));
    }

    #[test]
    fn more_switches_than_fit_are_turned() {
        let mut s = Settings::default();
        let mut rows = vec![row(false); 8];
        rows[7].setting = Setting::LetPrograms;
        rows[7].copy = Some(("Copy it".into(), "this".into()));
        s.set_rows(rows, PAGE, &Mono);
        let l = s.layout().expect("open");
        assert!(l.panel.bottom() <= PAGE.bottom() && l.thumb.is_some());
        let first = l.rows[0].switch;
        s.key(KeyEvent::new(Key::Up));
        s.key(KeyEvent::new(Key::Up));
        assert_eq!(s.focus(), Some(SettingPart::Copy(Setting::LetPrograms)));
        let copy = s.layout().expect("open").rows[7].copy.expect("a button");
        let l = s.layout().expect("open");
        assert!(l.view.contains(copy.center()));
        assert_eq!(s.hit(copy.center()), s.focus());
        assert_eq!(
            s.key(KeyEvent::new(Key::Enter)),
            [Effect::Platform(PlatformEffect::ClipboardWrite(
                "this".into()
            ))]
        );
        // What is turned out of sight cannot be pressed.
        assert!(!l_view(&s).contains(s.layout().expect("open").rows[0].switch.center()));
        for _ in 0..200 {
            s.wheel(false);
        }
        assert_eq!(s.layout().expect("open").rows[0].switch, first);
        s.wheel(true);
        let l = s.layout().expect("open").clone();
        let under_the_title = l.rows[0].switch.center();
        assert_eq!(s.hit(under_the_title), Some(SettingPart::Panel));
    }

    fn l_view(s: &Settings) -> Rect {
        s.layout().expect("open").view
    }

    #[test]
    fn one_that_cannot_be_changed_says_why_and_does_nothing() {
        let mut s = Settings::default();
        let mut r = row(false);
        r.enabled = false;
        r.trouble = Some("Because.".into());
        s.set_rows(vec![r], PAGE, &Mono);
        assert!(s.key(KeyEvent::new(Key::Char(' '))).is_empty());
        assert_eq!(s.layout().expect("open").rows[0].trouble[0].1, "Because.");
        s.key(KeyEvent::new(Key::Tab));
        assert_eq!(s.focus(), Some(SettingPart::Close));
        s.key(KeyEvent::new(Key::Enter));
        assert!(!s.is_open());
    }
}
