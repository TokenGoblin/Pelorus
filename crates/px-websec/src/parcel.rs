//! A value on its way to a page in another process: what is left of it once all that is
//! only a page's own is out (HTML, "StructuredSerialize").
//!
//! A value is a list of [`Item`]s that name each other by number, the first being the
//! value. What comes out of [`from_bytes`] was written by a process that a site may have
//! taken over, so everything in it is looked at before anything is made of it: a number
//! names something, a length is not longer than what there is, and nothing here calls
//! itself.

/// The number of an item.
pub type No = u32;
/// Text as script has it, whole characters or not.
pub type Units = Vec<u16>;

/// The most bytes in what is told everybody or kept.
pub const MOST_BYTES: usize = 2 << 20;

/// The most bytes in a message to one window or worker, as many as a page can send a site:
/// photos that a worker makes smaller go this way.
pub const MOST_POSTED: usize = 60 << 20;

/// The most items in one value.
pub const MOST: usize = 1 << 20;

/// See the module documentation.
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    /// In decimal.
    BigInt(Units),
    Text(Units),
    /// `new Boolean(…)` and the like, of another item.
    Boxed(No),
    Date(f64),
    RegExp(Units, Units),
    Buffer(Vec<u8>),
    /// What kind, of which buffer, from where and how many.
    View(u8, No, u32, u32),
    /// How long it says it is, and what it has.
    Array(u32, Vec<(Units, No)>),
    Object(Vec<(Units, No)>),
    Map(Vec<(No, No)>),
    Set(Vec<No>),
    /// Its name and what it says.
    Error(Units, Option<Units>),
    /// What kind, the name and time of a file, and the bytes.
    Blob(Units, Option<(Units, f64)>, Vec<u8>),
    /// Whether it can be changed, and x, y, width and height.
    Rect(bool, [f64; 4]),
    /// The width, the height and the pixels, four bytes each, of an `ImageData`.
    Pixels((u32, u32), Vec<u8>),
    /// The same of an `ImageBitmap`.
    Bitmap((u32, u32), Vec<u8>),
    /// A `CryptoKey`.
    Key(Box<Key>),
}

/// A key of Web Cryptography, as it is kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    /// What it is for, and the name of the hash function or the curve it is for that with.
    pub name: Units,
    pub with: Units,
    /// A secret one, the public or the private one of two.
    pub kind: u8,
    /// Whether a page may have it as it is.
    pub extractable: bool,
    /// A bit for each use.
    pub uses: u8,
    /// How long a secret one is, in bits.
    pub bits: u32,
    /// As it is, or as `spki` or `pkcs8` has it.
    pub bytes: Vec<u8>,
}

impl Key {
    pub const SECRET: u8 = 0;
    pub const PUBLIC: u8 = 1;
    pub const PRIVATE: u8 = 2;
}

// -- bytes --------------------------------------------------------------------

