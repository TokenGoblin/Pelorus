//! Dates and times as `<input>` writes them (HTML "Dates and times"), and as numbers.
//!
//! The number of a date, a week or a time is milliseconds: since 1970, of the day a week
//! begins with, and since midnight. That of a month is months since the first of 1970.

use crate::form::TextKind;

/// Milliseconds in a day.
pub const DAY: i64 = 86_400_000;
const WEEK: i64 = 7;
/// Script's `Date` ends in this year, so nothing here goes past it.
const LAST_YEAR: i64 = 275_759;

/// The year, month and day that is this many days after the first of 1970.
#[must_use]
pub const fn civil(days: i64) -> (i64, i64, i64) {
    // From March on, so that the day a leap year has more is the last.
    let since = days + 719_468;
    let era = since.div_euclid(146_097);
    let day = since.rem_euclid(146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let of_year = day - (365 * year + year / 4 - year / 100);
    let month = (5 * of_year + 2) / 153;
    let d = of_year - (153 * month + 2) / 5 + 1;
    let m = if month < 10 { month + 3 } else { month - 9 };
    (year + era * 400 + (m <= 2) as i64, m, d)
}

/// The other way about.
#[must_use]
pub const fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let year = y.rem_euclid(400);
    let month = if m > 2 { m - 3 } else { m + 9 };
    let of_year = (153 * month + 2) / 5 + d - 1;
    let day = year * 365 + year / 4 - year / 100 + of_year;
    era * 146_097 + day - 719_468
}

/// How many days month `m` of year `y` has.
#[must_use]
pub const fn days_in(y: i64, m: i64) -> i64 {
    let (next, of) = if m >= 12 { (1, y + 1) } else { (m + 1, y) };
    days_from_civil(of, next, 1) - days_from_civil(y, m, 1)
}

/// Which day of the week a day is, from Monday as 0.
#[must_use]
pub const fn weekday(days: i64) -> i64 {
    (days + 3).rem_euclid(WEEK)
}

/// The Monday that the first week of a year begins with: the week with January 4 in it.
const fn first_monday(year: i64) -> i64 {
    let fourth = days_from_civil(year, 1, 4);
    fourth - weekday(fourth)
}

/// The year and the number of the week a day is in.
#[must_use]
pub const fn week_of(days: i64) -> (i64, i64) {
    // A week belongs to the year its Thursday is in.
    let (year, _, _) = civil(days - weekday(days) + 3);
    (year, (days - first_monday(year)) / WEEK + 1)
}

