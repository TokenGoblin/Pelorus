//! WebP lossless (RFC 9649 section 3): entropy-coded pixels, then up to four transforms
//! undone.
//!
//! Pixels are `0xAARRGGBB`.

use super::tables::NEAR;
use crate::DecodeError;
use crate::limits::Budget;

/// Reads bits from the lowest of each byte up. Past the end it reads zeros and says so.
struct Bits<'a> {
    rest: &'a [u8],
    held: u64,
    have: u32,
    over: bool,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Self {
        Bits {
            rest: data,
            held: 0,
            have: 0,
            over: false,
        }
    }

    /// Hold 32 bits at least, or all that is left.
    #[inline]
    fn fill(&mut self) {
        if self.have > 32 {
            return;
        }
        if let Some((four, rest)) = self.rest.split_first_chunk::<4>() {
            self.held |= u64::from(u32::from_le_bytes(*four)) << self.have;
            self.have += 32;
            self.rest = rest;
            return;
        }
        while self.have <= 56
            && let Some((&b, rest)) = self.rest.split_first()
        {
            self.held |= u64::from(b) << self.have;
            self.have += 8;
            self.rest = rest;
        }
    }

    #[inline]
    fn skip(&mut self, n: u32) {
        if n > self.have {
            self.over = true;
            self.held = 0;
            self.have = 0;
        } else {
            self.held >>= n;
            self.have -= n;
        }
    }

    /// `n` bits, 24 at most.
    #[inline]
    fn read(&mut self, n: u32) -> u32 {
        self.fill();
        let v = (self.held & ((1 << n) - 1)) as u32;
        self.skip(n);
        v
    }

    fn flag(&mut self) -> bool {
        self.read(1) == 1
    }

    fn check(&self) -> Result<(), DecodeError> {
        if self.over {
            Err(DecodeError::Truncated)
        } else {
            Ok(())
        }
    }
}

const LONGEST: usize = 15;
/// Codes up to this long are looked up in one step.
const QUICK: u32 = 9;

/// A prefix code.
struct Code {
    /// By the next bits: the length of the code there and what it stands for; length
    /// zero is a longer one.
    quick: Vec<(u8, u16)>,
    quick_bits: u32,
    /// For the longer ones: how many there are of each length, and all in order.
    count: [u16; LONGEST + 1],
    symbols: Vec<u16>,
}

impl Code {
    /// The code in which `only` takes no bits at all.
    fn single(only: u16) -> Self {
        Code {
            quick: vec![(0, only)],
            quick_bits: 0,
            count: [0; LONGEST + 1],
            symbols: Vec::new(),
        }
    }

    /// From the length of each symbol's code. It has to use every code there is.
    fn new(lengths: &[u8], budget: &mut Budget) -> Result<Self, DecodeError> {
        const BAD: DecodeError = DecodeError::Malformed("WebP prefix code");
        let mut count = [0u16; LONGEST + 1];
        for &l in lengths {
            *count.get_mut(usize::from(l)).ok_or(BAD)? += 1;
        }
        count[0] = 0;
        let used: usize = count.iter().map(|&c| usize::from(c)).sum();
        if used == 0 {
            return Err(BAD);
        }
        if used == 1 {
            let only = lengths.iter().position(|&l| l > 0).ok_or(BAD)?;
            return Ok(Self::single(only as u16));
        }
        let mut left = 1i32;
        let mut start = [0u16; LONGEST + 2];
        let mut longest = 0;
        for (l, &c) in count.iter().enumerate().skip(1) {
            left = left * 2 - i32::from(c);
            if left < 0 {
                return Err(BAD);
            }
            if c > 0 {
                longest = l as u32;
            }
            let at = start.get(l).copied().unwrap_or(0) + c;
            if let Some(s) = start.get_mut(l + 1) {
                *s = at;
            }
        }
        if left != 0 {
            return Err(BAD);
        }
        let mut symbols = budget.zeroed_of::<u16>(used)?;
        for (s, &l) in lengths.iter().enumerate().filter(|&(_, &l)| l > 0) {
            let at = start.get_mut(usize::from(l)).ok_or(BAD)?;
            if let Some(slot) = symbols.get_mut(usize::from(*at)) {
                *slot = s as u16;
            }
            *at += 1;
        }
        let quick_bits = longest.min(QUICK);
        let mut quick = budget.zeroed_of::<(u8, u16)>(1 << quick_bits)?;
        let mut code = 0u32;
        let mut next = symbols.iter();
        for l in 1..=quick_bits {
            for _ in 0..count.get(l as usize).copied().unwrap_or(0) {
                let Some(&s) = next.next() else { break };
                // The first bit of a code comes first, which is the lowest here.
                let first = code.reverse_bits() >> (32 - l);
                for slot in quick.iter_mut().skip(first as usize).step_by(1 << l) {
                    *slot = (l as u8, s);
                }
                code += 1;
            }
            code <<= 1;
        }
        Ok(Code {
            quick,
            quick_bits,
            count,
            symbols,
        })
    }

