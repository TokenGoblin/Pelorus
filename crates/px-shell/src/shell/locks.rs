//! Which page of a site has which of its locks (`navigator.locks`, ADR 099).
//!
//! The pages that share them are those that share what the site keeps, which the window
//! works out from who answered. A lock ends with the page that has it, however that ends,
//! so none is lost to a page that is not there.

use std::collections::HashMap;

use px_ipc::page::{LockThere, LockWish, ShortText, ToPage};

use super::Shell;
use super::pages::DocId;
use super::shared::Sites;

/// How many a page waits for or has at once. No page of ours asks for more.
const MOST: usize = 1000;

/// How many a page is told of at once.
const MOST_TOLD: usize = 200;

/// What the pages of a site keep things by, together.
type Place = (String, String);

/// Who is told of which that they have it, or have it not.
pub(super) type Told = Vec<(DocId, u32, bool)>;

struct Claim {
    doc: DocId,
    number: u32,
    name: ShortText,
    shared: bool,
    held: bool,
}

/// See the module documentation. Each place has them in the order in which they were asked
/// for.
#[derive(Default)]
pub(super) struct Locks {
    places: HashMap<Place, Vec<Claim>>,
}

/// Give this lock to those whose turn it is.
fn settle(all: &mut [Claim], name: &ShortText, told: &mut Told) {
    let same = |c: &&Claim| c.name == *name && c.held;
    let mut any = all.iter().any(|c| same(&c));
    let mut alone = all.iter().any(|c| same(&c) && !c.shared);
    for c in all.iter_mut().filter(|c| c.name == *name && !c.held) {
        if alone || (any && !c.shared) {
            return;
        }
        c.held = true;
        any = true;
        alone = !c.shared;
        told.push((c.doc, c.number, true));
    }
}

impl Locks {
    fn ask(&mut self, at: Place, mut claim: Claim, wish: LockWish) -> Told {
        let all = self.places.entry(at).or_default();
        let own = || all.iter().filter(|c| c.doc == claim.doc);
        if own().any(|c| c.number == claim.number) {
            return Told::new();
        }
        let refused = vec![(claim.doc, claim.number, false)];
        if own().count() >= MOST {
            return refused;
        }
        let name = claim.name.clone();
        let mut told = Told::new();
        match wish {
            LockWish::Wait => all.push(claim),
            LockWish::IfFree => {
                let shares = |c: &Claim| c.held && c.shared && claim.shared;
                if all.iter().any(|c| c.name == name && !shares(c)) {
                    return refused;
                }
                all.push(claim);
            }
            LockWish::Take => {
                all.retain(|c| {
                    let loses = c.held && c.name == name;
                    if loses {
                        told.push((c.doc, c.number, false));
                    }
                    !loses
                });
                claim.shared = false;
                claim.held = true;
                told.push((claim.doc, claim.number, true));
                all.insert(0, claim);
            }
        }
        settle(all, &name, &mut told);
        told
    }

    fn end(&mut self, at: &Place, doc: DocId, number: u32) -> Told {
        let mut told = Told::new();
        let Some(all) = self.places.get_mut(at) else {
            return told;
        };
        let is_it = |c: &Claim| c.doc == doc && c.number == number;
        if let Some(i) = all.iter().position(is_it) {
            let c = all.remove(i);
            settle(all, &c.name, &mut told);
        }
        if all.is_empty() {
            self.places.remove(at);
        }
        told
    }

    /// A page is gone, and all that it had and waited for.
    pub(super) fn gone(&mut self, doc: DocId) -> Told {
        let mut told = Told::new();
        self.places.retain(|_, all| {
            let own = all.iter().filter(|c| c.doc == doc);
            let names: Vec<ShortText> = own.map(|c| c.name.clone()).collect();
            all.retain(|c| c.doc != doc);
            for name in names {
                settle(all, &name, &mut told);
            }
            !all.is_empty()
        });
        told
    }

    /// Whether a page has one or waits for one.
    fn has(&self, doc: DocId) -> bool {
        self.places.values().flatten().any(|c| c.doc == doc)
    }

    fn there(&self, at: &Place) -> Vec<LockThere> {
        let all = self.places.get(at).map_or(&[][..], Vec::as_slice);
        let mut whose: Vec<DocId> = all.iter().map(|c| c.doc).collect();
        whose.sort_unstable();
        whose.dedup();
        let number = |d| whose.binary_search(&d).unwrap_or_default();
        let told = all.iter().take(MOST_TOLD).map(|c| LockThere {
            name: c.name.clone(),
            shared: c.shared,
            held: c.held,
            whose: number(c.doc) as u32,
        });
        told.collect()
    }
}

impl Shell {
    fn tell_locked(&mut self, sites: &Sites, told: Told) {
        for (doc, number, got) in told {
            let page = doc.page();
            self.tell_page(sites, doc, ToPage::Locked { page, number, got });
        }
    }

    fn lock_place(&self, doc: DocId) -> Option<Place> {
        Some(self.docs.get(&doc)?.keeper.as_ref()?.place())
    }

    pub(super) fn lock(
        &mut self,
        doc: DocId,
        number: u32,
        (name, shared): (ShortText, bool),
        wish: LockWish,
    ) {
        let claim = Claim {
            doc,
            number,
            name,
            shared,
            held: false,
        };
        let at = self.lock_place(doc);
        self.with_sites(|s, sites| {
            let told = match at {
                Some(at) => sites.locks.ask(at, claim, wish),
                // A page of no site shares nothing.
                None => vec![(doc, number, false)],
            };
            s.tell_locked(sites, told);
        });
    }

