//! The curves P-256, P-384 and P-521 (SP 800-186): a secret that two make together (ECDH) and
//! signatures (ECDSA, FIPS 186-5).
//!
//! Points are added by one formula that is right for any two, also for a point and itself and
//! for the one at infinity (Renes, Costello and Batina, "Complete addition formulas for prime
//! order elliptic curves", algorithm 4), so that there is no case to tell from another.

use super::der::{self, Der};
use super::number::{self, Modulus, Number};
use crate::hash::Hash;

/// `id-ecPublicKey`.
const NAME: [u8; 7] = [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Curve {
    P256,
    P384,
    P521,
}

/// What a curve is, in hexadecimal: the prime, the order, `b`, and the point all begins with.
struct Facts {
    prime: &'static str,
    order: &'static str,
    b: &'static str,
    x: &'static str,
    y: &'static str,
}

const P256: Facts = Facts {
    prime: "ffffffff00000001000000000000000000000000ffffffffffffffffffffffff",
    order: "ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551",
    b: "5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b",
    x: "6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296",
    y: "4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5",
};
const P384: Facts = Facts {
    prime: "fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffeffffffff0000000000000000ffffffff",
    order: "ffffffffffffffffffffffffffffffffffffffffffffffffc7634d81f4372ddf581a0db248b0a77aecec196accc52973",
    b: "b3312fa7e23ee7e4988e056be3f82d19181d9c6efe8141120314088f5013875ac656398d8a2ed19d2a85c8edd3ec2aef",
    x: "aa87ca22be8b05378eb1c71ef320ad746e1d3b628ba79b9859f741e082542a385502f25dbf55296c3a545e3872760ab7",
    y: "3617de4a96262c6f5d9e98bf9292dc29f8f41dbd289a147ce9da3113b5f0b8c00a60b1ce1d7e819d7a431d7c90ea0e5f",
};
const P521: Facts = Facts {
    prime: "01ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
    order: "01fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffa51868783bf2f966b7fcc0148f709a5d03bb5c9b8899c47aebb6fb71e91386409",
    b: "0051953eb9618e1c9a1f929a21a0b68540eea2da725b99b315f3b8b489918ef109e156193951ec7e937b1652c0bd3bb1bf073573df883d2c34f1ef451fd46b503f00",
    x: "00c6858e06b70404e9cd9e3ecb662395b4429c648139053fb521f828af606b4d3dbaa14b5e77efe75928fe1dc127a2ffa8de3348b3c1856a429bf97e7e31c2e5bd66",
    y: "011839296a789a3bc0045c8a5fb42c7d1bd998f54449579b446817afbd17273e662c97ee72995ef42640c550b9013fad0761353c7086a272c24088be94769fd16650",
};

impl Curve {
    pub const ALL: [Self; 3] = [Self::P256, Self::P384, Self::P521];

    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::P256 => "P-256",
            Self::P384 => "P-384",
            Self::P521 => "P-521",
        }
    }

    /// How many bytes a number of it has.
    #[must_use]
    pub fn size(self) -> usize {
        match self {
            Self::P256 => 32,
            Self::P384 => 48,
            Self::P521 => 66,
        }
    }

    /// What it is called in keys.
    fn oid(self) -> &'static [u8] {
        match self {
            Self::P256 => &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07],
            Self::P384 => &[0x2b, 0x81, 0x04, 0x00, 0x22],
            Self::P521 => &[0x2b, 0x81, 0x04, 0x00, 0x23],
        }
    }

    fn facts(self) -> &'static Facts {
        match self {
            Self::P256 => &P256,
            Self::P384 => &P384,
            Self::P521 => &P521,
        }
    }
}

/// A key: the point that everybody may know, and how one gets there from the first.
#[derive(Clone, PartialEq, Eq)]
pub struct Pair {
    pub of: Curve,
    pub x: Vec<u8>,
    pub y: Vec<u8>,
    pub d: Option<Vec<u8>>,
}

/// A point, in Montgomery's form: `x/z` and `y/z`.
#[derive(Clone)]
struct Point([Number; 3]);

/// A curve, made ready.
struct Field {
    p: Modulus,
    n: Modulus,
    b: Number,
    start: Point,
    size: usize,
}

