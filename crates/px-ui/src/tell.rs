//! The window in words, for programs that use it for somebody: a screen reader, a voice that
//! is told what to press, a magnifier that follows the keyboard (ADR 100).
//!
//! A [`Told`] is everything that can be read or used, each with what is around it, what it is,
//! what it is called, how it stands and where. The chrome says its own part of it here
//! ([`crate::Chrome::tell`]); what is in the page comes from the page, and whoever has both puts
//! them together. The window layer hands it to the system, in the system's own terms.

use crate::address::AddressBar;
use crate::asking::AskingLayout;
use crate::chrome::{Chrome, Stop};
use crate::downloads::{DownloadAct, DownloadPart, DownloadState};
use crate::geom::Rect;
use crate::input::{
    Button, Effect, Event, Key, KeyEvent, Modifiers, Outcome, PlatformEffect, PointerEvent,
    PointerKind,
};
use crate::marking::MarkPart;
use crate::menu::MenuItem;
use crate::picker::PickerPart;
use crate::places::{PlacesPart, PlacesTab};
use crate::saying::SayingPart;
use crate::settings::SettingPart;
use crate::text::TextShaper;
use crate::toolbar::ToolButton;
use px_brand::ui;

/// Which thing it is, from one time that the window is told of to the next.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Id {
    /// 0 for the window's own, and a number for each page.
    pub whose: u64,
    pub key: u64,
}

/// What something is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Kind {
    Window,
    Document,
    Dialog,
    /// Some of what is there, together.
    #[default]
    Group,
    /// One of the parts that a page says it has.
    Part(Part),
    /// Of this level.
    Heading(u8),
    Text,
    Picture,
    Link,
    Button,
    /// Something to type in.
    Field,
    Check,
    Radio,
    /// A choice that opens.
    Choice,
    List,
    Item,
    Table,
    Row,
    Cell,
    /// A cell that says what a row or a column is.
    Head,
    Tabs,
    Tab,
    Bar,
    Menu,
    MenuItem,
    Slider,
    Stepper,
    Progress,
    Tree,
    TreeItem,
    /// A line between others.
    Line,
    /// Where a page says how it is getting on.
    Status,
}

/// The parts of a page that a reader may want to go to at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Part {
    Main,
    Navigation,
    Search,
    Form,
    Other,
}

/// How something stands that is on, off, or neither.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tri {
    Off,
    On,
    Partly,
}

/// How much something says, of how much. In thousandths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Amount {
    pub now: i64,
    pub least: i64,
    pub most: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Thing {
    pub id: Id,
    /// What it is in. The first of all is in nothing.
    pub parent: Id,
    pub kind: Kind,
    pub name: String,
    /// What else there is to say of it.
    pub about: String,
    /// What is in a field, or what is chosen.
    pub value: Option<String>,
    /// In pixels of the window's frame. Empty when it is not to be seen.
    pub place: Rect,
    pub check: Option<Tri>,
    /// Whether it is open, for what opens.
    pub open: Option<bool>,
    /// Whether it is the one that is chosen, for one of several.
    pub chosen: Option<bool>,
    pub amount: Option<Amount>,
    /// What is chosen in the field that is typed in, from where it began to where the caret is,
    /// in characters.
    pub caret: Option<[usize; 2]>,
    pub is: Marks,
}

/// What is so of a thing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Marks(u32);

impl Marks {
    /// A press on it does something.
    pub const PRESSED: Marks = Marks(1);
    /// It can have the keyboard.
    pub const STOP: Marks = Marks(1 << 1);
    /// It cannot be used now.
    pub const OFF: Marks = Marks(1 << 2);
    /// What is in it cannot be changed.
    pub const FIXED: Marks = Marks(1 << 3);
    /// What is typed in it is not for others.
    pub const SECRET: Marks = Marks(1 << 4);
    /// It has to be filled in.
    pub const NEEDED: Marks = Marks(1 << 5);
    /// What is in it is not what is asked for.
    pub const WRONG: Marks = Marks(1 << 6);
    /// What changes in it is worth saying.
    pub const LIVE: Marks = Marks(1 << 7);
    /// And at once.
    pub const URGENT: Marks = Marks(1 << 8);

    #[must_use]
    pub const fn with(self, more: Marks) -> Marks {
        Marks(self.0 | more.0)
    }

    #[must_use]
    pub const fn when(self, is: bool, more: Marks) -> Marks {
        if is { self.with(more) } else { self }
    }

