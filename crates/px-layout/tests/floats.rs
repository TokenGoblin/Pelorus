#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

//! What floats, and what is beside it in other boxes of the same formatting context
//! (CSS 2.1 section 9.5). 10 px to a letter and to a line.

use std::collections::BTreeMap;

use px_layout::fragment::{FragmentKind, FragmentTree};
use px_layout::geom::px;

type Rect = (i32, i32, i32, i32);

/// The boxes of elements with an `id`, and the lines, in px of a body 300 wide.
fn lay(body: &str) -> (BTreeMap<String, Rect>, Vec<Rect>) {
    let css = "html, body, div, p { display: block; margin: 0; padding: 0 } \
        head { display: none } html { font: 10px/10px Ahem } body { width: 300px } \
        i { float: left; width: 100px; height: 25px } u { float: right; width: 60px; height: 15px } \
        .o { overflow: hidden } .c { clear: both } \
        table { display: table; border-spacing: 0 } tr { display: table-row } \
        td { display: table-cell; padding: 0 }";
    let dom = px_dom::parse(&format!("<!doctype html><body>{body}"));
    let quirks = px_css::engine::quirks_mode_of(&dom);
    let mut arena = dom.arena;
    let mut engine = px_css::engine::StyleEngine::new(800.0, 600.0, quirks);
    engine.add_author_stylesheet(css, "https://example.invalid/a.css");
    let root = engine.style_document(&mut arena).unwrap();
    let tree: FragmentTree = px_layout::block::layout_document(&arena, &root, px(800)).unwrap();
    let mut boxes = BTreeMap::new();
    let mut lines = Vec::new();
    for (_, id) in tree.in_layout_order() {
        let f = tree.get(id).unwrap();
        let n = |a: app_units::Au| a.0 / 60;
        let rect = (
            n(f.inline_offset),
            n(f.block_offset),
            n(f.size.inline),
            n(f.size.block),
        );
        if f.kind == FragmentKind::Line {
            lines.push(rect);
        } else if let Some(name) = f.node.and_then(|n| arena.attribute(n, "id")) {
            boxes.insert(name.to_owned(), rect);
        }
    }
    (boxes, lines)
}

/// A button is a context of its own whatever its `display`, and its words are in it.
#[test]
fn a_button_stands_beside_what_floats() {
    let button = "<button id=b style='display: block; padding: 0'>bbbb</button>";
    let (boxes, lines) = lay(&format!("<i></i>{button}"));
    assert_eq!((boxes["b"], lines[0]), ((100, 0, 40, 10), (100, 0, 40, 10)));
}

/// Where the lines start, and how far down.
fn starts(body: &str) -> Vec<(i32, i32)> {
    lay(body).1.iter().map(|l| (l.0, l.1)).collect()
}

#[test]
fn the_lines_of_a_paragraph_go_around_a_picture_before_it() {
    let text = "aaaaaaaaaaaaaaa bbbbbbbbbbbbbbb ccccccccccccccc ddddddddddddddd";
    let (boxes, lines) = lay(&format!("<i></i><p id=p>{text}</p>"));
    // Its box is under the picture, and only its lines are not.
    assert_eq!(boxes["p"], (0, 0, 300, 40));
    let at: Vec<_> = lines.iter().map(|l| (l.0, l.1)).collect();
    assert_eq!(at, [(100, 0), (100, 10), (100, 20), (0, 30)]);
    // The picture may be in a box of its own, and the text deeper in others.
    let nested = format!("<div><div><i></i></div></div><div><div><p>{text}</p></div></div>");
    assert_eq!(starts(&nested), at);
}

#[test]
fn a_box_with_room_around_its_text_counts_from_there() {
    let inside =
        "<i></i><div style='margin-left: 30px; padding: 5px 0 0 20px'>aaa<br>bbb<br>ccc</div>";
    assert_eq!(starts(inside), [(100, 5), (100, 15), (50, 25)]);
}

