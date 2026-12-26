//! AES (FIPS 197) and the ways to use it that a page has: CBC, CTR and GCM (SP 800-38A and
//! -38D), and the wrapping of keys (RFC 3394).
//!
//! Eight blocks are done at once. Their bits are laid out in eight planes, one for the lowest
//! bit of each byte, one for the next, and so on, and what AES does to a byte is done to all of
//! them with `and` and `xor`. There is no table that a cache could tell of.

/// 128 bytes in planes: bit `n` of plane `p` is bit `p` of byte `n`.
type Planes = [u128; 8];

/// What a hidden key begins with.
const HEAD: u64 = 0xa6a6_a6a6_a6a6_a6a6;

/// How many bytes are done at once.
const MANY: usize = 128;

fn to_planes(bytes: &[u8; MANY]) -> Planes {
    let mut out = [0; 8];
    for (n, byte) in bytes.iter().enumerate() {
        for (p, plane) in out.iter_mut().enumerate() {
            *plane |= u128::from(byte >> p & 1) << n;
        }
    }
    out
}

fn from_planes(planes: &Planes) -> [u8; MANY] {
    let mut out = [0; MANY];
    for (n, byte) in out.iter_mut().enumerate() {
        for (p, plane) in planes.iter().enumerate() {
            *byte |= ((plane >> n & 1) as u8) << p;
        }
    }
    out
}

/// Bring a product of 15 planes back to a byte's eight: `x^8 = x^4 + x^3 + x + 1`.
fn reduce(long: &[u128; 15]) -> Planes {
    let [a, b, c, d, e, f, g, h, i, j, k, l, m, n, o] = *long;
    let (k, j, i) = (k ^ o, j ^ o ^ n, i ^ n ^ m);
    [
        a ^ i,
        b ^ j ^ i,
        c ^ k ^ j,
        d ^ l ^ k ^ i,
        e ^ m ^ l ^ j ^ i,
        f ^ n ^ m ^ k ^ j,
        g ^ o ^ n ^ l ^ k,
        h ^ o ^ m ^ l,
    ]
}

fn times(a: &Planes, b: &Planes) -> Planes {
    let mut long = [0; 15];
    for (n, x) in a.iter().enumerate() {
        for (sum, y) in long.iter_mut().skip(n).zip(b) {
            *sum ^= x & y;
        }
    }
    reduce(&long)
}

fn squared(x: &Planes) -> Planes {
    let [a, b, c, d, e, f, g, h] = *x;
    reduce(&[a, 0, b, 0, c, 0, d, 0, e, 0, f, 0, g, 0, h])
}

/// One over each byte, and nothing for nothing: its 254th power.
fn inverse(x: &Planes) -> Planes {
    let x2 = squared(x);
    let x3 = times(&x2, x);
    let x12 = squared(&squared(&x3));
    let x15 = times(&x12, &x3);
    let x240 = squared(&squared(&squared(&squared(&x15))));
    let x252 = times(&x240, &x12);
    times(&x252, &x2)
}

fn both(a: &Planes, b: &Planes) -> Planes {
    let mut out = *a;
    for (o, b) in out.iter_mut().zip(b) {
        *o ^= b;
    }
    out
}

/// Each plane of the answer is the sum of those of `x` at these distances, turned over where
/// `flips` says.
fn mixed(x: &Planes, distances: &[usize], flips: u8) -> Planes {
    let mut out = distances.iter().fold([0; 8], |sum, d| {
        let mut x = *x;
        x.rotate_left(*d);
        both(&sum, &x)
    });
    for (p, plane) in out.iter_mut().enumerate() {
        *plane ^= u128::from(flips >> p & 1).wrapping_neg();
    }
    out
}

/// `SubBytes`.
fn sub(x: &Planes) -> Planes {
    mixed(&inverse(x), &[0, 4, 5, 6, 7], 0x63)
}

fn unsub(x: &Planes) -> Planes {
    inverse(&mixed(x, &[2, 5, 7], 0x05))
}

/// The bits of byte 0 of each block, and of every fourth from there: a row.
const ROW: u128 = 0x1111_1111_1111_1111_1111_1111_1111_1111;
/// The bits of byte 0 of each block.
const FIRST: u128 = 0x0001_0001_0001_0001_0001_0001_0001_0001;

