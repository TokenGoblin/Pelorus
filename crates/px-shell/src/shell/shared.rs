//! What the windows of one browser have together (ADR 121).
//!
//! Each window is a [`super::Shell`] on a thread of its own, with its own tabs and its own
//! processes for the pages in them. The profile, the lists of the reader and what sites keep
//! are here once, so a sign-in in one window is one in all of them.
//!
//! What sites keep is behind one lock, [`Sites`]. A window that changes it tells the pages
//! of the others while it has the lock, and hears what the others said before it changes
//! anything, so every page hears of everything in the same order.

use std::collections::{BTreeMap, HashMap};
#[cfg(feature = "mcp")]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use px_ipc::page::ToPage;
use px_net::browse::Source;
use px_store::places::Tabs;
use px_ui::geom::Size;
use px_ui::settings::Setting;
use px_ui::theme::Theme;
use px_websec::referrer::ReferrerPolicy;

use super::keeping::{Keeper, Kept};
use super::locks::{Locks, Told};
use super::pages::DocId;
use super::shelves::Shelves;
use super::{Shell, Trip};
use crate::nav::Target;
use crate::places::Library;
use crate::web::Net;

/// Has a window that sleeps look at what there is for it.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// A window that is to be opened.
#[derive(Debug)]
pub struct Opening {
    pub what: What,
    pub theme: Theme,
    /// How large the one is that it is opened from.
    pub size: Size,
}

/// What a new window begins with.
#[derive(Debug)]
pub enum What {
    /// A new tab.
    Nothing,
    /// A new tab, in a window that keeps nothing.
    Private,
    /// Where a link of a page leads that the reader opened in it.
    Link(Box<Link>),
    /// The tabs that a window had the last time.
    Tabs(Tabs),
}

/// See [`What::Link`].
#[derive(Debug)]
pub struct Link {
    pub(super) at: Target,
    pub(super) from: Option<Arc<Source>>,
    pub(super) refers: Option<ReferrerPolicy>,
}

/// Opens a window, and says whether it could.
pub(super) type Opens = Box<dyn Fn(Opening) -> bool>;

/// What one window tells another.
#[derive(Debug)]
pub(super) enum Word {
    /// The reader has changed this in the settings.
    Settings(Setting),
    /// Pages of a site are another size now.
    Zoom,
    /// Another program opens this.
    Open(Vec<String>),
    /// The window that programs connect to and pass addresses to is gone: be it.
    Lead,
}

/// See the module documentation.
pub struct Shared {
    pub(super) net: Arc<Net>,
    library: Mutex<Library>,
    /// How large the pages of a site are shown, where that is not their own size.
    zooms: Mutex<HashMap<String, u32>>,
    sites: Mutex<Sites>,
    windows: Mutex<Windows>,
    tabs: AtomicU64,
    docs: AtomicU64,
    /// Programs can connect, in whichever window.
    #[cfg(feature = "mcp")]
    pub(super) door: AtomicBool,
}

/// What sites keep, and whose pages have to do with it.
#[derive(Default)]
pub(super) struct Sites {
    pub(super) kept: Kept,
    pub(super) locks: Locks,
    pub(super) shelves: Shelves,
    /// Every page that keeps something, by what, and the window that it is in.
    pub(super) pages: BTreeMap<DocId, (u64, Keeper)>,
}

impl Sites {
    /// A page is gone. Who has its locks now.
    pub(super) fn gone(&mut self, doc: DocId) -> Told {
        self.pages.remove(&doc);
        self.shelves.gone(doc);
        self.locks.gone(doc)
    }
}

/// The windows, the one that was in front last being the last.
#[derive(Default)]
struct Windows {
    next: u64,
    all: Vec<Other>,
}

struct Other {
    id: u64,
    pages: Sender<ToPage>,
    words: Sender<Word>,
    wake: Option<Wake>,
    tabs: Tabs,
}

impl Other {
    /// Have it do this. One that is gone gives it back.
    fn hear(&self, word: Word) -> Option<Word> {
        let back = self.words.send(word).err().map(|e| e.0);
        self.wake.iter().for_each(|wake| wake());
        back
    }
}

/// The place of one window among them, and what the others have for it. The others have
/// nothing to do with it any more when this is dropped, however that comes.
pub(super) struct Seat {
    shared: Arc<Shared>,
    id: u64,
    pages: Receiver<ToPage>,
    words: Receiver<Word>,
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    #[must_use]
    pub fn new(net: Net) -> Arc<Shared> {
        Arc::new(Shared {
            net: Arc::new(net),
            library: Mutex::default(),
            zooms: Mutex::default(),
            sites: Mutex::default(),
            windows: Mutex::default(),
            tabs: AtomicU64::new(1),
            docs: AtomicU64::new(1),
            #[cfg(feature = "mcp")]
            door: AtomicBool::new(false),
        })
    }