fn read(hex: &str, parts: usize) -> Option<Number> {
    let digits = hex.as_bytes().as_chunks::<2>().0;
    let bytes: Option<Vec<u8>> = digits
        .iter()
        .map(|d| u8::from_str_radix(std::str::from_utf8(d).ok()?, 16).ok())
        .collect();
    number::from_bytes(&bytes?, parts)
}

impl Field {
    fn new(of: Curve) -> Option<Self> {
        let (facts, size) = (of.facts(), of.size());
        let parts = size.div_ceil(8);
        let p = Modulus::new(read(facts.prime, parts)?)?;
        let n = Modulus::new(read(facts.order, parts)?)?;
        let enter = |hex| Some(p.enter(&read(hex, parts)?));
        Some(Self {
            b: enter(facts.b)?,
            start: Point([enter(facts.x)?, enter(facts.y)?, p.one()]),
            p,
            n,
            size,
        })
    }

    fn sum(&self, a: &Point, b: &Point) -> Point {
        let f = &self.p;
        let ([x1, y1, z1], [x2, y2, z2]) = (&a.0, &b.0);
        let mixed = |a: &Number, b: &Number, c: &Number, d: &Number, ac: &Number, bd: &Number| {
            f.sub(&f.times(&f.add(a, b), &f.add(c, d)), &f.add(ac, bd))
        };
        let (xx, yy, zz) = (f.times(x1, x2), f.times(y1, y2), f.times(z1, z2));
        let xy = mixed(x1, y1, x2, y2, &xx, &yy);
        let yz = mixed(y1, z1, y2, z2, &yy, &zz);
        let xz = mixed(x1, z1, x2, z2, &xx, &zz);
        let thrice = |n: &Number| f.add(&f.add(n, n), n);
        let v = thrice(&f.sub(&xz, &f.times(&self.b, &zz)));
        let (low, high) = (f.sub(&yy, &v), f.add(&yy, &v));
        let zz3 = thrice(&zz);
        let w = f.sub(&f.sub(&f.times(&self.b, &xz), &zz3), &xx);
        let w = thrice(&w);
        let u = f.sub(&thrice(&xx), &zz3);
        Point([
            f.sub(&f.times(&xy, &high), &f.times(&yz, &w)),
            f.add(&f.times(&high, &low), &f.times(&u, &w)),
            f.add(&f.times(&yz, &low), &f.times(&xy, &u)),
        ])
    }

    /// A point so many times over. Each bit costs the same.
    fn many(&self, point: &Point, times: &[u64]) -> Point {
        let none = vec![0; self.p.parts()];
        let mut out = Point([none.clone(), self.p.one(), none]);
        for part in times.iter().rev() {
            for at in (0..64).rev() {
                out = self.sum(&out, &out);
                let more = self.sum(&out, point);
                let mask = (part >> at & 1).wrapping_neg();
                let ([x, y, z], [a, b, c]) = (&more.0, &out.0);
                let one = |new, old| number::chosen(mask, new, old);
                out = Point([one(x, a), one(y, b), one(z, c)]);
            }
        }
        out
    }

    /// `None` for the one at infinity.
    fn leave(&self, point: &Point) -> Option<(Vec<u8>, Vec<u8>)> {
        let [x, y, z] = &point.0;
        if number::is_nothing(z) != 0 {
            return None;
        }
        let over = self.p.over(z);
        let out = |v: &Number| {
            let v = self.p.leave(&self.p.times(v, &over));
            number::to_bytes(&v, self.size)
        };
        Some((out(x), out(y)))
    }

    /// `None` for what is not on the curve.
    fn enter(&self, x: &[u8], y: &[u8]) -> Option<Point> {
        let f = &self.p;
        let one = |v: &[u8]| {
            let v = number::from_bytes(v, f.parts())?;
            (number::less(&v, &f.m).1 != 0).then(|| f.enter(&v))
        };
        let (x, y) = (one(x)?, one(y)?);
        let cube = f.times(&f.times(&x, &x), &x);
        let three = f.add(&f.add(&x, &x), &x);
        let right = f.add(&f.sub(&cube, &three), &self.b);
        (f.times(&y, &y) == right).then(|| Point([x, y, f.one()]))
    }

