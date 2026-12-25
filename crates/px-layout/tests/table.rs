//! Tables (CSS 2.1 chapter 17), unit tests.
//!
//! Every expectation is worked out by hand from the spec's algorithm in the
//! comment above the test. Rectangles are `(x, y, width, height)` in whole
//! pixels, absolute, for every block-level fragment at or below the table, in
//! layout order. The font is Ahem at 10px (one em per glyph) with 10px lines, so a
//! character is 10px wide.

use px_layout::block::layout_document;
use px_layout::fragment::FragmentKind;
use px_layout::geom::px;

type R = (i32, i32, i32, i32);

const BASE: &str = "html, body, div { display: block; margin: 0; padding: 0 } \
     * { font: 10px/10px Ahem } \
     table { border-spacing: 0 } td, th { padding: 0 }";

fn laid_out(html: &str, css: &str) -> Vec<(FragmentKind, R)> {
    let dom = px_dom::parse(html);
    assert!(!dom.abandoned, "the fixture must parse");
    let quirks = px_css::engine::quirks_mode_of(&dom);
    let arena = dom.arena;
    let mut engine = px_css::engine::StyleEngine::new(800.0, 600.0, quirks);
    engine.add_author_stylesheet(css, "https://example.invalid/a.css");
    let style_root = engine.style_root_for(&arena);
    engine
        .resolve(&arena, &style_root)
        .expect("the document has a root element");
    let tree = layout_document(&arena, &style_root, px(800)).expect("a root element exists");
    let au = |v: app_units::Au| v.0 / 60;
    tree.in_layout_order()
        .into_iter()
        .filter_map(|(_, id)| tree.get(id))
        .filter(|f| matches!(f.kind, FragmentKind::Block | FragmentKind::AnonymousBlock))
        .map(|f| {
            (
                f.kind,
                (
                    au(f.inline_offset),
                    au(f.block_offset),
                    au(f.size.inline),
                    au(f.size.block),
                ),
            )
        })
        .collect()
}

/// The rectangles below `<body>` (the first three are the ICB, html and body).
fn t(html: &str, css: &str) -> Vec<R> {
    laid_out(
        &format!("<html><body>{html}</body></html>"),
        &format!("{BASE} {css}"),
    )
    .into_iter()
    .skip(3)
    .map(|(_, r)| r)
    .collect()
}

// Two cells side by side. Widths 50 and 70 (content-box, padding 0), no spacing.
// The table is 120 wide; the first row is as tall as its tallest cell, 20.
#[test]
fn layout_table_cells_sit_side_by_side() {
    let r = t(
        "<table><tr><td style='width:50px;height:20px'>a<td style='width:70px'>b</table>",
        "",
    );
    assert_eq!(
        r,
        vec![
            (0, 0, 120, 20),
            (0, 0, 120, 20),
            (0, 0, 120, 20),
            (0, 0, 50, 20),
            (50, 0, 70, 20)
        ]
    );
}

// border-spacing 5 on every side; the cell is 50 + 2*3 padding = 56 wide and
// 20 + 6 = 26 tall. One column, so spacing on both sides: 56 + 10 = 66 wide.
#[test]
fn layout_table_border_spacing_surrounds_the_cells() {
    let r = t(
        "<table style='border-spacing:5px'><tr><td style='width:50px;height:20px;padding:3px'>a</table>",
        "",
    );
    assert_eq!(r[0], (0, 0, 66, 36));
    assert_eq!(r[3], (5, 5, 56, 26));
}

// A cell with colspan=2 and width 100 over two columns whose second-row cells ask
// for 30 and (auto) 10: the spanning cell's 100 is shared out so the cell with a
// stated width keeps its 30 and the other takes the rest, 70.
#[test]
fn layout_table_colspan_gives_the_shortfall_to_unstated_columns() {
    let r = t(
        "<table><tr><td colspan=2 style='width:100px;height:10px'>a\
         <tr><td style='width:30px'>b<td>c</table>",
        "",
    );
    assert_eq!(r[0].2, 100);
    assert_eq!(r[5], (0, 10, 30, 10));
    assert_eq!(r[6], (30, 10, 70, 10));
}

