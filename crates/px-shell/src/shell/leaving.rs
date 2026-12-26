//! Asking the reader before they leave a page that has something of theirs (`beforeunload`,
//! ADR 090).
//!
//! The page only says whether it minds. The words are the window's, it is asked once, and
//! the reader goes whatever it does: one that does not answer in time does not mind, and
//! going a second time while the question is there is a yes.

use std::time::{Duration, Instant};

use px_ipc::page::ToPage;
use px_ui::input::{AppRequest, WindowAction};
use px_ui::platform::PlatformWindow;
use px_ui::saying::{Reply, Said, Wanted};
use px_ui::tabs::TabId;
use px_ui::text::sanitize;

use super::pages::{DocId, Errand};
use super::{Shell, Trip};

/// How long a page has to say whether it minds.
const PATIENCE: Duration = Duration::from_secs(1);
/// How long the question has to be there before going again is an answer to it.
const SETTLE: Duration = Duration::from_millis(500);

/// What the reader was doing.
pub(super) enum Leave {
    /// Going somewhere from this page.
    Go(Box<Trip>),
    /// To an entry of the history, which may be the same one again.
    Show(usize),
    Tab,
    Window,
}

/// What waits for a page, or for the reader.
pub(super) struct Leaving {
    tab: TabId,
    how: Leave,
    /// The pages that have not answered.
    asked: Vec<DocId>,
    since: Instant,
    /// The question that the reader is asked, by its number, and since when.
    question: Option<(u64, Instant)>,
}

impl Shell {
    /// Whether what the reader is about to do in a tab can be done: it is given back. It has
    /// to wait when a page there would have them asked, and is then done later, or never.
    pub(super) fn let_leave(&mut self, tab: usize, how: Leave) -> Option<Leave> {
        let Some(t) = self.tabs.get(tab) else {
            return Some(how);
        };
        let id = t.id;
        if let Some(l) = self.leaving.as_ref().filter(|l| l.tab == id) {
            if l.question.is_some_and(|(_, s)| s.elapsed() < SETTLE) {
                return None;
            }
            self.may_leave(id);
            self.leaving = None;
            return Some(how);
        }
        let asked = self.who_may_mind(tab);
        if asked.is_empty() {
            return Some(how);
        }
        for d in &asked {
            self.pages.tell(ToPage::Leaves { page: d.page() });
        }
        self.leaving = Some(Leaving {
            tab: id,
            how,
            asked,
            since: Instant::now(),
            question: None,
        });
        None
    }

    /// The pages in a tab that may have the reader asked before they go.
    pub(super) fn who_may_mind(&self, tab: usize) -> Vec<DocId> {
        let Some(t) = self.tabs.get(tab) else {
            return Vec::new();
        };
        let alone = t.apart || self.programs.is_driven(t.id);
        let minds = |d: &DocId| self.docs.get(d).is_some_and(|d| d.holds && d.touched);
        let tree = t.doc.filter(|_| !alone).map(|d| self.tree_of(d));
        tree.into_iter().flatten().filter(minds).collect()
    }

    /// Whether the reader is on the way out of the page of a tab, so that it is not to go
    /// anywhere by itself, nor to say anything.
    pub(super) fn is_leaving(&self, tab: usize) -> bool {
        let id = self.tabs.get(tab).map(|t| t.id);
        self.leaving.as_ref().is_some_and(|l| Some(l.tab) == id)
    }

    /// The pages of a tab have been asked, until the reader does something in them again.
    fn may_leave(&mut self, tab: TabId) {
        let top = self.tabs.iter().find(|t| t.id == tab).and_then(|t| t.doc);
        for d in top.map(|d| self.tree_of(d)).unwrap_or_default() {
            if let Some(d) = self.docs.get_mut(&d) {
                d.touched = false;
            }
        }
    }

    /// A page has said whether the reader is to be asked.
    pub(super) fn has_answered(&mut self, doc: DocId, stays: bool) {
        let Some(l) = &mut self.leaving else { return };
        let before = l.asked.len();
        l.asked.retain(|d| *d != doc);
        if l.asked.len() == before || l.question.is_some() {
            return;
        }
        if stays {
            self.next_saying += 1;
            l.question = Some((self.next_saying, Instant::now()));
            // It is asked where the page can be seen.
            let tab = l.tab;
            if let Some(i) = self.tabs.iter().position(|t| t.id == tab) {
                self.active = i;
            }
            self.sync();
        } else if l.asked.is_empty() {
            self.leave_now();
        }
    }

