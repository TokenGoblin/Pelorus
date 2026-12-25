//! What a reader does with a page besides following its links, as far as the window has a
//! part in it: the find bar, how large a page is shown, and the menu.

use px_ipc::page::{Found, ShortText, ToPage};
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

/// What the find bar looks for.
#[derive(Debug)]
pub struct Seeking {
    pub what: String,
    /// The page that was told, and what it said.
    told: Option<DocId>,
    found: Option<Found>,
}

impl Seeking {
    /// How much was found; `None` while nothing is looked for.
    #[must_use]
    pub fn count(&self) -> Option<px_ui::find::Found> {
        self.found.map(|f| px_ui::find::Found {
            at: f.at as usize,
            of: f.of as usize,
            more: f.more,
        })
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
        // The page that was told stays with the place it is at.
        // It only says what has changed, so what it said last holds until it does.
        let (told, found) = match self.seeking.take() {
            Some(s) => (s.told, s.found),
            None => (None, None),
        };
        self.seeking = Some(Seeking { what, told, found });
        if let Some(doc) = told {
            self.tell_find(doc);
        }
    }

    fn tell_find(&mut self, doc: DocId) {
        if let Some(s) = &mut self.seeking {
            if s.told.replace(doc) != Some(doc) {
                s.found = None;
            }
            let what = ShortText::truncated(s.what.clone());
            let page = doc.page();
            self.pages.tell(ToPage::Find { page, what });
        }
    }

    /// Have the page that is shown look for it, and the one that was no longer.
    pub(super) fn tell_what_is_sought(&mut self) {
        let active = self.active_doc_id();
        let Some(told) = self.seeking.as_ref().map(|s| s.told) else {
            return;
        };
        if told == active {
            return;
        }
        if let Some(old) = told {
            let (page, select) = (old.page(), false);
            self.pages.tell(ToPage::FindEnd { page, select });
        }
        match active {
            Some(doc) => self.tell_find(doc),
            None => self.seeking.iter_mut().for_each(|s| s.told = None),
        }
    }

    pub(super) fn find_step(&mut self, back: bool) {
        if let Some(doc) = self.seeking.as_ref().and_then(|s| s.told) {
            let page = doc.page();
            self.pages.tell(ToPage::FindStep { page, back });
        }
    }

    /// The bar is gone. What it showed last stays selected.
    pub(super) fn find_closed(&mut self) {
        if let Some(doc) = self.seeking.take().and_then(|s| s.told) {
            let (page, select) = (doc.page(), true);
            self.pages.tell(ToPage::FindEnd { page, select });
        }
    }

    pub(super) fn has_found(&mut self, doc: DocId, found: Option<Found>) {
        if let Some(s) = self.seeking.as_mut().filter(|s| s.told == Some(doc)) {
            s.found = found;
            let count = s.count();
            self.chrome.set_found(count);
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