fn put(out: &mut Vec<u8>, mut n: u32) {
    while n >= 0x80 {
        out.push((n & 0x7f) as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

fn put_len(out: &mut Vec<u8>, n: usize) {
    put(out, u32::try_from(n).unwrap_or(u32::MAX));
}

/// Text of which every unit fits in a byte, as most does, is a byte for each. The length has
/// a bit below it that says which it is.
fn put_units(out: &mut Vec<u8>, all: &[u16]) {
    let wide = all.iter().any(|u| *u > 0xff);
    put_len(out, all.len() * 2 + usize::from(wide));
    if wide {
        out.extend(all.iter().flat_map(|u| u.to_le_bytes()));
    } else {
        out.extend(all.iter().map(|u| u.to_le_bytes()[0]));
    }
}

fn put_bytes(out: &mut Vec<u8>, all: &[u8]) {
    put_len(out, all.len());
    out.extend_from_slice(all);
}

fn put_pairs(out: &mut Vec<u8>, all: &[(Units, No)]) {
    put_len(out, all.len());
    for (name, no) in all {
        put_units(out, name);
        put(out, *no);
    }
}

/// The items as bytes.
#[must_use]
pub fn to_bytes(items: &[Item]) -> Vec<u8> {
    let mut out = Vec::new();
    for item in items {
        let o = &mut out;
        match item {
            Item::Undefined => o.push(0),
            Item::Null => o.push(1),
            Item::Bool(false) => o.push(2),
            Item::Bool(true) => o.push(3),
            Item::Number(n) => {
                o.push(4);
                o.extend(n.to_le_bytes());
            }
            Item::BigInt(t) => {
                o.push(5);
                put_units(o, t);
            }
            Item::Text(t) => {
                o.push(6);
                put_units(o, t);
            }
            Item::Boxed(no) => {
                o.push(7);
                put(o, *no);
            }
            Item::Date(n) => {
                o.push(8);
                o.extend(n.to_le_bytes());
            }
            Item::RegExp(source, flags) => {
                o.push(9);
                put_units(o, source);
                put_units(o, flags);
            }
            Item::Buffer(b) => {
                o.push(10);
                put_bytes(o, b);
            }
            Item::View(kind, buffer, from, length) => {
                o.extend([11, *kind]);
                [*buffer, *from, *length].iter().for_each(|n| put(o, *n));
            }
            Item::Array(length, all) => {
                o.push(12);
                put(o, *length);
                put_pairs(o, all);
            }
            Item::Object(all) => {
                o.push(13);
                put_pairs(o, all);
            }
            Item::Map(all) => {
                o.push(14);
                put_len(o, all.len());
                all.iter()
                    .flat_map(|(a, b)| [*a, *b])
                    .for_each(|n| put(o, n));
            }
            Item::Set(all) => {
                o.push(15);
                put_len(o, all.len());
                all.iter().for_each(|n| put(o, *n));
            }
            Item::Error(name, None) => {
                o.push(16);
                put_units(o, name);
            }
            Item::Error(name, Some(says)) => {
                o.push(17);
                put_units(o, name);
                put_units(o, says);
            }
            Item::Blob(kind, None, bytes) => {
                o.push(18);
                put_units(o, kind);
                put_bytes(o, bytes);
            }
            Item::Blob(kind, Some((name, at)), bytes) => {
                o.push(19);
                put_units(o, kind);
                put_units(o, name);
                o.extend(at.to_le_bytes());
                put_bytes(o, bytes);
            }
            Item::Rect(changes, sides) => {
                o.push(20 + u8::from(*changes));
                o.extend(sides.iter().flat_map(|n| n.to_le_bytes()));
            }
            Item::Pixels((w, h), bytes) | Item::Bitmap((w, h), bytes) => {
                o.push(22 + u8::from(matches!(item, Item::Bitmap(..))));
                put(o, *w);
                put(o, *h);
                put_bytes(o, bytes);
            }
            Item::Key(key) => {
                o.push(24);
                put_units(o, &key.name);
                put_units(o, &key.with);
                o.push(key.kind << 1 | u8::from(key.extractable));
                o.push(key.uses);
                put(o, key.bits);
                put_bytes(o, &key.bytes);
            }
        }
    }
    out
}

struct Input<'a>(&'a [u8]);

impl Input<'_> {
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        let (now, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(now)
    }

    fn byte(&mut self) -> Option<u8> {
        self.take(1)?.first().copied()
    }

    fn number(&mut self) -> Option<u32> {
        let mut n = 0u32;
        for i in 0..5 {
            let b = self.byte()?;
            let part = u32::from(b & 0x7f);
            if i == 4 && b > 0x0f {
                return None;
            }
            n |= part << (7 * i);
            if b < 0x80 {
                // One way to write each.
                return (i == 0 || b != 0).then_some(n);
            }
        }
        None
    }

    fn float(&mut self) -> Option<f64> {
        Some(f64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn bytes(&mut self) -> Option<Vec<u8>> {
        let n = self.number()? as usize;
        Some(self.take(n)?.to_vec())
    }

    fn units(&mut self) -> Option<Units> {
        let n = self.number()? as usize;
        if n.is_multiple_of(2) {
            return Some(self.take(n / 2)?.iter().map(|b| u16::from(*b)).collect());
        }
        let (both, _) = self.take(n - 1)?.as_chunks::<2>();
        let all: Units = both.iter().map(|b| u16::from_le_bytes(*b)).collect();
        // One way to write each.
        all.iter().any(|u| *u > 0xff).then_some(all)
    }

    /// So many of something of which each is a byte at least.
    fn many<T>(&mut self, mut one: impl FnMut(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        let n = self.number()? as usize;
        if n > self.0.len() {
            return None;
        }
        (0..n).map(|_| one(self)).collect()
    }

    fn pairs(&mut self) -> Option<Vec<(Units, No)>> {
        self.many(|i| Some((i.units()?, i.number()?)))
    }

    fn item(&mut self) -> Option<Item> {
        Some(match self.byte()? {
            0 => Item::Undefined,
            1 => Item::Null,
            2 => Item::Bool(false),
            3 => Item::Bool(true),
            4 => Item::Number(self.float()?),
            5 => Item::BigInt(self.units()?),
            6 => Item::Text(self.units()?),
            7 => Item::Boxed(self.number()?),
            8 => Item::Date(self.float()?),
            9 => Item::RegExp(self.units()?, self.units()?),
            10 => Item::Buffer(self.bytes()?),
            11 => Item::View(self.byte()?, self.number()?, self.number()?, self.number()?),
            12 => Item::Array(self.number()?, self.pairs()?),
            13 => Item::Object(self.pairs()?),
            14 => Item::Map(self.many(|i| Some((i.number()?, i.number()?)))?),
            15 => Item::Set(self.many(Input::number)?),
            16 => Item::Error(self.units()?, None),
            17 => Item::Error(self.units()?, Some(self.units()?)),
            18 => Item::Blob(self.units()?, None, self.bytes()?),
            19 => {
                let (kind, name, at) = (self.units()?, self.units()?, self.float()?);
                Item::Blob(kind, Some((name, at)), self.bytes()?)
            }
            n @ (20 | 21) => Item::Rect(
                n == 21,
                [self.float()?, self.float()?, self.float()?, self.float()?],
            ),
            22 => Item::Pixels((self.number()?, self.number()?), self.bytes()?),
            23 => Item::Bitmap((self.number()?, self.number()?), self.bytes()?),
            24 => {
                let (name, with, how) = (self.units()?, self.units()?, self.byte()?);
                Item::Key(Box::new(Key {
                    name,
                    with,
                    kind: how >> 1,
                    extractable: how & 1 == 1,
                    uses: self.byte()?,
                    bits: self.number()?,
                    bytes: self.bytes()?,
                }))
            }
            _ => return None,
        })
    }
}

/// The items in some bytes; `None` when they are not what [`to_bytes`] could have made.
#[must_use]
pub fn from_bytes(bytes: &[u8]) -> Option<Vec<Item>> {
    let mut input = Input(bytes);
    let mut all = Vec::new();
    while !input.0.is_empty() {
        if all.len() >= MOST {
            return None;
        }
        all.push(input.item()?);
    }
    let there = |no: &No| all.get(*no as usize);
    let is_plain = |no: &No| {
        there(no).is_some_and(|i| {
            matches!(
                i,
                Item::Bool(_) | Item::Number(_) | Item::BigInt(_) | Item::Text(_)
            )
        })
    };
    let fine = all.iter().all(|item| match item {
        Item::Boxed(no) => is_plain(no),
        Item::View(kind, buffer, from, length) => {
            match (there(buffer), KINDS.get(*kind as usize)) {
                (Some(Item::Buffer(b)), Some((_, size))) => {
                    let bytes = (*length as usize).checked_mul(*size);
                    let end = bytes.and_then(|n| n.checked_add(*from as usize));
                    end.is_some_and(|e| e <= b.len()) && (*from as usize).is_multiple_of(*size)
                }
                _ => false,
            }
        }
        Item::Array(_, own) | Item::Object(own) => own.iter().all(|(_, no)| there(no).is_some()),
        Item::Map(own) => own.iter().all(|(a, b)| there(a).and(there(b)).is_some()),
        Item::Set(own) => own.iter().all(|no| there(no).is_some()),
        Item::Pixels((w, h), b) | Item::Bitmap((w, h), b) => {
            let all = u64::from(*w).checked_mul(u64::from(*h));
            all.and_then(|n| n.checked_mul(4)) == Some(b.len() as u64) && !b.is_empty()
        }
        Item::Key(key) => key.kind <= Key::PRIVATE,
        _ => true,
    });
    (fine && !all.is_empty()).then_some(all)
}

/// The views of a buffer, and how many bytes each of what they show is.
pub const KINDS: [(&str, usize); 12] = [
    ("DataView", 1),
    ("Int8Array", 1),
    ("Uint8Array", 1),
    ("Uint8ClampedArray", 1),
    ("Int16Array", 2),
    ("Uint16Array", 2),
    ("Int32Array", 4),
    ("Uint32Array", 4),
    ("BigInt64Array", 8),
    ("BigUint64Array", 8),
    ("Float32Array", 4),
    ("Float64Array", 8),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn units(s: &str) -> Units {
        s.encode_utf16().collect()
    }

    #[test]
    fn what_is_written_is_read_and_nothing_else() {
        let all = vec![
            Item::Object(vec![(units("a"), 1), (units("self"), 0)]),
            Item::Array(5, vec![(units("0"), 2)]),
            Item::Map(vec![(3, 4)]),
            Item::Set(vec![5, 6]),
            Item::View(4, 7, 2, 1),
            Item::Boxed(6),
            Item::Text(vec![0xd800]),
            Item::Buffer(vec![1, 2, 3, 4]),
            Item::Undefined,
            Item::Null,
            Item::Bool(true),
            Item::Number(-0.5),
            Item::BigInt(units("-7")),
            Item::Date(1.0),
            Item::RegExp(units("a"), units("g")),
            Item::Error(units("TypeError"), Some(units("no"))),
            Item::Error(units("X"), None),
            Item::Blob(units("a/b"), Some((units("f"), 3.0)), vec![1]),
            Item::Blob(units(""), None, vec![]),
            Item::Rect(true, [1.0, 2.0, 3.0, 4.0]),
            Item::Pixels((2, 1), vec![1, 2, 3, 4, 5, 6, 7, 8]),
            Item::Bitmap((1, 1), vec![1, 2, 3, 4]),
            Item::Key(Box::new(Key {
                name: units("HMAC"),
                with: units("SHA-1"),
                kind: Key::SECRET,
                extractable: true,
                uses: 12,
                bits: 7,
                bytes: vec![2],
            })),
            Item::Text(vec![0xff, 0]),
        ];
        let bytes = to_bytes(&all);
        assert_eq!(from_bytes(&bytes), Some(all));
        for n in 0..bytes.len() {
            // Half of it is nothing, or it is all that it says.
            if let Some(part) = from_bytes(&bytes[..n]) {
                assert_eq!(to_bytes(&part), &bytes[..n]);
            }
        }
        for (what, bad) in [
            ("nothing", vec![]),
            ("something that is not there", vec![Item::Set(vec![1])]),
            ("a box of an object", vec![Item::Boxed(0)]),
            (
                "a view past the end",
                vec![Item::View(6, 1, 0, 2), Item::Buffer(vec![0; 7])],
            ),
            (
                "a view between numbers",
                vec![Item::View(6, 1, 2, 1), Item::Buffer(vec![0; 8])],
            ),
            (
                "more pixels than there are",
                vec![Item::Pixels((2, 1), vec![0; 4])],
            ),
            (
                "pixels without end",
                vec![Item::Bitmap((u32::MAX, u32::MAX), vec![0; 4])],
            ),
            ("a picture of nothing", vec![Item::Bitmap((0, 7), vec![])]),
            ("a view of no buffer", vec![Item::View(1, 0, 0, 0)]),
            (
                "a key of no kind",
                vec![Item::Key(Box::new(Key {
                    name: vec![],
                    with: vec![],
                    kind: 3,
                    extractable: false,
                    uses: 0,
                    bits: 0,
                    bytes: vec![],
                }))],
            ),
            (
                "a view of no kind",
                vec![Item::View(99, 1, 0, 0), Item::Buffer(vec![])],
            ),
        ] {
            assert_eq!(from_bytes(&to_bytes(&bad)), None, "{what}");
        }
        // What is written wide and need not be.
        assert_eq!(
            from_bytes(&[6, 3, 0x61, 1]),
            Some(vec![Item::Text(vec![0x161])])
        );
        assert_eq!(from_bytes(&[6, 3, 0x61, 0]), None);
        assert_eq!(
            from_bytes(&[6, 2, 0x61]),
            Some(vec![Item::Text(vec![0x61])])
        );
        // A list that says it is long.
        assert_eq!(from_bytes(&[15, 0xff, 0xff, 0xff, 0xff, 0x0f]), None);
    }
}
