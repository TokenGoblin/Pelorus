//! The browser state behind the window: tabs with history, the page in each, and the
//! compositing of the page under the chrome.
//!
//! Window-independent on purpose: events go in through [`Shell::handle`] with any
//! `PlatformWindow`, frames come out of [`Shell::frame`], so the tests drive it with
//! a mock window and no display.
//!
//! # A page is somewhere else
//!
//! What a site sent is read, laid out and drawn in a process of its own (ADR 057), which
//! this one speaks to through [`Pages`]. The window says what the reader did and gets
//! back pixels, a title, and what the page would have done: a link followed, a form
//! sent. It is all a request. What an address refers to, whether a load may start and
//! what goes on the clipboard are decided here ([`pages`]).
//!
//! # A page arrives later
//!
//! A page is fetched and then read while the tab goes on showing what it had. Only when
//! it can be shown does the history change, so stopping leaves everything as it was. A
//! tab waits for one page at a time and a new one replaces it.

mod again;
mod closed;
mod doors;
mod drift;
mod frames;
mod going;
mod hearing;
mod here;
mod input;
mod keeping;
mod leaving;
mod links;
mod locks;
mod pages;
mod picking;
mod plain;
#[cfg(feature = "mcp")]
pub mod programs;
#[cfg(not(feature = "mcp"))]
#[path = "shell/no_programs.rs"]
mod programs;
mod reading;
mod saying;
mod shared;
mod shelves;
mod windows;
mod within;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use px_ipc::mcp::GuestId;
use px_ipc::page::{Pages, Scrolled};
use px_layout::geom::px;
use px_net::browse::{Ask, Post, Source};
use px_net::transport::Cancel;
use px_paint::fonts::LayoutFonts;
use px_paint::raster::Canvas;
use px_ui::geom::{Point, Rect, Size};
use px_ui::input::{AppRequest, CursorShape, Effect, PlatformEffect};
use px_ui::paint;
use px_ui::places::{Past, PlacesTab};
use px_ui::platform::PlatformWindow;
use px_ui::settings::{Setting, SettingRow};
use px_ui::shortcuts::Command;
use px_ui::tabs::{Tab, TabId};
use px_ui::theme::Theme;
use px_ui::{Chrome, PlatformConfig};
use px_websec::referrer::ReferrerPolicy;

pub use self::reading::Seeking;

use self::closed::Closed;
use self::leaving::{Leave, Leaving};
use self::pages::{Doc, DocId, Errand};
use self::shared::Word;
pub use self::shared::{Link, Opening, Shared, Wake, What};
use crate::arrive::Arrived;
use crate::fonts::ChromeFont;
use crate::loads::{How, Loads, Step};
use crate::nav::{self, Location, NoAddress, Target};
use crate::saving::Saves;
use crate::search;
use crate::web::Net;

/// How often the loop looks for finished loads while there are any to wait for.
const POLL: Duration = Duration::from_millis(15);

/// How often it looks for what a page's scripts have to say by themselves, once they
/// have said nothing for so long.
const STILL: Duration = Duration::from_millis(100);
const LIVELY: Duration = Duration::from_secs(1);

/// How often it looks for that in tabs which nobody sees.
const BEHIND: Duration = Duration::from_secs(1);

/// How often it looks for what a page has to say to what it was told.
const SOON: Duration = Duration::from_millis(2);

/// How often it looks how a file that is being saved is getting on.
const PROGRESS: Duration = Duration::from_millis(150);

/// How long a window that closes waits for what it was saving to be tidied away.
const TIDY: Duration = Duration::from_secs(2);

/// How long a frame waits for a page to be drawn at the size it now has.
const PATIENCE: Duration = Duration::from_millis(40);

#[derive(Clone)]
struct Entry {
    at: Target,
    scroll: Scrolled,
    /// The document this entry shows. Entries that differ only in their fragment
    /// share one, so moving between them scrolls and loads nothing.
    doc: DocId,
    /// The form this page is the answer to.
    post: Option<Arc<Post>>,
    /// The reader has been told that loading it again sends the form again.
    warned: bool,
    /// It has been shown, so showing it again is no new visit.
    seen: bool,
    /// What the page knows this place by, if it made it.
    mark: Option<u32>,
    /// Its page went on from here by itself, so going back does not stop here: that
    /// would only lead to where the reader is.
    passed: bool,
    /// Where the frames of its page are, of those that have been somewhere else.
    frames: within::Frames,
}

struct TabState {
    id: TabId,
    history: Vec<Entry>,
    pos: usize,
    /// What is shown; `None` until the tab's first page can be.
    doc: Option<DocId>,
    /// Pages of the history that were left as they were, the last one last.
    kept: Vec<DocId>,
    loading: Option<Loading>,
    /// The page that the reader pressed something in last, if it is in what is shown.
    focus: Option<DocId>,
    /// A program opened it: it shares no cookies, storage or connections with the reader's
    /// own tabs, for as long as it is there.
    apart: bool,
    /// What it is called until its page is here, if it is one of the last time.
    name: String,
    /// The program, while it is connected.
    owner: Option<GuestId>,
    /// The tab with the link that this one was opened behind for.
    opener: Option<TabId>,
    /// The page with the script that opened it, as long as the two may reach each other.
    opened: Option<windows::Opened>,
    /// The name that a page gave it as it was made, and whose it is.
    called: Option<windows::Called>,
    /// A page opened it, so a page may close it.
    by_page: bool,
}

/// The longest history of a tab: a page can add to it as often as it likes.
const LONGEST: usize = 100;

/// How many pages of a tab are put aside as they are, and how many of all tabs.
const KEPT: usize = 5;
const KEPT_IN_ALL: usize = 12;

/// Somewhere to go, and what with.
struct Trip {
    at: Target,
    /// The reader asked for it by address, and not through a page.
    typed: bool,
    /// It is a form being sent.
    form: bool,
    post: Option<Arc<Post>>,
    /// The page that asked for it.
    by: Option<DocId>,
    /// The same where that is in another window.
    from: Option<Arc<Source>>,
    /// The page did so by itself: the reader did nothing in it that can mean this.
    alone: bool,
    /// What is there is to be saved, under this name if it is not empty.
    save: Option<String>,
    /// The reader has asked for that, and not only a page.
    saves: bool,
    /// To take the place of what is there in the history.
    replace: bool,
    /// In a tab of its own that stays behind the one that is seen.
    behind: bool,
    /// What the link says about how much of the page's address goes along.
    refers: Option<ReferrerPolicy>,
    /// It is here already.
    own: Option<Box<Arrived>>,
}

impl Trip {
    fn typed(at: Target) -> Trip {
        Trip {
            typed: true,
            by: None,
            ..Trip::from_page(at, DocId(0))
        }
    }

    fn from_page(at: Target, page: DocId) -> Trip {
        Trip {
            at,
            typed: false,
            form: false,
            post: None,
            by: Some(page),
            from: None,
            alone: false,
            save: None,
            saves: false,
            replace: false,
            behind: false,
            refers: None,
            own: None,
        }
    }
}

/// A page on its way into a tab.
struct Loading {
    /// Its number in [`Loads`], if it is from the web.
    id: Option<u64>,
    cancel: Cancel,
    goal: Goal,
    /// The page, once it has begun to arrive.
    doc: Option<DocId>,
    /// A page went here by itself.
    alone: bool,
    /// The places that the page has made after its own before it could be shown.
    more: Vec<Entry>,
}

/// What to do with the page when it can be shown.
enum Goal {
    /// Show it as a new history entry after the current one, or in its place.
    /// `typed` when the reader asked for it by address and not through a link.
    Go {
        entry: Box<Entry>,
        replace: bool,
        typed: bool,
    },
    /// Show it as the history entry it already has.
    Return { to: usize },
    /// Show it outside of the history: the reason an address was refused.
    Aside,
    /// It is shown, and its pictures and fonts are still coming.
    Finish,
}

impl TabState {
    fn at(&self) -> Option<&Target> {
        self.history.get(self.pos).map(|e| &e.at)
    }
    fn loc(&self) -> Option<&Location> {
        self.at().map(|t| &t.loc)
    }

    /// The address to show: where the tab is, or where the reader has just told it
    /// to go. A link's address is not shown until its page is: the page that is
    /// still there would be standing under a name it chose.
    fn shown_address(&self) -> Option<&Target> {
        match &self.loading {
            Some(Loading {
                goal: Goal::Go { entry, typed, .. },
                ..
            }) if *typed || self.doc.is_none() => Some(&entry.at),
            _ => self.at(),
        }
    }

    /// Make `entry` the current history entry, in place of the one that is or after
    /// it, dropping what was ahead.
    fn put(&mut self, entry: Entry, replace: bool) {
        self.history.truncate(self.pos + usize::from(!replace));
        self.history.push(entry);
        if self.history.len() > LONGEST {
            self.history.remove(0);
        }
        self.pos = self.history.len() - 1;
    }

    /// The place in the history that is one step from `from`, for the reader.
    fn step(&self, from: usize, back: bool) -> Option<usize> {
        let is_place = |i: &usize| self.history.get(*i).is_some_and(|e| !e.passed);
        if back {
            (0..from).rev().find(is_place)
        } else {
            (from + 1..self.history.len()).find(is_place)
        }
    }
}

