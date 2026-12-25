//! What a reader does with a page besides following its links, as far as the window has a
//! part in it: the find bar, how large a page is shown, and the menu.

use px_ipc::page::{FindAt, Found, ShortText, ToPage};
use px_ui::input::{PrimaryModifier, ZoomStep};
use px_ui::menu::MenuItem;
use px_ui::shortcuts::{Command, keys_of};

use super::Shell;
use super::pages::DocId;
use super::shared::Word;
use crate::nav::Location;

/// The sizes a page is shown at, in percent.
const ZOOMS: [u32; 15] = [
    30, 50, 67, 80, 90, 100, 110, 125, 150, 175, 200, 250, 300, 400, 500,
];
/// Longest selection that the find bar starts from.
const SEED: usize = 200;

/// What the find bar looks for, in the page of the tab and in those in its frames.
#[derive(Debug)]
pub struct Seeking {
    pub what: String,
    /// The pages that were told, that of the tab first, and what each said.
    told: Vec<(DocId, Option<Found>)>,
    /// The one that has the place that is shown.
    at: Option<DocId>,
}

impl Seeking {
    /// How much was found; `None` while nothing is looked for.
    #[must_use]
    pub fn count(&self) -> Option<px_ui::find::Found> {
        let mut all: Option<px_ui::find::Found> = None;
        for (doc, found) in &self.told {
            let Some(f) = found else { continue };
            let all = all.get_or_insert(px_ui::find::Found {
                at: 0,
                of: 0,
                more: false,
            });
            if Some(*doc) == self.at && f.at > 0 {
                all.at = all.of + f.at as usize;
            }
            all.of += f.of as usize;
            all.more |= f.more;
        }
        all
    }

    fn has_any(&self, doc: Option<DocId>) -> bool {
        let of = |(d, f): &(DocId, Option<Found>)| Some(*d) == doc && f.is_some_and(|f| f.of > 0);
        self.told.iter().any(of)
    }

    /// The next page that has any, or the one before, round the ends.
    fn next(&self, back: bool) -> Option<DocId> {
        let now = self.told.iter().position(|(d, _)| Some(*d) == self.at)?;
        let n = self.told.len();
        let step = |i: usize| (if back { now + n - i } else { now + i }) % n;
        let mut others = (1..n).filter_map(|i| Some(self.told.get(step(i))?.0));
        others.find(|d| self.has_any(Some(*d)))
    }
}

impl Shell {
    // -- finding ------------------------------------------------------------------

    /// The selected text of the active page, if it is short.
    #[must_use]
    pub fn selected_text(&self) -> Option<&str> {
        self.focused()?.selected.1.as_deref()
    }

    /// Whether any of the active page's text is selected.
    #[must_use]
    pub fn has_selection(&self) -> bool {
        self.focused().is_some_and(|d| d.selected.0)
    }

    /// What the find bar looks for, for tests and the binary.
    #[must_use]
    pub fn finding(&self) -> Option<&Seeking> {
        self.seeking.as_ref()
    }

    /// What the find bar starts with: the selected text, if it is short.
    pub(super) fn seed_find(&mut self) {
        let seed = self
            .selected_text()
            .filter(|t| t.len() <= SEED && !t.trim().is_empty() && !t.contains('\n'))
            .map(str::to_string);
        self.chrome.set_find_seed(seed);
    }

    pub(super) fn find(&mut self, what: String) {
        // The page that shows a place stays with it. A page only says what has changed.
        let s = self.seeking.get_or_insert_with(|| Seeking {
            what: String::new(),
            told: Vec::new(),
            at: None,
        });
        s.what = what;
        for (_, found) in &mut s.told {
            *found = None;
        }
        let told: Vec<DocId> = s.told.iter().map(|(d, _)| *d).collect();
        for doc in told {
            self.tell_find(doc);
        }
    }

    fn tell_find(&mut self, doc: DocId) {
        let Some(s) = &self.seeking else { return };
        let what = ShortText::truncated(s.what.clone());
        let page = doc.page();
        self.pages.tell(if s.at == Some(doc) {
            ToPage::Find { page, what }
        } else {
            ToPage::FindBeside { page, what }
        });
    }

