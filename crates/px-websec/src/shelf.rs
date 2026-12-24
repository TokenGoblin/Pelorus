//! What a site's scripts keep in databases (`indexedDB`), on its way between the page that
//! works with it and the window that has it.
//!
//! The window knows nothing of what is in one: records by a key, in numbered boxes, and a
//! few bytes that say how it is made. It is all bytes that a page said, for pages of the
//! same site. What a page did at once is a list of [`Step`]s, and so is a whole database
//! for a page that opens it.

use std::collections::BTreeMap;

/// The most that one database holds: keys and records, and [`RECORD_COST`] for each.
pub const MAX_BYTES: usize = 24 << 20;

/// The longest record, its key with it, so that it goes in one message.
pub const MAX_RECORD_BYTES: usize = (2 << 20) - 64;

/// The most databases that a site has.
pub const MAX_BASES: usize = 32;

/// The longest name of one.
pub const MAX_NAME_BYTES: usize = 1 << 10;

/// The most bytes that a database says of how it is made.
pub const MAX_SHAPE_BYTES: usize = 256 << 10;

/// What a record costs however short it is.
pub const RECORD_COST: usize = 64;

/// Something done to a database.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// It is made like this now.
    Shape {
        version: u64,
        shape: Vec<u8>,
    },
    /// This record is there, in place of the one with that key.
    Put {
        store: u32,
        key: Vec<u8>,
        record: Vec<u8>,
    },
    Take {
        store: u32,
        key: Vec<u8>,
    },
    /// Nothing is in this box.
    Clear {
        store: u32,
    },
    /// There is no such database any more.
    Gone,
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    let n = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
    out.extend(n.to_le_bytes());
    out.extend(bytes);
}

impl Step {
    /// How many bytes it becomes, about.
    #[must_use]
    pub fn len(&self) -> usize {
        16 + match self {
            Step::Shape { shape, .. } => shape.len(),
            Step::Put { key, record, .. } => key.len() + record.len(),
            Step::Take { key, .. } => key.len(),
            Step::Clear { .. } | Step::Gone => 0,
        }
    }

    /// None is of no length.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        false
    }

    pub fn to_bytes(&self, out: &mut Vec<u8>) {
        match self {
            Step::Shape { version, shape } => {
                out.push(0);
                out.extend(version.to_le_bytes());
                put_bytes(out, shape);
            }
            Step::Put { store, key, record } => {
                out.push(1);
                out.extend(store.to_le_bytes());
                put_bytes(out, key);
                put_bytes(out, record);
            }
            Step::Take { store, key } => {
                out.push(2);
                out.extend(store.to_le_bytes());
                put_bytes(out, key);
            }
            Step::Clear { store } => {
                out.push(3);
                out.extend(store.to_le_bytes());
            }
            Step::Gone => out.push(4),
        }
    }
}

struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (now, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(now)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }

    fn number(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }

    fn bytes(&mut self) -> Option<Vec<u8>> {
        let n = usize::try_from(self.number()?).ok()?;
        self.take(n).map(<[u8]>::to_vec)
    }

    fn step(&mut self) -> Option<Step> {
        let [kind] = self.array()?;
        Some(match kind {
            0 => Step::Shape {
                version: self.array().map(u64::from_le_bytes)?,
                shape: self.bytes()?,
            },
            1 => Step::Put {
                store: self.number()?,
                key: self.bytes()?,
                record: self.bytes()?,
            },
            2 => Step::Take {
                store: self.number()?,
                key: self.bytes()?,
            },
            3 => Step::Clear {
                store: self.number()?,
            },
            4 => Step::Gone,
            _ => return None,
        })
    }
}

/// All of them, or nothing when one makes no sense.
#[must_use]
pub fn from_bytes(bytes: &[u8]) -> Option<Vec<Step>> {
    let mut input = Input(bytes);
    let mut all = Vec::new();
    while !input.0.is_empty() {
        all.push(input.step()?);
    }
    Some(all)
}

/// Put steps into as many pieces as it takes for none to be longer than `most`, but for one
/// that is alone. There is always one.
#[must_use]
pub fn in_pieces(steps: impl IntoIterator<Item = Step>, most: usize) -> Vec<Vec<u8>> {
    let mut all = Vec::new();
    let mut now = Vec::new();
    for step in steps {
        if !now.is_empty() && now.len() + step.len() > most {
            all.push(std::mem::take(&mut now));
        }
        step.to_bytes(&mut now);
    }
    all.push(now);
    all
}

/// A database as the window has it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Base {
    version: u64,
    shape: Vec<u8>,
    records: BTreeMap<(u32, Vec<u8>), Vec<u8>>,
    bytes: usize,
}