    #[must_use]
    pub const fn has(self, one: Marks) -> bool {
        self.0 & one.0 == one.0
    }
}

/// What a program has something do, for the reader.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Use {
    Press,
    /// Have the keyboard.
    Focus,
    /// Come into sight.
    Show,
    /// Have this in it.
    Fill(String),
    /// Be this much, in thousandths.
    Amount(i64),
}

/// All of it. What something is in comes before it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Told {
    pub all: Vec<Thing>,
    /// What has the keyboard.
    pub focus: Option<Id>,
}

/// The window itself.
pub const WINDOW: Id = Id { whose: 0, key: 1 };
/// Where the page is, which is what its document is in.
pub const PAGE: Id = Id { whose: 0, key: 2 };

/// The keys of the chrome's own: which panel, and a number in it.
const fn own(panel: u64, n: u64) -> Id {
    Id {
        whose: 0,
        key: panel << 48 | n,
    }
}

const TABS: u64 = 1;
const CLOSES: u64 = 2;
const TOOLS: u64 = 3;
const DOTS: u64 = 4;
const MENU: u64 = 5;
const FIND: u64 = 6;
const SETTINGS: u64 = 7;
const PLACES: u64 = 8;
const PICKER: u64 = 9;
const SAYING: u64 = 10;
const ASKING: u64 = 11;
const DOWNLOADS: u64 = 12;
const OFFERS: u64 = 13;

const FIELD: Id = own(TOOLS, 20);

fn index(n: usize) -> u64 {
    n as u64
}

/// Puts the chrome's things together.
struct Teller<'a> {
    chrome: &'a Chrome,
    out: Told,
}

