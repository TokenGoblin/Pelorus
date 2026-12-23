//! Time zones by their names: how far each is from UTC, and when its clocks change. The
//! rules are those in force now, which are wrong for years long past.

use super::date::{civil, days_from_civil};

/// When the clocks go on and back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Summer {
    Never,
    /// The second Sunday of March to the first of November, at two by their own clock.
    America,
    /// The last Sundays of March and October, at one in UTC.
    Europe,
    /// The first Sundays of October and April, at two by the standard clock.
    Australia,
    /// The last Sunday of September to the first of April.
    NewZealand,
}

#[derive(Debug)]
pub(crate) struct Zone {
    pub name: &'static str,
    /// Minutes east of UTC when it is not summer.
    offset: i32,
    summer: Summer,
    /// Its short name in English when there is one: standard, summer, and either.
    short: &'static [&'static str; 3],
    /// Its long one, with the word for the time of year in the middle.
    long: &'static str,
}

const NONE: &[&str; 3] = &["", "", ""];
const EASTERN: &[&str; 3] = &["EST", "EDT", "ET"];
const CENTRAL: &[&str; 3] = &["CST", "CDT", "CT"];
const MOUNTAIN: &[&str; 3] = &["MST", "MDT", "MT"];
const PACIFIC: &[&str; 3] = &["PST", "PDT", "PT"];
const ATLANTIC: &[&str; 3] = &["AST", "ADT", "AT"];

const fn zone(
    name: &'static str,
    offset: i32,
    summer: Summer,
    short: &'static [&'static str; 3],
    long: &'static str,
) -> Zone {
    Zone {
        name,
        offset,
        summer,
        short,
        long,
    }
}

use Summer::{America, Australia, Europe, Never, NewZealand};

