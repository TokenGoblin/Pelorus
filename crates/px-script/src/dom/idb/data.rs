//! What is in a database, and in which order. Nothing here runs script.
//!
//! A key is bytes that are in the order that keys have ([`super::keys`]), so everything is
//! found by comparing bytes. An index is a set of what is looked for, each with the key of
//! its record.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use px_websec::shelf::{RECORD_COST, Step};

pub(super) type Key = Vec<u8>;

/// The first key after this one.
fn after(key: &[u8]) -> Key {
    let mut next = key.to_vec();
    next.push(0);
    next
}

/// An `IDBKeyRange`. An end is a key and whether it is itself outside.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Range {
    pub lower: Option<(Key, bool)>,
    pub upper: Option<(Key, bool)>,
}

impl Range {
    pub fn only(key: Key) -> Range {
        Range {
            lower: Some((key.clone(), false)),
            upper: Some((key, false)),
        }
    }

    pub fn has(&self, key: &[u8]) -> bool {
        let above = |(k, open): &(Key, bool)| key > k.as_slice() || (!open && key == k.as_slice());
        let below = |(k, open): &(Key, bool)| key < k.as_slice() || (!open && key == k.as_slice());
        self.lower.as_ref().is_none_or(above) && self.upper.as_ref().is_none_or(below)
    }
}

/// Where a key is in a value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Path {
    One(String),
    Many(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Index {
    pub id: u32,
    pub path: Path,
    pub unique: bool,
    pub multi: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Store {
    pub id: u32,
    pub path: Option<Path>,
    pub auto: bool,
    /// The next key that is made for a record that has none.
    pub next: u64,
    pub indexes: BTreeMap<String, Index>,
}

/// How a database is made.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Shape {
    pub stores: BTreeMap<String, Store>,
    /// How many numbers have been given to stores and indexes. None is used again.
    pub ids: u32,
}

/// A record: the value, and by which keys the indexes have it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Record {
    pub value: Arc<[u8]>,
    pub by: Vec<(u32, Key)>,
}

// -- as bytes -----------------------------------------------------------------

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend(u32::try_from(bytes.len()).unwrap_or(u32::MAX).to_le_bytes());
    out.extend(bytes);
}

struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (now, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(now)
    }

    fn number(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn big(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn byte(&mut self) -> Option<u8> {
        self.take(1)?.first().copied()
    }

    fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = usize::try_from(self.number()?).ok()?;
        self.take(n)
    }

    fn text(&mut self) -> Option<String> {
        String::from_utf8(self.bytes()?.to_vec()).ok()
    }

    fn path(&mut self) -> Option<Option<Path>> {
        Some(match self.byte()? {
            0 => None,
            1 => Some(Path::One(self.text()?)),
            _ => {
                let n = self.number()?;
                let mut all = Vec::new();
                for _ in 0..n {
                    all.push(self.text()?);
                }
                Some(Path::Many(all))
            }
        })
    }
}

fn put_path(out: &mut Vec<u8>, path: Option<&Path>) {
    match path {
        None => out.push(0),
        Some(Path::One(p)) => {
            out.push(1);
            put_bytes(out, p.as_bytes());
        }
        Some(Path::Many(all)) => {
            out.push(2);
            out.extend(u32::try_from(all.len()).unwrap_or(u32::MAX).to_le_bytes());
            all.iter().for_each(|p| put_bytes(out, p.as_bytes()));
        }
    }
}

