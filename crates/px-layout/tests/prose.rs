#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

//! The text of a page in reading order, and where it is.

use px_layout::geom::{Au, px};
use px_layout::prose::PageText;

const BASE: &str = "html, body, div, p { display: block; margin: 0 } head, style { display: none } \
     table { display: table; border-spacing: 0 } tbody { display: table-row-group } \
     tr { display: table-row } td { display: table-cell; padding: 0 } \
     .ib { display: inline-block } .f { display: flex } \
     html { font: 10px/10px Ahem }";

fn read(body: &str, width: i32) -> PageText {
    let dom = px_dom::parse(&format!("<!doctype html><body>{body}"));
    let quirks = px_css::engine::quirks_mode_of(&dom);
    let mut arena = dom.arena;
    let mut engine = px_css::engine::StyleEngine::new(width as f32, 600.0, quirks);
    engine.add_author_stylesheet(BASE, "https://example.invalid/a.css");
    let root = engine.style_document(&mut arena).unwrap();
    let tree = px_layout::block::layout_document(&arena, &root, px(width)).unwrap();
    PageText::read(&arena, &tree)
}

#[test]
fn prose_blocks_paragraphs_and_cells_are_kept_apart() {
    let t = read(
        "<div>one <b>two</b><br>three</div><p>four</p><div>five</div>\
         <table><tr><td>a<td>b<tr><td>c<td>d</table>",
        800,
    );
    assert_eq!(t.text(), "one two\nthree\n\nfour\n\nfive\na\tb\nc\td");
}

#[test]
fn prose_does_not_depend_on_where_lines_break() {
    let body = "<p>some words that are long enough <span class=ib>and a box</span> to wrap</p>\
                <div class=f><div>left side</div><div>right side</div></div>";
    let (wide, narrow) = (read(body, 800), read(body, 150));
    assert_eq!(
        wide.text(),
        "some words that are long enough and a box to wrap\n\nleft side\nright side"
    );
    assert_eq!(wide.text(), narrow.text());
    assert!(narrow.pieces().len() > wide.pieces().len());
    // Every byte shown is in one piece, in order.
    let mut last = 0;
    for p in narrow.pieces() {
        assert!(p.range.start >= last, "{:?}", p.range);
        last = p.range.end;
    }
}

#[test]
fn prose_a_point_is_nearest_to_what_is_beside_it() {
    // Two lines, 10 px each: "ab" and "cdef".
    let t = read("<div>ab</div><div>cdef</div>", 800);
    let at = |x: i32, y: i32| {
        t.nearest((px(x), px(y)), &|_| (Au(0), Au(0)), &|_| true)
            .unwrap()
    };
    assert_eq!((at(1, 5), at(9, 5), at(500, 5)), (0, 1, 2));
    assert_eq!((at(-50, 15), at(26, 15), at(500, 900)), (3, 6, 7));
    assert_eq!(at(500, -10), 2, "above everything is on the first line");
    let boxes: Vec<_> = t.pieces().iter().flat_map(|p| p.boxes(&(1..5))).collect();
    assert_eq!(boxes, [(px(10), px(20)), (px(0), px(20))]);
}

#[test]
fn prose_words_and_paragraphs_are_found_around_a_byte() {
    let t = read("<div>It's one, two</div><div>x</div>", 800);
    let word = |at: usize| &t.text()[t.word_at(at)];
    assert_eq!((word(0), word(2), word(4)), ("It's", "It's", "It's"));
    assert_eq!((word(6), word(8), word(9)), ("one", "one", " "));
    assert_eq!(word(13), "two");
    assert_eq!(&t.text()[t.paragraph_at(6)], "It's one, two");
    assert_eq!(&t.text()[t.paragraph_at(14)], "x");
}

#[test]
fn prose_is_searched_across_elements_lines_and_case() {
    let t = read(
        "<p>The <b>Qu</b>ick   br&shy;own fox</p><p>QUICK Brown</p><p>\u{130}x \u{201c}so\u{201d}</p>",
        60,
    );
    let found =
        |s: &str| -> Vec<String> { t.find(s, 100).into_iter().map(|r| t.copied(r)).collect() };
    assert_eq!(found("quick BROWN"), ["Quick brown", "QUICK Brown"]);
    assert_eq!(found("k b"), ["k b", "K B"]);
    assert_eq!(found("\"so\""), ["\u{201c}so\u{201d}"]);
    assert_eq!(found("ix").len(), 0);
    assert_eq!(found("x"), ["x", "x"]);
    assert_eq!((found(" "), found("")), (vec![], vec![]));
    assert_eq!(t.find("o", 1).len(), 1);
}
