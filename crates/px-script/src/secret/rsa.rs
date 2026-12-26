//! RSA (RFC 8017): hiding with OAEP, and signing in both ways there are.

use super::der::{self, Der};
use super::number::{self, Modulus, Number};
use crate::hash::Hash;

/// `rsaEncryption`.
const NAME: [u8; 9] = [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
/// How long a key may be, in bits. A page waits while one is used.
const LEAST: usize = 512;
const MOST: usize = 8192;

/// What only the owner of a key has.
#[derive(Clone, PartialEq, Eq)]
pub struct Own {
    pub d: Vec<u8>,
    pub p: Vec<u8>,
    pub q: Vec<u8>,
    /// `d` modulo `p - 1` and `q - 1`, and one over `q` modulo `p`.
    pub dp: Vec<u8>,
    pub dq: Vec<u8>,
    pub qi: Vec<u8>,
}

/// A key. All of its numbers have the highest byte first, and none that is nothing.
#[derive(Clone, PartialEq, Eq)]
pub struct Rsa {
    pub n: Vec<u8>,
    pub e: Vec<u8>,
    pub own: Option<Own>,
}

fn bare(bytes: &[u8]) -> Vec<u8> {
    bytes.iter().skip_while(|b| **b == 0).copied().collect()
}

impl Rsa {
    /// `None` for what can be no key.
    #[must_use]
    pub fn new(n: &[u8], e: &[u8], own: Option<Own>) -> Option<Self> {
        let key = Self {
            n: bare(n),
            e: bare(e),
            own: own.map(|o| Own {
                d: bare(&o.d),
                p: bare(&o.p),
                q: bare(&o.q),
                dp: bare(&o.dp),
                dq: bare(&o.dq),
                qi: bare(&o.qi),
            }),
        };
        let odd = |n: &[u8]| n.last().is_some_and(|b| b % 2 == 1);
        let sizes = (LEAST..=MOST).contains(&key.bits()) && key.e.len() <= key.n.len();
        let mut fits = sizes && odd(&key.n) && odd(&key.e) && key.e != [1];
        if let Some(own) = &key.own {
            let parts = key.n.len().div_ceil(8);
            let of = |b: &[u8]| number::from_bytes(b, parts);
            let (n, p, q) = (of(&key.n)?, of(&own.p)?, of(&own.q)?);
            let made = number::product(&p, &q);
            let (low, high) = made.split_at_checked(parts)?;
            fits &= low == n && high.iter().all(|p| *p == 0) && own.d.len() <= key.n.len();
        }
        fits.then_some(key)
    }

    /// How long the modulus is.
    #[must_use]
    pub fn bits(&self) -> usize {
        let top = self.n.first().map_or(0, |b| b.leading_zeros() as usize);
        self.n.len() * 8 - top
    }

    fn modulus(&self) -> Option<Modulus> {
        let parts = self.n.len().div_ceil(8);
        Modulus::new(number::from_bytes(&self.n, parts)?)
    }

    /// A number to the power that everybody knows. It may be a secret, the power is none.
    fn open(&self, m: &[u8]) -> Option<Vec<u8>> {
        let own = self.modulus()?;
        let m = number::from_bytes(m, own.parts())?;
        if number::less(&m, &own.m).1 == 0 {
            return None;
        }
        let e = number::from_bytes(&self.e, own.parts())?;
        let out = own.leave(&own.open_power(&own.enter(&m), &e));
        Some(number::to_bytes(&out, self.n.len()))
    }

    /// To the power that only the owner knows.
    fn shut(&self, c: &[u8]) -> Option<Vec<u8>> {
        let own = self.modulus()?;
        let c = number::from_bytes(c, own.parts())?;
        if number::less(&c, &own.m).1 == 0 {
            return None;
        }
        let d = number::from_bytes(&self.own.as_ref()?.d, own.parts())?;
        let made = own.leave(&own.power(&own.enter(&c), &d));
        let out = number::to_bytes(&made, self.n.len());
        // A slip in one of these would tell others the key.
        (self.open(&out)? == number::to_bytes(&c, self.n.len())).then_some(out)
    }

    /// Hide a message. `seed` has as many bytes as the hash function gives, by chance. `None`
    /// for a message that is too long.
    #[must_use]
    pub fn hide(&self, hash: Hash, label: &[u8], message: &[u8], seed: &[u8]) -> Option<Vec<u8>> {
        let size = seed.len();
        let room = self.n.len().checked_sub(2 * size + 2)?;
        let gap = room.checked_sub(message.len())?;
        let mut block = hash.of(&[label]);
        block.resize(size + gap, 0);
        block.push(1);
        block.extend(message);
        mask(hash, seed, &mut block);
        let mut seed = seed.to_vec();
        mask(hash, &block, &mut seed);
        let all: Vec<u8> = [0].into_iter().chain(seed).chain(block).collect();
        self.open(&all)
    }

    /// Back again. `None` when it was not hidden so, and nobody is told what was wrong with it.
    #[must_use]
    pub fn show(&self, hash: Hash, label: &[u8], hidden: &[u8]) -> Option<Vec<u8>> {
        if hidden.len() != self.n.len() {
            return None;
        }
        let known = hash.of(&[label]);
        let size = known.len();
        self.n.len().checked_sub(2 * size + 2)?;
        let all = self.shut(hidden)?;
        let (head, rest) = all.split_first()?;
        let (seed, block) = rest.split_at_checked(size)?;
        let (mut seed, mut block) = (seed.to_vec(), block.to_vec());
        mask(hash, &block, &mut seed);
        mask(hash, &seed, &mut block);
        let (label, rest) = block.split_at_checked(size)?;
        let mut wrong = u64::from(*head);
        wrong |= label
            .iter()
            .zip(&known)
            .fold(0, |w, (a, b)| w | u64::from(a ^ b));
        // Where the first byte is that is something, which has to be a one.
        let (mut looking, mut at) = (u64::MAX, 0);
        for (n, b) in rest.iter().enumerate() {
            let is_one = super::is_same(u64::from(*b), 1);
            let is_none = super::is_same(u64::from(*b), 0);
            at |= looking & is_one & n as u64;
            wrong |= looking & !is_one & !is_none;
            looking &= is_none;
        }
        wrong |= looking;
        if wrong != 0 {
            return None;
        }
        rest.get(at as usize + 1..).map(<[u8]>::to_vec)
    }

    /// Sign in the older way (`RSASSA-PKCS1-v1_5`).
    #[must_use]
    pub fn sign(&self, hash: Hash, message: &[u8]) -> Option<Vec<u8>> {
        self.shut(&older(hash, message, self.n.len())?)
    }

    #[must_use]
    pub fn is_signed(&self, hash: Hash, message: &[u8], by: &[u8]) -> bool {
        let made = older(hash, message, self.n.len());
        by.len() == self.n.len() && made.is_some() && self.open(by) == made
    }

    /// Sign in the newer way (`RSA-PSS`), with some salt.
    #[must_use]
    pub fn sign_salted(&self, hash: Hash, message: &[u8], salt: &[u8]) -> Option<Vec<u8>> {
        let len = (self.bits() - 1).div_ceil(8);
        let sum = salted(hash, message, salt);
        let gap = len.checked_sub(sum.len() + salt.len() + 2)?;
        let mut block = vec![0; gap];
        block.push(1);
        block.extend(salt);
        mask(hash, &sum, &mut block);
        *block.first_mut()? &= self.top();
        block.extend(sum);
        block.push(0xbc);
        self.shut(&block)
    }

    #[must_use]
    pub fn is_signed_salted(&self, hash: Hash, message: &[u8], salt: usize, by: &[u8]) -> bool {
        self.has_salted(hash, message, salt, by).unwrap_or(false)
    }

    fn has_salted(&self, hash: Hash, message: &[u8], salt: usize, by: &[u8]) -> Option<bool> {
        if by.len() != self.n.len() {
            return Some(false);
        }
        let len = (self.bits() - 1).div_ceil(8);
        let all = self.open(by)?;
        let (over, all) = all.split_at_checked(self.n.len() - len)?;
        let (end, all) = all.split_last()?;
        let size = hash.of(&[]).len();
        let (block, sum) = all.split_at_checked(all.len().checked_sub(size)?)?;
        let gap = block.len().checked_sub(salt.checked_add(1)?)?;
        let fits =
            over.iter().all(|b| *b == 0) && *end == 0xbc && block.first()? & !self.top() == 0;
        let mut block = block.to_vec();
        mask(hash, sum, &mut block);
        *block.first_mut()? &= self.top();
        let (nothing, rest) = block.split_at_checked(gap)?;
        let (one, salt) = rest.split_first()?;
        let fits = fits && nothing.iter().all(|b| *b == 0) && *one == 1;
        Some(fits && salted(hash, message, salt) == sum)
    }

    /// The bits of the first byte that a salted signature has.
    fn top(&self) -> u8 {
        let bits = (self.bits() - 1) % 8;
        if bits == 0 { 0xff } else { 0xff >> (8 - bits) }
    }

    /// Make a key with a modulus of so many bits. `chance` fills what it is given.
    pub fn made(bits: usize, e: u32, chance: &mut dyn FnMut(&mut [u8]) -> bool) -> Option<Self> {
        if !(LEAST..=MOST).contains(&bits)
            || !bits.is_multiple_of(16)
            || !(3..1 << 20).contains(&e)
            || e.is_multiple_of(2)
        {
            return None;
        }
        let mut q = prime(bits / 2, e, chance)?;
        let mut p = prime(bits / 2, e, chance)?;
        // Not once in the life of the world, unless what is given for chance is none.
        if p == q {
            return None;
        }
        if number::less(&p, &q).1 != 0 {
            std::mem::swap(&mut p, &mut q);
        }
        let n = number::product(&p, &q);
        let one_less = |n: &Number| number::less(n, &number::small(1, n.len())).0;
        let all = number::product(&one_less(&p), &one_less(&q));
        // `d * e` is one more than some times `all`: those times are less than `e`.
        let rest = number::divided(&all, e).1;
        let times =
            (1..e).find(|k| u64::from(*k) * u64::from(rest) % u64::from(e) == u64::from(e) - 1);
        let many = number::product(&all, &[u64::from(times?)]);
        let many = number::plus(&many, &number::small(1, many.len())).0;
        let d = number::divided(&many, e).0;
        let of = |m: &Number| rest_by_even(&d, &one_less(m));
        let own = Modulus::new(p.clone())?;
        let qi = own.leave(&own.over(&own.enter(&own.rest(&q))));
        let bytes = |n: &[u64]| bare(&number::to_bytes(n, n.len() * 8));
        Self::new(
            &bytes(&n),
            &e.to_be_bytes(),
            Some(Own {
                d: bytes(&d),
                dp: bytes(&of(&p)),
                dq: bytes(&of(&q)),
                p: bytes(&p),
                q: bytes(&q),
                qi: bytes(&qi),
            }),
        )
    }

    /// As others keep them: `spki`.
    #[must_use]
    pub fn to_public(&self) -> Vec<u8> {
        let key = der::written(der::LIST, &[&der::number(&self.n), &der::number(&self.e)]);
        der::public(&named(), &key)
    }

    /// `pkcs8`.
    #[must_use]
    pub fn to_private(&self) -> Option<Vec<u8>> {
        let o = self.own.as_ref()?;
        let all = [
            &[][..],
            &self.n,
            &self.e,
            &o.d,
            &o.p,
            &o.q,
            &o.dp,
            &o.dq,
            &o.qi,
        ];
        let all = all.map(der::number);
        let all: Vec<&[u8]> = all.iter().map(Vec::as_slice).collect();
        Some(der::private(&named(), &der::written(der::LIST, &all)))
    }

    #[must_use]
    pub fn from_public(bytes: &[u8]) -> Option<Self> {
        let (of, key) = der::read_public(bytes)?;
        is_named(of)?;
        let mut all = Der(key);
        let mut own = all.list()?;
        let (n, e) = (own.number()?, own.number()?);
        if !all.is_done() || !own.is_done() {
            return None;
        }
        Self::new(n, e, None)
    }

    #[must_use]
    pub fn from_private(bytes: &[u8]) -> Option<Self> {
        let (of, key) = der::read_private(bytes)?;
        is_named(of)?;
        let mut all = Der(key);
        let mut own = all.list()?;
        let mut next = || own.number().map(<[u8]>::to_vec);
        if !next()?.is_empty() {
            return None;
        }
        let (n, e) = (next()?, next()?);
        let parts = Own {
            d: next()?,
            p: next()?,
            q: next()?,
            dp: next()?,
            dq: next()?,
            qi: next()?,
        };
        if !all.is_done() || !own.is_done() {
            return None;
        }
        Self::new(&n, &e, Some(parts))
    }
}

fn named() -> Vec<u8> {
    let name = der::written(der::NAME, &[&NAME]);
    [name, der::written(der::NOTHING, &[])].concat()
}

fn is_named(mut of: Der<'_>) -> Option<()> {
    let is = of.next(der::NAME)? == NAME;
    let nothing = of.next(der::NOTHING)?.is_empty();
    (is && nothing && of.is_done()).then_some(())
}

/// `MGF1`: go over `data` with what the hash function makes of a seed.
fn mask(hash: Hash, seed: &[u8], data: &mut [u8]) {
    let size = hash.of(&[]).len();
    for (n, part) in data.chunks_mut(size).enumerate() {
        let made = hash.of(&[seed, &(n as u32).to_be_bytes()]);
        for (d, m) in part.iter_mut().zip(made) {
            *d ^= m;
        }
    }
}

fn salted(hash: Hash, message: &[u8], salt: &[u8]) -> Vec<u8> {
    hash.of(&[&[0; 8], &hash.of(&[message]), salt])
}

/// What is signed in the older way: the sum of the message, and what that is called.
fn older(hash: Hash, message: &[u8], len: usize) -> Option<Vec<u8>> {
    let name: &[u8] = match hash {
        Hash::Sha1 => &[0x2b, 0x0e, 0x03, 0x02, 0x1a],
        Hash::Sha256 => &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01],
        Hash::Sha384 => &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02],
        Hash::Sha512 => &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03],
    };
    let name = der::written(der::NAME, &[name]);
    let of = der::written(der::LIST, &[&name, &der::written(der::NOTHING, &[])]);
    let sum = der::written(der::BYTES, &[&hash.of(&[message])]);
    let end = der::written(der::LIST, &[&of, &sum]);
    let fill = len.checked_sub(end.len() + 3).filter(|n| *n >= 8)?;
    let mut out = vec![0, 1];
    out.resize(2 + fill, 0xff);
    out.push(0);
    out.extend(end);
    Some(out)
}

