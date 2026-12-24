//! Fields that hold numbers and dates, what a form is about to send, and other small
//! things, as a page's scripts have them.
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

#[test]
fn a_form_is_told_what_is_read_from_it() {
    let mut p = Page::new("<form id=f><input name=a value=1><input name=b value=2></form>");
    let mut is = |script: &str, want: &str| assert_eq!(p.run(script), want, "{script}");
    is(
        "const f = document.getElementById('f');
         let told = '';
         addEventListener('formdata', e => {
           told += [e.target === f, e instanceof FormDataEvent, e.bubbles, e.cancelable,
                    e.formData.get('b')].join();
         });
         f.onformdata = e => { e.formData.set('b', 3); e.formData.append('c', 4); };
         const d = new FormData(f);
         [...d].join(';') + ' ' + told",
        "a,1;b,3;c,4 true,true,true,false,3",
    );
    is(
        "new FormData().append('x', 1);
         const own = new FormDataEvent('formdata', { formData: d });
         let bare = ''; try { new FormDataEvent('formdata'); } catch (e) { bare = e.name; }
         [own.formData === d, own.bubbles, bare].join()",
        "true,false,TypeError",
    );
}

#[test]
fn small_things_that_programs_look_for() {
    let mut p = Page::new("<p id=p><template id=t></template>");
    let mut is = |script: &str, want: &str| assert_eq!(p.run(script), want, "{script}");
    is(
        "[document instanceof HTMLDocument, HTMLDocument === Document,
          Object.keys(performance.toJSON()).join('+'),
          'navigationStart' in performance.timing.toJSON()].join()",
        "true,true,timeOrigin+timing+navigation,true",
    );
    is(
        "document.bgColor = 'red'; document.fgColor = null; document.clear();
         [document.body.getAttribute('bgcolor'), document.fgColor, document.linkColor,
          document.queryCommandValue('bold'), document.queryCommandIndeterm('bold')].join('|')",
        "red||||false",
    );
    is(
        "const i = document.createElement('input');
         const first = [i.autocorrect, i.writingSuggestions, i.capture, i.webkitdirectory];
         i.autocorrect = false; i.writingSuggestions = 'false'; i.capture = 'user';
         i.webkitdirectory = true;
         [...first, i.outerHTML].join('|')",
        "true|true||false|<input autocorrect=\"off\" writingsuggestions=\"false\" \
         capture=\"user\" webkitdirectory=\"\">",
    );
    is(
        "const t = document.createElement('template');
         t.shadowRootMode = 'open';
         const a = [t.shadowRootMode];
         t.shadowRootMode = 'ajar';
         const s = document.getElementById('p').attachShadow({ mode: 'open' });
         s.setHTMLUnsafe('<b>x</b>');
         [a, t.shadowRootMode, s.getHTML(), s.slotAssignment, i.currentCSSZoom].join('|')",
        "open||<b>x</b>|named|1",
    );
    is(
        "[[0, 0], [30, 0], [-30, 0], [0, -45], [90, 10], [45, 45]].map(([x, y]) => {
           const e = new PointerEvent('pointerdown', { tiltX: x, tiltY: y });
           return [e.altitudeAngle, e.azimuthAngle]
             .map(a => Math.round(a * 180 / Math.PI)).join();
         }).join(' ')",
        "90,0 60,0 60,180 45,270 0,0 35,45",
    );
    is(
        "const f = new FontFace('x', 'local(y)', { stretch: 'condensed', unicodeRange: 'U+41' });
         f.ascentOverride = '90%';
         [f.stretch, f.unicodeRange, f.ascentOverride, f.featureSettings].join('|')",
        "condensed|U+41|90%|normal",
    );
}