    #[inline]
    fn read(&self, bits: &mut Bits<'_>) -> u32 {
        bits.fill();
        let at = (bits.held & ((1 << self.quick_bits) - 1)) as usize;
        match self.quick.get(at) {
            Some(&(l, s)) if l > 0 || self.quick_bits == 0 => {
                bits.skip(u32::from(l));
                u32::from(s)
            }
            _ => self.read_long(bits),
        }
    }

    #[cold]
    fn read_long(&self, bits: &mut Bits<'_>) -> u32 {
        let (mut code, mut first, mut before) = (0u32, 0u32, 0u32);
        for (l, &c) in (0u32..).zip(&self.count).skip(1) {
            let c = u32::from(c);
            code = code << 1 | (bits.held >> (l - 1) & 1) as u32;
            if code.wrapping_sub(first) < c {
                bits.skip(l);
                let at = (before + code - first) as usize;
                return self.symbols.get(at).map_or(0, |&s| u32::from(s));
            }
            before += c;
            first = (first + c) << 1;
        }
        bits.over = true;
        0
    }
}

/// How many symbols the five codes of a group have: green with lengths (and the cache),
/// red, blue, alpha, distance.
const GREEN: usize = 256 + 24;
const DISTANCES: usize = 40;

struct Group {
    green: Code,
    red: Code,
    blue: Code,
    alpha: Code,
    distance: Code,
}

fn read_code(
    bits: &mut Bits<'_>,
    size: usize,
    lengths: &mut Vec<u8>,
    budget: &mut Budget,
) -> Result<Code, DecodeError> {
    const BAD: DecodeError = DecodeError::Malformed("WebP code lengths");
    lengths.clear();
    lengths.resize(size, 0);
    if bits.flag() {
        let two = bits.flag();
        let wide = if bits.flag() { 8 } else { 1 };
        let first = bits.read(wide) as usize;
        let second = two.then(|| bits.read(8) as usize);
        bits.check()?;
        for s in std::iter::once(first).chain(second) {
            if let Some(l) = lengths.get_mut(s) {
                *l = 1;
            }
        }
        return Code::new(lengths, budget);
    }
    const ORDER: [u8; 19] = [
        17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
    ];
    let mut of_lengths = [0u8; 19];
    let given = 4 + bits.read(4) as usize;
    for &o in ORDER.iter().take(given) {
        if let Some(l) = of_lengths.get_mut(usize::from(o)) {
            *l = bits.read(3) as u8;
        }
    }
    bits.check()?;
    let code = Code::new(&of_lengths, budget)?;
    let mut tokens = size;
    if bits.flag() {
        let n = 2 + 2 * bits.read(3);
        tokens = 2 + bits.read(n) as usize;
        if tokens > size {
            return Err(BAD);
        }
    }
    let (mut at, mut last) = (0, 8u8);
    while at < size && tokens > 0 {
        tokens -= 1;
        bits.check()?;
        let token = code.read(bits);
        let (length, times) = match token {
            0..=15 => {
                if token != 0 {
                    last = token as u8;
                }
                (token as u8, 1)
            }
            16 => (last, 3 + bits.read(2) as usize),
            17 => (0, 3 + bits.read(3) as usize),
            _ => (0, 11 + bits.read(7) as usize),
        };
        for l in lengths.get_mut(at..at + times).ok_or(BAD)? {
            *l = length;
        }
        at += times;
    }
    bits.check()?;
    Code::new(lengths, budget)
}