// rowspan=2 with height 50 over two 10px-content rows: the shortfall (50 - 20) is
// shared equally, so each row is 25.
#[test]
fn layout_table_rowspan_shortfall_is_shared_between_rows() {
    let r = t(
        "<table><tr><td rowspan=2 style='height:50px;width:10px'>a<td style='height:10px'>b\
         <tr><td>c</table>",
        "",
    );
    assert_eq!(r[0], (0, 0, 20, 50));
    assert_eq!(r[3], (0, 0, 10, 50));
    assert_eq!(r[4], (10, 0, 10, 25));
    assert_eq!(r[6], (10, 25, 10, 25));
}

// A top caption sits above the grid box and the wrapper contains both.
#[test]
fn layout_table_caption_goes_above_the_grid() {
    let r = t(
        "<table><caption style='height:15px'>cap</caption><tr><td style='width:40px;height:10px'>a</table>",
        "",
    );
    assert_eq!(r[0], (0, 0, 40, 25));
    assert_eq!(r[1], (0, 0, 40, 15));
    assert_eq!(r[2], (0, 15, 40, 10));
}

#[test]
fn layout_table_caption_side_bottom_goes_below_the_grid() {
    let r = t(
        "<table><caption style='height:15px;caption-side:bottom'>cap</caption><tr><td style='width:40px;height:10px'>a</table>",
        "",
    );
    assert_eq!(r[0], (0, 0, 40, 25));
    assert_eq!(r[1], (0, 0, 40, 10));
    assert_eq!(r[5], (0, 10, 40, 15));
}

// width:300 with auto columns whose max-content widths are 40 ("aaaa") and 20
// ("bb"): the 300 is shared in proportion to max-content, 200 and 100.
#[test]
fn layout_table_auto_layout_shares_the_width_by_max_content() {
    let r = t("<table style='width:300px'><tr><td>aaaa<td>bb</table>", "");
    assert_eq!(r[3], (0, 0, 200, 10));
    assert_eq!(r[4], (200, 0, 100, 10));
}

// Fixed layout takes widths from the first row only: 50 for the first cell, the
// other 250 split equally between the two unstated columns.
#[test]
fn layout_table_fixed_layout_ignores_content() {
    let r = t(
        "<table style='width:300px;table-layout:fixed'><tr><td style='width:50px'>aaaaaaaaaaaaaaaaaaa<td>bb<td>c</table>",
        "",
    );
    assert_eq!(r[3], (0, 0, 50, 10));
    assert_eq!(r[4], (50, 0, 125, 10));
    assert_eq!(r[5], (175, 0, 125, 10));
}

// A 25% column of a 200px table is 50px.
#[test]
fn layout_table_percentage_columns_take_their_share() {
    let r = t(
        "<table style='width:200px'><tr><td style='width:25%'>a<td>b</table>",
        "",
    );
    assert_eq!(r[3], (0, 0, 50, 10));
    assert_eq!(r[4], (50, 0, 150, 10));
}

// Collapsed borders: the 4px border at the table's left edge is half outside the
// table (2) and half inside the cell (2); the shared 4px line between A and B is
// 2 + 2; B's own 2px right border is 1 + 1. A: 2 + 20 + 2 = 24, B: 2 + 20 + 1 = 23,
// table: 2 + 24 + 23 + 1 = 50; height 14 + 2 + 2.
#[test]
fn layout_table_collapsed_borders_are_shared_and_halved() {
    let r = t(
        "<table style='border-collapse:collapse'><tr>\
         <td style='border:4px solid;width:20px;height:10px'>a\
         <td style='border:2px solid;width:20px'>b</table>",
        "",
    );
    assert_eq!(r[0], (0, 0, 50, 18));
    assert_eq!(r[3], (2, 2, 24, 14));
    assert_eq!(r[4], (26, 2, 23, 14));
}

// A `display: table-cell` box with no table around it gets an anonymous table,
// row group and row (17.2.1): table, group, row and the cell.
#[test]
fn layout_table_anonymous_boxes_wrap_stray_cells() {
    let r = t("<div style='display:table-cell;width:30px'>x</div>", "");
    assert_eq!(r.len(), 4);
    assert_eq!(r[0], (0, 0, 30, 10));
}

