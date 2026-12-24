//! The `Intl` object of a page, and the methods of numbers, dates and strings that go by
//! it. What it comes to is in `crate::intl`; here are the options and the objects.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use boa_engine::object::builtins::JsArray;
use boa_engine::object::{FunctionObjectBuilder, JsObject, ObjectInitializer};
use boa_engine::property::{Attribute, PropertyDescriptor};
use boa_engine::{
    Context, JsNativeError, JsResult, JsString, JsSymbol, JsValue, NativeFunction, js_string,
};

use super::{Page, boa};
use crate::intl::date::{self, Cycle, DateFormat, Month, Style as DateStyle, Where, Width};
use crate::intl::locale::{English, Tag};
use crate::intl::number::{
    Digits, Group, Length, Notation, Number, NumberFormat, Part, Precision, Show, Sign, Style,
};
use crate::intl::phrases::{self, Collator, Join, Sensitivity, Span};
use crate::intl::{decimal::Round, words, zones};

/// What one of the objects does.
#[derive(Debug)]
enum Made {
    Number(NumberFormat),
    Date(DateFormat),
    Plural {
        by: NumberFormat,
        ordinal: bool,
    },
    Relative {
        by: NumberFormat,
        long: Length,
        auto: bool,
    },
    List {
        join: Join,
        long: Length,
        english: English,
    },
    Collate {
        by: Collator,
        search: bool,
    },
    Names {
        kind: String,
        long: String,
        none: bool,
    },
    /// What takes a text apart.
    Segments(super::Parts),
    Locale(Tag),
}

/// What the page has made of these. Two that do the same are one here, so that a page that
/// makes one for every price does not fill the memory.
#[derive(Default)]
pub(crate) struct Intl {
    all: Vec<(Rc<Made>, String)>,
    by_text: HashMap<String, u32>,
}

/// The data of an object: its number in the list, which goes with its locale's name.
type Mark = (u32, u32);

impl Intl {
    fn add(&mut self, made: Made, locale: &str) -> u32 {
        let text = format!("{locale} {made:?}");
        if let Some(at) = self.by_text.get(&text) {
            return *at;
        }
        let at = u32::try_from(self.all.len()).unwrap_or(u32::MAX);
        self.all.push((Rc::new(made), locale.to_owned()));
        self.by_text.insert(text, at);
        at
    }
}

fn wrong<T>(says: &str) -> JsResult<T> {
    Err(JsNativeError::typ().with_message(says.to_owned()).into())
}

fn outside<T>(says: String) -> JsResult<T> {
    Err(JsNativeError::range().with_message(says).into())
}

fn text(s: &str) -> JsValue {
    JsString::from(s).into()
}

fn arg(args: &[JsValue], at: usize) -> JsValue {
    args.get(at).cloned().unwrap_or_default()
}

fn made(ctx: &Context, this: &JsValue) -> JsResult<(Rc<Made>, String)> {
    let object = this.as_object();
    let mark = object.and_then(|o| o.downcast_ref::<Mark>().map(|m| m.0));
    let found = mark.and_then(|at| {
        let page = boa::host_of::<Page>(ctx).ok()?;
        let page = page.borrow();
        page.intl.all.get(usize::try_from(at).ok()?).cloned()
    });
    match found {
        Some(f) => Ok(f),
        None => wrong("this is none of those"),
    }
}

// ---- options ------------------------------------------------------------------

/// The options a page gave. None are taken for an empty object.
struct Options(Option<JsObject>);

impl Options {
    fn new(ctx: &mut Context, v: &JsValue) -> JsResult<Options> {
        if v.is_undefined() {
            return Ok(Options(None));
        }
        Ok(Options(Some(v.to_object(ctx)?)))
    }

    /// As newer objects have them: anything but an object is wrong.
    fn strict(v: &JsValue) -> JsResult<Options> {
        if v.is_undefined() {
            return Ok(Options(None));
        }
        match v.as_object() {
            Some(o) => Ok(Options(Some(o))),
            None => wrong("the options are no object"),
        }
    }

    fn get(&self, ctx: &mut Context, name: &str) -> JsResult<Option<JsValue>> {
        let Some(o) = &self.0 else { return Ok(None) };
        let v = o.get(JsString::from(name), ctx)?;
        Ok((!v.is_undefined()).then_some(v))
    }

    fn string(&self, ctx: &mut Context, name: &str) -> JsResult<Option<String>> {
        let v = self.get(ctx, name)?;
        v.map(|v| Ok(v.to_string(ctx)?.to_std_string_lossy()))
            .transpose()
    }

    /// One of some words.
    fn word<T: Copy>(
        &self,
        ctx: &mut Context,
        name: &str,
        known: &[(&str, T)],
    ) -> JsResult<Option<T>> {
        let Some(said) = self.string(ctx, name)? else {
            return Ok(None);
        };
        match known.iter().find(|k| k.0 == said) {
            Some(k) => Ok(Some(k.1)),
            None => outside(format!("'{said}' is no value of the option '{name}'")),
        }
    }

    fn flag(&self, ctx: &mut Context, name: &str) -> JsResult<Option<bool>> {
        Ok(self.get(ctx, name)?.map(|v| v.to_boolean()))
    }

    fn whole(&self, ctx: &mut Context, name: &str, from: u32, to: u32) -> JsResult<Option<u32>> {
        let Some(v) = self.get(ctx, name)? else {
            return Ok(None);
        };
        let n = v.to_number(ctx)?;
        if !(f64::from(from)..=f64::from(to)).contains(&n) {
            return outside(format!("the option '{name}' is from {from} to {to}"));
        }
        Ok(Some(n as u32))
    }
}

const LONGS: &[(&str, Length)] = &[
    ("long", Length::Long),
    ("short", Length::Short),
    ("narrow", Length::Narrow),
];

fn long_name(long: Length) -> &'static str {
    match long {
        Length::Long => "long",
        Length::Short => "short",
        Length::Narrow => "narrow",
    }
}

// ---- locales ------------------------------------------------------------------

/// ECMA-402, "CanonicalizeLocaleList".
fn tags(ctx: &mut Context, v: &JsValue) -> JsResult<Vec<Tag>> {
    if v.is_undefined() {
        return Ok(Vec::new());
    }
    let one = |ctx: &mut Context, v: &JsValue| -> JsResult<Tag> {
        if let Ok((m, _)) = made(ctx, v)
            && let Made::Locale(t) = &*m
        {
            return Ok(t.clone());
        }
        if !v.is_string() && !v.is_object() {
            return wrong("a language is named by a string");
        }
        let said = v.to_string(ctx)?.to_std_string_lossy();
        match Tag::read(&said) {
            Some(t) => Ok(t),
            None => outside(format!("'{said}' is not the name of a language")),
        }
    };
    if v.is_string() || made(ctx, v).is_ok() {
        return Ok(vec![one(ctx, v)?]);
    }
    let list = v.to_object(ctx)?;
    let len = list.get(js_string!("length"), ctx)?.to_length(ctx)?;
    let mut out: Vec<Tag> = Vec::new();
    for i in 0..len.min(1_000) {
        if !list.has_property(i, ctx)? {
            continue;
        }
        let item = list.get(i, ctx)?;
        let tag = one(ctx, &item)?;
        if !out.contains(&tag) {
            out.push(tag);
        }
    }
    Ok(out)
}

/// The first of them that is English, or the one the browser goes by. What it is called,
/// and the words after `-u-` that count.
fn choose(ctx: &mut Context, wanted: &[Tag]) -> JsResult<(English, Tag)> {
    for t in wanted {
        if let Some(e) = t.english() {
            return Ok((e, t.clone()));
        }
    }
    let page = boa::host_of::<Page>(ctx)?;
    let own = page.borrow_mut().outside.names().1;
    let own = Tag::read(&own).filter(|t| t.english().is_some());
    let own = own.or_else(|| Tag::read("en-US")).unwrap_or_default();
    Ok((own.english().unwrap_or(English::Us), own))
}