/// Turn the rows of each block by as many columns as they are down, or back.
fn shift(x: &Planes, back: bool) -> Planes {
    x.map(|plane| {
        let mut out = plane & ROW;
        for row in 1..4 {
            let of = plane & ROW << row;
            let by = if back { 16 - 4 * row } else { 4 * row };
            // The lowest `16 - by` bits of each 16.
            let low = FIRST * (u128::from(u16::MAX) >> by);
            out |= of >> by & low | of << (16 - by) & !low;
        }
        out
    })
}

/// What is `by` rows down in the same column.
fn down(plane: u128, by: u32) -> u128 {
    let low = ROW * (0xf >> by);
    plane >> by & low | plane << (4 - by) & !low
}

fn doubled(x: &Planes) -> Planes {
    let [a, b, c, d, e, f, g, h] = *x;
    [h, a ^ h, b, c ^ h, d ^ h, e, f, g]
}

/// `MixColumns`: twice each byte, three times the next one, and the other two.
fn mix(x: &Planes) -> Planes {
    let next = x.map(|p| down(p, 1));
    let two = both(x, &next);
    both(&both(&doubled(&two), &next), &two.map(|p| down(p, 2)))
}

/// Its inverse is itself three times over.
fn unmix(x: &Planes) -> Planes {
    mix(&mix(&mix(x)))
}

/// A key, made ready: what is added first, between the rounds, and last.
pub struct Aes {
    first: Planes,
    middle: Vec<Planes>,
    last: Planes,
}

impl Aes {
    /// `None` for a key that is not 16, 24 or 32 bytes long.
    #[must_use]
    pub fn new(key: &[u8]) -> Option<Self> {
        if !matches!(key.len(), 16 | 24 | 32) {
            return None;
        }
        let size = key.len() / 4;
        let mut words: Vec<[u8; 4]> = key.as_chunks::<4>().0.to_vec();
        let mut round = 1u8;
        for n in size..(size + 7) * 4 {
            let mut w = *words.last()?;
            if n.is_multiple_of(size) {
                w.rotate_left(1);
                w = sub_word(w);
                w[0] ^= round;
                round = (round << 1) ^ ((round >> 7) * 0x1b);
            } else if size > 6 && n % size == 4 {
                w = sub_word(w);
            }
            for (a, b) in w.iter_mut().zip(words.get(n - size)?) {
                *a ^= b;
            }
            words.push(w);
        }
        let mut rounds = words.as_chunks::<4>().0.iter().map(|four| {
            let mut all = [0; MANY];
            for (a, b) in all.iter_mut().zip(four.iter().flatten().cycle()) {
                *a = *b;
            }
            to_planes(&all)
        });
        let first = rounds.next()?;
        let mut middle: Vec<Planes> = rounds.collect();
        let last = middle.pop()?;
        Some(Self {
            first,
            middle,
            last,
        })
    }

    fn forward(&self, blocks: &mut [u8; MANY]) {
        let mut x = both(&to_planes(blocks), &self.first);
        for key in &self.middle {
            x = both(&mix(&shift(&sub(&x), false)), key);
        }
        *blocks = from_planes(&both(&shift(&sub(&x), false), &self.last));
    }

    fn back(&self, blocks: &mut [u8; MANY]) {
        let mut x = both(&to_planes(blocks), &self.last);
        x = unsub(&shift(&x, true));
        for key in self.middle.iter().rev() {
            x = unsub(&shift(&unmix(&both(&x, key)), true));
        }
        *blocks = from_planes(&both(&x, &self.first));
    }

    fn one(&self, block: [u8; 16]) -> [u8; 16] {
        first(block, |b| self.forward(b))
    }

    fn one_back(&self, block: [u8; 16]) -> [u8; 16] {
        first(block, |b| self.back(b))
    }