impl Teller<'_> {
    fn put(&mut self, parent: Id, id: Id, kind: Kind, name: &str, place: Rect) -> &mut Thing {
        self.out.all.push_mut(Thing {
            id,
            parent,
            kind,
            name: name.to_owned(),
            place: self.chrome.in_frame(place),
            ..Thing::default()
        })
    }

    fn button(&mut self, parent: Id, id: Id, name: &str, place: Rect, enabled: bool) -> &mut Thing {
        let t = self.put(parent, id, Kind::Button, name, place);
        t.is = Marks::PRESSED.with(Marks::STOP).when(!enabled, Marks::OFF);
        t
    }

    fn text(&mut self, parent: Id, id: Id, words: &str, place: Rect) {
        if !words.is_empty() {
            self.put(parent, id, Kind::Text, words, place);
        }
    }

    /// Text that is there by the line, as one.
    fn lines(&mut self, parent: Id, id: Id, lines: &[(Rect, String)]) {
        let Some((first, _)) = lines.first() else {
            return;
        };
        let place = lines.iter().fold(*first, |all, (r, _)| union(all, *r));
        let words: Vec<&str> = lines.iter().map(|(_, w)| w.as_str()).collect();
        self.text(parent, id, &words.join(" "), place);
    }

    fn field(&mut self, parent: Id, id: Id, name: &str, value: &str, place: Rect) {
        let t = self.put(parent, id, Kind::Field, name, place);
        t.value = Some(value.to_owned());
        t.is = Marks::STOP;
    }

    /// The field that has just been put is typed in, and this is where.
    fn typed(&mut self, text: &str, caret: usize, chosen: Option<(usize, usize)>) {
        let (from, to) = chosen.unwrap_or((caret, caret));
        let from = if from == caret { to } else { from };
        let count = |at: usize| text.get(..at).map_or(0, |t| t.chars().count());
        if let Some(t) = self.out.all.last_mut() {
            t.caret = Some([count(from), count(caret)]);
        }
    }

    fn focus_when(&mut self, is: bool, id: Id) {
        if is {
            self.out.focus = Some(id);
        }
    }

    fn strip_and_tools(&mut self) {
        let c = self.chrome;
        let l = c.layout();
        if c.frameless() {
            let names = [ui::WINDOW_CLOSE, ui::WINDOW_MINIMIZE, ui::WINDOW_MAXIMIZE];
            for (i, name) in names.into_iter().enumerate() {
                self.button(WINDOW, own(DOTS, index(i)), name, l.controls[i], true);
            }
        }
        let strip = own(TABS, 0);
        self.put(WINDOW, strip, Kind::Tabs, "", l.strip);
        for (tab, slot) in c.tabs().tabs().iter().zip(&l.tabs) {
            let id = own(TABS, tab.id.0 + 1);
            let active = c.tabs().active_id() == Some(tab.id);
            let t = self.put(strip, id, Kind::Tab, tab.display_title(), slot.rect);
            t.chosen = Some(active);
            t.is = Marks::PRESSED.with(Marks::STOP);
            let close = own(CLOSES, tab.id.0 + 1);
            self.button(id, close, ui::CLOSE_TAB, slot.close, true);
            self.focus_when(active && c.focus_stop() == Some(Stop::ActiveTab), id);
        }
        let new = own(TOOLS, 1);
        self.button(strip, new, ui::NEW_TAB, l.new_tab, true);
        self.focus_when(c.focus_stop() == Some(Stop::NewTab), new);

        let bar = own(TOOLS, 0);
        self.put(WINDOW, bar, Kind::Bar, "", l.toolbar);
        let tools = c.toolbar();
        let one = |this: &mut Self, n: u64, b: ToolButton, stop: Stop, r: Rect| {
            let id = own(TOOLS, n);
            this.button(bar, id, tools.label(b), r, tools.enabled(b));
            this.focus_when(c.focus_stop() == Some(stop), id);
        };
        one(self, 2, ToolButton::Back, Stop::Back, l.back);
        one(self, 3, ToolButton::Forward, Stop::Forward, l.forward);
        one(self, 4, ToolButton::Reload, Stop::Reload, l.reload);
        let address = c.address();
        self.field(bar, FIELD, ui::ADDRESS, &shown(address), l.field);
        if address.is_editing() {
            self.typed(address.text(), address.cursor(), address.selection());
        }
        self.focus_when(address.is_editing(), FIELD);
        if c.programs().is_some() {
            one(self, 5, ToolButton::Programs, Stop::Programs, l.programs);
        }
        one(self, 6, ToolButton::Overflow, Stop::Overflow, l.overflow);

        let offers = c.offers();
        if address.is_editing() && !offers.list().is_empty() {
            let (panel, rows) = offers.layout(l.field);
            let list = own(OFFERS, 0);
            self.put(WINDOW, list, Kind::List, "", panel);
            for (i, (place, row)) in offers.list().iter().zip(rows).enumerate() {
                let id = own(OFFERS, index(i) + 1);
                let t = self.put(list, id, Kind::Item, place.name(), row);
                t.about.clone_from(&place.url);
                t.chosen = Some(offers.at() == Some(i));
                t.is = Marks::PRESSED;
                self.focus_when(offers.at() == Some(i), id);
            }
        }
    }

    fn menu(&mut self) {
        let Some(menu) = self.chrome.menu() else {
            return;
        };
        let panel = own(MENU, 0);
        self.put(WINDOW, panel, Kind::Menu, ui::MORE, menu.panel());
        self.out.focus = Some(panel);
        for (i, (item, row, at)) in menu.rows().enumerate() {
            let id = own(MENU, index(i) * 4 + 1);
            match item {
                MenuItem::Gap => {}
                MenuItem::Row {
                    label,
                    keys,
                    enabled,
                    ..
                } => {
                    let t = self.put(panel, id, Kind::MenuItem, label, row);
                    t.about.clone_from(keys);
                    t.is = Marks::PRESSED.when(!enabled, Marks::OFF);
                }
                MenuItem::Steps { label, value, .. } => {
                    let [less, shown, more] = crate::menu::Menu::step_parts(row);
                    self.put(panel, id, Kind::Group, label, row);
                    self.text(id, own(MENU, index(i) * 4 + 2), value, shown);
                    let names = [ui::LESS, ui::LARGER];
                    for (n, (name, r)) in names.into_iter().zip([less, more]).enumerate() {
                        let id2 = own(MENU, index(i) * 4 + 3 + index(n));
                        self.button(id, id2, name, r, true);
                    }
                }
            }
            self.focus_when(at, id);
        }
    }

    fn find(&mut self, page: Rect) {
        let f = self.chrome.find();
        if !f.is_open() {
            return;
        }
        let l = f.layout(page);
        let panel = own(FIND, 0);
        self.put(WINDOW, panel, Kind::Dialog, ui::FIND, l.panel);
        let field = own(FIND, 1);
        let edit = f.edit();
        self.field(panel, field, ui::FIND, edit.text(), l.field);
        if f.is_focused() {
            self.typed(edit.text(), edit.cursor(), edit.selection());
        }
        self.focus_when(f.is_focused(), field);
        if let Some(found) = f.found() {
            let words = if found.of == 0 {
                ui::NOT_FOUND.to_owned()
            } else {
                format!("{}/{}", found.at, found.of)
            };
            let t = self.put(panel, own(FIND, 2), Kind::Status, &words, l.count);
            t.is = Marks::LIVE;
        }
        self.button(panel, own(FIND, 3), ui::PREVIOUS, l.previous, true);
        self.button(panel, own(FIND, 4), ui::NEXT, l.next, true);
        self.button(panel, own(FIND, 5), ui::CLOSE, l.close, true);
    }

    fn settings(&mut self) {
        let s = self.chrome.settings();
        let Some(l) = s.layout() else { return };
        let panel = own(SETTINGS, 0);
        self.put(WINDOW, panel, Kind::Dialog, ui::SETTINGS, l.panel);
        let close = own(SETTINGS, 1);
        self.button(panel, close, ui::CLOSE, l.close, true);
        self.focus_when(s.is_focused(), panel);
        self.focus_when(s.focus() == Some(SettingPart::Close), close);
        for r in &l.rows {
            let Some(row) = s.rows().get(r.index) else {
                continue;
            };
            let base = index(r.index) * 8 + 8;
            let id = own(SETTINGS, base);
            let seen = |r: Rect| r.intersect(l.view);
            let t = self.put(panel, id, Kind::Check, &row.label, seen(r.switch));
            t.check = Some(if row.on { Tri::On } else { Tri::Off });
            t.is = Marks::PRESSED
                .with(Marks::STOP)
                .when(!row.enabled, Marks::OFF);
            t.about.clone_from(&row.about);
            if let Some(trouble) = &row.trouble {
                t.about = format!("{} {trouble}", row.about);
            }
            self.focus_when(s.focus() == Some(SettingPart::Switch(row.setting)), id);
            if let (Some((name, _)), Some(at)) = (&row.copy, r.copy) {
                let id = own(SETTINGS, base + 1);
                self.button(panel, id, name, seen(at), true);
                self.focus_when(s.focus() == Some(SettingPart::Copy(row.setting)), id);
            }
        }
    }

    fn places(&mut self, page: Rect) {
        let p = self.chrome.places();
        if !p.is_open() {
            return;
        }
        let l = p.layout(page);
        let view = p.view();
        let name = |t: PlacesTab| match t {
            PlacesTab::Bookmarks => ui::BOOKMARKS,
            PlacesTab::History => ui::HISTORY,
        };
        let panel = own(PLACES, 0);
        self.put(WINDOW, panel, Kind::Dialog, name(view.tab), l.panel);
        self.focus_when(p.is_focused(), panel);
        for (i, (r, tab)) in l.tabs.into_iter().enumerate() {
            let id = own(PLACES, 1 + index(i));
            let t = self.put(panel, id, Kind::Tab, name(tab), r);
            t.chosen = Some(tab == view.tab);
            t.is = Marks::PRESSED.with(Marks::STOP);
            self.focus_when(p.focus() == Some(PlacesPart::Tab(tab)), id);
        }
        let close = own(PLACES, 3);
        self.button(panel, close, ui::CLOSE, l.close, true);
        self.focus_when(p.focus() == Some(PlacesPart::Close), close);
        self.lines(panel, own(PLACES, 4), &l.about);
        let list = own(PLACES, 5);
        if !l.rows.is_empty() {
            self.put(panel, list, Kind::List, name(view.tab), l.panel);
        }
        if let (Some(at), Some(form)) = (&l.form, p.form()) {
            for (i, words, r, part) in [
                (0, ui::BOOKMARK_NAME, at.name, MarkPart::Name),
                (1, ui::BOOKMARK_FOLDER, at.folder, MarkPart::Folder),
            ] {
                let id = own(PLACES, 6 + i);
                let is = form.focus() == part;
                if let Some(edit) = form.field(part) {
                    self.field(panel, id, words, edit.text(), r);
                    if is {
                        self.typed(edit.text(), edit.cursor(), edit.selection());
                    }
                }
                self.focus_when(is, id);
            }
            for (i, words, r, part) in [
                (0, ui::CANCEL, at.cancel, MarkPart::Cancel),
                (1, ui::SAVE, at.save, MarkPart::Save),
            ] {
                let id = own(PLACES, 8 + i);
                self.button(panel, id, words, r, true);
                self.focus_when(form.focus() == part, id);
            }
            for (r, i) in &at.known {
                let id = own(PLACES, 16 + index(*i));
                self.button(panel, id, form.known(*i).unwrap_or_default(), *r, true);
                self.focus_when(form.focus() == MarkPart::Known(*i), id);
            }
            return;
        }
        let mut heads = l.heads.iter().enumerate().peekable();
        for r in &l.rows {
            let Some(place) = view.list.get(r.index) else {
                continue;
            };
            // Read out where it stands: before the first that it is about.
            if let Some((i, (at, head))) = heads.next_if(|(_, (at, _))| at.y < r.row.y) {
                self.put(
                    list,
                    own(PLACES, 9 + index(i)),
                    Kind::Heading(3),
                    head.words(),
                    *at,
                );
            }
            let id = own(PLACES, 32 + index(r.index) * 3);
            let t = self.put(list, id, Kind::Item, place.name(), r.row);
            t.about.clone_from(&place.url);
            t.is = Marks::PRESSED.with(Marks::STOP);
            self.focus_when(p.focus() == Some(PlacesPart::Go(r.index)), id);
            if !r.change.is_empty() {
                let change = own(PLACES, 33 + index(r.index) * 3);
                self.button(id, change, ui::CHANGE_BOOKMARK, r.change, true);
                self.focus_when(p.focus() == Some(PlacesPart::Change(r.index)), change);
            }
            let forget = own(PLACES, 34 + index(r.index) * 3);
            self.button(id, forget, ui::REMOVE, r.forget, true);
            self.focus_when(p.focus() == Some(PlacesPart::Forget(r.index)), forget);
        }
        for (i, (r, act)) in l.foot.iter().enumerate() {
            let id = own(PLACES, 6 + index(i));
            self.button(panel, id, act.words(), *r, true);
            self.focus_when(p.focus() == Some(PlacesPart::Foot(*act)), id);
        }
    }

    fn picker(&mut self, page: Rect) {
        let p = self.chrome.picker();
        if !p.is_open() {
            return;
        }
        let l = p.layout(page);
        let view = p.view();
        let panel = own(PICKER, 0);
        self.put(WINDOW, panel, Kind::Dialog, &view.title, l.panel);
        self.out.focus = Some(panel);
        let one = |this: &mut Self, n: u64, part, name: &str, r: Rect, enabled: bool| {
            let id = own(PICKER, n);
            this.button(panel, id, name, r, enabled);
            this.focus_when(p.focus() == Some(part), id);
        };
        one(self, 1, PickerPart::Close, ui::CLOSE, l.close, true);
        self.lines(panel, own(PICKER, 2), &l.about);
        one(
            self,
            3,
            PickerPart::Above,
            ui::FOLDER_ABOVE,
            l.above,
            view.has_above,
        );
        self.text(panel, own(PICKER, 4), &view.folder, l.folder);
        let list = own(PICKER, 5);
        self.put(panel, list, Kind::List, &view.folder, l.panel);
        for r in &l.rows {
            let Some(item) = view.list.get(r.index) else {
                continue;
            };
            let id = own(PICKER, 16 + index(r.index));
            let t = self.put(list, id, Kind::Item, &item.name, r.row);
            t.about.clone_from(&item.size);
            t.is = Marks::PRESSED.with(Marks::STOP);
            if !item.is_folder {
                t.chosen = Some(p.is_picked(r.index));
            }
            self.focus_when(p.focus() == Some(PickerPart::Row(r.index)), id);
        }
        if let Some(every) = view.every {
            let name = if every {
                ui::ONLY_THESE_KINDS
            } else {
                ui::EVERY_KIND
            };
            one(self, 6, PickerPart::Every, name, l.every, true);
        }
        one(self, 7, PickerPart::Pick, ui::PICK, l.pick, p.can_pick());
    }

    fn saying(&mut self, page: Rect) {
        let s = self.chrome.saying();
        let Some(said) = s.said() else { return };
        let l = s.layout(page);
        let panel = own(SAYING, 0);
        let [head, yes, no] = said.wanted.words();
        let t = self.put(WINDOW, panel, Kind::Dialog, head, l.panel);
        t.is = Marks::LIVE.with(Marks::URGENT);
        self.focus_when(s.is_focused(), panel);
        self.text(panel, own(SAYING, 1), &said.site, l.site);
        self.lines(panel, own(SAYING, 2), &l.lines);
        if let Some(edit) = s.seen() {
            let id = own(SAYING, 3);
            self.field(panel, id, head, edit.text(), l.field);
            self.typed(edit.text(), edit.cursor(), edit.selection());
            self.focus_when(s.focus() == Some(SayingPart::Field), id);
        }
        for (n, part, name, r) in [
            (4, SayingPart::No, no, l.no),
            (5, SayingPart::Yes, yes, l.yes),
            (6, SayingPart::Stop, ui::STOP_SAYING, l.stop),
        ] {
            if !r.is_empty() {
                let id = own(SAYING, n);
                self.button(panel, id, name, r, true);
                self.focus_when(s.focus() == Some(part), id);
            }
        }
    }

    fn asking(&mut self, page: Rect) {
        use crate::asking::AskingPart as Part;
        let a = self.chrome.asking();
        let Some(q) = a.question() else { return };
        let l: AskingLayout = a.layout(page);
        let panel = own(ASKING, 0);
        let t = self.put(WINDOW, panel, Kind::Dialog, &q.ask, l.panel);
        t.is = Marks::LIVE.with(Marks::URGENT);
        self.focus_when(a.is_focused(), panel);
        self.text(panel, own(ASKING, 1), &q.site, l.site);
        self.text(panel, own(ASKING, 2), &q.quote, l.quote);
        self.lines(panel, own(ASKING, 3), &l.about);
        for (n, part, name, r) in [(4, Part::No, &q.no, l.no), (5, Part::Yes, &q.yes, l.yes)] {
            let id = own(ASKING, n);
            self.button(panel, id, name, r, true);
            self.focus_when(a.focus() == Some(part), id);
        }
    }

    fn downloads(&mut self, page: Rect) {
        let d = self.chrome.downloads();
        if !d.is_open() {
            return;
        }
        let l = d.layout(page);
        let panel = own(DOWNLOADS, 0);
        self.put(WINDOW, panel, Kind::Dialog, ui::DOWNLOADS, l.panel);
        self.focus_when(d.is_focused(), panel);
        let close = own(DOWNLOADS, 1);
        self.button(panel, close, ui::CLOSE, l.close, true);
        self.focus_when(d.focus() == Some(DownloadPart::Close), close);
        if d.rows().is_empty() {
            self.text(panel, own(DOWNLOADS, 2), ui::NO_DOWNLOADS, l.empty);
        }
        for r in &l.rows {
            let Some(row) = d.rows().get(r.index) else {
                continue;
            };
            let base = 16 + row.id * 8;
            let id = own(DOWNLOADS, base);
            let t = self.put(panel, id, Kind::Item, &row.name, union(r.name, r.words));
            t.about.clone_from(&row.words);
            if let DownloadState::Running(Some(part)) = row.state {
                t.amount = Some(Amount {
                    now: i64::from(part) * 100,
                    least: 0,
                    most: 100_000,
                });
            }
            for (at, act) in &r.acts {
                let (n, name) = match act {
                    DownloadAct::Stop => (1, ui::STOP_SAVING),
                    DownloadAct::Remove => (2, ui::REMOVE),
                    DownloadAct::Keep => (3, ui::KEEP),
                    DownloadAct::Discard => (4, ui::DISCARD),
                    DownloadAct::Open => (5, ui::OPEN_FILE),
                    DownloadAct::Folder => (6, ui::SHOW_IN_FOLDER),
                };
                let one = own(DOWNLOADS, base + n);
                self.button(id, one, name, *at, true);
                self.focus_when(d.focus() == Some(DownloadPart::Act(row.id, *act)), one);
            }
        }
    }
}

