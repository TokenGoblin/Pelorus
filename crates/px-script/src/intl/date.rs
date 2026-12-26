//! How a moment is written: `Intl.DateTimeFormat` (ECMA-402, "DateTimeFormat Objects") in
//! English, on the calendar everybody means.

use super::locale::English;
use super::number::{Length, Part};
use super::zones::{Name, Zone};

pub(crate) use px_dom::when::{civil, days_from_civil};

/// A number with as many digits as it has, or with two.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Width {
    Numeric,
    Two,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Month {
    Number(Width),
    Word(Length),
}

/// What the hours of a day are counted from and to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Cycle {
    H11,
    H12,
    H23,
    H24,
}

/// `dateStyle` and `timeStyle`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Style {
    Full,
    Long,
    Medium,
    Short,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Where {
    Zone(&'static Zone),
    /// Minutes east of UTC.
    Offset(i32),
}

impl Where {
    fn minutes(self, at: i64) -> i32 {
        match self {
            Where::Zone(z) => z.offset_at(at),
            Where::Offset(m) => m,
        }
    }

    pub fn id(self) -> String {
        match self {
            Where::Zone(z) => z.name.to_owned(),
            Where::Offset(m) => {
                let sign = if m < 0 { '-' } else { '+' };
                format!("{sign}{:02}:{:02}", m.abs() / 60, m.abs() % 60)
            }
        }
    }

    fn name(self, at: i64, how: Name, english: English) -> String {
        // The short names of zones in America are only used there.
        let there = matches!(english, English::Us | English::Canada);
        let summer = |z: &Zone| z.name == "Europe/London" && z.offset_at(at) == 60;
        match self {
            Where::Zone(z) if how == Name::Short && english == English::Britain && summer(z) => {
                "BST".to_owned()
            }
            Where::Zone(z) if how == Name::Short && !there && z.name != "UTC" => {
                z.name_at(at, Name::ShortOffset)
            }
            Where::Zone(z) => z.name_at(at, how),
            Where::Offset(0) => "GMT".to_owned(),
            Where::Offset(_) => format!("GMT{}", self.id()),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct DateFormat {
    pub english: English,
    pub at: Where,
    pub weekday: Option<Length>,
    pub era: Option<Length>,
    pub year: Option<Width>,
    pub month: Option<Month>,
    pub day: Option<Width>,
    pub day_period: Option<Length>,
    pub hour: Option<Width>,
    pub minute: Option<Width>,
    pub second: Option<Width>,
    /// How many digits of a second's parts.
    pub fraction: u8,
    pub zone_name: Option<Name>,
    pub cycle: Cycle,
    pub styles: (Option<Style>, Option<Style>),
}

/// A moment by the clock and calendar of a place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Moment {
    year: i64,
    month: i64,
    day: i64,
    weekday: i64,
    hour: i64,
    minute: i64,
    second: i64,
    milli: i64,
}

impl Moment {
    /// `ms` is Unix milliseconds.
    fn new(ms: i64, at: Where) -> Moment {
        let seconds = ms.div_euclid(1000);
        let own = seconds + i64::from(at.minutes(seconds)) * 60;
        let (days, time) = (own.div_euclid(86_400), own.rem_euclid(86_400));
        let (year, month, day) = civil(days);
        Moment {
            year,
            month,
            day,
            weekday: (days + 4).rem_euclid(7),
            hour: time / 3600,
            minute: time / 60 % 60,
            second: time % 60,
            milli: ms.rem_euclid(1000),
        }
    }
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

fn word(all: &[&'static str], at: i64, long: Length) -> String {
    let at = usize::try_from(at).ok();
    let name = at.and_then(|i| all.get(i)).copied().unwrap_or_default();
    let most = match long {
        Length::Long => usize::MAX,
        Length::Short => 3,
        Length::Narrow => 1,
    };
    name.chars().take(most).collect()
}

pub(crate) fn month_name(month: i64, long: Length, english: English) -> String {
    if month == 9 && long == Length::Short && english != English::Us && english != English::Canada {
        return "Sept".to_owned();
    }
    if matches!(month, 6 | 7) && long == Length::Short && english == English::Australia {
        return word(&MONTHS, month - 1, Length::Long);
    }
    word(&MONTHS, month - 1, long)
}

pub(crate) fn weekday_name(weekday: i64, long: Length) -> String {
    word(&DAYS, weekday, long)
}

fn number(n: i64, width: Width) -> String {
    match width {
        Width::Numeric => n.to_string(),
        Width::Two => format!("{:02}", n.rem_euclid(100)),
    }
}

impl DateFormat {
    pub fn plain(english: English, at: Where) -> DateFormat {
        let cycle = if english == English::Britain {
            Cycle::H23
        } else {
            Cycle::H12
        };
        DateFormat {
            english,
            at,
            weekday: None,
            era: None,
            year: None,
            month: None,
            day: None,
            day_period: None,
            hour: None,
            minute: None,
            second: None,
            fraction: 0,
            zone_name: None,
            cycle,
            styles: (None, None),
        }
    }

    /// Whether nothing of a date is asked for, or nothing of a time.
    pub fn lacks(&self) -> (bool, bool) {
        let date = self.weekday.is_none()
            && self.year.is_none()
            && self.month.is_none()
            && self.day.is_none();
        let time = self.day_period.is_none()
            && self.hour.is_none()
            && self.minute.is_none()
            && self.second.is_none()
            && self.fraction == 0;
        (date, time)
    }

    pub fn ask_date(&mut self) {
        self.year = Some(Width::Numeric);
        self.month = Some(Month::Number(Width::Numeric));
        self.day = Some(Width::Numeric);
    }

    pub fn ask_time(&mut self) {
        self.hour = Some(Width::Numeric);
        self.minute = Some(Width::Numeric);
        self.second = Some(Width::Numeric);
    }

    /// What `dateStyle` and `timeStyle` stand for.
    pub fn take_styles(&mut self) {
        if let Some(d) = self.styles.0 {
            let long = matches!(d, Style::Full | Style::Long);
            self.weekday = (d == Style::Full).then_some(Length::Long);
            self.day = Some(Width::Numeric);
            self.year = Some(Width::Numeric);
            self.month = Some(match d {
                Style::Short => Month::Number(Width::Numeric),
                _ if long => Month::Word(Length::Long),
                _ => Month::Word(Length::Short),
            });
            if d == Style::Short {
                match self.english {
                    English::Us => self.year = Some(Width::Two),
                    English::Australia => {
                        self.year = Some(Width::Two);
                        self.day = Some(Width::Numeric);
                    }
                    English::Britain | English::Canada => {}
                }
            }
        }
        if let Some(t) = self.styles.1 {
            self.hour = Some(Width::Numeric);
            self.minute = Some(Width::Two);
            self.second = (t != Style::Short).then_some(Width::Two);
            self.zone_name = match t {
                Style::Full => Some(Name::Long),
                Style::Long => Some(Name::Short),
                _ => None,
            };
        }
    }

    pub fn format(&self, ms: i64) -> String {
        self.parts(ms).into_iter().map(|p| p.1).collect()
    }

    pub fn parts(&self, ms: i64) -> Vec<Part> {
        let m = Moment::new(ms, self.at);
        let mut out = self.date(&m);
        let time = self.time(&m, ms);
        if !out.is_empty() && !time.is_empty() {
            let long = match self.styles.0 {
                Some(s) => matches!(s, Style::Full | Style::Long),
                None => self.month == Some(Month::Word(Length::Long)),
            };
            let gap = match out.as_slice() {
                _ if long => " at ",
                // `Fri 5 PM`
                [(kind, _)] if *kind == "weekday" => " ",
                _ => ", ",
            };
            out.push(("literal", gap.to_owned()));
        }
        out.extend(time);
        out
    }

    fn date(&self, m: &Moment) -> Vec<Part> {
        let weekday = self
            .weekday
            .map(|l| ("weekday", weekday_name(m.weekday, l)));
        // Before the year 1 they are counted down.
        let shown = if self.era.is_some() && m.year <= 0 {
            1 - m.year
        } else {
            m.year
        };
        let year = self.year.map(|w| ("year", number(shown, w)));
        let day = self.day.map(|w| ("day", number(m.day, w)));
        let mut out: Vec<Part> = Vec::new();
        let mut put = |part: Option<Part>, gap: &str| {
            if let Some(p) = part {
                if !out.is_empty() {
                    out.push(("literal", gap.to_owned()));
                }
                out.push(p);
            }
        };
        let us = matches!(self.english, English::Us | English::Canada);
        // Whether the day of the week is kept off by a comma.
        let words = matches!(self.month, Some(Month::Word(_)));
        let comma = match self.english {
            English::Us | English::Canada => true,
            English::Britain => year.is_some(),
            English::Australia if self.styles.0.is_some() || !words => true,
            English::Australia => {
                let short = |l| l == Some(Length::Short);
                short(self.weekday) && self.month == Some(Month::Word(Length::Short))
            }
        };
        let off = if comma { ", " } else { " " };
        match self.month {
            Some(Month::Word(long)) => {
                let month = Some(("month", month_name(m.month, long, self.english)));
                if us {
                    let has_day = day.is_some();
                    put(weekday, "");
                    put(month, ", ");
                    put(day, " ");
                    put(year, if has_day { ", " } else { " " });
                } else {
                    put(weekday, "");
                    put(day, off);
                    put(month, " ");
                    put(year, " ");
                }
            }
            Some(Month::Number(w)) => {
                let whole = self.year == Some(Width::Numeric);
                let wide = match self.english {
                    English::Us => false,
                    English::Canada | English::Britain => true,
                    English::Australia => whole && self.styles.0.is_none(),
                };
                let two = |w: Width| if wide { Width::Two } else { w };
                let month = Some(("month", number(m.month, two(w))));
                let day = self.day.map(|w| ("day", number(m.day, two(w))));
                put(weekday, "");
                if self.english == English::Canada {
                    let first = if year.is_some() { "-" } else { ", " };
                    put(year, ", ");
                    put(month, first);
                    put(day, "-");
                } else if us {
                    put(month, ", ");
                    put(day, "/");
                    put(year, "/");
                } else {
                    let first = if day.is_some() { "/" } else { off };
                    put(day, off);
                    put(month, first);
                    put(year, "/");
                }
            }
            None if year.is_some() || weekday.is_none() => {
                put(weekday, "");
                put(day, " ");
                put(year, " ");
            }
            None => {
                put(day, "");
                put(weekday, " ");
            }
        }
        if let Some(era) = self.era {
            let ce = m.year > 0;
            let name = match (era, ce) {
                (Length::Long, true) => "Anno Domini",
                (Length::Long, false) => "Before Christ",
                (Length::Short, true) => "AD",
                (Length::Short, false) => "BC",
                (Length::Narrow, true) => "A",
                (Length::Narrow, false) => "B",
            };
            put(Some(("era", name.to_owned())), " ");
        }
        out
    }

    fn time(&self, m: &Moment, ms: i64) -> Vec<Part> {
        let mut out: Vec<Part> = Vec::new();
        let half = matches!(self.cycle, Cycle::H11 | Cycle::H12);
        let clock = |out: &mut Vec<Part>, p: Part| {
            if !out.is_empty() {
                out.push(("literal", ":".to_owned()));
            }
            out.push(p);
        };
        if let Some(w) = self.hour {
            let hour = match self.cycle {
                Cycle::H11 => m.hour % 12,
                Cycle::H12 => (m.hour + 11) % 12 + 1,
                Cycle::H23 => m.hour,
                Cycle::H24 => (m.hour + 23) % 24 + 1,
            };
            let asked = self.styles.1.is_none() && self.weekday.is_some() && self.day.is_some();
            let w = if half || asked { w } else { Width::Two };
            clock(&mut out, ("hour", number(hour, w)));
        }
        if let Some(w) = self.minute {
            let alone = self.hour.is_none() && self.second.is_none();
            let w = if alone { w } else { Width::Two };
            clock(&mut out, ("minute", number(m.minute, w)));
        }
        if let Some(w) = self.second {
            let w = if self.minute.is_none() { w } else { Width::Two };
            clock(&mut out, ("second", number(m.second, w)));
        }
        if self.fraction > 0 {
            let all = format!("{:03}", m.milli);
            let digits = all.chars().take(usize::from(self.fraction)).collect();
            if !out.is_empty() {
                out.push(("literal", ".".to_owned()));
            }
            out.push(("fractionalSecond", digits));
        }
        let period = if let Some(long) = self.day_period {
            Some(day_period(m, long))
        } else if half && self.hour.is_some() {
            let (am, pm) = match self.english {
                English::Us => ("AM", "PM"),
                English::Canada => ("a.m.", "p.m."),
                English::Britain | English::Australia => ("am", "pm"),
            };
            Some(if m.hour < 12 { am } else { pm }.to_owned())
        } else {
            None
        };
        for (kind, text) in [
            ("dayPeriod", period),
            (
                "timeZoneName",
                self.zone_name
                    .map(|how| self.at.name(ms.div_euclid(1000), how, self.english)),
            ),
        ] {
            let Some(text) = text else { continue };
            if !out.is_empty() {
                out.push(("literal", " ".to_owned()));
            }
            out.push((kind, text));
        }
        out
    }

    /// From one moment to another: what both share is said once.
    pub fn range(&self, from: i64, to: i64) -> Vec<(Part, &'static str)> {
        let (m, n) = (Moment::new(from, self.at), Moment::new(to, self.at));
        let same_day = (m.year, m.month, m.day) == (n.year, n.month, n.day);
        // What makes them two, though nobody asked for it: `9:15 AM` of two days.
        if !same_day && self.lacks().0 {
            let mut more = self.clone();
            more.ask_date();
            return more.range(from, to);
        }
        if m.year != n.year && self.year.is_none() && self.day.is_some() {
            let mut more = self.clone();
            more.year = Some(Width::Numeric);
            return more.range(from, to);
        }
        let (a, b) = (self.parts(from), self.parts(to));
        if a == b {
            return a.into_iter().map(|p| (p, "shared")).collect();
        }
        let tight = match self.english {
            English::Us | English::Australia => false,
            English::Canada => true,
            English::Britain => same_day,
        };
        let dash = if tight { "–" } else { "\u{2009}–\u{2009}" };
        let dash = || (("literal", dash.to_owned()), "shared");
        let tag = |all: Vec<Part>, by| all.into_iter().map(move |p| (p, by));
        let mut out: Vec<(Part, &'static str)> = Vec::new();
        if same_day {
            // `Dec 23, 5:00 – 6:00 PM`
            let (mut first, last) = (self.time(&m, from), self.time(&n, to));
            let date = self.date(&m);
            let before = a.len().saturating_sub(first.len());
            if !date.is_empty() {
                out.extend(tag(a.into_iter().take(before).collect(), "shared"));
            }
            let half = (m.hour < 12) == (n.hour < 12);
            first.retain(|p| p.0 != "timeZoneName" && !(half && p.0 == "dayPeriod"));
            while first.last().is_some_and(|p| p.0 == "literal") {
                first.pop();
            }
            out.extend(tag(first, "startRange"));
            out.push(dash());
            out.extend(tag(last, "endRange"));
            return out;
        }
        let words = matches!(self.month, Some(Month::Word(_)));
        let us = matches!(self.english, English::Us | English::Canada);
        let bare = self.lacks().1 && self.weekday.is_none() && self.era.is_none();
        if words && bare && m.year == n.year {
            let without = |year: bool, month: bool| DateFormat {
                year: self.year.filter(|_| year),
                month: self.month.filter(|_| month),
                ..self.clone()
            };
            let day_only = m.month == n.month && self.day.is_some();
            if !us {
                // `5 – 6 Feb 2024`
                out.extend(tag(without(false, !day_only).date(&m), "startRange"));
                out.push(dash());
                out.extend(tag(self.date(&n), "endRange"));
                return out;
            }
            out.extend(tag(without(false, true).date(&m), "startRange"));
            out.push(dash());
            if day_only {
                out.extend(tag(without(false, false).date(&n), "endRange"));
                if self.year.is_some() {
                    out.push((("literal", ", ".to_owned()), "shared"));
                    out.push((("year", number(n.year, Width::Numeric)), "shared"));
                }
            } else {
                out.extend(tag(without(true, true).date(&n), "endRange"));
            }
            return out;
        }
        out.extend(tag(a, "startRange"));
        out.push(dash());
        out.extend(tag(b, "endRange"));
        out
    }
}

fn day_period(m: &Moment, long: Length) -> String {
    if m.hour == 12 && m.minute == 0 && m.second == 0 {
        return if long == Length::Narrow { "n" } else { "noon" }.to_owned();
    }
    match m.hour {
        6..=11 => "in the morning",
        12..=17 => "in the afternoon",
        18..=20 => "in the evening",
        _ => "at night",
    }
    .to_owned()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::intl::zones;

    /// 2026-12-23 23:07:09.045 UTC, a Wednesday.
    const THEN: i64 = 1_798_067_229_045;

    fn with(english: English, set: impl FnOnce(&mut DateFormat)) -> DateFormat {
        let mut f = DateFormat::plain(english, Where::Zone(zones::utc()));
        set(&mut f);
        f
    }

    fn styles(english: English, date: Option<Style>, time: Option<Style>) -> String {
        let f = with(english, |f| {
            f.styles = (date, time);
            f.take_styles();
        });
        f.format(THEN)
    }

    #[test]
    fn days_are_counted_both_ways() {
        for days in [-719_528, -1, 0, 59, 60, 11_016, 20_000, 2_932_896] {
            let (y, m, d) = civil(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
        assert_eq!(civil(11_016), (2000, 2, 29));
    }

    #[test]
    fn dates_by_their_style() {
        use English::*;
        use Style::*;
        for (english, date, time, says) in [
            (Us, Some(Full), None, "Wednesday, December 23, 2026"),
            (Us, Some(Long), None, "December 23, 2026"),
            (Us, Some(Medium), None, "Dec 23, 2026"),
            (Us, Some(Short), None, "12/23/26"),
            (Us, None, Some(Short), "11:07 PM"),
            (Us, None, Some(Medium), "11:07:09 PM"),
            (Us, None, Some(Long), "11:07:09 PM UTC"),
            (Us, Some(Medium), Some(Short), "Dec 23, 2026, 11:07 PM"),
            (Us, Some(Long), Some(Short), "December 23, 2026 at 11:07 PM"),
            (Britain, Some(Full), None, "Wednesday, 23 December 2026"),
            (Britain, Some(Short), Some(Short), "23/12/2026, 23:07"),
            (
                Australia,
                Some(Medium),
                Some(Short),
                "23 Dec 2026, 11:07 pm",
            ),
            (
                Canada,
                Some(Medium),
                Some(Short),
                "Dec 23, 2026, 11:07 p.m.",
            ),
            (Canada, Some(Short), None, "2026-12-23"),
        ] {
            assert_eq!(styles(english, date, time), says);
        }
    }

    #[test]
    fn dates_by_their_parts() {
        let date = with(English::Us, DateFormat::ask_date);
        assert_eq!(date.format(THEN), "12/23/2026");
        let short = |f: &mut DateFormat| {
            f.weekday = Some(Length::Short);
            f.month = Some(Month::Word(Length::Short));
            f.day = Some(Width::Numeric);
        };
        assert_eq!(with(English::Us, short).format(THEN), "Wed, Dec 23");
        assert_eq!(with(English::Britain, short).format(THEN), "Wed 23 Dec");
        let f = with(English::Us, |f| {
            f.month = Some(Month::Word(Length::Long));
            f.year = Some(Width::Numeric);
        });
        assert_eq!(f.format(THEN), "December 2026");
        let f = with(English::Us, |f| {
            f.hour = Some(Width::Numeric);
            f.at = Where::Zone(zones::find("America/Denver").unwrap());
            f.zone_name = Some(Name::Short);
        });
        assert_eq!(f.format(THEN), "4 PM MST");
        let f = with(English::Us, |f| {
            f.ask_time();
            f.cycle = Cycle::H23;
            f.fraction = 3;
        });
        assert_eq!(f.format(THEN), "23:07:09.045");
        let f = with(English::Us, |f| f.weekday = Some(Length::Long));
        assert_eq!(f.format(THEN), "Wednesday");
    }

    #[test]
    fn from_one_day_to_another() {
        let f = with(English::Us, |f| {
            f.month = Some(Month::Word(Length::Short));
            f.day = Some(Width::Numeric);
        });
        let day = 86_400_000;
        let text = |all: Vec<(Part, &str)>| {
            let all = all.into_iter().map(|p| p.0.1).collect::<String>();
            all.replace('\u{2009}', " ")
        };
        assert_eq!(text(f.range(THEN, THEN + 2 * day)), "Dec 23 – 25");
        assert_eq!(text(f.range(THEN - 30 * day, THEN)), "Nov 23 – Dec 23");
        assert_eq!(text(f.range(THEN, THEN)), "Dec 23");
        let f = with(English::Us, |f| {
            f.ask_date();
            f.month = Some(Month::Word(Length::Short));
        });
        assert_eq!(text(f.range(THEN, THEN + 2 * day)), "Dec 23 – 25, 2026");
        assert_eq!(
            text(f.range(THEN, THEN + 20 * day)),
            "Dec 23, 2026 – Jan 12, 2027"
        );
        let f = with(English::Us, |f| {
            f.hour = Some(Width::Numeric);
        });
        assert_eq!(text(f.range(THEN - day / 24, THEN)), "10 – 11 PM");
        let two = text(f.range(THEN, THEN + day));
        assert_eq!(two, "12/23/2026, 11 PM – 12/24/2026, 11 PM");
        let f = with(English::Britain, |f| {
            f.month = Some(Month::Word(Length::Short));
            f.day = Some(Width::Numeric);
        });
        assert_eq!(text(f.range(THEN, THEN + 2 * day)), "23 – 25 Dec");
        assert_eq!(text(f.range(THEN - 30 * day, THEN)), "23 Nov – 23 Dec");
    }
}
