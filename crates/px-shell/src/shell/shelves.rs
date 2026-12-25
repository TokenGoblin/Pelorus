//! The databases that the scripts of sites keep (`indexedDB`, ADR 084).
//!
//! They are here for as long as a window is open and are written nowhere, each by the page
//! at the top and the origin, as the rest of what sites keep is ([`super::keeping`]). A page
//! that opens one gets all of it and works with that. What it does to it comes here, is done
//! here too, and is told to every other page that has it, so all of them have the same.

use std::collections::{HashMap, HashSet};

use px_ipc::page::{MAX_BODY_BYTES, Raw, Shelved, ShortText, ToPage};
use px_websec::shelf::{self, Base, MAX_BASES, Step};

use super::Shell;
use super::pages::DocId;
use super::shared::Sites;

/// The most that all sites together keep in them, and one of them.
const MOST: usize = 128 << 20;
const MOST_OF_ONE: usize = 64 << 20;

/// How much goes to a page in one message, unless one record is more.
const PIECE: usize = 1 << 20;

/// The origin of the page at the top of the tab, and of the page itself (invariant 2).
type Place = (String, String);

#[derive(Default)]
struct Case {
    base: Base,
    used: u64,
    /// The pages that have it.
    pages: HashSet<DocId>,
}

/// See the module documentation.
#[derive(Default)]
pub(super) struct Shelves {
    all: HashMap<Place, HashMap<String, Case>>,
    uses: u64,
}

impl Shelves {
    fn bytes_at(&self, place: &Place) -> usize {
        let all = self.all.get(place).into_iter().flat_map(HashMap::values);
        all.map(|c| c.base.bytes()).sum()
    }

    fn bytes(&self) -> usize {
        let all = self.all.values().flat_map(HashMap::values);
        all.map(|c| c.base.bytes()).sum()
    }

    /// A page is not there any more. What nobody has and holds nothing need not be here
    /// then.
    pub(super) fn gone(&mut self, page: DocId) {
        for bases in self.all.values_mut() {
            for case in bases.values_mut() {
                case.pages.remove(&page);
            }
            bases.retain(|_, c| !c.base.is_none() || !c.pages.is_empty());
        }
        self.all.retain(|_, bases| !bases.is_empty());
    }

    /// The one that was used least lately of those that no page has, at `place` or anywhere.
    fn idle(&self, place: Option<&Place>) -> Option<(Place, String)> {
        let there = self
            .all
            .iter()
            .filter(|(p, _)| place.is_none_or(|q| q == *p));
        let all = there.flat_map(|(p, bases)| bases.iter().map(move |(n, c)| (p, n, c)));
        let idle = all.filter(|(_, _, c)| c.pages.is_empty());
        let oldest = idle.min_by_key(|(_, _, c)| c.used)?;
        Some((oldest.0.clone(), oldest.1.clone()))
    }

    fn remove(&mut self, place: &Place, name: &str) -> Option<Case> {
        self.all.get_mut(place)?.remove(name)
    }

    /// A page wants this one: all that is in it. `None` when the site has too many.
    fn open(&mut self, place: &Place, name: &str, page: DocId) -> Option<Vec<Vec<u8>>> {
        self.uses += 1;
        let bases = self.all.entry(place.clone()).or_default();
        if !bases.contains_key(name) && bases.len() >= MAX_BASES {
            let (place, idle) = self.idle(Some(place))?;
            self.remove(&place, &idle);
        }
        let bases = self.all.entry(place.clone()).or_default();
        let case = bases.entry(name.to_owned()).or_default();
        case.used = self.uses;
        case.pages.insert(page);
        Some(shelf::in_pieces(case.base.steps(), PIECE))
    }

    /// Do what a page did. Returns the other pages that have it, or `None` when it is not
    /// to be kept and is gone.
    fn apply(
        &mut self,
        place: &Place,
        name: &str,
        page: DocId,
        steps: Vec<Step>,
    ) -> Option<Vec<DocId>> {
        self.uses += 1;
        let case = self.all.get_mut(place)?.get_mut(name)?;
        if !case.pages.contains(&page) {
            return Some(Vec::new());
        }
        case.used = self.uses;
        let fits = steps.into_iter().all(|step| case.base.apply(step));
        let others = case.pages.iter().copied().filter(|d| *d != page);
        let others = others.collect();
        if !fits {
            return None;
        }
        while self.bytes_at(place) > MOST_OF_ONE {
            let (place, idle) = self.idle(Some(place))?;
            self.remove(&place, &idle);
        }
        while self.bytes() > MOST {
            let (place, idle) = self.idle(None)?;
            self.remove(&place, &idle);
        }
        Some(others)
    }
}

impl Shell {
    fn shelves_of(&self, doc: DocId) -> Option<Place> {
        self.docs.get(&doc)?.keeper.as_ref().map(|k| k.place())
    }

    fn tell_of(
        &mut self,
        sites: &Sites,
        doc: DocId,
        (name, why): (&ShortText, Shelved),
        steps: Vec<Vec<u8>>,
    ) {
        let mut left = steps.len();
        for steps in steps {
            left -= 1;
            let Ok(steps) = Raw::new(steps) else { continue };
            let word = ToPage::Shelf {
                page: doc.page(),
                name: name.clone(),
                why,
                steps,
                last: left == 0,
            };
            self.tell_page(sites, doc, word);
        }
    }

