//! Tabs that the reader has closed, for as long as the window is open: the last of them comes
//! back with Ctrl+Shift+T, where it was and with the pages before and after it.
//!
//! Only addresses are kept, and how far each page was scrolled. The pages are gone, and with
//! them what was typed in them: they load again. What the reader has forgotten in the history
//! is forgotten here.

use super::{DocId, Entry, Shell, TabState};
use crate::nav::Location;
use std::collections::HashMap;

/// How many are kept.
const MOST: usize = 25;

pub(super) struct Closed {
    /// Which of the tabs it was.
    at: usize,
    history: Vec<Entry>,
    pos: usize,
}

impl Closed {
    /// What is kept of a tab, if there is anything to come back to.
    fn of(at: usize, tab: TabState) -> Option<Closed> {
        if tab.apart {
            // A program's, which goes with it.
            return None;
        }
        let mut pos = tab.pos;
        let mut history = tab.history;
        let mut n = 0;
        // What was sent to have a page is not kept, and it can't be shown without.
        history.retain(|e| {
            let keeps = e.post.is_none();
            if !keeps && n <= tab.pos {
                pos = pos.saturating_sub(1);
            }
            n += 1;
            keeps
        });
        let is_page = |e: &Entry| e.at.loc != Location::new_tab();
        history.iter().any(is_page).then_some(Closed {
            at,
            pos: pos.min(history.len().saturating_sub(1)),
            history,
        })
    }
}

impl Shell {
    pub(super) fn keep_closed(&mut self, at: usize, tab: TabState) {
        if let Some(closed) = Closed::of(at, tab) {
            self.closed.push(closed);
            let more = self.closed.len().saturating_sub(MOST);
            self.closed.drain(..more);
        }
    }

    /// Open the tab again that was closed last.
    pub(super) fn reopen_tab(&mut self) {
        let Some(mut closed) = self.closed.pop() else {
            return;
        };
        // Entries of one page still are.
        let mut docs: HashMap<DocId, DocId> = HashMap::new();
        for e in &mut closed.history {
            let new = *docs.entry(e.doc).or_insert_with(|| self.new_doc_id());
            e.doc = new;
        }
        self.active = self.new_tab(closed.at);
        if let Some(t) = self.tabs.get_mut(self.active) {
            (t.history, t.pos) = (closed.history, closed.pos);
        }
        self.show(self.active, closed.pos);
        self.sync();
    }

    /// Forget every tab that was closed, or those that have been at this address.
    pub(super) fn forget_closed(&mut self, url: Option<&str>) {
        let was_there = |e: &Entry| match &e.at.loc {
            Location::Web(at) => url.is_none_or(|url| at == url),
            _ => url.is_none(),
        };
        self.closed.retain(|c| !c.history.iter().any(was_there));
    }
}
