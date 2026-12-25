#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

//! How wide a box is that takes the width of what floats in it.

use px_layout::fragment::FragmentKind;
use px_layout::geom::px;

/// The width of `x`, an inline-block, 10 px to a letter.
#[track_caller]
fn wide(inside: &str, want: i32) {
    let html = format!("<!doctype html><body><b id=x>{inside}</b>");
    let css = "html, body, div { display: block; margin: 0 } head { display: none } \
        html { font: 10px/10px Ahem } #x { display: inline-block; font-weight: normal } \
        i { float: left; font-style: normal } u { float: right; text-decoration: none } \
        .f { display: flex } .c { clear: both } .l { clear: left } .o { overflow: hidden }";
    let dom = px_dom::parse(&html);
    let quirks = px_css::engine::quirks_mode_of(&dom);
    let mut arena = dom.arena;
    let mut engine = px_css::engine::StyleEngine::new(800.0, 600.0, quirks);
    engine.add_author_stylesheet(css, "https://example.invalid/a.css");
    let root = engine.style_document(&mut arena).unwrap();
    let tree = px_layout::block::layout_document(&arena, &root, px(800)).unwrap();
    let x = arena
        .descendants(arena.document())
        .find(|n| arena.attribute(*n, "id") == Some("x"));
    let mut left: Vec<_> = tree.root().into_iter().collect();
    let mut of = None;
    while let Some(id) = left.pop() {
        left.extend(tree.children(id));
        let f = tree.get(id).unwrap();
        if f.node == x && f.kind != FragmentKind::Line {
            of = Some(f.size.inline);
        }
    }
    assert_eq!(of, Some(px(want)), "{inside}");
}

#[test]
fn what_floats_is_beside_what_is_around_it() {
    wide("<i>abc</i><i>de</i>", 50);
    wide("<i>abc</i><u>de</u>", 50);
    wide("<i>abc</i> text <i>de</i>", 90);
    wide("text<u>abc</u>", 70);
    wide("<i>abc</i><i class=c>de</i>", 30);
    wide("<i>abc</i><u>xy</u><i class=l>de</i>", 50);
    // The lines of a block flow around it, so it takes more room, unless it says how wide it
    // is; one with an inside of its own is beside it.
    wide("<i>abc</i><div>abcde</div>", 80);
    wide("<i>abc</i><div style='width: 50px'>abcde</div>", 50);
    wide("<i>abc</i><div class=o>abcde</div>", 80);
    wide("<i>abc</i><div class='o c'>abcde</div>", 50);
    wide("<div class=f><i>abc</i>x<i>de</i></div>", 60);
    wide("<div>abcdef</div><i>abc</i><i>abc</i>", 60);
}