impl Shape {
    pub fn to_bytes(&self) -> Vec<u8> {
        let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX).to_le_bytes();
        let mut out = Vec::new();
        out.extend(self.ids.to_le_bytes());
        out.extend(count(self.stores.len()));
        for (name, s) in &self.stores {
            put_bytes(&mut out, name.as_bytes());
            out.extend(s.id.to_le_bytes());
            put_path(&mut out, s.path.as_ref());
            out.push(u8::from(s.auto));
            out.extend(s.next.to_le_bytes());
            out.extend(count(s.indexes.len()));
            for (name, i) in &s.indexes {
                put_bytes(&mut out, name.as_bytes());
                out.extend(i.id.to_le_bytes());
                put_path(&mut out, Some(&i.path));
                out.push(u8::from(i.unique) | (u8::from(i.multi) << 1));
            }
        }
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Shape> {
        if bytes.is_empty() {
            return Some(Shape::default());
        }
        let mut i = Input(bytes);
        let mut shape = Shape {
            ids: i.number()?,
            stores: BTreeMap::new(),
        };
        for _ in 0..i.number()? {
            let name = i.text()?;
            let mut store = Store {
                id: i.number()?,
                path: i.path()?,
                auto: i.byte()? != 0,
                next: i.big()?,
                indexes: BTreeMap::new(),
            };
            for _ in 0..i.number()? {
                let name = i.text()?;
                let index = Index {
                    id: i.number()?,
                    path: i.path()??,
                    unique: false,
                    multi: false,
                };
                let how = i.byte()?;
                let index = Index {
                    unique: how & 1 != 0,
                    multi: how & 2 != 0,
                    ..index
                };
                store.indexes.insert(name, index);
            }
            shape.stores.insert(name, store);
        }
        Some(shape)
    }

    pub fn store(&self, id: u32) -> Option<&Store> {
        self.stores.values().find(|s| s.id == id)
    }

    pub fn store_mut(&mut self, id: u32) -> Option<&mut Store> {
        self.stores.values_mut().find(|s| s.id == id)
    }

    pub fn new_id(&mut self) -> u32 {
        self.ids = self.ids.saturating_add(1);
        self.ids
    }
}

impl Record {
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.value.len() + 16);
        out.extend(
            u32::try_from(self.by.len())
                .unwrap_or(u32::MAX)
                .to_le_bytes(),
        );
        for (id, key) in &self.by {
            out.extend(id.to_le_bytes());
            put_bytes(&mut out, key);
        }
        out.extend(&*self.value);
        out
    }

    fn from_bytes(bytes: &[u8]) -> Option<Record> {
        let mut i = Input(bytes);
        let mut by = Vec::new();
        for _ in 0..i.number()? {
            by.push((i.number()?, i.bytes()?.to_vec()));
        }
        Some(Record {
            by,
            value: i.0.into(),
        })
    }

    /// What it takes, its key with it.
    pub fn cost(&self, key: &[u8]) -> usize {
        let by: usize = self.by.iter().map(|(_, k)| k.len() + 8).sum();
        key.len() + self.value.len() + by + 4
    }
}

// -- what is in it ------------------------------------------------------------

/// What is looked through: a store, by its keys or by one of its indexes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct From {
    pub store: u32,
    pub index: Option<u32>,
}

/// Which way, and whether each key only once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Way {
    pub back: bool,
    pub once: bool,
}

/// What a cursor is at: a key, and that of the record.
pub(super) type Place = (Key, Key);

#[derive(Clone, Debug, Default)]
pub(super) struct Contents {
    pub version: u64,
    pub shape: Shape,
    records: BTreeMap<u32, BTreeMap<Key, Record>>,
    indexes: BTreeMap<u32, BTreeSet<Place>>,
    bytes: usize,
}