    pub(super) fn unlock(&mut self, doc: DocId, number: u32) {
        if let Some(at) = self.lock_place(doc) {
            self.with_sites(|s, sites| {
                let told = sites.locks.end(&at, doc, number);
                s.tell_locked(sites, told);
            });
        }
    }

    pub(super) fn tell_of_locks(&mut self, doc: DocId) {
        let at = self.lock_place(doc);
        let there = |sites: &Sites| Some(sites.locks.there(at.as_ref()?));
        let all = self.with_sites(|_, sites| there(sites)).unwrap_or_default();
        let page = doc.page();
        self.pages.tell(ToPage::Locks { page, all });
    }

    /// A page is gone, and what it had of its site's.
    pub(super) fn is_gone_from_site(&mut self, doc: DocId) {
        self.with_sites(|s, sites| {
            let told = sites.gone(doc);
            s.tell_locked(sites, told);
        });
    }

    /// Whether this page or one in it has a lock or waits for one: no other page is to wait
    /// for one that is put aside.
    pub(super) fn has_locks(&mut self, doc: DocId) -> bool {
        let tree = self.tree_of(doc);
        self.with_sites(|_, sites| tree.into_iter().any(|d| sites.locks.has(d)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at() -> Place {
        ("https://a.test".into(), "https://a.test".into())
    }

    fn claim(doc: u64, number: u32, name: &str, shared: bool) -> Claim {
        Claim {
            doc: DocId(doc),
            number,
            name: ShortText::truncated(name.into()),
            shared,
            held: false,
        }
    }

    fn all(told: Told) -> Vec<(u64, u32, bool)> {
        told.into_iter().map(|(d, n, got)| (d.0, n, got)).collect()
    }

    #[test]
    fn each_has_its_turn_and_those_that_share_have_it_together() {
        let mut l = Locks::default();
        let ask = |l: &mut Locks, c, wish| all(l.ask(at(), c, wish));
        let wait = LockWish::Wait;
        assert_eq!(ask(&mut l, claim(1, 1, "a", false), wait), [(1, 1, true)]);
        assert_eq!(ask(&mut l, claim(2, 1, "a", true), wait), []);
        assert_eq!(ask(&mut l, claim(3, 1, "a", true), wait), []);
        assert_eq!(ask(&mut l, claim(1, 2, "a", false), wait), []);
        assert_eq!(ask(&mut l, claim(2, 2, "a", true), wait), []);
        assert_eq!(ask(&mut l, claim(2, 3, "b", false), wait), [(2, 3, true)]);
        // The same twice, and one that is not to wait.
        assert_eq!(ask(&mut l, claim(2, 3, "a", false), wait), []);
        let now = LockWish::IfFree;
        assert_eq!(ask(&mut l, claim(3, 9, "b", true), now), [(3, 9, false)]);
        assert_eq!(ask(&mut l, claim(3, 8, "c", true), now), [(3, 8, true)]);
        assert_eq!(ask(&mut l, claim(1, 8, "c", true), now), [(1, 8, true)]);
        let there = l.there(&at());
        assert_eq!(there.iter().filter(|t| t.held).count(), 4);
        assert_eq!(there.iter().map(|t| t.whose).max(), Some(2));

        let shared = [(2, 1, true), (3, 1, true)];
        assert_eq!(all(l.end(&at(), DocId(1), 1)), shared);
        assert_eq!(all(l.end(&at(), DocId(2), 1)), []);
        // A page goes, and the next one has it.
        assert_eq!(all(l.gone(DocId(3))), [(1, 2, true)]);
        assert_eq!(all(l.end(&at(), DocId(1), 2)), [(2, 2, true)]);
        assert!(l.has(DocId(1)) && !l.has(DocId(3)));
        l.gone(DocId(1));
        l.gone(DocId(2));
        assert!(l.places.is_empty());
    }

    #[test]
    fn one_that_takes_a_lock_has_it_at_once() {
        let mut l = Locks::default();
        l.ask(at(), claim(1, 1, "a", true), LockWish::Wait);
        l.ask(at(), claim(2, 1, "a", true), LockWish::Wait);
        l.ask(at(), claim(3, 1, "a", false), LockWish::Wait);
        let took = l.ask(at(), claim(4, 1, "a", false), LockWish::Take);
        assert_eq!(all(took), [(1, 1, false), (2, 1, false), (4, 1, true)]);
        // The first says that it is done, too late.
        assert_eq!(all(l.end(&at(), DocId(1), 1)), []);
        assert_eq!(all(l.end(&at(), DocId(4), 1)), [(3, 1, true)]);
        // In another place it is another lock.
        let there = ("https://b.test".into(), "https://a.test".into());
        let other = l.ask(there, claim(5, 1, "a", false), LockWish::Wait);
        assert_eq!(all(other), [(5, 1, true)]);
    }

    #[test]
    fn a_page_has_so_many_and_no_more() {
        let mut l = Locks::default();
        for n in 0..1000 {
            l.ask(at(), claim(1, n, "a", false), LockWish::Wait);
        }
        let more = l.ask(at(), claim(1, 1000, "b", false), LockWish::Wait);
        assert_eq!(all(more), [(1, 1000, false)]);
        assert_eq!(l.there(&at()).len(), MOST_TOLD);
    }
}