    /// Go on without a page that takes too long. Returns how long until then.
    pub(super) fn wait_for_leave(&mut self) -> Option<Duration> {
        let l = self.leaving.as_ref().filter(|l| l.question.is_none())?;
        let left = PATIENCE.saturating_sub(l.since.elapsed());
        if left.is_zero() {
            self.leave_now();
            return None;
        }
        Some(left)
    }

    /// Do what the reader was doing.
    fn leave_now(&mut self) {
        let Some(l) = self.leaving.take() else { return };
        self.may_leave(l.tab);
        let Some(tab) = self.tabs.iter().position(|t| t.id == l.tab) else {
            return;
        };
        match l.how {
            Leave::Go(trip) => self.navigate(tab, *trip),
            Leave::Show(to) => {
                self.show(tab, to);
                self.sync();
            }
            Leave::Tab => {
                self.request(AppRequest::CloseTab(l.tab));
                self.sync();
            }
            // Another tab may mind too.
            Leave::Window => self.errands.push(Errand::Window(WindowAction::Close)),
        }
    }

    /// What the panel asks, if the tab in front has the question.
    pub(super) fn leaving_said(&mut self) -> Option<Said> {
        let l = self.leaving.as_ref()?;
        let (number, _) = l.question?;
        let t = self.tabs.get(self.active).filter(|t| t.id == l.tab)?;
        let site = t.doc.map(|d| self.site_saying(d)).unwrap_or_default();
        Some(Said {
            number,
            site,
            text: px_brand::ui::LEAVE_WORDS.to_string(),
            wanted: Wanted::Leave,
            again: false,
        })
    }

    /// The reader has answered. Returns whether that was the question.
    pub(super) fn answer_leaving(&mut self, reply: &Reply) -> bool {
        let is_shown = self.leaving_said().is_some();
        if is_shown {
            if matches!(reply, Reply::Yes(_)) {
                self.leave_now();
            } else {
                self.leaving = None;
            }
        }
        is_shown
    }

    /// The reader closes the window. Whether it goes now; otherwise it does so by itself
    /// once they have answered.
    pub fn closing(&mut self, window: &mut dyn PlatformWindow) -> bool {
        // A second time is an answer for all of it.
        if let Some(l) = &self.leaving
            && matches!(l.how, Leave::Window)
        {
            return l.question.is_none_or(|(_, s)| s.elapsed() >= SETTLE);
        }
        self.leaving = None;
        let waits = (0..self.tabs.len()).any(|i| self.let_leave(i, Leave::Window).is_none());
        let waits = waits || self.may_lose_files();
        self.run_errands(window);
        !waits
    }

    /// Whether the reader has to be asked first because files are not saved yet. Closing
    /// again while they are asked is a yes.
    fn may_lose_files(&mut self) -> bool {
        if self.saves.not_yet().is_empty() {
            return false;
        }
        if let Some((_, since)) = self.closing {
            return since.is_some_and(|s| s.elapsed() < SETTLE);
        }
        self.next_saying += 1;
        self.closing = Some((self.next_saying, Some(Instant::now())));
        self.show_saying();
        true
    }

    /// What the panel asks then, for as long as there is something to lose.
    pub(super) fn closing_said(&mut self) -> Option<Said> {
        use px_brand::ui;
        let (number, Some(_)) = self.closing? else {
            return None;
        };
        let names = self.saves.not_yet();
        let Some(first) = names.first() else {
            self.closing = None;
            return None;
        };
        let (site, text) = match names.len() - 1 {
            0 => (sanitize(first), ui::LOSES_FILE),
            n => {
                let more = [ui::AND_MORE, &n.to_string(), ui::MORE_FILES].concat();
                (sanitize(first) + &more, ui::LOSES_FILES)
            }
        };
        Some(Said {
            number,
            site,
            text: text.to_string(),
            wanted: Wanted::Close,
            again: false,
        })
    }

    /// The reader has answered. Returns whether that was the question.
    pub(super) fn answer_closing(&mut self, reply: &Reply) -> bool {
        if self.closing_said().is_none() {
            return false;
        }
        if matches!(reply, Reply::Yes(_)) {
            // It is closed in the way that it was going to be.
            self.closing = self.closing.map(|(n, _)| (n, None));
            self.errands.push(Errand::Window(WindowAction::Close));
        } else {
            self.closing = None;
        }
        true
    }

    /// What was to be left is gone.
    pub(super) fn forget_leaving(&mut self, tab: TabId) {
        self.leaving.take_if(|l| l.tab == tab);
    }
}
