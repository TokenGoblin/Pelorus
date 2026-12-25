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
     .all { position: absolute; top: 0; left: 0; right: 0; bottom: 0 }";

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
