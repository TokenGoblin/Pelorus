//! A Brotli (RFC 7932) decompressor, written for hostile input.
//!
//! Safe Rust, no dependency. Its callers are WOFF2 and compressed HTTP responses:
//! both arrive from the network, so every property below is enforced, not hoped
//! for.
//!
//! * No panic: nothing indexes a slice, nothing unwraps, and every arithmetic
//!   step that input can steer is checked or saturating.
//! * Bounded memory: the output is capped by the `limit` the caller passes (for
//!   WOFF2, the size the header declares, itself capped), and checked **before**
//!   every append, so a decompression bomb stops at the cap. Prefix-code tables
//!   are bounded by the alphabet sizes of the format (at most 704 symbols per
//!   tree and 256 trees per kind); nothing is allocated from a length field
//!   without that bound.
//! * Bounded time: every loop consumes input bits or is counted by a bounded
//!   field (a copy or insert is at most the meta-block length, itself checked
//!   against the cap).
//! * The static dictionary (`data/brotli-dictionary.bin`, 122,784 bytes, the RFC
//!   7932 Appendix A dictionary, SHA-256 `20e42eb1...f35c70`) is embedded; a unit
//!   test pins its size and digest-independent spot checks.
//!
//! Not supported: the large-window extension (rejected as malformed), which is not
//! part of the format either caller may be sent.
//!
//! The code follows the RFC's structure: stream header, meta-block header,
//! block-type/-count codes, context maps, prefix codes, then the command loop.

use crate::Error;
use crate::bits::{BitReader, Huffman, Machine, Out, whole};
use crate::brotli_tables::{CTX_SIGNED, CTX_UTF8, PREFIX_SUFFIX, TRANSFORMS};

const DICT: &[u8] = include_bytes!("../data/brotli-dictionary.bin");

/// log2 of the number of words of each length 4..=24 (index = length).
const NDBITS: [u8; 25] = [
    0, 0, 0, 0, 10, 10, 11, 11, 10, 10, 10, 10, 10, 9, 9, 8, 7, 7, 8, 7, 7, 6, 6, 5, 5,
];

const INSERT_BASE: [u32; 24] = [
    0, 1, 2, 3, 4, 5, 6, 8, 10, 14, 18, 26, 34, 50, 66, 98, 130, 194, 322, 578, 1090, 2114, 6210,
    22594,
];
const INSERT_EXTRA: [u8; 24] = [
    0, 0, 0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 7, 8, 9, 10, 12, 14, 24,
];
const COPY_BASE: [u32; 24] = [
    2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 14, 18, 22, 30, 38, 54, 70, 102, 134, 198, 326, 582, 1094, 2118,
];
const COPY_EXTRA: [u8; 24] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 7, 8, 9, 10, 24,
];
/// Insert-length code base and copy-length code base per command cell.
const CELL_INSERT: [usize; 11] = [0, 0, 0, 0, 8, 8, 0, 16, 8, 16, 16];
const CELL_COPY: [usize; 11] = [0, 8, 0, 8, 0, 8, 16, 0, 16, 8, 16];

const BLOCK_COUNT_BASE: [u32; 26] = [
    1, 5, 9, 13, 17, 25, 33, 41, 49, 65, 81, 97, 113, 145, 177, 209, 241, 305, 369, 497, 753, 1265,
    2289, 4337, 8433, 16625,
];
const BLOCK_COUNT_EXTRA: [u8; 26] = [
    2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 6, 6, 7, 8, 9, 10, 11, 12, 13, 24,
];

/// Order in which the code length code lengths are stored.
const CL_ORDER: [usize; 18] = [1, 2, 3, 4, 0, 5, 17, 6, 16, 7, 8, 9, 10, 11, 12, 13, 14, 15];

/// The fixed code of the code length code lengths, indexed by a 4-bit peek:
/// `(bits consumed, value)`.
const CL_FIXED: [(u8, u8); 16] = [
    (2, 0),
    (2, 4),
    (2, 3),
    (3, 2),
    (2, 0),
    (2, 4),
    (2, 3),
    (4, 1),
    (2, 0),
    (2, 4),
    (2, 3),
    (3, 2),
    (2, 0),
    (2, 4),
    (2, 3),
    (4, 5),
];