    /// A secret number: not nothing, and less than the order.
    fn secret(&self, bytes: &[u8]) -> Option<Number> {
        let d = number::from_bytes(bytes, self.n.parts())?;
        (number::is_nothing(&d) == 0 && number::less(&d, &self.n.m).1 != 0).then_some(d)
    }

    /// As much of a sum as the order has bits.
    fn sum_of(&self, hash: Hash, message: &[u8]) -> Option<Number> {
        let sum = hash.of(&[message]);
        let bits = number::bits(&self.n.m);
        let whole = sum.get(..sum.len().min(bits.div_ceil(8)))?;
        // Only one curve's order is no whole number of bytes, and no sum is as long as that.
        Some(self.n.rest(&number::from_bytes(whole, self.n.parts())?))
    }
}

impl Pair {
    /// `None` for what is no point of the curve, or not the one that the secret leads to.
    #[must_use]
    pub fn new(of: Curve, x: &[u8], y: &[u8], d: Option<&[u8]>) -> Option<Self> {
        let field = Field::new(of)?;
        field.enter(x, y)?;
        if x.len() != of.size() || y.len() != of.size() {
            return None;
        }
        let pair = Self {
            of,
            x: x.to_vec(),
            y: y.to_vec(),
            d: d.map(<[u8]>::to_vec),
        };
        match d {
            Some(d) => Self::of_secret(of, d).filter(|own| *own == pair),
            None => Some(pair),
        }
    }

    /// The key that has this secret.
    #[must_use]
    pub fn of_secret(of: Curve, d: &[u8]) -> Option<Self> {
        let field = Field::new(of)?;
        if d.len() != of.size() {
            return None;
        }
        let (x, y) = field.leave(&field.many(&field.start, &field.secret(d)?))?;
        Some(Self {
            of,
            x,
            y,
            d: Some(d.to_vec()),
        })
    }

    /// A new one. `chance` fills what it is given.
    pub fn made(of: Curve, chance: &mut dyn FnMut(&mut [u8]) -> bool) -> Option<Self> {
        let field = Field::new(of)?;
        let d = by_chance(&field, chance)?;
        Self::of_secret(of, &number::to_bytes(&d, of.size()))
    }

    /// The secret that both have: how far along the point is that this secret and the other
    /// key lead to.
    #[must_use]
    pub fn shared(&self, with: &Self) -> Option<Vec<u8>> {
        if self.of != with.of {
            return None;
        }
        let field = Field::new(self.of)?;
        let d = field.secret(self.d.as_ref()?)?;
        let point = field.enter(&with.x, &with.y)?;
        Some(field.leave(&field.many(&point, &d))?.0)
    }

    pub fn sign(
        &self,
        hash: Hash,
        message: &[u8],
        chance: &mut dyn FnMut(&mut [u8]) -> bool,
    ) -> Option<Vec<u8>> {
        let field = Field::new(self.of)?;
        let n = &field.n;
        let d = n.enter(&field.secret(self.d.as_ref()?)?);
        let sum = n.enter(&field.sum_of(hash, message)?);
        loop {
            let k = by_chance(&field, chance)?;
            let (x, _) = field.leave(&field.many(&field.start, &k))?;
            let r = n.rest(&number::from_bytes(&x, n.parts())?);
            let all = n.add(&sum, &n.times(&n.enter(&r), &d));
            let s = n.leave(&n.times(&n.over(&n.enter(&k)), &all));
            if number::is_nothing(&r) == 0 && number::is_nothing(&s) == 0 {
                let mut out = number::to_bytes(&r, field.size);
                out.extend(number::to_bytes(&s, field.size));
                return Some(out);
            }
        }
    }

    #[must_use]
    pub fn is_signed(&self, hash: Hash, message: &[u8], by: &[u8]) -> bool {
        self.has_signed(hash, message, by).unwrap_or(false)
    }

    fn has_signed(&self, hash: Hash, message: &[u8], by: &[u8]) -> Option<bool> {
        let field = Field::new(self.of)?;
        if by.len() != field.size * 2 {
            return None;
        }
        let (r, s) = by.split_at(field.size);
        let (r, s) = (field.secret(r)?, field.secret(s)?);
        let n = &field.n;
        let over = n.over(&n.enter(&s));
        let one = n.leave(&n.times(&n.enter(&field.sum_of(hash, message)?), &over));
        let other = n.leave(&n.times(&n.enter(&r), &over));
        let own = field.enter(&self.x, &self.y)?;
        let point = field.sum(&field.many(&field.start, &one), &field.many(&own, &other));
        let (x, _) = field.leave(&point)?;
        Some(n.rest(&number::from_bytes(&x, n.parts())?) == r)
    }

