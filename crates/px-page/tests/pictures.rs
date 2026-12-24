//! A page that goes on for ever keeps only the pictures it needs (ADR 096).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

mod bench;

use bench::Bench;

#[test]
fn a_page_can_have_any_number_of_pictures_one_after_the_other() {
    // More than twice as many as it may have at once.
    let mut b = Bench::new(
        "<!doctype html><title></title><body><img id=i><script>let n = 0;\
         i.onload = () => { if (i.naturalWidth !== 1 + n % 7) document.title = 'wrong ' + n;\
           if (++n < 4500) go(); else document.title += 'done'; };\
         i.onerror = () => { document.title = 'none ' + n };\
         const go = () => { i.src = 'data:image/svg+xml;n=' + n + \
           ',<svg xmlns=\"http://www.w3.org/2000/svg\" height=\"1\" width=\"' + (1 + n % 7) + \
           '\"/>' };\
         go();</script>",
    );
    for _ in 0..3000 {
        if !b.title.is_empty() {
            break;
        }
        b.settle();
    }
    assert_eq!(b.title, "done");
}

#[test]
fn pictures_far_away_are_kept_small_and_come_again() {
    let mut b = Bench::new(
        "<!doctype html><title></title><style>* { margin: 0 } img { display: block }</style>\
         <body><script>const c = document.createElement('canvas'), x = c.getContext('2d');\
         c.width = c.height = 2048; x.fillStyle = 'white'; x.fillRect(0, 0, 2048, 2048);\
         x.fillStyle = 'black'; for (let i = 0; i < 2048; i += 4) x.fillRect(i, 0, 2, 2048);\
         const bytes = c.toDataURL().split(',')[1]; const all = [];\
         for (let i = 0; i < 18; i++) { const p = new Image(); all.push(p); let told = 0;\
           p.onload = () => { if (told++) document.title = 'twice' };\
           p.src = 'data:image/png;n=' + i + ';base64,' + bytes; document.body.append(p) }\
         const s = document.createElement('canvas').getContext('2d');\
         onclick = () => { document.title = all.map(p => { s.drawImage(p, 0, 0, 2048, 2048);\
           const r = s.getImageData(8, 9, 1, 1).data[0]; return r > 9 ? 's' : 'l' }).join('') };\
         </script>",
    );
    const SHARP: [u8; 4] = [0, 0, 255, 255];
    assert_eq!((b.reds(0), b.title.as_str()), (SHARP, ""));
    b.scroll(100_000);
    assert_eq!((b.reds(99), b.title.as_str()), (SHARP, ""));
    b.scroll(-100_000);
    assert_eq!((b.reds(0), b.title.as_str()), (SHARP, ""));
    // What a script sees of them shows which are here in full: those around the reader.
    b.click();
    assert_eq!(b.title, "lssssssssssssssssl");
}

#[test]
fn a_picture_that_a_script_puts_in_comes_before_the_page_is_whole() {
    let b = Bench::new(
        "<!doctype html><title></title><body><script>\
         const log = x => { document.title += x }; onload = () => log('whole');\
         const u = 'data:image/svg+xml,<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"5\" \
           height=\"5\"/>';\
         for (const n of 'ab') { const p = new Image(); p.onload = () => log(n + p.width);\
           p.src = u; document.body.append(p) }</script>",
    );
    assert_eq!(b.title, "a5b5whole");
}
