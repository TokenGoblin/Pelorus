//! `Intl`, and the methods of numbers, dates and strings that go by it (ADR 066).

mod page;

use page::Page;

/// Run a script on an empty page, and expect what it comes to.
#[track_caller]
fn check(js: &str, expected: &str) {
    assert_eq!(Page::new("<p id=x>").run(js), expected, "{js}");
}

/// Expect a list of expressions to come to these, one by one.
#[track_caller]
fn all(cases: &[(&str, &str)]) {
    let mut p = Page::new("<p id=x>");
    p.run("const then = new Date(Date.UTC(2026, 11, 23, 23, 7, 9)); ''");
    for (js, expected) in cases {
        assert_eq!(p.run(js), *expected, "{js}");
    }
}

#[test]
fn prices_are_written_as_shops_do() {
    all(&[
        (
            "new Intl.NumberFormat('en-US', {style: 'currency', currency: 'USD'}).format(1299.5)",
            "$1,299.50",
        ),
        (
            "Intl.NumberFormat('en-US', {style: 'currency', currency: 'usd', maximumFractionDigits: 0}).format(1299.5)",
            "$1,300",
        ),
        (
            "(1299).toLocaleString('en-US', {style: 'currency', currency: 'USD', minimumFractionDigits: 0})",
            "$1,299",
        ),
        ("(1234567.891).toLocaleString()", "1,234,567.891"),
        (
            "(12n ** 20n).toLocaleString('en')",
            "3,833,759,992,447,475,122,176",
        ),
        (
            "new Intl.NumberFormat('de-DE', {style: 'currency', currency: 'EUR'}).format(5)",
            "€5.00",
        ),
        (
            "let f = new Intl.NumberFormat(undefined, {notation: 'compact'}); [1532, 25e6].map(f.format).join()",
            "1.5K,25M",
        ),
        (
            "new Intl.NumberFormat('en-US', {style: 'percent'}).format(.25)",
            "25%",
        ),
        (
            "new Intl.NumberFormat('en', {style: 'unit', unit: 'mile-per-hour'}).format(28)",
            "28 mph",
        ),
        (
            "new Intl.NumberFormat('en-US', {style: 'currency', currency: 'USD'}).formatToParts(-1234.5).map(p => p.type + ':' + p.value).join(' ')",
            "minusSign:- currency:$ integer:1 group:, integer:234 decimal:. fraction:50",
        ),
        (
            "new Intl.NumberFormat('en-US', {style: 'currency', currency: 'USD', minimumFractionDigits: 0}).formatRange(20, 40)",
            "$20 – $40",
        ),
        (
            "new Intl.NumberFormat().format('12345678901234567890.5')",
            "12,345,678,901,234,567,890.5",
        ),
        (
            "new Intl.NumberFormat('en', {useGrouping: false}).format(12345)",
            "12345",
        ),
    ]);
}

#[test]
fn a_format_says_how_it_was_set_up() {
    all(&[
        (
            "let o = new Intl.NumberFormat('en-IE', {style: 'currency', currency: 'EUR'}).resolvedOptions(); \
             [o.locale, o.style, o.currency, o.minimumFractionDigits, o.maximumFractionDigits, o.useGrouping].join()",
            "en-IE,currency,EUR,2,2,auto",
        ),
        (
            "let d = new Intl.DateTimeFormat().resolvedOptions(); [d.locale, d.timeZone, d.calendar, d.year, d.month].join()",
            "en-US,UTC,gregory,numeric,numeric",
        ),
        (
            "let n = new Intl.NumberFormat; [n.format === n.format, n instanceof Intl.NumberFormat, String(n), String(Intl), typeof Intl.NumberFormat.prototype.formatToParts].join()",
            "true,true,[object Intl.NumberFormat],[object Intl],function",
        ),
        (
            "class Own extends Intl.NumberFormat { twice(n) { return this.format(2 * n) } }; new Own('en').twice(600)",
            "1,200",
        ),
        (
            "Intl.NumberFormat.supportedLocalesOf(['de', 'en-GB', 'en']).join()",
            "en-GB,en",
        ),
        (
            "Intl.getCanonicalLocales(['EN-us', 'zh-hant-tw']).join()",
            "en-US,zh-Hant-TW",
        ),
        ("Intl.supportedValuesOf('currency').includes('USD')", "true"),
    ]);
}

#[test]
fn what_is_wrong_is_refused() {
    let mut p = Page::new("<p>");
    for (js, name) in [
        ("new Intl.NumberFormat('en_US')", "RangeError"),
        (
            "new Intl.NumberFormat('en', {style: 'currency'})",
            "TypeError",
        ),
        (
            "new Intl.NumberFormat('en', {style: 'currency', currency: 'dollars'})",
            "RangeError",
        ),
        (
            "new Intl.NumberFormat('en', {minimumFractionDigits: 5, maximumFractionDigits: 2})",
            "RangeError",
        ),
        (
            "new Intl.NumberFormat('en', {maximumFractionDigits: 200})",
            "RangeError",
        ),
        ("new Intl.NumberFormat(null)", "TypeError"),
        (
            "new Intl.DateTimeFormat('en', {timeZone: 'Nowhere'})",
            "RangeError",
        ),
        (
            "new Intl.DateTimeFormat('en', {dateStyle: 'short', day: 'numeric'})",
            "TypeError",
        ),
        ("new Intl.DateTimeFormat().format(NaN)", "RangeError"),
        ("Intl.PluralRules()", "TypeError"),
        (
            "new Intl.RelativeTimeFormat().format(1, 'aeon')",
            "RangeError",
        ),
        ("new Intl.DisplayNames('en')", "TypeError"),
        (
            "Intl.NumberFormat.prototype.formatToParts.call({}, 1)",
            "TypeError",
        ),
        ("Number.prototype.toLocaleString.call('1')", "TypeError"),
        ("Date.prototype.toLocaleString.call(1)", "TypeError"),
    ] {
        let js = format!("try {{ {js}; 'nothing' }} catch (e) {{ e.name }}");
        assert_eq!(p.run(&js), name, "{js}");
    }
}