/// What the address field has in it.
fn shown(address: &AddressBar) -> String {
    if address.is_editing() {
        return address.text().to_owned();
    }
    let address = address.display();
    let parts: String = address.segments.iter().map(|s| s.text.as_str()).collect();
    if address.note.is_empty() {
        return parts;
    }
    format!("{}, {parts}", address.note)
}

fn union(a: Rect, b: Rect) -> Rect {
    if a.is_empty() {
        return b;
    }
    if b.is_empty() {
        return a;
    }
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    let (right, bottom) = (a.right().max(b.right()), a.bottom().max(b.bottom()));
    Rect::new(x, y, right - x, bottom - y)
}

impl Chrome {
    /// The window in words, but for what is in the page: [`PAGE`] is where that goes.
    #[must_use]
    pub fn tell(&self, title: &str) -> Told {
        let mut t = Teller {
            chrome: self,
            out: Told::default(),
        };
        let size = self.size();
        let whole = Rect::new(0, 0, size.w, size.h);
        t.put(Id::default(), WINDOW, Kind::Window, title, whole);
        if !self.is_bare() {
            t.strip_and_tools();
        }
        let page = self.page_rect();
        t.put(WINDOW, PAGE, Kind::Group, "", page);
        t.find(page);
        t.downloads(page);
        t.places(page);
        t.settings();
        t.picker(page);
        t.saying(page);
        t.asking(page);
        t.menu();
        t.out
    }