    /// A page wants all that is in a database of its site.
    pub(super) fn give_shelf(&mut self, doc: DocId, name: ShortText) {
        let Some(place) = self.shelves_of(doc) else {
            return;
        };
        self.with_sites(|s, sites| {
            let all = sites.shelves.open(&place, name.as_str(), doc);
            // With too many it finds nothing in it, and what it does is not kept.
            let all = all.unwrap_or_else(|| shelf::in_pieces(Base::default().steps(), PIECE));
            s.tell_of(sites, doc, (&name, Shelved::Whole), all);
        });
    }

    /// A script of a page did this to one.
    pub(super) fn shelve(
        &mut self,
        doc: DocId,
        name: ShortText,
        steps: &Raw<MAX_BODY_BYTES>,
        last: bool,
    ) {
        let Some(place) = self.shelves_of(doc) else {
            return;
        };
        // What is no list of steps does nothing.
        let list = shelf::from_bytes(steps.as_slice()).unwrap_or_default();
        self.with_sites(|s, sites| {
            let told = sites.shelves.apply(&place, name.as_str(), doc, list);
            if last {
                s.tell_of(sites, doc, (&name, Shelved::Yours), vec![Vec::new()]);
            }
            if let Some(others) = told {
                for other in others {
                    let word = ToPage::Shelf {
                        page: other.page(),
                        name: name.clone(),
                        why: Shelved::Others,
                        steps: steps.clone(),
                        last: true,
                    };
                    s.tell_page(sites, other, word);
                }
                return;
            }
            // There is no room for it: everyone has it no more.
            let gone = sites.shelves.remove(&place, name.as_str());
            let mut pages = gone.map(|c| c.pages).unwrap_or_default();
            pages.insert(doc);
            for page in pages {
                let steps = shelf::in_pieces([Step::Gone], PIECE);
                s.tell_of(sites, page, (&name, Shelved::Others), steps);
            }
        });
    }

    /// How many databases there are.
    #[cfg(feature = "testing")]
    #[must_use]
    pub fn shelves(&mut self) -> usize {
        self.with_sites(|_, sites| {
            let all = sites.shelves.all.values().flat_map(HashMap::values);
            all.filter(|c| !c.base.is_none()).count()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(n: usize) -> Place {
        (format!("https://{n}.test"), format!("https://{n}.test"))
    }

    fn put(key: u8, bytes: usize) -> Vec<Step> {
        let shape = Step::Shape {
            version: 1,
            shape: Vec::new(),
        };
        let (store, record) = (1, vec![0; bytes]);
        let key = vec![key];
        vec![shape, Step::Put { store, key, record }]
    }

    fn fill(s: &mut Shelves, place: &Place, name: &str, page: DocId, megabytes: u8) -> bool {
        assert!(s.open(place, name, page).is_some());
        let mut all = 0..megabytes;
        all.all(|k| s.apply(place, name, page, put(k, 1 << 20)).is_some())
    }

    #[test]
    fn those_that_nobody_has_make_room() {
        let mut s = Shelves::default();
        for n in 0..9 {
            let page = DocId(n as u64 + 1);
            assert!(fill(&mut s, &place(n), "a", page, 20), "{n}");
            // The first stays open.
            if page != DocId(1) {
                s.gone(page);
            }
        }
        let has = |n: usize| s.all.get(&place(n)).is_some_and(|b| b.contains_key("a"));
        assert!(has(0) && has(8) && has(7));
        assert!(!has(1) && !has(2));
        assert!(s.bytes() <= MOST);
    }

    #[test]
    fn a_site_has_only_so_much_itself() {
        let mut s = Shelves::default();
        let (here, page) = (place(1), DocId(1));
        for name in ["a", "b", "c"] {
            assert!(fill(&mut s, &here, name, page, 20));
        }
        assert!(!fill(&mut s, &here, "d", page, 20), "all are open");
        s.remove(&here, "d");
        s.gone(page);
        assert!(fill(&mut s, &here, "e", page, 20));
        assert!(!s.all[&here].contains_key("a"), "it was used least lately");
        assert!(s.all[&here].contains_key("c"));
    }

    #[test]
    fn a_site_has_only_so_many() {
        let mut s = Shelves::default();
        let (here, page) = (place(1), DocId(1));
        for n in 0..MAX_BASES {
            assert!(fill(&mut s, &here, &n.to_string(), page, 1));
        }
        assert!(s.open(&here, "more", page).is_none());
        assert!(s.apply(&here, "more", page, put(1, 1)).is_none());
        assert!(s.open(&place(2), "more", page).is_some());
        s.gone(page);
        assert!(s.open(&here, "more", page).is_some());
        assert!(!s.all[&here].contains_key("0"));
    }

    #[test]
    fn only_a_page_that_has_it_changes_it() {
        let mut s = Shelves::default();
        let here = place(1);
        assert!(fill(&mut s, &here, "a", DocId(1), 1));
        assert_eq!(
            s.apply(&here, "a", DocId(2), vec![Step::Gone]),
            Some(Vec::new())
        );
        assert_eq!(s.bytes_at(&here), s.bytes());
        assert!(s.bytes() > 1 << 20, "it is as it was");
        s.open(&here, "a", DocId(2));
        let others = s.apply(&here, "a", DocId(2), vec![Step::Gone]);
        assert_eq!(others, Some(vec![DocId(1)]));
        s.gone(DocId(1));
        s.gone(DocId(2));
        assert!(s.all.is_empty());
    }
}
