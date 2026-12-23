//! What a site's scripts keep (HTML, "Web storage"): `sessionStorage` and `localStorage`.
//!
//! An [`Area`] is one of the two for one origin. The window has the one that counts, and
//! the page's process a copy to answer its scripts from without waiting. Both keep it by
//! the same rules, which are here.

use std::collections::BTreeMap;

/// How much an area holds: names and values as UTF-8, and [`ITEM_COST`] for each.
pub const MAX_BYTES: usize = 5 << 20;

/// The longest item, name and value together.
pub const MAX_ITEM_BYTES: usize = 2 << 20;

/// What an item costs however short it is, since it takes room of its own.
const ITEM_COST: usize = 64;

/// The most that [`Area::to_bytes`] makes.
pub const MAX_ENCODED: usize = MAX_BYTES;

/// Which of the two.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Store {
    /// `sessionStorage`: of one tab.
    Tab,
    /// `localStorage`: of all pages of the origin.
    Site,
}

/// Something done to an area.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Set { name: String, value: String },
    Remove { name: String },
    Clear,
}

impl Change {
    /// The item it is about; `None` for all.
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        match self {
            Change::Set { name, .. } | Change::Remove { name } => Some(name),
            Change::Clear => None,
        }
    }
}

/// See the module documentation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Area {
    items: BTreeMap<String, String>,
    bytes: usize,
}

fn cost(name: &str, value: &str) -> usize {
    name.len() + value.len() + ITEM_COST
}

impl Area {
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        self.items.get(name).map(String::as_str)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// The names, always in the same order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.items.keys().map(String::as_str)
    }

    /// How much of [`MAX_BYTES`] is taken.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Whether there is room for an item, in place of the one of that name.
    #[must_use]
    pub fn has_room(&self, name: &str, value: &str) -> bool {
        let old = self.get(name).map_or(0, |v| cost(name, v));
        name.len().saturating_add(value.len()) <= MAX_ITEM_BYTES
            && (self.bytes - old).saturating_add(cost(name, value)) <= MAX_BYTES
    }

    /// Do it. Returns whether anything is another than before; nothing is when there is
    /// no room.
    pub fn apply(&mut self, change: &Change) -> bool {
        match change {
            Change::Set { name, value } => {
                if self.get(name) == Some(value) || !self.has_room(name, value) {
                    return false;
                }
                if let Some(old) = self.items.insert(name.clone(), value.clone()) {
                    self.bytes -= cost(name, &old);
                }
                self.bytes += cost(name, value);
                true
            }
            Change::Remove { name } => {
                let old = self.items.remove(name);
                self.bytes -= old.as_ref().map_or(0, |v| cost(name, v));
                old.is_some()
            }
            Change::Clear => {
                let any = !self.items.is_empty();
                *self = Area::default();
                any
            }
        }
    }

    /// Forget all but the items that `keep` says.
    pub fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        self.items.retain(|name, _| keep(name));
        self.bytes = self.items.iter().map(|(n, v)| cost(n, v)).sum();
    }

    /// Append it to `out`, for another process to read.
    pub fn to_bytes(&self, out: &mut Vec<u8>) {
        // Neither count can be larger than MAX_BYTES.
        let number = |out: &mut Vec<u8>, n: usize| {
            out.extend(u32::try_from(n).unwrap_or(u32::MAX).to_le_bytes());
        };
        number(out, self.items.len());
        for (name, value) in &self.items {
            for text in [name, value] {
                number(out, text.len());
                out.extend(text.as_bytes());
            }
        }
    }

    /// Read one that [`Area::to_bytes`] wrote from the beginning of `from`, and take it off
    /// there.
    pub fn from_bytes(from: &mut &[u8]) -> Option<Area> {
        fn number(from: &mut &[u8]) -> Option<usize> {
            let (n, rest) = from.split_first_chunk::<4>()?;
            *from = rest;
            usize::try_from(u32::from_le_bytes(*n)).ok()
        }
        fn text(from: &mut &[u8]) -> Option<String> {
            let long = number(from)?;
            let (text, rest) = from.split_at_checked(long)?;
            *from = rest;
            String::from_utf8(text.to_vec()).ok()
        }
        let mut area = Area::default();
        for _ in 0..number(from)? {
            let (name, value) = (text(from)?, text(from)?);
            if !area.apply(&Change::Set { name, value }) {
                return None;
            }
        }
        Some(area)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(name: &str, value: &str) -> Change {
        Change::Set {
            name: name.into(),
            value: value.into(),
        }
    }

    #[test]
    fn what_is_in_it_is_counted() {
        let mut a = Area::default();
        assert!(a.apply(&set("b", "1")) && a.apply(&set("a", "")));
        assert!(!a.apply(&set("b", "1")), "nothing is new");
        assert_eq!(a.names().collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(a.bytes(), 3 + 2 * ITEM_COST);
        assert!(a.apply(&set("b", "long")));
        assert_eq!((a.get("b"), a.bytes()), (Some("long"), 6 + 2 * ITEM_COST));
        assert!(!a.apply(&Change::Remove { name: "c".into() }));
        assert!(a.apply(&Change::Remove { name: "b".into() }));
        assert_eq!(a.bytes(), 1 + ITEM_COST);
        assert!(a.apply(&Change::Clear) && !a.apply(&Change::Clear));
        assert_eq!((a.bytes(), a.is_empty()), (0, true));
    }

    #[test]
    fn there_is_an_end_to_it() {
        let mut a = Area::default();
        let big = "x".repeat(MAX_ITEM_BYTES - 1);
        assert!(!a.apply(&set("ab", &big)), "one item is too long");
        assert!(a.apply(&set("a", &big)) && a.apply(&set("b", &big)));
        assert!(!a.apply(&set("c", &big)), "all together are too much");
        // In place of another there is room.
        assert!(a.apply(&set("b", &big.replace('x', "y"))));
        let mut many = Area::default();
        let count = (0..200_000).take_while(|i| many.apply(&set(&i.to_string(), "")));
        assert!(count.count() < MAX_BYTES / ITEM_COST);
    }

    #[test]
    fn it_goes_from_one_process_to_another() {
        let mut a = Area::default();
        for (n, v) in [("", ""), ("k", "\u{1f600}"), ("two words", "a\0b")] {
            assert!(a.apply(&set(n, v)));
        }
        let mut bytes = Vec::new();
        a.to_bytes(&mut bytes);
        Area::default().to_bytes(&mut bytes);
        let mut from = bytes.as_slice();
        assert_eq!(Area::from_bytes(&mut from), Some(a));
        assert_eq!(Area::from_bytes(&mut from), Some(Area::default()));
        assert!(from.is_empty());
        for cut in 0..bytes.len() - 4 {
            let mut from = &bytes[..cut];
            assert_eq!(Area::from_bytes(&mut from), None, "{cut}");
        }
        assert_eq!(Area::from_bytes(&mut [0xFF; 12].as_slice()), None);
    }
}
