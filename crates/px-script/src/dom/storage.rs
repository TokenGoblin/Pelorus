//! `localStorage` and `sessionStorage` (HTML, "Web storage").
//!
//! Script is answered from a copy. What it changes is changed here at once and then where
//! all pages of the site have it, in the window ([`Ask::Keep`]), which puts the changes of
//! all of them in one order. It says when one of this page's has had its turn, and what
//! others did. What others do to an item that waits for its turn here came before that, so
//! it is nothing any more, and all copies come to be the same.

use std::collections::VecDeque;

use px_websec::storage::{Area, Change, Store};

use super::host::{self, Storage, rt};
use super::{Ask, H, Kind, Page, R, dom};

/// An area as this page has it.
#[derive(Clone, Debug, Default)]
struct Copied {
    area: Area,
    /// The items that this page changed and that have not had their turn; `None` for all
    /// at once.
    waiting: VecDeque<Option<String>>,
}

/// What a page has of its site's storage.
#[derive(Clone, Debug, Default)]
pub struct Stores {
    tab: Copied,
    site: Copied,
}

impl Stores {
    #[must_use]
    pub fn new(tab: Area, site: Area) -> Stores {
        let copied = |area| Copied {
            area,
            waiting: VecDeque::new(),
        };
        Stores {
            tab: copied(tab),
            site: copied(site),
        }
    }

    fn of(&mut self, store: Store) -> &mut Copied {
        match store {
            Store::Tab => &mut self.tab,
            Store::Site => &mut self.site,
        }
    }

    /// Another page of the site did this. Returns the value that an item had, and whether
    /// anything is another than before.
    pub fn changed(&mut self, store: Store, change: &Change) -> (Option<String>, bool) {
        let copied = self.of(store);
        let old = change.name().and_then(|n| copied.area.get(n));
        let old = old.map(str::to_owned);
        let waits = |name: Option<&str>| {
            let mut all = copied.waiting.iter();
            all.any(|w| w.is_none() || w.as_deref() == name)
        };
        if waits(change.name()) {
            return (old, false);
        }
        if *change == Change::Clear && !copied.waiting.is_empty() {
            let before = copied.area.len();
            let waiting = &copied.waiting;
            let keep = |name: &str| waiting.iter().any(|w| w.as_deref() == Some(name));
            copied.area.retain(keep);
            return (None, copied.area.len() != before);
        }
        (old, copied.area.apply(change))
    }

    /// The oldest change of this page has had its turn.
    pub fn had_its_turn(&mut self, store: Store) {
        self.of(store).waiting.pop_front();
    }
}

fn which(this: H<Storage>) -> Store {
    match Kind::of(this.index()) {
        Some(Kind::TabStore) => Store::Tab,
        _ => Store::Site,
    }
}

impl Page {
    /// The object for one of the two. A page of no site has none.
    pub fn storage(&self, store: Store) -> R<H<Storage>> {
        if self.stores.is_none() {
            return dom("SecurityError", "a page like this one has no storage");
        }
        Ok(match store {
            Store::Tab => Kind::TabStore.only(),
            Store::Site => Kind::SiteStore.only(),
        })
    }

    fn area(&mut self, this: H<Storage>) -> R<&mut Copied> {
        let stores = self.stores.as_mut().ok_or(rt::HostError::Stale)?;
        Ok(stores.of(which(this)))
    }

    fn change_storage(&mut self, this: H<Storage>, change: Change) -> R<()> {
        let copied = self.area(this)?;
        if copied.area.apply(&change) {
            copied.waiting.push_back(change.name().map(str::to_owned));
            let store = which(this);
            self.ask(Ask::Keep { store, change });
        }
        Ok(())
    }
}

pub(crate) fn names(p: &mut Page, this: H<Storage>) -> R<Vec<String>> {
    Ok(p.area(this)?.area.names().map(str::to_owned).collect())
}

impl host::StorageHost for Page {
    fn length(&mut self, this: H<Storage>) -> R<u32> {
        Ok(u32::try_from(self.area(this)?.area.len()).unwrap_or(u32::MAX))
    }

    fn key(&mut self, this: H<Storage>, index: u32) -> R<Option<String>> {
        let area = &self.area(this)?.area;
        Ok(area.names().nth(index as usize).map(str::to_owned))
    }

    fn get_item(&mut self, this: H<Storage>, name: String) -> R<Option<String>> {
        Ok(self.area(this)?.area.get(&name).map(str::to_owned))
    }

    fn set_item(&mut self, this: H<Storage>, name: String, value: String) -> R<()> {
        if !self.area(this)?.area.has_room(&name, &value) {
            return dom("QuotaExceededError", "there is no room for this");
        }
        self.change_storage(this, Change::Set { name, value })
    }

    fn remove_item(&mut self, this: H<Storage>, name: String) -> R<()> {
        self.change_storage(this, Change::Remove { name })
    }

    fn clear(&mut self, this: H<Storage>) -> R<()> {
        self.change_storage(this, Change::Clear)
    }
}