    /// Have the page that is shown look for it and those in it, and others no longer.
    pub(super) fn tell_what_is_sought(&mut self) {
        let Some(s) = &self.seeking else { return };
        let active = self.active_doc_id();
        let all = active.map(|d| self.tree_of(d)).unwrap_or_default();
        if s.told.iter().map(|(d, _)| d).eq(&all) {
            return;
        }
        let stays = s.told.first().map(|(d, _)| *d) == active;
        let at = s.at.filter(|d| stays && all.contains(d)).or(active);
        let old = s.told.iter().map(|(d, _)| *d);
        let gone: Vec<DocId> = old.filter(|d| !all.contains(d)).collect();
        for doc in gone {
            let (page, select) = (doc.page(), false);
            self.pages.tell(ToPage::FindEnd { page, select });
        }
        let Some(s) = &mut self.seeking else { return };
        s.at = at;
        let known = std::mem::take(&mut s.told);
        let known = |d: &DocId| known.iter().find(|(k, _)| k == d).copied();
        s.told = all.iter().map(|d| known(d).unwrap_or((*d, None))).collect();
        for doc in all.iter().filter(|d| known(d).is_none()) {
            self.tell_find(*doc);
        }
    }

    pub(super) fn find_step(&mut self, back: bool) {
        let Some(s) = &self.seeking else { return };
        let Some(now) = s.at else { return };
        let found = s.told.iter().find(|(d, _)| *d == now).and_then(|t| t.1);
        let is_end = found.is_none_or(|f| f.at == if back { 1 } else { f.of });
        match s.next(back).filter(|_| is_end) {
            Some(next) => self.find_in(next, if back { FindAt::Last } else { FindAt::First }),
            None => {
                let page = now.page();
                self.pages.tell(ToPage::FindStep { page, back });
            }
        }
    }

    /// Go to a place in another page than the one that shows one.
    fn find_in(&mut self, next: DocId, at: FindAt) {
        let Some(s) = &mut self.seeking else { return };
        if let Some(old) = s.at.replace(next) {
            let page = old.page();
            let at = FindAt::Nothing;
            self.pages.tell(ToPage::FindAt { page, at });
        }
        let page = next.page();
        self.pages.tell(ToPage::FindAt { page, at });
    }

    /// The bar is gone. What it showed last stays selected.
    pub(super) fn find_closed(&mut self) {
        let Some(s) = self.seeking.take() else { return };
        for (doc, _) in s.told {
            let (page, select) = (doc.page(), s.at == Some(doc));
            self.pages.tell(ToPage::FindEnd { page, select });
        }
    }

    pub(super) fn has_found(&mut self, doc: DocId, found: Option<Found>) {
        let Some(s) = &mut self.seeking else { return };
        let Some(told) = s.told.iter_mut().find(|(d, _)| *d == doc) else {
            return;
        };
        told.1 = found;
        // Where the page that shows one has none, the first that has any does.
        let now = s.told.iter().find(|(d, _)| Some(*d) == s.at);
        let has_none = now.is_some_and(|(_, f)| f.is_some_and(|f| f.of == 0));
        let first = s.told.iter().map(|(d, _)| *d).find(|d| s.has_any(Some(*d)));
        let next = first.filter(|_| has_none);
        let count = s.count();
        self.chrome.set_found(count);
        if let Some(next) = next {
            self.find_in(next, FindAt::First);
        }
    }

    /// A page in a frame shows a place: what is around it scrolls there, but only for the
    /// find bar.
    pub(super) fn shows(&mut self, doc: DocId, (top, high): (i32, i32)) {
        let at = self.seeking.as_ref().and_then(|s| s.at);
        if !at.is_some_and(|at| self.tree_of(doc).contains(&at)) {
            return;
        }
        if let Some((around, frame)) = self.docs.get(&doc).and_then(|d| d.inside) {
            self.pages.tell(ToPage::InSight {
                page: around.page(),
                frame,
                top,
                high,
            });
        }
    }

    // -- size ---------------------------------------------------------------------

    /// What pages share a size: those of one site, and all that are of none.
    fn zoom_key(at: Option<&Location>) -> String {
        match at {
            Some(Location::Web(url)) => {
                let rest = url.split_once("://").map_or("", |(_, r)| r);
                let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
                rest.get(..end).unwrap_or("").to_string()
            }
            _ => String::new(),
        }
    }