// ---- numbers ------------------------------------------------------------------

/// A number, or what is one to be written: a string keeps all its digits.
fn numeric(ctx: &mut Context, v: &JsValue) -> JsResult<Number> {
    let v = v.to_primitive(ctx, boa_engine::value::PreferredType::Number)?;
    if let Some(n) = v.as_number() {
        return Ok(Number::of(n));
    }
    if v.is_bigint() || v.is_string() {
        let said = v.to_string(ctx)?.to_std_string_lossy();
        return Ok(Number::read(&said));
    }
    Ok(Number::of(v.to_number(ctx)?))
}

const ROUNDS: &[(&str, Round)] = &[
    ("ceil", Round::Ceil),
    ("floor", Round::Floor),
    ("expand", Round::Expand),
    ("trunc", Round::Trunc),
    ("halfCeil", Round::HalfCeil),
    ("halfFloor", Round::HalfFloor),
    ("halfExpand", Round::HalfExpand),
    ("halfTrunc", Round::HalfTrunc),
    ("halfEven", Round::HalfEven),
];

/// ECMA-402, "SetNumberFormatDigitOptions".
fn digits(
    ctx: &mut Context,
    o: &Options,
    (least, most): (u32, u32),
    compact: bool,
) -> JsResult<Digits> {
    let whole = o.whole(ctx, "minimumIntegerDigits", 1, 21)?.unwrap_or(1);
    let from = o.whole(ctx, "minimumFractionDigits", 0, 100)?;
    let to = o.whole(ctx, "maximumFractionDigits", 0, 100)?;
    let first = o.whole(ctx, "minimumSignificantDigits", 1, 21)?;
    let last = o.whole(ctx, "maximumSignificantDigits", first.unwrap_or(1), 21)?;
    let round = o.word(ctx, "roundingMode", ROUNDS)?;
    let priority = o.word(
        ctx,
        "roundingPriority",
        &[
            ("auto", None),
            ("morePrecision", Some(Precision::More)),
            ("lessPrecision", Some(Precision::Less)),
        ],
    )?;
    let strip = o.word(
        ctx,
        "trailingZeroDisplay",
        &[("auto", false), ("stripIfInteger", true)],
    )?;
    let fraction = match (from, to) {
        (None, None) => (least, most),
        (Some(a), None) => (a, most.max(a)),
        (None, Some(b)) => (least.min(b), b),
        (Some(a), Some(b)) if a > b => {
            return outside(format!("there cannot be from {a} to {b} digits"));
        }
        (Some(a), Some(b)) => (a, b),
    };
    let counted = first.is_some() || last.is_some();
    let by = match priority.flatten() {
        Some(p) => p,
        None if counted => Precision::Significant,
        None if from.is_some() || to.is_some() || !compact => Precision::Fraction,
        None => Precision::Compact,
    };
    Ok(Digits {
        whole,
        fraction,
        significant: (first.unwrap_or(1), last.unwrap_or(21)),
        by,
        round: round.unwrap_or(Round::HalfExpand),
        strip: strip.unwrap_or(false),
    })
}

fn number_format(ctx: &mut Context, english: English, o: &Options) -> JsResult<NumberFormat> {
    let kind = o.word(
        ctx,
        "style",
        &[("decimal", 0), ("percent", 1), ("currency", 2), ("unit", 3)],
    )?;
    let code = o.string(ctx, "currency")?;
    let letters = |c: &str| c.len() == 3 && c.bytes().all(|b| b.is_ascii_alphabetic());
    if let Some(c) = &code
        && !letters(c)
    {
        return outside(format!("'{c}' is no currency"));
    }
    let show = o.word(
        ctx,
        "currencyDisplay",
        &[
            ("symbol", Show::Symbol),
            ("narrowSymbol", Show::Narrow),
            ("code", Show::Code),
            ("name", Show::Name),
        ],
    )?;
    let accounting = o.word(
        ctx,
        "currencySign",
        &[("standard", false), ("accounting", true)],
    )?;
    let unit = o.string(ctx, "unit")?;
    if let Some(u) = &unit
        && !words::is_unit(u)
    {
        return outside(format!("'{u}' is no unit"));
    }
    let long = o.word(ctx, "unitDisplay", LONGS)?;
    let notation = o.word(
        ctx,
        "notation",
        &[
            ("standard", Notation::Standard),
            ("scientific", Notation::Scientific),
            ("engineering", Notation::Engineering),
            ("compact", Notation::Compact { long: false }),
        ],
    )?;
    let mut notation = notation.unwrap_or(Notation::Standard);
    let (style, places) = match kind.unwrap_or(0) {
        1 => (Style::Percent, (0, 0)),
        2 => {
            let Some(code) = code else {
                return wrong("a price needs its currency");
            };
            let code = code.to_ascii_uppercase();
            let n = words::minor_digits(&code);
            let style = Style::Currency {
                code,
                show: show.unwrap_or(Show::Symbol),
                accounting: accounting.unwrap_or(false),
            };
            let plain = notation == Notation::Standard;
            (style, if plain { (n, n) } else { (0, 0) })
        }
        3 => {
            let Some(name) = unit else {
                return wrong("a measure needs its unit");
            };
            let long = long.unwrap_or(Length::Short);
            (Style::Unit { name, long }, (0, 3))
        }
        _ => (Style::Decimal, (0, 3)),
    };
    let compact = matches!(notation, Notation::Compact { .. });
    let digits = digits(ctx, o, places, compact)?;
    let is_long = o.word(ctx, "compactDisplay", &[("short", false), ("long", true)])?;
    if compact {
        notation = Notation::Compact {
            long: is_long.unwrap_or(false),
        };
    }
    let usual = if compact { Group::Min2 } else { Group::Auto };
    let group = match o.get(ctx, "useGrouping")? {
        None => usual,
        Some(v) => match v.as_boolean() {
            Some(true) => Group::Always,
            Some(false) => Group::Never,
            None if !v.to_boolean() => Group::Never,
            None => match v.to_string(ctx)?.to_std_string_lossy().as_str() {
                "always" => Group::Always,
                "auto" => Group::Auto,
                "min2" => Group::Min2,
                "true" | "false" => usual,
                other => return outside(format!("'{other}' is no value of 'useGrouping'")),
            },
        },
    };
    let sign = o.word(
        ctx,
        "signDisplay",
        &[
            ("auto", Sign::Auto),
            ("always", Sign::Always),
            ("never", Sign::Never),
            ("exceptZero", Sign::ExceptZero),
            ("negative", Sign::Negative),
        ],
    )?;
    Ok(NumberFormat {
        english,
        style,
        notation,
        group,
        sign: sign.unwrap_or(Sign::Auto),
        digits,
    })
}

