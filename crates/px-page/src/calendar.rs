//! The calendar that a field for a date hangs open: a month to pick a day or a week from,
//! or a year to pick a month from. A date can always be typed instead.
//!
//! It doesn't say which day is today. A page's process isn't told where the reader's clock
//! stands (ADR 066), and the day it would mark is the wrong one for some of every day.
//!
//! A field for a colour hangs a sheet of colours open in its place ([`palette`]).

use std::time::SystemTime;

use px_dom::NodeId;
use px_dom::form::{Control, Kind, TextKind};
use px_dom::when::{self, DAY, civil, days_from_civil, days_in, weekday};
use px_layout::geom::Au;
use px_paint::Rect;
use px_paint::control::{Face, Tile, Zoom};
use px_ui::input::Key;

const PAD: i32 = 8;
/// One day.
const CELL: (i32, i32) = (34, 30);
/// The month and the arrows beside it.
const HEAD: i32 = 32;
/// The names of the days.
const NAMES: i32 = 22;
/// What is under it all.
const FOOT: i32 = 32;
const ROWS: i32 = 6;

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
/// From Monday, as [`weekday`] counts.
const DAYS: [&str; 7] = ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"];

/// The first and the last day it shows a month of.
const FIRST: i64 = days_from_civil(1, 1, 1);
const LAST: i64 = days_from_civil(9999, 12, 31);

/// See the module documentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Calendar {
    pub node: NodeId,
    kind: TextKind,
    /// The day that Enter would take, in days since 1970. Its month shows.
    at: i64,
    /// The months of a year show, and not the days of a month.
    year: bool,
}

/// What pressing a part of it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Act {
    /// Take the day, or the month or the week it is in.
    Take(i64),
    /// Show the month of this day.
    Show(i64),
    /// Show the year around it.
    Year,
    Clear,
}

/// What came of a key or a press.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Came {
    /// The field holds this now.
    Value(String),
    /// Something else shows.
    Shows,
    Nothing,
}

/// Days since 1970, where the clock is that nobody has set.
fn today() -> i64 {
    let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let secs = since.map_or(0, |d| d.as_secs());
    i64::try_from(secs / 86_400).unwrap_or(0).clamp(FIRST, LAST)
}

/// `day`, so many months on or back: the same day of that month, or its last.
fn months_on(day: i64, by: i64) -> i64 {
    let (y, m, d) = civil(day);
    let month = y * 12 + m - 1 + by;
    let (y, m) = (month.div_euclid(12), month.rem_euclid(12) + 1);
    days_from_civil(y, m, d.min(days_in(y, m))).clamp(FIRST, LAST)
}

/// The day a number of a field of this kind is on.
fn day_of(kind: TextKind, n: i64) -> i64 {
    match kind {
        TextKind::Month => days_from_civil(1970 + n.div_euclid(12), n.rem_euclid(12) + 1, 1),
        _ => n.div_euclid(DAY),
    }
}

impl Calendar {
    /// The calendar of a field that has one, open at what it holds, or else at today or the
    /// nearest day to it that the page takes.
    pub fn open(c: &Control) -> Option<Calendar> {
        let Kind::Text(kind) = c.kind else {
            return None;
        };
        if !kind.has_panel() || !c.is_writable() {
            return None;
        }
        if kind == TextKind::Color {
            return Some(Calendar {
                node: c.node,
                kind,
                at: palette::index_of(&c.value),
                year: false,
            });
        }
        let day = |n: f64| day_of(kind, n as i64).clamp(FIRST, LAST);
        let held = when::read(kind, c.value.trim()).map(|n| day_of(kind, n));
        let at = held.unwrap_or_else(|| {
            let now = today();
            let now = c.max.map_or(now, |m| now.min(day(m)));
            c.min.map_or(now, |m| now.max(day(m)))
        });
        Some(Calendar {
            node: c.node,
            kind,
            at: at.clamp(FIRST, LAST),
            year: kind == TextKind::Month,
        })
    }

