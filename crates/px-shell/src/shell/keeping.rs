//! What the scripts of sites keep (`localStorage` and `sessionStorage`).
//!
//! It is here for as long as a window is open and is written nowhere. A page has a copy
//! of what its origin keeps, which the window works out from who answered and not from
//! what the page says. Pages change what is here one after the other, and each hears of
//! what the others did in the same order.

use std::collections::HashMap;

use px_ipc::page::{Keep, MAX_BODY_BYTES, NeedId, Raw, ShortText, Store, ToPage, UrlText};
use px_ui::tabs::TabId;
use px_websec::storage::{Area, Change};

use super::Shell;
use super::pages::DocId;
use super::shared::Sites;

/// The most that all sites together keep; those that were used least lately go first.
const MOST: usize = 64 << 20;

/// What a page keeps things by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Keeper {
    tab: TabId,
    /// The origin of the page at the top of the tab, which is its own unless it is in a
    /// frame.
    top: String,
    origin: String,
}

impl Keeper {
    /// Where all pages of the site here keep things.
    pub(super) fn place(&self) -> (String, String) {
        (self.top.clone(), self.origin.clone())
    }
}

/// Where an area is: by the page at the top and the origin (invariant 2), and by the tab
/// where it is the tab's.
type At = (Option<TabId>, String, String);

/// An area, and when it was last used.
#[derive(Default)]
struct Shelf {
    area: Area,
    used: u64,
}

/// See the module documentation.
#[derive(Default)]
pub(super) struct Kept {
    shelves: HashMap<At, Shelf>,
    uses: u64,
}

fn place(store: Store, who: &Keeper) -> At {
    let tab = (store == Store::Tab).then_some(who.tab);
    (tab, who.top.clone(), who.origin.clone())
}

fn change_of(change: &Keep) -> Change {
    let text = |t: &px_ipc::page::ItemText| t.as_str().to_owned();
    match change {
        Keep::Set { name, value } => Change::Set {
            name: text(name),
            value: text(value),
        },
        Keep::Remove { name } => Change::Remove { name: text(name) },
        Keep::Clear => Change::Clear,
    }
}

impl Kept {
    /// Both areas, as a page is told of them.
    fn of(&mut self, who: &Keeper) -> Vec<u8> {
        self.uses += 1;
        let mut out = Vec::new();
        for store in [Store::Tab, Store::Site] {
            match self.shelves.get_mut(&place(store, who)) {
                Some(s) => {
                    s.used = self.uses;
                    s.area.to_bytes(&mut out);
                }
                None => Area::default().to_bytes(&mut out),
            }
        }
        out
    }

    /// Do it. Returns whether anything is another than before.
    fn apply(&mut self, store: Store, who: &Keeper, change: &Change) -> bool {
        self.uses += 1;
        let at = place(store, who);
        let shelf = self.shelves.entry(at.clone()).or_default();
        shelf.used = self.uses;
        let any = shelf.area.apply(change);
        if shelf.area.is_empty() {
            self.shelves.remove(&at);
        }
        any
    }

    /// Make room, but not in what `in_use` says is used now.
    fn make_room(&mut self, in_use: impl Fn(&str) -> bool) {
        let mut all: usize = self.shelves.values().map(|s| s.area.bytes()).sum();
        while all > MOST {
            let free = self.shelves.iter().filter(|(at, _)| !in_use(&at.2));
            let Some(oldest) = free.min_by_key(|(_, s)| s.used).map(|(at, _)| at.clone()) else {
                return;
            };
            all -= self.shelves.remove(&oldest).map_or(0, |s| s.area.bytes());
        }
    }

    /// A tab is gone, and what was only its own.
    pub(super) fn forget_tab(&mut self, tab: TabId) {
        self.shelves.retain(|(of, _, _), _| *of != Some(tab));
    }

    #[cfg(feature = "testing")]
    pub(super) fn len(&self) -> usize {
        self.shelves.len()
    }
}

/// The other open pages that have to do with what `who` keeps there, in every window.
fn others(sites: &Sites, doc: DocId, store: Store, who: &Keeper) -> Vec<DocId> {
    let here = place(store, who);
    let same = |(id, (_, k)): (&DocId, &(u64, Keeper))| {
        (*id != doc && place(store, k) == here).then_some(*id)
    };
    sites.pages.iter().filter_map(same).collect()
}

