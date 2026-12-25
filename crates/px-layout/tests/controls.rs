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

/// HTML section 15.3.13: what a group of fields is called stands on the border of the group,
/// as wide as it is, and the rest begins under it.
#[test]
fn a_legend_stands_on_the_border_of_its_group() {
    let css = "<style>fieldset { margin: 0; padding: 10px; border: 2px solid; min-width: 0 } \
         legend { padding: 0 } .l { width: 40px; height: 20px }</style>";
    let b = boxes(
        &format!(
            "{css}<fieldset id=a><legend id=al><div class=l></div></legend><div id=ad class=l></div></fieldset>\
             <fieldset id=b style='border-width: 30px'><legend id=bl><div class=l></div></legend><div id=bd class=l></div></fieldset>\
             <fieldset id=c style='height: 50px'><legend id=cl style='margin: 0 auto'><div class=l></div></legend></fieldset>\
             <fieldset id=d><legend id=dl style='float: left'><div class=l></div></legend><div id=dd class=l></div></fieldset>"
        ),
        &["a", "al", "ad", "b", "bl", "bd", "c", "cl", "d", "dl", "dd"],
    );
    // It takes the place of the border.
    assert_eq!(b[..3], [(0, 0, 400, 62), (12, 0, 40, 20), (12, 30, 40, 20)]);
    // In the middle of a thicker one.
    assert_eq!(
        b[3..6],
        [(0, 62, 400, 100), (40, 67, 40, 20), (40, 102, 40, 20)]
    );
    // A height that is stated is that of what is under it.
    assert_eq!(b[7], (180, 162, 40, 20));
    // One that floats is like any other box.
    let (d, dl) = (b[8], b[9]);
    assert_eq!((dl.0, dl.1), (12, d.1 + 12));
}

/// Text that runs down the page is laid out as if it were read across, in a box that is as
/// wide as that is high.
#[test]
fn a_box_whose_text_runs_down_is_as_wide_as_its_lines_are_high() {
    let css = "<style>.v { writing-mode: vertical-rl; padding: 1px 2px 3px 4px }</style>";
    let b = boxes(
        &format!(
            "{css}<div style='display: flex'><div class=v id=a><b>MMMM</b></div><div id=next>x</div></div>\
             <div class=v id=b style='height: 60px'>MMMM MMMM</div>\
             <p style='position: relative; height: 100px'><span class=v id=c style='position: absolute; right: 0; top: 5px'>MMMM</span></p>\
             <div class=v id=d style='width: 90px; height: 80px'>MMMM</div><b id=as style='float: left'>MMMM</b>\
             <div class=v id=e><p id=ei style='width: 70px'>x</p></div><div class=v id=f>\u{6587}</div>"
        ),
        &["a", "next", "b", "c", "d", "as", "ei", "f"],
    );
    let long = b[5].2;
    assert!(long > 40 && long < 60, "{b:?}");
    // One line of 20px.
    assert_eq!((b[0].2, b[0].3), (26, long + 4));
    assert_eq!(b[1].0, 26);
    // Two, since only one word fits on each.
    assert_eq!((b[2].2, b[2].3), (46, 64));
    assert_eq!((b[3].0, b[3].2, b[3].3), (374, 26, long + 4));
    assert_eq!((b[4].2, b[4].3), (96, 84));
    // What a turn would make worse is left as it is read across.
    assert_eq!((b[6].2, b[6].3), (70, 20));
    assert_eq!(b[7].2, 400);
}

/// CSS Pseudo-Elements 4, section 2.2, and CSS Fonts 4, section 6.6.
#[test]
fn first_letters_and_small_capitals_have_a_size_of_their_own() {
    let css = "<style>p { margin: 0 } span { display: inline-block } \
         .f::first-letter { float: left; font-size: 60px; line-height: 50px } \
         .c::first-letter { text-transform: uppercase } \
         .s { font-variant: small-caps } .t { text-transform: uppercase }</style>";
    let b = boxes(
        &format!(
            "{css}<p class=f id=a style='width: 100px'>Many words go around it, line by line</p>\
             <span id=b class=c>  ma<i>y</i></span><br><span id=c>Ma<i>y</i></span><br>\
             <span id=d class=s>MM</span><br><span id=e>MM</span><br>\
             <span id=f class=s>mm</span><br><span id=g class='s t'>mm</span>"
        ),
        &["a", "b", "c", "d", "e", "f", "g"],
    );
    // Two lines and a half of 20px beside it.
    assert!(b[0].3 >= 80, "{b:?}");
    assert_eq!(b[1].2, b[2].2);
    assert_eq!(b[3].2, b[4].2);
    assert!((b[5].2 * 5 - b[4].2 * 4).abs() <= 5, "{b:?}");
    assert_eq!(b[6].2, b[4].2);
}

