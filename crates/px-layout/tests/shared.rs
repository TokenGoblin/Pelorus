//! What the web platform tests found that the tests here had missed.
//!
//! Every expected number is worked out by hand from the section named above its test.
//! The page is `html > body`, both with no margin and 800px wide; the font is Ahem at 10px.

use px_layout::block::layout_document;

const BASE: &str = "html, body, div { display: block; margin: 0; padding: 0 } \
     * { font: 10px/10px Ahem } b { display: block } .f { display: flex } .g { display: grid }";

/// The box of the element named `x`: left, top, width and height, in pixels.
fn at(body: &str) -> (i32, i32, i32, i32) {
    let dom = px_dom::parse(&format!("<!DOCTYPE html>{body}"));
    let arena = dom.arena;
    let quirks = px_css::engine::quirks_mode_of(&px_dom::parse("<!DOCTYPE html>"));
    let mut engine = px_css::engine::StyleEngine::new(800.0, 600.0, quirks);
    engine.add_author_stylesheet(BASE, "https://example.invalid/a.css");
    let root = engine.style_root_for(&arena);
    engine.resolve(&arena, &root).expect("a root element");
    let tree = layout_document(&arena, &root, px_layout::geom::px(800)).expect("a page");
    let named = |f: &px_layout::fragment::Fragment| {
        let attrs = f.node.and_then(|n| arena.get(n)).and_then(|n| n.attrs());
        attrs.is_some_and(|a| a.iter().any(|a| &*a.name.local == "id" && &*a.value == "x"))
    };
    let order = tree.in_layout_order();
    let mut all = order.iter().filter_map(|(_, f)| tree.get(*f));
    let f = all.find(|f| named(f)).expect("a box named x");
    let px = |v: app_units::Au| v.0 / 60;
    (
        px(f.inline_offset),
        px(f.block_offset),
        px(f.size.inline),
        px(f.size.block),
    )
}

/// css-flexbox-1 section 9.8: how tall an item is that is stretched or grows may be counted
/// on, also by what is moved by a share of it (CSS 2.1 section 9.4.3).
#[test]
fn a_share_of_the_height_of_an_item() {
    let x = "<b id=x style='position:relative;top:50%;width:20px;height:20px'></b>";
    let of = |outer: &str, item: &str| {
        at(&format!(
            "<div class=f style='{outer}'><div style='{item}'>{x}</div></div>"
        ))
        .1
    };
    assert_eq!(of("height:200px", ""), 100);
    assert_eq!(of("height:200px", "align-self:flex-start"), 0);
    assert_eq!(of("height:200px;flex-direction:column", "flex-grow:1"), 100);
    assert_eq!(of("flex-direction:column", "flex-grow:1"), 0);
    let grid = |item: &str| {
        at(&format!(
            "<div class=g style='grid:80px/100px'><div style='{item}'>{x}</div></div>"
        ))
        .1
    };
    assert_eq!(grid(""), 40);
    assert_eq!(grid("align-self:start"), 0);
    // Of its area, where it is an item itself (css-grid-1 section 6).
    assert_eq!(
        at(&format!("<div class=g style='grid:80px/100px'>{x}</div>")).1,
        40
    );
}

/// css-align-3 section 4.4: the last of them ends where the room does, whatever is lost by
/// rounding.
#[test]
fn nothing_is_lost_between_items() {
    let of = |how: &str| {
        let items = "<b style='width:5px;height:5px'></b>".repeat(7);
        let page = format!(
            "<div class=f style='width:40.1px;{how}'>{items}\
             <b id=x style='width:5px;height:5px'></b></div>"
        );
        let dom = px_dom::parse(&page);
        let arena = dom.arena;
        let quirks = px_css::engine::quirks_mode_of(&px_dom::parse("<!DOCTYPE html>"));
        let mut engine = px_css::engine::StyleEngine::new(800.0, 600.0, quirks);
        engine.add_author_stylesheet(BASE, "https://example.invalid/a.css");
        let root = engine.style_root_for(&arena);
        engine.resolve(&arena, &root).expect("a root element");
        let tree = layout_document(&arena, &root, px_layout::geom::px(800)).expect("a page");
        let last = tree.in_layout_order().last().expect("an item").1;
        let f = tree.get(last).expect("an item");
        (f.inline_offset + f.size.inline).0
    };
    // 40.1px are 2406 sixtieths.
    assert_eq!(of("justify-content:space-between"), 2406);
    assert_eq!(of("justify-content:flex-end"), 2406);
}

/// css-align-3 section 6.2: `normal` is not what the container says for its items.
#[test]
fn normal_is_stretched_in_a_row() {
    let of = |own: &str| {
        let item = format!("<b id=x style='width:9px;{own}'>x</b>");
        at(&format!(
            "<div class=f style='height:50px;align-items:center'>{item}</div>"
        ))
    };
    assert_eq!(of(""), (0, 20, 9, 10));
    assert_eq!(of("align-self:normal"), (0, 0, 9, 50));
    assert_eq!(
        of("align-self:normal;position:absolute;height:10px"),
        (0, 0, 9, 10)
    );
}

/// css-flexbox-1 section 4.5: it goes by the main axis whether an item may be smaller than
/// what is in it, and a share of a height that is not known is no `auto`.
#[test]
fn how_small_an_item_may_be() {
    let row = |own: &str| {
        at(&format!(
            "<div class=f style='width:0'><div id=x style='{own}'><b style='width:90px'>x</b></div></div>"
        ))
        .2
    };
    assert_eq!(row(""), 90);
    assert_eq!(row("overflow:hidden"), 0);
    assert_eq!(row("overflow-x:hidden;overflow-y:clip"), 0);
    let column = |own: &str| {
        at(&format!(
            "<div class=f style='flex-direction:column;max-height:0'>\
             <div id=x style='{own}'>x</div></div>"
        ))
        .3
    };
    assert_eq!(column(""), 10);
    assert_eq!(column("min-height:100%"), 0);
}