#[test]
fn dates_are_written_as_shops_do() {
    all(&[
        ("then.toLocaleDateString()", "12/23/2026"),
        ("then.toLocaleTimeString()", "11:07:09 PM"),
        ("then.toLocaleString()", "12/23/2026, 11:07:09 PM"),
        (
            "then.toLocaleDateString('en-US', {weekday: 'long', month: 'long', day: 'numeric'})",
            "Wednesday, December 23",
        ),
        (
            "then.toLocaleTimeString('en-US', {hour: 'numeric', minute: '2-digit', timeZone: 'America/Denver', timeZoneName: 'short'})",
            "4:07 PM MST",
        ),
        (
            "new Intl.DateTimeFormat('en-US', {dateStyle: 'medium', timeStyle: 'short', timeZone: 'America/New_York'}).format(then)",
            "Dec 23, 2026, 6:07 PM",
        ),
        ("then.toLocaleDateString('en-GB')", "23/12/2026"),
        ("then.toLocaleTimeString([], {hour12: false})", "23:07:09"),
        (
            "new Intl.DateTimeFormat('en-US', {month: 'short', day: 'numeric'}).formatRange(then, new Date(+then + 2 * 864e5)).replace(/\\u2009/g, ' ')",
            "Dec 23 – 25",
        ),
        (
            "new Intl.DateTimeFormat('en-US').formatToParts(then).filter(p => p.type != 'literal').map(p => p.type + p.value).join()",
            "month12,day23,year2026",
        ),
        ("new Date(NaN).toLocaleDateString()", "Invalid Date"),
        ("new Date(2026, 0, 1).getTimezoneOffset()", "0"),
    ]);
}

#[test]
fn words_for_how_many_and_how_long() {
    all(&[
        (
            "let r = new Intl.PluralRules('en-US'); [0, 1, 2].map(n => r.select(n)).join()",
            "other,one,other",
        ),
        (
            "let o = new Intl.PluralRules('en', {type: 'ordinal'}); [1, 2, 3, 4, 11, 22].map(n => o.select(n)).join() + o.resolvedOptions().pluralCategories",
            "one,two,few,other,other,twofew,one,two,other",
        ),
        (
            "let t = new Intl.RelativeTimeFormat('en', {numeric: 'auto'}); [t.format(-1, 'day'), t.format(3, 'weeks')].join()",
            "yesterday,in 3 weeks",
        ),
        (
            "t.formatToParts(-20, 'minute').map(p => p.type + '=' + p.value + (p.unit || '')).join('|')",
            "integer=20minute|literal= minutes ago",
        ),
        (
            "new Intl.ListFormat('en').format(['red', 'green', 'blue'])",
            "red, green, and blue",
        ),
        (
            "new Intl.ListFormat('en', {type: 'disjunction'}).format(new Set(['S', 'M']))",
            "S or M",
        ),
        (
            "new Intl.DisplayNames(['en'], {type: 'region'}).of('US')",
            "United States",
        ),
        (
            "new Intl.DisplayNames(['en'], {type: 'currency'}).of('eur')",
            "Euro",
        ),
        (
            "new Intl.DisplayNames(['en'], {type: 'language'}).of('fr-CA')",
            "Canadian French",
        ),
        (
            "new Intl.DisplayNames(['en'], {type: 'region', fallback: 'none'}).of('XX')",
            "undefined",
        ),
    ]);
}

#[test]
fn words_are_put_in_order() {
    all(&[
        (
            "['b', 'a', 'C', 'Á'].sort((x, y) => x.localeCompare(y)).join()",
            "a,Á,b,C",
        ),
        (
            "['size 10', 'size 2'].sort(new Intl.Collator(undefined, {numeric: true}).compare).join()",
            "size 2,size 10",
        ),
        (
            "'résumé'.localeCompare('RESUME', undefined, {sensitivity: 'base'})",
            "0",
        ),
        (
            "'a'.localeCompare('b') + ',' + 'b'.localeCompare('a') + ',' + 'a'.localeCompare('a')",
            "-1,1,0",
        ),
    ]);
}

#[test]
fn a_locale_is_taken_apart() {
    all(&[
        (
            "let l = new Intl.Locale('en-latn-us-u-hc-h23'); [l.language, l.script, l.region, l.hourCycle, l.baseName, l].join()",
            "en,Latn,US,h23,en-Latn-US,en-Latn-US-u-hc-h23",
        ),
        (
            "new Intl.Locale('zh', {region: 'TW'}).maximize().toString()",
            "zh-Hant-TW",
        ),
        (
            "new Intl.Locale('en-Latn-US').minimize() + new Intl.Locale('ar').getTextInfo().direction",
            "enrtl",
        ),
        (
            "new Intl.NumberFormat(new Intl.Locale('en-GB')).resolvedOptions().locale",
            "en-GB",
        ),
    ]);
}

#[test]
fn a_page_that_makes_one_for_every_price_does_not_grow() {
    check(
        "let s = 0; for (let i = 0; i < 3000; i++) s += new Intl.NumberFormat('en-US', {style: 'currency', currency: 'USD'}).format(i).length; s",
        "24890",
    );
}
