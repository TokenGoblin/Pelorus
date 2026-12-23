//! Numbers as their digits, which is how they are rounded and written.

/// A number in base ten. Its value is `0.d1d2d3… × 10^point`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Decimal {
    pub negative: bool,
    /// With no zero at either end; none for zero.
    digits: Vec<u8>,
    point: i32,
}

/// What becomes of the digits that are dropped (ECMA-402 `roundingMode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Round {
    Ceil,
    Floor,
    Expand,
    Trunc,
    HalfCeil,
    HalfFloor,
    HalfExpand,
    HalfTrunc,
    HalfEven,
}

/// Most digits of a number that is given as text.
const MOST: usize = 4_000;

impl Decimal {
    /// The shortest digits that say this number and no other. `None` when it has none.
    pub fn of(n: f64) -> Option<Decimal> {
        if !n.is_finite() {
            return None;
        }
        Decimal::read(&format!("{n:e}"))
    }

    /// `-12.5e3`.
    pub fn read(text: &str) -> Option<Decimal> {
        let (negative, text) = match text.strip_prefix('-') {
            Some(t) => (true, t),
            None => (false, text.strip_prefix('+').unwrap_or(text)),
        };
        let (number, power) = match text.split_once(['e', 'E']) {
            Some((n, p)) => (n, p.parse::<i32>().ok()?),
            None => (text, 0),
        };
        let (whole, part) = number.split_once('.').unwrap_or((number, ""));
        if whole.len() + part.len() == 0 || whole.len() + part.len() > MOST {
            return None;
        }
        let mut digits = Vec::with_capacity(whole.len() + part.len());
        for c in whole.bytes().chain(part.bytes()) {
            digits.push(c.is_ascii_digit().then(|| c - b'0')?);
        }
        let point = i32::try_from(whole.len()).ok()?.checked_add(power)?;
        let mut out = Decimal {
            negative,
            digits,
            point,
        };
        out.tidy();
        Some(out)
    }

    fn tidy(&mut self) {
        while self.digits.last() == Some(&0) {
            self.digits.pop();
        }
        let zeros = self.digits.iter().take_while(|d| **d == 0).count();
        self.digits.drain(..zeros);
        self.point -= i32::try_from(zeros).unwrap_or(0);
        if self.digits.is_empty() {
            self.point = 0;
        }
    }

    pub fn is_zero(&self) -> bool {
        self.digits.is_empty()
    }

    /// The power of ten of the first digit: 0 for one from 1 to 9.
    pub fn magnitude(&self) -> i32 {
        if self.is_zero() { 0 } else { self.point - 1 }
    }

    /// Times ten to this power.
    pub fn times_ten_to(mut self, power: i32) -> Decimal {
        if !self.is_zero() {
            self.point = self.point.saturating_add(power);
        }
        self
    }

    /// Keep what is worth ten to the `to` and more: 0 for whole numbers, -2 for hundredths.
    pub fn round(&mut self, to: i32, how: Round) {
        let keep = self.point.saturating_sub(to);
        let len = i32::try_from(self.digits.len()).unwrap_or(i32::MAX);
        if keep >= len {
            return;
        }
        let kept = usize::try_from(keep).unwrap_or(0);
        // What is dropped, against half of the last that is kept.
        let first = if keep < 0 {
            0
        } else {
            self.digits.get(kept).copied().unwrap_or(0)
        };
        let more = keep >= 0 && self.digits.iter().skip(kept + 1).any(|d| *d != 0);
        let half = match first.cmp(&5) {
            std::cmp::Ordering::Equal if !more => std::cmp::Ordering::Equal,
            std::cmp::Ordering::Equal => std::cmp::Ordering::Greater,
            other => other,
        };
        let odd = kept > 0 && self.digits.get(kept - 1).is_some_and(|d| d % 2 == 1);
        let up = match how {
            Round::Ceil => !self.negative,
            Round::Floor => self.negative,
            Round::Expand => true,
            Round::Trunc => false,
            _ => {
                half.is_gt()
                    || half.is_eq()
                        && match how {
                            Round::HalfCeil => !self.negative,
                            Round::HalfFloor => self.negative,
                            Round::HalfTrunc => false,
                            Round::HalfEven => odd,
                            _ => true,
                        }
            }
        };
        self.digits.truncate(kept);
        if up {
            // One more of the last place.
            let mut carry = true;
            for d in self.digits.iter_mut().rev() {
                if *d == 9 {
                    *d = 0;
                } else {
                    *d += 1;
                    carry = false;
                    break;
                }
            }
            if carry {
                self.digits.insert(0, 1);
                self.point = self.point.max(to) + 1;
                if keep < 0 {
                    self.point = to + 1;
                }
            }
        }
        self.tidy();
    }