/// HTML section 15.5: an `<input>` that is a button is not squeezed below its words.
#[test]
fn a_button_keeps_its_words() {
    let of = |kind: &str| {
        let page = format!(
            "<div class=f style='width:300px'><b style='flex:0 0 200px'></b>\
             <input id=x type={kind} value=XXXXXXXXXXXXXX style='width:100%;border:0;padding:0'></div>"
        );
        let dom = px_dom::parse(&page);
        let arena = dom.arena;
        let quirks = px_css::engine::quirks_mode_of(&px_dom::parse("<!DOCTYPE html>"));
        let mut engine = px_css::engine::StyleEngine::new(800.0, 600.0, quirks);
        engine.add_author_stylesheet(BASE, "https://example.invalid/a.css");
        let root = engine.style_root_for(&arena);
        engine.resolve(&arena, &root).expect("a root element");
        let forms = px_dom::form::Forms::read(&arena);
        let naturals = px_layout::control::naturals(&forms);
        let tree = px_layout::replaced::layout_document_with_controls(
            &arena,
            &root,
            px_layout::geom::px(800),
            None,
            &std::collections::BTreeMap::new(),
            &std::collections::BTreeSet::new(),
            naturals,
        )
        .expect("a page");
        let last = tree.in_layout_order().last().expect("an item").1;
        tree.get(last).expect("an item").size.inline.0 / 60
    };
    assert_eq!(of("text"), 100);
    assert_eq!(of("submit"), 140);
    assert_eq!(of("button"), 140);
}

/// css-grid-1 sections 6 and 12.5: shares of a padding are of the area, and come on top of
/// what is in the item.
#[test]
fn a_share_of_padding_in_a_grid() {
    let of = |own: &str| {
        at(&format!(
            "<div class=g style='width:500px;grid-template-columns:100px;justify-items:start'>\
             <div id=x style='{own}'>X</div></div>"
        ))
    };
    assert_eq!(of("padding-left:50%"), (0, 0, 60, 10));
    assert_eq!(of("padding-top:50%"), (0, 0, 10, 60));
    assert_eq!(of("margin-left:50%"), (50, 0, 10, 10));
}

/// css-grid-1 section 7.2.3.2: as many as `min-width` asks for, or `max-width` lets there be.
#[test]
fn tracks_repeat_by_the_bounds() {
    let of = |own: &str| {
        at(&format!(
            "<div class=g style='position:relative;float:left;{own};\
             grid:repeat(auto-fill,50px)/repeat(auto-fill,100px)'>\
             <b id=x style='grid-area:-2/-2'></b></div>"
        ))
    };
    assert_eq!(of("min-width:300px;min-height:200px").0, 200);
    assert_eq!(of("min-width:300px;min-height:200px").1, 150);
    assert_eq!(of("max-width:350px").0, 200);
    assert_eq!(of("max-height:120px").1, 50);
}

/// css-align-3 section 5.1.1: the content of any block goes where `align-content` says, and
/// what floats in it stays in it.
#[test]
fn the_content_of_a_block_is_aligned() {
    let of = |own: &str| {
        at(&format!(
            "<div style='height:50px;{own}'><b id=x style='margin-top:4px;height:10px'></b></div>"
        ))
        .1
    };
    // Its margin is the block's own, unless that holds what is in it.
    assert_eq!(of(""), 4);
    assert_eq!(of("align-content:start"), 4);
    assert_eq!(of("align-content:center"), 22);
    assert_eq!(of("align-content:end"), 40);
    let high = |own: &str| {
        at(&format!(
            "<div style='height:5px;{own}'><b id=x style='height:15px'></b></div>"
        ))
        .1
    };
    assert_eq!(high("align-content:center"), -5);
    assert_eq!(high("align-content:safe center"), 0);
    assert_eq!(high("align-content:center;overflow:hidden"), 0);
    let held =
        at("<div id=x style='align-content:start'><b style='float:left;height:9px'></b></div>");
    assert_eq!(held.3, 9);
}

/// css-contain-2 sections 3.1, 3.2 and 3.4.
#[test]
fn what_contain_does() {
    let size = |own: &str| {
        let b = at(&format!(
            "<div style='float:left' id=x><div style='{own}'>XX</div></div>"
        ));
        (b.2, b.3)
    };
    assert_eq!(size(""), (20, 10));
    assert_eq!(size("contain:size"), (0, 0));
    assert_eq!(size("contain:strict;width:30px"), (30, 0));
    assert_eq!(size("contain:inline-size"), (0, 10));
    let holds = |own: &str| {
        at(&format!(
            "<div style='margin-left:50px;{own}'><b id=x style='position:fixed;left:7px'>x</b></div>"
        ))
        .0
    };
    assert_eq!(holds(""), 7);
    assert_eq!(holds("contain:paint"), 57);
    assert_eq!(holds("contain:layout"), 57);
    assert_eq!(holds("contain:size;height:9px"), 7);
}

/// CSS 2.1 section 10.8.1: `vertical-align` moves the whole of an inline box, its lower edge too.
#[test]
fn a_raised_part_of_a_line_is_no_taller() {
    let of = |raise: &str| {
        at(&format!(
            "<div>a<i id=x style='background:red;vertical-align:{raise}'>b</i></div>"
        ))
    };
    assert_eq!(of("0"), (10, 0, 10, 10));
    assert_eq!(of("4px"), (10, 0, 10, 10));
    assert_eq!(of("-4px"), (10, 4, 10, 10));
}