/// What is left of `n` by an even number, bit by bit.
fn rest_by_even(n: &[u64], by: &[u64]) -> Number {
    // Twice the rest is less than this has room for.
    let mut by = by.to_vec();
    by.push(0);
    let mut out = vec![0; by.len()];
    for part in n.iter().rev() {
        for at in (0..64).rev() {
            let mut carry = part >> at & 1;
            for p in &mut out {
                let next = *p >> 63;
                *p = *p << 1 | carry;
                carry = next;
            }
            let (d, under) = number::less(&out, &by);
            out = number::chosen(under, &out, &d);
        }
    }
    out.pop();
    out
}

/// Whether `e` and one less than what leaves `rest` by it have no divisor in common.
fn has_none(rest: u32, e: u32) -> bool {
    let (mut a, mut b) = (e, (rest + e - 1) % e);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a == 1
}

/// A prime of so many bits, the highest two of which are set, that `e` has nothing in common
/// with once it is one less.
fn prime(bits: usize, e: u32, chance: &mut dyn FnMut(&mut [u8]) -> bool) -> Option<Number> {
    let small: Vec<u32> = (3..2000u32)
        .step_by(2)
        .filter(|n| {
            (3..*n)
                .step_by(2)
                .take_while(|d| d * d <= *n)
                .all(|d| n % d != 0)
        })
        .collect();
    // A few of these are enough, unless what is given for chance is none.
    for _ in 0..100 {
        let mut bytes = vec![0; bits / 8];
        if !chance(&mut bytes) {
            return None;
        }
        *bytes.first_mut()? |= 0xc0;
        *bytes.last_mut()? |= 1;
        let mut n = number::from_bytes(&bytes, (bits / 8).div_ceil(8))?;
        // What is near is as good as another, for a while.
        let mut rests: Vec<u32> = small.iter().map(|s| number::divided(&n, *s).1).collect();
        for _ in 0..bits * 2 {
            let is_free = rests.iter().all(|r| *r != 0);
            if is_free && has_none(number::divided(&n, e).1, e) && is_prime(&n, chance)? {
                return Some(n);
            }
            let (next, over) = number::plus(&n, &number::small(2, n.len()));
            if over != 0 {
                break;
            }
            n = next;
            for (r, s) in rests.iter_mut().zip(&small) {
                *r = (*r + 2) % s;
            }
        }
    }
    None
}

/// Miller and Rabin's test, often enough for one in 2^64 to pass that is none.
fn is_prime(n: &Number, chance: &mut dyn FnMut(&mut [u8]) -> bool) -> Option<bool> {
    let own = Modulus::new(n.clone())?;
    let one = own.one();
    let other = own.sub(&vec![0; n.len()], &one);
    let mut odd = number::less(n, &number::small(1, n.len())).0;
    let mut twos = 0;
    while odd.first()?.is_multiple_of(2) {
        odd = number::divided(&odd, 2).0;
        twos += 1;
    }
    for round in 0..32 {
        let mut bytes = vec![0; n.len() * 8];
        if !chance(&mut bytes) {
            return None;
        }
        let base = own.enter(&own.rest(&number::from_bytes(&bytes, n.len())?));
        if number::is_nothing(&base) != 0 {
            continue;
        }
        let mut v = own.power(&base, &odd);
        let mut passes = v == one || v == other;
        for _ in 1..twos {
            v = own.times(&v, &v);
            passes |= v == other;
        }
        if !passes {
            return Some(false);
        }
        // A long one that passes a few times by chance is one.
        if round >= 7 && n.len() >= 8 {
            break;
        }
    }
    Some(true)
}