/// Digits and nothing else, from `least` of them to `most`.
fn digits(s: &str, least: usize, most: usize) -> Option<i64> {
    ((least..=most).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
}

fn year(s: &str) -> Option<i64> {
    digits(s, 4, 6).filter(|y| (1..=LAST_YEAR).contains(y))
}

fn two(s: &str, least: i64, most: i64) -> Option<i64> {
    digits(s, 2, 2).filter(|n| (least..=most).contains(n))
}

fn month(s: &str) -> Option<(i64, i64)> {
    let (y, m) = s.split_once('-')?;
    Some((year(y)?, two(m, 1, 12)?))
}

fn date(s: &str) -> Option<i64> {
    let (rest, d) = s.rsplit_once('-')?;
    let (y, m) = month(rest)?;
    Some(days_from_civil(y, m, two(d, 1, days_in(y, m))?))
}

fn week(s: &str) -> Option<i64> {
    let (y, w) = s.split_once("-W")?;
    let y = year(y)?;
    let most = (first_monday(y + 1) - first_monday(y)) / WEEK;
    Some(first_monday(y) + (two(w, 1, most)? - 1) * WEEK)
}

/// Milliseconds since midnight.
fn time(s: &str) -> Option<i64> {
    let mut parts = s.split(':');
    let hour = two(parts.next()?, 0, 23)?;
    let minute = two(parts.next()?, 0, 59)?;
    let mut ms = (hour * 60 + minute) * 60_000;
    if let Some(s) = parts.next() {
        let (s, part) = match s.split_once('.') {
            Some((s, p)) => {
                // Tenths, hundredths or thousandths.
                let scale = match p.len() {
                    1 => 100,
                    2 => 10,
                    _ => 1,
                };
                (s, digits(p, 1, 3)? * scale)
            }
            None => (s, 0),
        };
        ms += two(s, 0, 59)? * 1000 + part;
    }
    parts.next().is_none().then_some(ms)
}

/// The number that `s` stands for in a field of this kind; `None` where it is no such date
/// or time, or the field is for something else.
#[must_use]
pub fn read(kind: TextKind, s: &str) -> Option<i64> {
    match kind {
        TextKind::Date => date(s).map(|d| d * DAY),
        TextKind::Month => month(s).map(|(y, m)| (y - 1970) * 12 + m - 1),
        TextKind::Week => week(s).map(|d| d * DAY),
        TextKind::Time => time(s),
        TextKind::DateTime => {
            let (d, t) = s.split_once(['T', ' '])?;
            Some(date(d)? * DAY + time(t)?)
        }
        _ => None,
    }
}

fn clock(ms: i64) -> String {
    let (h, m) = (ms / 3_600_000, ms / 60_000 % 60);
    let (s, part) = (ms / 1000 % 60, ms % 1000);
    match (s, part) {
        (0, 0) => format!("{h:02}:{m:02}"),
        (_, 0) => format!("{h:02}:{m:02}:{s:02}"),
        _ => {
            let text = format!("{h:02}:{m:02}:{s:02}.{part:03}");
            text.trim_end_matches('0').to_string()
        }
    }
}

/// How a field of this kind writes a number; `None` where it cannot.
#[must_use]
pub fn write(kind: TextKind, n: i64) -> Option<String> {
    let day = |n: i64| {
        let (y, m, d) = civil(n.div_euclid(DAY));
        format!("{y:04}-{m:02}-{d:02}")
    };
    let fits = |y: i64| (1..=LAST_YEAR).contains(&y);
    match kind {
        TextKind::Time => return Some(clock(n.rem_euclid(DAY))),
        TextKind::Month => {
            let y = n.div_euclid(12).checked_add(1970)?;
            return fits(y).then(|| format!("{y:04}-{:02}", n.rem_euclid(12) + 1));
        }
        TextKind::Date | TextKind::Week | TextKind::DateTime => {}
        _ => return None,
    }
    // Far outside what can be written, before counting the years of it.
    if n.unsigned_abs() > (LAST_YEAR * 366 * DAY).unsigned_abs() {
        return None;
    }
    let days = n.div_euclid(DAY);
    let of = match kind {
        TextKind::Week => week_of(days).0,
        _ => civil(days).0,
    };
    fits(of).then(|| match kind {
        TextKind::Date => day(n),
        TextKind::Week => {
            let (y, w) = week_of(days);
            format!("{y:04}-W{w:02}")
        }
        _ => format!("{}T{}", day(n), clock(n.rem_euclid(DAY))),
    })
}

/// How `s` is written when nothing is said twice: no seconds that are none, and a `T`
/// between a day and a time.
#[must_use]
pub fn tidy(kind: TextKind, s: &str) -> Option<String> {
    let n = read(kind, s)?;
    match kind {
        TextKind::DateTime => write(kind, n),
        _ => Some(s.to_string()),
    }
}

/// What the numbers of a kind go up by: the number of one of its units, how many of them a
/// step is when the page doesn't say, and what steps are counted from.
#[must_use]
pub const fn steps(kind: TextKind) -> Option<(i64, i64, i64)> {
    match kind {
        TextKind::Date => Some((DAY, 1, 0)),
        TextKind::Month => Some((1, 1, 0)),
        // The first Monday before 1970.
        TextKind::Week => Some((WEEK * DAY, 1, -3 * DAY)),
        TextKind::Time | TextKind::DateTime => Some((1000, 60, 0)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_there_and_back() {
        for days in (-800_000..800_000).step_by(37) {
            let (y, m, d) = civil(days);
            assert_eq!(days_from_civil(y, m, d), days);
            assert!((1..=days_in(y, m)).contains(&d));
        }
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(weekday(0), 3, "a Thursday");
        assert_eq!(days_in(2024, 2), 29);
        assert_eq!(days_in(1900, 2), 28);
        assert_eq!(days_in(2026, 12), 31);
    }

    #[test]
    fn what_is_read() {
        use TextKind::{Date, DateTime, Month, Time, Week};
        let good = [
            (Date, "1970-01-02", DAY),
            (Date, "2000-02-29", 11_016 * DAY),
            (Date, "0001-01-01", days_from_civil(1, 1, 1) * DAY),
            (Date, "12026-01-01", days_from_civil(12_026, 1, 1) * DAY),
            (Month, "1970-01", 0),
            (Month, "1969-12", -1),
            // The examples of the specification.
            (Week, "1970-W01", -3 * DAY),
            (Week, "2020-W53", days_from_civil(2020, 12, 28) * DAY),
            (Time, "00:01", 60_000),
            (Time, "23:59:59.5", DAY - 500),
            (Time, "10:00:07", 36_007_000),
            (DateTime, "1970-01-01T01:00", 3_600_000),
            (DateTime, "1970-01-01 01:00:00", 3_600_000),
        ];
        for (kind, text, n) in good {
            assert_eq!(read(kind, text), Some(n), "{text}");
        }
        let bad = [
            (Date, "2026-02-29"),
            (Date, "2026-2-9"),
            (Date, "2026-00-10"),
            (Date, "0000-01-01"),
            (Date, "+226-01-01"),
            (Date, "2026-12-24T10:00"),
            (Date, ""),
            (Month, "2026-13"),
            (Week, "2026-W54"),
            (Week, "2021-W53"),
            (Week, "2021-w01"),
            (Time, "24:00"),
            (Time, "10"),
            (Time, "10:00:00.1234"),
            (Time, "10:00:00:00"),
            (DateTime, "2026-12-24"),
            (DateTime, "2026-12-24T"),
            (TextKind::Text, "2026-12-24"),
        ];
        for (kind, text) in bad {
            assert_eq!(read(kind, text), None, "{text}");
        }
    }

    #[test]
    fn what_is_written() {
        use TextKind::{Date, DateTime, Month, Time, Week};
        let all = [
            (Date, "2026-12-24"),
            (Date, "0044-03-15"),
            (Month, "2026-01"),
            (Month, "1969-12"),
            (Week, "2026-W53"),
            (Week, "2025-W01"),
            (Time, "00:00"),
            (Time, "07:05:09"),
            (Time, "07:05:09.25"),
            (DateTime, "2026-12-24T18:30"),
        ];
        for (kind, text) in all {
            let n = read(kind, text).unwrap();
            assert_eq!(write(kind, n).as_deref(), Some(text));
        }
        assert_eq!(
            tidy(DateTime, "2026-12-24 18:30:00").as_deref(),
            Some("2026-12-24T18:30")
        );
        for kind in [Date, Month, Week, DateTime] {
            assert_eq!(write(kind, i64::MAX), None);
            assert_eq!(write(kind, i64::MIN), None);
        }
        assert_eq!(write(Date, -DAY * 800_000), None, "before the first year");
    }
}