pub struct Shell {
    chrome: Chrome,
    font: ChromeFont,
    theme: Theme,
    tabs: Vec<TabState>,
    /// Where other programs pass on what they open.
    links: Option<px_broker::links::Links>,
    listens: Option<Box<dyn Fn() -> Option<px_broker::links::Links>>>,
    /// The tabs as they are to be again next time.
    again: again::Again,
    /// Those that were closed, the last one last.
    closed: Vec<Closed>,
    active: usize,
    /// The page whose words are in the panel, and how many there have been.
    saying: Option<DocId>,
    next_saying: u64,
    /// The reader is about to leave a page that may mind.
    leaving: Option<Leaving>,
    /// The question whether to close although files are not saved yet, by its number, and
    /// since when it is there; no time once the reader has said yes.
    closing: Option<(u64, Option<Instant>)>,
    unsent: Option<plain::Unsent>,
    /// The window without a page and panels as it was drawn last, and from what.
    bare: Option<(px_paint::DisplayList, Canvas)>,
    /// The last picture of the window had nothing over the page, which was here.
    clean: Option<Rect>,
    /// The processes that hold the pages, and what is known of each page.
    pages: Box<dyn Pages>,
    docs: BTreeMap<DocId, Doc>,
    /// How long to wait for a page before a frame is drawn without it.
    patience: Duration,
    /// What only a window can do.
    errands: Vec<Errand>,
    /// Opens another window.
    opens: Option<shared::Opens>,
    /// The tab that was in front when that was last looked at.
    seen: Option<TabId>,
    /// The page the pointer went down in, until it is let go.
    held: Option<DocId>,
    /// The page that the middle button is down in, and where.
    pressed_middle: Option<(DocId, px_ui::geom::Point)>,
    /// Who had the keyboard before something was pressed in another page.
    focus_before: Option<DocId>,
    /// What the menu in a page is about.
    here: Option<here::Pressed>,
    /// The page that the pointer is over.
    pointed: Option<DocId>,
    /// Where in the page area the wheel was turned last, what was held down then, and whether
    /// it goes by notches.
    wheel_at: Option<((i32, i32), px_ipc::page::Mods, frames::Turning)>,
    /// The page that goes on by itself, and whether the middle button does that.
    drift: Option<drift::Drift>,
    drifts: bool,
    shape: CursorShape,
    /// Letters typed go into a field of the page.
    typing: bool,
    /// How many pages the last press of Tab may still go through.
    tabs_on: usize,
    /// Something to tell the reader about the page, until they do anything.
    words: Option<String>,
    /// Files that are being picked for a page, and the folder the last ones were in.
    picking: Option<picking::Picking>,
    /// Files that the reader brings from another program.
    brought: Option<picking::Held>,
    files_from: Option<std::path::PathBuf>,
    seeking: Option<Seeking>,
    /// The network handle (parsed lists, built on the first web load).
    net: Arc<Net>,
    loads: Loads,
    saves: Saves,
    /// What all windows have together, and the place of this one among them.
    shared: Arc<Shared>,
    seat: shared::Seat,
    /// Programs that use the browser.
    programs: programs::Programs,
    /// Programs that say what is in the window.
    hearing: hearing::Hearing,
    /// When a page last said something.
    heard: Instant,
}

impl Shell {
    /// A window over a network handle that is already set up, whose pages are held by
    /// `pages`.
    pub fn new(
        size: Size,
        config: PlatformConfig,
        theme: Theme,
        start: &[Target],
        net: Net,
        pages: Box<dyn Pages>,
    ) -> Shell {
        Shell::beside(&Shared::new(net), (size, config), theme, start, pages)
    }

    /// A window beside those that `shared` is of.
    pub fn beside(
        shared: &Arc<Shared>,
        (size, config): (Size, PlatformConfig),
        theme: Theme,
        start: &[Target],
        pages: Box<dyn Pages>,
    ) -> Shell {
        let net = Arc::clone(&shared.net);
        let mut s = Shell {
            chrome: Chrome::new(config, size),
            font: ChromeFont::new(),
            theme,
            tabs: Vec::new(),
            links: None,
            listens: None,
            again: again::Again::default(),
            closed: Vec::new(),
            active: 0,
            saying: None,
            next_saying: 0,
            leaving: None,
            closing: None,
            unsent: None,
            bare: None,
            clean: None,
            pages,
            docs: BTreeMap::new(),
            patience: PATIENCE,
            errands: vec![Errand::Redraw],
            opens: None,
            seen: None,
            held: None,
            pressed_middle: None,
            focus_before: None,
            here: None,
            pointed: None,
            wheel_at: None,
            drift: None,
            drifts: cfg!(windows),
            shape: CursorShape::Default,
            typing: false,
            tabs_on: 0,
            words: None,
            picking: None,
            brought: None,
            files_from: None,
            seeking: None,
            loads: Loads::new(Arc::clone(&net)),
            saves: Saves::default(),
            shared: Arc::clone(shared),
            seat: shared.sit(),
            programs: programs::Programs::default(),
            hearing: hearing::Hearing::default(),
            heard: Instant::now(),
            net,
        };
        for at in start {
            s.open_tab(at.clone());
        }
        if s.tabs.is_empty() {
            s.open_tab(Location::new_tab().into());
        }
        s.active = 0;
        s.sync();
        s
    }

    /// Have the window in these colours, and what is open of our own pages.
    fn wear(&mut self, theme: Theme) {
        if std::mem::replace(&mut self.theme, theme) == theme {
            return;
        }
        for i in 0..self.tabs.len() {
            let to = self.tabs.get(i).filter(|t| t.loading.is_none());
            let own = to.filter(|t| matches!(t.loc(), Some(Location::About(_))));
            if let Some(to) = own.map(|t| t.pos) {
                self.show(i, to);
            }
        }
        self.errands.push(Errand::Redraw);
    }

    /// How the system is asked to open a file that was saved, or to show it in its folder.
    pub fn open_saved_files(
        &mut self,
        hand: impl Fn(&std::path::Path, px_broker::outside::Way) -> std::io::Result<()> + 'static,
    ) {
        self.saves.hand = Some(Box::new(hand));
    }

    /// Where nothing is open an address is what comes next: have it written without a click.
    pub fn be_ready_for_address(&mut self) {
        if self.active_location() != Some(&Location::new_tab()) {
            return;
        }
        let effects = self.chrome.run(Command::FocusAddress);
        self.take_effects(effects);
    }

    fn take_effects(&mut self, effects: Vec<Effect>) {
        for e in effects {
            if let Effect::Platform(PlatformEffect::SetImeAllowed(on)) = e {
                self.errands.push(Errand::Ime(on));
            }
        }
        self.errands.push(Errand::Redraw);
    }

    /// Wait this long for a page before a frame is drawn without it. For tests, which
    /// would rather wait than see half of something.
    pub fn set_patience(&mut self, patience: Duration) {
        self.patience = patience;
    }

    /// The window is about to go: keep what is to be kept.
    pub fn close(&mut self) {
        let had_door = self.has_door();
        self.close_door();
        self.write_tabs(true);
        for i in 0..self.tabs.len() {
            self.give_up(i);
        }
        self.loads.end_all();
        // Half a file is deleted by the thread it is arriving on.
        self.saves.stop();
        let since = Instant::now();
        while self.saves.is_running() && since.elapsed() < TIDY {
            self.look_at_loads();
            std::thread::sleep(POLL);
        }
        self.shared.library().write(&self.net);
        self.net.finish();
        self.hand_on(had_door);
    }

    // -- inspection (tests and the binary's flags) --------------------------------

    /// The window around the page.
    pub fn chrome(&self) -> &Chrome {
        &self.chrome
    }

    pub fn active_title(&self) -> String {
        let t = self.tabs.get(self.active);
        t.map(|t| self.title_of(t)).unwrap_or_default()
    }

    pub fn tab_titles(&self) -> Vec<String> {
        self.tabs.iter().map(|t| self.title_of(t)).collect()
    }

    pub fn tab_ids(&self) -> Vec<TabId> {
        self.tabs.iter().map(|t| t.id).collect()
    }

    pub fn active_tab(&self) -> usize {
        self.active
    }

    /// Whether the active tab is waiting for a page or for what one needs.
    pub fn is_loading(&self) -> bool {
        self.tabs
            .get(self.active)
            .is_some_and(|t| t.loading.is_some())
    }

    /// How many pages the active tab can go back and forward through.
    pub fn history_len(&self) -> usize {
        self.tabs.get(self.active).map_or(0, |t| t.history.len())
    }

    /// How many pictures the page in the active tab has.
    pub fn picture_count(&self) -> usize {
        self.active_doc().map_or(0, |d| d.pictures as usize)
    }

    /// Whether the active tab has one of ours, saying why the page is not there.
    pub fn has_failed(&self) -> bool {
        self.active_doc().is_some_and(|d| d.failed)
    }

    /// How many trackers the page in the active tab has had to do without.
    pub fn tracker_count(&self) -> u32 {
        self.active_doc().map_or(0, |d| d.trackers)
    }

    /// The page in the active tab, by its number.
    pub fn page(&self) -> Option<px_ipc::page::PageId> {
        self.active_doc_id().map(DocId::page)
    }

    /// Scroll the active page so far down, for tests.
    pub fn set_scroll(&mut self, y: i32) {
        if let Some(doc) = self.active_doc_id() {
            let mut to = self.scrolled();
            to.document.1 = y;
            self.place(doc, Some(to), None);
            self.turn();
        }
    }

    pub fn active_location(&self) -> Option<&Location> {
        self.tabs.get(self.active).and_then(TabState::loc)
    }

    /// How far down the active page is scrolled.
    pub fn scroll(&self) -> i32 {
        self.scrolled().document.1
    }

    /// How far everything in the active page is scrolled.
    pub fn scrolled(&self) -> Scrolled {
        let tab = self.tabs.get(self.active);
        let entry = tab.and_then(|t| t.history.get(t.pos));
        entry.map(|e| e.scroll.clone()).unwrap_or_default()
    }

    pub fn address_text(&self) -> String {
        self.chrome
            .address()
            .display()
            .segments
            .iter()
            .map(|s| s.text.as_str())
            .collect()
    }

    /// What the reader is being told about the page.
    pub fn words(&self) -> Option<&str> {
        self.words.as_deref()
    }

    // -- state --------------------------------------------------------------------

    fn title_of(&self, t: &TabState) -> String {
        let title = t.doc.and_then(|d| self.docs.get(&d)).map(|d| &d.title);
        match title {
            Some(title) if !title.is_empty() => title.clone(),
            _ if t.doc.is_none() && !t.name.is_empty() => t.name.clone(),
            _ => t.loc().map(Location::fallback_title).unwrap_or_default(),
        }
    }

    /// Whether the tab that is seen can go back, and forward.
    fn ways(&self) -> (bool, bool) {
        let to = |back| {
            let t = self.tabs.get(self.active);
            t.is_some_and(|t| t.step(t.pos, back).is_some())
        };
        (to(true), to(false))
    }