/// How many tiles of `1 << bits` pixels it takes to cover `size`.
fn tiles(size: usize, bits: u32) -> usize {
    size.div_ceil(1 << bits)
}

/// A length or a distance: the symbol and the bits after it.
#[inline]
fn prefixed(symbol: u32, bits: &mut Bits<'_>) -> usize {
    if symbol < 4 {
        return symbol as usize + 1;
    }
    let extra = (symbol - 2) >> 1;
    let from = (2 + (symbol & 1)) << extra;
    (from + bits.read(extra)) as usize + 1
}

fn distance(code: usize, width: usize) -> usize {
    match NEAR.get(code - 1) {
        Some(&(x, y)) => {
            let d = usize::from(y) as i64 * width as i64 + i64::from(x);
            usize::try_from(d).unwrap_or(1).max(1)
        }
        None => code - NEAR.len(),
    }
}

struct Cache {
    colors: Vec<u32>,
    shift: u32,
}

impl Cache {
    #[inline]
    fn put(&mut self, pixels: &[u32]) {
        if self.colors.is_empty() {
            return;
        }
        for &p in pixels {
            let at = 0x1e35_a7bdu32.wrapping_mul(p) >> self.shift;
            if let Some(c) = self.colors.get_mut(at as usize) {
                *c = p;
            }
        }
    }
}

/// An entropy-coded image; the whole picture may use different codes in different tiles.
fn read_pixels(
    bits: &mut Bits<'_>,
    width: usize,
    height: usize,
    whole: bool,
    budget: &mut Budget,
) -> Result<Vec<u32>, DecodeError> {
    const BAD: DecodeError = DecodeError::Malformed("WebP pixels");
    let cached = bits.flag();
    let cache_bits = if cached { bits.read(4) } else { 0 };
    if cached && !(1..=11).contains(&cache_bits) {
        return Err(DecodeError::Malformed("WebP colour cache"));
    }
    let mut cache = Cache {
        colors: match cache_bits {
            0 => Vec::new(),
            n => budget.zeroed_of(1 << n)?,
        },
        shift: 32 - cache_bits.max(1),
    };
    let mut tile_bits = 0;
    let mut which = Vec::new();
    if whole && bits.flag() {
        tile_bits = 2 + bits.read(3);
        let (w, h) = (tiles(width, tile_bits), tiles(height, tile_bits));
        which = read_pixels(bits, w, h, false, budget)?;
        for w in &mut which {
            *w = *w >> 8 & 0xffff;
        }
    }
    let across = tiles(width, tile_bits);
    let many = which.iter().max().map_or(1, |&m| m as usize + 1);
    budget.charge(many * size_of::<Group>())?;
    let mut groups = Vec::new();
    let mut lengths = Vec::new();
    for _ in 0..many {
        let mut code = |size| read_code(bits, size, &mut lengths, budget);
        groups.push(Group {
            green: code(GREEN + cache.colors.len())?,
            red: code(256)?,
            blue: code(256)?,
            alpha: code(256)?,
            distance: code(DISTANCES)?,
        });
    }

    let total = width * height;
    let mut out = budget.zeroed_of::<u32>(total)?;
    let mut at = 0;
    let mut read = || -> Result<(), DecodeError> {
        let (mut x, mut y) = (0, 0);
        let mask = (1usize << tile_bits) - 1;
        let mut group = groups.first().ok_or(BAD)?;
        while at < total {
            if !which.is_empty() && x & mask == 0 {
                let tile = (y >> tile_bits) * across + (x >> tile_bits);
                let n = which.get(tile).copied().unwrap_or(0);
                group = groups.get(n as usize).ok_or(BAD)?;
            }
            let green = group.green.read(bits);
            let run = if green < 256 {
                let red = group.red.read(bits);
                let blue = group.blue.read(bits);
                let alpha = group.alpha.read(bits);
                let p = alpha << 24 | red << 16 | green << 8 | blue;
                if let Some(o) = out.get_mut(at) {
                    *o = p;
                }
                cache.put(&[p]);
                1
            } else if green < GREEN as u32 {
                let length = prefixed(green - 256, bits);
                let d = group.distance.read(bits);
                let d = distance(prefixed(d, bits), width);
                if d > at || length > total - at {
                    bits.check()?;
                    return Err(BAD);
                }
                if d >= length {
                    out.copy_within(at - d..at - d + length, at);
                } else {
                    for i in at..at + length {
                        let p = out.get(i - d).copied().unwrap_or(0);
                        if let Some(o) = out.get_mut(i) {
                            *o = p;
                        }
                    }
                }
                cache.put(out.get(at..at + length).unwrap_or(&[]));
                length
            } else {
                let had = cache.colors.get(green as usize - GREEN);
                let p = had.copied().ok_or(BAD)?;
                if let Some(o) = out.get_mut(at) {
                    *o = p;
                }
                // The cache's own color is where it was.
                1
            };
            bits.check()?;
            at += run;
            x += run;
            if x >= width {
                y += x / width;
                x %= width;
            }
            if run > 1 && !which.is_empty() && x & mask != 0 {
                let tile = (y >> tile_bits) * across + (x >> tile_bits);
                let n = which.get(tile).copied().unwrap_or(0);
                group = groups.get(n as usize).ok_or(BAD)?;
            }
        }
        Ok(())
    };
    match read() {
        // Of the picture itself, the rows that came are shown.
        Err(_) if whole && at >= width => out.truncate(at - at % width),
        read => read?,
    }
    Ok(out)
}

