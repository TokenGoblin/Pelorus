//! The settings panel: what the reader can choose, over the top right of the page.
//!
//! Each choice is a switch with a sentence or two on what it does, for better and for
//! worse, that are there before it is touched and do not change with it. The switches
//! stand as they are until the reader moves one: nothing here asks, reminds or
//! recommends (ADR 055). The browser says what they are ([`Settings::set_rows`]) and is
//! told of a press with [`AppRequest::Set`].

use crate::geom::{Point, Rect};
use crate::input::{AppRequest, Effect, Key, KeyEvent};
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
    /// Pages do without what is there to follow the reader.
    BlockTrackers,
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingPart {
    Close,
    Switch(Setting),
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
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SettingsLayout {
    pub panel: Rect,
    pub title: Rect,
    pub close: Rect,
    pub rows: Vec<SettingLayout>,
}

#[derive(Clone, Debug, Default)]
pub struct Settings {
    rows: Vec<SettingRow>,
    layout: Option<SettingsLayout>,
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
        self.layout = Some(arrange(&rows, page, shaper));
        self.rows = rows;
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
        let on = l
            .rows
            .iter()
            .find(|r| r.label.contains(p) || r.state.contains(p) || r.switch.contains(p));
        let setting = on.and_then(|r| Some(self.rows.get(r.index)?.setting));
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
            .map(|r| SettingPart::Switch(r.setting))
            .collect();
        all.push(SettingPart::Close);
        let at = all.iter().position(|p| Some(*p) == self.focus).unwrap_or(0);
        let to = if back { at + all.len() - 1 } else { at + 1 } % all.len();
        self.focus = all.get(to).copied();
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
        y += 10;
        out.push(SettingLayout {
            index,
            label,
            state,
            switch,
            about,
            trouble,
        });
    }
    SettingsLayout {
        panel: Rect::new(left, top, w, y - top + 4),
        title: Rect::new(x, top, inner - BUTTON, HEAD),
        close: Rect::new(left + w - 9 - BUTTON, top + 8, BUTTON, BUTTON),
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