// Text directly in a table row is wrapped in an anonymous cell.
#[test]
fn layout_table_text_in_a_row_becomes_a_cell() {
    let r = t(
        "<div style='display:table'><div style='display:table-row'>abc</div></div>",
        "",
    );
    assert_eq!(r[3], (0, 0, 30, 10));
}

#[test]
fn layout_table_inline_table_sits_on_the_line() {
    let r = t(
        "<span style='display:inline-table'><span style='display:table-cell;width:30px'>y</span></span>",
        "",
    );
    assert_eq!(r[0].2, 30);
}

// CSS 2.1 section 17.5.3: the baseline of a table is that of its first row. 10 px text has
// its own 8 px down.
#[test]
fn layout_table_in_a_line_sits_on_the_line_of_its_first_row() {
    let top = |cells: &str, more: &str| {
        let html = format!(
            "<div>x<span style='display:inline-table'><span style='display:table-row'>{cells}</span>\
             <span style='display:table-row'><span style='display:table-cell'>b</span></span>\
             </span>{more}</div>"
        );
        let r = t(&html, "");
        (r[1].1, r[1].3)
    };
    // The first line of the first row is the line around it.
    assert_eq!(
        top("<span style='display:table-cell'>a</span>", ""),
        (0, 20)
    );
    // Where no cell goes by its text, the end of what is in the row.
    let cell = "<span style='display:table-cell;vertical-align:bottom;height:30px'>\
                <span style='display:block;height:0'>a</span></span>";
    assert_eq!(top(cell, ""), (0, 40));
    let tall = "<span style='display:inline-block;height:50px;width:1px'></span>";
    assert_eq!(top(cell, tall), (20, 40));
}

// What is out of the flow has no line for what is around it: neither for the cells beside it
// nor for the line that a box is on.
#[test]
fn layout_table_and_boxes_take_no_line_from_what_is_out_of_the_flow() {
    let away = "<div style='position:absolute;top:90px'>x<br>y<br>z</div>";
    let html = format!(
        "<table><tr><td style='height:40px'>{away}a<td style='font-size:20px;line-height:20px'>b</table>"
    );
    let r = t(
        &html,
        "table { position: relative } td { vertical-align: baseline }",
    );
    assert_eq!((r[0].2, r[0].3), (30, 48));
    let html = format!("<div style='display:inline-block;position:relative'>a{away}</div>b");
    let html = format!("<div>{html}</div><p style='display:block;margin:0'>c</p>");
    let r = t(&html, "");
    assert_eq!(r.iter().map(|r| r.1).max(), Some(90));
    assert_eq!(r[0], (0, 0, 800, 10));
}

// Margins `auto` on a table centre it, whatever its width: (800 - 120) / 2.
#[test]
fn layout_table_auto_margins_centre_it() {
    let r = t(
        "<table style='margin:0 auto'><tr><td style='width:120px'>a</table>",
        "",
    );
    assert_eq!(r[0].0, 340);
}

// A deeply nested table must not overflow the stack: the walk is iterative and
// the intrinsic measure of nested tables is depth-limited.
#[test]
fn layout_table_deep_nesting_does_not_overflow() {
    let depth = 150;
    let mut html = String::new();
    for _ in 0..depth {
        html.push_str("<table><tr><td>");
    }
    html.push('x');
    let child = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || t(&html, "").len())
        .expect("spawn");
    assert!(child.join().expect("no overflow") > depth);
}

// HTML presentational attributes: border=1 gives the table a 1px border and its
// cells a 1px inset border; cellpadding and cellspacing take effect. 'ab' is 20
// wide and 10 tall: cell 20 + 2*2 + 2*1 = 26 by 16; table adds spacing 3 and
// border 1 on each side: 34 by 24.
#[test]
fn layout_table_html_attributes_map_to_css() {
    let r = laid_out(
        "<html><body style='margin:0'><table border=1 cellpadding=2 cellspacing=3>\
         <tr><td>ab</table>",
        "html, body { display: block } * { font: 10px/10px Ahem }",
    );
    let table = r
        .into_iter()
        .map(|(_, r)| r)
        .nth(3)
        .expect("a table fragment");
    assert_eq!(table, (0, 0, 34, 24));
}

