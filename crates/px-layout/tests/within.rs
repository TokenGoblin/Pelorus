#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

//! What is out of the flow in an inline element that is positioned (CSS 2.1, section 10.1),
//! and empty inline elements that make a line (section 9.4.2). Ahem is as wide as it is tall:
//! a letter here is 10 pixels each way, on a line of 20.

use px_layout::block::layout_document;
use px_layout::geom::px;

type Box4 = (i32, i32, i32, i32);

const CSS: &str = "html, body, div, p { display: block; margin: 0 } \
     body { font: 10px/20px Ahem } .r { position: relative } .f { float: right } \
     .b { position: absolute; width: 4px; height: 6px } .ib { display: inline-block } \
     .all { position: absolute; top: 0; left: 0; right: 0; bottom: 0 } \
     .tip { position: absolute; display: block } .tip2 { inset: auto } \
     table { display: table; border-spacing: 0 } tr { display: table-row } \
     tbody { display: table-row-group } \
     td { display: table-cell; padding: 0; width: 50px; height: 30px }";

/// Where each `<i>` is, in the order of the page.
fn marks(body: &str) -> Vec<Box4> {
    of(body, "i")
}

fn of(body: &str, name: &str) -> Vec<Box4> {
    let dom = px_dom::parse(&format!("<!doctype html><body>{body}"));
    let quirks = px_css::engine::quirks_mode_of(&dom);
    let mut engine = px_css::engine::StyleEngine::new(400.0, 300.0, quirks);
    engine.add_author_stylesheet(CSS, "https://example.invalid/a.css");
    let root = engine.style_root_for(&dom.arena);
    engine.resolve(&dom.arena, &root).expect("a root element");
    let tree = layout_document(&dom.arena, &root, px(400)).expect("a page");
    let mut out = Vec::new();
    for (_, id) in tree.in_layout_order() {
        let f = tree.get(id).unwrap();
        let named = f.node.and_then(|n| dom.arena.get(n)?.element_name());
        if named.is_some_and(|q| q.local.as_ref() == name) {
            let n = |a: app_units::Au| a.0 / 60;
            out.push((
                n(f.inline_offset),
                n(f.block_offset),
                n(f.size.inline),
                n(f.size.block),
            ));
        }
    }
    out
}

const BADGE: &str = "<i class=b style='top: -5px; right: -2px'></i>";

#[test]
fn a_badge_is_at_the_corner_of_its_link() {
    // The letters begin half of what a line has too much below the top of it.
    let got = marks(&format!("<div>aa <a class=r>bbb{BADGE}</a> cc</div>"));
    assert_eq!(got, [(58, 0, 4, 6)]);
    // Also from a float, an inline-block and a flex container inside.
    let got = marks(&format!(
        "<div>aa <a class=r>bbb<b class=f>x{BADGE}</b></a> cc</div>"
    ));
    assert_eq!(got, [(58, 0, 4, 6)]);
    let got = marks(&format!(
        "<div>aa <a class=r>b<b class=ib>c{BADGE}</b>d</a> cc</div>"
    ));
    assert_eq!(got, [(58, 0, 4, 6)]);
    // One that is a box itself comes first.
    let got = marks(&format!(
        "<div>aa <a class=r>b<b class='ib r'>c{BADGE}</b>d</a> cc</div>"
    ));
    assert_eq!(got, [(48, -5, 4, 6)]);
}

#[test]
fn what_covers_a_link_is_as_large() {
    let all = "<i class=all></i>";
    let got = marks(&format!(
        "<div>aa <a class=r style='padding: 3px 7px'>bbb{all}</a></div>"
    ));
    assert_eq!(got, [(30, 2, 44, 16)]);
    // Without its border.
    let got = marks(&format!(
        "<div><a class=r style='border: 2px solid'>bbb{all}</a></div>"
    ));
    assert_eq!(got, [(2, 5, 30, 10)]);
    // From the start of the first line to the end of the last.
    let got = marks(&format!(
        "<div style='width: 50px'>aa <a class=r>bb bbb{all}</a></div>"
    ));
    assert_eq!(got, [(30, 5, 0, 30)]);
}

#[test]
fn an_empty_link_is_where_it_stands() {
    let menu = "<i class=b style='top: 100%; left: 0'></i>";
    let got = marks(&format!("<div>aa <a class=r>{menu}</a>bb</div>"));
    assert_eq!(got, [(30, 15, 4, 6)]);
    let got = marks(&format!("<div>aa<a class=r>{menu}</a></div>"));
    assert_eq!(got, [(20, 15, 4, 6)]);
}

#[test]
fn a_card_that_is_a_link_holds_its_badge() {
    let card = format!("<p style='height: 30px; margin: 0 10px'>x{BADGE}</p>");
    let got = marks(&format!(
        "<div style='width: 200px; padding-left: 5px'><a class=r>{card}</a></div>"
    ));
    assert_eq!(got, [(203, -5, 4, 6)]);
}