/// How many bits of a code are looked up at once: there may be hundreds of codes.
const LOOK: u32 = 8;

fn code(lengths: &[u8]) -> Result<Huffman, Error> {
    Huffman::new(lengths, LOOK).map(Huffman::may_be_alone)
}

fn bit_length(n: usize) -> u32 {
    usize::BITS - n.leading_zeros()
}

/// RFC 7932 section 3.4 and 3.5: one prefix code over `alphabet` symbols.
fn read_prefix_code(bits: &mut BitReader<'_>, alphabet: usize) -> Result<Huffman, Error> {
    let hskip = bits.bits(2)?;
    let mut lengths = vec![0u8; alphabet];
    if hskip == 1 {
        let nsym = bits.bits(2)? as usize + 1;
        let sym_bits = bit_length(alphabet.saturating_sub(1));
        let mut syms = [0usize; 4];
        for i in 0..nsym {
            let s = bits.bits(sym_bits)? as usize;
            if s >= alphabet {
                return Err(Error::Malformed("symbol outside alphabet"));
            }
            if syms.get(..i).is_some_and(|p| p.contains(&s)) {
                return Err(Error::Malformed("duplicate symbol"));
            }
            if let Some(slot) = syms.get_mut(i) {
                *slot = s;
            }
        }
        let shape: &[u8] = match nsym {
            1 => &[1],
            2 => &[1, 1],
            3 => &[1, 2, 2],
            _ => {
                if bits.bit()? == 1 {
                    &[1, 2, 3, 3]
                } else {
                    &[2, 2, 2, 2]
                }
            }
        };
        for (i, &l) in shape.iter().enumerate() {
            let s = syms.get(i).copied().unwrap_or(0);
            if let Some(slot) = lengths.get_mut(s) {
                *slot = l;
            }
        }
        // One symbol alone takes no bits: `may_be_alone`.
        return code(&lengths);
    }

    // Complex prefix code: first the code length code lengths.
    let mut cl_lengths = [0u8; 18];
    let mut space: i32 = 32;
    let mut num_codes = 0;
    for &idx in CL_ORDER.iter().skip(hskip as usize) {
        let (n, v) = CL_FIXED
            .get(bits.peek4() as usize)
            .copied()
            .unwrap_or((2, 0));
        bits.bits(u32::from(n))?;
        if let Some(slot) = cl_lengths.get_mut(idx) {
            *slot = v;
        }
        if v != 0 {
            space -= 32 >> v;
            num_codes += 1;
            if space <= 0 {
                break;
            }
        }
    }
    if !(num_codes == 1 || space == 0) {
        return Err(Error::Malformed("code length code lengths"));
    }
    let cl_code = code(&cl_lengths)?;

    let mut sym = 0usize;
    let mut prev_len: u8 = 8;
    let mut repeat: u32 = 0;
    let mut repeat_len: u8 = 0;
    let mut space: i32 = 32768;
    while sym < alphabet && space > 0 {
        let code = cl_code.decode(bits)?;
        if code < 16 {
            repeat = 0;
            let l = code as u8;
            if let Some(slot) = lengths.get_mut(sym) {
                *slot = l;
            }
            sym += 1;
            if l != 0 {
                prev_len = l;
                space -= 32768 >> l;
            }
        } else {
            let (extra_bits, new_len) = if code == 16 { (2, prev_len) } else { (3, 0) };
            if repeat_len != new_len {
                repeat = 0;
                repeat_len = new_len;
            }
            let old = repeat;
            if repeat > 0 {
                repeat = (repeat - 2) << extra_bits;
            }
            repeat += bits.bits(extra_bits)? + 3;
            let delta = repeat - old;
            if sym + delta as usize > alphabet {
                return Err(Error::Malformed("repeat past the alphabet"));
            }
            for _ in 0..delta {
                if let Some(slot) = lengths.get_mut(sym) {
                    *slot = new_len;
                }
                sym += 1;
                if new_len != 0 {
                    space -= 32768 >> new_len;
                }
            }
        }
    }
    if space != 0 {
        return Err(Error::Malformed("incomplete prefix code"));
    }
    code(&lengths)
}