#[test]
fn a_field_that_says_it_is_a_flex_container_is_as_high_as_ever() {
    let html = "<div style='display:flex'><input id=a style='display:flex'></div>\
                <input id=b><input id=c style='display:inline-flex'>\
                <textarea id=d style='display:grid'></textarea><textarea id=e></textarea>";
    let high: Vec<i32> = boxes(html, &["a", "b", "c", "d", "e"])
        .iter()
        .map(|b| b.3)
        .collect();
    assert_eq!((high[0], high[2], high[3]), (high[1], high[1], high[4]));
    assert!(high[1] > 15, "{high:?}");
}

/// Nothing says how tall a check box is, so it is as tall as its line, and drawn in the
/// middle of that beside a name of two lines.
#[test]
fn a_check_box_stretches_like_anything_else() {
    let html = "<style>label { display: flex; width: 100px } #c, #r { margin: 0 }</style>\
        <label><input type=checkbox id=c>one<br>two</label><p id=x>\
        <input type=radio id=r style='width: 20px'></p>";
    let got = boxes(html, &["c", "r"]);
    assert_eq!(got[0], (0, 0, 13, 40));
    assert_eq!((got[1].2, got[1].3), (20, 13));
}

/// A switch: the page draws a box to tick itself, and its knob with `::before`.
#[test]
fn a_box_to_tick_that_the_page_draws_has_things_in_it() {
    let html = "<style>input { margin: 0; appearance: none } #a { width: 32px; height: 18px }\
        #b::after { content: 'on' } #c { appearance: auto }</style>\
        <p><input type=checkbox id=a><input type=RADIO id=b><input type=checkbox id=c>\
        <input type=checkbox id=d></p>";
    let got = boxes(html, &["a", "b", "c", "d"]);
    let size = |i: usize| (got[i].2, got[i].3);
    assert_eq!(size(0), (32, 18));
    assert!(size(1).0 > 10 && size(1).1 > 10, "{got:?}");
    assert_eq!(size(2), (13, 13));
    assert_eq!(size(3), (0, 0));
}

/// HTML section 15.3.13: what a group of fields is called stands above what is in the group,
/// also where that is a row of things to pick.
#[test]
fn a_legend_is_no_item_of_its_group() {
    let html = |display: &str| {
        format!(
            "<style>fieldset {{ display: {display}; gap: 5px; margin: 0; padding: 10px; \
             border: 2px solid; width: 300px; box-sizing: border-box }} \
             legend {{ padding: 0; height: 20px; width: 50px }} \
             i {{ display: block; width: 30px; height: 15px }}</style>\
             <fieldset id=f><legend id=l>Size</legend><i id=a></i><i id=b></i></fieldset><p id=p>x"
        )
    };
    for (display, beside) in [("flex", true), ("grid", false)] {
        let got = boxes(&html(display), &["f", "l", "a", "b", "p"]);
        // The legend is over the border, 18px of it under that.
        assert_eq!(got[1], (12, 0, 50, 20), "{display}");
        assert_eq!(got[2], (12, 30, 30, 15), "{display}");
        let (at, tall) = if beside {
            ((47, 30), 57)
        } else {
            ((12, 50), 77)
        };
        assert_eq!((got[3].0, got[3].1), at, "{display}");
        assert_eq!(got[0], (0, 0, 300, tall), "{display}");
        assert_eq!(got[4].1, tall, "{display}");
    }
    // Nor is it as wide as those are beside each other.
    let html = html("flex").replace("width: 300px", "float: left");
    assert_eq!(boxes(&html, &["f"])[0].2, 2 * 12 + 65);
}