enum Transform {
    Predict { bits: u32, tiles: Vec<u32> },
    Color { bits: u32, tiles: Vec<u32> },
    AddGreen,
    Palette { bits: u32, colors: Vec<u32> },
}

/// Each channel of two pixels added.
#[inline]
fn add(a: u32, b: u32) -> u32 {
    let ag = (a & 0xff00_ff00).wrapping_add(b & 0xff00_ff00) & 0xff00_ff00;
    let rb = (a & 0x00ff_00ff).wrapping_add(b & 0x00ff_00ff) & 0x00ff_00ff;
    ag | rb
}

#[inline]
fn half(a: u32, b: u32) -> u32 {
    ((a ^ b) & 0xfefe_fefe) / 2 + (a & b)
}

#[inline]
fn each(f: impl Fn(i32, i32, i32) -> i32, a: u32, b: u32, c: u32) -> u32 {
    let of = |p: u32, s: u32| (p >> s & 0xff) as i32;
    let one = |s| (f(of(a, s), of(b, s), of(c, s)).clamp(0, 255) as u32) << s;
    one(24) | one(16) | one(8) | one(0)
}

/// Whichever of left and top is nearer to left + top - corner.
#[inline]
fn select(left: u32, top: u32, corner: u32) -> u32 {
    let of = |p: u32, s: u32| (p >> s & 0xff) as i32;
    let far = |p| -> i32 {
        [24, 16, 8, 0]
            .iter()
            .map(|&s| (of(p, s) - of(corner, s)).abs())
            .sum()
    };
    // How far the guess is from left is how far top is from the corner.
    if far(top) < far(left) { left } else { top }
}

#[inline]
fn guess(mode: u32, left: u32, corner: u32, top: u32, right: u32) -> u32 {
    match mode {
        1 => left,
        2 => top,
        3 => right,
        4 => corner,
        5 => half(half(left, right), top),
        6 => half(left, corner),
        7 => half(left, top),
        8 => half(corner, top),
        9 => half(top, right),
        10 => half(half(left, corner), half(top, right)),
        11 => select(left, top, corner),
        12 => each(|l, t, c| l + t - c, left, top, corner),
        13 => each(|a, c, _| a + (a - c) / 2, half(left, top), corner, 0),
        _ => 0xff00_0000,
    }
}