/// The members of an object that says how something is set up.
type Members = Vec<(&'static str, JsValue)>;

fn put_digits(d: &Digits, out: &mut Members) {
    out.push(("minimumIntegerDigits", d.whole.into()));
    if d.by != Precision::Significant {
        out.push(("minimumFractionDigits", d.fraction.0.into()));
        out.push(("maximumFractionDigits", d.fraction.1.into()));
    }
    if !matches!(d.by, Precision::Fraction | Precision::Compact) {
        out.push(("minimumSignificantDigits", d.significant.0.into()));
        out.push(("maximumSignificantDigits", d.significant.1.into()));
    }
}

fn put_rounding(d: &Digits, out: &mut Members) {
    let mode = ROUNDS.iter().find(|r| r.1 == d.round);
    out.push(("roundingIncrement", 1.into()));
    out.push(("roundingMode", text(mode.map_or("halfExpand", |r| r.0))));
    let priority = match d.by {
        Precision::More | Precision::Compact => "morePrecision",
        Precision::Less => "lessPrecision",
        _ => "auto",
    };
    out.push(("roundingPriority", text(priority)));
    let strip = if d.strip { "stripIfInteger" } else { "auto" };
    out.push(("trailingZeroDisplay", text(strip)));
}

fn say_number(f: &NumberFormat) -> Members {
    let mut out: Members = vec![("numberingSystem", text("latn"))];
    match &f.style {
        Style::Decimal => out.push(("style", text("decimal"))),
        Style::Percent => out.push(("style", text("percent"))),
        Style::Currency {
            code,
            show,
            accounting,
        } => {
            out.push(("style", text("currency")));
            out.push(("currency", text(code)));
            let show = match show {
                Show::Symbol => "symbol",
                Show::Narrow => "narrowSymbol",
                Show::Code => "code",
                Show::Name => "name",
            };
            out.push(("currencyDisplay", text(show)));
            let sign = if *accounting {
                "accounting"
            } else {
                "standard"
            };
            out.push(("currencySign", text(sign)));
        }
        Style::Unit { name, long } => {
            out.push(("style", text("unit")));
            out.push(("unit", text(name)));
            out.push(("unitDisplay", text(long_name(*long))));
        }
    }
    put_digits(&f.digits, &mut out);
    out.push((
        "useGrouping",
        match f.group {
            Group::Never => false.into(),
            Group::Auto => text("auto"),
            Group::Always => text("always"),
            Group::Min2 => text("min2"),
        },
    ));
    let notation = match f.notation {
        Notation::Standard => "standard",
        Notation::Scientific => "scientific",
        Notation::Engineering => "engineering",
        Notation::Compact { .. } => "compact",
    };
    out.push(("notation", text(notation)));
    if let Notation::Compact { long } = f.notation {
        out.push(("compactDisplay", text(if long { "long" } else { "short" })));
    }
    let sign = match f.sign {
        Sign::Auto => "auto",
        Sign::Always => "always",
        Sign::Never => "never",
        Sign::ExceptZero => "exceptZero",
        Sign::Negative => "negative",
    };
    out.push(("signDisplay", text(sign)));
    put_rounding(&f.digits, &mut out);
    out
}

// ---- dates --------------------------------------------------------------------

/// What a date is written with when nothing is said.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Usual {
    Date,
    Time,
    Both,
}

const WIDTHS: &[(&str, Width)] = &[("numeric", Width::Numeric), ("2-digit", Width::Two)];
const STYLES: &[(&str, DateStyle)] = &[
    ("full", DateStyle::Full),
    ("long", DateStyle::Long),
    ("medium", DateStyle::Medium),
    ("short", DateStyle::Short),
];
const CYCLES: &[(&str, Cycle)] = &[
    ("h11", Cycle::H11),
    ("h12", Cycle::H12),
    ("h23", Cycle::H23),
    ("h24", Cycle::H24),
];
const MONTHS: &[(&str, Month)] = &[
    ("numeric", Month::Number(Width::Numeric)),
    ("2-digit", Month::Number(Width::Two)),
    ("long", Month::Word(Length::Long)),
    ("short", Month::Word(Length::Short)),
    ("narrow", Month::Word(Length::Narrow)),
];
const ZONE_NAMES: &[(&str, zones::Name)] = &[
    ("short", zones::Name::Short),
    ("long", zones::Name::Long),
    ("shortOffset", zones::Name::ShortOffset),
    ("longOffset", zones::Name::LongOffset),
    ("shortGeneric", zones::Name::ShortGeneric),
    ("longGeneric", zones::Name::LongGeneric),
];

/// The zone of the page's own clock. It is UTC for everybody (ADR 066).
fn own_zone() -> Where {
    Where::Zone(zones::utc())
}

fn date_format(
    ctx: &mut Context,
    (english, tag): (English, &Tag),
    o: &Options,
    (needs, usual): (Usual, Usual),
) -> JsResult<DateFormat> {
    let mut f = DateFormat::plain(english, own_zone());
    let half = o.flag(ctx, "hour12")?;
    let cycle = o.word(ctx, "hourCycle", CYCLES)?;
    let of_tag = CYCLES.iter().find(|c| tag.word("hc") == Some(c.0));
    let cycle = cycle.or(of_tag.map(|c| c.1));
    if let Some(zone) = o.string(ctx, "timeZone")? {
        // One that exists and is not in the list is shown as UTC, and says so.
        let place = |z: &str| {
            let word = |w: &str| {
                w.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-+".contains(&b))
            };
            z.contains('/') && z.split('/').all(|w| !w.is_empty() && word(w))
        };
        f.at = if let Some(z) = zones::find(&zone) {
            Where::Zone(z)
        } else if let Some(m) = zones::read_offset(&zone) {
            Where::Offset(m)
        } else if place(&zone) {
            Where::Zone(zones::utc())
        } else {
            return outside(format!("'{zone}' is no time zone"));
        };
    }
    f.weekday = o.word(ctx, "weekday", LONGS)?;
    f.era = o.word(ctx, "era", LONGS)?;
    f.year = o.word(ctx, "year", WIDTHS)?;
    f.month = o.word(ctx, "month", MONTHS)?;
    f.day = o.word(ctx, "day", WIDTHS)?;
    f.day_period = o.word(ctx, "dayPeriod", LONGS)?;
    f.hour = o.word(ctx, "hour", WIDTHS)?;
    f.minute = o.word(ctx, "minute", WIDTHS)?;
    f.second = o.word(ctx, "second", WIDTHS)?;
    let parts = o.whole(ctx, "fractionalSecondDigits", 1, 3)?;
    f.fraction = parts.and_then(|n| u8::try_from(n).ok()).unwrap_or(0);
    f.zone_name = o.word(ctx, "timeZoneName", ZONE_NAMES)?;
    f.styles = (
        o.word(ctx, "dateStyle", STYLES)?,
        o.word(ctx, "timeStyle", STYLES)?,
    );
    let (no_date, no_time) = f.lacks();
    if f.styles != (None, None) {
        if !no_date || !no_time || f.zone_name.is_some() || f.era.is_some() {
            return wrong("a style is not said together with single parts");
        }
        if f.styles.1.is_some() && needs == Usual::Date
            || f.styles.0.is_some() && needs == Usual::Time
        {
            return wrong("that style is not of a date, or not of a time");
        }
        f.take_styles();
    } else {
        let nothing = match needs {
            Usual::Date => no_date,
            Usual::Time => no_time,
            Usual::Both => no_date && no_time,
        };
        if nothing && usual != Usual::Time {
            f.ask_date();
        }
        if nothing && usual != Usual::Date {
            f.ask_time();
        }
    }
    f.cycle = match (half, cycle) {
        (Some(true), _) => Cycle::H12,
        (Some(false), _) => Cycle::H23,
        (None, Some(c)) => c,
        (None, None) => f.cycle,
    };
    Ok(f)
}