    /// The number that the field would hold with this day taken, if the page takes it.
    fn number(&self, c: &Control, day: i64) -> Option<i64> {
        let (y, m, _) = civil(day);
        let n = match self.kind {
            TextKind::Month => (y - 1970) * 12 + m - 1,
            TextKind::Week => (day - weekday(day)) * DAY,
            TextKind::DateTime => {
                // At the time that is there already, or at noon, or as near as it goes.
                let held = when::read(self.kind, c.value.trim());
                let mut n = day * DAY + held.map_or(DAY / 2, |n| n.rem_euclid(DAY));
                for bound in [
                    c.max.filter(|m| n as f64 > *m),
                    c.min.filter(|m| (n as f64) < *m),
                ] {
                    if let Some(b) = bound.map(|b| b as i64)
                        && b.div_euclid(DAY) == day
                    {
                        n = b;
                    }
                }
                n
            }
            _ => day * DAY,
        };
        c.takes(n).then_some(n)
    }

    /// It shows colours, and not days.
    pub fn is_palette(&self) -> bool {
        self.kind == TextKind::Color
    }

    /// Something else is typed than what is marked.
    pub fn unmark(&mut self) {
        self.at = palette::NONE;
    }

    fn take(&self, c: &Control, day: i64) -> Came {
        if self.is_palette() {
            let own = || c.value.clone();
            return Came::Value(palette::text_of(day).unwrap_or_else(own));
        }
        let text = self.number(c, day).and_then(|n| when::write(self.kind, n));
        text.map_or(Came::Nothing, Came::Value)
    }

    /// Whether it ends in a line with "Clear".
    fn clears(c: &Control) -> bool {
        !c.required && !c.value.is_empty() && c.kind != Kind::Text(TextKind::Color)
    }

    /// Where it is: under its field at `frame`, or over it when there is more room.
    pub fn rect(&self, c: &Control, frame: Rect, view: Rect, zoom: Zoom) -> Rect {
        let k = |n| zoom.px(n);
        let grid = HEAD + NAMES + CELL.1 * ROWS;
        let foot = if Self::clears(c) { FOOT } else { 0 };
        let (width, height) = (k(CELL.0 * 7 + PAD * 2), k(grid + foot + PAD * 2));
        let gap = k(3);
        let below = frame.y + frame.height + gap;
        let above = frame.y - gap - height;
        let least = k(4);
        let fits = below + height + least <= view.height;
        let y = if fits || above < least { below } else { above };
        Rect {
            x: frame.x.min(view.width - least - width).max(least),
            y: y.min(view.height - least - height).max(least),
            width,
            height,
        }
    }

    /// Everything in it, and what pressing it does. What is drawn first is under the rest.
    pub fn parts(&self, c: &Control, rect: Rect, zoom: Zoom) -> Vec<(Tile, Option<Act>)> {
        let k = |n| zoom.px(n);
        let at = |x: i32, y: i32, w: i32, h: i32| Rect {
            x: rect.x + k(PAD + x),
            y: rect.y + k(PAD + y),
            width: k(w),
            height: k(h),
        };
        let tile = |rect: Rect, text: String, face: Face| Tile { rect, text, face };
        if self.is_palette() {
            let whole = (CELL.0 * 7, NAMES + CELL.1 * ROWS);
            let title = at(0, 0, whole.0, HEAD);
            let mut out = vec![(tile(title, c.value.clone(), Face::Title), None)];
            out.extend(palette::all().map(|(i, rgb, (x, y, w, h))| {
                let rect = at(x, HEAD + y, w, h);
                let swatch = tile(rect, String::new(), Face::Swatch(rgb, i == self.at));
                (swatch, Some(Act::Take(i)))
            }));
            return out;
        }
        let (y, m, _) = civil(self.at);
        let whole = CELL.0 * 7;
        let by = if self.year { 12 } else { 1 };
        let mut out = vec![
            (
                tile(at(0, 0, CELL.0, HEAD), String::new(), Face::Back),
                Some(Act::Show(months_on(self.at, -by))),
            ),
            (
                tile(at(whole - CELL.0, 0, CELL.0, HEAD), String::new(), Face::On),
                Some(Act::Show(months_on(self.at, by))),
            ),
        ];
        let title = at(CELL.0, 0, whole - CELL.0 * 2, HEAD);
        let month = |m: i64| {
            usize::try_from(m - 1)
                .ok()
                .and_then(|m| MONTHS.get(m))
                .copied()
        };
        if self.year {
            out.push((tile(title, y.to_string(), Face::Title), None));
            self.year_parts(c, y, &at, &mut out);
        } else {
            let text = format!("{} {y}", month(m).unwrap_or_default());
            out.push((tile(title, text, Face::Title), Some(Act::Year)));
            self.month_parts(c, (y, m), &at, &mut out);
        }
        if Self::clears(c) {
            let foot = at(0, HEAD + NAMES + CELL.1 * ROWS, whole, FOOT);
            out.push((
                tile(foot, "Clear".to_string(), Face::Link),
                Some(Act::Clear),
            ));
        }
        out
    }

