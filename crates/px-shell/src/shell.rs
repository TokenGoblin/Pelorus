//! The browser state behind the window: tabs with history, the page in each, scroll,
//! link clicks, and the compositing of the page under the chrome.
//!
//! Window-independent on purpose: events go in through [`Shell::handle`] with any
//! `PlatformWindow`, frames come out of [`Shell::frame`], so the tests drive it with
//! a mock window and no display.
//!
//! # A web page arrives later
//!
//! Local and built-in pages load on the spot. A web page is fetched by
//! [`crate::loads`] while the tab goes on showing what it had, and [`Shell::poll`],
//! which the event loop calls while anything is loading, puts it in place: only then
//! does the history change, so stopping leaves everything as it was. A tab waits for
//! one load at a time and a new one replaces it.

use px_paint::raster::Canvas;
use px_ui::geom::{Point, Rect, Size};
use px_ui::input::{AppRequest, Button, CursorShape, Event, Key, PointerKind, ZoomStep};
use px_ui::paint;
use px_ui::places::PlacesTab;
use px_ui::platform::{PlatformWindow, pump};
use px_ui::settings::{Setting, SettingRow};
use px_ui::tabs::{Tab, TabId};
use px_ui::theme::Theme;
use px_ui::{Chrome, PlatformConfig};

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use px_dom::form::{Send, Submission};
use px_layout::scroll::{Positions, SpaceId};
use px_net::browse::{Ask, Post, Source};
use px_net::transport::Cancel;
use px_paint::scene::Bar;

use crate::fonts::{ChromeFont, LayoutFonts};
use crate::forms::{At, Did, Filling};
use crate::loads::{Loads, Step};
use crate::marks::{Finding, Selection};
use crate::nav::{self, Loaded, Location, Target};
use crate::page::{self, Laid, Resources, Use, px_of};
use crate::places::Library;
use crate::saving::Saves;
use crate::web::Net;

/// Pixels per wheel detent, and per arrow-key press.
const KEY_STEP: i32 = 40;

/// How often the loop looks for finished loads while there are any to wait for.
const POLL: Duration = Duration::from_millis(15);

/// How often it looks how a file that is being saved is getting on.
const PROGRESS: Duration = Duration::from_millis(150);

/// How long a window that closes waits for what it was saving to be tidied away.
const TIDY: Duration = Duration::from_secs(2);

struct Entry {
    at: Target,
    scroll: Positions,
    /// The document this entry shows. Entries that differ only in their fragment
    /// share one, so moving between them scrolls and loads nothing.
    doc: u64,
    /// The form this page is the answer to.
    post: Option<Arc<Post>>,
    /// The reader has been told that loading it again sends the form again.
    warned: bool,
    /// It has been shown, so showing it again is no new visit.
    seen: bool,
}

struct Doc {
    /// Which entries show this document; 0 for a page that belongs to none (a
    /// blank tab, or the reason an address was refused).
    id: u64,
    /// The fragment to scroll to once the page is laid out.
    seek: Option<String>,
    source: String,
    res: Resources,
    laid: Option<Laid>,
    title: String,
    /// What the keyboard scrolls: what the reader last clicked in.
    keys: Option<SpaceId>,
    /// The controls as the reader left them, once the page has been laid out.
    filling: Option<Filling>,
    selection: Selection,
    /// For a web page: what its links and forms go out with.
    from: Option<Arc<Source>>,
    /// It can be put aside and shown again as it is: all of it is here, and its site
    /// did not ask for it to be forgotten.
    keeps: bool,
    /// An address to note as visited once the page has said what it is called.
    visit: Option<String>,
}

impl Doc {
    /// Open whatever sections hide the fragment that is waiting to be scrolled to.
    /// Whether any was closed: then the page is to be laid out again.
    fn reveal(&mut self) -> bool {
        let (Some(name), Some(filling)) = (&self.seek, &mut self.filling) else {
            return false;
        };
        filling.reveal(name) || page::percent_decode(name).is_some_and(|n| filling.reveal(&n))
    }
}

/// A scrollbar's thumb being dragged.
struct Drag {
    bar: Bar,
    /// Where the pointer was pressed, and the scroll position then.
    from: (Point, (i32, i32)),
}

struct TabState {
    id: TabId,
    history: Vec<Entry>,
    pos: usize,
    doc: Doc,
    /// Pages of the history that were left as they were, the last one last.
    kept: Vec<Doc>,
    loading: Option<Loading>,
}

/// How many pages of a tab are put aside as they are.
const KEPT: usize = 5;

/// Somewhere to go, and what with.
struct Trip {
    at: Target,
    /// The reader asked for it by address, and not through a page.
    typed: bool,
    /// It is a form being sent.
    form: bool,
    post: Option<Arc<Post>>,
}

impl Trip {
    fn new(at: Target, typed: bool) -> Trip {
        Trip {
            at,
            typed,
            form: false,
            post: None,
        }
    }
}

/// A web page on its way into a tab.
struct Loading {
    /// Its number in [`Loads`].
    id: u64,
    cancel: Cancel,
    goal: Goal,
}

/// What to do with the page when it arrives.
enum Goal {
    /// Show it as a new history entry after the current one, or in its place.
    /// `typed` when the reader asked for it by address and not through a link.
    Go {
        entry: Entry,
        replace: bool,
        typed: bool,
    },
    /// Show it as the history entry it already has.
    Return { to: usize },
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
    fn scroll(&self) -> Positions {
        self.history
            .get(self.pos)
            .map_or_else(Positions::default, |e| e.scroll.clone())
    }

    /// The address to show: where the tab is, or where the reader has just told it
    /// to go. A link's address is not shown until its page is: the page that is
    /// still there would be standing under a name it chose.
    fn shown_address(&self) -> Option<&Target> {
        match &self.loading {
            Some(Loading {
                goal: Goal::Go {
                    entry, typed: true, ..
                },
                ..
            }) => Some(&entry.at),
            _ => self.at(),
        }
    }

    /// Stop waiting for whatever the tab is waiting for.
    fn give_up(&mut self) {
        if let Some(l) = self.loading.take() {
            l.cancel.cancel();
        }
    }

