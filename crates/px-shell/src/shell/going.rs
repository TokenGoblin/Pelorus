//! Where a page goes by itself: what its scripts ask of the window and its history.
//!
//! A page may go somewhere else, load itself again, go back, or say that it is at another
//! address of its own site. None of it needs the reader, so none of it may work against
//! them:
//!
//! - it does not get in the way of where the reader is going;
//! - what it leaves by itself is not left behind it in the history, where it would send
//!   the reader forward again each time they go back;
//! - it is only ever at an address of its own origin.

use px_ipc::page::{Scrolled, ToPage, UrlText, Whom};
use px_ui::tabs::TabId;
use px_websec::origin::{Origin, Url};
use px_websec::reference::file_url;
use px_websec::referrer::ReferrerPolicy;

use super::pages::DocId;
use super::{Entry, Goal, LONGEST, Loading, Shell, TabState, Trip};
use crate::nav::{Location, Target};

/// Whether a page at `old` may say that it is at `new` (HTML, "can have its URL
/// rewritten").
fn may_be_at(old: &str, new: &str) -> bool {
    let (Some(a), Some(b)) = (Url::parse(old), Url::parse(new)) else {
        return false;
    };
    let who = |u: &Url| (u.username().to_string(), u.password().to_string());
    Origin::from_url(&a) == Origin::from_url(&b) && who(&a) == who(&b)
}

/// A place in the history as the page has it.
pub(super) fn address_of(at: &Target) -> Option<String> {
    let mut address = match &at.loc {
        Location::Web(url) => url.clone(),
        Location::File(p) => {
            let path = std::path::absolute(p).ok()?;
            file_url(&path.to_string_lossy())
        }
        Location::About(_) => return None,
    };
    if let Some(f) = &at.fragment {
        address.push('#');
        address.push_str(f);
    }
    Some(address)
}

impl Shell {
    /// The tab that a page is in: it is shown there, or on its way. One that was put
    /// aside is in none.
    pub(super) fn tab_of(&self, page: DocId) -> Option<usize> {
        self.tabs.iter().position(|t| {
            t.doc == Some(page) || t.loading.as_ref().is_some_and(|l| l.doc == Some(page))
        })
    }

    /// The history entry of a page that is in a tab.
    pub(super) fn entry_of(&mut self, page: DocId) -> Option<&mut Entry> {
        let tab = self.tab_of(page)?;
        let t = self.tabs.get_mut(tab)?;
        match t.loading.as_mut().filter(|l| l.doc == Some(page)) {
            Some(l) if !l.more.is_empty() => l.more.last_mut(),
            Some(l) => match &mut l.goal {
                Goal::Go { entry, .. } => Some(entry),
                Goal::Return { to } => t.history.get_mut(*to),
                Goal::Aside => None,
                Goal::Finish => t.history.get_mut(t.pos).filter(|e| e.doc == page),
            },
            None => t.history.get_mut(t.pos).filter(|e| e.doc == page),
        }
    }

    /// Where a page is.
    pub(super) fn place_of(&mut self, page: DocId) -> Option<Target> {
        let d = self.docs.get(&page)?;
        if d.inside.is_some() {
            // One that is written in the page around it is nowhere else.
            return d.at.clone().or_else(|| {
                let from = d.from.as_ref()?;
                Some(Target::web(d.base.as_deref().unwrap_or(from.url())))
            });
        }
        let ended = d.ended.clone();
        let is = |t: &&TabState| t.loading.as_ref().is_some_and(|l| l.doc == Some(page));
        let loading = self.tabs.iter().find(is).and_then(|t| t.loading.as_ref());
        if let Some(e) = loading.and_then(|l| l.more.last()) {
            return Some(e.at.clone());
        }
        match ended {
            Some((url, _)) => Some(Target::web(&url)),
            None => self.entry_of(page).map(|e| e.at.clone()),
        }
    }

    /// The address of a page, as its scripts know it.
    pub(super) fn address_of(&mut self, page: DocId) -> Option<String> {
        address_of(&self.place_of(page)?)
    }

    /// Where a link on a page goes.
    pub(super) fn link_target(&mut self, page: DocId, href: &str) -> Option<Target> {
        let at = self.place_of(page)?;
        at.resolve(self.docs.get(&page)?.base.as_deref(), href)
    }

    /// Where a link goes that the reader has pressed. From a file of this computer that may be
    /// the web, where its scripts can't go by themselves: they could carry off what is in it.
    pub(super) fn pressed_target(&mut self, page: DocId, href: &str) -> Option<Target> {
        self.link_target(page, href).or_else(|| {
            // Something that is said in a frame in place of a page is nowhere.
            let ours = self.docs.get(&page).is_some_and(|d| d.own);
            let from = self.place_of(page).map(|at| at.loc);
            (ours || matches!(from, Some(Location::File(_)))).then_some(())?;
            px_net::browse::resolve(href.trim(), href).map(|u| Target::web(&u))
        })
    }

