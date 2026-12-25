//! The noise of `feTurbulence`: that of Filter Effects 1, section 9.23, whose sample program
//! says number for number what comes out. Here in integers, so the last bit is another.

use super::fixed::Q;

/// How many places the noise has in each direction before it is itself again.
const SIZE: usize = 256;
/// The most layers of ever finer noise. Finer ones than these are not seen.
const MAX_OCTAVES: i64 = 8;

pub struct Noise {
    /// Places in another order, with the first ones again after the last.
    order: Vec<u16>,
    /// For each of four channels the way that it slopes at each place, 14 bits after the point.
    slopes: Vec<[i32; 2]>,
    frequency: (Q, Q),
    octaves: u32,
    fractal: bool,
}

/// The next number of a row that looks like chance (Park and Miller).
fn next(seed: i64) -> i64 {
    let made = 16_807 * (seed % 127_773) - 2_836 * (seed / 127_773);
    if made <= 0 {
        made + 2_147_483_647
    } else {
        made
    }
}

/// `3t^2 - 2t^3`, for a `t` of 14 bits after the point.
fn eased(t: i64) -> i64 {
    (t * t * ((3 << 14) - 2 * t)) >> 28
}

fn between(t: i64, a: i64, b: i64) -> i64 {
    a + ((t * (b - a)) >> 14)
}

impl Noise {
    pub fn new(frequency: (Q, Q), octaves: i64, seed: i64, fractal: bool) -> Noise {
        let mut seed = seed;
        if seed <= 0 {
            seed = -(seed % 2_147_483_646) + 1;
        }
        seed = seed.min(2_147_483_646);
        let mut slopes = Vec::with_capacity(4 * SIZE);
        let size = SIZE as i64;
        for _ in 0..4 * SIZE {
            let mut one = || {
                seed = next(seed);
                (seed % (2 * size)) - size
            };
            let (x, y) = (one(), one());
            let long = Q::hypot(Q::int(x), Q::int(y)).0.max(1);
            let part = |v: i64| i32::try_from((v << 30) / long).unwrap_or(0);
            slopes.push([part(x), part(y)]);
        }
        let mut order: Vec<u16> = (0..SIZE as u16).collect();
        for i in (1..SIZE).rev() {
            seed = next(seed);
            order.swap(i, usize::try_from(seed % size).unwrap_or(0));
        }
        order.extend_from_within(..);
        order.extend([0, 0]);
        let first = [order.first().copied(), order.get(1).copied()];
        for (o, f) in order
            .iter_mut()
            .skip(2 * SIZE)
            .zip(first.into_iter().flatten())
        {
            *o = f;
        }
        Noise {
            order,
            slopes,
            frequency: (frequency.0.max(Q::ZERO), frequency.1.max(Q::ZERO)),
            octaves: u32::try_from(octaves.clamp(0, MAX_OCTAVES)).unwrap_or(1),
            fractal,
        }
    }

    pub fn octaves(&self) -> usize {
        self.octaves as usize
    }

    /// What `channel` has at a place, between -1 and 1, with 14 bits after the point.
    fn plane(&self, channel: usize, x: Q, y: Q) -> i64 {
        let split = |v: Q| {
            let low = usize::try_from(v.floor().rem_euclid(SIZE as i64)).unwrap_or(0);
            (low, (v.0 & 0xffff) >> 2)
        };
        let ((x0, fx), (y0, fy)) = (split(x), split(y));
        let order = |i: usize| self.order.get(i).map_or(0, |v| usize::from(*v));
        let (i, j) = (order(x0), order(x0 + 1));
        let at = |from: usize, y: usize, dx: i64, dy: i64| {
            let slope = self.slopes.get(channel * SIZE + order(from + y));
            let [a, b] = slope.copied().unwrap_or_default().map(i64::from);
            (dx * a + dy * b) >> 14
        };
        let one = 1 << 14;
        let (sx, sy) = (eased(fx), eased(fy));
        let top = between(sx, at(i, y0, fx, fy), at(j, y0, fx - one, fy));
        let low = between(
            sx,
            at(i, y0 + 1, fx, fy - one),
            at(j, y0 + 1, fx - one, fy - one),
        );
        between(sy, top, low)
    }

    /// The colour at a place, not times how solid it is.
    pub fn at(&self, x: Q, y: Q) -> [u8; 4] {
        std::array::from_fn(|channel| {
            let (mut x, mut y) = (x * self.frequency.0, y * self.frequency.1);
            let mut sum = 0;
            for octave in 0..self.octaves {
                let v = self.plane(channel, x, y);
                let v = if self.fractal { v } else { v.abs() };
                sum += v >> octave;
                (x, y) = (x + x, y + y);
            }
            let sum = if self.fractal {
                (sum + (1 << 14)) / 2
            } else {
                sum
            };
            ((sum * 255 + (1 << 13)) >> 14).clamp(0, 255) as u8
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chance_is_the_same_for_everybody() {
        // The check that comes with the numbers: the 10,000th after 1.
        let last = (0..10_000).fold(1, |s, _| next(s));
        assert_eq!(last, 1_043_618_065);
    }

    #[test]
    fn noise_is_even_and_spread() {
        let often = (Q::ratio(65, 100), Q::ratio(65, 100));
        let n = Noise::new(often, 3, 0, true);
        let mut sum = [0u64; 4];
        for i in 0..64 * 64 {
            for (s, v) in sum.iter_mut().zip(n.at(Q::int(i % 64), Q::int(i / 64))) {
                *s += u64::from(v);
            }
        }
        for s in sum {
            assert!((110..145).contains(&(s / 4096)), "{}", s / 4096);
        }
        // On a place itself there is no slope yet.
        let whole = Noise::new((Q::ONE, Q::ONE), 1, 7, false);
        assert_eq!(whole.at(Q::int(3), Q::int(5)), [0; 4]);
        let odd = Noise::new((Q(1 << 40), Q(1 << 40)), i64::MAX, i64::MIN + 1, true);
        let _ = odd.at(Q(1 << 40), Q(-(1 << 40)));
    }
}
