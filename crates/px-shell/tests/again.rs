#![cfg(all(feature = "testing", feature = "checked"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

//! A page that its scripts change is laid out by what is still true of the last time. With
//! the feature `checked` each of those is compared with one from nothing, style by style and
//! box by box, and the page breaks where they differ. Here pages are changed at random, in
//! all the ways that scripts have.

mod common;

use px_shell::Target;
use px_shell::web::Net;

const PAGE: &str = "<!doctype html><title>-</title><style>\
     body { font: 14px/1.4 sans-serif; counter-reset: n }\
     .flex { display: flex; gap: 5px } .wrap { flex-wrap: wrap } .grow > * { flex: 1 }\
     .column { display: flex; flex-direction: column; min-height: 90px }\
     .grid { display: grid; grid-template-columns: repeat(3, 1fr); gap: 4px }\
     .fill { height: 100% } .near { position: relative } .float { float: left; width: 30% }\
     .away { position: absolute; right: 0; bottom: 0 } .fixed { position: fixed; top: 5px }\
     .stretch { position: absolute; inset: 3px } .stick { position: sticky; top: 0 }\
     .scroll { overflow: auto; height: 60px } .box { padding: 6px; border: 2px solid }\
     .big { font-size: 20px } .line { text-decoration: underline } .inline { display: inline }\
     .block { display: inline-block; width: 40% } .none { display: none } .clear { clear: both }\
     .count { counter-increment: n } .count::before { content: counter(n) '. ' }\
     .after::after { content: ' (' attr(data-a) ')'; font-weight: bold }\
     .clamp { display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical;\
              overflow: hidden }\
     .tall { min-height: 50px; height: 30% } .auto { margin: 0 auto; width: fit-content }\
     .move { transform: translate(5px, 10%) } .turn { transform: rotate(9deg) }\
     .dim { opacity: .5; color: teal } .var { --w: 70%; } .use { width: var(--w, 50%) }\
     .table { display: table } .row { display: table-row } .cell { display: table-cell }\
     li:nth-child(odd) { padding-left: 9px } p:first-child { margin-top: 0 }\
     .box + .big { margin-left: 7px } .flex ~ p { color: red } .grid .dim { padding: 1px }\
     div:empty { height: 11px } [data-a='2'] { border-left: 3px solid } em:last-child { top: 0 }\
     .rtl { direction: rtl } .center { text-align: center } .pre { white-space: pre-wrap }\
     .places { place-items: center; align-items: center } .inflex { display: inline-flex }\
     .areas { display: grid; grid-template: 'a b' 40px 'a c' auto / 1fr 2fr }\
     .area { grid-area: a } .span { grid-column: span 2 } .shape { aspect-ratio: 2 }\
     .low { margin-bottom: -9px; margin-top: 12px } .min { width: min-content; max-width: 50% }\
     .mid { vertical-align: middle } .collapse { border-collapse: collapse }\
     .sideways { overflow-x: auto; white-space: nowrap } .hold { contain: layout }\
     .contents { display: contents } .right { float: right } .cap { display: table-caption }\
     .first::first-letter { font-size: 2em } .roomy { flex: 0 0 60%; min-width: 0 }\
     .is:hover, .is:not(.big):nth-last-child(2) { padding: 3px } ul > li ~ li { top: 1px }\
     .big .big, .grid > .big ~ .line { letter-spacing: 1px } :root { --w: 45% }\
     [hidden] { display: none } .columns { columns: 2 } .packed { columns: 60px; gap: 4px }\
     .across { column-span: all } .whole { break-inside: avoid } .next { break-before: column }\
     </style><body><main id=m></main><script>";

