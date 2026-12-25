#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

//! The text of a page in reading order, and where it is.

use px_layout::geom::{Au, px};
use px_layout::prose::PageText;

const BASE: &str = "html, body, div, p { display: block; margin: 0 } head, style { display: none } \
     table { display: table; border-spacing: 0 } tbody { display: table-row-group } \
     tr { display: table-row } td { display: table-cell; padding: 0 } \
     .ib { display: inline-block } .f { display: flex } \
     html { font: 10px/10px Ahem } .l::first-letter { float: left } .g::first-letter { color: red }";

fn read(body: &str, width: i32) -> PageText {
    read_of(body, width).1
}

fn read_of(body: &str, width: i32) -> (px_dom::Arena, PageText) {
    let dom = px_dom::parse(&format!("<!doctype html><body>{body}"));
    let quirks = px_css::engine::quirks_mode_of(&dom);
    let mut arena = dom.arena;
    let mut engine = px_css::engine::StyleEngine::new(width as f32, 600.0, quirks);
    engine.add_author_stylesheet(BASE, "https://example.invalid/a.css");
    let root = engine.style_document(&mut arena).unwrap();
    let tree = px_layout::block::layout_document(&arena, &root, px(width)).unwrap();
    let text = PageText::read(&arena, &tree);
    (arena, text)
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

/// Whoever types no accents need not know which there are, and whoever does means them.
#[test]
fn prose_is_searched_without_its_accents() {
    let t = read(
        "<p>A caf\u{e9}, the CAF\u{c9}, a cafe\u{301}! A cafe</p><p>\u{141}\u{f3}d\u{17a} Vi\u{1ec7}t</p>",
        60,
    );
    let found =
        |s: &str| -> Vec<String> { t.find(s, 100).into_iter().map(|r| t.copied(r)).collect() };
    let all = ["caf\u{e9}", "CAF\u{c9}", "cafe\u{301}", "cafe"];
    assert_eq!(found("cafe"), all);
    assert_eq!(found("caf\u{e9}"), all[..2]);
    assert_eq!(found("lodz"), ["\u{141}\u{f3}d\u{17a}"]);
    assert_eq!(found("viet"), ["Vi\u{1ec7}t"]);
    assert_eq!(found("e!"), ["e\u{301}!"]);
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
    assert_eq!(found("ix"), ["\u{130}x"]);
    assert_eq!(found("x"), ["x", "x"]);
    assert_eq!((found(" "), found("")), (vec![], vec![]));
    assert_eq!(t.find("o", 1).len(), 1);
}

#[test]
fn a_place_in_the_text_is_one_in_the_document_and_back() {
    let html = "<div id=d style='width:200px;font:10px/10px Ahem'>\n  one  <b>two</b> \
                <i>three</i><br>four five six seven eight<p> nine </p><p><br></p>\
                <p>ten<img src=x style='display:inline-block;width:5px'>end</p></div>";
    let (arena, text) = read_of(html, 800);
    assert_eq!(
        text.text(),
        "one two three\nfour five six seven eight\n\nnine\n\n\n\n\ntenend"
    );
    let told = |at: usize| {
        let (node, offset) = text.node_at(&arena, at).unwrap();
        let n = arena.get(node).unwrap();
        let name = n.text().map_or_else(
            || n.element_name().unwrap().local.to_string(),
            |t| format!("{:?}", &**t),
        );
        format!("{name} {offset}")
    };
    // The white space before a word belongs to the node that keeps it.
    for (at, want) in [
        (0, "\"\\n  one  \" 3"),
        (2, "\"\\n  one  \" 5"),
        (4, "\"\\n  one  \" 8"),
        (5, "\"two\" 1"),
        (7, "\"two\" 3"),
        (13, "\"three\" 5"),
        (14, "\"four five six seven eight\" 0"),
        (39, "\"four five six seven eight\" 25"),
        (41, "\" nine \" 1"),
        (45, "\" nine \" 5"),
        (47, "p 0"),
        (50, "\"ten\" 0"),
        (53, "\"ten\" 3"),
        (56, "\"end\" 3"),
    ] {
        assert_eq!(told(at), want, "at {at}");
    }
    // Every place that a caret can be at comes back to itself.
    for piece in text.pieces() {
        for at in piece.range.clone().chain([piece.range.end]) {
            let (node, offset) = text.node_at(&arena, at).unwrap();
            let back = text.at_node(&arena, node, offset);
            assert_eq!(back, Some(at), "{at} is {}", told(at));
        }
    }
    let d = arena
        .descendants(arena.document())
        .find(|n| arena.attribute(*n, "id").is_some_and(|i| i == "d"));
    let d = d.unwrap();
    assert_eq!(text.span_of(&arena, d), Some(0..56));
    assert_eq!(text.at_node(&arena, d, 0), Some(0));
    assert_eq!(text.at_node(&arena, d, 99), Some(56));
}

/// A first letter and small capitals are laid out apart from the rest of their text, and are
/// of the same node.
#[test]
fn a_text_in_parts_is_still_one_text() {
    let html = "<p class=l id=a>\n (Once) more</p><p class=g>two</p>\
                <p style='font-variant: small-caps'>One Two</p>";
    let (arena, text) = read_of(html, 800);
    assert_eq!(text.text(), "(Once) more\n\ntwo\n\nONE TWO");
    for (at, node, offset) in [
        (0, "\n (Once) more", 2),
        (1, "\n (Once) more", 3),
        (5, "\n (Once) more", 7),
        (14, "two", 1),
        (18, "One Two", 0),
        (20, "One Two", 2),
        (23, "One Two", 5),
    ] {
        let (n, o) = text.node_at(&arena, at).unwrap();
        assert_eq!(
            (&**arena.get(n).unwrap().text().unwrap(), o),
            (node, offset),
            "at {at}"
        );
        assert_eq!(text.at_node(&arena, n, o), Some(at));
    }
}