    fn year_parts(
        &self,
        c: &Control,
        year: i64,
        at: &impl Fn(i32, i32, i32, i32) -> Rect,
        out: &mut Vec<(Tile, Option<Act>)>,
    ) {
        let picks = self.kind == TextKind::Month;
        let held = when::read(self.kind, c.value.trim())
            .map(|n| civil(day_of(self.kind, n)))
            .map(|(y, m, _)| (y, m));
        let (_, now, of) = civil(self.at);
        let (w, h) = (CELL.0 * 7 / 3, (NAMES + CELL.1 * ROWS) / 4);
        for ((m, name), i) in (1_i64..).zip(MONTHS).zip(0_i32..) {
            let day = days_from_civil(year, m, of.min(days_in(year, m)));
            let taken = !picks || self.number(c, day).is_some();
            let face = match () {
                () if !taken => Face::Off,
                () if held == Some((year, m)) => Face::Held,
                () if m == now => Face::Marked,
                () => Face::Day,
            };
            let act = if picks {
                Act::Take(day)
            } else {
                Act::Show(day)
            };
            let tile = Tile {
                rect: at(i % 3 * w, HEAD + i / 3 * h, w, h),
                text: name.to_string(),
                face,
            };
            out.push((tile, taken.then_some(act)));
        }
    }

    fn month_parts(
        &self,
        c: &Control,
        (y, m): (i64, i64),
        at: &impl Fn(i32, i32, i32, i32) -> Rect,
        out: &mut Vec<(Tile, Option<Act>)>,
    ) {
        let weeks = self.kind == TextKind::Week;
        // Weeks as they are numbered begin on a Monday. Otherwise they begin the way they
        // do where the one language we have is from, on a Sunday.
        let late = i64::from(!weeks);
        for i in 0..7_i32 {
            let name = usize::try_from((i64::from(i) + 7 - late) % 7).unwrap_or(0);
            let tile = Tile {
                rect: at(i * CELL.0, HEAD, CELL.0, NAMES),
                text: DAYS.get(name).copied().unwrap_or_default().to_string(),
                face: Face::Name,
            };
            out.push((tile, None));
        }
        let first = days_from_civil(y, m, 1);
        let begin = first - (weekday(first) + late) % 7;
        let held = when::read(self.kind, c.value.trim()).map(|n| day_of(self.kind, n));
        for row in 0..ROWS {
            let top = HEAD + NAMES + row * CELL.1;
            let monday = begin + i64::from(row) * 7;
            if weeks {
                let face = match () {
                    () if held == Some(monday) => Face::Row,
                    () if (monday..monday + 7).contains(&self.at) => Face::Marked,
                    () => Face::Day,
                };
                let rect = at(0, top, CELL.0 * 7, CELL.1);
                let text = String::new();
                out.push((Tile { rect, text, face }, None));
            }
            for i in 0..7_i32 {
                let day = monday + i64::from(i);
                let taken = (FIRST..=LAST).contains(&day) && self.number(c, day).is_some();
                let (_, of, d) = civil(day);
                let face = match () {
                    () if !taken => Face::Off,
                    () if !weeks && held == Some(day) => Face::Held,
                    () if !weeks && self.at == day => Face::Marked,
                    () if of != m => Face::Beside,
                    () => Face::Day,
                };
                let tile = Tile {
                    rect: at(i * CELL.0, top, CELL.0, CELL.1),
                    text: d.to_string(),
                    face,
                };
                out.push((tile, taken.then_some(Act::Take(day))));
            }
        }
    }