impl Shell {
    /// Give a page what its scripts have kept.
    pub(super) fn give_kept(&mut self, doc: DocId, need: NeedId) {
        let of = |d: DocId| self.docs.get(&d)?.from.as_ref()?.origin();
        let (top, origin) = (of(self.root_of(doc)), of(doc));
        let Some(d) = self.docs.get_mut(&doc) else {
            return;
        };
        // What tabs that programs opened keep is for them alone.
        let apart = self.tabs.iter().any(|t| t.id == d.tab && t.apart);
        let top = top.map(|t| if apart { format!("apart {t}") } else { t });
        // One in a sandbox keeps nothing, and neither does what is in it.
        d.keeper = top.zip(origin).map(|(top, origin)| Keeper {
            tab: d.tab,
            top,
            origin,
        });
        let keeper = d.keeper.clone();
        self.with_sites(|s, sites| {
            s.has_keeper(sites, doc, keeper.as_ref());
            let all = keeper.map(|who| sites.kept.of(&who));
            s.give(doc, need, all);
        });
    }

    /// A script of a page keeps something, or does not any more.
    pub(super) fn keep(&mut self, doc: DocId, store: Store, change: Keep) {
        let Some(who) = self.docs.get(&doc).and_then(|d| d.keeper.clone()) else {
            return;
        };
        let by = self.address_of(doc).unwrap_or_default();
        let by = UrlText::truncated(by);
        self.with_sites(|s, sites| {
            let any = sites.kept.apply(store, &who, &change_of(&change));
            let page = doc.page();
            s.pages.tell(ToPage::HadItsTurn { page, store });
            if !any {
                return;
            }
            let pages = &sites.pages;
            sites
                .kept
                .make_room(|origin| pages.values().any(|(_, k)| k.origin == origin));
            for id in others(sites, doc, store, &who) {
                let word = ToPage::Kept {
                    page: id.page(),
                    store,
                    change: change.clone(),
                    by: by.clone(),
                };
                s.tell_page(sites, id, word);
            }
        });
    }

    /// Tell every other open page of the site this. They are those that share what the site
    /// keeps, so a page in two sites is told apart here too.
    pub(super) fn broadcast(&mut self, doc: DocId, name: &ShortText, data: &Raw<MAX_BODY_BYTES>) {
        let Some(who) = self.docs.get(&doc).and_then(|d| d.keeper.clone()) else {
            return;
        };
        self.with_sites(|s, sites| {
            for id in others(sites, doc, Store::Site, &who) {
                let word = ToPage::Broadcast {
                    page: id.page(),
                    name: name.clone(),
                    data: data.clone(),
                };
                s.tell_page(sites, id, word);
            }
        });
    }

    /// How many places something is kept in.
    #[cfg(feature = "testing")]
    #[must_use]
    pub fn kept_places(&mut self) -> usize {
        self.with_sites(|_, sites| sites.kept.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(name: &str, bytes: usize) -> Change {
        Change::Set {
            name: name.into(),
            value: "x".repeat(bytes),
        }
    }

    fn keeper(tab: u64, origin: &str) -> Keeper {
        Keeper {
            tab: TabId(tab),
            top: origin.into(),
            origin: origin.into(),
        }
    }

    #[test]
    fn those_used_least_lately_make_room() {
        let mut k = Kept::default();
        let who = |n: usize| keeper(1, &format!("https://{n}.test"));
        for n in 0..20 {
            assert!(k.apply(Store::Site, &who(n), &set("a", (2 << 20) - 1)));
            assert!(k.apply(Store::Site, &who(n), &set("b", (2 << 20) - 1)));
            // The first is looked at now and then, and the second is open.
            let _ = k.of(&who(0));
            k.make_room(|o| o == who(1).origin);
        }
        let has = |n: usize| k.shelves.contains_key(&place(Store::Site, &who(n)));
        assert!(has(0) && has(1) && has(19));
        assert!(!has(2) && !has(3));
        assert_eq!(k.shelves.len(), 15);
    }

    #[test]
    fn what_is_a_tabs_goes_with_it() {
        let mut k = Kept::default();
        let who = |tab| keeper(tab, "https://a.test");
        for tab in [1, 2] {
            k.apply(Store::Tab, &who(tab), &set("t", 1));
        }
        k.apply(Store::Site, &who(1), &set("s", 1));
        k.forget_tab(TabId(1));
        assert_eq!(k.shelves.len(), 2);
        let empty = Kept::default().of(&who(1));
        assert_ne!(k.of(&who(1)), empty);
        k.apply(Store::Site, &who(2), &Change::Clear);
        assert_eq!(k.of(&who(1)), empty);
        assert_eq!(k.shelves.len(), 1, "nothing is kept of what is empty");
    }
}