    /// Show `doc`, putting aside what was there if the history can come back to it.
    fn show_doc(&mut self, doc: Doc) {
        let old = std::mem::replace(&mut self.doc, doc);
        let wanted = self.history.iter().any(|e| e.doc == old.id);
        if old.id != self.doc.id && old.keeps && wanted {
            self.kept.push(old);
        }
        let (now, history) = (self.doc.id, &self.history);
        self.kept
            .retain(|d| d.id != now && history.iter().any(|e| e.doc == d.id));
        let over = self.kept.len().saturating_sub(KEPT);
        self.kept.drain(..over);
    }

    /// Make `entry` the current history entry, in place of the one that is or after
    /// it, dropping what was ahead.
    fn put(&mut self, entry: Entry, replace: bool) {
        self.history.truncate(self.pos + usize::from(!replace));
        self.history.push(entry);
        self.pos = self.history.len() - 1;
    }

    /// Show `page` as the current history entry's. A web page that ended elsewhere
    /// (a redirect) makes every entry for this document say where it ended, so the
    /// address shown is the one that answered.
    fn set_page(&mut self, page: Loaded) {
        let id = self.history.get(self.pos).map_or(0, |e| e.doc);
        if let Some(u) = page.final_url {
            let end = Target::web(&u).loc;
            for e in self.history.iter_mut().filter(|e| e.doc == id) {
                e.at.loc = end.clone();
                e.post = e.post.take().filter(|_| page.posted);
            }
        }
        self.show_doc(Doc {
            id,
            source: page.source,
            res: page.res,
            from: page.from,
            keeps: !page.failed && !page.no_store,
            ..blank_doc()
        });
    }

    /// Take in a step of the load this tab is waiting for.
    fn arrive(&mut self, step: Step) {
        let Some(mut loading) = self.loading.take() else {
            return;
        };
        // Until the rest of it has come it cannot be put aside.
        let whole = |t: &mut TabState, more: bool, keeps: bool| t.doc.keeps = keeps && !more;
        let (page, more) = match step {
            Step::Page(p) => (p, true),
            Step::Done(p) => (p, false),
            // No page: what is there stays.
            Step::Saving(_) | Step::Saved(_) | Step::Nothing => {
                // A tab opened for this has nothing there.
                if self.doc.source.is_empty() {
                    self.doc.source = nav::note_page("There is no page at this address.");
                }
                return;
            }
        };
        let keeps = !page.failed && !page.no_store;
        let failed = page.failed;
        match std::mem::replace(&mut loading.goal, Goal::Finish) {
            Goal::Go { entry, replace, .. } => {
                let seek = entry.at.fragment.clone();
                self.put(entry, replace);
                self.set_page(page);
                self.doc.seek = seek;
            }
            Goal::Return { to } => {
                let seek = self.doc.seek.take();
                self.pos = to.min(self.history.len().saturating_sub(1));
                self.set_page(page);
                self.doc.seek = seek;
            }
            // The same page with more in it: laid out again, where the reader is.
            Goal::Finish if !page.failed => {
                self.doc.res = page.res;
                self.doc.laid = None;
            }
            Goal::Finish => {}
        }
        whole(self, more, keeps);
        if !failed
            && let Some(e) = self.history.get_mut(self.pos)
            && !std::mem::replace(&mut e.seen, true)
            && let Location::Web(url) = &e.at.loc
        {
            self.doc.visit = Some(url.clone());
        }
        if more {
            self.loading = Some(loading);
        }
    }

    /// Scroll to the fragment waiting for this page's layout, if there is one. A
    /// fragment that names nothing leaves the page where it is.
    fn seek(&mut self, view: (i32, i32)) {
        let Some(laid) = &self.doc.laid else { return };
        let Some(fragment) = self.doc.seek.take() else {
            return;
        };
        if let Some(e) = self.history.get_mut(self.pos) {
            laid.seek(&fragment, &mut e.scroll, view);
        }
    }
}

fn blank_doc() -> Doc {
    Doc {
        id: 0,
        seek: None,
        source: String::new(),
        res: Resources::default(),
        laid: None,
        title: String::new(),
        keys: None,
        filling: None,
        selection: Selection::default(),
        from: None,
        keeps: false,
        visit: None,
    }
}

mod reading;

pub struct Shell {
    chrome: Chrome,
    font: ChromeFont,
    theme: Theme,
    tabs: Vec<TabState>,
    active: usize,
    next_id: u64,
    next_doc: u64,
    /// The link under the pointer, as a document-space href.
    hover: Option<String>,
    shape: CursorShape,
    /// Letters typed go into a field of the page.
    typing: bool,
    /// Something to tell the reader about the page, until they do anything.
    words: Option<String>,
    /// The href a primary press started on; a release on the same one follows it.
    pressed: Option<String>,
    drag: Option<Drag>,
    selecting: Option<reading::Selecting>,
    last_press: Option<reading::Press>,
    finding: Option<Finding>,
    /// How large the pages of a site are shown, where that is not their own size.
    zooms: HashMap<String, u32>,
    /// The network handle (parsed lists, built on the first web load).
    net: Arc<Net>,
    loads: Loads,
    saves: Saves,
    library: Library,
}

impl Shell {
    pub fn new(size: Size, config: PlatformConfig, theme: Theme, start: &[Target]) -> Shell {
        Shell::with_net(size, config, theme, start, Net::default())
    }

    /// As [`Shell::new`], over a network handle that is already set up.
    pub fn with_net(
        size: Size,
        config: PlatformConfig,
        theme: Theme,
        start: &[Target],
        net: Net,
    ) -> Shell {
        let net = Arc::new(net);
        let mut s = Shell {
            chrome: Chrome::new(config, size),
            font: ChromeFont::new(),
            theme,
            tabs: Vec::new(),
            active: 0,
            next_id: 1,
            next_doc: 1,
            hover: None,
            shape: CursorShape::Default,
            typing: false,
            words: None,
            pressed: None,
            drag: None,
            selecting: None,
            last_press: None,
            finding: None,
            zooms: HashMap::new(),
            loads: Loads::new(Arc::clone(&net)),
            saves: Saves::default(),
            library: Library::default(),
            net,
        };
        for at in start {
            s.open_tab(at.clone());
        }
        if s.tabs.is_empty() {
            s.open_tab(Location::welcome().into());
        }
        s.active = 0;
        s.sync();
        s
    }