    /// Keep this many digits, counted from the first.
    pub fn round_to_digits(&mut self, most: u32, how: Round) {
        let most = i32::try_from(most).unwrap_or(i32::MAX);
        let to = self.point.saturating_sub(most);
        self.round(to, how);
    }

    /// The digits before the point and after it: at least so many before, and between so
    /// many after.
    pub fn written(&self, whole: usize, part: usize) -> (String, String) {
        let digit = |d: u8| char::from(b'0' + d % 10);
        let split = usize::try_from(self.point.max(0)).unwrap_or(0);
        let mut before: String = self.digits.iter().take(split).map(|d| digit(*d)).collect();
        let missing = split.saturating_sub(self.digits.len()).min(MOST);
        before.extend(std::iter::repeat_n('0', missing));
        if before.len() < whole {
            let more = "0".repeat(whole - before.len());
            before.insert_str(0, &more);
        }
        let zeros = usize::try_from(-self.point.min(0)).unwrap_or(0).min(MOST);
        let mut after = if self.is_zero() {
            String::new()
        } else {
            "0".repeat(zeros)
        };
        after.extend(self.digits.iter().skip(split).map(|d| digit(*d)));
        if after.len() < part {
            after.extend(std::iter::repeat_n('0', part - after.len()));
        }
        (before, after)
    }

    /// How many digits there are after the point.
    pub fn places(&self) -> u32 {
        let len = i32::try_from(self.digits.len()).unwrap_or(i32::MAX);
        u32::try_from(len.saturating_sub(self.point)).unwrap_or(0)
    }

    pub fn is_one(&self) -> bool {
        self.digits == [1] && self.point == 1
    }

    /// Whether the last two digits of a whole number are these.
    pub fn ends(&self) -> Option<(u8, u8)> {
        if self.places() > 0 {
            return None;
        }
        let (whole, _) = self.written(2, 0);
        let mut last = whole.bytes().rev().map(|b| b - b'0');
        Some((last.next().unwrap_or(0), last.next().unwrap_or(0)))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn rounded(n: f64, to: i32, how: Round) -> String {
        let mut d = Decimal::of(n).unwrap();
        d.round(to, how);
        let (a, b) = d.written(1, 0);
        let sign = if d.negative { "-" } else { "" };
        if b.is_empty() {
            format!("{sign}{a}")
        } else {
            format!("{sign}{a}.{b}")
        }
    }

    #[test]
    fn numbers_are_written_as_they_are() {
        for (n, says) in [
            (0.0, "0"),
            (1.0, "1"),
            (1234.5, "1234.5"),
            (0.000_12, "0.00012"),
            (1e21, "1000000000000000000000"),
            (-0.1, "-0.1"),
        ] {
            assert_eq!(rounded(n, -30, Round::Trunc), says);
        }
    }

    #[test]
    fn the_last_place_goes_the_way_it_is_told() {
        use Round::*;
        for (n, to, how, says) in [
            (1.005, -2, HalfExpand, "1.01"),
            (0.5, 0, HalfExpand, "1"),
            (0.5, 0, HalfEven, "0"),
            (1.5, 0, HalfEven, "2"),
            (2.5, 0, HalfEven, "2"),
            (0.4, 0, HalfExpand, "0"),
            (0.04, 0, Expand, "1"),
            (0.04, 0, Ceil, "1"),
            (-0.04, 0, Ceil, "-0"),
            (-0.04, 0, Floor, "-1"),
            (999.95, -1, HalfExpand, "1000"),
            (99.0, 1, HalfExpand, "100"),
            (4.0, 1, HalfExpand, "0"),
            (6.0, 1, HalfExpand, "10"),
            (0.06, -1, HalfExpand, "0.1"),
            (1.55, -1, HalfTrunc, "1.5"),
            (-1.55, -1, HalfCeil, "-1.5"),
            (-1.55, -1, HalfFloor, "-1.6"),
            (123.0, 0, Expand, "123"),
        ] {
            assert_eq!(rounded(n, to, how), says, "{n} {to} {how:?}");
        }
    }

    #[test]
    fn text_is_read_or_refused() {
        assert_eq!(Decimal::read("0012.50e1").unwrap().written(1, 2).0, "125");
        for bad in ["", ".", "1x", "--1", "1e99999999999"] {
            assert_eq!(Decimal::read(bad), None, "{bad}");
        }
    }
}
