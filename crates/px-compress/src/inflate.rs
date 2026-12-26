//! zlib / DEFLATE decoding, CRC-32 and Adler-32: no indexing, bounded output, no
//! allocation from input lengths.

use crate::Error;
use crate::bits::{BitReader, Huffman, Machine, Out, whole};

fn crc_table() -> &'static [u32; 256] {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        std::array::from_fn(|n| {
            let mut c = n as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            c
        })
    })
}

/// CRC-32 (IEEE) of `data`.
pub fn crc32(data: &[u8]) -> u32 {
    crc32_on(0, data)
}

/// CRC-32 of something whose beginning has the CRC-32 `so_far`, and that goes on with `data`.
pub(crate) fn crc32_on(so_far: u32, data: &[u8]) -> u32 {
    let table = crc_table();
    let mut c = !so_far;
    for &b in data {
        let idx = ((c ^ u32::from(b)) & 0xFF) as usize;
        c = table.get(idx).copied().unwrap_or(0) ^ (c >> 8);
    }
    !c
}

/// Adler-32 of `data`.
pub fn adler32(data: &[u8]) -> u32 {
    adler32_on(1, data)
}

/// As [`crc32_on`].
fn adler32_on(so_far: u32, data: &[u8]) -> u32 {
    let (mut a, mut b) = (so_far & 0xFFFF, so_far >> 16);
    for chunk in data.chunks(5552) {
        for &x in chunk {
            a += u32::from(x);
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

const LBASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEXT: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DBASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DEXT: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

/// How many bits of a code are looked up at once.
const LOOK: u32 = 10;

fn fixed_tables() -> Result<(Huffman, Huffman), Error> {
    let mut l = [0u8; 288];
    for (i, v) in l.iter_mut().enumerate() {
        *v = match i {
            0..=143 => 8,
            144..=255 => 9,
            256..=279 => 7,
            _ => 8,
        };
    }
    Ok((Huffman::new(&l, LOOK)?, Huffman::new(&[5u8; 30], LOOK)?))
}

/// The next letter, or some that were there before. Whether the block is over.
#[inline]
fn one(r: &mut BitReader, out: &mut Out, (lit, dist): &(Huffman, Huffman)) -> Result<bool, Error> {
    let sym = usize::from(lit.decode(r)?);
    if sym < 256 {
        out.push(sym as u8)?;
    } else if sym == 256 {
        return Ok(true);
    } else {
        let li = sym - 257;
        let (Some(&lb), Some(&le)) = (LBASE.get(li), LEXT.get(li)) else {
            return Err(Error::Malformed("bad length symbol"));
        };
        let len = usize::from(lb) + r.bits(u32::from(le))? as usize;
        let di = usize::from(dist.decode(r)?);
        let (Some(&db), Some(&de)) = (DBASE.get(di), DEXT.get(di)) else {
            return Err(Error::Malformed("bad distance symbol"));
        };
        let d = usize::from(db) + r.bits(u32::from(de))? as usize;
        out.copy(d, len)?;
    }
    Ok(false)
}

fn read_dynamic(r: &mut BitReader) -> Result<(Huffman, Huffman), Error> {
    const ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    let nlen = r.bits(5)? as usize + 257;
    let ndist = r.bits(5)? as usize + 1;
    let ncode = r.bits(4)? as usize + 4;
    if nlen > 286 || ndist > 30 {
        return Err(Error::Malformed("too many Huffman codes"));
    }
    let mut cl = [0u8; 19];
    for &o in ORDER.iter().take(ncode) {
        let v = r.bits(3)? as u8;
        if let Some(slot) = cl.get_mut(o) {
            *slot = v;
        }
    }
    let clh = Huffman::new(&cl, 7)?;
    let mut lengths = [0u8; 316];
    let total = nlen + ndist;
    let mut i = 0;
    while i < total {
        let sym = clh.decode(r)?;
        if sym < 16 {
            if let Some(s) = lengths.get_mut(i) {
                *s = sym as u8;
            }
            i += 1;
        } else {
            let (val, rep) = match sym {
                16 => {
                    let prev = i
                        .checked_sub(1)
                        .and_then(|j| lengths.get(j))
                        .copied()
                        .ok_or(Error::Malformed("repeat with no previous length"))?;
                    (prev, 3 + r.bits(2)? as usize)
                }
                17 => (0, 3 + r.bits(3)? as usize),
                _ => (0, 11 + r.bits(7)? as usize),
            };
            if i + rep > total {
                return Err(Error::Malformed("code length repeat overruns"));
            }
            for _ in 0..rep {
                if let Some(s) = lengths.get_mut(i) {
                    *s = val;
                }
                i += 1;
            }
        }
    }
    if lengths.get(256).copied().unwrap_or(0) == 0 {
        return Err(Error::Malformed("no end-of-block code"));
    }
    let lit = lengths
        .get(..nlen)
        .ok_or(Error::Malformed("code lengths"))?;
    let dist = lengths
        .get(nlen..total)
        .ok_or(Error::Malformed("code lengths"))?;
    Ok((Huffman::new(lit, LOOK)?, Huffman::new(dist, LOOK)?))
}

/// Where a DEFLATE stream is.
enum At {
    /// Before a block.
    Block,
    /// In one that is not packed, with so much to come.
    Stored(usize),
    Codes(Box<(Huffman, Huffman)>),
    Over,
}

/// A raw DEFLATE stream.
pub(crate) struct Inflate {
    at: At,
    /// The block is the last.
    last: bool,
}

impl Inflate {
    pub(crate) fn new() -> Inflate {
        Inflate {
            at: At::Block,
            last: false,
        }
    }

    fn block(&mut self, r: &mut BitReader<'_>) -> Result<At, Error> {
        self.last = r.bit()? == 1;
        Ok(match r.bits(2)? {
            0 => {
                r.byte_align();
                let (len, not) = (r.bits(16)?, r.bits(16)?);
                if len != !not & 0xFFFF {
                    return Err(Error::Malformed("stored block length check"));
                }
                At::Stored(len as usize)
            }
            1 => At::Codes(Box::new(fixed_tables()?)),
            2 => At::Codes(Box::new(read_dynamic(r)?)),
            _ => return Err(Error::Malformed("reserved block type")),
        })
    }
}

impl Machine for Inflate {
    fn run(&mut self, r: &mut BitReader<'_>, out: &mut Out) -> Result<(), Error> {
        loop {
            let over = match &mut self.at {
                At::Over => return Ok(()),
                At::Block => {
                    let mark = r.mark();
                    match self.block(r) {
                        Err(Error::Truncated) => {
                            r.back(mark);
                            return Err(Error::Truncated);
                        }
                        next => self.at = next?,
                    }
                    false
                }
                At::Stored(left) => {
                    let now = r.take(*left);
                    out.extend(now)?;
                    *left -= now.len();
                    if *left > 0 {
                        return Err(Error::Truncated);
                    }
                    true
                }
                At::Codes(codes) => loop {
                    let mark = r.mark();
                    match one(r, out, codes) {
                        Ok(false) => {}
                        Ok(true) => break true,
                        Err(Error::Truncated) => {
                            r.back(mark);
                            return Err(Error::Truncated);
                        }
                        Err(e) => return Err(e),
                    }
                },
            };
            if over {
                self.at = if self.last { At::Over } else { At::Block };
            }
        }
    }

    fn window(&self) -> usize {
        1 << 15
    }
}

/// Inflate a raw DEFLATE stream, refusing to produce more than `limit` bytes.
pub fn inflate(data: &[u8], limit: usize) -> Result<Vec<u8>, Error> {
    inflate_prefix(data, limit).map(|(out, _)| out)
}

/// As [`inflate`], with the number of input bytes the stream took: what follows it
/// is the caller's.
pub fn inflate_prefix(data: &[u8], limit: usize) -> Result<(Vec<u8>, usize), Error> {
    whole(Inflate::new(), data, limit)
}

/// A zlib stream (RFC 1950).
pub(crate) struct Zlib {
    begun: bool,
    inner: Inflate,
    /// The Adler-32 of what has been written.
    sum: u32,
    over: bool,
    /// Bare DEFLATE is taken for it too.
    bare: Option<bool>,
}

impl Zlib {
    /// With `lenient`, what does not begin as zlib does is DEFLATE without it.
    pub(crate) fn new(lenient: bool) -> Zlib {
        Zlib {
            begun: false,
            inner: Inflate::new(),
            sum: 1,
            over: false,
            bare: lenient.then_some(false),
        }
    }

    fn head(&mut self, r: &mut BitReader<'_>) -> Result<(), Error> {
        let mark = r.mark();
        let (cmf, flg) = match (r.bits(8), r.bits(8)) {
            (Ok(cmf), Ok(flg)) => (cmf, flg),
            _ => {
                r.back(mark);
                return Err(Error::Truncated);
            }
        };
        if cmf & 0x0F != 8 || cmf >> 4 > 7 || !((cmf << 8) | flg).is_multiple_of(31) {
            if self.bare.is_none() {
                return Err(Error::Malformed("bad zlib header"));
            }
            self.bare = Some(true);
            r.back(mark);
        } else if flg & 0x20 != 0 {
            return Err(Error::Unsupported("zlib preset dictionary"));
        }
        self.begun = true;
        Ok(())
    }
}

impl Machine for Zlib {
    fn run(&mut self, r: &mut BitReader<'_>, out: &mut Out) -> Result<(), Error> {
        if self.over {
            return Ok(());
        }
        if !self.begun {
            self.head(r)?;
        }
        let from = out.len();
        let ran = self.inner.run(r, out);
        self.sum = adler32_on(self.sum, out.since(from));
        ran?;
        if self.bare != Some(true) {
            let sum = r.rest().first_chunk::<4>().ok_or(Error::Truncated)?;
            if self.sum != u32::from_be_bytes(*sum) {
                return Err(Error::Malformed("zlib Adler-32 mismatch"));
            }
            r.take(4);
        }
        self.over = true;
        Ok(())
    }

    fn window(&self) -> usize {
        self.inner.window()
    }
}

/// Decompress a zlib stream into at most `limit` bytes and check its Adler-32. What follows
/// it is not looked at.
pub fn zlib_decompress(z: &[u8], limit: usize) -> Result<Vec<u8>, Error> {
    whole(Zlib::new(false), z, limit).map(|(out, _)| out)
}

/// What can be had of a zlib stream: at most `limit` bytes, up to where it ends, is cut off
/// or goes wrong. Its checksum is not looked at.
#[must_use]
pub fn zlib_so_far(z: &[u8], limit: usize) -> Vec<u8> {
    // A piece that ends past the limit is refused as a whole, and none is longer than this.
    let room = limit.saturating_add(1 << 16);
    let (mut r, mut out) = (BitReader::new(z), Out::new(room));
    // Where it stops is all that can be said of it.
    let _ = Zlib::new(false).run(&mut r, &mut out);
    let mut out = out.into_all();
    out.truncate(limit);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_known_answers() {
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn adler32_known_answers() {
        assert_eq!(adler32(b""), 1);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    }

    #[test]
    fn stored_and_fixed_by_hand() {
        // Stored block: BFINAL=1 BTYPE=00, LEN=3, NLEN=!3, "abc".
        let s = [0x01, 3, 0, 0xFC, 0xFF, b'a', b'b', b'c'];
        assert_eq!(inflate(&s, 3).unwrap(), b"abc");
        // zlib.compress(b"a"*10) with fixed Huffman: 4b 4c 84 01 00
        let f = [0x4B, 0x4C, 0x84, 0x01, 0x00];
        assert_eq!(inflate(&f, 10).unwrap(), vec![b'a'; 10]);
        assert!(inflate(&f, 9).is_err(), "limit is enforced");
    }

    #[test]
    fn what_came_of_a_damaged_stream() {
        // "abc" as a stored block, with a checksum that is not its own.
        let z = [
            0x78, 0x01, 1, 3, 0, 0xFC, 0xFF, b'a', b'b', b'c', 9, 9, 9, 9,
        ];
        assert!(zlib_decompress(&z, 3).is_err());
        assert_eq!(zlib_so_far(&z, 3), b"abc");
        assert_eq!(zlib_so_far(&z, 2), b"ab");
        assert_eq!(zlib_so_far(&z[..9], 3), b"ab");
        assert_eq!(zlib_so_far(&z[..7], 3), b"");
        assert_eq!(zlib_so_far(b"no", 3), b"");
        assert_eq!(zlib_so_far(&[], 3), b"");
    }

    #[test]
    fn rejects_garbage() {
        assert!(inflate(&[0x07], 10).is_err()); // reserved block type 3
        assert!(zlib_decompress(&[0; 8], 10).is_err());
    }
}
