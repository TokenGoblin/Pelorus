#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

//! Content in columns: how many there are, where it is cut and what stays together.

use std::collections::{BTreeMap, BTreeSet};

use px_css::controls::SHEET;
use px_css::engine::StyleEngine;
use px_dom::form::Forms;
use px_layout::control::naturals;
use px_layout::geom::{Au, px};

const UA: &str = "html, body, div, p, h2 { display: block } body { margin: 0 } \
     head, style { display: none } html { font: 16px/20px 'Noto Sans' } \
     .b { height: 20px } #u { column-gap: 20px }";

/// `(x, y, width, height)` in px of the elements with these ids.
fn boxes(html: &str, ids: &[&str]) -> Vec<(i32, i32, i32, i32)> {
    px_layout::text::set_web_fallback(true);
    let dom = px_dom::parse(html);
    let forms = Forms::read(&dom.arena, &dom.form_owners);
    let quirks = px_css::engine::quirks_mode_of(&dom);
    let mut arena = dom.arena;
    let mut engine = StyleEngine::new(400.0, 300.0, quirks);
    engine.add_user_agent_stylesheet(UA, "about:ua");
    engine.add_user_agent_stylesheet(SHEET, "about:ua");
    let mut css = String::new();
    for id in arena.descendants(arena.document()) {
        if arena
            .get(id)
            .and_then(|n| n.element_name())
            .is_some_and(|q| &*q.local == "style")
        {
            css.push_str(&px_layout::inline::collect_text(&arena, id));
        }
    }
    engine.add_author_stylesheet(&css, "about:css");
    let root = engine
        .style_document_with(&mut arena, &forms, Default::default())
        .unwrap();
    let tree = px_layout::replaced::layout_document_with_controls(
        &arena,
        &root,
        px(400),
        Some(px(300)),
        &BTreeMap::new(),
        &BTreeSet::new(),
        naturals(&forms),
    )
    .unwrap();
    ids.iter()
        .map(|want| {
            let (_, f) = tree
                .in_layout_order()
                .into_iter()
                .filter_map(|(_, f)| Some((f, tree.get(f)?)))
                .find(|(_, f)| {
                    f.node.and_then(|n| arena.get(n)).is_some_and(|n| {
                        n.attrs().is_some_and(|a| {
                            a.iter()
                                .any(|a| &*a.name.local == "id" && &*a.value == *want)
                        })
                    })
                })
                .expect("a box for the id");
            let r = |a: Au| a.to_nearest_px();
            (
                r(f.inline_offset),
                r(f.block_offset),
                r(f.size.inline),
                r(f.size.block),
            )
        })
        .collect()
}

const FOUR: &str = "<div id=a class=b></div><div id=b class=b></div><div id=c class=b></div>\
                    <div id=d class=b></div>";

fn four(style: &str) -> Vec<(i32, i32, i32, i32)> {
    let html = format!("<div id=u style='{style}'>{FOUR}</div>");
    boxes(&html, &["u", "a", "b", "c", "d"])
}

#[test]
fn columns_are_as_short_as_they_can_be() {
    let two = [
        (0, 0, 220, 40),
        (0, 0, 100, 20),
        (0, 20, 100, 20),
        (120, 0, 100, 20),
        (120, 20, 100, 20),
    ];
    assert_eq!(four("columns: 2; width: 220px"), two);
    // As many as fit, and all of the room is used.
    let all = four("columns: 100px");
    assert_eq!(
        (all[0], all[1], all[3]),
        ((0, 0, 400, 40), (0, 0, 120, 20), (140, 0, 120, 20))
    );
    assert_eq!(
        four("columns: 2 100px; width: 230px")[4],
        (125, 20, 105, 20)
    );
    // Room around them, and more columns than there is anything for.
    let padded = four("columns: 6; width: 500px; padding: 7px; border: 1px solid");
    assert_eq!(padded[0], (0, 0, 516, 36));
    assert_eq!(padded[4], (268, 8, 67, 20));
}