    /// Whether a page that does something by itself is not getting in the way.
    fn may_go(&self, page: DocId) -> Option<usize> {
        let tab = self.tab_of(page)?;
        let going = self.tabs.get(tab)?.loading.as_ref();
        if self.is_leaving(tab) {
            return None;
        }
        going
            .is_none_or(|l| l.alone || l.doc == Some(page))
            .then_some(tab)
    }

    /// Have the window that a page means go somewhere, if the page may say so: its own, one
    /// around it, one in a frame of its own, or a new one.
    pub(super) fn send(&mut self, into: Whom, trip: Trip) {
        let Some(by) = trip.by.filter(|p| self.docs.contains_key(p)) else {
            return;
        };
        let inside = |s: &Self, d: DocId| s.docs.get(&d).and_then(|d| d.inside);
        let to = match into {
            Whom::Beside => {
                self.send_beside(by, trip);
                return;
            }
            Whom::Called => {
                match self.called(by) {
                    Some(nest) => self.send_frame(nest, by, trip),
                    None => {
                        if let Some(name) = self.docs.get(&by).map(|d| d.calls.clone()) {
                            self.send_called(by, trip, &name);
                        }
                    }
                }
                return;
            }
            Whom::Opened(n) => return self.send_opened(by, n, trip),
            Whom::Opener => return self.send_opener(by, trip),
            Whom::Frame(no) => {
                let d = self.docs.get(&by);
                if d.is_some_and(|d| d.frames.contains_key(&no)) {
                    self.send_frame((by, no), by, trip);
                }
                return;
            }
            other => self.whom(by, other),
        };
        let Some(to) = to else { return };
        if let Some(nest) = inside(self, to) {
            // A page is moved by itself and by what is around it.
            if to == by || self.is_in(by, to) && self.may_move(by, !trip.alone) {
                self.send_frame(nest, by, trip);
            }
        } else if to == by || self.may_move(by, !trip.alone) {
            self.leave(to, trip);
        }
    }

    /// The page that another means.
    pub(super) fn whom(&self, by: DocId, whom: Whom) -> Option<DocId> {
        let d = self.docs.get(&by)?;
        match whom {
            Whom::Own => Some(by),
            Whom::Around(n) => {
                let up = |d: &DocId| self.docs.get(d)?.inside.map(|(d, _)| d);
                std::iter::successors(Some(by), up).nth(usize::from(n))
            }
            Whom::Frame(no) => d.frames.get(&no)?.running(),
            Whom::Known(n) => {
                let known = d.known.get(usize::try_from(n).ok()?).copied()?;
                (self.root_of(known) == self.root_of(by)).then_some(known)
            }
            Whom::Beside | Whom::Called => None,
            Whom::Opened(n) => self.page_opened_by(by, n),
            Whom::Opener => self.page_that_opened(by),
        }
    }

    /// Whether a page may send one that it is in somewhere else.
    fn may_move(&self, page: DocId, by_reader: bool) -> bool {
        let from = self.docs.get(&page).and_then(|d| d.from.as_ref());
        from.is_some_and(|f| f.may_move_the_page(by_reader))
    }

    /// Open a tab for a page, when the reader has done something that can mean it. The two
    /// know nothing of each other.
    pub(super) fn send_beside(&mut self, by: DocId, trip: Trip) -> Option<TabId> {
        let from = self.docs.get(&by).and_then(|d| d.from.as_ref());
        let behind = trip.behind;
        if trip.alone || !(behind || from.is_none_or(|f| f.may_open())) {
            return None;
        }
        // It is whose the first one is, and comes to the front only from there.
        let of = self.docs.get(&by).map(|d| d.tab);
        let from = self.tabs.iter().position(|t| Some(t.id) == of);
        let from = from.unwrap_or(self.active);
        let (apart, owner) = self
            .tabs
            .get(from)
            .map_or((false, None), |t| (t.apart, t.owner));
        let is_seen = from == self.active && !behind;
        // After those that were opened from it before, so that they stand in that order.
        let more = self.tabs.iter().skip(from + 1);
        let more = more.take_while(|t| behind && of.is_some() && t.opener == of);
        let tab = self.new_tab(from + 1 + more.count());
        if let Some(t) = self.tabs.get_mut(tab) {
            (t.apart, t.owner) = (apart, owner);
            t.opener = of.filter(|_| behind);
        }
        let id = self.tabs.get(tab).map(|t| t.id);
        self.navigate(tab, trip);
        if is_seen {
            self.active = tab;
        } else if tab <= self.active {
            self.active += 1;
        }
        self.sync();
        id
    }