    fn sync(&mut self) {
        self.settle(self.active);
        self.tabs_changed();
        let tabs: Vec<Tab> = self
            .tabs
            .iter()
            .map(|t| Tab {
                apart: t.apart,
                ..Tab::new(t.id, &self.title_of(t), t.loading.is_some())
            })
            .collect();
        let active = self.tabs.get(self.active).map(|t| t.id);
        self.chrome.set_tabs(tabs, active);
        // What was being typed was for the tab that was seen then.
        let was = std::mem::replace(&mut self.seen, active);
        let another = was.is_some() && was != active;
        if another {
            let effects = self.chrome.leave_address();
            self.take_effects(effects);
        }
        self.say_where();
        if let Some(t) = self.tabs.get(self.active) {
            self.chrome.set_url(
                t.shown_address()
                    .cloned()
                    .unwrap_or_else(|| Location::new_tab().into())
                    .display(),
            );
            self.chrome.set_nav_state(
                t.step(t.pos, true).is_some(),
                t.step(t.pos, false).is_some(),
                t.loading.is_some(),
            );
        }
        let seen = self.active_doc_id().and_then(|d| self.docs.get_mut(&d));
        if seen.is_some_and(|d| std::mem::take(&mut d.wants_paper)) {
            self.words = Some(px_brand::ui::WANTS_PDF.to_string());
        }
        if another {
            self.be_ready_for_address();
        }
        self.errands.push(Errand::Redraw);
    }

    fn new_doc_id(&mut self) -> DocId {
        DocId(self.shared.next_doc())
    }

    fn new_entry(&mut self, at: Target) -> Entry {
        Entry {
            at,
            scroll: Scrolled::default(),
            doc: self.new_doc_id(),
            post: None,
            warned: false,
            seen: false,
            mark: None,
            passed: false,
            frames: within::Frames::default(),
        }
    }

    /// A tab with nothing in it, in this place among the others.
    fn new_tab(&mut self, at: usize) -> usize {
        let id = TabId(self.shared.next_tab());
        let at = at.min(self.tabs.len());
        let tab = TabState {
            id,
            history: Vec::new(),
            pos: 0,
            doc: None,
            kept: Vec::new(),
            loading: None,
            focus: None,
            apart: false,
            name: String::new(),
            owner: None,
            opener: None,
            opened: None,
            called: None,
            by_page: false,
        };
        self.tabs.insert(at, tab);
        at
    }

