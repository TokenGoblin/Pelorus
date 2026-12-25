//! What DEFLATE and Brotli have in common: bits, prefix codes and room to write.
//!
//! Both are read by machines ([`Machine`]) that can stop at any byte: what is decided when
//! the input ends is undone up to the last thing that was read whole, and they go on from
//! there when there is more.

use crate::Error;

pub(crate) struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    acc: u64,
    n: u32,
}

impl<'a> BitReader<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        BitReader {
            data,
            pos: 0,
            acc: 0,
            n: 0,
        }
    }
    /// Have at least 57 bits, if there are as many. What is above `n` in `acc` may be the
    /// next bits already, never others.
    #[inline]
    fn refill(&mut self) {
        if let Some(Ok(eight)) = self
            .data
            .get(self.pos..self.pos + 8)
            .map(<[u8; 8]>::try_from)
        {
            self.acc |= u64::from_le_bytes(eight) << self.n;
            let whole = (63 - self.n) / 8;
            self.pos += whole as usize;
            self.n += whole * 8;
            return;
        }
        while self.n <= 56 {
            let Some(&b) = self.data.get(self.pos) else {
                break;
            };
            self.pos += 1;
            self.acc |= u64::from(b) << self.n;
            self.n += 8;
        }
    }
    /// Read `n` (<= 24) bits, least significant first.
    #[inline]
    pub(crate) fn bits(&mut self, n: u32) -> Result<u32, Error> {
        if self.n < n {
            self.refill();
            if self.n < n {
                return Err(Error::Truncated);
            }
        }
        let v = (self.acc & ((1u64 << n) - 1)) as u32;
        self.acc >>= n;
        self.n -= n;
        Ok(v)
    }
    pub(crate) fn bit(&mut self) -> Result<u32, Error> {
        self.bits(1)
    }
    /// Drop the partial byte and hand prefetched whole bytes back.
    pub(crate) fn byte_align(&mut self) {
        let whole = (self.n / 8) as usize;
        self.pos = self.pos.saturating_sub(whole);
        self.acc = 0;
        self.n = 0;
    }
    /// The next four bits, which stay. Zeros where the input ends.
    pub(crate) fn peek4(&mut self) -> u32 {
        if self.n < 4 {
            self.refill();
        }
        (self.acc & 15) as u32
    }
    /// Where it is, in bits.
    pub(crate) fn at(&self) -> usize {
        (self.pos * 8).saturating_sub(self.n as usize)
    }
    /// To go back to with [`Self::back`].
    #[inline]
    pub(crate) fn mark(&self) -> Mark {
        Mark(self.pos, self.acc, self.n)
    }
    #[inline]
    pub(crate) fn back(&mut self, to: Mark) {
        (self.pos, self.acc, self.n) = (to.0, to.1, to.2);
    }
    /// All that is left, from the next whole byte on.
    pub(crate) fn rest(&mut self) -> &'a [u8] {
        self.byte_align();
        self.data.get(self.pos..).unwrap_or_default()
    }
    /// Take at most so many whole bytes.
    pub(crate) fn take(&mut self, most: usize) -> &'a [u8] {
        let rest = self.rest();
        let now = rest.get(..most).unwrap_or(rest);
        self.pos += now.len();
        now
    }
}

/// See [`BitReader::mark`].
#[derive(Clone, Copy)]
pub(crate) struct Mark(usize, u64, u32);

/// A canonical prefix code.
pub(crate) struct Huffman {
    count: [u16; 16],
    symbol: Vec<u16>,
    /// What begins with each `look` bits: the symbol, and below it how long its code is.
    /// Without a length for a longer one, or for none.
    short: Vec<u16>,
    look: u32,
    /// The only one there is, which takes no bits.
    only: Option<u16>,
}

impl Huffman {
    /// Of the length of each symbol's code. Those of up to `look` bits are looked up in one
    /// go, and longer ones should be rare.
    pub(crate) fn new(lengths: &[u8], look: u32) -> Result<Huffman, Error> {
        let mut count = [0u16; 16];
        for &l in lengths {
            if let Some(c) = count.get_mut(usize::from(l & 15)) {
                *c += 1;
            }
        }
        let mut left: i32 = 1;
        for &c in count.iter().skip(1) {
            left = (left << 1) - i32::from(c);
            if left < 0 {
                return Err(Error::Malformed("over-subscribed Huffman code"));
            }
        }
        let mut offs = [0u16; 16];
        for l in 1..15 {
            let prev = offs.get(l).copied().unwrap_or(0);
            let c = count.get(l).copied().unwrap_or(0);
            if let Some(o) = offs.get_mut(l + 1) {
                *o = prev + c;
            }
        }
        let mut symbol = vec![0u16; lengths.len()];
        for (s, &l) in lengths.iter().enumerate() {
            if l != 0
                && let Some(o) = offs.get_mut(usize::from(l & 15))
            {
                if let Some(slot) = symbol.get_mut(usize::from(*o)) {
                    *slot = s as u16;
                }
                *o += 1;
            }
        }
        let mut short = vec![0u16; 1 << look];
        let (mut code, mut all) = (0u32, symbol.iter());
        for len in 1..=look {
            let n = count.get(len as usize).copied().unwrap_or(0);
            for s in all.by_ref().take(usize::from(n)) {
                // Codes come with their first bit lowest.
                let first = code.reverse_bits() >> (32 - len);
                let every = short.iter_mut().skip(first as usize).step_by(1 << len);
                every.for_each(|x| *x = (s << 4) | len as u16);
                code += 1;
            }
            code <<= 1;
        }
        Ok(Huffman {
            count,
            symbol,
            short,
            look,
            only: None,
        })
    }