#[test]
fn what_floats_in_a_box_and_hangs_out_of_it_is_beside_what_follows() {
    let (boxes, lines) = lay(
        "<div id=a><i></i></div><div id=b>text<i id=second></i></div><div id=c class=c>below</div>",
    );
    assert_eq!(boxes["a"], (0, 0, 300, 0));
    assert_eq!(boxes["second"], (100, 0, 100, 25));
    assert_eq!(boxes["c"].1, 25);
    assert_eq!(lines[0].0, 200);
    // One that contains its own does not let them out.
    let (boxes, _) = lay("<div class=o id=a><i></i></div><div>text</div><i id=second></i>");
    assert_eq!((boxes["a"].3, boxes["second"]), (25, (0, 35, 100, 25)));
}

#[test]
fn later_floats_are_no_higher_than_earlier_ones() {
    let (boxes, _) = lay("<i></i><i style='width: 250px' id=wide></i><div><u id=u></u></div>");
    assert_eq!(boxes["wide"].1, 25);
    assert_eq!(boxes["u"], (240, 50, 60, 15));
}

#[test]
fn a_context_of_its_own_stands_beside_or_below() {
    let (boxes, _) = lay("<i></i><u></u><div class=o id=a>text</div>");
    assert_eq!(boxes["a"], (100, 0, 140, 10));
    // Where it is only as wide as it says, it stands where it fits.
    let (boxes, _) = lay("<i></i><u></u><div class=o id=a style='width: 170px'>text</div>");
    assert_eq!(boxes["a"], (100, 15, 170, 10));
    let (boxes, _) = lay("<i></i><div class=o id=a style='width: 250px'>text</div>");
    assert_eq!(boxes["a"], (0, 25, 250, 10));
    // Nothing in it can be broken, so it needs more than there is.
    let long = "a".repeat(25);
    let (boxes, _) = lay(&format!("<i></i><div class=o id=a>{long}</div>"));
    assert_eq!(boxes["a"], (0, 25, 300, 10));
    // Auto margins share the room that is left.
    let (boxes, _) =
        lay("<i></i><div class=o id=a style='width: 100px; margin: 0 auto'>text</div>");
    assert_eq!(boxes["a"], (150, 0, 100, 10));
}

#[test]
fn so_do_flex_containers_tables_and_grids() {
    for (style, want) in [
        ("display: flex", (100, 0, 200, 10)),
        ("display: grid", (100, 0, 200, 10)),
        ("display: table", (100, 0, 40, 10)),
    ] {
        let (boxes, _) = lay(&format!("<i></i><div id=a style='{style}'>text</div>"));
        assert_eq!(boxes["a"], want, "{style}");
    }
}

#[test]
fn a_positioned_box_that_got_taller_holds_what_is_in_it_again() {
    // Four lines without the picture, and five with it.
    let (boxes, _) = lay("<i style='width: 250px; height: 10px'></i>\
         <div id=p style='position: relative'>aaaaaaaaaa bbbbbbbbbb cccccccccc\
         <div id=a style='position: absolute; top: 0; bottom: 0; right: 0; width: 5px'>\
         <div id=in style='height: 100%'></div></div></div>");
    assert_eq!(boxes["p"].3, 30);
    assert_eq!(boxes["a"], (295, 0, 5, 30));
    assert_eq!(boxes["in"].3, 30);
}

/// Boxes in boxes, each with a float: a box is done again for each that is around it, and not
/// for each way that they could be combined. Without that this has no end.
#[test]
fn deep_ones_take_no_longer_than_they_have_to() {
    let deep = |class: &str, float: &str, n: usize| {
        let open = format!("<div class={class}><i style='{float}'></i><div>").repeat(n);
        lay(&format!("{open}text{}", "</div></div>".repeat(n))).1[0]
    };
    assert_eq!(deep("a", "width: 1px", 60).0, 60);
    // Those that contain what floats in them, as in a long thread of replies.
    assert_eq!(deep("o", "width: 1px", 60).0, 60);
    // Each of these is another part of what is left, so none can be foreseen.
    assert!(deep("o", "width: 1%", 60).0 > 60);
}