// A table with 2000 rows of 8 cells lays out in time that does not grow with the
// square of the row count (the slow part of a naive grid builder).
#[test]
fn layout_table_a_large_table_lays_out() {
    let mut html = String::from("<table>");
    for r in 0..2000 {
        html.push_str("<tr>");
        for c in 0..8 {
            html.push_str(&format!("<td>{r}x{c}"));
        }
    }
    html.push_str("</table>");
    let r = t(&html, "");
    assert_eq!(r[0].3, 2000 * 10);
}

/// Random trees of table-ish displays must lay out without panicking: anonymous
/// box generation sees every nesting of cells, rows, groups, captions, columns,
/// floats and out-of-flow boxes, with spans that overlap and run off the grid.
#[test]
fn layout_table_random_display_trees_do_not_panic() {
    const DISPLAYS: [&str; 14] = [
        "table",
        "inline-table",
        "table-row",
        "table-cell",
        "table-row-group",
        "table-header-group",
        "table-footer-group",
        "table-column",
        "table-column-group",
        "table-caption",
        "block",
        "inline",
        "inline-block",
        "flex",
    ];
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = move |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n as u64) as usize
    };
    for _ in 0..300 {
        let mut html = String::new();
        let mut open = 0usize;
        for _ in 0..(2 + next(25)) {
            match next(6) {
                0..=2 => {
                    let d = DISPLAYS[next(DISPLAYS.len())];
                    let extra = match next(7) {
                        0 => " colspan=3",
                        1 => " rowspan=0",
                        2 => " rowspan=4 colspan=2",
                        3 => " style='float:left;border:3px solid;width:50%'",
                        4 => " style='position:absolute'",
                        _ => "",
                    };
                    html.push_str(&format!("<div style='display:{d}' {extra}>"));
                    open += 1;
                }
                3 => html.push_str("text "),
                4 => {
                    if open > 0 {
                        open -= 1;
                        html.push_str("</div>");
                    }
                }
                _ => html.push_str("<table border=1><tr><td>x<td>y</table>"),
            }
        }
        for _ in 0..open {
            html.push_str("</div>");
        }
        let collapse = if next(2) == 0 {
            "border-collapse:collapse;"
        } else {
            ""
        };
        let _ = t(&html, &format!("div {{ {collapse} }}"));
        let _ = t(&html, "div { table-layout:fixed; width:300px }");
    }
}

#[test]
fn layout_boxes_take_their_line_from_a_control_that_is_a_block() {
    let css = "input { display: block; width: 100px; height: 30px; border: 0; padding: 0 }";
    let html = "<div>a<span style='display:inline-block'><input value=b></span></div>";
    let alone = t(
        "<div>a<input style='display:inline-block' value=b></div>",
        css,
    );
    assert_eq!(t(html, css)[0].3, alone[0].3);
}

/// `direction: rtl`: the first column is on the right, and one that spans others too.
#[test]
fn layout_table_columns_begin_where_one_begins_to_read() {
    let r = t(
        "<table dir=rtl style='direction:rtl'><tr><td style='width:50px'>a<td style='width:70px'>b\
         <td style='width:20px'>c<tr><td colspan=2>d<td>e</table>",
        "",
    );
    let at = |i: usize| (r[i].0, r[i].2);
    assert_eq!([at(3), at(4), at(5)], [(90, 50), (20, 70), (0, 20)]);
    assert_eq!([at(7), at(8)], [(20, 120), (0, 20)]);
}

/// HTML 15.3.8: the border and the padding of a `table` are in its width and height.
#[test]
fn layout_table_is_as_wide_as_it_says_with_its_border() {
    let css = "table { border: 5px solid; padding: 3px }";
    let r = t("<table width=200 height=60><tr><td>a</table>", css);
    assert_eq!((r[0].2, r[0].3), (200, 60));
    // One that is only laid out as one has them outside.
    let css = "#t { display: table; width: 200px; height: 60px; border: 5px solid }";
    assert_eq!(t("<div id=t>a</div>", css)[0], (0, 0, 210, 70));
    // With nothing in it, it is there too, and a share of the height is one.
    let r = t(
        "<div style='height:300px'><table style='width:100%;height:50%'></table></div>",
        "",
    );
    assert_eq!(r[1], (0, 0, 800, 150));
}