    /// Go somewhere from the page at the top because a page says so: itself, or one in it.
    pub(super) fn leave(&mut self, page: DocId, trip: Trip) {
        let tab = if trip.alone {
            self.may_go(page)
        } else {
            self.tab_of(page)
        };
        let Some(tab) = tab else { return };
        if self.is_leaving(tab) {
            return;
        }
        let going = self.tabs.get(tab).and_then(|t| t.loading.as_ref());
        if going.is_some_and(|l| l.doc == Some(page) && matches!(l.goal, Goal::Return { .. })) {
            // Its place in the history is there already, and is what it goes on from.
            self.commit(page);
        }
        self.navigate(tab, trip);
    }

    pub(super) fn go(
        &mut self,
        page: DocId,
        whom: Whom,
        address: &str,
        (replace, alone): (bool, bool),
        refers: Option<ReferrerPolicy>,
    ) {
        if let Some(at) = self.link_target(page, address) {
            let trip = Trip {
                alone,
                replace: replace || alone,
                refers,
                ..Trip::from_page(at, page)
            };
            self.send(whom, trip);
        }
    }

    /// Load a page again because it says so.
    pub(super) fn reload(&mut self, page: DocId) {
        if let Some(nest) = self.docs.get(&page).and_then(|d| d.inside) {
            return self.again(nest, page);
        }
        let Some(tab) = self.may_go(page) else { return };
        // Sending a form again is for the reader to decide.
        if self.entry_of(page).is_none_or(|e| e.post.is_some()) {
            return;
        }
        self.commit(page);
        if let Some(to) = self.tabs.get(tab).map(|t| t.pos) {
            self.show(tab, to);
            self.goes_alone(tab);
        }
        self.sync();
    }

    fn goes_alone(&mut self, tab: usize) {
        if let Some(l) = self.tabs.get_mut(tab).and_then(|t| t.loading.as_mut()) {
            l.alone = true;
        }
    }

    /// Go so many places back or forward because a page says so.
    pub(super) fn go_by(&mut self, page: DocId, by: i32) {
        if by == 0 {
            return self.reload(page);
        }
        let top = self.root_of(page);
        let Some(tab) = self.may_go(top) else { return };
        self.commit(top);
        self.settle(tab);
        let Some(t) = self.tabs.get(tab) else { return };
        let to = i64::try_from(t.pos).unwrap_or(0) + i64::from(by);
        // One in a frame goes where the frames were, and does not take away the page.
        let may = |to: &usize| {
            let e = t.history.get(*to);
            e.is_some_and(|e| top == page || e.doc == top)
        };
        if let Some(to) = usize::try_from(to).ok().filter(may) {
            self.show(tab, to);
            self.goes_alone(tab);
            self.sync();
        }
    }

    /// Tell the page that a tab shows which of its places the history is at.
    pub(super) fn travel(&mut self, tab: usize) {
        let Some(e) = self.tabs.get(tab).and_then(|t| t.history.get(t.pos)) else {
            return;
        };
        let address = address_of(&e.at).and_then(|a| UrlText::new(a).ok());
        self.tell_places(tab, e.doc);
        let Some(e) = self.tabs.get(tab).and_then(|t| t.history.get(t.pos)) else {
            return;
        };
        let from = self.docs.get(&e.doc).and_then(|d| d.from.as_ref());
        if let (Some(from), Location::Web(url)) = (from, &e.at.loc) {
            from.is_at(url);
        }
        if let Some(address) = address {
            self.pages.tell(ToPage::Travel {
                page: e.doc.page(),
                address,
                mark: e.mark,
            });
        }
    }

