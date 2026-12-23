//! SHA-1, SHA-256, SHA-384 and SHA-512 (FIPS 180-4), HMAC (RFC 2104), PBKDF2 (RFC 8018)
//! and HKDF (RFC 5869), by hand: what `crypto.subtle` has here (ADR 068).
//!
//! A page gives the bytes and gets the answer. Nothing of the browser itself is kept safe
//! by this: connections have their own (ADR 016), and so do updates (ADR 041). Known
//! answers are in `tests/subtle.rs`, where a page asks for them.

/// The first 64 bits of the fractional parts of the cube roots of the first 80 primes. The
/// first half of each of the first 64 is what SHA-256 has.
const CUBES: [u64; 80] = [
    0x428a2f98d728ae22,
    0x7137449123ef65cd,
    0xb5c0fbcfec4d3b2f,
    0xe9b5dba58189dbbc,
    0x3956c25bf348b538,
    0x59f111f1b605d019,
    0x923f82a4af194f9b,
    0xab1c5ed5da6d8118,
    0xd807aa98a3030242,
    0x12835b0145706fbe,
    0x243185be4ee4b28c,
    0x550c7dc3d5ffb4e2,
    0x72be5d74f27b896f,
    0x80deb1fe3b1696b1,
    0x9bdc06a725c71235,
    0xc19bf174cf692694,
    0xe49b69c19ef14ad2,
    0xefbe4786384f25e3,
    0x0fc19dc68b8cd5b5,
    0x240ca1cc77ac9c65,
    0x2de92c6f592b0275,
    0x4a7484aa6ea6e483,
    0x5cb0a9dcbd41fbd4,
    0x76f988da831153b5,
    0x983e5152ee66dfab,
    0xa831c66d2db43210,
    0xb00327c898fb213f,
    0xbf597fc7beef0ee4,
    0xc6e00bf33da88fc2,
    0xd5a79147930aa725,
    0x06ca6351e003826f,
    0x142929670a0e6e70,
    0x27b70a8546d22ffc,
    0x2e1b21385c26c926,
    0x4d2c6dfc5ac42aed,
    0x53380d139d95b3df,
    0x650a73548baf63de,
    0x766a0abb3c77b2a8,
    0x81c2c92e47edaee6,
    0x92722c851482353b,
    0xa2bfe8a14cf10364,
    0xa81a664bbc423001,
    0xc24b8b70d0f89791,
    0xc76c51a30654be30,
    0xd192e819d6ef5218,
    0xd69906245565a910,
    0xf40e35855771202a,
    0x106aa07032bbd1b8,
    0x19a4c116b8d2d0c8,
    0x1e376c085141ab53,
    0x2748774cdf8eeb99,
    0x34b0bcb5e19b48a8,
    0x391c0cb3c5c95a63,
    0x4ed8aa4ae3418acb,
    0x5b9cca4f7763e373,
    0x682e6ff3d6b2b8a3,
    0x748f82ee5defb2fc,
    0x78a5636f43172f60,
    0x84c87814a1f0ab72,
    0x8cc702081a6439ec,
    0x90befffa23631e28,
    0xa4506cebde82bde9,
    0xbef9a3f7b2c67915,
    0xc67178f2e372532b,
    0xca273eceea26619c,
    0xd186b8c721c0c207,
    0xeada7dd6cde0eb1e,
    0xf57d4f7fee6ed178,
    0x06f067aa72176fba,
    0x0a637dc5a2c898a6,
    0x113f9804bef90dae,
    0x1b710b35131c471b,
    0x28db77f523047d84,
    0x32caab7b40c72493,
    0x3c9ebe0a15c9bebc,
    0x431d67c49c100d4c,
    0x4cc5d4becb3e42b6,
    0x597f299cfc657e2a,
    0x5fcb6fab3ad6faec,
    0x6c44198c4a475817,
];

/// A hash function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hash {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

impl Hash {
    pub fn named(name: &str) -> Option<Self> {
        let all = [Self::Sha1, Self::Sha256, Self::Sha384, Self::Sha512];
        all.into_iter()
            .find(|h| h.name().eq_ignore_ascii_case(name))
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Sha1 => "SHA-1",
            Self::Sha256 => "SHA-256",
            Self::Sha384 => "SHA-384",
            Self::Sha512 => "SHA-512",
        }
    }

    /// How many bytes are hashed at a time.
    pub fn block(self) -> usize {
        match self {
            Self::Sha1 | Self::Sha256 => 64,
            Self::Sha384 | Self::Sha512 => 128,
        }
    }

    /// Of the parts, one after another.
    pub fn of(self, parts: &[&[u8]]) -> Vec<u8> {
        let mut state = State::new(self);
        for part in parts {
            state.take(part);
        }
        state.done()
    }
}