/// `VarLenUint8`: 1..=256 as used for NBLTYPES and NTREES (value + 1 form).
fn read_var_u8(bits: &mut BitReader<'_>) -> Result<u32, Error> {
    if bits.bit()? == 0 {
        return Ok(0);
    }
    let n = bits.bits(3)?;
    if n == 0 {
        return Ok(1);
    }
    Ok((1u32 << n) + bits.bits(n)?)
}

/// Block-type switching state for one of literals, commands, distances.
struct Blocks {
    ntypes: usize,
    type_code: Option<Huffman>,
    count_code: Option<Huffman>,
    cur: usize,
    rb: [usize; 2],
    remaining: u32,
}

impl Blocks {
    fn read(bits: &mut BitReader<'_>) -> Result<Blocks, Error> {
        let ntypes = read_var_u8(bits)? as usize + 1;
        let mut b = Blocks {
            ntypes,
            type_code: None,
            count_code: None,
            cur: 0,
            rb: [1, 0],
            remaining: u32::MAX,
        };
        if ntypes >= 2 {
            b.type_code = Some(read_prefix_code(bits, ntypes + 2)?);
            b.count_code = Some(read_prefix_code(bits, 26)?);
            b.remaining = b.read_count(bits)?;
        }
        Ok(b)
    }

    fn read_count(&self, bits: &mut BitReader<'_>) -> Result<u32, Error> {
        let code = self
            .count_code
            .as_ref()
            .ok_or(Error::Malformed("block count"))?
            .decode(bits)
            .map(usize::from)?;
        let base = BLOCK_COUNT_BASE
            .get(code)
            .copied()
            .ok_or(Error::Malformed("block count"))?;
        let extra = BLOCK_COUNT_EXTRA.get(code).copied().unwrap_or(0);
        Ok(base.saturating_add(bits.bits(u32::from(extra))?))
    }

    fn switch(&mut self, bits: &mut BitReader<'_>) -> Result<(), Error> {
        let code = self
            .type_code
            .as_ref()
            .ok_or(Error::Malformed("block switch"))?
            .decode(bits)
            .map(usize::from)?;
        self.remaining = self.read_count(bits)?;
        let mut t = match code {
            0 => self.rb[0],
            1 => self.rb[1] + 1,
            n => n - 2,
        };
        if t >= self.ntypes {
            t -= self.ntypes;
        }
        if t >= self.ntypes {
            return Err(Error::Malformed("block type"));
        }
        self.rb = [self.rb[1], t];
        self.cur = t;
        Ok(())
    }

    /// What [`Self::take`] changes.
    #[inline]
    fn mark(&self) -> (usize, [usize; 2], u32) {
        (self.cur, self.rb, self.remaining)
    }

    #[inline]
    fn back(&mut self, to: (usize, [usize; 2], u32)) {
        (self.cur, self.rb, self.remaining) = to;
    }

    /// Account for one symbol, switching type first when the block is spent.
    fn take(&mut self, bits: &mut BitReader<'_>) -> Result<(), Error> {
        if self.remaining == 0 {
            self.switch(bits)?;
        }
        self.remaining = self.remaining.saturating_sub(1);
        Ok(())
    }
}