    pub(super) fn library(&self) -> MutexGuard<'_, Library> {
        lock(&self.library)
    }

    pub(super) fn zooms(&self) -> MutexGuard<'_, HashMap<String, u32>> {
        lock(&self.zooms)
    }

    /// No two tabs of the browser have the same number, and no two pages.
    pub(super) fn next_tab(&self) -> u64 {
        self.tabs.fetch_add(1, Ordering::Relaxed)
    }

    pub(super) fn next_doc(&self) -> u64 {
        self.docs.fetch_add(1, Ordering::Relaxed)
    }

    pub(super) fn sit(self: &Arc<Self>) -> Seat {
        let ((to_pages, pages), (to_window, words)) = (channel(), channel());
        let mut windows = lock(&self.windows);
        windows.next += 1;
        let id = windows.next;
        windows.all.push(Other {
            id,
            pages: to_pages,
            words: to_window,
            wake: None,
            tabs: Tabs::default(),
        });
        Seat {
            shared: Arc::clone(self),
            id,
            pages,
            words,
        }
    }

    /// Pass this to the window that has the page.
    fn pass(&self, window: u64, word: ToPage) {
        let windows = lock(&self.windows);
        if let Some(w) = windows.all.iter().find(|w| w.id == window) {
            // One that is closing hears nothing more.
            let _ = w.pages.send(word);
            w.wake.iter().for_each(|wake| wake());
        }
    }
}

impl Seat {
    /// Have the window woken like this when there is something for it.
    pub(super) fn wake_with(&self, wake: Wake) {
        let mut windows = lock(&self.shared.windows);
        if let Some(w) = windows.all.iter_mut().find(|w| w.id == self.id) {
            w.wake = Some(wake);
        }
    }

    /// The reader is in this window now.
    pub(super) fn is_in_front(&self) {
        let mut windows = lock(&self.shared.windows);
        if let Some(i) = windows.all.iter().position(|w| w.id == self.id) {
            let w = windows.all.remove(i);
            windows.all.push(w);
        }
    }

    /// Whether another window is there.
    pub(super) fn has_others(&self) -> bool {
        lock(&self.shared.windows)
            .all
            .iter()
            .any(|w| w.id != self.id)
    }

    /// Tell every other window.
    pub(super) fn tell_others(&self, word: impl Fn() -> Word) {
        for w in &lock(&self.shared.windows).all {
            if w.id != self.id {
                w.hear(word());
            }
        }
    }

    /// Tell the one that was in front last. If that is this one, what is to be done is given
    /// back.
    pub(super) fn tell_front(&self, word: Word) -> Option<Word> {
        let windows = lock(&self.shared.windows);
        match windows.all.last().filter(|w| w.id != self.id) {
            Some(w) => w.hear(word),
            None => Some(word),
        }
    }

    /// This window goes. Have another do what it did for all of them.
    pub(super) fn hand_on(&self) {
        let windows = lock(&self.shared.windows);
        if let Some(w) = windows.all.iter().rfind(|w| w.id != self.id) {
            w.hear(Word::Lead);
        }
    }

    /// What the others have told this window.
    pub(super) fn words(&self) -> Vec<Word> {
        self.words.try_iter().collect()
    }

    /// The tabs of this window are these now.
    pub(super) fn has_tabs(&self, own: Tabs) {
        let mut windows = lock(&self.shared.windows);
        if let Some(w) = windows.all.iter_mut().find(|w| w.id == self.id) {
            w.tabs = own;
        }
    }

    /// The tabs of every window.
    pub(super) fn tabs(&self) -> Vec<Tabs> {
        let windows = lock(&self.shared.windows);
        // In an order that stays, whichever is in front.
        let mut all: Vec<(u64, Tabs)> =
            windows.all.iter().map(|w| (w.id, w.tabs.clone())).collect();
        all.sort_unstable_by_key(|(id, _)| *id);
        all.into_iter().map(|(_, tabs)| tabs).collect()
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        lock(&self.shared.windows).all.retain(|w| w.id != self.id);
        // It came too late.
        if self.words.try_iter().any(|w| matches!(w, Word::Lead)) {
            self.hand_on();
        }
        let mut sites = lock(&self.shared.sites);
        let own = sites.pages.iter().filter(|(_, (w, _))| *w == self.id);
        let own: Vec<DocId> = own.map(|(d, _)| *d).collect();
        let told: Vec<Told> = own.into_iter().map(|d| sites.gone(d)).collect();
        for (doc, number, got) in told.into_iter().flatten() {
            let page = doc.page();
            if let Some((window, _)) = sites.pages.get(&doc) {
                self.shared
                    .pass(*window, ToPage::Locked { page, number, got });
            }
        }
    }
}