    /// `raw`: a four, and both numbers.
    #[must_use]
    pub fn to_raw(&self) -> Vec<u8> {
        [&[4], self.x.as_slice(), &self.y].concat()
    }

    #[must_use]
    pub fn from_raw(of: Curve, bytes: &[u8]) -> Option<Self> {
        let both = bytes.strip_prefix(&[4])?;
        let (x, y) = both.split_at_checked(of.size())?;
        Self::new(of, x, y, None)
    }

    fn named(&self) -> Vec<u8> {
        let name = der::written(der::NAME, &[&NAME]);
        [name, der::written(der::NAME, &[self.of.oid()])].concat()
    }

    /// `spki`.
    #[must_use]
    pub fn to_public(&self) -> Vec<u8> {
        der::public(&self.named(), &self.to_raw())
    }

    /// `pkcs8`.
    #[must_use]
    pub fn to_private(&self) -> Option<Vec<u8>> {
        let d = der::written(der::BYTES, &[self.d.as_ref()?]);
        // The public one is said along with it, under the number one.
        let bits = der::written(der::BITS, &[&[0], &self.to_raw()]);
        let point = der::written(0xa1, &[&bits]);
        let key = der::written(der::LIST, &[&der::number(&[1]), &d, &point]);
        Some(der::private(&self.named(), &key))
    }

    #[must_use]
    pub fn from_public(of: Curve, bytes: &[u8]) -> Option<Self> {
        let (names, key) = der::read_public(bytes)?;
        is_named(names, of)?;
        Self::from_raw(of, key)
    }

    #[must_use]
    pub fn from_private(of: Curve, bytes: &[u8]) -> Option<Self> {
        let (names, key) = der::read_private(bytes)?;
        is_named(names, of)?;
        let mut all = Der(key);
        let mut own = all.list()?;
        if own.number()? != [1] || !all.is_done() {
            return None;
        }
        let pair = Self::of_secret(of, own.next(der::BYTES)?)?;
        // What curve it is may be said again here.
        if own.0.first() == Some(&0xa0) {
            let mut again = Der(own.next(0xa0)?);
            if again.next(der::NAME)? != of.oid() || !again.is_done() {
                return None;
            }
        }
        if own.0.first() == Some(&0xa1) {
            let mut point = Der(own.next(0xa1)?);
            if point.bits()? != pair.to_raw() || !point.is_done() {
                return None;
            }
        }
        own.is_done().then_some(pair)
    }
}

fn is_named(mut names: Der<'_>, of: Curve) -> Option<()> {
    let is = names.next(der::NAME)? == NAME && names.next(der::NAME)? == of.oid();
    (is && names.is_done()).then_some(())
}

/// A number less than the order, and not nothing. It is made of eight bytes more than are
/// needed, so that none is likelier than another by more than one in 2^64.
fn by_chance(field: &Field, chance: &mut dyn FnMut(&mut [u8]) -> bool) -> Option<Number> {
    loop {
        let mut bytes = vec![0; field.size + 8];
        if !chance(&mut bytes) {
            return None;
        }
        let long = number::from_bytes(&bytes, field.n.parts() + 2)?;
        let d = field.n.rest(&long);
        if number::is_nothing(&d) == 0 {
            return Some(d);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A slip in one of the long numbers would show here: the point has to lie on the curve,
    /// and as many steps as the order says lead to nowhere.
    #[test]
    fn every_curve_is_what_it_says() {
        for of in Curve::ALL {
            let field = Field::new(of);
            assert!(field.is_some(), "{of:?}");
            if let Some(f) = field {
                let start = f.leave(&f.start);
                assert!(start.is_some_and(|(x, y)| f.enter(&x, &y).is_some()));
                assert!(f.leave(&f.many(&f.start, &f.n.m)).is_none(), "{of:?}");
                assert_eq!(number::bits(&f.p.m).div_ceil(8), of.size());
            }
        }
    }
}