    /// With this, a code of one symbol takes no bits (RFC 7932, 3.4).
    pub(crate) fn may_be_alone(mut self) -> Huffman {
        let used: u16 = self.count.iter().skip(1).sum();
        if used == 1 {
            self.only = self.symbol.first().copied();
            self.short.fill(0);
        }
        self
    }

    #[inline]
    pub(crate) fn decode(&self, r: &mut BitReader) -> Result<u16, Error> {
        if r.n < 16 {
            r.refill();
        }
        let short = self.short.get(r.acc as usize & ((1 << self.look) - 1));
        let short = short.copied().unwrap_or(0);
        let len = u32::from(short & 15);
        if len != 0 && len <= r.n {
            r.acc >>= len;
            r.n -= len;
            return Ok(short >> 4);
        }
        self.decode_long(r)
    }

    /// Bit by bit.
    fn decode_long(&self, r: &mut BitReader) -> Result<u16, Error> {
        if let Some(only) = self.only {
            return Ok(only);
        }
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for len in 1..16 {
            code |= r.bit()? as i32;
            let count = i32::from(self.count.get(len).copied().unwrap_or(0));
            if code - count < first {
                return self
                    .symbol
                    .get((index + (code - first)) as usize)
                    .copied()
                    .ok_or(Error::Malformed("bad Huffman symbol"));
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        Err(Error::Malformed("invalid Huffman code"))
    }
}

/// What has been written, never more than there may be. Its beginning goes once it has been
/// handed over and is too far back to be copied from.
pub(crate) struct Out {
    v: Vec<u8>,
    /// How much there was before `v`.
    gone: usize,
    /// How much of `v` has been handed over.
    given: usize,
    limit: usize,
}

impl Out {
    pub(crate) fn new(limit: usize) -> Out {
        Out {
            v: Vec::new(),
            gone: 0,
            given: 0,
            limit,
        }
    }

    /// How much has been written.
    pub(crate) fn len(&self) -> usize {
        self.gone + self.v.len()
    }

    /// Whether there may be so much more.
    pub(crate) fn may_have(&self, extra: usize) -> bool {
        extra <= self.limit.saturating_sub(self.len())
    }

    fn room(&mut self, extra: usize) -> Result<(), Error> {
        if !self.may_have(extra) {
            return Err(Error::TooLarge);
        }
        let need = self.v.len() + extra;
        if need > self.v.capacity() {
            let want = need
                .max(self.v.capacity().saturating_mul(2))
                .max(4096)
                .min(self.limit.saturating_sub(self.gone));
            self.v
                .try_reserve_exact(want - self.v.len())
                .map_err(|_| Error::TooLarge)?;
        }
        Ok(())
    }

    #[inline]
    pub(crate) fn push(&mut self, byte: u8) -> Result<(), Error> {
        self.room(1)?;
        self.v.push(byte);
        Ok(())
    }

    pub(crate) fn extend(&mut self, bytes: &[u8]) -> Result<(), Error> {
        self.room(bytes.len())?;
        self.v.extend_from_slice(bytes);
        Ok(())
    }

    /// `len` bytes again from `back` ago, which may reach into what is only being written.
    pub(crate) fn copy(&mut self, back: usize, len: usize) -> Result<(), Error> {
        let start = self.v.len().checked_sub(back).filter(|_| back > 0);
        let start = start.ok_or(Error::Malformed("distance too far back"))?;
        self.room(len)?;
        let mut left = len;
        while left > 0 {
            let now = left.min(self.v.len() - start);
            self.v.extend_from_within(start..start + now);
            left -= now;
        }
        Ok(())
    }

    /// The last byte, and the one before it.
    #[inline]
    pub(crate) fn last_two(&self) -> (u8, u8) {
        match self.v.as_slice() {
            [.., b, a] => (*a, *b),
            [a] => (*a, 0),
            [] => (0, 0),
        }
    }

    /// What has been written since there was so much.
    pub(crate) fn since(&self, len: usize) -> &[u8] {
        let from = len.saturating_sub(self.gone);
        self.v.get(from..).unwrap_or_default()
    }

    /// What has not been handed over, and forget what is further back than `window`.
    pub(crate) fn hand_over(&mut self, window: usize) -> Vec<u8> {
        let new = self.v.get(self.given..).unwrap_or_default().to_vec();
        if self.v.len() > window.saturating_mul(2) {
            let old = self.v.len() - window;
            self.v.drain(..old);
            self.gone += old;
        }
        self.given = self.v.len();
        new
    }

    pub(crate) fn into_all(self) -> Vec<u8> {
        self.v
    }
}

/// Something that can be unpacked bit by bit.
pub(crate) trait Machine {
    /// Go on as far as the input goes. [`Error::Truncated`] when it has to have more, with
    /// `r` behind what has been used; `Ok` when it may end here.
    fn run(&mut self, r: &mut BitReader<'_>, out: &mut Out) -> Result<(), Error>;

    /// How far back it copies from.
    fn window(&self) -> usize;
}

/// Unpack all of `data`, which is all there is. Also how much of it that took.
pub(crate) fn whole(
    mut machine: impl Machine,
    data: &[u8],
    limit: usize,
) -> Result<(Vec<u8>, usize), Error> {
    let (mut r, mut out) = (BitReader::new(data), Out::new(limit));
    machine.run(&mut r, &mut out)?;
    Ok((out.into_all(), r.at().div_ceil(8)))
}