#[test]
fn a_box_of_a_height_has_more_columns() {
    let all = four("columns: 2; width: 220px; height: 30px");
    assert_eq!(all[0], (0, 0, 220, 30));
    assert_eq!(all[4], (360, 0, 100, 20));
    let all = four("columns: 2; width: 220px; height: 100px");
    assert_eq!((all[0], all[3]), ((0, 0, 220, 100), (120, 0, 100, 20)));
}

#[test]
fn margins_end_where_a_column_does() {
    let html = "<style>.m { height: 30px; margin: 10px 0 }</style>\
                <div id=u style='columns: 3; width: 340px'><div class=m id=a></div>\
                <div class=m id=b></div><div class=m id=c></div></div>";
    assert_eq!(
        boxes(html, &["u", "a", "b", "c"]),
        [
            (0, 0, 340, 40),
            (0, 10, 100, 30),
            (120, 0, 100, 30),
            (240, 0, 100, 30)
        ]
    );
}

#[test]
fn text_is_cut_between_lines_and_never_after_one() {
    let text = |lines: usize, style: &str| {
        let words = vec!["word<br>"; lines].join("");
        let html = format!(
            "<div id=u style='columns: 2; width: 220px'><p id=p style='{style}'>{words}</p></div>"
        );
        let all = boxes(&html, &["u", "p"]);
        (all[0].3, all[1])
    };
    assert_eq!(text(4, ""), (40, (0, 0, 220, 40)));
    assert_eq!(text(5, ""), (60, (0, 0, 220, 60)));
    // One line would be alone.
    assert_eq!(text(3, ""), (60, (0, 0, 100, 60)));
    // What is seen, and what is not to be cut, stays whole.
    for whole in [
        "background: red",
        "break-inside: avoid",
        "page-break-inside: avoid",
        "padding: 0 0 1px",
    ] {
        assert_eq!(text(4, whole).1.2, 100, "{whole}");
    }
}

#[test]
fn what_is_in_a_box_nobody_sees_is_cut_like_the_rest() {
    let html = format!(
        "<div id=u style='columns: 2; width: 220px'><div id=w><div id=v>{FOUR}</div></div></div>"
    );
    assert_eq!(
        boxes(&html, &["u", "w", "v", "b", "c"]),
        [
            (0, 0, 220, 40),
            (0, 0, 220, 40),
            (0, 0, 220, 40),
            (0, 20, 100, 20),
            (120, 0, 100, 20)
        ]
    );
    let html = html.replace("id=v", "id=v style='break-before: column'");
    let html = html.replace("<div id=w>", "<div class=b id=x></div><div id=w>");
    let all = boxes(&html, &["x", "v", "d"]);
    assert_eq!(
        all,
        [(0, 0, 100, 20), (120, 0, 100, 80), (120, 60, 100, 20)]
    );
}

#[test]
fn a_heading_goes_across() {
    let html = "<div id=u style='columns: 2; width: 220px'><div id=a class=b></div>\
                <div id=b class=b></div><h2 id=h style='column-span: all; margin: 5px 0'>x</h2>\
                <div id=c class=b></div><div id=d class=b></div><div id=e class=b></div></div>";
    assert_eq!(
        boxes(html, &["u", "b", "h", "c", "d", "e"]),
        [
            (0, 0, 220, 90),
            (120, 0, 100, 20),
            (0, 25, 220, 20),
            (0, 50, 100, 20),
            (0, 70, 100, 20),
            (120, 50, 100, 20)
        ]
    );
}

#[test]
fn a_box_as_wide_as_its_content_has_room_for_its_columns() {
    let html = "<div id=u style='columns: 2; float: left'><div id=a class=b style='width: 50px'>\
                </div><div id=b class=b></div></div>";
    assert_eq!(boxes(html, &["u", "b"]), [(0, 0, 120, 20), (70, 0, 50, 20)]);
}
