//! Pages of what floats that change all the time. With the feature `checked` each layout is
//! compared with one that knows nothing of the last (`px_page::page`), so one that kept
//! what it should not have ends the test.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

mod bench;

use bench::Bench;

const PAGE: &str = "<!doctype html><title></title><style>* { margin: 0 } \
    body { font: 10px/12px sans-serif; width: 400px } .l { float: left } .r { float: right } \
    .o { overflow: hidden } .c { clear: both } .cl { clear: left } .p { position: relative } \
    .x { display: flex } .m { margin: 7px 5px } .b { border: 1px solid } .d { padding: 3px } \
    .w { width: 60px } .h { height: 25px } .W { width: 50% } .t { display: table } \
    .a { position: absolute; right: 0; top: 0; bottom: 0; width: 4px } .g { display: grid } \
    .i { display: inline-block } .n { min-height: 20px }</style><div id=r></div><script>\
    let s = SEED; const rnd = n => { s = (s * 1103515245 + 12345) & 0x7fffffff; return (s >> 8) % n };\
    const C = 'l l r o c cl p x m b d w h W a t i n g l'.split(' ');\
    const words = () => 'lorem ipsum dolor sit amet consec tetur '.slice(0, rnd(40));\
    const classes = () => { let k = ''; for (let i = rnd(4); i--;) k += C[rnd(C.length)] + ' '; return k };\
    function make(deep) {\
      const e = document.createElement(['div', 'div', 'p', 'ul', 'li', 'span'][rnd(6)]);\
      e.className = classes();\
      for (let i = rnd(4); i--;) e.append(deep > 0 && rnd(3) ? make(deep - 1) : words());\
      return e }\
    r.append(make(3), make(3));\
    for (let n = 0; n < 60; n++) {\
      const all = r.querySelectorAll('*'), e = all[rnd(all.length)] || r;\
      switch (rnd(6)) {\
        case 0: e.className = classes(); break;\
        case 1: e.append(words()); break;\
        case 2: if (all.length < 30) e.append(make(2)); break;\
        case 3: if (all.length > 12) e.remove(); break;\
        case 4: e.style.width = rnd(2) ? '' : 20 + rnd(90) + 'px'; break;\
        case 5: if (all.length < 30) e.before(make(2)) }\
      r.offsetHeight }\
    document.title = 'done'</script>";

#[test]
fn a_page_of_floats_that_changes_is_laid_out_as_if_it_were_new() {
    // The first three went wrong once.
    for seed in [166, 385, 456, 1, 2, 3, 4, 5, 6, 7, 8, 9] {
        let page = PAGE.replace("SEED", &(seed * 104_729).to_string());
        assert_eq!(Bench::new(&page).title, "done", "seed {seed}");
    }
}
