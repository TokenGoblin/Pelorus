//! Windows that the scripts of a page open, and what the two have to do with each other
//! (ADR 087). Each is a tab.
//!
//! The page that opened one and the page in it can send each other messages, and the first
//! can send the second elsewhere and close it. That is how signing in at another site, or
//! paying there, tells the shop that it is done. Which tab is meant is known here only: a
//! page has numbers for them.

use px_ipc::page::{ShortText, ToPage, Whom};
use px_net::browse::Source;
use px_ui::input::AppRequest;
use px_ui::tabs::TabId;

use super::pages::DocId;
use super::{Shell, Trip};
use crate::arrive::{Arrived, Near};
use crate::nav::Location;

/// The most windows that one page has to do with at a time.
const MOST: usize = 32;

/// Who opened a tab.
#[derive(Clone, Debug)]
pub(super) struct Opened {
    by: DocId,
    /// Its number for that page.
    number: u32,
    /// The name that it has (`window.name`).
    name: ShortText,
    /// No page in it is told that somebody did.
    apart: bool,
}

/// The name of a tab, for those pages that may mean it: of one origin, in the tab that it was
/// opened from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Called {
    from: TabId,
    origin: String,
    name: ShortText,
}

impl Shell {
    fn as_called(&self, by: DocId, name: &ShortText) -> Option<Called> {
        let top = self.docs.get(&by).filter(|_| !name.as_str().is_empty())?;
        Some(Called {
            from: top.tab,
            origin: top.from.as_ref()?.origin()?,
            name: name.clone(),
        })
    }