    /// The window is about to go: keep what is to be kept.
    pub fn close(&mut self) {
        for t in &mut self.tabs {
            t.give_up();
        }
        // Half a file is deleted by the thread it is arriving on.
        self.saves.stop();
        let since = Instant::now();
        while self.saves.is_running() && since.elapsed() < TIDY {
            self.look_at_loads();
            std::thread::sleep(POLL);
        }
        self.library.write(&self.net);
        self.net.finish();
    }

    // -- inspection (tests and the binary's flags) --------------------------------

    /// The window around the page.
    pub fn chrome(&self) -> &Chrome {
        &self.chrome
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

    /// Whether the active tab is waiting for something from the network.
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
        self.tabs
            .get(self.active)
            .map_or(0, |t| t.doc.res.images.len())
    }

    pub fn active_location(&self) -> Option<&Location> {
        self.tabs.get(self.active).and_then(TabState::loc)
    }

    /// How far down the active page is scrolled.
    pub fn scroll(&self) -> i32 {
        self.positions().document.1
    }

    /// How far everything in the active page is scrolled.
    pub fn positions(&self) -> Positions {
        self.tabs
            .get(self.active)
            .map_or_else(Positions::default, TabState::scroll)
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

    /// What the reader has filled in of the active page, once it has been drawn.
    pub fn filling(&self) -> Option<&Filling> {
        self.tabs.get(self.active)?.doc.filling.as_ref()
    }

    /// What the reader is being told about the page.
    pub fn words(&self) -> Option<&str> {
        self.words.as_deref()
    }

    pub fn set_scroll(&mut self, y: i32) {
        self.scroll_to(y);
    }

    // -- state --------------------------------------------------------------------

    fn title_of(&self, t: &TabState) -> String {
        if t.doc.title.is_empty() {
            t.loc().map(Location::fallback_title).unwrap_or_default()
        } else {
            t.doc.title.clone()
        }
    }

    fn sync(&mut self) {
        let tabs: Vec<Tab> = self
            .tabs
            .iter()
            .map(|t| Tab::new(t.id, &self.title_of(t), t.loading.is_some()))
            .collect();
        let active = self.tabs.get(self.active).map(|t| t.id);
        self.chrome.set_tabs(tabs, active);
        if let Some(t) = self.tabs.get(self.active) {
            self.chrome.set_url(
                t.shown_address()
                    .cloned()
                    .unwrap_or_else(|| Location::welcome().into())
                    .display(),
            );
            self.chrome
                .set_nav_state(t.pos > 0, t.pos + 1 < t.history.len(), t.loading.is_some());
        }
    }

    fn new_entry(&mut self, at: Target) -> Entry {
        let doc = self.next_doc;
        self.next_doc += 1;
        Entry {
            at,
            scroll: Positions::default(),
            doc,
            post: None,
            warned: false,
            seen: false,
        }
    }

    pub fn open_tab(&mut self, at: Target) {
        let id = TabId(self.next_id);
        self.next_id += 1;
        let entry = self.new_entry(at);
        self.tabs.push(TabState {
            id,
            history: vec![entry],
            pos: 0,
            doc: blank_doc(),
            kept: Vec::new(),
            loading: None,
        });
        self.active = self.tabs.len() - 1;
        self.show(self.active, 0);
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.doc.seek = t.at().and_then(|at| at.fragment.clone());
        }
    }

    /// Go to `at` in the active tab (HTML "navigate"): within the page already
    /// shown when only the fragment differs, by loading it otherwise. Going to
    /// the very address shown replaces its history entry and does not add one.
    fn navigate(&mut self, trip: Trip) {
        let typed = trip.typed;
        let mut entry = self.new_entry(trip.at);
        entry.post = trip.post;
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        let here = t.history.get(t.pos);
        let replace = here.is_some_and(|e| e.at == entry.at);
        let same_document = entry.at.fragment.is_some()
            && entry.post.is_none()
            && here.is_some_and(|e| e.at.loc == entry.at.loc && e.doc == t.doc.id);
        if same_document {
            // A page on its way back into the history may not find its place there.
            if matches!(
                t.loading,
                Some(Loading {
                    goal: Goal::Return { .. },
                    ..
                })
            ) {
                t.give_up();
            }
            entry.doc = t.doc.id;
            entry.post = t.history.get(t.pos).and_then(|e| e.post.clone());
            entry.scroll = t.scroll();
            t.doc.seek = entry.at.fragment.clone();
            t.put(entry, replace);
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
            t.give_up();
            if let Location::Web(url) = &entry.at.loc {
                let cancel = Cancel::default();
                let ask = Ask {
                    url: url.clone(),
                    post: entry.post.clone(),
                    from: t.doc.from.clone().filter(|_| !typed),
                    form: trip.form,
                    ..Ask::default()
                };
                t.loading = Some(Loading {
                    id: self.loads.start(ask, &cancel),
                    cancel,
                    goal: Goal::Go {
                        entry,
                        replace,
                        typed,
                    },
                });
            } else {
                let page = entry.at.loc.load(&self.net);
                t.doc.seek = None;
                let seek = entry.at.fragment.clone();
                t.put(entry, replace);
                t.set_page(page);
                t.doc.seek = seek;
            }
        }
        self.hover = None;
        self.pressed = None;
        self.sync();
    }

    fn go_history(&mut self, delta: i32) {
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
        let to = from as i64 + i64::from(delta);
        if to >= 0 && (to as usize) < t.history.len() {
            self.show(self.active, to as usize);
        }
        self.hover = None;
        self.sync();
    }

    /// Show history entry `to` of a tab where the reader left it, loading its page
    /// again unless it is the one already there. Reload is this with the current
    /// entry, after which the page is a new one.
    fn show(&mut self, tab: usize, to: usize) {
        let Some(t) = self.tabs.get_mut(tab) else {
            return;
        };
        t.give_up();
        t.doc.seek = None;
        let here = t.pos;
        let Some(entry) = t.history.get_mut(to) else {
            return;
        };
        let kept = t.kept.iter().position(|d| d.id == entry.doc);
        if to != here && entry.doc == t.doc.id {
            t.pos = to;
        } else if let (true, Some(i)) = (to != here, kept) {
            let doc = t.kept.remove(i);
            t.pos = to;
            t.show_doc(doc);
        } else if entry.post.is_some() && (!entry.warned || to != here) {
            // Loading it is sending the form again, which only the reader can want.
            entry.warned = true;
            let words = "This page is the answer to a form you sent. \
                         Reload to send the form again.";
            if to == here && t.doc.id == entry.doc && t.doc.from.is_some() {
                self.words = Some(words.to_string());
            } else {
                let page = Loaded {
                    failed: true,
                    ..Loaded::plain(px_pages::error_page(&entry.at.loc.fallback_title(), words))
                };
                t.pos = to;
                t.set_page(page);
            }
        } else if let Location::Web(url) = &entry.at.loc {
            entry.warned = false;
            let cancel = Cancel::default();
            let ask = Ask {
                post: entry.post.clone(),
                ..Ask::for_url(url)
            };
            t.loading = Some(Loading {
                id: self.loads.start(ask, &cancel),
                cancel,
                goal: Goal::Return { to },
            });
        } else {
            let page = entry.at.loc.load(&self.net);
            t.pos = to;
            t.set_page(page);
        }
    }