    pub fn open_tab(&mut self, at: Target) {
        let entry = self.new_entry(at);
        self.active = self.new_tab(self.tabs.len());
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.history.push(entry);
        }
        self.show(self.active, 0);
        self.sync();
    }

    /// Stop waiting for whatever a tab is waiting for.
    fn give_up(&mut self, tab: usize) {
        self.let_go_on(tab);
        let Some(l) = self.tabs.get_mut(tab).and_then(|t| t.loading.take()) else {
            return;
        };
        l.cancel.cancel();
        if let Some(id) = l.id {
            self.loads.end(id);
        }
        match (l.goal, l.doc) {
            // What is there of it stays as it is.
            (Goal::Finish, Some(doc)) => self.stop_page(doc),
            (_, Some(doc)) => self.drop_doc(doc),
            _ => {}
        }
    }

    /// Go to `at` in the active tab (HTML "navigate"): within the page already
    /// shown when only the fragment differs, by loading it otherwise. Going to
    /// the very address shown replaces its history entry and does not add one.
    fn navigate(&mut self, tab: usize, mut trip: Trip) {
        // What is saved, and another place in the page, take nothing away.
        let stays = |s: &Self| {
            let t = s.tabs.get(tab)?;
            let e = t.history.get(t.pos)?;
            let here = e.at.loc == trip.at.loc && Some(e.doc) == t.doc;
            Some(here && trip.at.fragment.is_some() && trip.post.is_none())
        };
        if trip.save.is_none() && stays(self) != Some(true) {
            match self.let_leave(tab, Leave::Go(Box::new(trip))) {
                Some(Leave::Go(same)) => trip = *same,
                _ => return self.sync(),
            }
        }
        let typed = trip.typed;
        let mut entry = self.new_entry(trip.at);
        entry.post = trip.post;
        let Some(t) = self.tabs.get_mut(tab) else {
            return;
        };
        let here = t.history.get(t.pos);
        let replace = match &t.loading {
            // A page that goes on before it could be shown: this takes its place.
            Some(Loading {
                goal: Goal::Go { replace, .. },
                doc,
                ..
            }) if doc.is_some() && *doc == trip.by => *replace,
            _ => trip.replace || here.is_some_and(|e| e.at == entry.at),
        };
        let same_document = entry.at.fragment.is_some()
            && entry.post.is_none()
            && here.is_some_and(|e| e.at.loc == entry.at.loc && Some(e.doc) == t.doc);
        if same_document {
            // A page on its way back into the history may not find its place there.
            let returning = |l: &Loading| matches!(l.goal, Goal::Return { .. });
            if t.loading.as_ref().is_some_and(returning) {
                self.give_up(tab);
            }
            let Some(t) = self.tabs.get_mut(tab) else {
                return;
            };
            if let Some(e) = t.history.get(t.pos) {
                entry.doc = e.doc;
                entry.post = e.post.clone();
                entry.scroll = e.scroll.clone();
            }
            let (doc, fragment) = (entry.doc, entry.at.fragment.clone());
            t.put(entry, replace);
            self.tell_places(tab, doc);
            self.place(doc, None, fragment);
        } else {
            // A second press while a form is on its way does not send it twice.
            if let Some(Loading {
                goal: Goal::Go { entry: other, .. },
                ..
            }) = &t.loading
                && entry.post.is_some()
                && (&other.at, &other.post) == (&entry.at, &entry.post)
            {
                return;
            }
            let from = trip.by.and_then(|d| self.docs.get(&d)?.from.clone());
            let from = from.or(trip.from);
            let ask = match &entry.at.loc {
                Location::Web(url) => Some(Ask {
                    url: url.clone(),
                    post: entry.post.clone(),
                    from,
                    form: trip.form,
                    acted: !trip.alone,
                    named: trip.save.clone(),
                    saves: trip.saves,
                    refers: trip.refers,
                    as_it_is: typed,
                    ..Ask::default()
                }),
                _ => None,
            };
            let own = trip.own.map(|p| *p).or_else(|| entry.at.loc.open());
            let goal = Goal::Go {
                entry: Box::new(entry),
                replace,
                typed,
            };
            self.load(tab, goal, ask, own);
            if let Some(l) = self.tabs.get_mut(tab).and_then(|t| t.loading.as_mut()) {
                l.alone = trip.alone;
            }
        }
        self.sync();
    }

    /// Begin a page for a tab: the one that `ask` asks the web for, or else `own`.
    fn load(&mut self, tab: usize, goal: Goal, ask: Option<Ask>, own: Option<Arrived>) {
        self.give_up(tab);
        let cancel = Cancel::default();
        let how = self.how(tab);
        let made = own.as_ref().and_then(|p| p.from.clone());
        let id = match (ask, made) {
            (Some(ask), _) => Some(self.loads.start(ask, how, &cancel)),
            (None, Some(source)) => Some(self.loads.stand_in(source, how, &cancel)),
            (None, None) => None,
        };
        if let Some(t) = self.tabs.get_mut(tab) {
            t.loading = Some(Loading {
                id,
                cancel,
                goal,
                doc: None,
                alone: false,
                more: Vec::new(),
            });
        }
        if let Some(page) = own {
            self.arrive(tab, page);
        }
    }

    /// How something is fetched for a tab.
    fn how(&self, tab: usize) -> How {
        self.tabs.get(tab).map_or(How::default(), |t| How {
            apart: t.apart,
            saves: !t.apart && !self.programs.is_driven(t.id),
        })
    }

    fn go_history(&mut self, back: bool) {
        self.settle(self.active);
        let Some(t) = self.tabs.get(self.active) else {
            return;
        };
        // A second Back while the first is still loading goes one further.
        let from = match &t.loading {
            Some(Loading {
                goal: Goal::Return { to },
                ..
            }) => *to,
            _ => t.pos,
        };
        if let Some(to) = t.step(from, back) {
            self.show(self.active, to);
        }
        self.sync();
    }

    /// Show history entry `to` of a tab where the reader left it, loading its page
    /// again unless it is the one already there. Reload is this with the current
    /// entry, after which the page is a new one.
    fn show(&mut self, tab: usize, to: usize) {
        let elsewhere = self.tabs.get(tab).is_some_and(|t| {
            let doc = t.history.get(to).map(|e| e.doc);
            to == t.pos || t.doc != doc
        });
        if elsewhere && self.let_leave(tab, Leave::Show(to)).is_none() {
            return;
        }
        let finishes = |t: &TabState| {
            let goal = t.loading.as_ref().map(|l| &l.goal);
            matches!(goal, Some(Goal::Finish))
        };
        // Another place in a page that is still on its way takes nothing from it.
        if elsewhere || !self.tabs.get(tab).is_some_and(finishes) {
            self.give_up(tab);
        }
        let Some(t) = self.tabs.get_mut(tab) else {
            return;
        };
        let here = t.pos;
        let Some(entry) = t.history.get_mut(to) else {
            return;
        };
        let (doc, scroll) = (entry.doc, entry.scroll.clone());
        let place = (entry.at.clone(), entry.mark);
        let kept = t.kept.contains(&doc);
        if to != here && t.doc == Some(doc) {
            let was = t.history.get(here).map(|e| (e.at.clone(), e.mark));
            t.pos = to;
            if was != Some(place) {
                self.travel(tab);
                self.place(doc, Some(scroll), None);
            }
            self.frames_go_back(tab);
        } else if to != here && kept {
            t.pos = to;
            // Before it wakes, and says so to itself.
            self.tell_places(tab, doc);
            self.swap_doc(tab, doc);
            self.travel(tab);
            self.place(doc, Some(scroll), None);
            self.frames_go_back(tab);
        } else if entry.post.is_some() && (!entry.warned || to != here) {
            // Loading it is sending the form again, which only the reader can want.
            entry.warned = true;
            let words = "This page is the answer to a form you sent. \
                         Reload to send the form again.";
            let is_there = to == here && t.doc == Some(doc);
            let name = entry.at.loc.fallback_title();
            if is_there && self.docs.get(&doc).is_some_and(|d| d.from.is_some()) {
                self.words = Some(words.to_string());
            } else {
                let page = Arrived::failed(&px_pages::error_page(&name, words));
                self.load(tab, Goal::Return { to }, None, Some(page));
            }
        } else {
            let ask = match &entry.at.loc {
                Location::Web(url) => {
                    entry.warned = false;
                    Some(Ask {
                        post: entry.post.clone(),
                        anew: to == here,
                        as_it_is: true,
                        ..Ask::for_url(url)
                    })
                }
                _ => None,
            };
            let own = entry.at.loc.open();
            self.load(tab, Goal::Return { to }, ask, own);
        }
    }

    // -- pages that arrive --------------------------------------------------------

    /// Put what has finished loading in place, do what the pages ask, and say when to
    /// look again: `None` when nothing is on its way.
    pub fn poll(&mut self, window: &mut dyn PlatformWindow) -> Option<Duration> {
        self.wake(self.active);
        let mut news = self.tell_downloads();
        news |= self.look_at_loads();
        news |= self.look_at_files();
        news |= self.turn();
        news |= self.look_at_programs();
        news |= self.look_at_links();
        news |= self.look_at_windows();
        let to_drift = self.drift_on();
        let to_leave = self.wait_for_leave();
        self.show_saying();
        if news {
            self.heard = Instant::now();
            self.errands.push(Errand::Redraw);
        }
        self.run_errands(window);
        self.tell_input_method(window);
        self.tell_what_there_is(window);
        let active = self.active_doc_id();
        let shown = active.map(|d| self.tree_of(d)).unwrap_or_default();
        // One that waits for the reader is not what the window waits for.
        let waits = self.saying.is_none() && shown.iter().any(|d| !self.is_settled(*d));
        let loads = self.tabs.iter().any(|t| t.loading.is_some())
            || self.waits_for_files()
            || self.loads.is_fetching()
            || self.frames_coming();
        let wait = if waits {
            Some(SOON)
        } else if loads || self.held.is_some() {
            Some(POLL)
        } else if self.loads.is_listening()
            || shown.iter().any(|d| self.is_astir(*d))
            || self.linked().iter().any(|d| self.may_say_more(*d))
        {
            // One that moves is heard in time for its next picture.
            let lively = self.heard.elapsed() < LIVELY;
            Some(if lively { POLL } else { STILL })
        } else if self.saves.is_running() {
            Some(PROGRESS)
        } else {
            let mut docs = self.tabs.iter().filter_map(|t| t.doc);
            docs.any(|d| self.may_say_more(d)).then_some(BEHIND)
        };
        let waits = [
            wait,
            self.programs_wait(),
            to_leave,
            to_drift,
            self.write_tabs(false),
        ];
        waits.into_iter().flatten().min()
    }

    fn is_astir(&self, doc: DocId) -> bool {
        self.docs.get(&doc).is_some_and(|d| d.astir)
    }

    /// Whether a page that nobody looks at has more to say, or has not answered yet.
    fn may_say_more(&self, doc: DocId) -> bool {
        let is = |d: &DocId| self.is_astir(*d) || !self.is_settled(*d);
        self.tree_of(doc).iter().any(is)
    }

    /// Take in what the loads have. Returns whether there was anything.
    fn look_at_loads(&mut self) -> bool {
        let mut changed = false;
        for (id, step) in self.loads.finished() {
            let waits = |t: &TabState| t.loading.as_ref().is_some_and(|l| l.id == Some(id));
            let tab = self.tabs.iter().position(waits);
            let step = match step {
                Step::Saved(end) => {
                    self.loads.end(id);
                    self.saves.end(id, end);
                    self.tell_downloads();
                    changed = true;
                    continue;
                }
                other => other,
            };
            let step = match self.hear_of_page(id, step) {
                Some(other) => other,
                None => continue,
            };
            let step = match self.hear_of_frame(id, step) {
                Some(other) => other,
                None => {
                    changed = true;
                    continue;
                }
            };
            // No tab waits for a load that was stopped or replaced.
            let Some(tab) = tab else { continue };
            match step {
                Step::Page(page) => {
                    self.arrive(tab, *page);
                    changed = true;
                }
                Step::Saving(_) | Step::Nothing => {
                    let l = self.tabs.get_mut(tab).and_then(|t| t.loading.take());
                    if let (Step::Saving(what), Some(l)) = (step, l) {
                        self.saves.begin(id, what, l.cancel);
                        self.tell_downloads();
                        self.chrome.show_downloads();
                    } else {
                        self.loads.end(id);
                    }
                    // No page: what is there stays. A tab opened for this has nothing.
                    if self.tabs.get(tab).is_some_and(|t| t.doc.is_none()) {
                        let note = nav::note_page("There is no page at this address.");
                        self.load(tab, Goal::Aside, None, Some(Arrived::failed(&note)));
                    }
                    self.sync();
                    changed = true;
                }
                // They have been seen to.
                Step::Saved(_)
                | Step::Body(..)
                | Step::Base(_)
                | Step::Tracker
                | Step::Got { .. }
                | Step::Goes { .. }
                | Step::Cookies(_) => {}
            }
        }
        changed
    }

    /// Have the downloads panel say how things are. Returns whether that is news.
    fn tell_downloads(&mut self) -> bool {
        let rows = self.saves.rows();
        let news = rows != self.chrome.downloads().rows();
        if news {
            self.chrome.set_downloads(rows);
        }
        news
    }

    /// The downloads, as the panel lists them.
    pub fn downloads(&self) -> &[px_ui::downloads::DownloadRow] {
        self.chrome.downloads().rows()
    }

    /// Do what the reader asked of the browser.
    pub fn apply(&mut self, r: AppRequest) {
        self.request(r);
        self.sync();
        self.turn();
    }

    fn request(&mut self, r: AppRequest) {
        if matches!(
            r,
            AppRequest::Navigate(_) | AppRequest::Back | AppRequest::Forward | AppRequest::Reload
        ) && let Some(t) = self.tabs.get(self.active)
        {
            self.programs.reader_acts(t.id);
        }
        match r {
            AppRequest::ReopenTab => self.reopen_tab(),
            AppRequest::NewWindow => self.open_window(What::Nothing),
            AppRequest::PrivateWindow => self.open_window(What::Private),
            AppRequest::Privacy => self.open_tab(Location::privacy().into()),
            AppRequest::NewTab => self.open_tab(Location::new_tab().into()),
            AppRequest::Tab { tab, act } => self.act_on_tab(tab, act),
            AppRequest::CloseTab(id) => {
                if let Some(i) = self.tabs.iter().position(|t| t.id == id) {
                    if self.let_leave(i, Leave::Tab).is_none() {
                        return;
                    }
                    self.give_up(i);
                    let back = self.back_from(i);
                    let t = self.tabs.remove(i);
                    if i < self.active {
                        self.active -= 1;
                    }
                    self.tell_closed(id);
                    if let Some(to) = back.and_then(|b| self.tabs.iter().position(|t| t.id == b)) {
                        self.active = to;
                    }
                    for doc in t.kept.iter().copied().chain(t.doc) {
                        self.drop_doc(doc);
                    }
                    self.keep_closed(i, &t);
                    self.with_sites(|_, sites| sites.kept.forget_tab(id));
                    self.programs.forget_tab(id);
                }
                if self.tabs.is_empty() {
                    self.open_tab(Location::new_tab().into());
                }
                self.active = self.active.min(self.tabs.len() - 1);
            }
            AppRequest::ActivateTab(id) => {
                if let Some(i) = self.tabs.iter().position(|t| t.id == id) {
                    self.active = i;
                }
            }
            AppRequest::MoveTab { tab, to } => {
                if let Some(from) = self.tabs.iter().position(|t| t.id == tab) {
                    let active_id = self.tabs.get(self.active).map(|t| t.id);
                    let t = self.tabs.remove(from);
                    self.tabs.insert(to.min(self.tabs.len()), t);
                    self.active = self
                        .tabs
                        .iter()
                        .position(|t| Some(t.id) == active_id)
                        .unwrap_or(0);
                }
            }
            AppRequest::Navigate(text) => match Target::read(&text) {
                Ok(at) => self.navigate(self.active, Trip::typed(at)),
                Err(NoAddress::Words) => self.search(text.trim()),
                Err(NoAddress::Why(why)) => {
                    // Show the reason in this tab, outside its history.
                    let page = Arrived::failed(&nav::error_page(&why));
                    self.load(self.active, Goal::Aside, None, Some(page));
                }
            },
            AppRequest::Back => self.go_history(true),
            AppRequest::Forward => self.go_history(false),
            AppRequest::Reload => {
                if let Some(to) = self.tabs.get(self.active).map(|t| t.pos) {
                    self.show(self.active, to);
                }
            }
            AppRequest::Stop => {
                self.give_up(self.active);
                // A tab opened for this page has nothing else to go back to.
                if self.active_doc_id().is_none() {
                    let page = Arrived::failed(&nav::error_page("Loading this page was stopped."));
                    self.load(self.active, Goal::Aside, None, Some(page));
                }
            }
            AppRequest::OpenMenu(_) => {
                self.shared.library().load(&self.net);
                let items = self.menu_items();
                self.chrome.open_menu(items);
            }
            AppRequest::Here(what) => self.do_here(what),
            AppRequest::Find(what) => self.find(what),
            AppRequest::FindStep { back } => self.find_step(back),
            AppRequest::FindClosed => self.find_closed(),
            AppRequest::Zoom(step) => self.change_zoom(step),
            AppRequest::Download { id, act } => {
                if let Some(why) = self.saves.act(id, act) {
                    self.words = Some(why.to_string());
                }
                self.tell_downloads();
            }
            AppRequest::OpenPlaces(tab) => self.show_places(tab),
            AppRequest::Files(act) => self.files(act),
            AppRequest::Answer(yes) => self.answer_program(yes),
            AppRequest::Reply(reply) => self.answer_page(reply),
            AppRequest::ForgetPlace { tab, url } => {
                self.shared.library().forget(&self.net, tab, &url);
                if tab == PlacesTab::History {
                    self.forget_closed(Some(&url));
                }
                self.show_places(tab);
            }
            AppRequest::NameBookmark { url, title, folder } => {
                self.shared.library().name(&self.net, &url, &title, &folder);
                self.show_places(PlacesTab::Bookmarks);
            }
            AppRequest::ForgetHistory(past) => {
                let gone = self.shared.library().forget_history(&self.net, past);
                for url in gone {
                    self.forget_closed(Some(&url));
                }
                if past == Past::All {
                    self.forget_closed(None);
                }
                self.show_places(PlacesTab::History);
            }
            AppRequest::ImportBookmarks => self.choose_bookmarks(),
            AppRequest::UndoImport => {
                self.shared.library().take_out_again(&self.net);
                self.show_places(PlacesTab::Bookmarks);
            }
            AppRequest::ExportBookmarks => {
                let page = self.shared.library().page(&self.net).into_bytes();
                self.save_file(px_brand::ui::BOOKMARKS_FILE, "text/html", page);
            }
            AppRequest::ToggleBookmark => {
                if let Some(url) = self.page_address() {
                    let title = self.tabs.get(self.active).map(|t| self.title_of(t));
                    let title = title.unwrap_or_default();
                    self.shared.library().toggle(&self.net, &url, &title);
                    self.show_places(PlacesTab::Bookmarks);
                }
            }
            AppRequest::Paper => {
                if let Some(id) = self.active_doc_id() {
                    self.print(id, false);
                }
            }
            AppRequest::ToggleTrackers => {
                if let Some(Location::Web(url)) = self.active_location().cloned() {
                    let everything = !self.net.is_spared(&url);
                    self.net.spare(&url, everything);
                    self.request(AppRequest::Reload);
                }
            }
            AppRequest::Offer(typed) => {
                let list = self.shared.library().offers(&self.net, &typed);
                self.chrome.set_offers(list);
            }
            AppRequest::OpenSettings => self.show_settings(None),
            AppRequest::Set { setting, on } => {
                let done = match setting {
                    Setting::RememberSites => self.net.set_remember_sites(on),
                    Setting::BlockTrackers => self.net.set_block_trackers(on),
                    Setting::LetPrograms => self.let_programs(on),
                    Setting::SameSearch => self.net.set_same_search(on),
                    Setting::Light => {
                        let done = self.net.set_light(on);
                        if done.is_ok() {
                            self.wear(if on { Theme::Light } else { Theme::Dark });
                        }
                        done
                    }
                    Setting::KeepTabs => {
                        let done = self.net.set_keep_tabs(on);
                        let keeps = self.net.settings().is_ok_and(|s| s.keep_tabs);
                        self.keeps_tabs_changed(keeps);
                        done
                    }
                    Setting::KeepHistory => {
                        let done = self.net.set_keep_history(on);
                        let keeps = self.net.settings().is_ok_and(|s| s.keep_history);
                        if keeps == on {
                            self.shared.library().keeps_changed(&self.net, on);
                        }
                        done
                    }
                };
                self.seat.tell_others(|| Word::Settings(setting));
                self.show_settings(done.err().map(|why| (setting, why)));
            }
        }
    }

    /// Somebody is to be asked about words that are no address: who the reader always asks, or
    /// who they pick now.
    fn search(&mut self, words: &str) {
        let who = self.net.searches_with();
        let url = who.and_then(|w| search::address(w, words));
        let at = url.map_or_else(|| Location::words(words).into(), |u| Target::web(&u));
        self.navigate(self.active, Trip::typed(at));
    }

    /// Have the settings panel say how things are, and what came of the last press.
    fn show_settings(&mut self, trouble: Option<(Setting, &'static str)>) {
        let now = self.net.settings();
        let row = |setting, label: &str, about: &str, on: bool| SettingRow {
            setting,
            label: label.to_string(),
            about: about.to_string(),
            on,
            enabled: now.is_ok(),
            copy: None,
            trouble: trouble
                .filter(|(s, _)| *s == setting)
                .map(|(_, why)| why.to_string()),
        };
        let mut rows = vec![
            row(
                Setting::RememberSites,
                px_brand::ui::REMEMBER_SITES,
                px_brand::ui::REMEMBER_SITES_ABOUT,
                now.is_ok_and(|s| s.remember_sites),
            ),
            row(
                Setting::KeepHistory,
                px_brand::ui::KEEP_HISTORY,
                px_brand::ui::KEEP_HISTORY_ABOUT,
                now.is_ok_and(|s| s.keep_history),
            ),
            row(
                Setting::KeepTabs,
                px_brand::ui::KEEP_TABS,
                px_brand::ui::KEEP_TABS_ABOUT,
                now.is_ok_and(|s| s.keep_tabs),
            ),
            row(
                Setting::BlockTrackers,
                px_brand::ui::BLOCK_TRACKERS,
                px_brand::ui::BLOCK_TRACKERS_ABOUT,
                self.net.blocks_trackers(),
            ),
            row(
                Setting::SameSearch,
                px_brand::ui::SAME_SEARCH,
                px_brand::ui::SAME_SEARCH_ABOUT,
                now.is_ok_and(|s| s.same_search),
            ),
            row(
                Setting::Light,
                px_brand::ui::LIGHT,
                px_brand::ui::LIGHT_ABOUT,
                self.theme == Theme::Light,
            ),
        ];
        if cfg!(feature = "mcp") {
            rows.push(self.programs_row(row(
                Setting::LetPrograms,
                px_brand::ui::LET_PROGRAMS,
                px_brand::ui::LET_PROGRAMS_ABOUT,
                now.is_ok_and(|s| s.let_programs),
            )));
        }
        // Why nothing can be changed here is said once, under them all.
        if let (Err(why), Some(last)) = (now, rows.last_mut()) {
            last.trouble = Some(why.to_string());
        }
        self.chrome.set_settings(rows, &self.font);
    }

    fn show_places(&mut self, tab: PlacesTab) {
        let view = self.shared.library().view(&self.net, tab);
        self.chrome.set_places(view, &self.font);
    }

    /// The address of the page in the active tab, if it is one to come back to.
    fn page_address(&self) -> Option<String> {
        match self.active_location()? {
            Location::Web(url) => Some(url.clone()),
            Location::File(p) => {
                let abs = std::path::absolute(p).ok()?;
                Some(px_websec::reference::file_url(&abs.to_string_lossy()))
            }
            Location::About(_) => None,
        }
    }

    // -- frames -------------------------------------------------------------------

    /// The part of the frame that shows the page. This and all that a page says and is told
    /// is in pixels of the screen, and what the chrome has to do with in logical ones.
    ///
    /// On the whole screen it goes on under the end of the screen while the tabs and the
    /// toolbar are over it.
    pub fn view(&self) -> Rect {
        let mut r = self.chrome.in_frame(self.chrome.page_rect());
        if self.chrome.is_full_screen() {
            let all = self.chrome.physical_size();
            (r.w, r.h) = (all.w, all.h);
        }
        Rect::new(r.x, r.y, r.w.max(1), r.h.max(1))
    }

    /// How large the window is on the screen now.
    pub fn fit(&mut self, window: &dyn PlatformWindow) {
        self.chrome.fit(window.scale(), window.frame_size());
        self.chrome.set_maximised(window.is_maximised());
    }

    /// The whole window: chrome, then the page blitted into its area.
    pub fn frame(&mut self) -> Option<Canvas> {
        self.frame_over(None)
    }

    /// The same, on the last one that it gave if that is there: mostly only the page is not as
    /// it was.
    pub fn frame_over(&mut self, last: Option<Canvas>) -> Option<Canvas> {
        self.turn();
        // Rather a moment late than at the wrong size.
        let since = Instant::now();
        while self.is_behind() && since.elapsed() < self.patience {
            self.pages
                .wait(self.patience.saturating_sub(since.elapsed()));
            self.look_at_loads();
            self.turn();
        }
        let s = self.chrome.physical_size();
        let (w, h) = (
            u32::try_from(s.w).ok()?.max(1),
            u32::try_from(s.h).ok()?.max(1),
        );
        let mut list = px_paint::DisplayList::new();
        paint::paint(
            &self.chrome,
            &self.font,
            self.theme,
            Point::default(),
            &mut list,
        );
        let is =
            |f: &&(px_paint::DisplayList, Canvas)| f.0 == list && (f.1.width, f.1.height) == (w, h);
        let v = self.view();
        let clean = std::mem::take(&mut self.clean) == Some(v);
        let mut cv = if let Some((_, as_it_was)) = self.bare.as_ref().filter(is) {
            last.filter(|l| clean && (l.width, l.height) == (w, h))
                .unwrap_or_else(|| as_it_was.clone())
        } else {
            let cv = px_paint::raster::rasterize_with(&list, w, h, &LayoutFonts).ok()?;
            self.bare = Some((list, cv.clone()));
            cv
        };
        let scale = self.chrome.scale();
        let radius = self.chrome.config().window_radius * scale;
        // Where no page is drawn yet it is as white as an empty one, or as dark as ours.
        let page = self.active_doc_id().and_then(|d| self.picture_of(d));
        let covers =
            |p: &std::borrow::Cow<'_, Canvas>| (p.width as i32, p.height as i32) == (v.w, v.h);
        if !page.as_ref().is_some_and(covers) {
            let mut blank = Canvas::new(v.w as u32, v.h as u32).ok()?;
            let ours = matches!(self.active_location(), Some(Location::About(_)));
            if ours && self.theme == Theme::Dark {
                let px_brand::palette::Rgb(r, g, b) = px_brand::palette::NAVY;
                blank.pixels.as_chunks_mut().0.fill([r, g, b, 255]);
            }
            blit(&mut cv, &blank, v.x, v.y, radius);
        }
        if let Some(page) = page {
            blit(&mut cv, &page, v.x, v.y, radius);
        }
        let mut over = px_paint::DisplayList::new();
        if let Some(words) = &self.words {
            let v = self.chrome.in_frame(self.chrome.page_rect());
            let area = px_paint::Rect {
                x: px(v.x),
                y: px(v.y),
                width: px(v.w),
                height: px(v.h),
            };
            let zoom = u32::try_from(100 * scale).unwrap_or(100);
            let zoom = px_paint::control::Zoom(zoom);
            px_paint::control::draw_words(&mut over, area, words, zoom);
        }
        paint::paint_panels(
            &self.chrome,
            &self.font,
            self.theme,
            Point::default(),
            &mut over,
        );
        if over.items.is_empty() {
            self.clean = Some(v);
        } else {
            px_paint::raster::rasterize_over(&mut cv, &over, &LayoutFonts).ok()?;
        }
        Some(cv)
    }
}