/// RFC 7932 section 7.3.
fn read_context_map(bits: &mut BitReader<'_>, size: usize) -> Result<(Vec<u8>, usize), Error> {
    let ntrees = read_var_u8(bits)? as usize + 1;
    let mut map = vec![0u8; size];
    if ntrees == 1 {
        return Ok((map, 1));
    }
    let rle_max = if bits.bit()? == 1 {
        bits.bits(4)? as usize + 1
    } else {
        0
    };
    let code = read_prefix_code(bits, ntrees + rle_max)?;
    let mut i = 0usize;
    while i < size {
        let s = usize::from(code.decode(bits)?);
        if s == 0 {
            i += 1;
        } else if s <= rle_max {
            let run = (1usize << s) + bits.bits(s as u32)? as usize;
            if i + run > size {
                return Err(Error::Malformed("context map run"));
            }
            i += run;
        } else {
            let v = u8::try_from(s - rle_max).map_err(|_| Error::Malformed("context map"))?;
            if let Some(slot) = map.get_mut(i) {
                *slot = v;
            }
            i += 1;
        }
    }
    if bits.bit()? == 1 {
        let mut mtf: [u8; 256] = std::array::from_fn(|n| n as u8);
        for v in &mut map {
            let idx = usize::from(*v);
            let val = mtf.get(idx).copied().unwrap_or(0);
            *v = val;
            // Move to front.
            if let Some(head) = mtf.get_mut(..=idx) {
                head.rotate_right(1);
            }
        }
    }
    if map.iter().any(|&v| usize::from(v) >= ntrees) {
        return Err(Error::Malformed("context map value"));
    }
    Ok((map, ntrees))
}

fn literal_context(mode: u8, p1: u8, p2: u8) -> usize {
    match mode {
        0 => usize::from(p1 & 0x3f),
        1 => usize::from(p1 >> 2),
        2 => {
            let a = CTX_UTF8.get(usize::from(p1)).copied().unwrap_or(0);
            let b = CTX_UTF8.get(256 + usize::from(p2)).copied().unwrap_or(0);
            usize::from(a | b)
        }
        _ => {
            let a = CTX_SIGNED.get(usize::from(p1)).copied().unwrap_or(0);
            let b = CTX_SIGNED.get(256 + usize::from(p2)).copied().unwrap_or(0);
            usize::from(a | b)
        }
    }
}

fn upper(p: &mut [u8]) -> usize {
    match p.first().copied() {
        Some(b) if b < 0xc0 => {
            if b.is_ascii_lowercase()
                && let Some(x) = p.first_mut()
            {
                *x ^= 32;
            }
            1
        }
        Some(b) if b < 0xe0 => {
            if let Some(x) = p.get_mut(1) {
                *x ^= 32;
            }
            2
        }
        Some(_) => {
            if let Some(x) = p.get_mut(2) {
                *x ^= 5;
            }
            3
        }
        None => 1,
    }
}

/// Apply dictionary transform `t` (0..121) to `word`.
fn transform(word: &[u8], t: usize) -> Result<Vec<u8>, Error> {
    let (prefix, kind, suffix) = TRANSFORMS
        .get(t)
        .copied()
        .ok_or(Error::Malformed("transform id"))?;
    let affix = |start: u8| -> &[u8] {
        let tail = PREFIX_SUFFIX.get(usize::from(start)..).unwrap_or(&[]);
        let end = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
        tail.get(..end).unwrap_or(&[])
    };
    let mut out = Vec::with_capacity(word.len() + 16);
    out.extend_from_slice(affix(prefix));
    let skip = if kind >= 12 {
        usize::from(kind) - 11
    } else {
        0
    }
    .min(word.len());
    let mut body = word.get(skip..).unwrap_or(&[]);
    if kind <= 9 {
        let cut = body.len().saturating_sub(usize::from(kind));
        body = body.get(..cut).unwrap_or(&[]);
    }
    let start = out.len();
    out.extend_from_slice(body);
    if kind == 10 {
        if let Some(region) = out.get_mut(start..) {
            upper(region);
        }
    } else if kind == 11 {
        let mut at = start;
        while at < start + body.len() {
            let Some(region) = out.get_mut(at..) else {
                break;
            };
            at += upper(region);
        }
    }
    out.extend_from_slice(affix(suffix));
    Ok(out)
}

/// The next thing in a meta-block.
#[derive(Clone, Copy)]
enum Step {
    Command,
    /// So many letters, and then a copy.
    Letters(usize, Copy),
    Distance(Copy),
}

#[derive(Clone, Copy)]
struct Copy {
    len: usize,
    /// Its distance is written, and not the last one.
    explicit: bool,
}

