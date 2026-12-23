#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

//! Form controls: natural sizes, baselines, buttons, and the text in a field.

use std::collections::{BTreeMap, BTreeSet};

use px_css::controls::SHEET;
use px_css::engine::StyleEngine;
use px_dom::form::Forms;
use px_layout::control::{FieldText, masked, naturals, style_of, unmasked};
use px_layout::geom::{Au, px};
use px_layout::text::TextStyle;

const UA: &str = "html, body, div, p, form { display: block } body { margin: 0 } \
     head, style { display: none } html { font: 16px/20px 'Noto Sans' }";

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

#[test]
fn a_field_is_so_many_characters_wide_whatever_is_in_it() {
    let b = boxes(
        "<input id=a><input id=b size=10><br><input id=c value='some text that is long, longer still'>\
         <textarea id=t cols=10 rows=3></textarea>",
        &["a", "b", "c", "t"],
    );
    assert_eq!((b[0].2, b[0].3), (b[2].2, b[2].3));
    let (full, half) = (b[0].2 - 8, b[1].2 - 8);
    assert!((full - 2 * half).abs() <= 1, "{b:?}");
    let line = b[0].3 - 6;
    assert!((b[3].3 - 6 - 3 * line).abs() <= 2, "{b:?}");
}

#[test]
fn a_menu_is_as_wide_as_its_widest_option() {
    let b = boxes(
        "<select id=a><option>x<option>much wider than that</select>\
         <select id=b><option>much wider than that</select><select id=c><option>x</select>\
         <select id=l size=4><option>x</select>",
        &["a", "b", "c", "l"],
    );
    assert_eq!(b[0].2, b[1].2);
    assert!(b[2].2 < b[0].2);
    assert!((b[3].3 - 6 - 4 * (b[0].3 - 6)).abs() <= 2, "{b:?}");
}

#[test]
fn what_a_page_states_wins() {
    let b = boxes(
        "<style>input { width: 200px; height: 40px } .b { box-sizing: border-box; width: 50% } \
           .m { max-width: 100px } .d { display: block; height: auto; width: auto }</style>\
         <input id=a><br><input id=b class=b><br><input id=c class=m><input id=d class=d>",
        &["a", "b", "c", "d"],
    );
    assert_eq!((b[0].2, b[0].3), (208, 46));
    assert_eq!((b[1].2, b[1].3), (200, 40));
    assert_eq!(b[2].2, 108);
    // `display: block` does not make a field fill its container.
    assert!(b[3].2 > 100 && b[3].2 < 250, "{b:?}");
}

#[test]
fn a_field_grows_in_a_flex_row_and_stretches_in_a_column() {
    let b = boxes(
        "<div style='display:flex'><input id=a style='flex:1'><button id=b>Go</button></div>\
         <div style='display:flex; flex-direction:column'><input id=c></div>",
        &["a", "b", "c"],
    );
    assert_eq!(b[0].2 + b[1].2, 400, "{b:?}");
    assert_eq!(b[2].2, 400, "{b:?}");
}

#[test]
fn text_in_controls_sits_on_the_line_beside_them() {
    // The boxes are centred on the same text: same font, same baseline.
    let b = boxes(
        "<p>x <input id=a size=5 value=x><button id=b>x</button><select id=c><option>x</select>\
         <input type=submit id=d value=x><input id=e size=5 style='height:60px'></p>",
        &["a", "b", "c", "d", "e"],
    );
    let middle = |r: (i32, i32, i32, i32)| 2 * r.1 + r.3;
    for r in &b[1..] {
        assert!((middle(*r) - middle(b[0])).abs() <= 1, "{b:?}");
    }
}

#[test]
fn a_button_is_as_wide_as_its_words_with_them_in_the_middle() {
    let b = boxes(
        "<button id=a style='display:block'>words</button>\
         <button id=b style='height:100px;padding:0;border:0'><span id=s style='display:block;\
           height:20px;width:20px'></span></button>\
         <div style='display:flex;height:80px'><button id=c style='padding:0;border:0'>\
           <span id=t style='display:block;height:20px'></span></button></div>",
        &["a", "b", "s", "c", "t"],
    );
    assert!(b[0].2 < 100, "{b:?}");
    assert_eq!(b[2].1 - b[1].1, 40, "{b:?}");
    assert_eq!((b[3].3, b[4].1 - b[3].1), (80, 30), "{b:?}");
}

fn style() -> TextStyle {
    let mut s = TextStyle::initial();
    s.font = px_layout::text::resolve_font(["Ahem"]);
    s.size = px(10);
    s.line_height = px(10);
    s
}