const SCRIPT: &str = "\
     let seed = SEED;\
     const any = n => (seed = (seed * 1103515245 + 12345) % 2147483648, (seed >> 8) % n);\
     const one = all => all[any(all.length)];\
     const names = 'flex wrap grow column grid fill near float away fixed stretch stick scroll \
     box big line inline block none clear count after clamp tall auto move turn dim var use \
     table row cell rtl center pre places inflex areas area span shape low min mid \
     collapse sideways hold contents right cap first roomy is'.split(/\\s+/);\
     if (seed >= 100000) names.push('columns', 'columns', 'packed', 'across', 'whole', 'next');\
     const tags = 'div div div p span em ul li section button table input img a textarea select'.split(' ');\
     const words = 'a bicycle with twelve gears and a rather long description of its frame'\
         .split(' ');\
     const text = () => Array.from({ length: any(9) }, () => one(words)).join(' ');\
     const make = deep => {\
         const e = document.createElement(one(tags));\
         for (let i = any(3); i > 0; i--) e.classList.add(one(names));\
         e.setAttribute('data-a', any(4));\
         if (e.tagName == 'TABLE') {\
             e.border = any(2);\
             for (let r = 0; r < 2; r++) for (let c = 0, row = e.insertRow(); c < 3; c++)\
                 row.insertCell().textContent = text();\
             return e;\
         }\
         if (e.tagName == 'SELECT') { e.add(new Option(text())); return e; }\
         if (e.tagName == 'INPUT') { e.type = one(['text', 'checkbox', 'range']); return e; }\
         if (e.tagName == 'IMG') { e.width = any(90); e.alt = text(); return e; }\
         for (let i = any(4); i > 0; i--)\
             e.append(deep > 0 && any(3) ? make(deep - 1) : text());\
         return e;\
     };\
     const all = () => [...m.querySelectorAll('*')].filter(e => !e.closest('table, select, input, img, textarea'));\
     const acts = [\
         e => e.classList.toggle(one(names)),\
         e => e.classList.toggle(one(names)),\
         e => e.className = one(names) + ' ' + one(names),\
         e => e.style.setProperty(one(['width', 'height', 'margin', 'top', 'padding']),\
             any(80) + one(['px', '%'])),\
         e => e.style.cssText = one(['', 'opacity: .3', 'order: 2', 'color: blue', 'zoom: 1.5',\
             'transform: translateX(9px)', 'background: red', 'outline: 1px solid', 'filter: blur(1px)', 'border-color: red', 'font-size: 11px', '--w: 20%', 'line-height: 2']),\
         e => e.append(make(1)),\
         e => e.prepend(text()),\
         e => e.before(make(2)),\
         e => all().length > 25 && e.remove(),\
         e => e.replaceChildren(),\
         e => e.textContent = text(),\
         e => { const to = one(all()); if (!e.contains(to)) to.append(e); },\
         e => { if (e.firstChild) e.append(e.firstChild); },\
         e => e.setAttribute('data-a', any(4)),\
         e => e.hidden = !e.hidden,\
         e => { if (e.firstChild?.data) e.firstChild.data = text(); },\
         e => document.documentElement.style.fontSize = one(['', '12px']),\
         e => e.style.setProperty(one(['float', 'display', 'position', 'min-width', 'max-height']),\
             one(['left', 'flex', 'block', 'absolute', 'relative', '20%', '50px', 'none'])),\
         e => e.scrollTop = any(40),\
         e => { const c = m.querySelector('input, textarea'); if (c) c.value = text(); },\
         e => { const c = m.querySelector('[type=checkbox]'); if (c) c.checked = !c.checked; },\
         e => m.className = one(names),\
     ];\
     for (let i = 0; i < 6; i++) m.append(make(3));\
     let sum = 0;\
     for (let i = 0; i < 250; i++) {\
         for (let n = any(3); n >= 0; n--) { const e = one(all()); if (e) one(acts)(e); \
             else m.append(make(3)); }\
         sum += m.offsetHeight;\
     }\
     document.title = 'done ' + (sum > 0);\
     </script>";

fn changed(seed: u32) {
    let dir = std::env::temp_dir().join(format!("px-again-{}-{seed}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("page.html");
    let script = SCRIPT.replace("SEED", &seed.to_string());
    std::fs::write(&path, format!("{PAGE}{script}")).unwrap();
    let at = px_shell::Location::File(path);
    let (mut s, _) = common::window(Net::default(), &[Target::from(at)]);
    common::settle(&mut s);
    assert_eq!(s.tab_titles(), ["done true"], "{seed}");
}

macro_rules! pages {
    ($($name:ident $seed:literal,)*) => {
        $(#[test]
        fn $name() {
            changed($seed);
        })*
    };
}

// Each has found a mistake.
pages! {
    what_a_table_does_to_its_cells_stays 1,
    a_table_made_around_a_cell_stays 113,
    what_moves_the_text_stays 119,
    lines_through_text_stay 133,
    colors_of_shared_borders_stay 1223,
}