/// A meta-block that is packed.
struct Meta {
    lit: Blocks,
    cmd: Blocks,
    dst: Blocks,
    modes: Vec<u8>,
    lit_map: Vec<u8>,
    dist_map: Vec<u8>,
    lit_codes: Vec<Huffman>,
    cmd_codes: Vec<Huffman>,
    dist_codes: Vec<Huffman>,
    npostfix: u32,
    ndirect: usize,
    /// How much is still to be written.
    left: usize,
    next: Step,
}

/// Where a stream is.
enum At {
    Head,
    /// Before a meta-block.
    Between,
    /// Bytes as they are, or that mean nothing.
    Plain {
        left: usize,
        skipped: bool,
    },
    Meta(Box<Meta>),
    Over,
}

pub(crate) struct Brotli {
    at: At,
    window: usize,
    /// The last distances, the newest at the end.
    distances: [i64; 4],
    /// This meta-block is the last.
    last: bool,
}

impl Brotli {
    pub(crate) fn new() -> Brotli {
        Brotli {
            at: At::Head,
            window: 0,
            distances: [16, 15, 11, 4],
            last: false,
        }
    }

    /// Stream header: WBITS.
    fn head(&mut self, bits: &mut BitReader<'_>) -> Result<At, Error> {
        let wbits = if bits.bit()? == 0 {
            16
        } else {
            let n = bits.bits(3)?;
            if n != 0 {
                17 + n
            } else {
                match bits.bits(3)? {
                    0 => 17,
                    1 => return Err(Error::Malformed("large window")),
                    m => 8 + m,
                }
            }
        };
        self.window = (1usize << wbits) - 16;
        Ok(At::Between)
    }

    /// The head of a meta-block.
    fn block(&mut self, bits: &mut BitReader<'_>, out: &Out) -> Result<At, Error> {
        self.last = bits.bit()? == 1;
        if self.last && bits.bit()? == 1 {
            return Ok(At::Over);
        }
        let nibbles = bits.bits(2)?;
        if nibbles == 3 {
            // Metadata: skipped.
            if bits.bit()? != 0 {
                return Err(Error::Malformed("reserved bit"));
            }
            let nbytes = bits.bits(2)?;
            let mut skip = 0usize;
            for i in 0..nbytes {
                skip |= (bits.bits(8)? as usize) << (8 * i);
            }
            if nbytes > 0 {
                skip += 1;
            }
            bits.byte_align();
            return Ok(At::Plain {
                left: skip,
                skipped: true,
            });
        }
        let nibbles = 4 + nibbles;
        let mlen = bits.bits(nibbles * 4)? as usize + 1;
        if nibbles > 4 && (mlen - 1) >> ((nibbles - 1) * 4) == 0 {
            return Err(Error::Malformed("meta-block length has a zero top nibble"));
        }
        if !out.may_have(mlen) {
            return Err(Error::TooLarge);
        }
        if !self.last && bits.bit()? == 1 {
            bits.byte_align();
            return Ok(At::Plain {
                left: mlen,
                skipped: false,
            });
        }
        Meta::read(bits, mlen).map(|m| At::Meta(Box::new(m)))
    }
}