    pub(super) fn zoom_of(&self, at: Option<&Location>) -> u32 {
        let zooms = self.shared.zooms();
        zooms.get(&Self::zoom_key(at)).copied().unwrap_or(100)
    }

    /// How large the active page is shown, in percent.
    #[must_use]
    pub fn zoom(&self) -> u32 {
        self.zoom_of(self.active_location())
    }

    pub(super) fn change_zoom(&mut self, step: ZoomStep) {
        let now = self.zoom();
        let next = match step {
            ZoomStep::In => ZOOMS.into_iter().find(|z| *z > now),
            ZoomStep::Out => ZOOMS.into_iter().rev().find(|z| *z < now),
            ZoomStep::Reset => Some(100),
        }
        .unwrap_or(now);
        let key = Self::zoom_key(self.active_location());
        if next == 100 {
            self.shared.zooms().remove(&key);
        } else {
            self.shared.zooms().insert(key, next);
        }
        self.seat.tell_others(|| Word::Zoom);
        self.words = Some(format!("{next}%"));
        self.errands.push(super::Errand::Redraw);
        if self.chrome.has_main_menu() {
            let items = self.menu_items();
            self.chrome.open_menu(items);
            self.words = None;
        }
    }

    // -- the menu -----------------------------------------------------------------

    pub(super) fn menu_items(&self) -> Vec<MenuItem> {
        let page = self.page_address();
        let marked = page
            .as_ref()
            .is_some_and(|u| self.shared.library().is_marked(u));
        let primary: PrimaryModifier = self.chrome.config().primary;
        let trackers = self.trackers_item();
        let row = |label: &str, command: Command| MenuItem::Row {
            label: label.to_string(),
            keys: keys_of(command, primary),
            command,
            enabled: true,
        };
        vec![
            row(px_brand::ui::NEW_TAB, Command::NewTab),
            row(px_brand::ui::NEW_WINDOW, Command::NewWindow),
            row(px_brand::ui::PRIVATE_WINDOW, Command::PrivateWindow),
            row(px_brand::ui::FIND, Command::Find),
            row(px_brand::ui::SAVE_AS_PDF, Command::Paper),
            row(px_brand::ui::DOWNLOADS, Command::Downloads),
            MenuItem::Gap,
            MenuItem::Row {
                label: if marked {
                    px_brand::ui::REMOVE_BOOKMARK
                } else {
                    px_brand::ui::ADD_BOOKMARK
                }
                .to_string(),
                keys: keys_of(Command::Bookmark, primary),
                command: Command::Bookmark,
                enabled: page.is_some(),
            },
            row(px_brand::ui::BOOKMARKS, Command::Bookmarks),
            row(px_brand::ui::HISTORY, Command::History),
            MenuItem::Gap,
            MenuItem::Steps {
                label: px_brand::ui::ZOOM.to_string(),
                value: format!("{}%", self.zoom()),
                less: Command::ZoomOut,
                more: Command::ZoomIn,
            },
            row(
                if self.chrome.is_full_screen() {
                    px_brand::ui::LEAVE_FULL_SCREEN
                } else {
                    px_brand::ui::FULL_SCREEN
                },
                Command::FullScreen,
            ),
            MenuItem::Gap,
            trackers,
            row(px_brand::ui::SETTINGS, Command::Settings),
            row(px_brand::ui::PRIVACY, Command::Privacy),
        ]
    }

    /// What the menu offers about trackers on the site that is shown, with how many there
    /// were: the only place that says so, and only when it is looked at.
    fn trackers_item(&self) -> MenuItem {
        let url = match self.active_location() {
            Some(Location::Web(url)) => Some(url.as_str()),
            _ => None,
        };
        let spared = url.is_some_and(|u| self.net.is_spared(u));
        let label = match self.tracker_count() {
            _ if spared => px_brand::ui::STOP_TRACKERS.to_string(),
            0 => px_brand::ui::ALLOW_TRACKERS.to_string(),
            n => format!("{} ({n})", px_brand::ui::ALLOW_TRACKERS),
        };
        MenuItem::Row {
            label,
            keys: String::new(),
            command: Command::Trackers,
            enabled: url.is_some() && self.net.blocks_trackers(),
        }
    }
}