const ZONES: &[Zone] = &[
    zone(
        "UTC",
        0,
        Never,
        &["UTC", "UTC", "UTC"],
        "Coordinated Universal Time",
    ),
    zone("America/New_York", -300, America, EASTERN, "Eastern"),
    zone("America/Detroit", -300, America, EASTERN, "Eastern"),
    zone(
        "America/Indiana/Indianapolis",
        -300,
        America,
        EASTERN,
        "Eastern",
    ),
    zone("America/Toronto", -300, America, EASTERN, "Eastern"),
    zone("America/Chicago", -360, America, CENTRAL, "Central"),
    zone("America/Winnipeg", -360, America, CENTRAL, "Central"),
    zone("America/Regina", -360, Never, CENTRAL, "Central"),
    zone("America/Mexico_City", -360, Never, CENTRAL, "Central"),
    zone("America/Denver", -420, America, MOUNTAIN, "Mountain"),
    zone("America/Boise", -420, America, MOUNTAIN, "Mountain"),
    zone("America/Edmonton", -420, America, MOUNTAIN, "Mountain"),
    zone("America/Phoenix", -420, Never, MOUNTAIN, "Mountain"),
    zone("America/Los_Angeles", -480, America, PACIFIC, "Pacific"),
    zone("America/Vancouver", -480, America, PACIFIC, "Pacific"),
    zone(
        "America/Anchorage",
        -540,
        America,
        &["AKST", "AKDT", "AKT"],
        "Alaska",
    ),
    zone(
        "Pacific/Honolulu",
        -600,
        Never,
        &["HST", "HDT", "HST"],
        "Hawaii-Aleutian",
    ),
    zone("America/Halifax", -240, America, ATLANTIC, "Atlantic"),
    zone("America/Puerto_Rico", -240, Never, ATLANTIC, "Atlantic"),
    zone("America/St_Johns", -210, America, NONE, "Newfoundland"),
    zone("America/Bogota", -300, Never, NONE, "Colombia"),
    zone("America/Lima", -300, Never, NONE, "Peru"),
    zone("America/Sao_Paulo", -180, Never, NONE, "Brasilia"),
    zone(
        "America/Argentina/Buenos_Aires",
        -180,
        Never,
        NONE,
        "Argentina",
    ),
    zone(
        "Europe/London",
        0,
        Europe,
        &["GMT", "GMT+1", "GMT"],
        "Greenwich Mean Time|British Summer Time",
    ),
    zone(
        "Europe/Dublin",
        0,
        Europe,
        &["GMT", "GMT+1", "GMT"],
        "Greenwich Mean Time|Irish Standard Time",
    ),
    zone("Europe/Lisbon", 0, Europe, NONE, "Western European"),
    zone("Europe/Paris", 60, Europe, NONE, "Central European"),
    zone("Europe/Berlin", 60, Europe, NONE, "Central European"),
    zone("Europe/Madrid", 60, Europe, NONE, "Central European"),
    zone("Europe/Rome", 60, Europe, NONE, "Central European"),
    zone("Europe/Amsterdam", 60, Europe, NONE, "Central European"),
    zone("Europe/Brussels", 60, Europe, NONE, "Central European"),
    zone("Europe/Vienna", 60, Europe, NONE, "Central European"),
    zone("Europe/Zurich", 60, Europe, NONE, "Central European"),
    zone("Europe/Copenhagen", 60, Europe, NONE, "Central European"),
    zone("Europe/Stockholm", 60, Europe, NONE, "Central European"),
    zone("Europe/Oslo", 60, Europe, NONE, "Central European"),
    zone("Europe/Prague", 60, Europe, NONE, "Central European"),
    zone("Europe/Warsaw", 60, Europe, NONE, "Central European"),
    zone("Europe/Budapest", 60, Europe, NONE, "Central European"),
    zone("Europe/Athens", 120, Europe, NONE, "Eastern European"),
    zone("Europe/Helsinki", 120, Europe, NONE, "Eastern European"),
    zone("Europe/Bucharest", 120, Europe, NONE, "Eastern European"),
    zone("Europe/Sofia", 120, Europe, NONE, "Eastern European"),
    zone("Europe/Kiev", 120, Europe, NONE, "Eastern European"),
    zone("Europe/Istanbul", 180, Never, NONE, "GMT+03:00"),
    zone("Europe/Moscow", 180, Never, NONE, "Moscow"),
    zone("Africa/Johannesburg", 120, Never, NONE, "South Africa"),
    zone("Africa/Lagos", 60, Never, NONE, "West Africa"),
    zone("Africa/Nairobi", 180, Never, NONE, "East Africa Time"),
    zone("Asia/Dubai", 240, Never, NONE, "Gulf"),
    zone("Asia/Riyadh", 180, Never, NONE, "Arabian"),
    zone("Asia/Karachi", 300, Never, NONE, "Pakistan"),
    zone("Asia/Calcutta", 330, Never, NONE, "India"),
    zone("Asia/Dhaka", 360, Never, NONE, "Bangladesh"),
    zone("Asia/Bangkok", 420, Never, NONE, "Indochina Time"),
    zone("Asia/Jakarta", 420, Never, NONE, "Western Indonesia Time"),
    zone("Asia/Singapore", 480, Never, NONE, "Singapore"),
    zone("Asia/Hong_Kong", 480, Never, NONE, "Hong Kong"),
    zone("Asia/Shanghai", 480, Never, NONE, "China"),
    zone("Asia/Taipei", 480, Never, NONE, "Taipei"),
    zone("Asia/Manila", 480, Never, NONE, "Philippine"),
    zone("Asia/Tokyo", 540, Never, NONE, "Japan"),
    zone("Asia/Seoul", 540, Never, NONE, "Korean"),
    zone("Australia/Perth", 480, Never, NONE, "Australian Western"),
    zone("Australia/Brisbane", 600, Never, NONE, "Australian Eastern"),
    zone(
        "Australia/Sydney",
        600,
        Australia,
        NONE,
        "Australian Eastern",
    ),
    zone(
        "Australia/Melbourne",
        600,
        Australia,
        NONE,
        "Australian Eastern",
    ),
    zone(
        "Australia/Hobart",
        600,
        Australia,
        NONE,
        "Australian Eastern",
    ),
    zone(
        "Australia/Adelaide",
        570,
        Australia,
        NONE,
        "Australian Central",
    ),
    zone("Pacific/Auckland", 720, NewZealand, NONE, "New Zealand"),
];

/// Other names of some.
const ALSO: &[(&str, &str)] = &[
    ("GMT", "UTC"),
    ("Etc/UTC", "UTC"),
    ("Etc/GMT", "UTC"),
    ("Etc/UCT", "UTC"),
    ("Zulu", "UTC"),
    ("US/Eastern", "America/New_York"),
    ("US/Central", "America/Chicago"),
    ("US/Mountain", "America/Denver"),
    ("US/Arizona", "America/Phoenix"),
    ("US/Pacific", "America/Los_Angeles"),
    ("US/Alaska", "America/Anchorage"),
    ("US/Hawaii", "Pacific/Honolulu"),
    ("EST5EDT", "America/New_York"),
    ("CST6CDT", "America/Chicago"),
    ("MST7MDT", "America/Denver"),
    ("PST8PDT", "America/Los_Angeles"),
    ("America/Indianapolis", "America/Indiana/Indianapolis"),
    ("America/Montreal", "America/Toronto"),
    ("America/Buenos_Aires", "America/Argentina/Buenos_Aires"),
    ("Asia/Kolkata", "Asia/Calcutta"),
    ("Europe/Kyiv", "Europe/Kiev"),
    ("Asia/Istanbul", "Europe/Istanbul"),
];