impl Base {
    /// How much of [`MAX_BYTES`] is taken.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Whether it is as one that was never made.
    #[must_use]
    pub fn is_none(&self) -> bool {
        self.version == 0 && self.records.is_empty()
    }

    /// Everything in it, for a page that opens it.
    pub fn steps(&self) -> impl Iterator<Item = Step> {
        let shape = Step::Shape {
            version: self.version,
            shape: self.shape.clone(),
        };
        let records = self.records.iter().map(|((store, key), record)| Step::Put {
            store: *store,
            key: key.clone(),
            record: record.clone(),
        });
        std::iter::once(shape).chain(records)
    }

    /// Do it. `false` when it cannot hold that much, which no page of ours asks for.
    pub fn apply(&mut self, step: Step) -> bool {
        match step {
            Step::Shape { version, shape } => {
                if shape.len() > MAX_SHAPE_BYTES {
                    return false;
                }
                self.version = version;
                self.shape = shape;
            }
            Step::Put { store, key, record } => {
                let cost = key.len() + record.len();
                if cost > MAX_RECORD_BYTES {
                    return false;
                }
                self.take(store, &key);
                self.bytes += cost + RECORD_COST;
                self.records.insert((store, key), record);
            }
            Step::Take { store, key } => self.take(store, &key),
            Step::Clear { store } => {
                let all = self.records.range((store, Vec::new())..);
                let all = all.take_while(|((s, _), _)| *s == store);
                let all: Vec<Vec<u8>> = all.map(|((_, k), _)| k.clone()).collect();
                all.iter().for_each(|k| self.take(store, k));
            }
            Step::Gone => *self = Base::default(),
        }
        self.bytes <= MAX_BYTES
    }

    fn take(&mut self, store: u32, key: &[u8]) {
        if let Some(old) = self.records.remove(&(store, key.to_vec())) {
            self.bytes -= key.len() + old.len() + RECORD_COST;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(store: u32, key: &[u8], record: &[u8]) -> Step {
        Step::Put {
            store,
            key: key.into(),
            record: record.into(),
        }
    }

    #[test]
    fn steps_come_back_as_they_were_and_nothing_else_does() {
        let all = [
            Step::Shape {
                version: 7,
                shape: vec![1, 2],
            },
            put(1, b"k", b"value"),
            Step::Take {
                store: 2,
                key: b"x".to_vec(),
            },
            Step::Clear { store: 3 },
            Step::Gone,
        ];
        let one = in_pieces(all.clone(), 1 << 20);
        assert_eq!(one.len(), 1);
        assert_eq!(from_bytes(&one[0]).as_deref(), Some(&all[..]));
        let many: Vec<Vec<u8>> = in_pieces(all.clone(), 20);
        assert!(many.len() > 3);
        let back = many.iter().flat_map(|b| from_bytes(b).expect("steps"));
        assert_eq!(back.collect::<Vec<_>>(), all);
        for n in 1..one[0].len() {
            let cut = from_bytes(&one[0][..n]);
            assert!(cut.is_none_or(|c| c.len() < all.len()), "{n}");
        }
        assert_eq!(from_bytes(&[9]), None);
        assert_eq!(in_pieces([], 9), vec![Vec::<u8>::new()]);
    }

    #[test]
    fn a_base_has_what_was_put_there_last_and_knows_how_much_it_is() {
        let mut b = Base::default();
        assert!(b.is_none());
        for step in [put(1, b"a", b"1"), put(1, b"a", b"22"), put(2, b"a", b"3")] {
            assert!(b.apply(step));
        }
        assert_eq!(b.bytes(), 3 + 2 + 2 * RECORD_COST);
        let mut copy = Base::default();
        b.steps().for_each(|s| assert!(copy.apply(s)));
        assert_eq!(copy, b);
        assert!(b.apply(Step::Clear { store: 1 }));
        assert_eq!(b.bytes(), 2 + RECORD_COST);
        assert!(b.apply(Step::Take {
            store: 2,
            key: b"a".to_vec()
        }));
        assert!(b.is_none() && b.bytes() == 0);
        assert!(!b.apply(put(1, b"a", &vec![0; MAX_RECORD_BYTES])));
        assert!(b.is_none());
    }

    #[test]
    fn a_base_says_when_it_is_too_much() {
        let mut b = Base::default();
        let big = vec![0; 1 << 20];
        let fits = (0..24_u8).take_while(|n| b.apply(put(1, &[*n], &big)));
        assert_eq!(fits.count(), 23);
        assert!(b.apply(Step::Gone));
        assert_eq!(b.bytes(), 0);
    }
}