    /// Something in the page is about to be used: whatever of the chrome's own was in use is
    /// left, as by a press on the page. What has to be answered first takes it for itself.
    pub(crate) fn leave_for_page(&mut self, shaper: &dyn TextShaper) -> Outcome {
        let page = self.page_rect();
        let along = |from: i32, long: i32, n: i32| from + long * n / 8;
        let points = (1..8).flat_map(|y| (1..8).map(move |x| (x, y)));
        let mut points = points.map(|(x, y)| crate::geom::Point {
            x: along(page.x, page.w, x),
            y: along(page.y, page.h, y),
        });
        let Some(free) = points.find(|p| self.is_page_point(*p)) else {
            return Outcome {
                consumed: true,
                effects: Vec::new(),
            };
        };
        let mut press = |kind| {
            let press = PointerEvent::new(free.x, free.y, kind);
            self.event(Event::Pointer(press), shaper)
        };
        let mut done = press(PointerKind::Down(Button::Primary));
        done.effects
            .extend(press(PointerKind::Up(Button::Primary)).effects);
        done
    }

    /// Have something of the chrome's own used, as the pointer and the keyboard would.
    pub(crate) fn used(&mut self, id: Id, how: &Use, shaper: &dyn TextShaper) -> Outcome {
        let told = self.tell("");
        let Some(thing) = told.all.into_iter().find(|t| t.id == id) else {
            return Outcome::default();
        };
        let mut done = Outcome {
            consumed: true,
            effects: Vec::new(),
        };
        if thing.is.has(Marks::OFF) || thing.place.is_empty() {
            return done;
        }
        let mut all = Vec::new();
        let stop = [
            (own(TOOLS, 1), Stop::NewTab),
            (own(TOOLS, 2), Stop::Back),
            (own(TOOLS, 3), Stop::Forward),
            (own(TOOLS, 4), Stop::Reload),
            (own(TOOLS, 5), Stop::Programs),
            (own(TOOLS, 6), Stop::Overflow),
        ];
        let stop = stop.into_iter().find(|s| s.0 == id).map(|s| s.1);
        match how {
            Use::Focus if stop.is_some() => {
                self.focus = stop;
                let redraw = Effect::Platform(PlatformEffect::Redraw);
                done.effects.push(redraw);
            }
            Use::Focus if thing.kind != Kind::Field => {}
            Use::Press | Use::Focus | Use::Fill(_) => {
                let middle = thing.place.center();
                let (x, y) = (self.scale().back(middle.x), self.scale().back(middle.y));
                let press = [
                    PointerKind::Move,
                    PointerKind::Down(Button::Primary),
                    PointerKind::Up(Button::Primary),
                ];
                all.extend(press.map(|k| Event::Pointer(PointerEvent::new(x, y, k))));
            }
            Use::Show | Use::Amount(_) => {}
        }
        if let Use::Fill(words) = how {
            let mods = Modifiers::only(self.config().primary);
            all.push(Event::Key(KeyEvent::with(Key::Char('a'), mods)));
            all.push(Event::Text(words.clone()));
        }
        for event in all {
            done.effects.extend(self.event(event, shaper).effects);
        }
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::PlatformConfig;
    use crate::geom::Size;
    use crate::tabs::{Tab, TabId};
    use crate::text::testing::Mono;

    fn named<'a>(t: &'a Told, kind: Kind, name: &str) -> &'a Thing {
        let mut all = t.all.iter();
        all.find(|x| x.kind == kind && x.name == name)
            .unwrap_or_else(|| panic!("no {kind:?} '{name}' in {t:#?}"))
    }

    fn is_sound(t: &Told) {
        let mut seen = std::collections::BTreeSet::new();
        for x in &t.all {
            assert!(x.id == WINDOW || seen.contains(&x.parent), "{x:?}");
            assert!(seen.insert(x.id), "twice: {x:?}");
        }
        assert!(t.focus.is_none_or(|f| seen.contains(&f)));
    }

    #[test]
    fn the_window_says_what_is_in_it_and_where() {
        let mut c = Chrome::new(PlatformConfig::desktop(), Size::new(900, 600));
        let tabs = vec![
            Tab::new(TabId(4), "One", false),
            Tab::new(TabId(9), "Two", true),
        ];
        c.set_tabs(tabs, Some(TabId(9)));
        c.set_nav_state(true, false, true);
        let t = c.tell("Two");
        is_sound(&t);
        assert_eq!(t.all[0].kind, Kind::Window);
        assert_eq!(named(&t, Kind::Tab, "Two").chosen, Some(true));
        assert_eq!(named(&t, Kind::Tab, "One").chosen, Some(false));
        assert!(!named(&t, Kind::Button, ui::BACK).is.has(Marks::OFF));
        assert!(named(&t, Kind::Button, ui::FORWARD).is.has(Marks::OFF));
        // It loads, so the button for that stops it.
        let stop = named(&t, Kind::Button, ui::STOP);
        let l = c.layout();
        assert_eq!(stop.place, l.reload);
        assert_eq!(t.all.iter().find(|x| x.id == PAGE).unwrap().place, l.page);
        assert_eq!(t.focus, None);
    }

    #[test]
    fn what_is_in_it_can_be_used() {
        use crate::input::AppRequest;
        let mut c = Chrome::new(PlatformConfig::desktop(), Size::new(900, 600));
        c.set_scale(crate::geom::Scale::from_dpi(144));
        c.set_nav_state(true, false, false);
        let id = |c: &Chrome, kind, name| named(&c.tell(""), kind, name).id;
        let back = id(&c, Kind::Button, ui::BACK);
        let used = |c: &mut Chrome, id, how| {
            let done = c.event(Event::Used(id, how), &Mono);
            assert!(done.consumed);
            done.effects
        };
        let asked = used(&mut c, back, Use::Press);
        assert!(asked.contains(&Effect::App(AppRequest::Back)), "{asked:?}");
        let forward = id(&c, Kind::Button, ui::FORWARD);
        let asked = used(&mut c, forward, Use::Press);
        assert!(!asked.iter().any(|e| matches!(e, Effect::App(_))));
        used(&mut c, back, Use::Focus);
        assert_eq!(c.tell("").focus, Some(back));
        used(&mut c, FIELD, Use::Fill("a.example".into()));
        assert_eq!(c.address().text(), "a.example");
        used(&mut c, FIELD, Use::Fill("b.example".into()));
        assert_eq!(c.address().text(), "b.example");
        // What is in the page is for the page.
        let other = Id { whose: 7, key: 1 };
        assert!(!c.event(Event::Used(other, Use::Press), &Mono).consumed);
    }

    #[test]
    fn what_is_typed_and_what_is_open_is_said() {
        use crate::input::{Event, Key, KeyEvent, Modifiers};
        let mut c = Chrome::new(PlatformConfig::desktop(), Size::new(900, 600));
        let ctrl = |k| {
            let mods = Modifiers {
                ctrl: true,
                ..Modifiers::NONE
            };
            Event::Key(KeyEvent::with(k, mods))
        };
        c.event(ctrl(Key::Char('l')), &Mono);
        c.event(Event::Text("abc".into()), &Mono);
        let t = c.tell("");
        is_sound(&t);
        assert_eq!(t.focus, Some(FIELD));
        let field = named(&t, Kind::Field, ui::ADDRESS);
        assert_eq!(field.value.as_deref(), Some("abc"));
        c.open_menu(vec![
            MenuItem::Row {
                label: "Downloads".into(),
                keys: "Ctrl+J".into(),
                command: crate::shortcuts::Command::Reload,
                enabled: true,
            },
            MenuItem::Gap,
            MenuItem::Steps {
                label: "Zoom".into(),
                value: "100%".into(),
                less: crate::shortcuts::Command::Reload,
                more: crate::shortcuts::Command::Reload,
            },
        ]);
        let t = c.tell("");
        is_sound(&t);
        assert_eq!(named(&t, Kind::MenuItem, "Downloads").about, "Ctrl+J");
        let larger = named(&t, Kind::Button, ui::LARGER);
        assert!(larger.is.has(Marks::PRESSED));
        c.run(crate::shortcuts::Command::Find);
        let t = c.tell("");
        is_sound(&t);
        named(&t, Kind::Dialog, ui::FIND);
        assert_eq!(named(&t, Kind::Field, ui::FIND).value.as_deref(), Some(""));
    }
}
