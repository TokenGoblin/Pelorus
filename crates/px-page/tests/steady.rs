//! What is read stays where it is when something above it changes (scroll anchoring).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

mod bench;

use bench::Bench;

/// A page of rows of 50 px, each of a color that says which it is, and `more`. Pressing it
/// runs `act`.
fn page(more: &str, act: &str) -> Bench {
    Bench::new(&format!(
        "<!doctype html><title></title><style>* {{ margin: 0 }} .r {{ height: 50px }}</style>{more}\
         <div id=over></div><div id=all></div><script>const all = document.getElementById('all');\
         const row = n => {{ const d = document.createElement('div'); d.className = 'r';\
           d.style.background = `rgb(${{n}}, 0, 0)`; return d }};\
         for (let i = 1; i < 60; i++) all.append(row(i)); let scrolls = 0;\
         addEventListener('scroll', () => scrolls++);\
         onclick = () => {{ {act} }}</script>"
    ))
}

/// Which row is at a height of the window.
fn at(b: &Bench, y: usize) -> u8 {
    b.rows[y][0]
}

#[test]
fn what_comes_above_does_not_move_what_is_read() {
    let mut b = page(
        "",
        "over.style.height = '333px';\
         document.title = scrollY; setTimeout(() => document.title += ' ' + scrollY)",
    );
    b.scroll(510);
    assert_eq!((at(&b, 0), at(&b, 39), at(&b, 40)), (11, 11, 12));
    b.click();
    assert_eq!((at(&b, 0), at(&b, 39), at(&b, 40)), (11, 11, 12));
    assert_eq!(b.title, "843 843");
    // And back, when it goes.
    let mut b = page("<div id=ad class=r></div>", "ad.remove()");
    b.scroll(510);
    b.click();
    assert_eq!(
        (at(&b, 0), at(&b, 39), at(&b, 40)),
        (10, 10, 11),
        "{}",
        b.title
    );
}

#[test]
fn what_is_new_at_the_top_is_seen_there_and_a_page_may_do_without() {
    let mut b = page("", "over.style.height = '100px'; document.title = scrollY");
    b.click();
    assert_eq!((at(&b, 0), at(&b, 99), b.title.as_str()), (255, 255, "0"));
    let none = "<style>#all { overflow-anchor: none }</style>";
    let mut b = page(
        none,
        "over.style.height = '100px'; document.title = scrollY",
    );
    b.scroll(510);
    b.click();
    assert_eq!((at(&b, 0), b.title.as_str()), (9, "510"));
}

#[test]
fn what_a_page_moves_itself_it_moves() {
    // The rows are moved by a rule about what they are in, as lists do that keep room for
    // rows that are not there.
    let mut b = page(
        "",
        "all.style.paddingTop = '100px'; document.title = scrollY",
    );
    b.scroll(510);
    b.click();
    assert_eq!((at(&b, 0), b.title.as_str()), (9, "510"));
}

#[test]
fn a_box_that_scrolls_and_the_page_around_it_each_keep_their_place() {
    let mut b = page(
        "<style>#all { height: 90px; overflow: auto; margin-top: 200px } \
         body { padding-bottom: 900px }</style>",
        "all.firstChild.style.height = '75px'; over.style.height = '20px';\
         document.title = [scrollY, all.scrollTop]",
    );
    b.scroll(200);
    b.scroll(120);
    assert_eq!((at(&b, 0), at(&b, 30)), (3, 4));
    b.click();
    assert_eq!((at(&b, 0), at(&b, 30)), (3, 4), "{}", b.title);
}

#[test]
fn a_page_that_grows_each_time_it_is_scrolled_comes_to_rest() {
    let mut b = page(
        "",
        "let high = 0; addEventListener('scroll', () => {\
           if (high < 90000) document.title = over.style.height = (high += 30) + 'px' })",
    );
    b.click();
    b.scroll(510);
    b.rest();
    let high = b.title.clone();
    b.settle();
    assert_eq!(b.title, high);
    assert!(!high.is_empty() && high.len() <= "999px".len(), "{high}");
}

#[test]
fn what_is_scrolled_by_hand_comes_to_rest_at_the_places_of_the_page() {
    // Rows of 60, of which each is to stand at the top; the sixth is not to be passed by.
    let page = |more: &str| {
        let more = format!(
            "<style>html {{ scroll-snap-type: y mandatory }} #all {{ padding-top: 0 }}\
             #all > .r {{ height: 60px; scroll-snap-align: start }} {more}\
             .r:nth-child(6) {{ scroll-snap-stop: always }}</style>"
        );
        page(&more, "document.title = scrollY")
    };
    let rest = |b: &mut Bench| {
        b.rest();
        b.click();
        b.title.clone()
    };
    let mut b = page("");
    b.scroll(20);
    assert_eq!(rest(&mut b), "60");
    b.scroll(100);
    assert_eq!(rest(&mut b), "180");
    b.scroll(-10);
    assert_eq!(rest(&mut b), "120");
    b.scroll(700);
    assert_eq!(rest(&mut b), "300");
    b.scroll(700);
    assert_eq!(rest(&mut b), "1020");
    // One that is higher than the window can be read.
    let mut b = page("#all > :nth-child(2) { height: 500px }");
    b.scroll(150);
    assert_eq!(rest(&mut b), "150");
}