    // -- pages that arrive --------------------------------------------------------

    /// Put what has finished loading in place, and say when to look again: `None`
    /// when nothing is on its way. Asks `window` for a repaint when a visible
    /// tab changed.
    pub fn poll(&mut self, window: &mut dyn PlatformWindow) -> Option<Duration> {
        if self.tell_downloads() {
            window.request_redraw();
        }
        if self.look_at_loads() {
            self.hover = None;
            self.sync();
            window.request_redraw();
        }
        let more = self.select_on(window);
        self.tabs
            .iter()
            .any(|t| t.loading.is_some())
            .then_some(POLL)
            .or(more)
            .or(self.saves.is_running().then_some(PROGRESS))
    }

    /// Take in what the loads have. Returns whether there was anything.
    fn look_at_loads(&mut self) -> bool {
        let mut changed = false;
        for (id, step) in self.loads.finished() {
            let step = match step {
                Step::Saved(end) => {
                    self.saves.end(id, end);
                    self.tell_downloads();
                    changed = true;
                    continue;
                }
                other => other,
            };
            let wanted = |t: &TabState| t.loading.as_ref().is_some_and(|l| l.id == id);
            // No tab waits for a load that was stopped or replaced.
            let Some(t) = self.tabs.iter_mut().find(|t| wanted(t)) else {
                continue;
            };
            let begun = match (&step, &t.loading) {
                (Step::Saving(what), Some(l)) => {
                    self.saves.begin(id, Arc::clone(what), l.cancel.clone());
                    true
                }
                _ => false,
            };
            t.arrive(step);
            if begun {
                self.tell_downloads();
                self.chrome.show_downloads();
            }
            changed = true;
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

    pub fn apply(&mut self, r: AppRequest) {
        match r {
            AppRequest::NewTab => {
                self.open_tab(Location::welcome().into());
            }
            AppRequest::CloseTab(id) => {
                self.tabs.retain_mut(|t| {
                    if t.id == id {
                        t.give_up();
                    }
                    t.id != id
                });
                if self.tabs.is_empty() {
                    self.open_tab(Location::welcome().into());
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
            AppRequest::Navigate(text) => match Target::from_address(&text) {
                Ok(at) => self.navigate(Trip::new(at, true)),
                Err(msg) => {
                    // Show the reason in this tab, outside its history.
                    if let Some(t) = self.tabs.get_mut(self.active) {
                        t.give_up();
                        t.show_doc(Doc {
                            source: nav::error_page(&msg),
                            ..blank_doc()
                        });
                    }
                }
            },
            AppRequest::Back => self.go_history(-1),
            AppRequest::Forward => self.go_history(1),
            AppRequest::Reload => {
                if let Some(to) = self.tabs.get(self.active).map(|t| t.pos) {
                    self.show(self.active, to);
                }
            }
            AppRequest::Stop => {
                if let Some(t) = self.tabs.get_mut(self.active) {
                    t.give_up();
                    // A tab opened for this page has nothing else to go back to.
                    if t.doc.source.is_empty() {
                        t.doc.source = nav::error_page("Loading this page was stopped.");
                    }
                }
            }
            AppRequest::OpenMenu(_) => {
                self.library.load(&self.net);
                let items = self.menu_items();
                self.chrome.open_menu(items);
            }
            AppRequest::Find(what) => self.find(what),
            AppRequest::FindStep { back } => self.find_step(back),
            AppRequest::FindClosed => self.find_closed(),
            AppRequest::Zoom(step) => self.change_zoom(step),
            AppRequest::Download { id, act } => {
                self.saves.act(id, act);
                self.tell_downloads();
            }
            AppRequest::OpenPlaces(tab) => self.show_places(tab),
            AppRequest::ForgetPlace { tab, url } => {
                self.library.forget(&self.net, tab, &url);
                self.show_places(tab);
            }
            AppRequest::ForgetHistory => {
                self.library.forget_history(&self.net);
                self.show_places(PlacesTab::History);
            }
            AppRequest::ToggleBookmark => {
                if let Some(url) = self.page_address() {
                    let title = self.tabs.get(self.active).map(|t| self.title_of(t));
                    let title = title.unwrap_or_default();
                    self.library.toggle(&self.net, &url, &title);
                    self.show_places(PlacesTab::Bookmarks);
                }
            }
            AppRequest::Offer(typed) => {
                let list = self.library.offers(&self.net, &typed);
                self.chrome.set_offers(list);
            }
            AppRequest::OpenSettings => self.show_settings(None),
            AppRequest::Set { setting, on } => {
                let done = match setting {
                    Setting::RememberSites => self.net.set_remember_sites(on),
                    Setting::KeepHistory => {
                        let done = self.net.set_keep_history(on);
                        let keeps = self.net.settings().is_ok_and(|s| s.keep_history);
                        if keeps == on {
                            self.library.keeps_changed(&self.net, on);
                        }
                        done
                    }
                };
                self.show_settings(done.err().map(|why| (setting, why)));
            }
        }
        self.sync();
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
        ];
        // Why nothing can be changed here is said once, under them all.
        if let (Err(why), Some(last)) = (now, rows.last_mut()) {
            last.trouble = Some(why.to_string());
        }
        self.chrome.set_settings(rows, &self.font);
    }

    fn show_places(&mut self, tab: PlacesTab) {
        let view = self.library.view(&self.net, tab);
        self.chrome.set_places(view, &self.font);
    }

    /// The address of the page in the active tab, if it is one to come back to.
    fn page_address(&self) -> Option<String> {
        match self.active_location()? {
            Location::Web(url) => Some(url.clone()),
            Location::File(p) => {
                let abs = std::path::absolute(p).ok()?;
                Some(page::file_url(&abs.to_string_lossy()))
            }
            Location::About(_) => None,
        }
    }

    // -- scrolling ----------------------------------------------------------------

    /// The part of the window that shows the page.
    pub fn view(&self) -> Rect {
        let r = self.chrome.page_rect();
        Rect::new(r.x, r.y, r.w.max(1), r.h.max(1))
    }

    /// The size of that part.
    fn view_size(&self) -> (i32, i32) {
        let v = self.view();
        (v.w, v.h)
    }

    /// Change the active page's scroll positions, once it is laid out.
    fn scroll_with(&mut self, f: impl FnOnce(&Laid, &mut Positions, (i32, i32))) {
        self.ensure_layout();
        let view = self.view_size();
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        let (Some(laid), Some(e)) = (&t.doc.laid, t.history.get_mut(t.pos)) else {
            return;
        };
        f(laid, &mut e.scroll, view);
        laid.clamp(&mut e.scroll, view);
    }

    fn scroll_to(&mut self, y: i32) {
        self.scroll_with(|_, at, _| at.document.1 = y);
    }

    /// Scroll what the keyboard scrolls.
    fn scroll_keys(&mut self, by: (i32, i32)) {
        let keys = self.tabs.get(self.active).and_then(|t| t.doc.keys);
        self.scroll_with(|laid, at, view| {
            let from = keys.unwrap_or_else(|| laid.main_scroller(view));
            laid.scroll_from(from, by, at, view);
        });
    }

    /// Scroll it all the way up or down.
    fn scroll_keys_to(&mut self, y: i32) {
        let keys = self.tabs.get(self.active).and_then(|t| t.doc.keys);
        self.scroll_with(|laid, at, view| {
            let space = keys.unwrap_or_else(|| laid.main_scroller(view));
            let x = laid.position(space, at, view).0;
            laid.put(space, (x, y), at);
        });
    }

    /// Follow a scrollbar's thumb being dragged. Returns whether there is one.
    fn drag_event(&mut self, window: &mut dyn PlatformWindow, ev: &Event) -> bool {
        let (Some(d), Event::Pointer(p)) = (&self.drag, ev) else {
            return false;
        };
        let bar = d.bar;
        let ((from, start), vertical) = (d.from, bar.vertical);
        let moved = if vertical {
            p.pos.y - from.y
        } else {
            p.pos.x - from.x
        };
        // Travel is in app units, a pixel's sixtieth.
        let by = i64::from(moved) * 60 * i64::from(bar.limit) / i64::from(bar.travel.0.max(1));
        let by = i32::try_from(by).unwrap_or(0);
        match p.kind {
            PointerKind::Move => self.scroll_with(|laid, at, view| {
                let now = laid.position(bar.space, at, view);
                let to = if vertical {
                    (now.0, start.1.saturating_add(by))
                } else {
                    (start.0.saturating_add(by), now.1)
                };
                laid.put(bar.space, to, at);
            }),
            PointerKind::Up(_) => self.drag = None,
            _ => {}
        }
        window.request_redraw();
        true
    }

    // -- input --------------------------------------------------------------------

    pub fn handle(&mut self, window: &mut dyn PlatformWindow, ev: Event) {
        if self.drag_event(window, &ev) {
            return;
        }
        if self.select_event(window, &ev) {
            return;
        }
        let before = (self.positions(), self.active, self.hover.clone());
        if matches!(ev, Event::Key(_) | Event::Pointer(_)) && !self.is_idle_move(&ev) {
            self.words = None;
        }
        // What was pressed in the page is let go in it, wherever the pointer is by then.
        let held = matches!(&ev, Event::Pointer(p)
            if matches!(p.kind, PointerKind::Move | PointerKind::Up(_)))
            && self.filling().is_some_and(Filling::is_held);
        let page_owns = if held {
            true
        } else {
            if matches!(ev, Event::Key(_)) {
                self.seed_find();
            }
            let (reqs, page_owns) = pump(window, &mut self.chrome, &self.font, ev.clone());
            for r in reqs {
                self.apply(r);
            }
            page_owns
        };
        if page_owns {
            self.page_event(window, &ev);
        } else if matches!(&ev, Event::Pointer(p) if matches!(p.kind, PointerKind::Down(_)))
            && self.fill(|f, _| f.close_menu()) == Some(true)
        {
            window.request_redraw();
        }
        self.tell_input_method(window);
        if matches!(ev, Event::Resize(_)) {
            self.scroll_with(|_, _, _| {});
        }
        if before != (self.positions(), self.active, self.hover.clone()) {
            window.request_redraw();
        }
        // Navigation changes the document under an unchanged chrome.
        if matches!(ev, Event::Pointer(_) | Event::Key(_)) {
            window.request_redraw();
        }
    }

    /// The pointer moving with nothing pressed.
    fn is_idle_move(&self, ev: &Event) -> bool {
        matches!(ev, Event::Pointer(p) if matches!(p.kind, PointerKind::Move | PointerKind::Leave))
    }

    /// Run `f` on what the reader has filled in of the active page, once it is laid out.
    fn fill<R>(&mut self, f: impl FnOnce(&mut Filling, At<'_>) -> R) -> Option<R> {
        self.ensure_layout();
        let view = self.view_size();
        let t = self.tabs.get_mut(self.active)?;
        let scroll = t.scroll();
        let (laid, filling) = (t.doc.laid.as_ref()?, t.doc.filling.as_mut()?);
        let at = At {
            laid,
            scroll: &scroll,
            view,
        };
        Some(f(filling, at))
    }

    /// As [`Shell::fill`], and do what `f` left to do. Returns whether the event was for
    /// the page's controls.
    fn fill_in(
        &mut self,
        window: &mut dyn PlatformWindow,
        f: impl FnOnce(&mut Filling, At<'_>) -> Did,
    ) -> bool {
        let Some((did, before, after)) = self.fill(|filling, at| {
            let before = filling.focus();
            let did = f(filling, at);
            (did, before, filling.focus())
        }) else {
            return false;
        };
        match did {
            Did::Nothing => return false,
            Did::Taken => {}
            Did::Draw => window.request_redraw(),
            Did::Restyle => {
                if let Some(t) = self.tabs.get_mut(self.active) {
                    t.doc.laid = None;
                }
                window.request_redraw();
            }
            Did::Follow(href) => {
                if let Some(at) = self.link_target(&href) {
                    self.navigate(Trip::new(at, false));
                }
            }
            Did::Send(s) => self.submit(s),
            Did::Copy(text) => window.clipboard_write(&text),
            Did::Paste => window.clipboard_request_read(),
        }
        if before != after
            && let Some(f) = after.filter(|f| f.visible)
        {
            self.scroll_with(|laid, at, view| laid.reveal(f.node, at, view));
        }
        true
    }

    /// Go where a form goes (HTML "form submission algorithm", from step 12 on).
    fn submit(&mut self, s: Submission) {
        let Some(t) = self.tabs.get(self.active) else {
            return;
        };
        let to = if s.action.is_empty() {
            t.at().map(|at| Target::from(at.loc.clone()))
        } else {
            self.link_target(&s.action)
        };
        let Some(mut at) = to else { return };
        let mut post = None;
        if let Location::Web(url) = &mut at.loc {
            match s.send {
                Send::Get { query } => {
                    let end = url.find('?').unwrap_or(url.len());
                    url.truncate(end);
                    url.push('?');
                    url.push_str(&query);
                }
                Send::Post { content_type, body } => {
                    post = Some(Arc::new(Post { content_type, body }));
                }
            }
        }
        self.navigate(Trip {
            at,
            typed: false,
            form: true,
            post,
        });
    }

    /// Whether what the reader types goes to the page.
    fn is_active(&self) -> bool {
        self.chrome.window_focused() && !self.chrome.has_keyboard_focus()
    }

    /// Tell the window whether text is being typed, and where.
    fn tell_input_method(&mut self, window: &mut dyn PlatformWindow) {
        let caret = if self.is_active() {
            self.fill(|f, at| {
                f.is_typing()
                    .then(|| f.caret_rect(at))
                    .flatten()
                    .map(|r| Rect::new(px_of(r.x), px_of(r.y), 1, px_of(r.height)))
            })
            .flatten()
        } else {
            None
        };
        let typing = caret.is_some();
        // The address bar speaks for itself while it is the one typed in.
        if typing != self.typing && (typing || !self.chrome.has_keyboard_focus()) {
            window.set_ime_allowed(typing);
        }
        self.typing = typing;
        if let Some(c) = caret {
            let v = self.view();
            window.set_ime_cursor_area(Rect::new(v.x + c.x, v.y + c.y, c.w, c.h));
        }
    }

    /// Text for a field of the page.
    fn text_event(&mut self, window: &mut dyn PlatformWindow, ev: &Event) {
        self.fill_in(window, |f, at| match ev {
            Event::Text(s) | Event::Clipboard(s) => f.insert(s, at),
            Event::Preedit(p) => f.compose(p.as_ref().map(|p| p.text.clone()), at),
            _ => Did::Nothing,
        });
    }

    fn page_event(&mut self, window: &mut dyn PlatformWindow, ev: &Event) {
        let page = self.view();
        let step = (page.h * 9 / 10).max(KEY_STEP);
        let primary = self.chrome.config().primary;
        if let Event::Key(k) = ev
            && (self.fill_in(window, |f, at| f.key(*k, primary, at))
                || self.reading_key(window, *k))
        {
            return;
        }
        match ev {
            Event::Text(_) | Event::Clipboard(_) | Event::Preedit(_) => {
                self.text_event(window, ev);
            }
            Event::Wheel(w) => {
                let v = page;
                let point = (w.pos.x - v.x, w.pos.y - v.y);
                if w.mods.primary(primary) {
                    if w.dy != 0 {
                        let step = if w.dy < 0 {
                            ZoomStep::In
                        } else {
                            ZoomStep::Out
                        };
                        self.change_zoom(step);
                        window.request_redraw();
                    }
                    return;
                }
                if !w.mods.shift
                    && w.dy != 0
                    && self.fill_in(window, |f, at| {
                        f.wheel(point, w.dy, at).unwrap_or(Did::Nothing)
                    })
                {
                    return;
                }
                // Shift turns a wheel sideways, unless it already is.
                let by = if w.mods.shift && w.dx == 0 {
                    (w.dy, 0)
                } else {
                    (w.dx, w.dy)
                };
                self.scroll_with(|laid, at, view| {
                    laid.scroll_under(point, by, at, view);
                });
            }
            Event::Key(k) if !k.mods.ctrl && !k.mods.alt && !k.mods.meta => match k.key {
                Key::Down => self.scroll_keys((0, KEY_STEP)),
                Key::Up => self.scroll_keys((0, -KEY_STEP)),
                Key::Right => self.scroll_keys((KEY_STEP, 0)),
                Key::Left => self.scroll_keys((-KEY_STEP, 0)),
                Key::PageDown => self.scroll_keys((0, step)),
                Key::PageUp => self.scroll_keys((0, -step)),
                Key::Home => self.scroll_keys_to(0),
                Key::End => self.scroll_keys_to(i32::MAX),
                Key::Char(' ') => {
                    self.scroll_keys((0, if k.mods.shift { -step } else { step }));
                }
                _ => {}
            },
            Event::Pointer(p) => {
                let inside = self.chrome.is_page_point(p.pos);
                let point = (p.pos.x - page.x, p.pos.y - page.y);
                let covered = inside && self.fill(|f, at| f.covers(point, at)) == Some(true);
                let bar = if inside && !covered {
                    self.bar_at(p.pos)
                } else {
                    None
                };
                if let (Some(bar), PointerKind::Down(Button::Primary)) = (bar, p.kind) {
                    let at = self.positions();
                    let laid = self.tabs.get(self.active).and_then(|t| t.doc.laid.as_ref());
                    let now = laid.map(|l| l.position(bar.space, &at, self.view_size()));
                    self.drag = now.map(|now| Drag {
                        bar,
                        from: (p.pos, now),
                    });
                    self.pressed = None;
                    return;
                }
                let (mut over, mut text) = (None, false);
                if inside && bar.is_none() && !covered {
                    over = self.link_at(p.pos);
                    text = self.fill(|f, at| {
                        f.is_over_text(point, at)
                            || (at.is_on_text(point) && f.summary_at(point, at).is_none())
                    }) == Some(true);
                }
                let shape = if over.is_some() {
                    CursorShape::Pointer
                } else if text {
                    CursorShape::Text
                } else {
                    CursorShape::Default
                };
                if shape != self.shape || over != self.hover {
                    window.set_cursor(shape);
                    self.shape = shape;
                }
                self.hover = over;
                match p.kind {
                    PointerKind::Down(Button::Primary) if inside => {
                        // A press on a control goes no further. One beside them all may
                        // still take the keyboard from one, and is then a press on
                        // whatever is there.
                        let own = self.fill(|f, at| {
                            f.has_menu()
                                || f.control_at(point, at).is_some()
                                || f.summary_at(point, at).is_some()
                        }) == Some(true);
                        self.fill_in(window, |f, at| f.press(point, p.mods, at));
                        if own {
                            self.pressed = None;
                            self.clear_selection();
                            return;
                        }
                        self.begin_selecting(*p);
                    }
                    PointerKind::Move => {
                        self.fill_in(window, |f, at| f.drag(point, at));
                    }
                    PointerKind::Up(Button::Primary)
                        if self.fill_in(window, |f, at| f.release(point, at)) =>
                    {
                        return;
                    }
                    _ => {}
                }
                match p.kind {
                    PointerKind::Down(Button::Primary) => {
                        self.pressed = self.hover.clone();
                        let at = self.positions();
                        let view = self.view_size();
                        if inside && let Some(t) = self.tabs.get_mut(self.active) {
                            let laid = t.doc.laid.as_ref();
                            t.doc.keys = laid.map(|l| l.scroller_at(point, &at, view)).filter(
                                // Nowhere in particular is the page, or what stands
                                // in for it.
                                |s| *s != SpaceId::DOCUMENT,
                            );
                        }
                    }
                    PointerKind::Up(Button::Primary) => {
                        let pressed = self.pressed.take();
                        if let (Some(href), Some(down)) = (self.hover.clone(), pressed)
                            && href == down
                            && let Some(at) = self.link_target(&href)
                        {
                            self.navigate(Trip::new(at, false));
                            self.shape = CursorShape::Default;
                            window.set_cursor(self.shape);
                        }
                    }
                    PointerKind::Leave => {
                        self.hover = None;
                        self.pressed = None;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// The href under a window point, if it is on a link in the page.
    fn link_at(&mut self, p: Point) -> Option<String> {
        self.ensure_layout();
        let v = self.view();
        let t = self.tabs.get(self.active)?;
        let laid = t.doc.laid.as_ref()?;
        laid.link_at((p.x - v.x, p.y - v.y), &t.scroll(), (v.w, v.h))
            .map(str::to_string)
    }

    /// The scrollbar under a window point.
    fn bar_at(&mut self, p: Point) -> Option<Bar> {
        self.ensure_layout();
        let v = self.view();
        let t = self.tabs.get(self.active)?;
        let laid = t.doc.laid.as_ref()?;
        laid.bar_at((p.x - v.x, p.y - v.y), &t.scroll(), (v.w, v.h))
    }

    /// Where a link on the active page goes.
    fn link_target(&self, href: &str) -> Option<Target> {
        let t = self.tabs.get(self.active)?;
        t.at()?.resolve(t.doc.res.base.as_deref(), href)
    }

    // -- frames -------------------------------------------------------------------

    /// Lay the active page out for the current page area if it is not already.
    fn ensure_layout(&mut self) {
        let v = self.view();
        let (w, h) = (v.w as u32, v.h as u32);
        let zoom = self.zoom();
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        let opened = t.doc.reveal();
        if !opened
            && t.doc
                .laid
                .as_ref()
                .is_some_and(|l| l.view == (w, h) && l.zoom == zoom)
        {
            t.seek((v.w, v.h));
            return;
        }
        // Shown larger, the same words are further down.
        if let Some(was) = t.doc.laid.as_ref().map(|l| l.zoom).filter(|z| *z != zoom)
            && let Some(e) = t.history.get_mut(t.pos)
        {
            let by = |v: &mut i32| {
                let to = i64::from(*v) * i64::from(zoom) / i64::from(was);
                *v = i32::try_from(to).unwrap_or(*v);
            };
            for p in e.scroll.boxes.values_mut().chain([&mut e.scroll.document]) {
                by(&mut p.0);
                by(&mut p.1);
            }
        }
        let used = Use {
            forms: t.doc.filling.as_ref().map(|f| (f.forms(), f.focus())),
            zoom,
        };
        let laid = match page::layout_in_use(&t.doc.source, &t.doc.res, w, h, used) {
            Ok(l) => l,
            Err(e) => {
                t.doc.source = nav::error_page(&e);
                t.doc.res = Resources::default();
                t.doc.filling = None;
                match page::layout(&t.doc.source, &Resources::default(), w, h) {
                    Ok(l) => l,
                    Err(_) => return,
                }
            }
        };
        t.doc.title = laid.title.clone();
        if let Some(url) = t.doc.visit.take() {
            self.library.visit(&self.net, &url, &t.doc.title);
        }
        if t.doc.filling.is_none() {
            let mut filling = Filling::new(laid.forms.clone());
            let again = filling.take_autofocus(&laid);
            t.doc.filling = Some(filling);
            if t.doc.reveal() || again {
                // Once more, for how the page shows what has the keyboard, or what the
                // address names.
                self.ensure_layout();
                return;
            }
            t.doc.keys = None;
        }
        t.doc.laid = Some(laid);
        self.drag = None;
        t.seek((v.w, v.h));
        self.scroll_with(|_, _, _| {});
        self.sync();
    }

    /// The whole window: chrome, then the page blitted into its area.
    pub fn frame(&mut self) -> Option<Canvas> {
        self.ensure_layout();
        self.look(None);
        let s = self.chrome.size();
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
        let mut cv = px_paint::raster::rasterize_with(&list, w, h, &LayoutFonts).ok()?;
        let v = self.view();
        let laid = self.tabs.get(self.active)?.doc.laid.as_ref()?;
        let filling = self.tabs.get(self.active)?.doc.filling.as_ref()?;
        let (w, h) = (v.w as u32, v.h as u32);
        let (at, marks) = (self.positions(), self.marks());
        let page = laid.render_with(&at, w, h, filling, self.is_active(), marks);
        if let Ok(pg) = page {
            blit(&mut cv, &pg, v.x, v.y, self.chrome.config().window_radius);
        }
        let mut panels = px_paint::DisplayList::new();
        paint::paint_panels(
            &self.chrome,
            &self.font,
            self.theme,
            Point::default(),
            &mut panels,
        );
        if !panels.items.is_empty() {
            px_paint::raster::rasterize_over(&mut cv, &panels, &LayoutFonts).ok()?;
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
    use px_ui::input::{KeyEvent, PointerEvent, WheelEvent};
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
        let start: Vec<Target> = start.iter().cloned().map(Target::from).collect();
        let mut s = Shell::new(
            Size::new(900, 600),
            PlatformConfig::desktop(),
            Theme::Light,
            &start,
        );
        s.frame();
        s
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
        let mut s = shell(&[Location::About("long".into())]);
        let mut w = Mock::default();
        s.handle(&mut w, Event::Key(KeyEvent::new(Key::End)));
        let before = s.scroll();
        s.handle(&mut w, Event::Resize(Size::new(500, 900)));
        let cv = s.frame().unwrap();
        assert_eq!((cv.width, cv.height), (500, 900));
        let laid = s.tabs[s.active].doc.laid.as_ref().unwrap();
        assert!(s.scroll() <= laid.max_scroll(s.view().h));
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
        let mut s = shell(&[Location::welcome()]);
        s.apply(AppRequest::Navigate("ftp://example.com/".into()));
        s.frame();
        assert_eq!(s.active_location(), Some(&Location::welcome()));
        assert!(
            s.tabs
                .first()
                .unwrap()
                .doc
                .source
                .contains("web (http, https)")
        );
    }

    #[test]
    fn a_failed_web_load_is_the_error_page() {
        // A closed loopback port: refused at once, no external network.
        let mut s = shell(&[Location::welcome()]);
        s.apply(AppRequest::Navigate("http://127.0.0.1:9/".into()));
        settle(&mut s, &mut Mock::default());
        let src = &s.tabs.first().unwrap().doc.source;
        assert!(src.contains("could not be opened"), "{src}");
        assert!(src.contains("http://127.0.0.1:9/"));
        assert!(!src.contains("<script"));
    }

    #[test]
    fn tabs_open_close_and_switch() {
        let mut s = shell(&[Location::welcome(), Location::About("flex".into())]);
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
        s.scroll_to(3);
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
        s.scroll_to(0);
        let at = s.tabs.first().unwrap().at().unwrap().clone();
        s.navigate(Trip::new(at, true));
        s.frame();
        assert_eq!(s.scroll(), two);
        assert_eq!(s.tabs.first().unwrap().history.len(), 2);
        // A new width lays the page out again and does not jump back.
        s.scroll_to(100);
        s.handle(&mut w, Event::Resize(Size::new(700, 600)));
        s.frame();
        assert_eq!(s.scroll(), 100);
    }

    #[test]
    fn what_a_fragment_names() {
        let laid = page::layout(PARTS, &Resources::default(), 600, 400).unwrap();
        let anchor = |name: &str| laid.anchor(name).map(|at| at.y);
        let one = anchor("one").unwrap();
        assert!(one > 900, "{one}");
        assert_eq!(anchor("empty"), Some(one), "starts where the next box does");
        assert!(anchor("two").unwrap() > one);
        assert_eq!(anchor("gone"), None, "nothing to scroll to");
        assert_eq!(anchor("caf%C3%A9"), anchor("caf\u{e9}"));
        assert!(anchor("caf%C3%A9").is_some());
        assert_eq!(anchor(""), Some(0));
        assert_eq!(anchor("TOP"), Some(0));
        assert_eq!(anchor("missing"), None);
        assert_eq!(anchor("%ff"), None);
    }

    #[test]
    fn opening_an_address_with_a_fragment_starts_there() {
        let p = tmp("parts2.html", PARTS);
        let mut s = shell(&[Location::welcome()]);
        s.navigate(Trip::new(
            Target {
                loc: Location::File(p),
                fragment: Some("one".into()),
            },
            true,
        ));
        s.frame();
        assert!(s.scroll() > 900);
        // Reloading keeps the reader's place.
        s.scroll_to(50);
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
        s.positions().boxes.values().next().map_or(0, |p| p.1)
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

    #[test]
    fn a_link_is_where_the_reader_sees_it() {
        let (mut s, mut w, v) = app();
        let at = |s: &mut Shell, x: i32, y: i32| {
            s.link_at(Point {
                x: v.x + x,
                y: v.y + y,
            })
        };
        assert_eq!(at(&mut s, 5, 65).as_deref(), Some("one"));
        assert_eq!(at(&mut s, 5, 185).as_deref(), Some("three"));
        wheel(&mut s, &mut w, (50, 100), 320);
        assert_eq!(at(&mut s, 5, 65).as_deref(), Some("two"));
        // Scrolled under the bar, a link is the bar's to cover.
        wheel(&mut s, &mut w, (500, 300), 160);
        assert_eq!(at(&mut s, 5, 25), None);
        assert_eq!(
            at(&mut s, 5, 45),
            None,
            "what the box cuts off is not there"
        );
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
        let (mut s, mut w, v) = app();
        let mut to = |s: &mut Shell, x: i32, y: i32, kind| {
            s.handle(&mut w, Event::Pointer(PointerEvent::new(x, y, kind)));
        };
        let (x, down) = (v.x + v.w - 9, PointerKind::Down(Button::Primary));
        to(&mut s, x, v.y + 5, down);
        // Off the bar, over the chrome, past the end: it keeps hold.
        to(&mut s, x - 300, v.y + v.h, PointerKind::Move);
        let laid = s.tabs[0].doc.laid.as_ref().unwrap();
        assert_eq!(s.scroll(), laid.max_scroll(v.h));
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
    fn a_fragment_scrolls_every_box_on_the_way_to_it() {
        let mut to = Target::from(Location::File(tmp("app-deep.html", APP)));
        to.fragment = Some("deep".into());
        let mut s = shell(&[Location::welcome()]);
        s.navigate(Trip::new(to, true));
        s.frame();
        // In the box, 320 down; and the box starts 60 down the page.
        assert_eq!((boxed(&s), s.scroll()), (320, 60));
        // Going away and back finds everything where it was.
        s.navigate(Trip::new(Location::welcome().into(), false));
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
            s.scroll_to(200);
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
            assert_eq!(s.positions().document.0, moved, "{css}");
        }
    }
}