pub(crate) fn utc() -> &'static Zone {
    static UTC: Zone = zone(
        "UTC",
        0,
        Never,
        &["UTC", "UTC", "UTC"],
        "Coordinated Universal Time",
    );
    &UTC
}

pub(crate) fn find(name: &str) -> Option<&'static Zone> {
    let also = ALSO.iter().find(|a| a.0.eq_ignore_ascii_case(name));
    let name = also.map_or(name, |a| a.1);
    ZONES.iter().find(|z| z.name.eq_ignore_ascii_case(name))
}

pub(crate) fn names() -> impl Iterator<Item = &'static str> {
    ZONES.iter().map(|z| z.name)
}

const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// The Sunday of a month: the first, the second, or the last for -1. In days since 1970.
fn sunday(year: i64, month: i64, which: i64) -> i64 {
    if which < 0 {
        let (y, m) = if month == 12 {
            (year + 1, 1)
        } else {
            (year, month + 1)
        };
        let last = days_from_civil(y, m, 1) - 1;
        // 1970 began on a Thursday.
        return last - (last + 4).rem_euclid(7);
    }
    let first = days_from_civil(year, month, 1);
    first + (3 - first).rem_euclid(7) + 7 * (which - 1)
}

impl Zone {
    /// Whether it is summer there, `at` in Unix seconds.
    fn is_summer(&self, at: i64) -> bool {
        let offset = i64::from(self.offset) * MINUTE;
        let (year, _, _) = civil((at + offset).div_euclid(DAY));
        let (from, to) = match self.summer {
            Never => return false,
            America => (
                sunday(year, 3, 2) * DAY + 2 * HOUR - offset,
                sunday(year, 11, 1) * DAY + HOUR - offset,
            ),
            Europe => (
                sunday(year, 3, -1) * DAY + HOUR,
                sunday(year, 10, -1) * DAY + HOUR,
            ),
            // South of the equator it is summer when the year begins.
            Australia => (
                sunday(year, 10, 1) * DAY + 2 * HOUR - offset,
                sunday(year, 4, 1) * DAY + 2 * HOUR - offset,
            ),
            NewZealand => (
                sunday(year, 9, -1) * DAY + 2 * HOUR - offset,
                sunday(year, 4, 1) * DAY + 2 * HOUR - offset,
            ),
        };
        if from < to {
            (from..to).contains(&at)
        } else {
            at >= from || at < to
        }
    }

    /// Minutes east of UTC at this moment.
    pub fn offset_at(&self, at: i64) -> i32 {
        self.offset + if self.is_summer(at) { 60 } else { 0 }
    }

    /// Its name at this moment, as `timeZoneName` asks for it.
    pub fn name_at(&self, at: i64, how: Name) -> String {
        let summer = self.is_summer(at);
        let [standard, daylight, either] = self.short;
        let short = match how {
            Name::Short if summer => *daylight,
            Name::Short => *standard,
            Name::ShortGeneric => *either,
            Name::Long | Name::LongGeneric => {
                let generic = how == Name::LongGeneric;
                return self.long_name(summer, generic);
            }
            Name::ShortOffset | Name::LongOffset => "",
        };
        if short.is_empty() {
            return offset_name(self.offset_at(at), how == Name::LongOffset);
        }
        short.to_owned()
    }

    fn long_name(&self, summer: bool, generic: bool) -> String {
        if let Some((standard, daylight)) = self.long.split_once('|') {
            return if summer { daylight } else { standard }.to_owned();
        }
        if self.long.ends_with("Time") || self.long.starts_with("GMT") {
            return self.long.to_owned();
        }
        let season = match (generic, summer, self.name.starts_with("Europe/")) {
            (true, ..) => "",
            (_, true, true) => "Summer ",
            (_, true, false) => "Daylight ",
            (_, false, _) => "Standard ",
        };
        format!("{} {season}Time", self.long)
    }
}