#[test]
fn an_empty_element_with_a_side_makes_a_line() {
    let icon = "<a style='padding: 0 8px; border: 1px solid'></a>";
    // It is there, wherever it is.
    let there = |body: String| of(&body, "a");
    assert_eq!(there(format!("<div>{icon}</div>")), [(0, 4, 18, 12)]);
    assert_eq!(there(format!("<div>aa{icon}</div>")), [(20, 4, 18, 12)]);
    assert_eq!(there(format!("<div>aa{icon}b</div>")), [(20, 4, 18, 12)]);
    // And the box around is as tall as a line, or as nothing without.
    let tall = |body: &str| of(body, "div")[0].3;
    assert_eq!(tall(&format!("<div> {icon} </div>")), 20);
    assert_eq!(tall("<div> <a></a> </div>"), 0);
    assert_eq!(tall("<div> <a style='padding: 5px 0'></a> </div>"), 0);
    // What is before it may end a line, and it stands on the next then.
    let got = there(format!("<div style='width: 30px'>aa {icon}</div>"));
    assert_eq!(got, [(0, 24, 18, 12)]);
}

const TIP: &str = "<i class=tip>aaa bbb ccc</i>";

/// CSS 2.1 section 10.3.7, css-position-3 section 4: what does not say where it is has the
/// room from where it would be to the end of what contains it.
#[test]
fn a_tip_has_the_room_from_where_it_is() {
    let tip = |css: &str, inside: &str| {
        let body = format!("<div class=r style='width: 200px'><div style='{css}'>{inside}</div>");
        marks(&format!("{body}</div>"))
    };
    assert_eq!(tip("margin-left: 50px", TIP), [(50, 0, 110, 20)]);
    assert_eq!(tip("margin-left: 120px", TIP), [(120, 0, 80, 40)]);
    // No less than its longest word.
    assert_eq!(tip("margin-left: 190px", TIP), [(190, 0, 30, 60)]);
    // To the left of where it ends, and to both sides of its middle.
    let to = |side: &str| format!("display: flex; width: 80px; justify-content: {side}");
    assert_eq!(tip(&to("flex-end"), TIP), [(0, 0, 80, 40)]);
    assert_eq!(tip(&to("center"), TIP), [(0, 0, 80, 40)]);
    // One in it is below what is before it.
    let two = "<i class=tip>aaa bbb <i class=tip>ddd eee</i></i>";
    let got = tip("margin-left: 100px", two);
    assert_eq!(got, [(100, 0, 70, 20), (100, 20, 70, 20)]);
    // As tall as what contains it, all the same.
    let tall = "<i class=tip style='top: 0; bottom: 0'><i class=tip style='height: 50%; left: 0'>\
                a</i>aaa bbb ccc</i><div style='height: 90px'></div>";
    let got = tip("margin-left: 120px", tall);
    assert_eq!(got, [(120, 0, 80, 90), (120, 0, 10, 45)]);
    // In an inline element, from where that ends.
    let on_line = TIP.replace("tip", "'all tip2'");
    let got = marks(&format!("<div>x <a class=r>yyy{on_line}</a></div>"));
    assert_eq!(got, [(50, 0, 30, 60)]);
}

/// `inset: 0; margin: auto` puts a table in the middle, and does not make it larger.
#[test]
fn a_table_does_not_fill_what_contains_it() {
    let css = "display: table; position: absolute; top: 0; left: 0; right: 0; bottom: 0; \
               margin: auto";
    let got = marks(&format!(
        "<div class=r style='width: 200px; height: 100px'><i style='{css}'>aaa</i></div>"
    ));
    assert_eq!(got, [(85, 40, 30, 20)]);
}

/// css-position-3 sections 2.1 and 3.4: rows and groups of them are moved and contain.
#[test]
fn a_row_moves_with_its_cells_and_contains() {
    let table = |group: &str, row: &str| {
        let all = "<td><i class=all></i></td><td></td>";
        marks(&format!(
            "<table><tbody {group}><tr><td></td></tr><tr {row}>{all}</tr></tbody></table>"
        ))
    };
    assert_eq!(table("", "class=r"), [(0, 30, 100, 30)]);
    assert_eq!(table("class=r", ""), [(0, 0, 100, 60)]);
    let moved = "class=r style='left: 7px; top: -4px'";
    assert_eq!(table("", moved), [(7, 26, 100, 30)]);
    assert_eq!(table(moved, moved), [(14, 22, 100, 30)]);
}