    /// Add to `data` what the key makes of the counts from `count` on, of which only the lowest
    /// `bits` go up.
    fn count_over(&self, data: &mut [u8], count: [u8; 16], bits: u32) {
        let start = u128::from_be_bytes(count);
        let mask = u128::MAX >> (128 - bits);
        let mut n = 0u128;
        for part in data.chunks_mut(MANY) {
            let mut blocks = [0; MANY];
            for block in blocks.as_chunks_mut::<16>().0 {
                let low = start.wrapping_add(n) & mask;
                *block = (start & !mask | low).to_be_bytes();
                n = n.wrapping_add(1);
            }
            self.forward(&mut blocks);
            for (d, b) in part.iter_mut().zip(blocks) {
                *d ^= b;
            }
        }
    }

    /// CTR, both ways. `None` when the counts would come round.
    #[must_use]
    pub fn ctr(&self, data: &[u8], count: [u8; 16], bits: u32) -> Option<Vec<u8>> {
        let blocks = data.len().div_ceil(16) as u128;
        if bits == 0 || bits > 128 || bits < 128 && blocks > 1 << bits {
            return None;
        }
        let mut out = data.to_vec();
        self.count_over(&mut out, count, bits);
        Some(out)
    }

    /// CBC, filled up as PKCS #7 has it.
    #[must_use]
    pub fn cbc(&self, data: &[u8], iv: [u8; 16]) -> Vec<u8> {
        let mut out = data.to_vec();
        let more = 16 - data.len() % 16;
        out.resize(data.len() + more, more as u8);
        let mut last = iv;
        for block in out.as_chunks_mut::<16>().0 {
            last = self.one(xor(*block, last));
            *block = last;
        }
        out
    }

    /// Back again. `None` when that was not what it was made from: one is told nothing more.
    #[must_use]
    pub fn uncbc(&self, data: &[u8], iv: [u8; 16]) -> Option<Vec<u8>> {
        if data.is_empty() || !data.len().is_multiple_of(16) {
            return None;
        }
        let mut out = Vec::with_capacity(data.len());
        let mut before = iv;
        for part in data.chunks(MANY) {
            let mut blocks = [0; MANY];
            put(&mut blocks, part);
            self.back(&mut blocks);
            for (made, from) in blocks.as_chunks::<16>().0.iter().zip(part.as_chunks().0) {
                out.extend(xor(*made, before));
                before = *from;
            }
        }
        let more = *out.last()?;
        let fill = out.iter().rev().take(16).enumerate();
        // Every byte of the last block is looked at, whatever the last one says.
        let wrong = fill.fold(0u32, |wrong, (n, b)| {
            let counts = u32::from(n as u8).wrapping_sub(u32::from(more)) >> 31;
            wrong | (counts * u32::from(b ^ more))
        });
        let fits = u32::from(more).wrapping_sub(1) < 16;
        if wrong != 0 || !fits {
            return None;
        }
        out.truncate(out.len() - usize::from(more));
        Some(out)
    }

    /// GCM: what is hidden, and the first `tag` bytes of what shows that nobody changed it.
    #[must_use]
    pub fn gcm(&self, data: &[u8], iv: &[u8], also: &[u8], tag: usize) -> Vec<u8> {
        let hash = u128::from_be_bytes(self.one([0; 16]));
        let start = start(hash, iv);
        let mut out = data.to_vec();
        self.count_over(&mut out, after(start), 32);
        let sum = self.seal(hash, start, &out, also);
        out.extend(sum.into_iter().take(tag));
        out
    }

    /// Back again. `None` when somebody changed it.
    #[must_use]
    pub fn ungcm(&self, data: &[u8], iv: &[u8], also: &[u8], tag: usize) -> Option<Vec<u8>> {
        let (hidden, seal) = data.split_at_checked(data.len().checked_sub(tag)?)?;
        let hash = u128::from_be_bytes(self.one([0; 16]));
        let start = start(hash, iv);
        let sum = self.seal(hash, start, hidden, also);
        if !super::are_same(sum.get(..tag)?, seal) {
            return None;
        }
        let mut out = hidden.to_vec();
        self.count_over(&mut out, after(start), 32);
        Some(out)
    }

    fn seal(&self, hash: u128, start: [u8; 16], hidden: &[u8], also: &[u8]) -> [u8; 16] {
        let mut sum = Sum { hash, sum: 0 };
        sum.take(also);
        sum.take(hidden);
        let bits = |b: &[u8]| (b.len() as u128) * 8;
        sum.block(bits(also) << 64 | bits(hidden));
        xor(sum.sum.to_be_bytes(), self.one(start))
    }