/// What has been hashed so far.
#[derive(Clone)]
struct State {
    hash: Hash,
    /// Of 32 bits each but for the two long ones.
    words: [u64; 8],
    rest: Vec<u8>,
    len: u128,
}

impl State {
    fn new(hash: Hash) -> Self {
        let words = match hash {
            Hash::Sha1 => [
                0x6745_2301,
                0xefcd_ab89,
                0x98ba_dcfe,
                0x1032_5476,
                0xc3d2_e1f0,
                0,
                0,
                0,
            ],
            Hash::Sha256 => LONG.map(|w| w >> 32),
            Hash::Sha384 => [
                0xcbbb_9d5d_c105_9ed8,
                0x629a_292a_367c_d507,
                0x9159_015a_3070_dd17,
                0x152f_ecd8_f70e_5939,
                0x6733_2667_ffc0_0b31,
                0x8eb4_4a87_6858_1511,
                0xdb0c_2e0d_64f9_8fa7,
                0x47b5_481d_befa_4fa4,
            ],
            Hash::Sha512 => LONG,
        };
        Self {
            hash,
            words,
            rest: Vec::new(),
            len: 0,
        }
    }

    fn take(&mut self, mut bytes: &[u8]) {
        self.len += bytes.len() as u128;
        let size = self.hash.block();
        if !self.rest.is_empty() {
            let (now, later) = bytes.split_at(bytes.len().min(size - self.rest.len()));
            self.rest.extend_from_slice(now);
            if self.rest.len() < size {
                return;
            }
            let block = std::mem::take(&mut self.rest);
            self.block(&block);
            bytes = later;
        }
        let mut blocks = bytes.chunks_exact(size);
        for block in &mut blocks {
            self.block(block);
        }
        self.rest.extend_from_slice(blocks.remainder());
    }

    fn block(&mut self, block: &[u8]) {
        match self.hash {
            Hash::Sha1 => one(&mut self.words, block),
            Hash::Sha256 => two::<4, 64>(&mut self.words, block, &SHORT_TURNS, 32),
            Hash::Sha384 | Hash::Sha512 => two::<8, 80>(&mut self.words, block, &LONG_TURNS, 64),
        }
    }

    fn done(mut self) -> Vec<u8> {
        let bits = (self.len * 8).to_be_bytes();
        let (size, word) = (self.hash.block(), self.hash.block() / 16);
        let mut end = vec![0x80];
        let used = (self.rest.len() + 1 + word * 2) % size;
        end.resize(1 + (size - used) % size, 0);
        end.extend(bits.iter().skip(16 - word * 2));
        self.take(&end);
        let out = self.words.iter().flat_map(|w| {
            let bytes = w.to_be_bytes();
            bytes.into_iter().skip(8 - word)
        });
        let len = match self.hash {
            Hash::Sha1 => 20,
            Hash::Sha256 => 32,
            Hash::Sha384 => 48,
            Hash::Sha512 => 64,
        };
        out.take(len).collect()
    }
}

/// The first 64 bits of the fractional parts of the square roots of the first eight primes.
const LONG: [u64; 8] = [
    0x6a09_e667_f3bc_c908,
    0xbb67_ae85_84ca_a73b,
    0x3c6e_f372_fe94_f82b,
    0xa54f_f53a_5f1d_36f1,
    0x510e_527f_ade6_82d1,
    0x9b05_688c_2b3e_6c1f,
    0x1f83_d9ab_fb41_bd6b,
    0x5be0_cd19_137e_2179,
];

/// By how much words are turned in SHA-256: for the next word (two turns and a shift, twice)
/// and in a round (three turns, twice).
const SHORT_TURNS: [[u32; 3]; 4] = [[7, 18, 3], [17, 19, 10], [6, 11, 25], [2, 13, 22]];
/// The same in SHA-512.
const LONG_TURNS: [[u32; 3]; 4] = [[1, 8, 7], [19, 61, 6], [14, 18, 41], [28, 34, 39]];

/// One block of SHA-2, whose words have `BYTES` bytes and `bits` bits.
fn two<const BYTES: usize, const ROUNDS: usize>(
    state: &mut [u64; 8],
    block: &[u8],
    turns: &[[u32; 3]; 4],
    bits: u32,
) {
    let mask = u64::MAX >> (64 - bits);
    let turn = |v: u64, n: u32| (v >> n | v << (bits - n)) & mask;
    let [next0, next1, sum1, sum0] = turns;
    let near = |v: u64, t: &[u32; 3]| turn(v, t[0]) ^ turn(v, t[1]) ^ (v >> t[2]);
    let sum = |v: u64, t: &[u32; 3]| turn(v, t[0]) ^ turn(v, t[1]) ^ turn(v, t[2]);
    let mut w = [0u64; 16];
    for (word, bytes) in w.iter_mut().zip(block.as_chunks::<BYTES>().0) {
        *word = bytes.iter().fold(0, |v, b| v << 8 | u64::from(*b));
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    for (i, k) in CUBES.iter().take(ROUNDS).enumerate() {
        let now = if i < 16 {
            w[0]
        } else {
            let sum = near(w[1], next0).wrapping_add(near(w[14], next1));
            w[0].wrapping_add(w[9]).wrapping_add(sum) & mask
        };
        w.rotate_left(1);
        w[15] = now;
        let k = k >> (64 - bits);
        let one = h
            .wrapping_add(sum(e, sum1))
            .wrapping_add((e & f) ^ (!e & g))
            .wrapping_add(k)
            .wrapping_add(now);
        let other = sum(a, sum0).wrapping_add((a & b) ^ (a & c) ^ (b & c));
        (h, g, f) = (g, f, e);
        e = d.wrapping_add(one) & mask;
        (d, c, b) = (c, b, a);
        a = one.wrapping_add(other) & mask;
    }
    for (s, v) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
        *s = s.wrapping_add(v) & mask;
    }
}

