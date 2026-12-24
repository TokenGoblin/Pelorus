//! Fields that hold numbers and dates, as a page's scripts have them.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

mod page;

use page::Page;

fn page() -> Page {
    let mut p = Page::new("<p>");
    p.run(
        "const field = (type, more = {}) => {
           const i = document.createElement('input');
           i.type = type;
           for (const k in more) i.setAttribute(k, more[k]);
           return i;
         };
         const why = f => { try { f(); return 'fine'; } catch (e) { return e.name; } };",
    );
    p
}

#[test]
fn a_date_is_a_number_and_a_date() {
    let mut p = page();
    let mut is = |script: &str, want: &str| assert_eq!(p.run(script), want, "{script}");
    is(
        "['date:2026-12-24', 'month:2026-12', 'week:2026-W52', 'time:18:30',
          'datetime-local:2026-12-24T18:30', 'number:5', 'text:5', 'date:soon'].map(s => {
            const at = s.indexOf(':'), i = field(s.slice(0, at), { value: s.slice(at + 1) });
            return i.valueAsNumber + ' ' + (i.valueAsDate ? i.valueAsDate.toISOString() : null);
          }).join('|')",
        "1798070400000 2026-12-24T00:00:00.000Z|683 2026-12-01T00:00:00.000Z|\
         1797811200000 2026-12-21T00:00:00.000Z|66600000 1970-01-01T18:30:00.000Z|\
         1798137000000 null|5 null|NaN null|NaN null",
    );
    is(
        "['date', 'month', 'week', 'time'].map(t => {
            const i = field(t);
            i.valueAsDate = new Date(Date.UTC(2027, 0, 5, 7, 5, 9));
            const a = i.value;
            i.valueAsDate = null;
            return a + '/' + i.value;
          }).join('|')",
        "2027-01-05/|2027-01/|2027-W01/|07:05:09/",
    );
    is(
        "['date', 'datetime-local', 'month'].map(t => {
            const i = field(t); i.valueAsNumber = 86400000 * 365; return i.value;
          }).join('|')",
        "1971-01-01|1971-01-01T00:00|",
    );
    is(
        "const d = field('date');
         [why(() => { d.valueAsDate = 5; }), why(() => { d.valueAsNumber = Infinity; }),
          why(() => { field('text').valueAsDate = null; }),
          why(() => { field('datetime-local').valueAsDate = new Date(); })].join()",
        "TypeError,TypeError,InvalidStateError,InvalidStateError",
    );
}

#[test]
fn what_is_no_date_is_nothing() {
    let mut p = page();
    let mut is = |script: &str, want: &str| assert_eq!(p.run(script), want, "{script}");
    is(
        "const put = (t, v) => { const i = field(t); i.value = v; return i.value; };
         [put('date', '2026-02-30'), put('date', '2026-02-28'), put('time', '9:00'),
          put('datetime-local', '2026-12-24 18:30:00'), put('color', 'red'), put('color', '#ABCDEF'),
          put('number', 'x'), put('number', '1e3'), put('email', ' a@b '), put('text', ' a ')].join('|')",
        "|2026-02-28||2026-12-24T18:30|#000000|#abcdef||1e3|a@b| a ",
    );
}

#[test]
fn steps_are_taken_as_the_page_counts_them() {
    let mut p = page();
    let mut is = |script: &str, want: &str| assert_eq!(p.run(script), want, "{script}");
    is(
        "const step = (type, more, by) => {
           const i = field(type, more);
           const r = why(() => by > 0 ? i.stepUp(by) : i.stepDown(-by));
           return r === 'fine' ? i.value : r;
         };
         [step('date', { value: '2026-12-31' }, 1), step('date', { value: '2024-03-01' }, -1),
          step('date', { value: '2026-12-24', min: '2026-12-20', step: 7 }, 1),
          step('date', { value: '2026-12-24', max: '2026-12-26' }, 9),
          step('month', { value: '2026-12' }, 2), step('week', { value: '2026-W53' }, 1),
          step('time', { value: '10:00' }, 1), step('time', { value: '10:00', step: 900 }, -1),
          step('datetime-local', { value: '2026-12-31T23:59' }, 1),
          step('number', { value: 1, step: 0.1 }, 2), step('number', { value: 3, max: 2 }, 1),
          step('number', { value: 1, step: 'any' }, 1), step('text', {}, 1),
          step('date', {}, 1)].join('|')",
        "2027-01-01|2024-02-29|2026-12-27|2026-12-26|2027-02|2027-W01|10:01|09:45|\
         2027-01-01T00:00|1.2|3|InvalidStateError|InvalidStateError|1970-01-02",
    );
}