    /// A key hidden with another. `None` for one that is not made of eights, at least two.
    #[must_use]
    pub fn wrap(&self, key: &[u8]) -> Option<Vec<u8>> {
        if key.len() < 16 || !key.len().is_multiple_of(8) {
            return None;
        }
        let mut parts: Vec<[u8; 8]> = key.as_chunks::<8>().0.to_vec();
        let mut head = HEAD;
        let mut n = 0u64;
        for _ in 0..6 {
            for part in &mut parts {
                n += 1;
                (head, *part) = halves(self.one(joined(head, *part)));
                head ^= n;
            }
        }
        Some(
            head.to_be_bytes()
                .into_iter()
                .chain(parts.concat())
                .collect(),
        )
    }

    /// Back again. `None` when that is no key hidden with this one.
    #[must_use]
    pub fn unwrap(&self, hidden: &[u8]) -> Option<Vec<u8>> {
        if hidden.len() < 24 || !hidden.len().is_multiple_of(8) {
            return None;
        }
        let (head, parts) = hidden.as_chunks::<8>().0.split_first()?;
        let (mut head, mut parts) = (u64::from_be_bytes(*head), parts.to_vec());
        let mut n = 6 * parts.len() as u64;
        for _ in 0..6 {
            for part in parts.iter_mut().rev() {
                (head, *part) = halves(self.one_back(joined(head ^ n, *part)));
                n -= 1;
            }
        }
        (super::is_same(head, HEAD) != 0).then(|| parts.concat())
    }
}

/// The bytes, at the beginning.
fn put(into: &mut [u8], bytes: &[u8]) {
    for (i, b) in into.iter_mut().zip(bytes) {
        *i = *b;
    }
}

fn first<const N: usize>(bytes: [u8; N], f: impl FnOnce(&mut [u8; MANY])) -> [u8; N] {
    let mut all = [0; MANY];
    put(&mut all, &bytes);
    f(&mut all);
    let mut out = bytes;
    put(&mut out, &all);
    out
}

fn sub_word(w: [u8; 4]) -> [u8; 4] {
    first(w, |all| *all = from_planes(&sub(&to_planes(all))))
}

fn xor(a: [u8; 16], b: [u8; 16]) -> [u8; 16] {
    (u128::from_be_bytes(a) ^ u128::from_be_bytes(b)).to_be_bytes()
}

fn joined(a: u64, b: [u8; 8]) -> [u8; 16] {
    (u128::from(a) << 64 | u128::from(u64::from_be_bytes(b))).to_be_bytes()
}

fn halves(all: [u8; 16]) -> (u64, [u8; 8]) {
    let all = u128::from_be_bytes(all);
    ((all >> 64) as u64, (all as u64).to_be_bytes())
}

/// Where GCM begins to count.
fn start(hash: u128, iv: &[u8]) -> [u8; 16] {
    if iv.len() == 12 {
        let mut out = 1u128.to_be_bytes();
        put(&mut out, iv);
        return out;
    }
    let mut sum = Sum { hash, sum: 0 };
    sum.take(iv);
    sum.block((iv.len() as u128) * 8);
    sum.sum.to_be_bytes()
}

fn after(count: [u8; 16]) -> [u8; 16] {
    let n = u128::from_be_bytes(count);
    let low = (n as u32).wrapping_add(1);
    (n >> 32 << 32 | u128::from(low)).to_be_bytes()
}

/// GHASH.
struct Sum {
    hash: u128,
    sum: u128,
}

impl Sum {
    fn block(&mut self, block: u128) {
        let (x, mut v, mut z) = (self.sum ^ block, self.hash, 0);
        for n in (0..128).rev() {
            z ^= v & std::hint::black_box(x >> n & 1).wrapping_neg();
            v = v >> 1 ^ (v & 1).wrapping_neg() & 0xe1 << 120;
        }
        self.sum = z;
    }

    fn take(&mut self, bytes: &[u8]) {
        for part in bytes.chunks(16) {
            let mut block = [0; 16];
            put(&mut block, part);
            self.block(u128::from_be_bytes(block));
        }
    }
}