fn undo_predict(pixels: &mut [u32], width: usize, bits: u32, modes: &[u32]) {
    let across = tiles(width, bits);
    let mut left = 0xff00_0000;
    for p in pixels.iter_mut().take(width) {
        *p = add(*p, left);
        left = *p;
    }
    let mut at = width;
    let mut y = 1;
    while at < pixels.len() {
        let row = modes.get((y >> bits) * across..).unwrap_or(&[]);
        let (above, here) = pixels.split_at_mut(at);
        let above = above.get(at - width..).unwrap_or(&[]);
        // To the right of the last one is the first of this row.
        let mut corner = above.first().copied().unwrap_or(0);
        let first = match here.first_mut() {
            Some(p) => {
                *p = add(*p, corner);
                *p
            }
            None => 0,
        };
        let mut left = first;
        let mut mode = 0;
        for (x, p) in here.iter_mut().enumerate().take(width).skip(1) {
            if x == 1 || x & ((1 << bits) - 1) == 0 {
                mode = row.get(x >> bits).map_or(0, |m| m >> 8 & 15);
            }
            let top = above.get(x).copied().unwrap_or(0);
            let right = above.get(x + 1).copied().unwrap_or(first);
            left = add(*p, guess(mode, left, corner, top, right));
            *p = left;
            corner = top;
        }
        at += width;
        y += 1;
    }
}

fn undo_color(pixels: &mut [u32], width: usize, bits: u32, by: &[u32]) {
    let across = tiles(width, bits);
    let shift = |by: u32, of: u32| (i32::from(by as u8 as i8) * i32::from(of as u8 as i8)) >> 5;
    for (y, line) in pixels.chunks_mut(width).enumerate() {
        let row = by.get((y >> bits) * across..).unwrap_or(&[]);
        for (part, &by) in line.chunks_mut(1 << bits).zip(row) {
            for p in part {
                let green = *p >> 8;
                let red = (*p >> 16).wrapping_add(shift(by, green) as u32) & 0xff;
                let blue = p
                    .wrapping_add(shift(by >> 8, green) as u32)
                    .wrapping_add(shift(by >> 16, red) as u32)
                    & 0xff;
                *p = *p & 0xff00_ff00 | red << 16 | blue;
            }
        }
    }
}

fn undo_palette(
    packed: &[u32],
    from: usize,
    width: usize,
    bits: u32,
    colors: &[u32],
    budget: &mut Budget,
) -> Result<Vec<u32>, DecodeError> {
    let mut out = budget.zeroed_of::<u32>(packed.len() / from.max(1) * width)?;
    let each = 8 >> bits;
    for (to, line) in out.chunks_mut(width).zip(packed.chunks(from.max(1))) {
        for (part, p) in to.chunks_mut(1 << bits).zip(line) {
            let mut left = p >> 8 & 0xff;
            for o in part {
                let i = left & ((1 << each) - 1);
                *o = colors.get(i as usize).copied().unwrap_or(0);
                left >>= each;
            }
        }
    }
    Ok(out)
}