#[test]
fn a_caret_stands_between_letters_and_a_point_finds_it() {
    let mut s = style();
    s.breaking.white_space = px_text::linebreak::WhiteSpace::PreWrap;
    let t = FieldText::new("ab cd\n\nef\n", s, px(30));
    // Two words wrap, a blank line, a line, and the empty line after the last break.
    let lines: Vec<_> = t.lines.iter().map(|l| (l.start, l.end)).collect();
    assert_eq!(lines, [(0, 3), (3, 5), (6, 6), (7, 9), (10, 10)]);
    assert_eq!(t.caret(1), (px(10), 0));
    assert_eq!(t.caret(4), (px(10), 1));
    assert_eq!(t.caret(5), (px(20), 1));
    assert_eq!(t.caret(6), (px(0), 2));
    assert_eq!(t.caret(10), (px(0), 4));
    assert_eq!(t.byte_at(px(14), px(3)), 1);
    assert_eq!(t.byte_at(px(16), px(3)), 2);
    assert_eq!(t.byte_at(px(500), px(3)), 2, "before the space it wraps at");
    assert_eq!(t.byte_at(px(500), px(13)), 5);
    assert_eq!(t.byte_at(px(500), px(500)), 10);
    assert_eq!(t.byte_at(Au(0) - px(9), Au(0) - px(9)), 0);
    assert_eq!(
        t.boxes(1, 4),
        [(px(10), px(20), 0), (px(0), px(10), 1)],
        "the rest of one line and the start of the next"
    );
    assert_eq!(t.height(), px(50));
    let empty = FieldText::new("", s, px(30));
    assert_eq!((empty.lines.len(), empty.caret(0)), (1, (Au(0), 0)));
}

#[test]
fn a_line_of_text_does_not_wrap_and_keeps_its_spaces() {
    let mut s = style();
    s.breaking.white_space = px_text::linebreak::WhiteSpace::Pre;
    let t = FieldText::new("a  b  ", s, px(20));
    assert_eq!(t.lines.len(), 1);
    assert_eq!(t.caret(6).0, px(60));
    assert_eq!(t.width, px(60));
}

#[test]
fn in_right_to_left_text_the_caret_goes_left() {
    let mut s = TextStyle::initial();
    s.breaking.white_space = px_text::linebreak::WhiteSpace::Pre;
    s.rtl = true;
    let text = "\u{5d0}\u{5d1}\u{5d2}";
    let t = FieldText::new(text, s, px(200));
    let at: Vec<Au> = [0, 2, 4, 6].iter().map(|b| t.caret(*b).0).collect();
    assert!(at.windows(2).all(|w| w[0] > w[1]), "{at:?}");
    for (b, x) in [0, 2, 4, 6].iter().zip(&at) {
        assert_eq!(t.byte_at(*x, Au(0)), *b);
    }
}

#[test]
fn a_password_is_dots() {
    let (shown, at) = masked("a\u{e9}b", 3);
    assert_eq!((shown.as_str(), at), ("\u{2022}\u{2022}\u{2022}", 6));
    assert_eq!(unmasked("a\u{e9}b", 6), 3);
    assert_eq!(unmasked("a\u{e9}b", 9), 4);
}

#[test]
fn the_page_cannot_make_a_field_eat_spaces() {
    let dom = px_dom::parse("<p id=p style='white-space: nowrap; text-align: justify'>x</p>");
    let quirks = px_css::engine::quirks_mode_of(&dom);
    let mut arena = dom.arena;
    let engine = StyleEngine::new(400.0, 300.0, quirks);
    let root = engine.style_document(&mut arena).unwrap();
    let p = arena
        .descendants(arena.document())
        .find(|n| {
            arena
                .get(*n)
                .and_then(|n| n.element_name())
                .is_some_and(|q| &*q.local == "p")
        })
        .unwrap();
    let space = |many| {
        px_css::view::with_dom(&arena, &root, |dom| style_of(dom, p, many))
            .unwrap()
            .unwrap()
            .breaking
            .white_space
    };
    use px_text::linebreak::WhiteSpace as W;
    assert_eq!(space(false), W::Pre);
    assert_eq!(space(true), W::Pre);
}

#[test]
fn a_field_as_wide_as_its_box_makes_a_box_that_fits_it() {
    let b = boxes(
        "<style>.f { display: inline-flex } .w { width: 100%; box-sizing: border-box }</style>\
         <input id=own><br><div class=f id=box><input id=in class=w></div>",
        &["own", "box", "in"],
    );
    assert_eq!(b[0].2, b[1].2);
    assert_eq!(b[1].2, b[2].2);
}
