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

use px_ipc::page::{ToPage, UrlText};
use px_websec::origin::{Origin, Url};
use px_websec::reference::file_url;

use super::pages::DocId;
use super::{Entry, Goal, Shell, Trip};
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
fn address_of(at: &Target) -> Option<String> {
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
    fn tab_of(&self, page: DocId) -> Option<usize> {
        self.tabs.iter().position(|t| {
            t.doc == Some(page) || t.loading.as_ref().is_some_and(|l| l.doc == Some(page))
        })
    }

    /// The history entry of a page that is in a tab.
    fn entry_of(&mut self, page: DocId) -> Option<&mut Entry> {
        let tab = self.tab_of(page)?;
        let t = self.tabs.get_mut(tab)?;
        match t.loading.as_mut().filter(|l| l.doc == Some(page)) {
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
        let ended = self.docs.get(&page)?.ended.clone();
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

    /// Whether a page that does something by itself is not getting in the way.
    fn may_go(&self, page: DocId) -> Option<usize> {
        let tab = self.tab_of(page)?;
        let going = self.tabs.get(tab)?.loading.as_ref();
        going
            .is_none_or(|l| l.alone || l.doc == Some(page))
            .then_some(tab)
    }

    /// Go somewhere because a page says so.
    pub(super) fn leave(&mut self, trip: Trip) {
        let Some(page) = trip.by else { return };
        let tab = if trip.alone {
            self.may_go(page)
        } else {
            self.tab_of(page)
        };
        let Some(tab) = tab else { return };
        let going = self.tabs.get(tab).and_then(|t| t.loading.as_ref());
        if going.is_some_and(|l| l.doc == Some(page) && matches!(l.goal, Goal::Return { .. })) {
            // Its place in the history is there already, and is what it goes on from.
            self.commit(page);
        }
        self.navigate(tab, trip);
    }

    pub(super) fn go(&mut self, page: DocId, address: &str, replace: bool, alone: bool) {
        if let Some(at) = self.link_target(page, address) {
            self.leave(Trip {
                alone,
                replace: replace || alone,
                ..Trip::from_page(at, page)
            });
        }
    }

    /// Load a page again because it says so.
    pub(super) fn reload(&mut self, page: DocId) {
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
        let Some(tab) = self.may_go(page) else { return };
        self.commit(page);
        let Some(t) = self.tabs.get(tab) else { return };
        let to = i64::try_from(t.pos).unwrap_or(0) + i64::from(by);
        if let Some(to) = usize::try_from(to).ok().filter(|to| *to < t.history.len()) {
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
        if let Some(address) = address {
            self.pages.tell(ToPage::Travel {
                page: e.doc.page(),
                address,
                mark: e.mark,
            });
        }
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
        let Some(tab) = self.tab_of(page) else { return };
        let Some(t) = self.tabs.get_mut(tab) else {
            return;
        };
        let shown = t.doc == Some(page) && t.history.get(t.pos).is_some_and(|e| e.doc == page);
        let going = t.loading.as_ref().filter(|l| l.doc != Some(page));
        if replace || !shown || going.is_some() {
            if let Some(d) = self.docs.get_mut(&page) {
                d.ended = None;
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
            };
            t.put(entry, false);
            let visited = match (self.place_of(page), self.docs.get(&page)) {
                (Some(at), Some(d)) if !alone => Some((at.loc, d.title.clone())),
                _ => None,
            };
            if let Some((Location::Web(url), title)) = visited {
                self.library.visit(&self.net, &url, &title);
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