impl Contents {
    /// How much it takes, as the window counts it.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn get(&self, store: u32, key: &[u8]) -> Option<&Record> {
        self.records.get(&store)?.get(key)
    }

    pub fn len(&self, store: u32) -> usize {
        self.records.get(&store).map_or(0, BTreeMap::len)
    }

    /// Put a record in the place of the one with its key.
    pub fn put(&mut self, store: u32, key: Key, record: Record) -> Option<Record> {
        let old = self.take(store, &key);
        self.bytes += record.cost(&key) + RECORD_COST;
        for (index, by) in &record.by {
            let all = self.indexes.entry(*index).or_default();
            all.insert((by.clone(), key.clone()));
        }
        self.records.entry(store).or_default().insert(key, record);
        old
    }

    pub fn take(&mut self, store: u32, key: &[u8]) -> Option<Record> {
        let old = self.records.get_mut(&store)?.remove(key)?;
        self.bytes = self.bytes.saturating_sub(old.cost(key) + RECORD_COST);
        for (index, by) in &old.by {
            if let Some(all) = self.indexes.get_mut(index) {
                all.remove(&(by.clone(), key.to_vec()));
            }
        }
        Some(old)
    }

    /// Whether another record than that of `key` is in the index by this key.
    pub fn is_taken(&self, index: u32, by: &[u8], key: Option<&[u8]>) -> bool {
        let Some(all) = self.indexes.get(&index) else {
            return false;
        };
        let mut same = all.range((by.to_vec(), Vec::new())..(after(by), Vec::new()));
        same.any(|(_, k)| Some(k.as_slice()) != key)
    }

    /// The keys of a store.
    pub fn keys(&self, store: u32) -> Vec<Key> {
        let all = self.records.get(&store);
        all.map(|r| r.keys().cloned().collect()).unwrap_or_default()
    }

    /// Nothing is in the index any more.
    pub fn drop_index(&mut self, store: u32, index: u32) {
        self.indexes.remove(&index);
        let mut less = 0;
        for r in self.records.get_mut(&store).into_iter().flatten() {
            r.1.by.retain(|(id, k)| {
                let stays = *id != index;
                less += if stays { 0 } else { k.len() + 8 };
                stays
            });
        }
        self.bytes = self.bytes.saturating_sub(less);
    }

    /// The next place: after `at`, and not before `to`, as `way` goes.
    pub fn next(
        &self,
        from: From,
        range: &Range,
        way: Way,
        at: Option<&Place>,
        to: Option<&(Key, Option<Key>)>,
    ) -> Option<Place> {
        let mut low: Place = match &range.lower {
            Some((k, true)) => (after(k), Key::new()),
            Some((k, false)) => (k.clone(), Key::new()),
            None => Place::default(),
        };
        // Everything is before this one; `None` for the end.
        let mut high: Option<Place> = range.upper.as_ref().map(|(k, open)| {
            let k = if *open { k.clone() } else { after(k) };
            (k, Key::new())
        });
        let mut before = |p: Place| {
            if high.as_ref().is_none_or(|h| p < *h) {
                high = Some(p);
            }
        };
        match (at, way.back, way.once) {
            (Some((k, p)), false, false) => low = low.max((k.clone(), after(p))),
            (Some((k, _)), false, true) => low = low.max((after(k), Key::new())),
            (Some((k, p)), true, false) => before((k.clone(), p.clone())),
            (Some((k, _)), true, true) => before((k.clone(), Key::new())),
            (None, ..) => {}
        }
        match (to, way.back) {
            (Some((k, p)), false) => low = low.max((k.clone(), p.clone().unwrap_or_default())),
            (Some((k, None)), true) => before((after(k), Key::new())),
            (Some((k, Some(p))), true) => before((k.clone(), after(p))),
            (None, _) => {}
        }
        let found = self.at_end(from, &low, high.as_ref(), way.back)?;
        if way.back && way.once {
            // Of those with that key, the first.
            let first = (found.0.clone(), Key::new());
            return self.at_end(from, &first.max(low), high.as_ref(), false);
        }
        Some(found)
    }

    /// The first place from `low` on that is before `high`, or the last.
    fn at_end(&self, from: From, low: &Place, high: Option<&Place>, last: bool) -> Option<Place> {
        if high.is_some_and(|h| h <= low) {
            return None;
        }
        let ok = |p: &Place| p >= low && high.is_none_or(|h| p < h);
        if let Some(index) = from.index {
            let all = self.indexes.get(&index)?;
            return match (high, last) {
                (Some(h), true) => all.range(low.clone()..h.clone()).next_back().cloned(),
                (None, true) => all.range(low.clone()..).next_back().cloned(),
                (_, false) => all.range(low.clone()..).next().filter(|p| ok(p)).cloned(),
            };
        }
        let all = self.records.get(&from.store)?;
        let place = |(k, _): (&Key, &Record)| (k.clone(), k.clone());
        // An end that has the key of a record may be before that record or after it.
        if last {
            let keys = all.range(low.0.clone()..);
            match high {
                Some(h) => {
                    let mut keys = all.range(low.0.clone()..=h.0.clone()).rev();
                    keys.by_ref().take(2).map(place).find(ok)
                }
                None => keys.last().map(place).filter(ok),
            }
        } else {
            all.range(low.0.clone()..).take(2).map(place).find(ok)
        }
    }

    // -- between here and the window ------------------------------------------

    /// How it is made, for the window.
    pub fn shape_step(&self) -> Step {
        Step::Shape {
            version: self.version,
            shape: self.shape.to_bytes(),
        }
    }

    /// What became of a record.
    pub fn step_of(&self, store: u32, key: &Key) -> Step {
        let key = key.clone();
        match self.get(store, &key) {
            Some(r) => Step::Put {
                store,
                key,
                record: r.to_bytes(),
            },
            None => Step::Take { store, key },
        }
    }

    /// Do what another page did. What makes no sense is not done.
    pub fn apply(&mut self, step: Step) {
        match step {
            Step::Shape { version, shape } => {
                if let Some(shape) = Shape::from_bytes(&shape) {
                    self.version = version;
                    self.shape = shape;
                }
            }
            Step::Put { store, key, record } => {
                if let Some(record) = Record::from_bytes(&record) {
                    self.put(store, key, record);
                }
            }
            Step::Take { store, key } => {
                self.take(store, &key);
            }
            Step::Clear { store } => {
                for key in self.keys(store) {
                    self.take(store, &key);
                }
            }
            Step::Gone => *self = Contents::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(by: &[(u32, &[u8])]) -> Record {
        Record {
            value: (*b"v").into(),
            by: by.iter().map(|(i, k)| (*i, k.to_vec())).collect(),
        }
    }

    fn some() -> Contents {
        let mut c = Contents::default();
        for (key, by) in [(b"1", b"b"), (b"2", b"a"), (b"3", b"b"), (b"4", b"c")] {
            assert_eq!(c.put(1, key.to_vec(), record(&[(9, by)])), None);
        }
        c
    }

    fn walk(c: &Contents, index: Option<u32>, range: &Range, back: bool, once: bool) -> String {
        let from = From { store: 1, index };
        let way = Way { back, once };
        let mut at = None;
        let mut all = Vec::new();
        while let Some(next) = c.next(from, range, way, at.as_ref(), None) {
            let text = |k: &[u8]| String::from_utf8_lossy(k).into_owned();
            all.push(text(&next.0) + &text(&next.1));
            at = Some(next);
        }
        all.join(" ")
    }

    #[test]
    fn a_cursor_goes_both_ways_and_by_an_index() {
        let c = some();
        let all = Range::default();
        assert_eq!(walk(&c, None, &all, false, false), "11 22 33 44");
        assert_eq!(walk(&c, None, &all, true, false), "44 33 22 11");
        assert_eq!(walk(&c, Some(9), &all, false, false), "a2 b1 b3 c4");
        assert_eq!(walk(&c, Some(9), &all, true, false), "c4 b3 b1 a2");
        assert_eq!(walk(&c, Some(9), &all, false, true), "a2 b1 c4");
        assert_eq!(walk(&c, Some(9), &all, true, true), "c4 b1 a2");
    }

    #[test]
    fn a_range_has_its_ends_or_not() {
        let c = some();
        let range = |low: Option<(&[u8], bool)>, high: Option<(&[u8], bool)>| Range {
            lower: low.map(|(k, o)| (k.to_vec(), o)),
            upper: high.map(|(k, o)| (k.to_vec(), o)),
        };
        for (r, forth) in [
            (range(Some((b"2", false)), Some((b"3", false))), "22 33"),
            (range(Some((b"2", true)), Some((b"3", false))), "33"),
            (range(Some((b"2", false)), Some((b"3", true))), "22"),
            (range(Some((b"2", true)), Some((b"3", true))), ""),
            (range(None, Some((b"2", false))), "11 22"),
            (range(Some((b"25", false)), None), "33 44"),
        ] {
            assert_eq!(walk(&c, None, &r, false, false), forth, "{r:?}");
            let mut back: Vec<&str> = forth.split(' ').collect();
            back.reverse();
            assert_eq!(walk(&c, None, &r, true, false), back.join(" "), "{r:?}");
            for key in [b"1", b"2", b"3", b"4"] {
                let name = String::from_utf8_lossy(key).repeat(2);
                assert_eq!(r.has(key), forth.contains(&name), "{r:?} {key:?}");
            }
        }
        let b = Range::only(b"b".to_vec());
        assert_eq!(walk(&c, Some(9), &b, false, false), "b1 b3");
        assert_eq!(walk(&c, Some(9), &b, true, true), "b1");
    }

    #[test]
    fn a_cursor_can_be_sent_on() {
        let c = some();
        let from = From {
            store: 1,
            index: Some(9),
        };
        let next = |back, at: &[u8; 2], to: (&[u8], Option<&[u8]>)| {
            let way = Way { back, once: false };
            let at = (vec![at[0]], vec![at[1]]);
            let to = (to.0.to_vec(), to.1.map(<[u8]>::to_vec));
            c.next(from, &Range::default(), way, Some(&at), Some(&to))
                .map(|(a, b)| String::from_utf8([a, b].concat()).expect("text"))
        };
        assert_eq!(next(false, b"a2", (b"b", None)).as_deref(), Some("b1"));
        assert_eq!(
            next(false, b"a2", (b"b", Some(b"2"))).as_deref(),
            Some("b3")
        );
        assert_eq!(next(false, b"a2", (b"d", None)), None);
        assert_eq!(next(true, b"c4", (b"b", None)).as_deref(), Some("b3"));
        assert_eq!(next(true, b"c4", (b"b", Some(b"2"))).as_deref(), Some("b1"));
        assert_eq!(next(true, b"c4", (b"A", None)), None);
    }

    #[test]
    fn what_goes_to_the_window_and_back_is_the_same() {
        let mut c = some();
        c.version = 3;
        let id = c.shape.new_id();
        let store = Store {
            id,
            path: Some(Path::Many(vec!["a.b".into(), "ü".into()])),
            auto: true,
            next: 1 << 40,
            indexes: BTreeMap::from([(
                "by".to_owned(),
                Index {
                    id: 9,
                    path: Path::One(String::new()),
                    unique: true,
                    multi: false,
                },
            )]),
        };
        c.shape.stores.insert("s".into(), store);
        let mut there = Contents::default();
        there.apply(c.shape_step());
        c.keys(1).iter().for_each(|k| there.apply(c.step_of(1, k)));
        assert_eq!(there.shape, c.shape);
        assert_eq!((there.version, there.bytes()), (3, c.bytes()));
        let all = Range::default();
        assert_eq!(walk(&there, Some(9), &all, false, false), "a2 b1 b3 c4");
        for n in 1..c.shape.to_bytes().len() {
            let cut = c.shape.to_bytes().get(..n).map(Shape::from_bytes);
            assert_eq!(cut, Some(None), "{n}");
        }
        there.apply(c.step_of(1, &b"no".to_vec()));
        there.apply(Step::Clear { store: 1 });
        assert_eq!((there.len(1), there.bytes()), (0, 0));
        there.apply(Step::Gone);
        assert_eq!(there.version, 0);
    }

    #[test]
    fn an_index_that_goes_leaves_nothing_behind() {
        let mut c = some();
        assert!(c.is_taken(9, b"b", Some(b"1")) && !c.is_taken(9, b"a", Some(b"2")));
        c.drop_index(1, 9);
        assert!(!c.is_taken(9, b"b", None));
        c.keys(1).iter().for_each(|k| drop(c.take(1, k)));
        assert_eq!(c.bytes(), 0);
    }
}