    /// Open a tab for a page, or go on in the one that it, or one before it in its place, has
    /// opened by this name (`target=help`).
    pub(super) fn send_called(&mut self, by: DocId, trip: Trip, name: &ShortText) -> Option<TabId> {
        let called = self.as_called(by, name);
        let is = |t: &super::TabState| called.is_some() && t.called == called;
        let there = self.tabs.iter().position(is);
        if let Some(tab) = there.filter(|_| !trip.alone && !trip.behind) {
            let is_seen = self.tabs.get(self.active).map(|t| t.id) == called.map(|c| c.from);
            let id = self.tabs.get(tab).map(|t| t.id);
            self.navigate(tab, trip);
            if is_seen {
                self.active = tab;
                self.sync();
            }
            return id;
        }
        let id = self.send_beside(by, trip)?;
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) {
            t.called = called;
        }
        Some(id)
    }

    /// A script opens a window. `may` when the reader has just pressed something in that
    /// page: nothing else opens one.
    pub(super) fn open_for(
        &mut self,
        by: DocId,
        number: u32,
        address: &str,
        name: ShortText,
        may: bool,
    ) {
        let known = self.docs.get(&by).map(|d| &d.opened);
        let room = known.is_some_and(|o| o.len() < MOST && !o.contains_key(&number));
        let to = match address {
            // One that is empty, until it is sent somewhere.
            "about:blank" => Some(Location::blank().into()),
            address => self.link_target(by, address),
        };
        let own = self.empty_for(by, number, address).map(Box::new);
        let to = to.filter(|_| may && room).and_then(|at| {
            let is_new = own.is_some();
            let trip = Trip {
                own,
                ..Trip::from_page(at, by)
            };
            if is_new {
                // Its page is made already, for a window of its own.
                return self.send_beside(by, trip);
            }
            self.send_called(by, trip, &name)
        });
        let tab = to.and_then(|id| self.tabs.iter_mut().find(|t| t.id == id));
        let Some(tab) = tab else {
            return self.tell_window_closed(by, Whom::Opened(number));
        };
        tab.opened = Some(Opened {
            by,
            number,
            name,
            apart: false,
        });
        tab.by_page = true;
        if let Some(d) = self.docs.get_mut(&by) {
            d.opened.extend(to.map(|id| (number, id)));
        }
    }

    /// The empty page that `by` made for the window that it opens: it is of its origin, goes into
    /// its process, and keeps what it keeps where that one does.
    fn empty_for(&self, by: DocId, number: u32, address: &str) -> Option<Arrived> {
        let d = self.docs.get(&by).filter(|_| address == "about:blank")?;
        let from = d.from.as_ref().filter(|f| f.origin().is_some())?;
        let page = Arrived::written(from.emptied(), d.base.clone(), "");
        Some(Arrived {
            site: d.site.clone(),
            near: Some(Near {
                by: by.page(),
                number,
                group: d.group,
            }),
            ..page
        })
    }

    /// Who has opened the window that a page comes into, when that is of its origin and keeps
    /// what it keeps in the same place: then the two may reach into each other.
    pub(super) fn near_in(&self, tab: usize, page: &Arrived) -> Option<Near> {
        let opened = self.tabs.get(tab)?.opened.as_ref()?;
        let d = self.docs.get(&opened.by)?;
        let own = page.from.as_ref()?.origin()?;
        let is_like = d.from.as_ref()?.origin()? == own && d.site == page.site;
        (is_like && !page.failed).then(|| Near {
            by: opened.by.page(),
            number: opened.number,
            group: d.group,
        })
    }

    /// A page of another process is about to come into a tab. Whoever opened that has what it
    /// made for it no longer.
    pub(super) fn tell_left(&mut self, tab: usize) {
        let opened = self.tabs.get(tab).and_then(|t| t.opened.as_ref());
        if let Some(o) = opened.filter(|o| self.docs.contains_key(&o.by)) {
            let (page, number) = (o.by.page(), o.number);
            self.pages.tell(ToPage::Left { page, number });
        }
    }

    /// The window that `by` opened, or its own, does not know of that from its next page on.
    pub(super) fn is_apart(&mut self, by: DocId, number: Option<u32>) {
        let id = number.map(|n| self.docs.get(&by)?.opened.get(&n).copied());
        let is = |t: &super::TabState| match id {
            Some(id) => Some(t.id) == id,
            None => t.doc == Some(by) || t.loading.as_ref().and_then(|l| l.doc) == Some(by),
        };
        if let Some(t) = self.tabs.iter_mut().find(|t| is(t))
            && let Some(o) = &mut t.opened
        {
            o.apart = true;
        }
    }

    pub(super) fn is_told_nothing(&self, tab: usize) -> bool {
        let opened = self.tabs.get(tab).and_then(|t| t.opened.as_ref());
        opened.is_some_and(|o| o.apart)
    }

    /// The pages that wait for each other: what one says the other is to hear at once.
    pub(super) fn linked(&self) -> Vec<DocId> {
        let mut out = Vec::new();
        for t in &self.tabs {
            if let Some(o) = &t.opened {
                out.push(o.by);
                out.extend(t.doc);
            }
        }
        out
    }

    /// A script closes its own window, or one that it opened. Only what a page opened is
    /// closed by a page.
    pub(super) fn close_for(&mut self, by: DocId, whom: Whom) {
        let tab = match whom {
            // Also one that has had enough before it could be seen.
            Whom::Own => {
                let comes = |t: &super::TabState| t.loading.as_ref()?.doc;
                let is = |t: &&super::TabState| t.doc == Some(by) || comes(t) == Some(by);
                self.tabs.iter().find(is).map(|t| t.id)
            }
            Whom::Opened(n) => {
                let d = self.docs.get(&by);
                d.and_then(|d| d.opened.get(&n)).copied()
            }
            _ => None,
        };
        let is_theirs = |t: &&super::TabState| Some(t.id) == tab && t.by_page;
        if let Some(id) = self.tabs.iter().find(is_theirs).map(|t| t.id) {
            self.request(AppRequest::CloseTab(id));
            self.sync();
        }
    }

    /// Send a window that `by` opened somewhere.
    pub(super) fn send_opened(&mut self, by: DocId, number: u32, mut trip: Trip) {
        let d = self.docs.get(&by);
        let id = d.and_then(|d| d.opened.get(&number)).copied();
        if let Some(tab) = self.tabs.iter().position(|t| Some(t.id) == id) {
            // Nobody would go back to an empty one.
            let at = self.tabs.get(tab).and_then(|t| t.loc());
            trip.replace |= at == Some(&Location::blank());
            // What the reader has pressed for they are to see.
            if !trip.alone && self.is_in_active(by) {
                self.active = tab;
            }
            self.navigate(tab, trip);
        }
    }

    /// Send the page that opened `by` somewhere. Only one of the same origin may: another
    /// site could put a page that looks like the first in its place, where nobody looks.
    pub(super) fn send_opener(&mut self, by: DocId, trip: Trip) {
        let of = |s: &Self, d: DocId| s.docs.get(&d)?.from.as_ref()?.origin();
        if let Some(to) = self.page_that_opened(by)
            && of(self, by).is_some_and(|own| of(self, to) == Some(own))
            && self.root_of(to) == to
        {
            self.leave(to, trip);
        }
    }

    /// The page that is in a window now that `by` opened.
    pub(super) fn page_opened_by(&self, by: DocId, number: u32) -> Option<DocId> {
        let id = self.docs.get(&by)?.opened.get(&number)?;
        let tab = self.tabs.iter().find(|t| t.id == *id)?;
        tab.doc
            .or_else(|| tab.loading.as_ref()?.doc)
            .filter(|d| self.docs.contains_key(d))
    }

    /// The page that opened the window that `by` is the page of, while it is still there.
    pub(super) fn page_that_opened(&self, by: DocId) -> Option<DocId> {
        let of = |t: &super::TabState, d: DocId| {
            t.doc == Some(d) || t.loading.as_ref().and_then(|l| l.doc) == Some(d)
        };
        let to = self.tabs.iter().find(|t| of(t, by))?.opened.as_ref()?.by;
        let top = self.docs.contains_key(&to).then(|| self.root_of(to))?;
        self.tabs.iter().any(|t| of(t, top)).then_some(to)
    }

    /// How `to` knows `by`, when one of them opened the window of the other.
    pub(super) fn known_as_opened(&self, by: DocId, to: DocId) -> Option<Whom> {
        if self.page_that_opened(to) == Some(by) {
            return Some(Whom::Opener);
        }
        // Also one that is on its way into that window.
        let tab = self.docs.get(&by).filter(|d| d.inside.is_none())?.tab;
        let mut opened = self.docs.get(&to)?.opened.iter();
        opened
            .find(|(_, id)| **id == tab)
            .map(|(n, _)| Whom::Opened(*n))
    }

    /// Whether a page that has come for a tab may still reach the page that opened that:
    /// the name of its window. When it may not, neither ever hears of the other again.
    pub(super) fn still_opened(&mut self, tab: usize, of: Option<&Source>) -> Option<ShortText> {
        let opened = self.tabs.get(tab)?.opened.clone()?;
        let top = self
            .docs
            .contains_key(&opened.by)
            .then(|| self.root_of(opened.by));
        let first = top.and_then(|d| self.docs.get(&d)?.from.clone());
        // One of our own, in the place of a page that did not come, is nobody's to reach.
        let of = of?;
        if first.is_some_and(|f| f.may_reach(of)) {
            return Some(opened.name);
        }
        if let Some(t) = self.tabs.get_mut(tab) {
            t.opened = None;
        }
        if let Some(d) = self.docs.get_mut(&opened.by) {
            d.opened.remove(&opened.number);
        }
        self.tell_window_closed(opened.by, Whom::Opened(opened.number));
        None
    }

    /// A page is gone that may have opened windows.
    pub(super) fn opener_is_gone(&mut self, doc: DocId) {
        let mut left = Vec::new();
        for t in &mut self.tabs {
            if t.opened.take_if(|o| o.by == doc).is_some() {
                left.extend(t.doc);
            }
        }
        for d in left {
            self.tell_window_closed(d, Whom::Opener);
        }
    }

    /// The tab to go back to when this one is closed: the one with the page that opened it.
    pub(super) fn back_from(&self, tab: usize) -> Option<TabId> {
        let t = self.tabs.get(tab).filter(|_| tab == self.active)?;
        let by = t.opened.as_ref()?.by;
        self.docs.get(&by).map(|d| d.tab)
    }

    /// A tab is gone: say so to the page that opened it.
    pub(super) fn tell_closed(&mut self, tab: TabId) {
        let mut told = Vec::new();
        for (doc, d) in &mut self.docs {
            d.opened.retain(|n, id| {
                let gone = *id == tab;
                told.extend(gone.then_some((*doc, *n)));
                !gone
            });
        }
        for (doc, n) in told {
            self.tell_window_closed(doc, Whom::Opened(n));
        }
    }

    fn tell_window_closed(&mut self, doc: DocId, whom: Whom) {
        if self.docs.contains_key(&doc) {
            let page = doc.page();
            self.pages.tell(ToPage::Closed { page, whom });
        }
    }
}