/// The pixels of a stream whose size is known, from after its header. They are fewer where it
/// is cut off or damaged.
fn read_image(
    bits: &mut Bits<'_>,
    width: usize,
    height: usize,
    budget: &mut Budget,
) -> Result<Vec<u32>, DecodeError> {
    let mut transforms = Vec::new();
    let mut seen = [false; 4];
    let mut packed = width;
    while bits.flag() {
        let kind = bits.read(2);
        if let Some(s) = seen.get_mut(kind as usize)
            && std::mem::replace(s, true)
        {
            return Err(DecodeError::Malformed("WebP transform twice"));
        }
        transforms.push(match kind {
            0 | 1 => {
                let size = 2 + bits.read(3);
                let (w, h) = (tiles(packed, size), tiles(height, size));
                let tiles = read_pixels(bits, w, h, false, budget)?;
                if kind == 0 {
                    Transform::Predict { bits: size, tiles }
                } else {
                    Transform::Color { bits: size, tiles }
                }
            }
            2 => Transform::AddGreen,
            _ => {
                let size = bits.read(8) as usize + 1;
                let mut colors = read_pixels(bits, size, 1, false, budget)?;
                let mut last = 0;
                for c in &mut colors {
                    *c = add(*c, last);
                    last = *c;
                }
                let bits = match size {
                    0..=2 => 3,
                    3..=4 => 2,
                    5..=16 => 1,
                    _ => 0,
                };
                packed = tiles(width, bits);
                Transform::Palette { bits, colors }
            }
        });
        bits.check()?;
    }
    let mut pixels = read_pixels(bits, packed, height, true, budget)?;
    for t in transforms.iter().rev() {
        // What came before a palette was told of is as wide as the picture.
        match t {
            Transform::Predict { bits, tiles } => undo_predict(&mut pixels, packed, *bits, tiles),
            Transform::Color { bits, tiles } => undo_color(&mut pixels, packed, *bits, tiles),
            Transform::AddGreen => {
                for p in &mut pixels {
                    let green = *p >> 8 & 0xff;
                    *p = add(*p, green << 16 | green);
                }
            }
            Transform::Palette { bits, colors } => {
                pixels = undo_palette(&pixels, packed, width, *bits, colors, budget)?;
                packed = width;
            }
        }
    }
    Ok(pixels)
}

/// The size a `VP8L` chunk says, and whether it says that some of it can be seen through.
pub(super) fn size(data: &[u8]) -> Result<(u32, u32, bool), DecodeError> {
    let (head, _) = data
        .split_first_chunk::<5>()
        .ok_or(DecodeError::Truncated)?;
    let [mark, a, b, c, d] = *head;
    let v = u32::from_le_bytes([a, b, c, d]);
    if mark != 0x2f {
        return Err(DecodeError::Malformed("WebP lossless mark"));
    }
    if v >> 29 != 0 {
        return Err(DecodeError::Unsupported("WebP lossless version"));
    }
    Ok(((v & 0x3fff) + 1, (v >> 14 & 0x3fff) + 1, v >> 28 & 1 == 1))
}

/// `pixels` with nothing for those that did not come.
fn filled_up(
    mut pixels: Vec<u32>,
    total: usize,
    budget: &mut Budget,
) -> Result<Vec<u32>, DecodeError> {
    let missing = total.saturating_sub(pixels.len());
    if missing > 0 {
        budget.charge(crate::limits::mul(missing, size_of::<u32>())?)?;
        pixels
            .try_reserve_exact(missing)
            .map_err(|_| DecodeError::LimitExceeded("allocation"))?;
        pixels.resize(total, 0);
    }
    Ok(pixels)
}

/// The pixels of a `VP8L` chunk.
pub(super) fn decode(data: &[u8], budget: &mut Budget) -> Result<Vec<u32>, DecodeError> {
    let (w, h, see_through) = size(data)?;
    budget.check_dims(u64::from(w), u64::from(h))?;
    let mut bits = Bits::new(data.get(5..).unwrap_or(&[]));
    let mut pixels = read_image(&mut bits, w as usize, h as usize, budget)?;
    if !see_through {
        for p in &mut pixels {
            *p |= 0xff00_0000;
        }
    }
    filled_up(pixels, w as usize * h as usize, budget)
}

/// The green of a stream with no header, which is how much is seen of a lossy picture.
pub(super) fn decode_green(
    data: &[u8],
    width: usize,
    height: usize,
    budget: &mut Budget,
) -> Result<Vec<u8>, DecodeError> {
    let pixels = read_image(&mut Bits::new(data), width, height, budget)?;
    let pixels = filled_up(pixels, width * height, budget)?;
    let mut out = budget.with_capacity(pixels.len())?;
    out.extend(pixels.iter().map(|p| (p >> 8) as u8));
    Ok(out)
}