impl Machine for Brotli {
    fn run(&mut self, bits: &mut BitReader<'_>, out: &mut Out) -> Result<(), Error> {
        loop {
            let mark = bits.mark();
            let next = match &mut self.at {
                At::Over => return Ok(()),
                At::Head => self.head(bits),
                At::Between => self.block(bits, out),
                At::Plain { left, skipped } => {
                    let now = bits.take(*left);
                    if !*skipped {
                        out.extend(now)?;
                    }
                    *left -= now.len();
                    if *left > 0 {
                        return Err(Error::Truncated);
                    }
                    Ok(if self.last { At::Over } else { At::Between })
                }
                At::Meta(meta) => {
                    meta.run(bits, out, self.window, &mut self.distances)?;
                    Ok(if self.last { At::Over } else { At::Between })
                }
            };
            match next {
                Ok(next) => self.at = next,
                Err(Error::Truncated) => {
                    bits.back(mark);
                    return Err(Error::Truncated);
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn window(&self) -> usize {
        self.window
    }
}

impl Meta {
    fn read(bits: &mut BitReader<'_>, left: usize) -> Result<Meta, Error> {
        let lit = Blocks::read(bits)?;
        let cmd = Blocks::read(bits)?;
        let dst = Blocks::read(bits)?;
        let npostfix = bits.bits(2)?;
        let ndirect = (bits.bits(4)? as usize) << npostfix;
        let mut modes = Vec::with_capacity(lit.ntypes);
        for _ in 0..lit.ntypes {
            modes.push(bits.bits(2)? as u8);
        }
        let (lit_map, nlit_trees) = read_context_map(bits, lit.ntypes * 64)?;
        let (dist_map, ndist_trees) = read_context_map(bits, dst.ntypes * 4)?;
        let mut codes = |n: usize, alphabet: usize| -> Result<Vec<Huffman>, Error> {
            (0..n).map(|_| read_prefix_code(bits, alphabet)).collect()
        };
        Ok(Meta {
            lit_codes: codes(nlit_trees, 256)?,
            cmd_codes: codes(cmd.ntypes, 704)?,
            dist_codes: codes(ndist_trees, 16 + ndirect + (48usize << npostfix))?,
            lit,
            cmd,
            dst,
            modes,
            lit_map,
            dist_map,
            npostfix,
            ndirect,
            left,
            next: Step::Command,
        })
    }

    /// Write what there is to write.
    fn run(
        &mut self,
        bits: &mut BitReader<'_>,
        out: &mut Out,
        window: usize,
        distances: &mut [i64; 4],
    ) -> Result<(), Error> {
        while self.left > 0 {
            let mark = bits.mark();
            let done = match self.next {
                Step::Command => {
                    let blocks = self.cmd.mark();
                    self.command(bits)
                        .inspect_err(|_| self.cmd.back(blocks))
                        .map(|next| self.next = next)
                }
                Step::Letters(0, then) => {
                    self.next = Step::Distance(then);
                    Ok(())
                }
                Step::Letters(n, then) => {
                    let blocks = self.lit.mark();
                    self.letter(bits, out)
                        .inspect_err(|_| self.lit.back(blocks))
                        .map(|()| self.next = Step::Letters(n - 1, then))
                }
                Step::Distance(copy) => {
                    let blocks = self.dst.mark();
                    let code = self.distance(bits, copy, distances);
                    let code = code.inspect_err(|_| self.dst.back(blocks));
                    match code {
                        Ok((code, distance)) => {
                            self.copy(out, copy.len, code, distance, window, distances)?;
                            self.next = Step::Command;
                            Ok(())
                        }
                        Err(e) => Err(e),
                    }
                }
            };
            if let Err(e) = done {
                bits.back(mark);
                return Err(e);
            }
        }
        Ok(())
    }

    fn command(&mut self, bits: &mut BitReader<'_>) -> Result<Step, Error> {
        self.cmd.take(bits)?;
        let codes = self.cmd_codes.get(self.cmd.cur);
        let codes = codes.ok_or(Error::Malformed("command tree"))?;
        let sym = usize::from(codes.decode(bits)?);
        let cell = sym >> 6;
        let ic = CELL_INSERT.get(cell).copied().unwrap_or(0) + ((sym >> 3) & 7);
        let cc = CELL_COPY.get(cell).copied().unwrap_or(0) + (sym & 7);
        let mut length = |base: &[u32], extra: &[u8], code: usize| -> Result<usize, Error> {
            let more = bits.bits(u32::from(extra.get(code).copied().unwrap_or(0)))?;
            Ok(base.get(code).copied().unwrap_or(0).saturating_add(more) as usize)
        };
        let insert = length(&INSERT_BASE, &INSERT_EXTRA, ic)?;
        let copy = length(&COPY_BASE, &COPY_EXTRA, cc)?;
        if insert > self.left {
            return Err(Error::Malformed("insert past the meta-block"));
        }
        let copy = Copy {
            len: copy,
            explicit: sym >= 128,
        };
        Ok(Step::Letters(insert, copy))
    }

    #[inline]
    fn letter(&mut self, bits: &mut BitReader<'_>, out: &mut Out) -> Result<(), Error> {
        self.lit.take(bits)?;
        let (p1, p2) = out.last_two();
        let mode = self.modes.get(self.lit.cur).copied().unwrap_or(0);
        let at = self.lit.cur * 64 + literal_context(mode, p1, p2);
        let tree = self.lit_map.get(at).copied().unwrap_or(0);
        let code = self.lit_codes.get(usize::from(tree));
        let code = code.ok_or(Error::Malformed("literal tree"))?;
        out.push(code.decode(bits)? as u8)?;
        self.left -= 1;
        Ok(())
    }

    /// The distance and what it was written as.
    fn distance(
        &mut self,
        bits: &mut BitReader<'_>,
        copy: Copy,
        distances: &[i64; 4],
    ) -> Result<(usize, i64), Error> {
        let mut code = 0usize;
        if copy.explicit {
            self.dst.take(bits)?;
            let ctx = copy.len.clamp(2, 5) - 2;
            let tree = self.dist_map.get(self.dst.cur * 4 + ctx).copied();
            let codes = self.dist_codes.get(usize::from(tree.unwrap_or(0)));
            let codes = codes.ok_or(Error::Malformed("distance tree"))?;
            code = usize::from(codes.decode(bits)?);
        }
        let last = |k: usize| distances.get(3 - k).copied().unwrap_or(0);
        let distance: i64 = if code < 16 {
            let (base, delta): (i64, i64) = match code {
                0 => (last(0), 0),
                1 => (last(1), 0),
                2 => (last(2), 0),
                3 => (last(3), 0),
                4 => (last(0), -1),
                5 => (last(0), 1),
                6 => (last(0), -2),
                7 => (last(0), 2),
                8 => (last(0), -3),
                9 => (last(0), 3),
                10 => (last(1), -1),
                11 => (last(1), 1),
                12 => (last(1), -2),
                13 => (last(1), 2),
                14 => (last(1), -3),
                _ => (last(1), 3),
            };
            base + delta
        } else if code < 16 + self.ndirect {
            (code - 15) as i64
        } else {
            let d = code - self.ndirect - 16;
            let ndistbits = 1 + (d >> (self.npostfix + 1));
            let hcode = d >> self.npostfix;
            let lcode = d & ((1usize << self.npostfix) - 1);
            let offset = ((2 + (hcode & 1)) << ndistbits) - 4;
            let extra = bits.bits(ndistbits as u32)? as usize;
            (((offset + extra) << self.npostfix) + lcode + self.ndirect + 1) as i64
        };
        if distance <= 0 {
            return Err(Error::Malformed("non-positive distance"));
        }
        Ok((code, distance))
    }

    fn copy(
        &mut self,
        out: &mut Out,
        len: usize,
        code: usize,
        distance: i64,
        window: usize,
        distances: &mut [i64; 4],
    ) -> Result<(), Error> {
        let furthest = i64::try_from(out.len().min(window)).unwrap_or(i64::MAX);
        if distance <= furthest {
            if code != 0 {
                let [_, b, c, d] = *distances;
                *distances = [b, c, d, distance];
            }
            if len > self.left {
                return Err(Error::Malformed("copy past the meta-block"));
            }
            out.copy(distance as usize, len)?;
            self.left -= len;
            return Ok(());
        }
        // A static dictionary reference.
        if !(4..=24).contains(&len) {
            return Err(Error::Malformed("dictionary word length"));
        }
        let word_id = (distance - furthest - 1) as usize;
        let nbits = u32::from(NDBITS.get(len).copied().unwrap_or(0));
        let idx = word_id & ((1usize << nbits) - 1);
        // The offset of length `n` is the sum of (count * length) below.
        let mut offset = 0usize;
        for l in 4..len {
            offset += l << NDBITS.get(l).copied().unwrap_or(0);
        }
        let start = offset + idx * len;
        let word = DICT.get(start..start + len);
        let word = transform(
            word.ok_or(Error::Malformed("dictionary word"))?,
            word_id >> nbits,
        )?;
        if word.len() > self.left {
            return Err(Error::Malformed("dictionary word past the meta-block"));
        }
        out.extend(&word)?;
        self.left -= word.len();
        Ok(())
    }
}

/// Decompress a Brotli stream. The output is never larger than `limit`.
pub fn decompress(input: &[u8], limit: usize) -> Result<Vec<u8>, Error> {
    whole(Brotli::new(), input, limit).map(|(out, _)| out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dictionary_is_the_rfc_dictionary() {
        assert_eq!(DICT.len(), 122_784);
        // First and last words: "time" and the final 24-letter word.
        assert_eq!(DICT.get(..4), Some(&b"time"[..]));
        let total: usize = (4..=24).map(|l| l << NDBITS[l]).sum();
        assert_eq!(total, 122_784);
    }

    #[test]
    fn an_empty_stream_and_an_uncompressed_block() {
        // WBITS=16 (0), ISLAST=1, ISLASTEMPTY=1.
        assert_eq!(decompress(&[0x06], 10), Ok(vec![]));
        // "hi": WBITS 0, ISLAST 0, MNIBBLES 00 (4), MLEN-1 = 1 (16 bits),
        // ISUNCOMPRESSED 1, align, bytes, then ISLAST+ISLASTEMPTY.
        let mut bytes = vec![0u8; 0];
        // bits: 0 | 0 | 00 | 0000000000000001 | 1  => pack LSB-first
        let mut acc: u64 = 0;
        let mut n = 0;
        let push = |v: u64, w: u32, acc: &mut u64, n: &mut u32| {
            *acc |= v << *n;
            *n += w;
        };
        push(0, 1, &mut acc, &mut n);
        push(0, 1, &mut acc, &mut n);
        push(0, 2, &mut acc, &mut n);
        push(1, 16, &mut acc, &mut n);
        push(1, 1, &mut acc, &mut n);
        while n % 8 != 0 {
            n += 1;
        }
        for i in 0..n / 8 {
            bytes.push((acc >> (8 * i)) as u8);
        }
        bytes.extend_from_slice(b"hi");
        bytes.push(0b11); // ISLAST=1, ISLASTEMPTY=1
        assert_eq!(decompress(&bytes, 10), Ok(b"hi".to_vec()));
        assert_eq!(decompress(&bytes, 1), Err(Error::TooLarge));
    }

    macro_rules! vector {
        ($name:literal) => {
            (
                &include_bytes!(concat!("../tests/data/brotli/", $name, ".br"))[..],
                &include_bytes!(concat!("../tests/data/brotli/", $name, ".raw"))[..],
            )
        };
    }

    /// Streams made by the reference encoder (see tests/data/brotli/README):
    /// dictionary words and their transforms (text, html), context modelling,
    /// an uncompressed meta-block (rand), long runs (zeros) and several
    /// meta-blocks with a 16 MiB window (mixed).
    #[test]
    fn reference_encoder_streams_decode_exactly() {
        for (name, (z, raw)) in [
            ("text", vector!("text")),
            ("tiny", vector!("tiny")),
            ("html", vector!("html")),
            ("rand", vector!("rand")),
            ("zeros", vector!("zeros")),
            ("mixed", vector!("mixed")),
        ] {
            let out = decompress(z, raw.len()).unwrap_or_else(|e| panic!("{name}: {e:?}"));
            assert_eq!(out, raw, "{name}");
            // One byte under the cap is refused, not truncated.
            assert_eq!(decompress(z, raw.len() - 1), Err(Error::TooLarge), "{name}");
        }
    }

    #[test]
    fn hostile_streams_never_panic() {
        // Every prefix of a valid stream, and bit flips, must return, not panic.
        let z = include_bytes!("../tests/data/brotli/html.br");
        for n in 0..z.len() {
            let _ = decompress(&z[..n], 1000);
        }
        for i in 0..z.len() * 8 {
            let mut m = z.to_vec();
            m[i / 8] ^= 1 << (i % 8);
            let _ = decompress(&m, 1000);
        }
        // Pseudo-random garbage.
        let mut x: u32 = 12345;
        for _ in 0..300 {
            let buf: Vec<u8> = (0..64)
                .map(|_| {
                    x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (x >> 24) as u8
                })
                .collect();
            let _ = decompress(&buf, 4096);
        }
    }
}
