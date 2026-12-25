//! The tabs of the last time (ADR 111): opened again when the browser starts, if the reader has
//! that turned on, and written down as they change.
//!
//! A tab that comes back is a name and an address until somebody looks at it. Nothing is asked of
//! any site for the others: they do not learn that the browser was started.

use std::time::{Duration, Instant};

use px_store::places::{KeptTab, Tabs};
use px_ui::text::sanitize;

use super::Shell;
use super::shared::What;
use crate::nav::{Location, Target};

/// How long a change may wait to be written. The last ones are when the window closes.
const WRITE_AFTER: Duration = Duration::from_secs(10);

/// What is known of them.
#[derive(Default)]
pub(super) struct Again {
    /// The reader wants it.
    is_on: bool,
    /// What was written last.
    kept: Vec<Tabs>,
    /// When something first changed since.
    since: Option<Instant>,
}

impl Shell {
    /// Open the tabs of the last time, if that is wanted. `given` says that this window was
    /// started to open something, which stays in front.
    pub fn bring_tabs_back(&mut self, given: bool) {
        self.again.is_on = self.net.settings().is_ok_and(|s| s.keep_tabs);
        if !self.again.is_on {
            return;
        }
        let mut kept = self.net.tabs().into_iter();
        if let Some(first) = kept.next() {
            self.put_back(&first, given);
            for tabs in kept {
                self.open_window(What::Tabs(tabs));
            }
        }
    }

    /// Have these tabs here, before what was given to open.
    pub(super) fn put_back(&mut self, kept: &Tabs, given: bool) {
        let mut n = 0;
        for tab in &kept.list {
            let Ok(at) = Target::from_address(&tab.url) else {
                continue;
            };
            let entry = self.new_entry(at);
            let place = self.new_tab(n);
            if let Some(t) = self.tabs.get_mut(place) {
                t.history.push(entry);
                t.name = sanitize(&tab.title);
            }
            n += 1;
        }
        if n == 0 {
            return;
        }
        self.active = n;
        if !given {
            // The one that a window begins with when there is nothing else.
            self.give_up(n);
            if n < self.tabs.len() {
                let first = self.tabs.remove(n);
                first.doc.into_iter().for_each(|d| self.drop_doc(d));
            }
            self.active = kept.active.min(n - 1);
        }
        self.sync();
    }

    /// The reader has turned it on or off.
    pub(super) fn keeps_tabs_changed(&mut self, on: bool) {
        self.again = Again {
            is_on: on,
            kept: Vec::new(),
            since: on.then(Instant::now),
        };
    }

    /// Something about the tabs may have changed.
    pub(super) fn tabs_changed(&mut self) {
        if self.again.is_on {
            self.again.since.get_or_insert_with(Instant::now);
            // Whichever window writes next has them.
            self.seat.has_tabs(self.tabs_as_they_are());
        }
    }

    /// Write them down when it is time to, or `now`. How long it is until then.
    pub(super) fn write_tabs(&mut self, now: bool) -> Option<Duration> {
        // The tabs of a window that is closed while there are others are closed.
        let goes = now && self.again.is_on && self.seat.has_others();
        if goes {
            self.again.since.get_or_insert_with(Instant::now);
        }
        let since = self.again.since?;
        let left = WRITE_AFTER.saturating_sub(since.elapsed());
        if !now && !left.is_zero() {
            return Some(left);
        }
        self.again.since = None;
        self.seat.has_tabs(if goes {
            Tabs::default()
        } else {
            self.tabs_as_they_are()
        });
        let tabs = self.seat.tabs();
        if tabs != self.again.kept {
            self.net.save_tabs(&tabs);
            self.again.kept = tabs;
        }
        None
    }

    /// Not those of programs, and not our own pages: the one of a new tab is there anyway.
    fn tabs_as_they_are(&self) -> Tabs {
        let mut out = Tabs::default();
        for (i, t) in self.tabs.iter().enumerate() {
            if i == self.active {
                out.active = out.list.len();
            }
            let Some(at) = t.at().filter(|_| !t.apart) else {
                continue;
            };
            if matches!(at.loc, Location::About(_)) {
                continue;
            }
            out.list.push(KeptTab {
                url: at.to_address(),
                title: self.title_of(t),
            });
        }
        out.active = out.active.min(out.list.len().saturating_sub(1));
        out
    }

    /// Have the page of a tab come that is only a name so far.
    pub(super) fn wake(&mut self, tab: usize) {
        let sleeps =
            |t: &super::TabState| t.doc.is_none() && t.loading.is_none() && !t.history.is_empty();
        if self.tabs.get(tab).is_some_and(sleeps) {
            let at = self.tabs.get(tab).map_or(0, |t| t.pos);
            self.show(tab, at);
            self.sync();
        }
    }
}