fn say_date(f: &DateFormat) -> Members {
    fn named<T: PartialEq>(all: &[(&'static str, T)], v: &T) -> JsValue {
        let found = all.iter().find(|a| a.1 == *v);
        text(found.map_or("", |a| a.0))
    }
    let mut out: Members = vec![
        ("calendar", text("gregory")),
        ("numberingSystem", text("latn")),
        ("timeZone", text(&f.at.id())),
    ];
    if f.hour.is_some() {
        out.push(("hourCycle", named(CYCLES, &f.cycle)));
        let half = matches!(f.cycle, Cycle::H11 | Cycle::H12);
        out.push(("hour12", half.into()));
    }
    if f.styles != (None, None) {
        for (name, style) in [("dateStyle", f.styles.0), ("timeStyle", f.styles.1)] {
            out.extend(style.map(|s| (name, named(STYLES, &s))));
        }
        return out;
    }
    let width = |w: &Width| named(WIDTHS, w);
    out.extend(f.weekday.map(|l| ("weekday", text(long_name(l)))));
    out.extend(f.era.map(|l| ("era", text(long_name(l)))));
    out.extend(f.year.map(|w| ("year", width(&w))));
    out.extend(f.month.map(|m| ("month", named(MONTHS, &m))));
    out.extend(f.day.map(|w| ("day", width(&w))));
    out.extend(f.day_period.map(|l| ("dayPeriod", text(long_name(l)))));
    out.extend(f.hour.map(|w| ("hour", width(&w))));
    out.extend(f.minute.map(|_| ("minute", width(&Width::Two))));
    out.extend(f.second.map(|_| ("second", width(&Width::Two))));
    if f.fraction > 0 {
        out.push(("fractionalSecondDigits", f.fraction.into()));
    }
    out.extend(f.zone_name.map(|n| ("timeZoneName", named(ZONE_NAMES, &n))));
    out
}

/// The moment to write: now when none is given.
fn moment(ctx: &mut Context, v: &JsValue) -> JsResult<i64> {
    if v.is_undefined() {
        return Ok(boa::host_of::<Page>(ctx)?.borrow().time_now());
    }
    let n = v.to_number(ctx)?;
    if n.is_nan() || n.abs() > 8.64e15 {
        return outside("that is no moment in time".to_owned());
    }
    Ok(n as i64)
}

// ---- what script calls --------------------------------------------------------

fn parts_out(ctx: &mut Context, all: Vec<Part>) -> JsResult<JsValue> {
    let list = JsArray::new(ctx)?;
    for (kind, value) in all {
        let one = object(ctx, vec![("type", text(kind)), ("value", text(&value))]);
        list.push(one, ctx)?;
    }
    Ok(list.into())
}

fn ranges_out(ctx: &mut Context, all: Vec<(Part, &'static str)>) -> JsResult<JsValue> {
    let list = JsArray::new(ctx)?;
    for ((kind, value), source) in all {
        let members = vec![
            ("type", text(kind)),
            ("value", text(&value)),
            ("source", text(source)),
        ];
        let one = object(ctx, members);
        list.push(one, ctx)?;
    }
    Ok(list.into())
}

fn object(ctx: &mut Context, members: Members) -> JsValue {
    let mut o = ObjectInitializer::new(ctx);
    for (name, value) in members {
        o.property(JsString::from(name), value, Attribute::all());
    }
    o.build().into()
}

fn joined(all: Vec<(Part, &'static str)>) -> String {
    all.into_iter().map(|p| p.0.1).collect()
}

/// `format`, `formatToParts` and the like of numbers and dates.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Out {
    Text,
    Parts,
}

fn write(ctx: &mut Context, m: &Made, args: &[JsValue], how: Out) -> JsResult<JsValue> {
    let parts = match m {
        Made::Number(f) => {
            let n = numeric(ctx, &arg(args, 0))?;
            if how == Out::Text {
                return Ok(text(&f.format(n)));
            }
            f.parts(n)
        }
        Made::Date(f) => {
            let at = moment(ctx, &arg(args, 0))?;
            if how == Out::Text {
                return Ok(text(&f.format(at)));
            }
            f.parts(at)
        }
        Made::List {
            join,
            long,
            english,
        } => {
            let mut all = Vec::new();
            if !arg(args, 0).is_undefined() {
                for v in boa::iterate(ctx, &arg(args, 0))? {
                    let Some(s) = v.as_string() else {
                        return wrong("a list is of strings");
                    };
                    all.push(s.to_std_string_lossy());
                }
            }
            let us = matches!(english, English::Us | English::Canada);
            let all = phrases::list(all, *join, *long, us);
            if how == Out::Text {
                return Ok(text(&all.into_iter().map(|p| p.1).collect::<String>()));
            }
            all
        }
        Made::Relative { by, long, auto } => {
            let n = arg(args, 0).to_number(ctx)?;
            let unit = arg(args, 1).to_string(ctx)?.to_std_string_lossy();
            let Some(span) = Span::read(&unit) else {
                return outside(format!("'{unit}' is no length of time"));
            };
            if !n.is_finite() {
                return outside("that is no length of time".to_owned());
            }
            let all = phrases::relative(by, n, span, *long, *auto);
            if how == Out::Text {
                let all = all.into_iter().map(|p| p.0.1);
                return Ok(text(&all.collect::<String>()));
            }
            let list = JsArray::new(ctx)?;
            for ((kind, value), of) in all {
                let mut members = vec![("type", text(kind)), ("value", text(&value))];
                if of {
                    members.push(("unit", text(span.name())));
                }
                let one = object(ctx, members);
                list.push(one, ctx)?;
            }
            return Ok(list.into());
        }
        _ => return wrong("this is none of those"),
    };
    parts_out(ctx, parts)
}

fn format(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (m, _) = made(ctx, this)?;
    write(ctx, &m, args, Out::Text)
}

fn format_to_parts(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (m, _) = made(ctx, this)?;
    write(ctx, &m, args, Out::Parts)
}

fn range(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<Vec<(Part, &'static str)>> {
    let (m, _) = made(ctx, this)?;
    let (a, b) = (arg(args, 0), arg(args, 1));
    if a.is_undefined() || b.is_undefined() {
        return wrong("it takes where it starts and where it ends");
    }
    match &*m {
        Made::Number(f) => {
            let (a, b) = (numeric(ctx, &a)?, numeric(ctx, &b)?);
            if a == Number::Nothing || b == Number::Nothing {
                return outside("that is no number".to_owned());
            }
            Ok(f.range(a, b))
        }
        Made::Date(f) => {
            let (a, b) = (moment(ctx, &a)?, moment(ctx, &b)?);
            Ok(f.range(a, b))
        }
        _ => wrong("this is none of those"),
    }
}

fn format_range(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let all = range(this, args, ctx)?;
    Ok(text(&joined(all)))
}

fn range_to_parts(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let all = range(this, args, ctx)?;
    ranges_out(ctx, all)
}

/// `format` and `compare` are read once and passed around, so each belongs to its object.
fn bound(ctx: &mut Context, at: u32, compares: bool) -> JsValue {
    let f = NativeFunction::from_copy_closure(move |_, args, ctx| {
        let page = boa::host_of::<Page>(ctx)?;
        let m = usize::try_from(at).ok();
        let m = m.and_then(|at| page.borrow().intl.all.get(at).map(|m| Rc::clone(&m.0)));
        match m.as_deref() {
            Some(Made::Collate { by, .. }) => {
                let a = arg(args, 0).to_string(ctx)?.to_std_string_lossy();
                let b = arg(args, 1).to_string(ctx)?.to_std_string_lossy();
                Ok(JsValue::from(by.compare(&a, &b) as i32))
            }
            Some(m) => write(ctx, m, args, Out::Text),
            None => Ok(JsValue::undefined()),
        }
    });
    let length = if compares { 2 } else { 1 };
    let f = FunctionObjectBuilder::new(ctx.realm(), f).length(length);
    f.name(js_string!()).build().into()
}

fn get_bound(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (m, _) = made(ctx, this)?;
    let Some(o) = this.as_object() else {
        return Ok(JsValue::undefined());
    };
    let at = o.downcast_ref::<Mark>().map_or(0, |m| m.0);
    let compares = matches!(&*m, Made::Collate { .. });
    let f = bound(ctx, at, compares);
    // The next one who asks gets the same, without coming here.
    let name = if compares { "compare" } else { "format" };
    let own = PropertyDescriptor::builder()
        .value(f.clone())
        .writable(false)
        .enumerable(false)
        .configurable(true);
    o.define_property_or_throw(JsString::from(name), own, ctx)?;
    Ok(f)
}

fn resolved(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (m, locale) = made(ctx, this)?;
    let mut out: Members = vec![("locale", text(&locale))];
    match &*m {
        Made::Number(f) => out.extend(say_number(f)),
        Made::Date(f) => out.extend(say_date(f)),
        Made::Plural { by, ordinal } => {
            let kind = if *ordinal { "ordinal" } else { "cardinal" };
            out.push(("type", text(kind)));
            put_digits(&by.digits, &mut out);
            let all: &[&str] = if *ordinal {
                &["few", "one", "two", "other"]
            } else {
                &["one", "other"]
            };
            let all = JsArray::from_iter(all.iter().map(|s| text(s)), ctx);
            out.push(("pluralCategories", all.into()));
            put_rounding(&by.digits, &mut out);
        }
        Made::Relative { long, auto, .. } => {
            out.push(("style", text(long_name(*long))));
            out.push(("numeric", text(if *auto { "auto" } else { "always" })));
            out.push(("numberingSystem", text("latn")));
        }
        Made::List { join, long, .. } => {
            let kind = match join {
                Join::And => "conjunction",
                Join::Or => "disjunction",
                Join::Unit => "unit",
            };
            out.push(("type", text(kind)));
            out.push(("style", text(long_name(*long))));
        }
        Made::Collate { by, search, .. } => {
            out.push(("usage", text(if *search { "search" } else { "sort" })));
            let s = match by.sensitivity {
                Sensitivity::Base => "base",
                Sensitivity::Accent => "accent",
                Sensitivity::Case => "case",
                Sensitivity::Variant => "variant",
            };
            out.push(("sensitivity", text(s)));
            out.push(("ignorePunctuation", by.skip_punctuation.into()));
            out.push(("collation", text("default")));
            out.push(("numeric", by.numeric.into()));
            let first = if by.upper_first { "upper" } else { "false" };
            out.push(("caseFirst", text(first)));
        }
        Made::Names {
            kind, long, none, ..
        } => {
            out.push(("style", text(long)));
            out.push(("type", text(kind)));
            out.push(("fallback", text(if *none { "none" } else { "code" })));
        }
        Made::Segments(of) => {
            out.push(("granularity", text(part_name(*of))));
        }
        Made::Locale(_) => return wrong("this is none of those"),
    }
    Ok(object(ctx, out))
}

fn plural_of(ctx: &mut Context, this: &JsValue, v: &JsValue) -> JsResult<&'static str> {
    let (m, _) = made(ctx, this)?;
    let Made::Plural { by, ordinal } = &*m else {
        return wrong("this is no PluralRules");
    };
    let n = Number::of(v.to_number(ctx)?);
    Ok(phrases::plural(by, &n, *ordinal))
}

fn select(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(text(plural_of(ctx, this, &arg(args, 0))?))
}

fn select_range(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    // In English what comes last decides, and there is never only one.
    let (m, _) = made(ctx, this)?;
    let cardinal = matches!(&*m, Made::Plural { ordinal: false, .. });
    let last = plural_of(ctx, this, &arg(args, 1))?;
    Ok(text(if cardinal { "other" } else { last }))
}

fn name_of(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (m, _) = made(ctx, this)?;
    let Made::Names { kind, none, .. } = &*m else {
        return wrong("this is no DisplayNames");
    };
    let code = arg(args, 0).to_string(ctx)?.to_std_string_lossy();
    let bad = |code: &str| outside(format!("'{code}' is no code of that kind"));
    let letters = |s: &str| s.bytes().all(|b| b.is_ascii_alphabetic());
    let (code, name) = match kind.as_str() {
        "region" => {
            let digits = code.len() == 3 && code.bytes().all(|b| b.is_ascii_digit());
            if !(code.len() == 2 && letters(&code) || digits) {
                return bad(&code);
            }
            let code = code.to_ascii_uppercase();
            let name = words::region(&code).map(str::to_owned);
            (code, name)
        }
        "currency" => {
            if code.len() != 3 || !letters(&code) {
                return bad(&code);
            }
            let code = code.to_ascii_uppercase();
            // By itself it is a title: `Euro`.
            let name = words::currency(&code).map(|c| {
                let mut all = c.one.chars();
                let first = all.next().map(|c| c.to_uppercase().collect::<String>());
                first.unwrap_or_default() + all.as_str()
            });
            (code, name)
        }
        "script" => {
            if code.len() != 4 || !letters(&code) {
                return bad(&code);
            }
            let name = words::script(&code).map(str::to_owned);
            (code, name)
        }
        "language" => {
            let Some(tag) = Tag::read(&code) else {
                return bad(&code);
            };
            let name = words::language(&tag.language).map(|l| {
                let own = match tag.base().as_str() {
                    "en-US" => Some("American English"),
                    "en-GB" => Some("British English"),
                    "en-CA" => Some("Canadian English"),
                    "en-AU" => Some("Australian English"),
                    "zh-Hans" => Some("Simplified Chinese"),
                    "zh-Hant" => Some("Traditional Chinese"),
                    "pt-BR" => Some("Brazilian Portuguese"),
                    "es-419" => Some("Latin American Spanish"),
                    "es-MX" => Some("Mexican Spanish"),
                    "fr-CA" => Some("Canadian French"),
                    _ => None,
                };
                let script = tag.script.iter().map(|s| words::script(s).unwrap_or(s));
                let region = tag.region.iter().map(|r| words::region(r).unwrap_or(r));
                let more: Vec<&str> = script.chain(region).collect();
                match own {
                    Some(o) => o.to_owned(),
                    None if more.is_empty() => l.to_owned(),
                    None => format!("{l} ({})", more.join(", ")),
                }
            });
            (tag.base(), name)
        }
        _ => {
            let name = match code.as_str() {
                "timeZoneName" => Some("time zone"),
                "dayPeriod" => Some("AM/PM"),
                "weekOfYear" => Some("week"),
                "weekday" => Some("day of the week"),
                "era" | "year" | "quarter" | "month" | "day" | "hour" | "minute" | "second" => {
                    Some(code.as_str())
                }
                _ => return bad(&code),
            };
            (code.clone(), name.map(str::to_owned))
        }
    };
    Ok(match name {
        Some(n) => text(&n),
        None if *none => JsValue::undefined(),
        None => text(&code),
    })
}

// ---- constructors -------------------------------------------------------------

/// Put a new object of one of the classes into the list of the page.
fn build(
    ctx: &mut Context,
    this: &JsValue,
    class: &'static str,
    new: Made,
    locale: &str,
) -> JsResult<JsValue> {
    let proto = match this.as_object() {
        Some(target) => target.get(js_string!("prototype"), ctx)?.as_object(),
        None => None,
    };
    let proto = match proto {
        Some(p) => Some(p),
        None => {
            let page = boa::host_of::<Page>(ctx)?;
            let kept = page.borrow().intl_protos.get(class).copied();
            match kept {
                Some(id) => boa::kept_value(ctx, id)?.as_object(),
                None => None,
            }
        }
    };
    let page = boa::host_of::<Page>(ctx)?;
    let at = page.borrow_mut().intl.add(new, locale);
    let mark: Mark = (at, 0);
    Ok(JsObject::from_proto_and_data(proto, mark).into())
}

fn needs_new(this: &JsValue) -> JsResult<()> {
    if this.as_object().is_some_and(|o| o.is_constructor()) {
        return Ok(());
    }
    wrong("this constructor needs new")
}

/// The locale as it is said to have been taken: with those of these words that count.
fn taken(tag: &Tag, words: &[&str]) -> String {
    let mut t = Tag {
        words: Vec::new(),
        rest: Vec::new(),
        ..tag.clone()
    };
    for w in words {
        if let Some(v) = tag.word(w) {
            t.set_word(w, v.to_owned());
        }
    }
    t.text()
}

/// Which `this` a constructor that may be called without `new` has: an object of its own
/// is made either way.
fn target(this: &JsValue) -> JsValue {
    let is = this.as_object().is_some_and(|o| o.is_constructor());
    if is {
        this.clone()
    } else {
        JsValue::undefined()
    }
}

fn new_number(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let wanted = tags(ctx, &arg(args, 0))?;
    let (english, tag) = choose(ctx, &wanted)?;
    let o = Options::new(ctx, &arg(args, 1))?;
    let f = number_format(ctx, english, &o)?;
    build(
        ctx,
        &target(this),
        "NumberFormat",
        Made::Number(f),
        &taken(&tag, &[]),
    )
}

fn new_date(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let wanted = tags(ctx, &arg(args, 0))?;
    let (english, tag) = choose(ctx, &wanted)?;
    let o = Options::new(ctx, &arg(args, 1))?;
    let f = date_format(ctx, (english, &tag), &o, (Usual::Both, Usual::Date))?;
    let name = taken(&tag, &["hc"]);
    build(ctx, &target(this), "DateTimeFormat", Made::Date(f), &name)
}

fn new_plural(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    needs_new(this)?;
    let wanted = tags(ctx, &arg(args, 0))?;
    let (english, tag) = choose(ctx, &wanted)?;
    let o = Options::new(ctx, &arg(args, 1))?;
    let ordinal = o.word(ctx, "type", &[("cardinal", false), ("ordinal", true)])?;
    let by = NumberFormat {
        digits: digits(ctx, &o, (0, 3), false)?,
        ..NumberFormat::plain(english)
    };
    let new = Made::Plural {
        by,
        ordinal: ordinal.unwrap_or(false),
    };
    build(ctx, this, "PluralRules", new, &taken(&tag, &[]))
}

fn new_relative(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    needs_new(this)?;
    let wanted = tags(ctx, &arg(args, 0))?;
    let (english, tag) = choose(ctx, &wanted)?;
    let o = Options::new(ctx, &arg(args, 1))?;
    let long = o.word(ctx, "style", LONGS)?.unwrap_or(Length::Long);
    let auto = o.word(ctx, "numeric", &[("always", false), ("auto", true)])?;
    let new = Made::Relative {
        by: NumberFormat::plain(english),
        long,
        auto: auto.unwrap_or(false),
    };
    build(ctx, this, "RelativeTimeFormat", new, &taken(&tag, &[]))
}

fn new_list(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    needs_new(this)?;
    let wanted = tags(ctx, &arg(args, 0))?;
    let (english, tag) = choose(ctx, &wanted)?;
    let o = Options::strict(&arg(args, 1))?;
    let kinds = [
        ("conjunction", Join::And),
        ("disjunction", Join::Or),
        ("unit", Join::Unit),
    ];
    let join = o.word(ctx, "type", &kinds)?.unwrap_or(Join::And);
    let long = o.word(ctx, "style", LONGS)?.unwrap_or(Length::Long);
    let new = Made::List {
        join,
        long,
        english,
    };
    build(ctx, this, "ListFormat", new, &taken(&tag, &[]))
}

fn collator(ctx: &mut Context, tag: &Tag, o: &Options) -> JsResult<(Collator, bool)> {
    let search = o.word(ctx, "usage", &[("sort", false), ("search", true)])?;
    let numeric = o.flag(ctx, "numeric")?;
    let of_tag = tag.word("kn").map(|v| v != "false");
    let first = [("upper", true), ("lower", false), ("false", false)];
    let upper = o.word(ctx, "caseFirst", &first)?;
    let sensitivity = o.word(
        ctx,
        "sensitivity",
        &[
            ("base", Sensitivity::Base),
            ("accent", Sensitivity::Accent),
            ("case", Sensitivity::Case),
            ("variant", Sensitivity::Variant),
        ],
    )?;
    let skip = o.flag(ctx, "ignorePunctuation")?;
    let by = Collator {
        sensitivity: sensitivity.unwrap_or(Sensitivity::Variant),
        numeric: numeric.or(of_tag).unwrap_or(false),
        upper_first: upper.unwrap_or(tag.word("kf") == Some("upper")),
        skip_punctuation: skip.unwrap_or(false),
    };
    Ok((by, search.unwrap_or(false)))
}

fn new_collator(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let wanted = tags(ctx, &arg(args, 0))?;
    let (_, tag) = choose(ctx, &wanted)?;
    let o = Options::new(ctx, &arg(args, 1))?;
    let (by, search) = collator(ctx, &tag, &o)?;
    let new = Made::Collate { by, search };
    let name = taken(&tag, &["kn", "kf"]);
    build(ctx, &target(this), "Collator", new, &name)
}

fn new_names(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    needs_new(this)?;
    let wanted = tags(ctx, &arg(args, 0))?;
    let (_, tag) = choose(ctx, &wanted)?;
    if !arg(args, 1).is_object() {
        return wrong("it has to be said what is to be named");
    }
    let o = Options::strict(&arg(args, 1))?;
    let long = o.word(ctx, "style", LONGS)?.unwrap_or(Length::Long);
    let kinds = [
        "language",
        "region",
        "script",
        "currency",
        "dateTimeField",
        "calendar",
    ];
    let kinds = kinds.map(|k| (k, k));
    let Some(kind) = o.word(ctx, "type", &kinds)? else {
        return wrong("it has to be said what is to be named");
    };
    let none = o.word(ctx, "fallback", &[("code", false), ("none", true)])?;
    let new = Made::Names {
        kind: kind.to_owned(),
        long: long_name(long).to_owned(),
        none: none.unwrap_or(false),
    };
    build(ctx, this, "DisplayNames", new, &taken(&tag, &[]))
}

const PARTS: &[(&str, super::Parts)] = &[
    ("grapheme", super::Parts::Characters),
    ("word", super::Parts::Words),
    ("sentence", super::Parts::Sentences),
];

fn part_name(of: super::Parts) -> &'static str {
    PARTS.iter().find(|p| p.1 == of).map_or("", |p| p.0)
}

fn new_segmenter(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    needs_new(this)?;
    let wanted = tags(ctx, &arg(args, 0))?;
    let (_, tag) = choose(ctx, &wanted)?;
    let o = Options::strict(&arg(args, 1))?;
    let of = o.word(ctx, "granularity", PARTS)?;
    let new = Made::Segments(of.unwrap_or(super::Parts::Characters));
    build(ctx, this, "Segmenter", new, &taken(&tag, &[]))
}

/// `segmenter.segment(text)`: all of its parts at once, for a loop and for `containing`.
fn segment(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let Made::Segments(of) = &*made(ctx, this)?.0 else {
        return wrong("this is no segmenter");
    };
    let whole = arg(args, 0).to_string(ctx)?;
    let said = whole.to_std_string_lossy();
    let page = boa::host_of::<Page>(ctx)?;
    let ends = page.borrow_mut().outside.parts(&said, *of);
    let (mut from, mut units) = (0, 0_usize);
    let mut all = Vec::with_capacity(ends.len());
    for (to, word) in ends {
        let long = said.get(from..to).map_or(0, |s| s.encode_utf16().count());
        let part = whole.get(units..units + long).unwrap_or_default();
        let mut one: Members = vec![
            ("segment", part.into()),
            ("index", JsValue::from(units as f64)),
            ("input", whole.clone().into()),
        ];
        if *of == super::Parts::Words {
            one.push(("isWordLike", word.into()));
        }
        all.push(object(ctx, one));
        (from, units) = (to, units + long);
    }
    let all = JsArray::from_iter(all, ctx);
    let containing = NativeFunction::from_copy_closure_with_captures(
        |_, args, all: &JsArray, ctx| {
            let n = arg(args, 0).to_integer_or_infinity(ctx)?;
            let n = match n {
                boa_engine::value::IntegerOrInfinity::Integer(n) => n,
                _ => return Ok(JsValue::undefined()),
            };
            let starts = |at: u64, ctx: &mut Context| -> JsResult<i64> {
                let one = all.get(at, ctx)?;
                let at = one.as_object().map(|o| o.get(js_string!("index"), ctx));
                Ok(at.transpose()?.and_then(|v| v.as_number()).unwrap_or(0.0) as i64)
            };
            // The last that begins there or before.
            let (mut low, mut high) = (0, all.length(ctx)?);
            if n < 0 || high == 0 {
                return Ok(JsValue::undefined());
            }
            while high - low > 1 {
                let middle = low.midpoint(high);
                if starts(middle, ctx)? <= n {
                    low = middle;
                } else {
                    high = middle;
                }
            }
            let one = all.get(low, ctx)?;
            let Some(o) = one.as_object() else {
                return Ok(JsValue::undefined());
            };
            let part = o.get(js_string!("segment"), ctx)?.to_string(ctx)?;
            let long = i64::try_from(part.len()).unwrap_or(i64::MAX);
            let is_in = n < starts(low, ctx)?.saturating_add(long);
            Ok(if is_in { one } else { JsValue::undefined() })
        },
        all.clone(),
    );
    let each = NativeFunction::from_copy_closure_with_captures(
        |_, _, all: &JsArray, ctx| all.values(ctx),
        all,
    );
    let out = ObjectInitializer::new(ctx).build();
    let containing = FunctionObjectBuilder::new(ctx.realm(), containing)
        .name(js_string!("containing"))
        .length(1)
        .build();
    hidden(ctx, &out, "containing", containing.into())?;
    let each = FunctionObjectBuilder::new(ctx.realm(), each)
        .name(js_string!("[Symbol.iterator]"))
        .build();
    let each = PropertyDescriptor::builder()
        .value(each)
        .writable(true)
        .enumerable(false)
        .configurable(true);
    out.define_property_or_throw(JsSymbol::iterator(), each, ctx)?;
    Ok(out.into())
}

fn new_locale(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    needs_new(this)?;
    let first = arg(args, 0);
    if !first.is_string() && !first.is_object() {
        return wrong("a language is named by a string");
    }
    let Some(mut tag) = tags(ctx, &first)?.into_iter().next() else {
        return wrong("a language is named by a string");
    };
    let o = Options::new(ctx, &arg(args, 1))?;
    let mut set = |ctx: &mut Context, name: &str, make: &dyn Fn(&Tag, &str) -> String| {
        let Some(v) = o.string(ctx, name)? else {
            return Ok(());
        };
        let Some(t) = Tag::read(&make(&tag, &v)) else {
            return outside(format!("'{v}' is no {name}"));
        };
        tag = Tag {
            words: std::mem::take(&mut tag.words),
            rest: std::mem::take(&mut tag.rest),
            ..t
        };
        Ok(())
    };
    let written = |l: &str, s: Option<&str>, r: Option<&str>| {
        let all = [Some(l), s, r];
        all.into_iter().flatten().collect::<Vec<_>>().join("-")
    };
    set(ctx, "language", &|t, v| {
        written(v, t.script.as_deref(), t.region.as_deref())
    })?;
    set(ctx, "script", &|t, v| {
        written(&t.language, Some(v), t.region.as_deref())
    })?;
    set(ctx, "region", &|t, v| {
        written(&t.language, t.script.as_deref(), Some(v))
    })?;
    for (option, word) in [
        ("calendar", "ca"),
        ("collation", "co"),
        ("hourCycle", "hc"),
        ("caseFirst", "kf"),
        ("numberingSystem", "nu"),
    ] {
        if let Some(v) = o.string(ctx, option)? {
            tag.set_word(word, v.to_ascii_lowercase());
        }
    }
    if let Some(n) = o.flag(ctx, "numeric")? {
        tag.set_word("kn", if n { "" } else { "false" }.to_owned());
    }
    let name = tag.text();
    build(ctx, this, "Locale", Made::Locale(tag), &name)
}

fn locale_tag(ctx: &Context, this: &JsValue) -> JsResult<Tag> {
    match &*made(ctx, this)?.0 {
        Made::Locale(t) => Ok(t.clone()),
        _ => wrong("this is no Locale"),
    }
}

fn locale_text(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(text(&locale_tag(ctx, this)?.text()))
}

fn another(ctx: &mut Context, tag: Tag) -> JsResult<JsValue> {
    let name = tag.text();
    build(
        ctx,
        &JsValue::undefined(),
        "Locale",
        Made::Locale(tag),
        &name,
    )
}

fn maximize(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let tag = locale_tag(ctx, this)?;
    another(ctx, tag.likely())
}

fn minimize(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let tag = locale_tag(ctx, this)?;
    another(ctx, tag.least())
}

fn text_info(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let tag = locale_tag(ctx, this)?.likely();
    let back = matches!(
        tag.language.as_str(),
        "ar" | "he" | "fa" | "ur" | "yi" | "ps"
    ) || matches!(tag.script.as_deref(), Some("Arab" | "Hebr"));
    let way = if back { "rtl" } else { "ltr" };
    Ok(object(ctx, vec![("direction", text(way))]))
}

/// What a getter of `Intl.Locale` gives.
type Get = fn(&Tag) -> JsValue;

const LOCALE_PARTS: &[(&str, Get)] = &[
    ("baseName", |t| text(&t.base())),
    ("language", |t| text(&t.language)),
    ("script", |t| maybe(t.script.as_deref())),
    ("region", |t| maybe(t.region.as_deref())),
    ("calendar", |t| maybe(t.word("ca"))),
    ("collation", |t| maybe(t.word("co"))),
    ("hourCycle", |t| maybe(t.word("hc"))),
    ("caseFirst", |t| maybe(t.word("kf"))),
    ("numberingSystem", |t| maybe(t.word("nu"))),
    ("numeric", |t| {
        t.word("kn").is_some_and(|v| v != "false").into()
    }),
];

fn maybe(s: Option<&str>) -> JsValue {
    s.map_or_else(JsValue::undefined, text)
}

fn supported(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let all = tags(ctx, &arg(args, 0))?;
    let all = all.into_iter().filter(|t| t.english().is_some());
    let all: Vec<JsValue> = all.map(|t| text(&t.text())).collect();
    Ok(JsArray::from_iter(all, ctx).into())
}

fn canonical(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let all = tags(ctx, &arg(args, 0))?;
    let all: Vec<JsValue> = all.iter().map(|t| text(&t.text())).collect();
    Ok(JsArray::from_iter(all, ctx).into())
}

fn values_of(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let kind = arg(args, 0).to_string(ctx)?.to_std_string_lossy();
    let mut all: Vec<&str> = match kind.as_str() {
        "calendar" => vec!["gregory"],
        "collation" => vec!["default"],
        "numberingSystem" => vec!["latn"],
        "currency" => words::currencies().collect(),
        "unit" => words::units().collect(),
        "timeZone" => zones::names().collect(),
        _ => return outside(format!("there are no values of '{kind}'")),
    };
    all.sort_unstable();
    Ok(JsArray::from_iter(all.into_iter().map(text), ctx).into())
}

// ---- numbers, dates and strings -------------------------------------------------

fn number_to_locale(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let own = match this.as_object() {
        Some(o) => {
            let ctx_proto = ctx.intrinsics().constructors();
            let is = o.is::<f64>() || JsObject::equals(&o, &ctx_proto.number().prototype());
            is || this.is_bigint() || o.is::<boa_engine::JsBigInt>()
        }
        None => this.is_number() || this.is_bigint(),
    };
    if !own {
        return wrong("this is no number");
    }
    let n = numeric(ctx, this)?;
    let wanted = tags(ctx, &arg(args, 0))?;
    let (english, _) = choose(ctx, &wanted)?;
    let o = Options::new(ctx, &arg(args, 1))?;
    let f = number_format(ctx, english, &o)?;
    Ok(text(&f.format(n)))
}

fn date_to_locale(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
    ways: (Usual, Usual),
) -> JsResult<JsValue> {
    let date = this.as_object();
    let date = date.and_then(|o| boa_engine::object::builtins::JsDate::from_object(o).ok());
    let Some(date) = date else {
        return wrong("this is no Date");
    };
    let at = date.value_of(ctx)?.to_number(ctx)?;
    if at.is_nan() {
        return Ok(text("Invalid Date"));
    }
    let wanted = tags(ctx, &arg(args, 0))?;
    let (english, tag) = choose(ctx, &wanted)?;
    let o = Options::new(ctx, &arg(args, 1))?;
    let f = date_format(ctx, (english, &tag), &o, ways)?;
    Ok(text(&f.format(at as i64)))
}

fn compare_locale(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if this.is_null_or_undefined() {
        return wrong("this is no string");
    }
    let a = this.to_string(ctx)?;
    let b = arg(args, 0).to_string(ctx)?;
    let mut by = Collator::default();
    if !arg(args, 1).is_undefined() || !arg(args, 2).is_undefined() {
        let wanted = tags(ctx, &arg(args, 1))?;
        let (_, tag) = choose(ctx, &wanted)?;
        let o = Options::new(ctx, &arg(args, 2))?;
        by = collator(ctx, &tag, &o)?.0;
    }
    let (a, b) = (a.to_std_string_lossy(), b.to_std_string_lossy());
    Ok(JsValue::from(by.compare(&a, &b) as i32))
}

// ---- putting it there -----------------------------------------------------------

type Native = fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>;

fn method(
    ctx: &mut Context,
    of: &JsObject,
    name: &'static str,
    length: usize,
    f: Native,
) -> JsResult<()> {
    let f = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(f))
        .name(JsString::from(name))
        .length(length)
        .build();
    hidden(ctx, of, name, f.into())
}

/// A member that a loop over them does not come by, as those of the language are.
fn hidden(ctx: &mut Context, of: &JsObject, name: &'static str, v: JsValue) -> JsResult<()> {
    let d = PropertyDescriptor::builder()
        .value(v)
        .writable(true)
        .enumerable(false)
        .configurable(true);
    of.define_property_or_throw(JsString::from(name), d, ctx)?;
    Ok(())
}

fn getter(ctx: &mut Context, of: &JsObject, name: &'static str, f: NativeFunction) -> JsResult<()> {
    let f = FunctionObjectBuilder::new(ctx.realm(), f)
        .name(JsString::from(format!("get {name}").as_str()))
        .build();
    let d = PropertyDescriptor::builder()
        .get(f)
        .enumerable(false)
        .configurable(true);
    of.define_property_or_throw(JsString::from(name), d, ctx)?;
    Ok(())
}

fn tag_it(ctx: &mut Context, of: &JsObject, name: &str) -> JsResult<()> {
    let d = PropertyDescriptor::builder()
        .value(JsString::from(name))
        .writable(false)
        .enumerable(false)
        .configurable(true);
    of.define_property_or_throw(JsSymbol::to_string_tag(), d, ctx)?;
    Ok(())
}

/// The name of a class, its constructor, and its methods with how many things they take.
type Class = (
    &'static str,
    Native,
    &'static [(&'static str, usize, Native)],
);