/// How a zone is named.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Name {
    Short,
    Long,
    ShortOffset,
    LongOffset,
    ShortGeneric,
    LongGeneric,
}

fn offset_name(minutes: i32, long: bool) -> String {
    if minutes == 0 {
        return "GMT".to_owned();
    }
    let sign = if minutes < 0 { '-' } else { '+' };
    let (h, m) = (minutes.abs() / 60, minutes.abs() % 60);
    match (long, m) {
        (true, _) => format!("GMT{sign}{h:02}:{m:02}"),
        (false, 0) => format!("GMT{sign}{h}"),
        (false, _) => format!("GMT{sign}{h}:{m:02}"),
    }
}

/// `+05:30` as minutes.
pub(crate) fn read_offset(text: &str) -> Option<i32> {
    let (sign, rest) = match text.strip_prefix('+') {
        Some(r) => (1, r),
        None => (-1, text.strip_prefix('-')?),
    };
    let digits: String = rest.replacen(':', "", 1);
    if !digits.bytes().all(|b| b.is_ascii_digit()) || !matches!(digits.len(), 2 | 4) {
        return None;
    }
    let (h, m) = digits.split_at_checked(2)?;
    let (h, m): (i32, i32) = (
        h.parse().ok()?,
        if m.is_empty() { 0 } else { m.parse().ok()? },
    );
    (h < 24 && m < 60).then_some(sign * (h * 60 + m))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn at(y: i64, m: i64, d: i64, h: i64) -> i64 {
        days_from_civil(y, m, d) * DAY + h * HOUR
    }

    #[test]
    fn clocks_change_when_they_do() {
        let says = |zone: &str, t: i64| find(zone).unwrap().offset_at(t);
        // 2026: March 8 and November 1 in America, March 29 and October 25 in Europe.
        assert_eq!(says("America/Denver", at(2026, 3, 8, 9) - 1), -420);
        assert_eq!(says("America/Denver", at(2026, 3, 8, 9)), -360);
        assert_eq!(says("America/Denver", at(2026, 11, 1, 8) - 1), -360);
        assert_eq!(says("America/Denver", at(2026, 11, 1, 8)), -420);
        assert_eq!(says("America/Phoenix", at(2026, 7, 1, 0)), -420);
        assert_eq!(says("Europe/Berlin", at(2026, 3, 29, 1) - 1), 60);
        assert_eq!(says("Europe/Berlin", at(2026, 3, 29, 1)), 120);
        assert_eq!(says("Europe/London", at(2026, 10, 25, 1)), 0);
        assert_eq!(says("Australia/Sydney", at(2026, 1, 1, 0)), 660);
        assert_eq!(says("Australia/Sydney", at(2026, 7, 1, 0)), 600);
        assert_eq!(says("Pacific/Auckland", at(2026, 12, 1, 0)), 780);
        assert_eq!(says("us/pacific", at(2026, 12, 1, 0)), -480);
        assert!(find("Mars/Olympus").is_none());
    }

    #[test]
    fn zones_have_names() {
        let (winter, summer) = (at(2026, 1, 1, 0), at(2026, 7, 1, 0));
        let ny = find("America/New_York").unwrap();
        assert_eq!(ny.name_at(winter, Name::Short), "EST");
        assert_eq!(ny.name_at(summer, Name::Long), "Eastern Daylight Time");
        assert_eq!(ny.name_at(summer, Name::ShortGeneric), "ET");
        assert_eq!(ny.name_at(summer, Name::ShortOffset), "GMT-4");
        let paris = find("Europe/Paris").unwrap();
        assert_eq!(paris.name_at(summer, Name::Short), "GMT+2");
        assert_eq!(
            paris.name_at(summer, Name::Long),
            "Central European Summer Time"
        );
        assert_eq!(utc().name_at(summer, Name::Short), "UTC");
        assert_eq!(
            find("Asia/Kolkata")
                .unwrap()
                .name_at(summer, Name::LongOffset),
            "GMT+05:30"
        );
    }

    #[test]
    fn an_offset_is_a_zone_too() {
        assert_eq!(read_offset("+05:30"), Some(330));
        assert_eq!(read_offset("-0700"), Some(-420));
        assert_eq!(read_offset("+07"), Some(420));
        for bad in ["05:30", "+5", "+25:00", "+05:60", "+05:3x"] {
            assert_eq!(read_offset(bad), None, "{bad}");
        }
    }
}
