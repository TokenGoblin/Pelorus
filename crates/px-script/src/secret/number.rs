//! Whole numbers of a fixed length, and reckoning with them modulo an odd one, in a time that
//! goes by their length and not by what they are.

/// The lowest part first. Two that are reckoned with are of one length.
pub type Number = Vec<u64>;

/// `None` when it does not fit into so many parts.
#[must_use]
pub fn from_bytes(bytes: &[u8], parts: usize) -> Option<Number> {
    let mut out = vec![0; parts];
    for (n, b) in bytes.iter().rev().enumerate() {
        match out.get_mut(n / 8) {
            Some(part) => *part |= u64::from(*b) << (n % 8 * 8),
            None if *b != 0 => return None,
            None => {}
        }
    }
    Some(out)
}

/// The highest first, and so many of them: what is above those is left out.
#[must_use]
pub fn to_bytes(n: &[u64], len: usize) -> Vec<u8> {
    let byte = |at: usize| n.get(at / 8).map_or(0, |p| (p >> (at % 8 * 8)) as u8);
    (0..len).rev().map(byte).collect()
}

/// A small number, in so many parts.
#[must_use]
pub fn small(n: u64, parts: usize) -> Number {
    let mut out = vec![0; parts];
    if let Some(low) = out.first_mut() {
        *low = n;
    }
    out
}

/// `a - b`, and all ones if that would be less than nothing.
#[must_use]
pub fn less(a: &[u64], b: &[u64]) -> (Number, u64) {
    let mut borrow = 0;
    let out = a.iter().zip(b).map(|(a, b)| {
        let (d, one) = a.overflowing_sub(*b);
        let (d, other) = d.overflowing_sub(borrow);
        borrow = u64::from(one) | u64::from(other);
        d
    });
    let out = out.collect();
    (out, borrow.wrapping_neg())
}

/// `a + b`, and what does not fit.
#[must_use]
pub fn plus(a: &[u64], b: &[u64]) -> (Number, u64) {
    let mut carry = 0;
    let out = a.iter().zip(b).map(|(a, b)| {
        let sum = u128::from(*a) + u128::from(*b) + carry;
        carry = sum >> 64;
        sum as u64
    });
    let out = out.collect();
    (out, carry as u64)
}

/// The first where `mask` is all ones, the other where it is none.
#[must_use]
pub fn chosen(mask: u64, a: &[u64], b: &[u64]) -> Number {
    let mask = std::hint::black_box(mask);
    let one = |(a, b): (&u64, &u64)| a & mask | b & !mask;
    a.iter().zip(b).map(one).collect()
}

/// All ones for nothing.
#[must_use]
pub fn is_nothing(n: &[u64]) -> u64 {
    super::is_same(n.iter().fold(0, |all, p| all | p), 0)
}

/// How many bits it has. For what everybody knows.
#[must_use]
pub fn bits(n: &[u64]) -> usize {
    let top = n.iter().enumerate().rfind(|(_, p)| **p != 0);
    top.map_or(0, |(at, p)| (at + 1) * 64 - p.leading_zeros() as usize)
}

/// An odd number above one, to reckon modulo. What goes in and comes out of [`Modulus::times`]
/// is in Montgomery's form.
pub struct Modulus {
    pub m: Number,
    /// `-1/m` modulo 2^64.
    inverse: u64,
    /// What brings a number into that form.
    square: Number,
}

impl Modulus {
    #[must_use]
    pub fn new(m: Number) -> Option<Self> {
        let lowest = *m.first()?;
        if lowest % 2 == 0 || bits(&m) < 2 {
            return None;
        }
        // Each step has twice as many bits right as the one before.
        let mut i = lowest;
        for _ in 0..5 {
            i = i.wrapping_mul(2u64.wrapping_sub(lowest.wrapping_mul(i)));
        }
        let mut own = Self {
            inverse: i.wrapping_neg(),
            square: Vec::new(),
            m,
        };
        let mut one = small(1, own.m.len());
        for _ in 0..own.m.len() * 128 {
            one = own.add(&one, &one);
        }
        own.square = one;
        Some(own)
    }

    #[must_use]
    pub fn parts(&self) -> usize {
        self.m.len()
    }

    /// `n - m` unless that is less than nothing. `over` is what `n` has above its parts.
    fn back(&self, n: &[u64], over: u64) -> Number {
        let (d, under) = less(n, &self.m);
        chosen(under & super::is_same(over, 0), n, &d)
    }

    #[must_use]
    pub fn add(&self, a: &[u64], b: &[u64]) -> Number {
        let (sum, over) = plus(a, b);
        self.back(&sum, over)
    }

    #[must_use]
    pub fn sub(&self, a: &[u64], b: &[u64]) -> Number {
        let (d, under) = less(a, b);
        let add: Number = self.m.iter().map(|p| p & under).collect();
        plus(&d, &add).0
    }

    #[must_use]
    pub fn times(&self, a: &[u64], b: &[u64]) -> Number {
        let mut sum = vec![0u64; self.m.len()];
        let mut over = 0u128;
        let wide = u128::from;
        let lowest = a.first().copied().unwrap_or(0);
        for b in b {
            let low = sum.first().copied().unwrap_or(0);
            // So many times the modulus make the lowest part nothing, which is then left out.
            let k = low
                .wrapping_add(lowest.wrapping_mul(*b))
                .wrapping_mul(self.inverse);
            let (mut one, mut other) = (0, 0);
            for ((s, a), m) in sum.iter_mut().zip(a).zip(&self.m) {
                let v = wide(*s) + wide(*a) * wide(*b) + one;
                one = v >> 64;
                let v = wide(v as u64) + wide(k) * wide(*m) + other;
                other = v >> 64;
                *s = v as u64;
            }
            sum.rotate_left(1);
            over += one + other;
            if let Some(last) = sum.last_mut() {
                *last = over as u64;
            }
            over >>= 64;
        }
        self.back(&sum, over as u64)
    }