    /// Tell a page where it is in the history. How many places it has made itself it is told, and
    /// of the others only whether there are any: that is what a page goes by that has a way back
    /// of its own, and how far the reader has come from is nobody's business.
    pub(super) fn tell_places(&mut self, tab: usize, doc: DocId) {
        let Some(d) = self.docs.get(&doc) else { return };
        let own = d.from.as_ref().and_then(|f| f.origin());
        let Some(t) = self.tabs.get(tab) else { return };
        // Of one that is on its way there is no place yet.
        let top = self.root_of(doc);
        let loading = t.loading.as_ref().filter(|l| l.doc == Some(top));
        let (at, comes) = match loading.map(|l| &l.goal) {
            Some(Goal::Go { replace, .. }) => (t.pos + usize::from(!replace), true),
            Some(Goal::Return { to }) => (*to, false),
            _ => (t.pos, false),
        };
        // `None` is of nobody, and `Some` says whether it is the page's own.
        let whose = |e: &Entry| match &e.at.loc {
            Location::About(_) => None,
            Location::File(_) => Some(own.is_none()),
            Location::Web(url) => {
                let of = Url::parse(url).map(|u| Origin::from_url(&u).serialize());
                Some(own.is_some() && of == own)
            }
        };
        let (mut before, mut all, mut last) = (0u32, 0u32, None);
        let places = t.history.len().max(at + 1);
        for (i, e) in (0..places).map(|i| (i, t.history.get(i))) {
            let is = if i == at {
                Some(true)
            } else {
                e.and_then(whose)
            };
            if i == at {
                before = all;
            }
            // What was after the place that a page goes on from is gone when that has come.
            if is.is_some() && (is == Some(true) || last != is) && !(comes && i > at) {
                all += 1;
            }
            last = is.or(last);
        }
        let page = doc.page();
        self.pages.tell(ToPage::Places {
            page,
            at: before,
            all,
        });
    }

    /// A page says that it is at another address of its site.
    pub(super) fn moved(&mut self, page: DocId, to: &str, replace: bool, mark: u32, alone: bool) {
        let Some(old) = self.place_of(page) else {
            return;
        };
        let new = Target::web(to);
        let at = match &old.loc {
            Location::Web(url) => match px_net::browse::resolve(url, to) {
                Some(to) if may_be_at(url, &to) => Target::web(&to),
                _ => return,
            },
            // A file is one address, whatever it says.
            Location::File(_) => Target {
                loc: old.loc.clone(),
                fragment: new.fragment,
            },
            Location::About(_) => return,
        };
        if let Some((from, Location::Web(url))) = self
            .docs
            .get(&page)
            .and_then(|d| Some((d.from.as_ref()?, &at.loc)))
        {
            from.is_at(url);
        }
        if let Some(d) = self.docs.get_mut(&page).filter(|d| d.inside.is_some()) {
            // One that is written in another stays without an address.
            d.at = d.at.take().map(|_| at.clone());
            if let Some(nest) = d.inside {
                self.stays_at(nest, &at);
            }
            return;
        }
        let Some(tab) = self.tab_of(page) else { return };
        let Some(t) = self.tabs.get_mut(tab) else {
            return;
        };
        let apart = t.apart;
        let shown = t.doc == Some(page) && t.history.get(t.pos).is_some_and(|e| e.doc == page);
        let going = t.loading.as_ref().is_some_and(|l| l.doc != Some(page));
        let comes = |l: &&mut Loading| {
            l.doc == Some(page) && matches!(l.goal, Goal::Go { .. } | Goal::Return { .. })
        };
        let more = t.loading.as_mut().filter(comes).map(|l| &mut l.more);
        if let Some(more) = more.filter(|m| !replace && m.len() < LONGEST) {
            // It takes its place when the page does.
            more.push(Entry {
                at,
                scroll: Scrolled::default(),
                doc: page,
                post: None,
                warned: false,
                seen: true,
                mark: Some(mark),
                passed: alone,
                frames: super::within::Frames::default(),
            });
        } else if replace || !shown || going {
            if let Some(d) = self.docs.get_mut(&page) {
                let is_first = t.loading.as_ref().is_none_or(|l| l.more.is_empty());
                d.ended.take_if(|_| is_first);
            }
            if let Some(e) = self.entry_of(page) {
                e.at = at;
                e.mark = Some(mark);
                e.post = None;
            }
        } else if let Some(here) = t.history.get_mut(t.pos) {
            here.passed |= alone;
            let entry = Entry {
                at,
                scroll: here.scroll.clone(),
                doc: page,
                post: None,
                warned: false,
                seen: true,
                mark: Some(mark),
                passed: false,
                frames: here.frames.clone(),
            };
            t.put(entry, false);
            let visited = match (self.place_of(page), self.docs.get(&page)) {
                (Some(at), Some(d)) if !alone && !apart => Some((at.loc, d.title.clone())),
                _ => None,
            };
            if let Some((Location::Web(url), title)) = visited {
                self.shared.library().visit(&self.net, &url, &title);
            }
        }
        self.sync();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_only_at_addresses_of_its_own() {
        let at = "https://a.example/x?y";
        assert!(may_be_at(at, "https://a.example/other#z"));
        for no in [
            "https://b.example/x",
            "http://a.example/x",
            "https://a.example:8443/x",
            "https://bank@a.example/x",
            "about:blank",
            "nonsense",
        ] {
            assert!(!may_be_at(at, no), "{no}");
        }
    }
}
