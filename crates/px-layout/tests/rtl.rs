//! What is read from the right begins there: blocks, tables, lists, and what is placed.
//!
//! Every expected number is worked out by hand from the section named above its test.
//! The page is `html > body`, both with no margin and 800px wide; the font is Ahem at 5px.

use px_layout::block::layout_document;

const BASE: &str = "html, body, div { display: block; margin: 0; padding: 0 } \
     * { font: 5px/20px Ahem } body, .r { direction: rtl } .l { direction: ltr } \
     table { display: table; border-spacing: 0 } tr { display: table-row } \
     tbody { display: table-row-group } td { display: table-cell; padding: 0 }";

/// Where the element named `x` begins, from the left, and how wide it is, in pixels.
fn at(body: &str, css: &str) -> (i32, i32) {
    let dom = px_dom::parse(&format!("<!DOCTYPE html>{body}"));
    let quirks = px_css::engine::quirks_mode_of(&dom);
    let arena = dom.arena;
    let mut engine = px_css::engine::StyleEngine::new(800.0, 600.0, quirks);
    engine.add_author_stylesheet(&format!("{BASE} {css}"), "https://example.invalid/a.css");
    let root = engine.style_root_for(&arena);
    engine.resolve(&arena, &root).expect("a root element");
    let tree = layout_document(&arena, &root, px_layout::geom::px(800)).expect("a page");
    let named = |f: &px_layout::fragment::Fragment| {
        let attrs = f.node.and_then(|n| arena.get(n)).and_then(|n| n.attrs());
        attrs.is_some_and(|a| a.iter().any(|a| &*a.name.local == "id" && &*a.value == "x"))
    };
    let order = tree.in_layout_order();
    let f = order
        .iter()
        .filter_map(|(_, f)| tree.get(*f))
        .find(|f| named(f));
    let f = f.expect("a box named x");
    (f.inline_offset.0 / 60, f.size.inline.0 / 60)
}

/// CSS 2.1, section 10.3.3: where nothing is `auto`, the margin on the left gives way.
#[test]
fn rtl_a_block_goes_to_the_right() {
    let x = "<div id=x>a</div>";
    assert_eq!(at(x, "#x { width: 300px }"), (500, 300));
    assert_eq!(at(x, "#x { max-width: 300px }"), (500, 300));
    assert_eq!(
        at(x, "#x { width: 300px; margin: 0 20px 0 70px }"),
        (480, 300)
    );
    // As wide as it is let: both margins hold.
    assert_eq!(at(x, "#x { margin: 0 20px 0 70px }"), (70, 710));
    // Wider than its container, it sticks out where one reads to.
    assert_eq!(at(x, "#x { width: 900px }"), (-100, 900));
    assert_eq!(at(x, "#x { width: 900px; margin: 0 auto }"), (-100, 900));
}

#[test]
fn rtl_auto_margins_say_where_a_block_goes() {
    let x = "<div id=x>a</div>";
    assert_eq!(at(x, "#x { width: 300px; margin: 0 auto }"), (250, 300));
    assert_eq!(at(x, "#x { width: 300px; margin-right: auto }"), (0, 300));
    assert_eq!(at(x, "#x { width: 300px; margin-left: auto }"), (500, 300));
}

/// It is the container's direction that counts, not the block's.
#[test]
fn rtl_is_what_the_container_is_read_in() {
    let css = "#x { width: 300px }";
    assert_eq!(at("<div id=x class=l>a</div>", css), (500, 300));
    assert_eq!(
        at("<div class=l><div id=x class=r>a</div></div>", css),
        (0, 300)
    );
}

/// Sections 9.4.3 and 10.3.7: of `left` and `right`, the side that one reads from counts.
#[test]
fn rtl_right_counts_before_left() {
    let x = "<div class=c><div id=x>a</div></div>";
    let c = ".c { position: relative; width: 400px } #x { width: 100px; left: 10px; right: 30px;";
    // The container is from 400 to 800.
    assert_eq!(at(x, &format!("{c} position: absolute }}")), (670, 100));
    assert_eq!(at(x, &format!("{c} position: relative }}")), (670, 100));
    assert_eq!(
        at(x, &format!("{c} right: auto; position: absolute }}")),
        (410, 100)
    );
    assert_eq!(
        at(x, &format!("{c} right: auto; position: relative }}")),
        (710, 100)
    );
    // Read from the left, it is `left`.
    let l = "<div class='c l'><div id=x class=r>a</div></div>";
    assert_eq!(at(l, &format!("{c} position: absolute }}")), (410, 100));
    assert_eq!(at(l, &format!("{c} position: relative }}")), (410, 100));
}

#[test]
fn rtl_a_table_goes_to_the_right_too() {
    let x = "<table id=x><tr><td>a</table>";
    assert_eq!(at(x, "#x { width: 300px }"), (500, 300));
    assert_eq!(at(x, "#x { width: 300px; margin: 0 auto }"), (250, 300));
    assert_eq!(at(x, "#x { width: 900px }"), (-100, 900));
}

/// css-align-3, section 6: where a box begins is where what contains it is read from.
#[test]
fn rtl_a_box_out_of_the_flow_leans_to_the_right() {
    let x = "<div class=c><div id=x class=l>a</div></div>";
    let at = |css: &str| {
        let base = ".c { position: relative; width: 400px; height: 50px } \
                    #x { position: absolute; inset: 0 10px 0 20px; width: 100px; ";
        at(x, &format!("{base} {css} }}")).0
    };
    assert_eq!(at("justify-self: start"), 800 - 10 - 100);
    assert_eq!(at("justify-self: self-start"), 400 + 20);
    assert_eq!(at("justify-self: end"), 400 + 20);
    assert_eq!(at("justify-self: center"), 400 + 20 + (400 - 30 - 100) / 2);
}