const CLASSES: &[Class] = &[
    (
        "NumberFormat",
        new_number,
        &[
            ("formatToParts", 1, format_to_parts),
            ("formatRange", 2, format_range),
            ("formatRangeToParts", 2, range_to_parts),
        ],
    ),
    (
        "DateTimeFormat",
        new_date,
        &[
            ("formatToParts", 1, format_to_parts),
            ("formatRange", 2, format_range),
            ("formatRangeToParts", 2, range_to_parts),
        ],
    ),
    (
        "PluralRules",
        new_plural,
        &[("select", 1, select), ("selectRange", 2, select_range)],
    ),
    (
        "RelativeTimeFormat",
        new_relative,
        &[("format", 2, format), ("formatToParts", 2, format_to_parts)],
    ),
    (
        "ListFormat",
        new_list,
        &[("format", 1, format), ("formatToParts", 1, format_to_parts)],
    ),
    ("Collator", new_collator, &[]),
    ("Segmenter", new_segmenter, &[("segment", 1, segment)]),
    ("DisplayNames", new_names, &[("of", 1, name_of)]),
    (
        "Locale",
        new_locale,
        &[
            ("toString", 0, locale_text),
            ("maximize", 0, maximize),
            ("minimize", 0, minimize),
            ("getTextInfo", 0, text_info),
        ],
    ),
];

