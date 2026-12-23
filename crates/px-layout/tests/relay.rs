//! What is inside a box whose height was decided from outside: `px_layout::relay`.
//!
//! Every number was worked out by hand from the rule the test names. A line is 20px and
//! a letter 5px wide.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use px_layout::block::layout_document_in;
use px_layout::geom::px;

const BASE: &str = "html, body, div { display: block; margin: 0; padding: 0 } \
     * { font: 5px/20px Ahem }";

/// The top and height, in pixels, of each of `ids`.
fn tops(css: &str, body: &str, ids: &[&str]) -> Vec<(i32, i32)> {
    let dom = px_dom::parse(&format!("<!DOCTYPE html><html><body>{body}</body></html>"));
    let quirks = px_css::engine::quirks_mode_of(&dom);
    let arena = dom.arena;
    let mut engine = px_css::engine::StyleEngine::new(800.0, 600.0, quirks);
    engine.add_author_stylesheet(&format!("{BASE} {css}"), "https://example.invalid/a.css");
    let root = engine.style_root_for(&arena);
    engine.resolve(&arena, &root).expect("a root element");
    let tree = layout_document_in(&arena, &root, px(800), Some(px(600))).expect("a tree");
    ids.iter()
        .map(|id| {
            let found: Vec<_> = tree
                .in_layout_order()
                .into_iter()
                .filter_map(|(_, f)| tree.get(f))
                .filter(|f| {
                    f.node
                        .and_then(|n| arena.get(n)?.attribute("id"))
                        .is_some_and(|v| v == *id)
                })
                .collect();
            assert_eq!(found.len(), 1, "one box for {id}");
            (found[0].block_offset.0 / 60, found[0].size.block.0 / 60)
        })
        .collect()
}

const CARD: &str = ".row { display: flex } .grid { display: grid; grid-template-columns: 1fr 1fr } \
     .card { display: flex; flex-direction: column; flex: 1 } .buy { margin-top: auto; height: 10px } \
     .tall { height: 60px } .low { height: 20px }";

/// Cards in a row are as tall as the tallest, and what is pushed to the bottom of one is
/// at the bottom (css-flexbox-1 section 9.4 step 11).
#[test]
fn what_is_at_the_bottom_of_a_stretched_card_is_at_its_bottom() {
    for way in ["row", "grid"] {
        let body = format!(
            "<div class={way}><div class=card id=a><div class=tall></div><div class=buy id=x></div></div>\
             <div class=card id=b><div class=low></div><div class=buy id=y></div></div></div>"
        );
        assert_eq!(
            tops(CARD, &body, &["a", "x", "b", "y"]),
            [(0, 70), (60, 10), (0, 70), (60, 10)],
            "{way}"
        );
    }
}

/// And so however many containers are in between.
#[test]
fn a_height_goes_down_through_nested_containers() {
    let body = "<div class=grid><div class=tall></div><div class=row id=a><div class=card id=b>\
         <div class=row style='flex: 1' id=c><div class=card><div class=buy id=x></div></div></div>\
         </div></div></div>";
    assert_eq!(
        tops(CARD, body, &["a", "b", "c", "x"]),
        [(0, 60), (0, 60), (0, 60), (50, 10)]
    );
}

/// A share of what is left is a height too: a page with a bar on top and the rest under it.
#[test]
fn a_flexed_height_is_what_is_inside_laid_out_against() {
    let css = "#p { display: flex; flex-direction: column; height: 300px } #bar { height: 50px } \
         #main { flex: 1; display: flex; align-items: center } #i { height: 20px; width: 9px }";
    let body = "<div id=p><div id=bar></div><div id=main><div id=i></div></div></div>";
    assert_eq!(tops(css, body, &["main", "i"]), [(50, 250), (165, 20)]);
    let css = css.replace("#p { display", "#p { min-height: 100vh; display");
    let css = css.replace("height: 300px", "");
    assert_eq!(tops(&css, body, &["main", "i"]), [(50, 550), (315, 20)]);
}

/// A percentage of a stretched item is of its stretched height, and what an item is given
/// does not depend on it (section 9.8).
#[test]
fn a_percentage_of_a_stretched_item() {
    let body = "<div class=row><div class=tall></div><div id=a><div id=b style='height: 100%'>\
         <div id=c style='height: 50%'></div></div></div></div>";
    assert_eq!(
        tops(CARD, body, &["a", "b", "c"]),
        [(0, 60), (0, 60), (0, 30)]
    );
    // Not of one that is as tall as it is because of what is in it.
    let body = "<div class=row style='align-items: center'><div class=tall></div>\
         <div id=a>x<div id=b style='height: 100%'></div></div></div>";
    assert_eq!(tops(CARD, body, &["a", "b"]), [(20, 20), (40, 0)]);
    let body = "<div class=grid><div class=tall></div><div id=a><div id=b style='height: 100%'></div></div></div>";
    assert_eq!(tops(CARD, body, &["a", "b"]), [(0, 60), (0, 60)]);
}

/// What covers a box puts its own content where the box is (section 10.6.4), when that
/// is as tall as its content, and when it was stretched.
#[test]
fn what_covers_a_box_is_laid_out_as_tall_as_the_box() {
    let css = format!(
        "{CARD} .over {{ position: absolute; top: 0; bottom: 0; left: 0; right: 0; display: flex; align-items: center }} \
         .dot {{ height: 20px; width: 9px }} .at {{ position: relative }}"
    );
    let over = "<div class=over id=o><div class=dot id=x></div></div>";
    let body =
        format!("<div class=low></div><div class=at><div><div class=tall></div>{over}</div></div>");
    assert_eq!(tops(&css, &body, &["o", "x"]), [(20, 60), (40, 20)]);
    let body = format!("<div class=row><div class=tall></div><div class=at>{over}</div></div>");
    assert_eq!(tops(&css, &body, &["o", "x"]), [(0, 60), (20, 20)]);
    let fixed = over.replace("class=over", "class=over style='position: fixed'");
    assert_eq!(tops(&css, &fixed, &["o", "x"]), [(0, 600), (290, 20)]);
    let half = over.replace("class=over", "class=over style='bottom: auto; height: 50%'");
    let body = format!("<div class=at><div class=tall></div>{half}</div>");
    assert_eq!(tops(&css, &body, &["o", "x"]), [(0, 30), (5, 20)]);
}

/// A box in many others that are each stretched is not laid out twice for every one.
#[test]
fn many_stretched_boxes_in_one_another_take_no_longer_than_they_are_many() {
    let mut body = "<div class=buy id=x></div>".to_string();
    for i in 0..60 {
        let way = if i % 2 == 0 { "row" } else { "grid" };
        body = format!(
            "<div class={way} style='flex: 1'><div class=card>{body}</div><div style='height: {}px'></div></div>",
            20 + i
        );
    }
    let start = std::time::Instant::now();
    assert_eq!(tops(CARD, &body, &["x"]), [(69, 10)]);
    assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
}
