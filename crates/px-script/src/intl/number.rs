//! How a number is written: `Intl.NumberFormat` (ECMA-402, "NumberFormat Objects") in
//! English.

use super::decimal::{Decimal, Round};
use super::locale::English;
use super::words::{self, Currency, Unit};

/// A piece of what was written, by its name in ECMA-402.
pub(crate) type Part = (&'static str, String);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Show {
    /// `$`, or `CA$` where a bare one is another's.
    Symbol,
    Narrow,
    Code,
    Name,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Length {
    Long,
    Short,
    Narrow,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Style {
    Decimal,
    Percent,
    Currency {
        code: String,
        show: Show,
        accounting: bool,
    },
    /// A unit, and the one it is per.
    Unit {
        name: String,
        long: Length,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Notation {
    Standard,
    Scientific,
    Engineering,
    Compact { long: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Group {
    Never,
    Auto,
    Always,
    /// Only where the first group has two digits.
    Min2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Sign {
    Auto,
    Always,
    Never,
    ExceptZero,
    Negative,
}

/// How many digits are written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Precision {
    Fraction,
    Significant,
    /// Whichever says more, or less.
    More,
    Less,
    /// Two digits of a small number and no fraction of a big one.
    Compact,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Digits {
    pub whole: u32,
    pub fraction: (u32, u32),
    pub significant: (u32, u32),
    pub by: Precision,
    pub round: Round,
    /// Leave off the fraction when it is nothing.
    pub strip: bool,
}

impl Default for Digits {
    fn default() -> Digits {
        Digits {
            whole: 1,
            fraction: (0, 3),
            significant: (1, 21),
            by: Precision::Fraction,
            round: Round::HalfExpand,
            strip: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct NumberFormat {
    pub english: English,
    pub style: Style,
    pub notation: Notation,
    pub group: Group,
    pub sign: Sign,
    pub digits: Digits,
}

/// What is to be written.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Number {
    Finite(Decimal),
    Infinite { negative: bool },
    Nothing,
}

impl Number {
    pub fn of(n: f64) -> Number {
        match Decimal::of(n) {
            Some(d) => Number::Finite(d),
            None if n.is_nan() => Number::Nothing,
            None => Number::Infinite { negative: n < 0.0 },
        }
    }

    /// Text as a number has it, so that a long one keeps all its digits.
    pub fn read(text: &str) -> Number {
        let text = text.trim();
        match text {
            "" => return Number::of(0.0),
            "Infinity" | "+Infinity" => return Number::of(f64::INFINITY),
            "-Infinity" => return Number::of(f64::NEG_INFINITY),
            _ => {}
        }
        for (prefix, base) in [("0x", 16), ("0o", 8), ("0b", 2)] {
            if let Some(t) = text.to_ascii_lowercase().strip_prefix(prefix) {
                let n = u64::from_str_radix(t, base).map(|n| n as f64);
                return Number::of(n.unwrap_or(f64::NAN));
            }
        }
        Decimal::read(text).map_or(Number::Nothing, Number::Finite)
    }
}

impl Digits {
    /// Round it. Returns how many digits there are at least before the point and after it.
    pub fn round_to(&self, d: &mut Decimal) -> (usize, usize) {
        let fraction = |d: &mut Decimal| {
            d.round(-i32::try_from(self.fraction.1).unwrap_or(0), self.round);
        };
        let significant = |d: &mut Decimal| d.round_to_digits(self.significant.1, self.round);
        // How many places there have to be for so many digits to be there.
        let places = |d: &Decimal| {
            let least = i32::try_from(self.significant.0).unwrap_or(0);
            usize::try_from(least - 1 - d.magnitude()).unwrap_or(0)
        };
        let whole = self.whole as usize;
        let least = match self.by {
            Precision::Fraction => {
                fraction(d);
                self.fraction.0 as usize
            }
            Precision::Significant => {
                significant(d);
                places(d)
            }
            Precision::Compact => {
                if d.magnitude() >= 1 {
                    d.round(0, self.round);
                } else {
                    d.round_to_digits(2, self.round);
                }
                0
            }
            Precision::More | Precision::Less => {
                let (mut f, mut s) = (d.clone(), d.clone());
                fraction(&mut f);
                significant(&mut s);
                // The place that each would round at: the lower one says more.
                let f_at = -i32::try_from(self.fraction.1).unwrap_or(0);
                let digits = i32::try_from(self.significant.1).unwrap_or(0);
                let s_at = d.magnitude() + 1 - digits;
                if (s_at <= f_at) == (self.by == Precision::More) {
                    let least = places(&s);
                    *d = s;
                    least
                } else {
                    *d = f;
                    self.fraction.0 as usize
                }
            }
        };
        let least = if self.strip && d.places() == 0 {
            0
        } else {
            least
        };
        (whole, least)
    }
}

impl NumberFormat {
    pub fn plain(english: English) -> NumberFormat {
        NumberFormat {
            english,
            style: Style::Decimal,
            notation: Notation::Standard,
            group: Group::Auto,
            sign: Sign::Auto,
            digits: Digits::default(),
        }
    }

    pub fn format(&self, n: Number) -> String {
        let parts = self.parts(n);
        parts.into_iter().map(|p| p.1).collect()
    }

    /// The number as it will be read, and the power of ten it is of.
    fn scaled(&self, d: &Decimal) -> (Decimal, i32) {
        let power = |m: i32| match self.notation {
            Notation::Standard => 0,
            Notation::Scientific => m,
            Notation::Engineering => m.div_euclid(3) * 3,
            Notation::Compact { .. } => (m.div_euclid(3) * 3).clamp(0, 12),
        };
        let first = power(d.magnitude());
        let mut out = d.clone().times_ten_to(-first);
        self.digits.round_to(&mut out);
        // 999,999 is a million once it is rounded.
        let again = power(out.magnitude() + first);
        if again == first || out.is_zero() {
            return (out, first);
        }
        let mut out = d.clone().times_ten_to(-again);
        self.digits.round_to(&mut out);
        (out, again)
    }

    pub fn parts(&self, n: Number) -> Vec<Part> {
        let (negative, zero, mut number, one) = match n {
            Number::Nothing => (false, false, vec![("nan", "NaN".to_owned())], false),
            Number::Infinite { negative } => {
                (negative, false, vec![("infinity", "∞".to_owned())], false)
            }
            Number::Finite(d) => {
                let d = if self.style == Style::Percent {
                    d.times_ten_to(2)
                } else {
                    d
                };
                self.finite(&d)
            }
        };
        let sign = match self.sign {
            Sign::Auto => negative.then_some('-'),
            Sign::Always => Some(if negative { '-' } else { '+' }),
            Sign::Never => None,
            Sign::ExceptZero if zero => None,
            Sign::ExceptZero => Some(if negative { '-' } else { '+' }),
            Sign::Negative => (negative && !zero).then_some('-'),
        };
        let nan = number.first().is_some_and(|p| p.0 == "nan");
        let sign = sign.filter(|_| !nan || self.sign == Sign::Always);
        let signed = |c: char| {
            let kind = if c == '-' { "minusSign" } else { "plusSign" };
            (kind, c.to_string())
        };
        let mut out: Vec<Part> = Vec::new();
        match &self.style {
            Style::Decimal => {
                out.extend(sign.map(signed));
                out.append(&mut number);
            }
            Style::Percent => {
                out.extend(sign.map(signed));
                out.append(&mut number);
                out.push(("percentSign", "%".to_owned()));
            }
            Style::Currency {
                code,
                show,
                accounting,
            } => {
                let known = words::currency(code);
                if *show == Show::Name {
                    out.extend(sign.map(signed));
                    out.append(&mut number);
                    out.push(("literal", " ".to_owned()));
                    out.push(("currency", words::currency_name(code, one)));
                    return out;
                }
                let brackets = *accounting && sign == Some('-');
                if brackets {
                    out.push(("literal", "(".to_owned()));
                } else {
                    out.extend(sign.map(signed));
                }
                let symbol = self.symbol(code, known, *show);
                // Letters are kept off the digits.
                let apart = symbol.chars().last().is_some_and(char::is_alphabetic);
                out.push(("currency", symbol));
                if apart {
                    out.push(("literal", "\u{A0}".to_owned()));
                }
                out.append(&mut number);
                if brackets {
                    out.push(("literal", ")".to_owned()));
                }
            }
            Style::Unit { name, long } => {
                out.extend(sign.map(signed));
                out.append(&mut number);
                let (before, unit) = unit_text(name, *long, one);
                if !before.is_empty() {
                    out.push(("literal", before.to_owned()));
                }
                out.push(("unit", unit));
            }
        }
        out
    }

    fn symbol(&self, code: &str, known: Option<&Currency>, show: Show) -> String {
        let own = self.english.currency();
        let found = match (show, known) {
            (Show::Code, _) | (_, None) => None,
            (Show::Narrow, Some(c)) => Some(c.narrow),
            (_, Some(c)) if own == Some(code) => Some(c.narrow),
            // In Australia all others are written out.
            (_, Some(_)) if self.english == English::Australia => match code {
                "XPF" => Some("CFP"),
                _ => None,
            },
            (_, Some(_)) if own != Some("USD") && code == "USD" => Some("US$"),
            (_, Some(_)) if own != Some("USD") && code == "JPY" => Some("JP¥"),
            (_, Some(c)) => Some(c.symbol),
        };
        found.filter(|s| !s.is_empty()).unwrap_or(code).to_owned()
    }

    /// Whether it is below zero, or none, its parts, and whether it is a single one.
    fn finite(&self, d: &Decimal) -> (bool, bool, Vec<Part>, bool) {
        let (mut shown, power) = self.scaled(d);
        let (whole, least) = self.digits.round_to(&mut shown);
        let (before, after) = shown.written(whole, least);
        let mut out: Vec<Part> = Vec::new();
        self.put_whole(&before, &mut out);
        let one = shown.is_one() && after.is_empty() && power == 0;
        if !after.is_empty() {
            out.push(("decimal", ".".to_owned()));
            out.push(("fraction", after));
        }
        match self.notation {
            Notation::Standard => {}
            Notation::Scientific | Notation::Engineering => {
                out.push(("exponentSeparator", "E".to_owned()));
                if power < 0 {
                    out.push(("exponentMinusSign", "-".to_owned()));
                }
                out.push(("exponentInteger", power.unsigned_abs().to_string()));
            }
            Notation::Compact { long } => {
                let at = usize::try_from(power / 3).unwrap_or(0);
                let (short, name) = [
                    ("", ""),
                    ("K", "thousand"),
                    ("M", "million"),
                    ("B", "billion"),
                    ("T", "trillion"),
                ]
                .get(at)
                .copied()
                .unwrap_or_default();
                if long && !name.is_empty() {
                    out.push(("literal", " ".to_owned()));
                    out.push(("compact", name.to_owned()));
                } else if !short.is_empty() {
                    out.push(("compact", short.to_owned()));
                }
            }
        }
        (d.negative, shown.is_zero(), out, one)
    }

    fn put_whole(&self, digits: &str, out: &mut Vec<Part>) {
        let least = match self.group {
            Group::Never => usize::MAX,
            Group::Auto | Group::Always => 4,
            Group::Min2 => 5,
        };
        if digits.len() < least {
            out.push(("integer", digits.to_owned()));
            return;
        }
        let mut rest = digits;
        let mut first = match digits.len() % 3 {
            0 => 3,
            n => n,
        };
        while !rest.is_empty() {
            let (group, more) = rest.split_at_checked(first).unwrap_or((rest, ""));
            if !out.is_empty() {
                out.push(("group", ",".to_owned()));
            }
            out.push(("integer", group.to_owned()));
            rest = more;
            first = 3;
        }
    }

    /// From one number to another. The two are one when they are written the same.
    pub fn range(&self, from: Number, to: Number) -> Vec<(Part, &'static str)> {
        let (from, to) = (self.parts(from), self.parts(to));
        if from == to {
            let about = (("approximatelySign", "~".to_owned()), "shared");
            let all = from.into_iter().map(|p| (p, "shared"));
            return std::iter::once(about).chain(all).collect();
        }
        // `$3 – $5` but `3–5 kg` and `CHF 3–5`: what goes around both is said once when it is a
        // unit, or longer than one letter.
        let (mut a, mut b) = (Around::of(self, from), Around::of(self, to));
        let same = a.before == b.before && a.after == b.after;
        let letters = |a: &Around| -> usize {
            let both = a.before.iter().chain(&a.after);
            both.map(|p| p.1.chars().count()).sum()
        };
        let once = same && letters(&a) > 1;
        let power = a.number.iter().any(|p| p.0 == "exponentInteger");
        let wide = power || !once && letters(&a) > 0;
        let dash = if wide { " – " } else { "–" };
        let mut out: Vec<(Part, &'static str)> = Vec::new();
        let mut put = |all: &mut Vec<Part>, source| {
            out.extend(all.drain(..).map(|p| (p, source)));
        };
        put(&mut a.before, if once { "shared" } else { "startRange" });
        put(&mut a.number, "startRange");
        if !once {
            put(&mut a.after, "startRange");
        }
        put(&mut vec![("literal", dash.to_owned())], "shared");
        if !once {
            put(&mut b.before, "endRange");
        }
        put(&mut b.number, "endRange");
        put(&mut b.after, if once { "shared" } else { "endRange" });
        put(&mut b.unit, "shared");
        out
    }
}

/// A number that was written, and what is around it.
#[derive(Default)]
struct Around {
    before: Vec<Part>,
    number: Vec<Part>,
    after: Vec<Part>,
    /// A unit, or the name of a currency, and what keeps it off.
    unit: Vec<Part>,
}

impl Around {
    fn of(f: &NumberFormat, parts: Vec<Part>) -> Around {
        let outside = match f.style {
            Style::Unit { .. } => true,
            Style::Currency { show, .. } => show == Show::Name,
            Style::Percent => matches!(f.notation, Notation::Compact { .. }),
            Style::Decimal => false,
        };
        let mut all = Around::default();
        for p in parts {
            let of_number = matches!(
                p.0,
                "integer" | "group" | "decimal" | "fraction" | "nan" | "infinity"
            ) || p.0.starts_with("exponent");
            if of_number {
                all.number.push(p);
            } else if all.number.is_empty() {
                all.before.push(p);
            } else if outside && (p.0 != "compact" && !all.unit.is_empty() || is_unit(p.0)) {
                all.unit.push(p);
            } else {
                all.after.push(p);
            }
        }
        // The gap before a unit goes with it.
        if !all.unit.is_empty() && all.after.last().is_some_and(|p| p.0 == "literal") {
            all.unit.splice(0..0, all.after.pop());
        }
        all
    }
}

fn is_unit(kind: &str) -> bool {
    matches!(kind, "unit" | "currency" | "percentSign")
}

/// What is between a number and its unit, and the unit.
fn unit_text(name: &str, long: Length, one: bool) -> (&'static str, String) {
    let (first, per) = match name.split_once("-per-") {
        Some((a, b)) => (a, Some(b)),
        None => (name, None),
    };
    let text = |u: &Unit, one: bool| match long {
        Length::Long if one => u.one,
        Length::Long => u.many,
        Length::Short if !one && !u.shorts.is_empty() => u.shorts,
        Length::Short => u.short,
        Length::Narrow => u.narrow,
    };
    // A few have a name of their own.
    let own = match (name, long) {
        ("mile-per-hour", Length::Short) => Some(("\u{20}", "mph")),
        ("mile-per-hour", Length::Narrow) => Some(("", "mph")),
        ("mile-per-gallon", Length::Short) => Some((" ", "mpg")),
        ("mile-per-gallon", Length::Narrow) => Some(("", "mpg")),
        _ => None,
    };
    if let Some((gap, own)) = own {
        return (gap, own.to_owned());
    }
    let Some(u) = words::unit(first) else {
        return (" ", name.to_owned());
    };
    let mut out = text(u, one).to_owned();
    if let Some(p) = per.and_then(words::unit) {
        out.push_str(if long == Length::Long { " per " } else { "/" });
        out.push_str(match long {
            Length::Long => p.one,
            // `km/h`, though an hour by itself is `hr`.
            Length::Short | Length::Narrow => match p.name {
                "second" => "s",
                "minute" => "min",
                "hour" => "h",
                "day" => "d",
                "week" => "w",
                "month" => "m",
                "year" => "y",
                _ if long == Length::Short => p.short,
                _ => p.narrow,
            },
        });
    }
    let touching = out.starts_with(['%', '°', '′', '″']);
    let gap = if long == Length::Narrow || touching && long != Length::Long {
        ""
    } else {
        " "
    };
    (gap, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usd() -> NumberFormat {
        NumberFormat {
            style: Style::Currency {
                code: "USD".into(),
                show: Show::Symbol,
                accounting: false,
            },
            digits: Digits {
                fraction: (2, 2),
                ..Digits::default()
            },
            ..NumberFormat::plain(English::Us)
        }
    }

    fn say(f: &NumberFormat, n: f64) -> String {
        f.format(Number::of(n))
    }

    #[test]
    fn prices() {
        let f = usd();
        assert_eq!(say(&f, 1234567.5), "$1,234,567.50");
        assert_eq!(say(&f, 0.0), "$0.00");
        assert_eq!(say(&f, -5.0), "-$5.00");
        assert_eq!(say(&f, 999.999), "$1,000.00");
        assert_eq!(
            f.format(Number::read("12345678901234567890.12")),
            "$12,345,678,901,234,567,890.12"
        );
        let accounting = NumberFormat {
            style: Style::Currency {
                code: "EUR".into(),
                show: Show::Symbol,
                accounting: true,
            },
            ..usd()
        };
        assert_eq!(say(&accounting, -5.0), "(€5.00)");
        let of = |code: &str, show, english| NumberFormat {
            english,
            style: Style::Currency {
                code: code.into(),
                show,
                accounting: false,
            },
            ..usd()
        };
        assert_eq!(say(&of("CAD", Show::Symbol, English::Us), 5.0), "CA$5.00");
        assert_eq!(say(&of("CAD", Show::Narrow, English::Us), 5.0), "$5.00");
        assert_eq!(say(&of("CAD", Show::Symbol, English::Canada), 5.0), "$5.00");
        assert_eq!(
            say(&of("USD", Show::Symbol, English::Canada), 5.0),
            "US$5.00"
        );
        assert_eq!(
            say(&of("CHF", Show::Symbol, English::Us), 5.0),
            "CHF\u{A0}5.00"
        );
        assert_eq!(
            say(&of("USD", Show::Code, English::Us), 5.0),
            "USD\u{A0}5.00"
        );
        assert_eq!(
            say(&of("USD", Show::Name, English::Us), 1.0),
            "1.00 US dollars"
        );
        assert_eq!(
            say(&of("XYZ", Show::Symbol, English::Us), 1.0),
            "XYZ\u{A0}1.00"
        );
    }

    #[test]
    fn plain_numbers() {
        let f = NumberFormat::plain(English::Us);
        for (n, says) in [
            (1234.5678, "1,234.568"),
            (0.1 + 0.2, "0.3"),
            (-0.0, "-0"),
            (1e21, "1,000,000,000,000,000,000,000"),
            (f64::NAN, "NaN"),
            (f64::NEG_INFINITY, "-∞"),
        ] {
            assert_eq!(say(&f, n), says);
        }
        let min2 = NumberFormat {
            group: Group::Min2,
            ..f.clone()
        };
        assert_eq!(say(&min2, 1234.0) + &say(&min2, 12345.0), "123412,345");
        let percent = NumberFormat {
            style: Style::Percent,
            digits: Digits {
                fraction: (0, 0),
                ..Digits::default()
            },
            ..f.clone()
        };
        assert_eq!(say(&percent, 0.256), "26%");
        let signed = NumberFormat {
            sign: Sign::ExceptZero,
            ..f
        };
        assert_eq!(
            say(&signed, 3.0) + &say(&signed, 0.0) + &say(&signed, -0.0),
            "+300"
        );
    }

    #[test]
    fn big_numbers_said_short() {
        let short = NumberFormat {
            notation: Notation::Compact { long: false },
            digits: Digits {
                by: Precision::Compact,
                ..Digits::default()
            },
            ..NumberFormat::plain(English::Us)
        };
        for (n, says) in [
            (999.0, "999"),
            (1234.0, "1.2K"),
            (12_345.0, "12K"),
            (999_999.0, "1M"),
            (1_500_000.0, "1.5M"),
            (2.5e13, "25T"),
            (0.123, "0.12"),
            (1.55, "1.6"),
        ] {
            assert_eq!(say(&short, n), says);
        }
        let long = NumberFormat {
            notation: Notation::Compact { long: true },
            ..short
        };
        assert_eq!(say(&long, 4_200_000.0), "4.2 million");
        let scientific = NumberFormat {
            notation: Notation::Scientific,
            ..NumberFormat::plain(English::Us)
        };
        assert_eq!(say(&scientific, 123_456.0), "1.235E5");
        assert_eq!(say(&scientific, 0.000_12), "1.2E-4");
    }

    #[test]
    fn units() {
        let of = |name: &str, long| NumberFormat {
            style: Style::Unit {
                name: name.into(),
                long,
            },
            ..NumberFormat::plain(English::Us)
        };
        assert_eq!(say(&of("kilogram", Length::Short), 16.5), "16.5 kg");
        assert_eq!(say(&of("inch", Length::Long), 1.0), "1 inch");
        assert_eq!(say(&of("foot", Length::Long), 2.0), "2 feet");
        assert_eq!(say(&of("mile-per-hour", Length::Short), 20.0), "20 mph");
        assert_eq!(
            say(&of("liter-per-day", Length::Long), 20.0),
            "20 liters per day"
        );
        assert_eq!(say(&of("fahrenheit", Length::Short), 70.0), "70°F");
        assert_eq!(say(&of("day", Length::Short), 3.0), "3 days");
        assert_eq!(say(&of("day", Length::Narrow), 3.0), "3d");
    }

    #[test]
    fn from_one_to_another() {
        let text = |all: Vec<(Part, &str)>| all.into_iter().map(|p| p.0.1).collect::<String>();
        let f = usd();
        let range = |f: &NumberFormat, a, b| text(f.range(Number::of(a), Number::of(b)));
        assert_eq!(range(&f, 3.0, 5.0), "$3.00 – $5.00");
        assert_eq!(range(&f, 3.0, 3.0), "~$3.00");
        assert_eq!(range(&NumberFormat::plain(English::Us), 3.0, 5.0), "3–5");
        // What is longer than a letter is said once, and so is a unit.
        let of = |style| NumberFormat {
            style,
            ..NumberFormat::plain(English::Us)
        };
        let francs = of(Style::Currency {
            code: "CHF".to_owned(),
            show: Show::Symbol,
            accounting: false,
        });
        assert_eq!(range(&francs, 3.0, 5.0), "CHF\u{A0}3–5");
        assert_eq!(range(&of(Style::Percent), 0.1, 0.25), "10% – 25%");
        let miles = of(Style::Unit {
            name: "mile".to_owned(),
            long: Length::Long,
        });
        assert_eq!(range(&miles, 1.0, 5.0), "1–5 miles");
    }

    #[test]
    fn digits_by_count() {
        let of = |by, significant, fraction| NumberFormat {
            digits: Digits {
                by,
                significant,
                fraction,
                ..Digits::default()
            },
            ..NumberFormat::plain(English::Us)
        };
        assert_eq!(
            say(&of(Precision::Significant, (1, 3), (0, 0)), 1234.0),
            "1,230"
        );
        assert_eq!(
            say(&of(Precision::Significant, (4, 4), (0, 0)), 1.5),
            "1.500"
        );
        assert_eq!(say(&of(Precision::More, (1, 2), (0, 2)), 1.234), "1.23");
        assert_eq!(say(&of(Precision::Less, (1, 2), (0, 2)), 1.234), "1.2");
    }
}
