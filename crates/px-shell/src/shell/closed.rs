//! Tabs that the reader has closed, for as long as the window is open: the last of them comes
//! back with Ctrl+Shift+T, where it was and with the pages before and after it.
//!
//! Only addresses are kept, and how far each page was scrolled. The pages are gone, and with
//! them what was typed in them: they load again. What the reader has forgotten in the history
//! is forgotten here.

use px_ui::input::AppRequest;
use px_ui::shortcuts::TabAct;
use px_ui::tabs::TabId;

use super::{DocId, Entry, Shell, TabState, Trip};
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
    fn of(at: usize, tab: &TabState) -> Option<Closed> {
        if tab.apart {
            // A program's, which goes with it.
            return None;
        }
        let mut pos = tab.pos;
        let mut history = tab.history.clone();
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
    pub(super) fn keep_closed(&mut self, at: usize, tab: &TabState) {
        if let Some(closed) = Closed::of(at, tab) {
            self.closed.push(closed);
            let more = self.closed.len().saturating_sub(MOST);
            self.closed.drain(..more);
        }
    }

    /// Open the tab again that was closed last.
    pub(super) fn reopen_tab(&mut self) {
        if let Some(closed) = self.closed.pop() {
            self.open_again(closed);
        }
    }

    /// Do what the menu of a tab says.
    pub(super) fn act_on_tab(&mut self, tab: TabId, act: TabAct) {
        let Some(at) = self.tabs.iter().position(|t| t.id == tab) else {
            return;
        };
        let these = match act {
            TabAct::Reload => {
                if let Some(to) = self.tabs.get(at).map(|t| t.pos) {
                    self.show(at, to);
                }
                return;
            }
            TabAct::Duplicate => {
                let like = self.tabs.get(at).and_then(|t| Closed::of(at + 1, t));
                match like {
                    Some(like) => self.open_again(like),
                    // One with nothing in it, or a program's, which the reader's is not.
                    None => {
                        self.active = self.new_tab(at + 1);
                        self.navigate(self.active, Trip::typed(Location::new_tab().into()));
                    }
                }
                return;
            }
            TabAct::Close => at..at + 1,
            TabAct::CloseOthers => 0..self.tabs.len(),
            TabAct::CloseAfter => at + 1..self.tabs.len(),
        };
        let keeps = act == TabAct::CloseOthers;
        let ids = these.filter(|i| !(keeps && *i == at));
        // Those that would have the reader asked come last, and only the first of them asks:
        // the others stay, and nothing that was typed is lost by a press on something else.
        let (ask, go): (Vec<usize>, Vec<usize>) =
            ids.partition(|i| !self.who_may_mind(*i).is_empty());
        let id_of = |i: &usize| self.tabs.get(*i).map(|t| t.id);
        let all: Vec<TabId> = go.iter().chain(ask.first()).filter_map(id_of).collect();
        for id in all {
            self.request(AppRequest::CloseTab(id));
        }
        if let Some(i) = self.tabs.iter().position(|t| t.id == tab)
            && keeps
            && self.leaving.is_none()
        {
            self.active = i;
        }
    }

    fn open_again(&mut self, mut closed: Closed) {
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