impl Shell {
    /// What this window has together with the others: for the next one.
    #[must_use]
    pub fn shared(&self) -> Arc<Shared> {
        Arc::clone(&self.shared)
    }

    /// Have it woken like this when another window has something for it.
    pub fn wake_with(&mut self, wake: Wake) {
        self.seat.wake_with(wake);
    }

    /// Do something with what sites keep, after what the pages of other windows did.
    pub(super) fn with_sites<R>(&mut self, f: impl FnOnce(&mut Shell, &mut Sites) -> R) -> R {
        let shared = Arc::clone(&self.shared);
        let mut sites = lock(&shared.sites);
        self.hear_other_pages();
        f(self, &mut sites)
    }

    /// Pass on to the pages here what those of other windows did.
    pub(super) fn hear_other_pages(&mut self) {
        while let Ok(word) = self.seat.pages.try_recv() {
            self.pages.tell(word);
        }
    }

    /// Tell a page something about what its site keeps, whichever window it is in.
    pub(super) fn tell_page(&mut self, sites: &Sites, doc: DocId, word: ToPage) {
        match sites.pages.get(&doc) {
            Some((window, _)) if *window != self.seat.id => self.shared.pass(*window, word),
            _ => self.pages.tell(word),
        }
    }

    /// A page of this window keeps things by this from now on.
    pub(super) fn has_keeper(&mut self, sites: &mut Sites, doc: DocId, by: Option<&Keeper>) {
        match by {
            Some(k) => sites.pages.insert(doc, (self.seat.id, k.clone())),
            None => sites.pages.remove(&doc),
        };
    }

    /// Do what the other windows want of this one. Whether there was anything.
    pub(super) fn look_at_windows(&mut self) -> bool {
        self.hear_other_pages();
        let words = self.seat.words();
        let any = !words.is_empty();
        for word in words {
            match word {
                Word::Settings(what) => self.setting_changed(what),
                Word::Zoom => {}
                Word::Open(addresses) => self.open_passed(&addresses),
                Word::Lead => self.lead(),
            }
        }
        any
    }

    /// The reader has moved a switch in another window.
    fn setting_changed(&mut self, what: Setting) {
        let Ok(now) = self.net.settings() else { return };
        match what {
            Setting::Light => self.wear(if now.light { Theme::Light } else { Theme::Dark }),
            Setting::KeepTabs => self.keeps_tabs_changed(now.keep_tabs),
            Setting::LetPrograms if !now.let_programs => self.close_door(),
            _ => {}
        }
        if self.chrome.settings().is_open() {
            self.show_settings(None);
        }
    }

    /// How windows are opened: one that has the same profile, and one that keeps nothing.
    pub fn open_windows(&mut self, open: impl Fn(Opening) -> bool + 'static) {
        self.opens = Some(Box::new(open));
    }

    /// Whether what a page links to may be opened in another window. That of a tab that a
    /// program has stays with it: it is no page of the reader's.
    pub(super) fn may_open_window(&self, page: DocId) -> bool {
        let of = self.docs.get(&page).map(|d| d.tab);
        let tab = self.tabs.iter().find(|t| Some(t.id) == of);
        tab.is_some_and(|t| !t.apart && !self.programs.is_driven(t.id))
    }

    /// Open a window. The reader hears if that cannot be.
    pub(super) fn open_window(&mut self, what: What) {
        let opening = Opening {
            what,
            theme: self.theme,
            size: self.chrome.window_size(),
        };
        if !self.opens.as_ref().is_some_and(|open| open(opening)) {
            self.words = Some(px_brand::ui::NO_WINDOW.to_string());
        }
    }

    /// Begin with this in place of a new tab.
    pub fn begin_with(&mut self, what: What) {
        let keeps = self.net.settings().is_ok_and(|s| s.keep_tabs);
        self.keeps_tabs_changed(keeps);
        match what {
            What::Nothing | What::Private => self.be_ready_for_address(),
            What::Link(link) => {
                let trip = Trip {
                    from: link.from,
                    refers: link.refers,
                    by: None,
                    ..Trip::from_page(link.at, DocId(0))
                };
                self.navigate(self.active, trip);
            }
            What::Tabs(tabs) => {
                self.put_back(&tabs, false);
            }
        }
    }
}
