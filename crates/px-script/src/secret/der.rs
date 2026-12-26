//! As much of DER as keys are written in (X.690; RFC 5280, 5958, 8017 and 5915).

pub const NUMBER: u8 = 0x02;
pub const BITS: u8 = 0x03;
pub const BYTES: u8 = 0x04;
pub const NOTHING: u8 = 0x05;
pub const NAME: u8 = 0x06;
pub const LIST: u8 = 0x30;

/// What is left to be read.
pub struct Der<'a>(pub &'a [u8]);

impl<'a> Der<'a> {
    /// The next thing, which has to be of this kind.
    pub fn next(&mut self, kind: u8) -> Option<&'a [u8]> {
        let (first, rest) = self.0.split_first()?;
        if *first != kind {
            return None;
        }
        let (len, mut rest) = rest.split_first()?;
        let mut size = usize::from(*len);
        if size > 0x80 {
            let (digits, after) = rest.split_at_checked(size - 0x80)?;
            // The shortest way to write it is the only one.
            if digits.len() > 4 || digits.first() == Some(&0) {
                return None;
            }
            size = digits.iter().fold(0, |n, d| n << 8 | usize::from(*d));
            if size < 0x80 {
                return None;
            }
            rest = after;
        } else if size == 0x80 {
            return None;
        }
        let (own, after) = rest.split_at_checked(size)?;
        self.0 = after;
        Some(own)
    }

    pub fn list(&mut self) -> Option<Der<'a>> {
        self.next(LIST).map(Der)
    }

    /// A number that is not below nothing, without the noughts before it.
    pub fn number(&mut self) -> Option<&'a [u8]> {
        let own = self.next(NUMBER)?;
        match own {
            [0] => Some(&[]),
            [0, high, ..] if *high >= 0x80 => own.get(1..),
            [high, ..] if (1..0x80).contains(high) => Some(own),
            _ => None,
        }
    }

    /// Bits that are whole bytes.
    pub fn bits(&mut self) -> Option<&'a [u8]> {
        self.next(BITS)?
            .split_first()
            .filter(|f| *f.0 == 0)
            .map(|f| f.1)
    }

    #[must_use]
    pub fn is_done(&self) -> bool {
        self.0.is_empty()
    }
}

#[must_use]
pub fn written(kind: u8, parts: &[&[u8]]) -> Vec<u8> {
    let len: usize = parts.iter().map(|p| p.len()).sum();
    let mut out = vec![kind];
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let digits = len.to_be_bytes();
        let some = digits.iter().skip_while(|d| **d == 0);
        let some: Vec<u8> = some.copied().collect();
        out.push(0x80 | some.len() as u8);
        out.extend(some);
    }
    out.extend(parts.iter().copied().flatten());
    out
}

#[must_use]
pub fn number(bytes: &[u8]) -> Vec<u8> {
    let at = bytes.iter().position(|b| *b != 0).unwrap_or(bytes.len());
    let bytes = bytes.get(at..).unwrap_or_default();
    match bytes.first() {
        Some(high) if *high < 0x80 => written(NUMBER, &[bytes]),
        _ => written(NUMBER, &[&[0], bytes]),
    }
}

/// What a public key is wrapped in: what it is of, and the key.
#[must_use]
pub fn public(of: &[u8], key: &[u8]) -> Vec<u8> {
    let of = written(LIST, &[of]);
    let key = written(BITS, &[&[0], key]);
    written(LIST, &[&of, &key])
}

/// The same for a private one.
#[must_use]
pub fn private(of: &[u8], key: &[u8]) -> Vec<u8> {
    let of = written(LIST, &[of]);
    let key = written(BYTES, &[key]);
    written(LIST, &[&number(&[]), &of, &key])
}

/// Read one of those: what it is of, and the key.
#[must_use]
pub fn read_public(all: &[u8]) -> Option<(Der<'_>, &[u8])> {
    let mut all = Der(all);
    let mut own = all.list()?;
    let of = own.list()?;
    let key = own.bits()?;
    (all.is_done() && own.is_done()).then_some((of, key))
}

#[must_use]
pub fn read_private(all: &[u8]) -> Option<(Der<'_>, &[u8])> {
    let mut all = Der(all);
    let mut own = all.list()?;
    // Whatever is said after the key is for others.
    own.number()?;
    let of = own.list()?;
    let key = own.next(BYTES)?;
    all.is_done().then_some((of, key))
}