/// One block of SHA-1.
fn one(state: &mut [u64; 8], block: &[u8]) {
    let mut w = [0u32; 16];
    for (word, bytes) in w.iter_mut().zip(block.as_chunks::<4>().0) {
        *word = u32::from_be_bytes(*bytes);
    }
    let mut v = [0u32; 5];
    for (v, s) in v.iter_mut().zip(state.iter()) {
        *v = *s as u32;
    }
    let [mut a, mut b, mut c, mut d, mut e] = v;
    for i in 0..80 {
        let now = if i < 16 {
            w[0]
        } else {
            (w[13] ^ w[8] ^ w[2] ^ w[0]).rotate_left(1)
        };
        w.rotate_left(1);
        w[15] = now;
        let (f, k) = match i / 20 {
            0 => ((b & c) | (!b & d), 0x5a82_7999),
            1 => (b ^ c ^ d, 0x6ed9_eba1),
            2 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
            _ => (b ^ c ^ d, 0xca62_c1d6u32),
        };
        let sum = a
            .rotate_left(5)
            .wrapping_add(f)
            .wrapping_add(e)
            .wrapping_add(k)
            .wrapping_add(now);
        (e, d, c, b, a) = (d, c, b.rotate_left(30), a, sum);
    }
    for (s, v) in state.iter_mut().zip([a, b, c, d, e]) {
        *s = u64::from((*s as u32).wrapping_add(v));
    }
}

/// HMAC with one key.
#[derive(Clone)]
pub(crate) struct Hmac {
    inner: State,
    outer: State,
}

impl Hmac {
    pub fn new(hash: Hash, key: &[u8]) -> Self {
        let mut key = if key.len() > hash.block() {
            hash.of(&[key])
        } else {
            key.to_vec()
        };
        key.resize(hash.block(), 0);
        let with = |pad: u8| {
            let mut state = State::new(hash);
            state.take(&key.iter().map(|b| b ^ pad).collect::<Vec<u8>>());
            state
        };
        Self {
            inner: with(0x36),
            outer: with(0x5c),
        }
    }

    pub fn of(&self, parts: &[&[u8]]) -> Vec<u8> {
        let mut inner = self.inner.clone();
        for part in parts {
            inner.take(part);
        }
        let mut outer = self.outer.clone();
        outer.take(&inner.done());
        outer.done()
    }
}

/// Whether both are the same, found out in a time that does not say where they differ.
pub(crate) fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |sum, (a, b)| sum | (a ^ b)) == 0
}

/// PBKDF2 with HMAC: `len` bytes.
pub(crate) fn pbkdf2(hash: Hash, secret: &[u8], salt: &[u8], rounds: u32, len: usize) -> Vec<u8> {
    let mac = Hmac::new(hash, secret);
    let mut out = Vec::with_capacity(len);
    let mut block = 1u32;
    while out.len() < len {
        let mut last = mac.of(&[salt, &block.to_be_bytes()]);
        let mut sum = last.clone();
        for _ in 1..rounds {
            last = mac.of(&[&last]);
            for (s, l) in sum.iter_mut().zip(&last) {
                *s ^= l;
            }
        }
        out.extend(sum);
        block += 1;
    }
    out.truncate(len);
    out
}

/// HKDF: `len` bytes, or none if that is more than it can give.
pub(crate) fn hkdf(
    hash: Hash,
    secret: &[u8],
    salt: &[u8],
    info: &[u8],
    len: usize,
) -> Option<Vec<u8>> {
    let mac = Hmac::new(hash, &Hmac::new(hash, salt).of(&[secret]));
    let mut out: Vec<u8> = Vec::with_capacity(len);
    let mut last: Vec<u8> = Vec::new();
    let mut block = 0u8;
    while out.len() < len {
        block = block.checked_add(1)?;
        last = mac.of(&[&last, info, &[block]]);
        out.extend(&last);
    }
    out.truncate(len);
    Some(out)
}