    /// Into Montgomery's form. It may be anything that has as many parts.
    #[must_use]
    pub fn enter(&self, n: &[u64]) -> Number {
        self.times(n, &self.square)
    }

    #[must_use]
    pub fn leave(&self, n: &[u64]) -> Number {
        self.times(n, &small(1, self.m.len()))
    }

    #[must_use]
    pub fn one(&self) -> Number {
        self.enter(&small(1, self.m.len()))
    }

    /// A power, whose exponent nobody is to know: four of its bits at a time, all of them, and
    /// each of the sixteen powers there can be is looked at each time.
    #[must_use]
    pub fn power(&self, base: &[u64], exponent: &[u64]) -> Number {
        let mut last = self.one();
        let mut powers = Vec::with_capacity(16);
        for _ in 0..16 {
            let next = self.times(&last, base);
            powers.push(std::mem::replace(&mut last, next));
        }
        let mut out = self.one();
        for part in exponent.iter().rev() {
            for at in (0..16).rev() {
                for _ in 0..4 {
                    out = self.times(&out, &out);
                }
                let which = part >> (at * 4) & 15;
                let mut by = vec![0; self.m.len()];
                for (n, p) in powers.iter().enumerate() {
                    by = chosen(super::is_same(n as u64, which), p, &by);
                }
                out = self.times(&out, &by);
            }
        }
        out
    }

    /// A power whose exponent everybody knows.
    #[must_use]
    pub fn open_power(&self, base: &[u64], exponent: &[u64]) -> Number {
        let mut out = self.one();
        for at in (0..bits(exponent)).rev() {
            out = self.times(&out, &out);
            if exponent
                .get(at / 64)
                .is_some_and(|p| p >> (at % 64) & 1 == 1)
            {
                out = self.times(&out, base);
            }
        }
        out
    }

    /// One over a number, where the modulus is a prime.
    #[must_use]
    pub fn over(&self, n: &[u64]) -> Number {
        self.power(n, &less(&self.m, &small(2, self.m.len())).0)
    }

    /// What is left of any number, bit by bit.
    #[must_use]
    pub fn rest(&self, n: &[u64]) -> Number {
        let mut out = vec![0; self.m.len()];
        for part in n.iter().rev() {
            for at in (0..64).rev() {
                out = self.add(&out, &out);
                out = self.add(&out, &small(part >> at & 1, self.m.len()));
            }
        }
        out
    }
}

/// All of a product.
#[must_use]
pub fn product(a: &[u64], b: &[u64]) -> Number {
    let mut out = vec![0; a.len() + b.len()];
    for (at, a) in a.iter().enumerate() {
        let mut carry = 0;
        for (o, b) in out.iter_mut().skip(at).zip(b.iter().chain(&[0])) {
            let v = u128::from(*o) + u128::from(*a) * u128::from(*b) + carry;
            *o = v as u64;
            carry = v >> 64;
        }
    }
    out
}

/// By how much a small number divides one, and what is left. The small one is known to all.
#[must_use]
pub fn divided(n: &[u64], by: u32) -> (Number, u32) {
    let mut out = n.to_vec();
    let mut left = 0u64;
    for part in out.iter_mut().rev() {
        let high = left << 32 | *part >> 32;
        let low = (high % u64::from(by)) << 32 | *part & 0xffff_ffff;
        *part = ((high / u64::from(by)) << 32) | (low / u64::from(by));
        left = low % u64::from(by);
    }
    (out, left as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Numbers at whose edges a carry is lost if one can be: parts that are nothing or all
    /// ones, next to each other.
    fn edges(parts: usize) -> Vec<Number> {
        let pattern = |bits: usize| -> Number {
            let part = |n| match bits >> (2 * n) & 3 {
                0 => 0,
                1 => u64::MAX,
                2 => 1,
                _ => 1 << 63,
            };
            (0..parts).map(part).collect()
        };
        (0..1 << (2 * parts)).map(pattern).collect()
    }

    /// What is left of a product, the slow way, against Montgomery's.
    #[test]
    fn products_are_the_same_both_ways() {
        for parts in [1, 2] {
            for m in edges(parts) {
                let Some(own) = Modulus::new(m.clone()) else {
                    continue;
                };
                let all: Vec<Number> = edges(parts).iter().map(|n| own.rest(n)).collect();
                for a in &all {
                    for b in &all {
                        let slow = own.rest(&product(a, b));
                        let fast = own.leave(&own.times(&own.enter(a), &own.enter(b)));
                        assert_eq!(slow, fast, "{a:x?} {b:x?} {m:x?}");
                        assert_eq!(own.sub(&own.add(a, b), b), *a, "{a:x?} {b:x?} {m:x?}");
                    }
                }
            }
        }
    }

    #[test]
    fn powers_are_the_same_both_ways() {
        let m = vec![0xffff_ffff_ffff_ff43, u64::MAX, u64::MAX];
        let own = Modulus::new(m);
        assert!(own.is_some());
        for own in own.iter() {
            for e in edges(3) {
                let base = own.enter(&vec![7, 1 << 63, 3]);
                assert_eq!(own.power(&base, &e), own.open_power(&base, &e), "{e:x?}");
            }
        }
    }
}