/// css-sizing-4, section 4: a box with a shape has its height from its width also where it says
/// a share of a height that nobody knows, and between four sides.
#[test]
fn a_shape_holds_where_a_height_comes_to_nothing() {
    let shape = "display: block; aspect-ratio: 1";
    let one = |around: &str, css: &str, inside: &str| {
        let i = format!("<i style='{shape}; {css}'>{inside}</i>");
        marks(&format!("<div class=r style='{around}'>{i}</div>"))[0]
    };
    assert_eq!(one("width: 50px", "height: 100%", ""), (0, 0, 50, 50));
    let words = "width: 60px; height: fit-content";
    assert_eq!(one("", words, ""), (0, 0, 60, 60));
    let words = "height: 60px; width: min-content";
    assert_eq!(one("", words, ""), (0, 0, 60, 60));
    let grid = "display: grid; width: 70px";
    assert_eq!(one(grid, "width: 100%; height: 100%", ""), (0, 0, 70, 70));
    let tall = "width: 40px; height: 300px";
    assert_eq!(
        one(tall, "position: absolute; inset: 0", ""),
        (0, 0, 40, 40)
    );
    let wide = "width: 300px; height: 40px";
    let css = "position: absolute; inset: 0; height: 40px";
    assert_eq!(one(wide, css, ""), (0, 0, 40, 40));
    // As wide as the longest thing in it, where that is wider, unless it is cut.
    assert_eq!(one("", "height: 40px", "aaaaaa"), (0, 0, 60, 40));
    assert_eq!(
        one("", "height: 40px; min-width: 0", "aaaaaa"),
        (0, 0, 40, 40)
    );
    let float = "float: left; height: 40px";
    assert_eq!(one("", float, "aaaaaa"), (0, 0, 60, 40));
}

/// css-flexbox-1, section 4.5: an item that is a column with a height of its own gives way
/// down to what is in it, wherever that is in it.
#[test]
fn a_column_in_a_column_gives_way() {
    let line = "<b style='display: block; flex: none; height: 30px'></b>";
    let page = |more: &str| {
        let i = format!("display: flex; flex-direction: column; height: 100%; {more}");
        let f = "display: flex; flex-direction: column; height: 100px";
        marks(&format!(
            "<div style='{f}'>{line}<i style='{i}'>{line}</i></div>"
        ))[0]
    };
    for side in ["flex-start", "flex-end", "space-between", "center"] {
        let got = page(&format!("justify-content: {side}"));
        assert_eq!(got, (0, 30, 400, 70), "{side}");
    }
    // A share of what nobody knows is no height at all (section 7.2.3).
    let f = "display: flex; flex-direction: column";
    let i = "display: block; flex: 1; height: 90px";
    let got = marks(&format!("<div style='{f}'><i style='{i}'>{line}</i></div>"));
    assert_eq!(got, [(0, 0, 400, 30)]);
}

/// A word for how tall what is in a box is, as a bound of its height.
#[test]
fn a_height_is_bound_by_what_is_in_it() {
    let one = |css: &str| {
        let i = format!("<i style='display: block; {css}'><p style='height: 50px'></p></i>");
        marks(&i)[0].3
    };
    assert_eq!(one("height: 0; min-height: max-content"), 50);
    assert_eq!(one("height: 90px; max-height: fit-content"), 50);
    assert_eq!(
        one("height: 90px; max-height: min-content; display: flex"),
        50
    );
    assert_eq!(one("height: 90px; min-height: min-content"), 90);
}

/// A share of the height of a row that is said is known before anything is laid out, and that
/// of another is not that of the grid.
#[test]
fn a_shape_is_as_wide_as_a_row_makes_it() {
    let one = |rows: &str, css: &str| {
        let i = format!("<i style='display: block; aspect-ratio: 1; {css}'></i>");
        let g = format!("float: left; display: grid; {rows}");
        marks(&format!("<div style='{g}'>{i}</div>"))[0]
    };
    let rows = "grid-template-rows: 60px";
    assert_eq!(one(rows, "height: 100%"), (0, 0, 60, 60));
    assert_eq!(one(rows, "height: 50%"), (0, 0, 30, 30));
    let rows = "grid-template-rows: 40px 70px; height: 200px";
    assert_eq!(one(rows, "height: 100%; grid-row: 2"), (0, 40, 70, 70));
    let rows = "grid-auto-rows: 50px; height: 200px";
    assert_eq!(one(rows, "height: 100%"), (0, 0, 50, 50));
}

/// css-grid-1, section 10.2: an auto margin is nothing where there is no room for it.
#[test]
fn an_auto_margin_moves_nothing_out() {
    let css = "display: block; width: 90px; height: 9px; margin-left: auto; justify-self: end";
    let g = "display: grid; grid-template-columns: 50px";
    let got = marks(&format!("<div style='{g}'><i style='{css}'></i></div>"));
    assert_eq!(got, [(0, 0, 90, 9)]);
}

/// css-flexbox-1, section 9.9.3: what cannot shrink asks for what it starts from, and what
/// cannot grow for no more.
#[test]
fn a_row_is_as_wide_as_its_items_start() {
    let one = |css: &str, wide: u32| {
        let i = format!("<b style='display: block; width: {wide}px; height: 9px'></b>");
        let i = format!("<p style='margin: 0; {css}'>{i}</p>");
        let g = "float: left; display: flex; background: red";
        marks(&format!("<i style='{g}'>{i}</i>"))[0].2
    };
    assert_eq!(one("flex: 1 0 100px", 20), 100);
    assert_eq!(one("flex: 0 1 50px; min-width: 0", 80), 50);
    assert_eq!(one("flex: 0 1 50px", 80), 80);
    assert_eq!(one("flex: 1 1 100px", 20), 20);
    assert_eq!(one("flex: 0 0 200px; max-width: 70px", 20), 70);
}