    pub fn act(&mut self, c: &Control, act: Act) -> Came {
        match act {
            Act::Take(day) => self.take(c, day),
            Act::Show(day) => {
                // From a month picked in a year, back to the days of it.
                let same = civil(day).0 == civil(self.at).0;
                if self.year && self.kind != TextKind::Month && same {
                    self.year = false;
                }
                self.at = day;
                Came::Shows
            }
            Act::Year => {
                self.year = true;
                Came::Shows
            }
            Act::Clear => Came::Value(String::new()),
        }
    }

    /// So many months on, as the wheel goes.
    pub fn turn(&mut self, by: i64) {
        if self.is_palette() {
            return;
        }
        self.at = months_on(self.at, if self.year { by * 12 } else { by });
    }

    /// The pointer is on a day or a month: that is the one Enter takes too.
    pub fn point(&mut self, act: Act) -> bool {
        let to = match act {
            Act::Take(day) => day,
            Act::Show(day) if self.year && civil(day).0 == civil(self.at).0 => day,
            _ => return false,
        };
        if self.is_palette() {
            return std::mem::replace(&mut self.at, to) != to;
        }
        let (new, now) = (civil(to), civil(self.at));
        // A day beside the month would turn the page under the pointer.
        let stays = new.0 == now.0 && (self.year || new.1 == now.1);
        let moves = stays && to != self.at;
        if moves {
            self.at = to;
        }
        moves
    }

    /// A key went down: `None` when it is none of the calendar's.
    pub fn key(&mut self, c: &Control, key: Key, shift: bool) -> Option<Came> {
        if self.is_palette() {
            let by = match key {
                Key::Left => -1,
                Key::Right => 1,
                Key::Up => -palette::WIDE,
                Key::Down => palette::WIDE,
                Key::Enter | Key::Char(' ') => return Some(self.take(c, self.at)),
                _ => return None,
            };
            self.at = palette::step(self.at, by);
            return Some(Came::Shows);
        }
        let by = |cal: &Calendar, days: i64, months: i64| {
            if cal.year {
                months_on(cal.at, months)
            } else {
                (cal.at + days).clamp(FIRST, LAST)
            }
        };
        let (_, m, d) = civil(self.at);
        let page = if shift || self.year { 12 } else { 1 };
        let to = match key {
            Key::Left => by(self, -1, -1),
            Key::Right => by(self, 1, 1),
            Key::Up => by(self, -7, -3),
            Key::Down => by(self, 7, 3),
            Key::PageUp => months_on(self.at, -page),
            Key::PageDown => months_on(self.at, page),
            Key::Home => by(self, 1 - d, 1 - m),
            Key::End => {
                let (y, m, d) = civil(self.at);
                by(self, days_in(y, m) - d, 12 - m)
            }
            Key::Enter | Key::Char(' ') if self.year && self.kind != TextKind::Month => {
                self.year = false;
                return Some(Came::Shows);
            }
            Key::Enter | Key::Char(' ') => return Some(self.take(c, self.at)),
            _ => return None,
        };
        self.at = to;
        Some(Came::Shows)
    }
}

