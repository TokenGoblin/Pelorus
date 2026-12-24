#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

//! Where a page is cut into sheets of paper.

use std::collections::{BTreeMap, BTreeSet};

use px_css::engine::StyleEngine;
use px_layout::geom::{Au, px};

const UA: &str = "html, body, div, p, h2 { display: block } body { margin: 0 } \
     head, style { display: none } html { font: 16px/20px 'Noto Sans' } \
     table { display: table; border-spacing: 0 } tr { display: table-row } \
     td { display: table-cell; padding: 0 }";

/// Where each sheet ends, in px, of sheets that are 100 px high.
fn ends(css: &str, body: &str) -> Vec<i32> {
    px_layout::text::set_web_fallback(true);
    let mut arena = px_dom::parse(&format!("<!DOCTYPE html><body>{body}")).arena;
    let quirks = px_css::engine::QuirksMode::NoQuirks;
    let mut engine = StyleEngine::new_on(px_css::media::On::Paper, 400.0, 100.0, quirks);
    engine.add_user_agent_stylesheet(UA, "about:ua");
    engine.add_author_stylesheet(css, "about:css");
    let root = engine.style_document(&mut arena).unwrap();
    let tree = px_layout::replaced::layout_document_with_controls(
        &arena,
        &root,
        px(400),
        Some(px(100)),
        &BTreeMap::new(),
        &BTreeSet::new(),
        Default::default(),
    )
    .unwrap();
    let sheets = px_layout::paper::sheets(&arena, &root, &tree, px(100), 50);
    let mut at = Au(0);
    for (from, to) in &sheets {
        assert_eq!(*from, at, "nothing is left out");
        assert!(to > from || sheets.len() == 1);
        assert!(*to - *from <= px(100));
        at = *to;
    }
    sheets.iter().map(|s| s.1.to_nearest_px()).collect()
}

fn lines(n: usize) -> String {
    "x<br>".repeat(n)
}

#[test]
fn a_page_that_fits_is_one_sheet() {
    assert_eq!(ends("", "x"), [20]);
    assert_eq!(ends("", ""), [0]);
}

#[test]
fn a_line_is_not_cut() {
    let body = format!("<div style='height:10px'></div><p>{}</p>", lines(7));
    assert_eq!(ends("", &body), [90, 150]);
    // One that is beside others counts as well.
    let css = ".f { display: flex } .f > div { flex: 1 } .d { padding-top: 10px }";
    let body = format!(
        "<div class=f><div>{}</div><div class=d>{}</div></div>",
        lines(6),
        lines(6)
    );
    // At 90 the lines on the left would be cut, and at 80 those on the right.
    assert_eq!(ends(css, &body).last(), Some(&130));
}

#[test]
fn what_is_to_stay_whole_does() {
    let css =
        ".w { break-inside: avoid; height: 60px } .o { page-break-inside: avoid; height: 130px }";
    let boxes = "<div class=w></div><div class=w></div><div class=w></div>";
    assert_eq!(ends(css, boxes), [60, 120, 180]);
    // What no sheet has room for is cut.
    assert_eq!(ends(css, "<div class=o></div>"), [100, 130]);
    // Rows of three lines, with the room that a table has around each.
    let row = "<tr><td>a<br>b<br>c</td><td>d</td></tr>";
    assert_eq!(
        ends("", &format!("<table>{}</table>", row.repeat(3))),
        [66, 130, 194]
    );
}

#[test]
fn a_heading_stays_with_what_it_is_of() {
    let css = "h2 { margin: 0; font-size: 16px } .s { height: 70px }";
    let body = "<div class=s></div><h2>Heading</h2><p style='margin:0'>one<br>two</p>";
    assert_eq!(ends(css, body), [70, 130]);
    let css = ".s { height: 70px } .h { break-after: avoid }";
    let body = "<div class=s></div><div class=h>Heading</div><p style='margin:0'>one<br>two</p>";
    assert_eq!(ends(css, body), [70, 130]);
}

#[test]
fn there_is_a_cut_where_the_page_says_so() {
    let css = ".a { page-break-after: always } .b { break-before: page }";
    assert_eq!(
        ends(css, "<div class=a>1</div><div>2</div><div class=b>3</div>"),
        [20, 40, 60]
    );
    // Not after the last thing of all.
    assert_eq!(ends(css, "<div>1</div><div class=a>2</div>"), [40]);
    // For columns, and on the screen, it says nothing.
    assert_eq!(
        ends(".a { break-after: column }", "<div class=a>1</div>2"),
        [40]
    );
}

#[test]
fn there_are_no_more_sheets_than_asked_for() {
    let all = ends("", "<div style='height: 100000px'></div>");
    assert_eq!((all.len(), all.last()), (50, Some(&5000)));
}