/// css-tables-3 section 3.9: what is a share of the height of its cell is one once the rows
/// are known, and one that scrolls does not make them higher.
#[test]
fn layout_table_what_fills_a_cell_fills_it() {
    let fill = "<td><div id=f></div>";
    let r = t(
        &format!("<table><tr><td style='height:80px;width:10px'>{fill}</table>"),
        "#f { height: 100%; width: 30px }",
    );
    assert_eq!(r[5], (10, 0, 30, 80));
    let r = t(
        "<table><tr><td><div id=f><div style='height:200px'></div></div></table>",
        "#f { height: 100%; min-height: 40px; overflow: auto; width: 30px }",
    );
    assert_eq!((r[0].3, r[4].3), (40, 40));
}

/// Columns that nothing is in count for how wide they are to be, not for a share, or for a
/// width that is partly one.
#[test]
fn layout_table_columns_with_no_cells() {
    let wide = |w: &str| {
        let col = format!("<col style='width:{w}'>");
        t(&format!("<table>{col}{col}{col}<tr><td>a</table>"), "")[0].2
    };
    assert_eq!(wide("50px"), 150);
    assert_eq!(wide("50%"), 20);
    assert_eq!(wide("0"), 10);
    assert_eq!(wide("calc(50px + 1%)"), 10);
}

/// An element with no box of its own leaves its rows and cells to the table.
#[test]
fn layout_table_rows_in_an_element_without_a_box() {
    let r = t(
        "<div id=t><div class=c><div class=r><div class=c><div class=d>a</div>\
         <div class=d>b</div></div></div></div><div class=r><div class=d>c</div></div></div>",
        "#t { display: table } .c { display: contents } .r { display: table-row } \
         .d { display: table-cell; width: 20px }",
    );
    assert_eq!(r[0], (0, 0, 40, 20));
}

/// css-tables-3 and css-grid-1: a table that is an item is as wide as its container makes
/// it, but never too narrow for what is in it.
#[test]
fn layout_table_as_an_item_is_as_wide_as_it_is_given() {
    let table = "<div id=b><table><tr><td>aa bb</table></div>";
    let wide = |css: &str| t(table, &format!("#b {{ width: 300px }} {css}"))[1].2;
    assert_eq!(wide(""), 50);
    assert_eq!(wide("#b { display: grid }"), 300);
    assert_eq!(wide("#b { display: flex } table { flex: 1 }"), 300);
    assert_eq!(wide("#b { display: grid; grid-template-columns: 5px }"), 20);
}

/// CSS 2.1, 17.5.5: a row that is folded away leaves nothing, not its spacing either.
#[test]
fn layout_table_a_folded_row_takes_no_room() {
    let r = t(
        "<table style='border-spacing:5px'><tr><td>a<tr style='visibility:collapse'><td>b\
         <tr><td>c</table>",
        "",
    );
    assert_eq!(r[0].3, 5 + 10 + 5 + 10 + 5);
}

/// css-tables-3, section 3.9.3: what a table is taller than its rows goes to those that are
/// a share of it, then to those that say nothing, and only then to those that say how tall
/// they are.
#[test]
fn layout_table_the_rows_that_say_nothing_get_what_is_left() {
    let tall = |a: &str, b: &str| {
        let row = |h: &str| format!("<tr style='height:{h}'><td>a");
        let table = format!("<table style='height:100px'>{}{}</table>", row(a), row(b));
        let r = t(&table, "");
        let rows: Vec<i32> = r.iter().map(|r| r.3).collect();
        // The table, what is in it, the group and then each row with its cell.
        (rows[rows.len() - 4], rows[rows.len() - 2])
    };
    assert_eq!(tall("20px", "auto"), (20, 80));
    assert_eq!(tall("30px", "20px"), (60, 40));
    assert_eq!(tall("40%", "20px"), (80, 20));
}

/// A cell of no width is as wide as what is in it has to be, and the others take the rest.
#[test]
fn layout_table_a_cell_of_no_width_takes_what_it_needs() {
    let wide = |w: &str| {
        let r = t(
            &format!("<table style='width:200px'><tr><td style='width:{w}'>aa bb<td>c</table>"),
            "",
        );
        (r[3].2, r[4].2)
    };
    assert_eq!(wide("0"), (20, 180));
    assert_eq!(wide("1px"), (20, 180));
}