/// Copy `src` into `dst` at (`x`, `y`), clipped to `dst`, leaving the chrome's own
/// pixels in the bottom corners of a rounded window (`radius` px, 0 for square).
fn blit(dst: &mut Canvas, src: &Canvas, x: i32, y: i32, radius: i32) {
    for row in 0..src.height as i32 {
        let dy = y + row;
        if dy < 0 || dy >= dst.height as i32 {
            continue;
        }
        let x0 = x.max(0);
        let x1 = (x + src.width as i32).min(dst.width as i32);
        if x0 >= x1 {
            continue;
        }
        let s = (row as usize * src.width as usize + (x0 - x) as usize) * 4;
        let d = (dy as usize * dst.width as usize + x0 as usize) * 4;
        let n = (x1 - x0) as usize * 4;
        let Some(from) = src.pixels.get(s..s + n) else {
            continue;
        };
        // Rows within `radius` of the window's bottom edge lose their corner pixels.
        let up = dst.height as i32 - 1 - dy;
        let inset = if radius > 0 && up < radius {
            let dyc = radius - 1 - up;
            let half =
                (i64::from(radius) * i64::from(radius) - i64::from(dyc) * i64::from(dyc)).max(0);
            radius - (half as f64).sqrt() as i32
        } else {
            0
        };
        let (a, b) = (x0.max(inset), x1.min(dst.width as i32 - inset));
        if a >= b {
            continue;
        }
        let (fa, ta) = (((a - x0) * 4) as usize, ((a - x0) * 4) as usize);
        let len = ((b - a) * 4) as usize;
        if let (Some(f), Some(t)) = (
            from.get(fa..fa + len),
            dst.pixels.get_mut(d + ta..d + ta + len),
        ) {
            t.copy_from_slice(f);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use px_page::Local;
    use px_page::view::KEY_STEP;
    use px_ui::input::{Button, Event, Key, KeyEvent, PointerEvent, PointerKind, WheelEvent};
    use px_ui::platform::PlatformError;

    #[derive(Default)]
    struct Mock {
        redraws: usize,
        cursor: Option<CursorShape>,
    }

    impl PlatformWindow for Mock {
        fn config(&self) -> PlatformConfig {
            PlatformConfig::desktop()
        }
        fn size(&self) -> Size {
            Size::new(900, 600)
        }
        fn present(&mut self, _: &Canvas, _: Rect) -> Result<(), PlatformError> {
            Ok(())
        }
        fn set_cursor(&mut self, s: CursorShape) {
            self.cursor = Some(s);
        }
        fn set_ime_allowed(&mut self, _: bool) {}
        fn set_ime_cursor_area(&mut self, _: Rect) {}
        fn clipboard_write(&mut self, _: &str) {}
        fn clipboard_request_read(&mut self) {}
        fn window_action(&mut self, _: px_ui::input::WindowAction) {}
        fn request_redraw(&mut self) {
            self.redraws += 1;
        }
    }

    fn shell(start: &[Location]) -> Shell {
        over(start, &Local::default())
    }

    fn over(start: &[Location], pages: &Local) -> Shell {
        let start: Vec<Target> = start.iter().cloned().map(Target::from).collect();
        let mut s = Shell::new(
            Size::new(900, 600),
            PlatformConfig::desktop(),
            Theme::Light,
            &start,
            Net::default(),
            Box::new(pages.clone()),
        );
        s.frame();
        s
    }

    /// As far down as the page in the active tab can be scrolled.
    fn bottom(s: &Shell, pages: &Local) -> i32 {
        let h = s.view().h;
        pages.look(s.page().unwrap(), |v| v.laid().unwrap().max_scroll(h))
    }

    /// The markup of that page.
    fn source(s: &Shell, pages: &Local) -> String {
        pages.look(s.page().unwrap(), |v| v.loaded().0.to_string())
    }

    fn click(s: &mut Shell, w: &mut Mock, x: i32, y: i32) {
        for kind in [
            PointerKind::Move,
            PointerKind::Down(Button::Primary),
            PointerKind::Up(Button::Primary),
        ] {
            s.handle(w, Event::Pointer(PointerEvent::new(x, y, kind)));
        }
    }

    /// Let everything that is loading arrive.
    fn settle(s: &mut Shell, w: &mut Mock) {
        let until = std::time::Instant::now() + Duration::from_secs(20);
        while let Some(wait) = s.poll(w) {
            assert!(std::time::Instant::now() < until, "a load never ended");
            std::thread::sleep(wait);
        }
        s.frame();
    }

    fn tmp(name: &str, body: &str) -> std::path::PathBuf {
        // A directory for each test, which has a thread of its own: one that writes a
        // page another is reading leaves it with an empty one.
        let thread = format!("{:?}", std::thread::current().id());
        let n: String = thread.chars().filter(char::is_ascii_digit).collect();
        let dir = std::env::temp_dir().join(format!("px-shell-test-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, body).unwrap();
        p
    }

    #[test]
    fn wheel_and_keys_scroll_and_clamp() {
        let mut s = shell(&[Location::About("long".into())]);
        let mut w = Mock::default();
        assert_eq!(s.scroll(), 0);
        s.handle(&mut w, Event::Wheel(WheelEvent::new(300, 300, 0, 96)));
        assert_eq!(s.scroll(), 96);
        s.handle(&mut w, Event::Wheel(WheelEvent::new(300, 300, 0, -480)));
        assert_eq!(s.scroll(), 0);
        s.handle(&mut w, Event::Key(KeyEvent::new(Key::End)));
        let max = s.scroll();
        assert!(max > 500);
        s.handle(&mut w, Event::Key(KeyEvent::new(Key::PageDown)));
        assert_eq!(s.scroll(), max);
        s.handle(&mut w, Event::Key(KeyEvent::new(Key::Home)));
        assert_eq!(s.scroll(), 0);
        s.handle(&mut w, Event::Key(KeyEvent::new(Key::Char(' '))));
        assert!(s.scroll() > 100);
        assert!(w.redraws > 0);
    }

    #[test]
    fn the_middle_button_has_a_page_go_on_by_itself() {
        let press = |s: &mut Shell, w: &mut Mock, kinds: &[(PointerKind, i32, i32)]| {
            for (kind, x, y) in kinds {
                s.handle(w, Event::Pointer(PointerEvent::new(*x, *y, *kind)));
            }
        };
        let wait = |s: &mut Shell, w: &mut Mock| {
            for _ in 0..12 {
                s.poll(w);
                std::thread::sleep(Duration::from_millis(16));
            }
            s.poll(w);
            s.scroll()
        };
        let (down, up) = (
            PointerKind::Down(Button::Middle),
            PointerKind::Up(Button::Middle),
        );
        let mut s = shell(&[Location::About("long".into())]);
        let mut w = Mock::default();
        // Not where nobody knows it.
        s.set_drifts(false);
        press(&mut s, &mut w, &[(down, 300, 200), (up, 300, 200)]);
        press(&mut s, &mut w, &[(PointerKind::Move, 300, 500)]);
        assert_eq!(wait(&mut s, &mut w), 0);
        s.set_drifts(true);
        press(&mut s, &mut w, &[(down, 300, 200), (up, 300, 200)]);
        assert_eq!(w.cursor, Some(CursorShape::Move));
        // Near to where it was pressed it stays.
        press(&mut s, &mut w, &[(PointerKind::Move, 304, 206)]);
        assert_eq!(wait(&mut s, &mut w), 0);
        press(&mut s, &mut w, &[(PointerKind::Move, 300, 500)]);
        let far = wait(&mut s, &mut w);
        assert!(far > 200, "{far}");
        press(&mut s, &mut w, &[(PointerKind::Move, 300, 100)]);
        let back = wait(&mut s, &mut w);
        assert!(back < far, "{back}");
        // What is pressed then ends it, and is for nothing else.
        let end = PointerKind::Down(Button::Primary);
        press(&mut s, &mut w, &[(end, 300, 100)]);
        assert_ne!(w.cursor, Some(CursorShape::Move));
        s.poll(&mut w);
        let at = s.scroll();
        assert_eq!(wait(&mut s, &mut w), at);
        // Held down it goes until it is let go.
        s.set_scroll(0);
        press(
            &mut s,
            &mut w,
            &[(down, 300, 200), (PointerKind::Move, 300, 450)],
        );
        assert!(wait(&mut s, &mut w) > 100);
        press(&mut s, &mut w, &[(up, 300, 450)]);
        s.poll(&mut w);
        let at = s.scroll();
        assert_eq!(wait(&mut s, &mut w), at);
    }

    #[test]
    fn clicking_a_link_navigates_and_updates_title_and_address() {
        let b = tmp("b.html", "<!doctype html><title>Page B</title><p>b</p>");
        let a = tmp(
            "a.html",
            "<!doctype html><title>Page A</title><body style='margin:0'>\
             <p style='margin:0'><a href='b.html'>go to b go to b go to b</a></p>",
        );
        let mut s = shell(&[Location::File(a.clone())]);
        assert_eq!(s.tab_titles(), vec!["Page A".to_string()]);
        assert!(s.address_text().ends_with("a.html"));
        let mut w = Mock::default();
        let v = s.view();
        // A move over the link shows the pointer cursor.
        s.handle(
            &mut w,
            Event::Pointer(PointerEvent::new(v.x + 10, v.y + 8, PointerKind::Move)),
        );
        assert_eq!(w.cursor, Some(CursorShape::Pointer));
        click(&mut s, &mut w, v.x + 10, v.y + 8);
        s.frame();
        assert_eq!(s.active_location(), Some(&Location::File(b.clone())));
        assert_eq!(s.tab_titles(), vec!["Page B".to_string()]);
        assert!(s.address_text().ends_with("b.html"));
        // Back returns, with history.
        s.apply(AppRequest::Back);
        s.frame();
        assert_eq!(s.tab_titles(), vec!["Page A".to_string()]);
        // A click on empty space does nothing.
        click(&mut s, &mut w, v.x + 600, v.y + 400);
        assert_eq!(s.active_location(), Some(&Location::File(a)));
    }

    #[test]
    fn resize_relayouts_and_reclamps() {
        let pages = Local::default();
        let mut s = over(&[Location::About("long".into())], &pages);
        let mut w = Mock::default();
        s.handle(&mut w, Event::Key(KeyEvent::new(Key::End)));
        let before = s.scroll();
        s.handle(&mut w, Event::Resize(Size::new(500, 900)));
        let cv = s.frame().unwrap();
        assert_eq!((cv.width, cv.height), (500, 900));
        assert!(s.scroll() <= bottom(&s, &pages));
        assert_ne!(before, s.scroll());
    }

    #[test]
    fn a_frame_has_page_pixels_under_the_chrome() {
        let mut s = shell(&[Location::About("welcome".into())]);
        let cv = s.frame().unwrap();
        let v = s.view();
        // Somewhere in the page area there is ink that is not the chrome's.
        let mut inks = std::collections::HashSet::new();
        for y in (v.y..v.y + v.h).step_by(7) {
            for x in (v.x..v.x + v.w).step_by(7) {
                inks.insert(cv.pixel(x as u32, y as u32));
            }
        }
        assert!(inks.len() > 3);
    }

    #[test]
    fn unsupported_schemes_are_refused_with_a_page() {
        let pages = Local::default();
        let mut s = over(&[Location::new_tab()], &pages);
        s.apply(AppRequest::Navigate("ftp://example.com/".into()));
        s.frame();
        assert_eq!(s.active_location(), Some(&Location::new_tab()));
        assert!(source(&s, &pages).contains("web (http, https)"));
    }

    #[test]
    fn a_failed_web_load_is_the_error_page() {
        // A closed loopback port: refused at once, no external network.
        let pages = Local::default();
        let mut s = over(&[Location::new_tab()], &pages);
        s.apply(AppRequest::Navigate("http://127.0.0.1:9/".into()));
        settle(&mut s, &mut Mock::default());
        let src = source(&s, &pages);
        assert!(src.contains("could not be opened"), "{src}");
        assert!(src.contains("http://127.0.0.1:9/"));
        assert!(!src.contains("<script"));
    }

    #[test]
    fn a_tab_that_was_closed_comes_back_as_it_was() {
        let p = tmp("closed.html", PARTS);
        let at = Location::File(p.clone());
        let mut s = shell(&[Location::new_tab(), at, Location::About("flex".into())]);
        let mut w = Mock::default();
        let id = s.tabs[1].id;
        s.apply(AppRequest::ActivateTab(id));
        settle(&mut s, &mut w);
        let v = s.view();
        click(&mut s, &mut w, v.x + 10, v.y + 8);
        s.frame();
        let (address, there) = (s.address_text(), s.scroll());
        assert!(there > 1800, "{there}");
        s.apply(AppRequest::CloseTab(id));
        // One with nothing in it is not worth keeping.
        s.apply(AppRequest::NewTab);
        s.apply(AppRequest::CloseTab(s.tabs[s.active].id));
        assert_eq!(s.tabs.len(), 2);

        use px_ui::input::Modifiers;
        let keys = Modifiers {
            shift: true,
            ..Modifiers::only(PlatformConfig::desktop().primary)
        };
        let again = |s: &mut Shell, w: &mut Mock| {
            s.handle(w, Event::Key(KeyEvent::with(Key::Char('t'), keys)));
            settle(s, w);
        };
        again(&mut s, &mut w);
        assert_eq!((s.tabs.len(), s.active), (3, 1));
        assert_eq!((s.address_text(), s.scroll()), (address, there));
        s.apply(AppRequest::Back);
        settle(&mut s, &mut w);
        assert_eq!(s.scroll(), 0, "the page before is there as well");
        again(&mut s, &mut w);
        assert_eq!(s.tabs.len(), 3, "there is no other");

        // What is forgotten in the history does not come back this way.
        s.apply(AppRequest::CloseTab(s.tabs[1].id));
        s.apply(AppRequest::ForgetHistory(Past::All));
        again(&mut s, &mut w);
        assert_eq!(s.tabs.len(), 2);
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn the_menu_of_a_tab_does_what_it_says() {
        use px_ui::shortcuts::TabAct::{CloseAfter, CloseOthers, Duplicate, Reload};
        let p = tmp("tab-menu.html", PARTS);
        let at = Location::File(p.clone());
        let flex = Location::About("flex".into());
        let mut s = shell(&[flex, at, Location::new_tab(), Location::new_tab()]);
        let mut w = Mock::default();
        let ids = |s: &Shell| s.tabs.iter().map(|t| t.id).collect::<Vec<_>>();
        let do_it = |s: &mut Shell, w: &mut Mock, tab, act| {
            s.apply(AppRequest::Tab { tab, act });
            settle(s, w);
        };
        let first = ids(&s);
        s.apply(AppRequest::ActivateTab(first[1]));
        settle(&mut s, &mut w);
        let v = s.view();
        click(&mut s, &mut w, v.x + 10, v.y + 8);
        let place = (s.address_text(), s.scroll());
        do_it(&mut s, &mut w, first[1], Duplicate);
        assert_eq!((s.tabs.len(), s.active), (5, 2));
        assert_eq!((s.address_text(), s.scroll()), place);
        assert_ne!(s.tabs[1].history[0].doc, s.tabs[2].history[0].doc);
        s.apply(AppRequest::Back);
        settle(&mut s, &mut w);
        assert_eq!((s.scroll(), s.tabs[1].pos), (0, 1), "each goes its own way");
        // One that is not in front, and stays there.
        let was = s.tabs[1].doc;
        do_it(&mut s, &mut w, first[1], Reload);
        assert_eq!(s.active, 2);
        assert_ne!(s.tabs[1].doc, was);
        do_it(&mut s, &mut w, first[1], CloseAfter);
        assert_eq!((ids(&s), s.active), (first[..2].to_vec(), 1));
        do_it(&mut s, &mut w, first[0], CloseOthers);
        assert_eq!((ids(&s), s.active), (first[..1].to_vec(), 0));
        do_it(&mut s, &mut w, first[0], CloseAfter);
        assert_eq!(s.tabs.len(), 1);
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn tabs_open_close_and_switch() {
        let mut s = shell(&[Location::new_tab(), Location::About("flex".into())]);
        assert_eq!(s.tab_titles().len(), 2);
        s.apply(AppRequest::NewTab);
        assert_eq!(s.tab_titles().len(), 3);
        let id = s.tabs.first().unwrap().id;
        s.apply(AppRequest::ActivateTab(id));
        assert_eq!(s.active, 0);
        s.apply(AppRequest::CloseTab(id));
        assert_eq!(s.tab_titles().len(), 2);
    }

    const PARTS: &str = "<!doctype html><title>Parts</title><body style='margin:0'>\
         <p style='margin:0'><a href='#two'>go to two go to two</a></p>\
         <div style='height:900px'></div><a id=empty></a>\
         <h2 id=one style='margin:0'>one</h2><div style='height:900px'></div>\
         <p style='margin:0'><a name=two>two</a></p>\
         <p hidden id=gone>x</p><p id='caf\u{e9}'>c</p>\
         <div style='height:3000px'></div>";

    #[test]
    fn a_fragment_link_scrolls_and_loads_nothing() {
        let p = tmp("parts.html", PARTS);
        let mut s = shell(&[Location::File(p.clone())]);
        let mut w = Mock::default();
        let v = s.view();
        s.set_scroll(3);
        click(&mut s, &mut w, v.x + 10, v.y + 8);
        // Gone from disk: a reload would show the error page.
        std::fs::remove_file(&p).unwrap();
        s.frame();
        let two = s.scroll();
        assert!(two > 1800, "{two}");
        assert!(s.address_text().ends_with("parts.html#two"));
        assert_eq!(s.tab_titles(), vec!["Parts".to_string()]);
        // Back restores where the page was, and forward the anchor.
        s.apply(AppRequest::Back);
        s.frame();
        assert_eq!(s.scroll(), 3);
        assert!(s.address_text().ends_with("parts.html"));
        s.apply(AppRequest::Forward);
        s.frame();
        assert_eq!((s.scroll(), s.tab_titles()), (two, vec!["Parts".into()]));
        // The same address again scrolls back to it and adds no entry.
        s.set_scroll(0);
        let at = s.tabs.first().unwrap().at().unwrap().clone();
        s.navigate(s.active, Trip::typed(at));
        s.frame();
        assert_eq!(s.scroll(), two);
        assert_eq!(s.tabs.first().unwrap().history.len(), 2);
        // A new width lays the page out again and does not jump back.
        s.set_scroll(100);
        s.handle(&mut w, Event::Resize(Size::new(700, 600)));
        s.frame();
        assert_eq!(s.scroll(), 100);
    }

    #[test]
    fn opening_an_address_with_a_fragment_starts_there() {
        let p = tmp("parts2.html", PARTS);
        let mut s = shell(&[Location::new_tab()]);
        s.navigate(
            s.active,
            Trip::typed(Target {
                loc: Location::File(p),
                fragment: Some("one".into()),
            }),
        );
        s.frame();
        assert!(s.scroll() > 900);
        // Reloading keeps the reader's place.
        s.set_scroll(50);
        s.apply(AppRequest::Reload);
        s.frame();
        assert_eq!(s.scroll(), 50);
    }

    /// 900 by 600 with a page area of `view()`: a bar that stays, a box that scrolls
    /// and a long page.
    const APP: &str = "<!doctype html><title>App</title><style>\
        body { margin: 0 } #bar { position: fixed; top: 0; left: 0; width: 100%; \
        height: 40px; background: #00f } #box { overflow: auto; width: 200px; \
        height: 100px; margin-top: 60px } a { display: block; height: 20px }\
        #tall { height: 3000px }</style><div id=bar></div>\
        <div id=box><a href=one>one</a><div style='height:300px'></div>\
        <a id=deep href=two>two</a><div style='height:300px'></div></div>\
        <a href=three style='margin-top:20px'>three</a><div id=tall></div>";

    fn app() -> (Shell, Mock, Rect) {
        let s = shell(&[Location::File(tmp("app.html", APP))]);
        let v = s.view();
        (s, Mock::default(), v)
    }

    fn wheel(s: &mut Shell, w: &mut Mock, (x, y): (i32, i32), dy: i32) {
        let v = s.view();
        s.handle(w, Event::Wheel(WheelEvent::new(v.x + x, v.y + y, 0, dy)));
    }

    /// How far the only box that has been scrolled is.
    fn boxed(s: &Shell) -> i32 {
        let boxes = s.scrolled().boxes;
        boxes.as_slice().first().map_or(0, |p| p.2)
    }

    #[test]
    fn the_wheel_scrolls_what_is_under_it_and_then_the_page() {
        let (mut s, mut w, _) = app();
        wheel(&mut s, &mut w, (50, 100), 100);
        assert_eq!((boxed(&s), s.scroll()), (100, 0));
        // The box holds 640 px in 100: at its end the page takes over.
        wheel(&mut s, &mut w, (50, 100), 5000);
        assert_eq!((boxed(&s), s.scroll()), (540, 0));
        wheel(&mut s, &mut w, (50, 100), 30);
        assert_eq!((boxed(&s), s.scroll()), (540, 30));
        // Beside the box, and on the bar that does not move, it is the page.
        wheel(&mut s, &mut w, (500, 300), 30);
        wheel(&mut s, &mut w, (50, 10), 30);
        assert_eq!((boxed(&s), s.scroll()), (540, 90));
    }

    /// A wheel that goes by notches brings the page there in a moment, and the next notch goes
    /// on from where this one leads. A key takes over at once.
    #[test]
    fn a_notch_of_the_wheel_is_seen_on_its_way() {
        let (mut s, mut w, v) = app();
        let longest = std::cell::Cell::new(Duration::ZERO);
        let notch = |s: &mut Shell, w: &mut Mock| {
            let mut e = WheelEvent::new(v.x + 500, v.y + 300, 0, 100);
            e.notch = true;
            let began = Instant::now();
            s.handle(w, Event::Wheel(e));
            longest.set(longest.get().max(began.elapsed()));
        };
        let mut seen = vec![s.scroll()];
        let until = |s: &mut Shell, w: &mut Mock, seen: &mut Vec<i32>, end: i32| {
            let began = Instant::now();
            let mut looked = began;
            while s.scroll() < end {
                assert!(began.elapsed() < Duration::from_secs(9), "{seen:?}");
                s.poll(w);
                if seen.last() != Some(&s.scroll()) {
                    seen.push(s.scroll());
                }
                std::thread::sleep(Duration::from_millis(1));
                longest.set(longest.get().max(looked.elapsed()));
                looked = Instant::now();
            }
        };
        notch(&mut s, &mut w);
        until(&mut s, &mut w, &mut seen, 1);
        notch(&mut s, &mut w);
        until(&mut s, &mut w, &mut seen, 200);
        assert_eq!(s.scroll(), 200);
        assert!(seen.is_sorted(), "{seen:?}");
        // Where a look takes longer than the way does, only its end is seen.
        assert!(seen.len() > 2 || longest.get().as_millis() > 30, "{seen:?}");
        notch(&mut s, &mut w);
        s.handle(&mut w, Event::Key(KeyEvent::new(Key::Home)));
        std::thread::sleep(Duration::from_millis(200));
        s.poll(&mut w);
        assert_eq!(s.scroll(), 0);
        // One that somebody presses is seen on its way too, and the next goes on from there.
        let stroke = px_ui::input::Stroke {
            place: 108,
            ..Default::default()
        };
        let (mut seen, step) = (vec![0], Event::Key(KeyEvent::new(Key::Down).by(stroke)));
        longest.set(Duration::ZERO);
        s.handle(&mut w, step.clone());
        s.handle(&mut w, step);
        until(&mut s, &mut w, &mut seen, 2 * KEY_STEP);
        assert_eq!(s.scroll(), 2 * KEY_STEP);
        assert!(seen.is_sorted(), "{seen:?}");
        assert!(seen.len() > 2 || longest.get().as_millis() > 30, "{seen:?}");
    }

    #[test]
    fn a_box_can_keep_the_wheel_to_itself() {
        let src = APP.replace(
            "overflow: auto",
            "overflow: auto; overscroll-behavior: contain",
        );
        let mut s = shell(&[Location::File(tmp("keeps.html", &src))]);
        let mut w = Mock::default();
        wheel(&mut s, &mut w, (50, 100), 5000);
        wheel(&mut s, &mut w, (50, 100), 30);
        assert_eq!((boxed(&s), s.scroll()), (540, 0));
        wheel(&mut s, &mut w, (500, 300), 30);
        assert_eq!(s.scroll(), 30, "beside it, it is the page's");
    }

    #[test]
    fn a_link_is_where_the_reader_sees_it() {
        let pages = Local::default();
        let start = [Location::File(tmp("app.html", APP))];
        let (mut s, mut w) = (over(&start, &pages), Mock::default());
        let at = |s: &Shell, x: i32, y: i32| pages.look(s.page().unwrap(), |v| v.link_at((x, y)));
        assert_eq!(at(&s, 5, 65).as_deref(), Some("one"));
        assert_eq!(at(&s, 5, 185).as_deref(), Some("three"));
        wheel(&mut s, &mut w, (50, 100), 320);
        assert_eq!(at(&s, 5, 65).as_deref(), Some("two"));
        // Scrolled under the bar, a link is the bar's to cover.
        wheel(&mut s, &mut w, (500, 300), 160);
        assert_eq!(at(&s, 5, 25), None);
        assert_eq!(at(&s, 5, 45), None, "what the box cuts off is not there");
    }

    #[test]
    fn the_keyboard_scrolls_what_was_clicked() {
        let (mut s, mut w, v) = app();
        s.handle(&mut w, Event::Key(KeyEvent::new(Key::Down)));
        assert_eq!((boxed(&s), s.scroll()), (0, KEY_STEP));
        s.handle(&mut w, Event::Key(KeyEvent::new(Key::Home)));
        click(&mut s, &mut w, v.x + 150, v.y + 120);
        s.handle(&mut w, Event::Key(KeyEvent::new(Key::Down)));
        assert_eq!((boxed(&s), s.scroll()), (KEY_STEP, 0));
        s.handle(&mut w, Event::Key(KeyEvent::new(Key::End)));
        assert_eq!((boxed(&s), s.scroll()), (540, 0));
        click(&mut s, &mut w, v.x + 500, v.y + 300);
        s.handle(&mut w, Event::Key(KeyEvent::new(Key::Down)));
        assert_eq!((boxed(&s), s.scroll()), (540, KEY_STEP));
    }

    #[test]
    fn a_page_that_is_all_one_box_scrolls_by_keyboard() {
        let src = "<!doctype html><style>body { margin: 0 } main { display: block; \
            overflow-y: auto; height: 100vh }</style><main><div style='height:4000px'>\
            </div></main>";
        let mut s = shell(&[Location::File(tmp("one-box.html", src))]);
        let mut w = Mock::default();
        s.handle(&mut w, Event::Key(KeyEvent::new(Key::End)));
        assert_eq!((boxed(&s), s.scroll()), (4000 - s.view().h, 0));
    }

    #[test]
    fn a_scrollbar_can_be_dragged() {
        let pages = Local::default();
        let mut s = over(&[Location::File(tmp("app.html", APP))], &pages);
        let (v, mut w) = (s.view(), Mock::default());
        let mut to = |s: &mut Shell, x: i32, y: i32, kind| {
            s.handle(&mut w, Event::Pointer(PointerEvent::new(x, y, kind)));
        };
        let (x, down) = (v.x + v.w - 9, PointerKind::Down(Button::Primary));
        to(&mut s, x, v.y + 5, down);
        // Off the bar, over the chrome, past the end: it keeps hold.
        to(&mut s, x - 300, v.y + v.h, PointerKind::Move);
        assert_eq!(s.scroll(), bottom(&s, &pages));
        to(&mut s, x, 2, PointerKind::Move);
        assert_eq!(s.scroll(), 0);
        to(&mut s, x, 2, PointerKind::Up(Button::Primary));
        to(&mut s, x, v.y + 200, PointerKind::Move);
        assert_eq!(s.scroll(), 0, "let go");
        // The box has one of its own.
        to(&mut s, v.x + 189, v.y + 65, down);
        to(&mut s, v.x + 195, v.y + 85, PointerKind::Move);
        assert!(boxed(&s) > 100, "{}", boxed(&s));
        assert_eq!(s.scroll(), 0);
    }

    #[test]
    fn pressing_beside_a_thumb_goes_a_page_that_way() {
        let pages = Local::default();
        let mut s = over(&[Location::File(tmp("app-beside.html", APP))], &pages);
        let (v, mut w) = (s.view(), Mock::default());
        let mut press = |s: &mut Shell, x: i32, y: i32| {
            for kind in [PointerKind::Down, PointerKind::Up] {
                let e = PointerEvent::new(x, y, kind(Button::Primary));
                s.handle(&mut w, Event::Pointer(e));
            }
            s.scroll()
        };
        let x = v.x + v.w - 8;
        let on = press(&mut s, x, v.y + v.h - 20);
        assert!(on > v.h / 2 && on < v.h, "{on} of {}", v.h);
        let further = press(&mut s, x, v.y + v.h - 20);
        assert!(further > on);
        assert_eq!(press(&mut s, x, v.y + 8), further - on);
        // Not further from it than it is wide.
        assert_eq!(press(&mut s, v.x + v.w - 20, v.y + v.h - 20), further - on);
    }

    #[test]
    fn a_fragment_scrolls_every_box_on_the_way_to_it() {
        let mut to = Target::from(Location::File(tmp("app-deep.html", APP)));
        to.fragment = Some("deep".into());
        let mut s = shell(&[Location::new_tab()]);
        s.navigate(s.active, Trip::typed(to));
        s.frame();
        // In the box, 320 down; and the box starts 60 down the page.
        assert_eq!((boxed(&s), s.scroll()), (320, 60));
        // Going away and back finds everything where it was.
        s.navigate(s.active, Trip::typed(Location::new_tab().into()));
        s.frame();
        assert_eq!((boxed(&s), s.scroll()), (0, 0));
        s.apply(AppRequest::Back);
        s.frame();
        assert_eq!((boxed(&s), s.scroll()), (320, 60));
    }

    #[test]
    fn a_fixed_bar_stays_at_the_bottom_when_the_window_changes_height() {
        let src = "<!doctype html><style>body { margin: 0 } #b { position: fixed; \
            bottom: 0; left: 0; right: 0; height: 20px; background: #f00 }</style>\
            <div id=b></div><div style='height:3000px'></div>";
        let mut s = shell(&[Location::File(tmp("foot.html", src))]);
        let mut w = Mock::default();
        for h in [600, 450] {
            s.handle(&mut w, Event::Resize(Size::new(900, h)));
            s.set_scroll(200);
            let (v, cv) = (s.view(), s.frame().unwrap());
            let row = |y: i32| cv.pixel((v.x + 300) as u32, (v.y + v.h - y) as u32);
            assert_eq!(row(5), Some([255, 0, 0, 255]), "{h}");
            assert_ne!(row(25), Some([255, 0, 0, 255]), "{h}");
        }
    }

    #[test]
    fn a_page_wider_than_the_window_scrolls_sideways_unless_it_says_not_to() {
        let page = |css: &str| {
            format!(
                "<!doctype html><style>body {{ margin: 0; {css} }}</style>\
                 <div style='width:2000px;height:10px'></div>"
            )
        };
        for (css, moved) in [("", 2000 - 900), ("overflow-x: hidden", 0)] {
            let mut s = shell(&[Location::File(tmp(
                &format!("wide{moved}.html"),
                &page(css),
            ))]);
            let mut w = Mock::default();
            let v = s.view();
            let mut ev = WheelEvent::new(v.x + 100, v.y + 100, 0, 5000);
            ev.mods.shift = true;
            s.handle(&mut w, Event::Wheel(ev));
            assert_eq!(s.scrolled().document.0, moved, "{css}");
        }
    }
}