/// Give the page `Intl`, and the methods that go by it.
pub(super) fn install(ctx: &mut Context, page: &Rc<RefCell<Page>>) -> JsResult<()> {
    let intl = ObjectInitializer::new(ctx).build();
    tag_it(ctx, &intl, "Intl")?;
    method(ctx, &intl, "getCanonicalLocales", 1, canonical)?;
    method(ctx, &intl, "supportedValuesOf", 1, values_of)?;
    for (name, constructor, methods) in CLASSES {
        let proto = ObjectInitializer::new(ctx).build();
        let f = NativeFunction::from_fn_ptr(*constructor);
        let class = FunctionObjectBuilder::new(ctx.realm(), f)
            .name(JsString::from(*name))
            .length(usize::from(*name == "Locale"))
            .constructor(true)
            .build();
        let d = PropertyDescriptor::builder()
            .value(proto.clone())
            .writable(false)
            .enumerable(false)
            .configurable(false);
        class.define_property_or_throw(js_string!("prototype"), d, ctx)?;
        hidden(ctx, &proto, "constructor", class.clone().into())?;
        tag_it(ctx, &proto, &format!("Intl.{name}"))?;
        for (name, length, f) in *methods {
            method(ctx, &proto, name, *length, *f)?;
        }
        match *name {
            "NumberFormat" | "DateTimeFormat" => {
                getter(
                    ctx,
                    &proto,
                    "format",
                    NativeFunction::from_fn_ptr(get_bound),
                )?;
            }
            "Collator" => {
                getter(
                    ctx,
                    &proto,
                    "compare",
                    NativeFunction::from_fn_ptr(get_bound),
                )?;
            }
            "Locale" => {
                for (part, get) in LOCALE_PARTS {
                    let get = *get;
                    let f = NativeFunction::from_copy_closure(move |this, _, ctx| {
                        Ok(get(&locale_tag(ctx, this)?))
                    });
                    getter(ctx, &proto, part, f)?;
                }
            }
            _ => {}
        }
        if *name != "Locale" {
            method(ctx, &proto, "resolvedOptions", 0, resolved)?;
            method(ctx, &class, "supportedLocalesOf", 1, supported)?;
        }
        let kept = boa::keep(ctx, &proto.into())?;
        page.borrow_mut().intl_protos.insert(name, kept);
        hidden(ctx, &intl, name, class.into())?;
    }
    let global = ctx.global_object();
    hidden(ctx, &global, "Intl", intl.into())?;
    let classes = ctx.intrinsics().constructors();
    let (number, big) = (classes.number().prototype(), classes.bigint().prototype());
    let (date, string) = (classes.date().prototype(), classes.string().prototype());
    method(ctx, &number, "toLocaleString", 0, number_to_locale)?;
    method(ctx, &big, "toLocaleString", 0, number_to_locale)?;
    method(ctx, &string, "localeCompare", 1, compare_locale)?;
    method(ctx, &date, "toLocaleString", 0, |this, args, ctx| {
        date_to_locale(this, args, ctx, (Usual::Both, Usual::Both))
    })?;
    method(ctx, &date, "toLocaleDateString", 0, |this, args, ctx| {
        date_to_locale(this, args, ctx, (Usual::Date, Usual::Date))
    })?;
    method(ctx, &date, "toLocaleTimeString", 0, |this, args, ctx| {
        date_to_locale(this, args, ctx, (Usual::Time, Usual::Time))
    })
}

// `date::civil` is also what `document.lastModified` is written with.
pub(super) use date::civil;