/// The colours to pick from: greys, and twelve hues from light to dark.
pub(crate) mod palette {
    use px_paint::control::rgb_of;

    pub const WIDE: i64 = 12;
    const HIGH: i64 = 8;
    /// None of them.
    pub const NONE: i64 = -1;
    /// How light the hues are, in percent, row by row.
    const LIGHT: [i64; 7] = [88, 76, 63, 50, 38, 27, 17];
    /// The size of one.
    const SIZE: (i32, i32) = (19, 25);

    fn rgb(i: i64) -> Option<[u8; 3]> {
        let (row, col) = (i.div_euclid(WIDE), i.rem_euclid(WIDE));
        let byte = |n: i64| u8::try_from(n.clamp(0, 255)).unwrap_or(0);
        if row == 0 {
            return Some([byte(255 * col / (WIDE - 1)); 3]);
        }
        let light = *LIGHT.get(usize::try_from(row - 1).ok()?)?;
        // The hue goes round in six parts of 60 degrees, two of ours each.
        let part = |shift: i64| {
            let at = (col + shift).rem_euclid(WIDE);
            let full = match at {
                0..=2 | 10..=11 => 255,
                3 | 9 => 128,
                _ => 0,
            };
            if light >= 50 {
                full + (255 - full) * (light - 50) / 50
            } else {
                full * light / 50
            }
        };
        Some([part(0), part(-4), part(-8)].map(byte))
    }

    pub fn text_of(i: i64) -> Option<String> {
        let [r, g, b] = rgb(i).filter(|_| (0..WIDE * HIGH).contains(&i))?;
        Some(format!("#{r:02x}{g:02x}{b:02x}"))
    }

    pub fn index_of(value: &str) -> i64 {
        let Some(held) = rgb_of(value) else {
            return NONE;
        };
        let is = |i: &i64| rgb(*i) == Some(held);
        (0..WIDE * HIGH).find(is).unwrap_or(NONE)
    }

    /// From one to another; the first when there was none.
    pub fn step(at: i64, by: i64) -> i64 {
        let to = at + by;
        match at {
            NONE => 0,
            _ if (0..WIDE * HIGH).contains(&to) => to,
            _ => at,
        }
    }

    /// Each with its number and where it is.
    pub fn all() -> impl Iterator<Item = (i64, [u8; 3], (i32, i32, i32, i32))> {
        (0..WIDE * HIGH).filter_map(|i| {
            let row = i32::try_from(i.div_euclid(WIDE)).ok()?;
            let col = i32::try_from(i.rem_euclid(WIDE)).ok()?;
            let at = (5 + col * SIZE.0, row * SIZE.1, SIZE.0, SIZE.1);
            Some((i, rgb(i)?, at))
        })
    }

    #[cfg(test)]
    mod tests {
        use super::{NONE, WIDE, all, index_of, step, text_of};

        #[test]
        fn every_colour_is_one_of_its_own() {
            let mut seen: Vec<String> = all().map(|(i, ..)| text_of(i).unwrap()).collect();
            assert_eq!(seen.len(), 96);
            for pure in [
                "#000000", "#ffffff", "#ff0000", "#00ff00", "#0000ff", "#ffff00",
            ] {
                assert_eq!(text_of(index_of(pure)).as_deref(), Some(pure));
            }
            seen.sort();
            seen.dedup();
            assert_eq!(seen.len(), 96);
            assert_eq!(index_of("#123456"), NONE);
            assert_eq!(index_of("red"), NONE);
            assert_eq!((step(NONE, 1), step(3, -WIDE), step(3, WIDE)), (0, 3, 15));
            assert_eq!(text_of(96), None);
        }
    }
}

/// The part of the open calendar at a point.
pub(crate) fn part_at(parts: &[(Tile, Option<Act>)], (x, y): (Au, Au)) -> Option<Act> {
    parts.iter().rev().find_map(|(t, act)| {
        let r = t.rect;
        let inside = x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height;
        act.filter(|_| inside)
    })
}
