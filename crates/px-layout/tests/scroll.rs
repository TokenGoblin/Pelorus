//! What scrolls with what (`px_layout::scroll`), and the containing blocks it rests
//! on. Every expected number is derived by hand from the CSS in the test.
//!
//! Fragments are found by the element's `id`.

use std::collections::BTreeMap;

use px_dom::NodeId;
use px_layout::block::layout_document_in;
use px_layout::fragment::{FragmentId, FragmentTree};
use px_layout::geom::{Au, LogicalSize, px};
use px_layout::scroll::{Positions, SpaceId};

const VIEW: (i32, i32) = (800, 600);

struct Page {
    tree: FragmentTree,
    ids: BTreeMap<String, (NodeId, FragmentId)>,
}

fn n(a: Au) -> i32 {
    a.0 / 60
}

fn page(body: &str, css: &str) -> Page {
    let dom = px_dom::parse(&format!("<!DOCTYPE html>{body}"));
    let quirks = px_css::engine::quirks_mode_of(&dom);
    let arena = dom.arena;
    let mut engine = px_css::engine::StyleEngine::new(800.0, 600.0, quirks);
    engine.add_author_stylesheet(
        &format!(
            "html, body, div, p {{ display: block; margin: 0; padding: 0 }}
             table {{ display: table; border-spacing: 0 }} tbody {{ display: table-row-group }}
             thead {{ display: table-header-group }} tr {{ display: table-row }}
             td, th {{ display: table-cell; padding: 0 }} {css}"
        ),
        "https://example.invalid/a.css",
    );
    let root = engine.style_root_for(&arena);
    engine.resolve(&arena, &root).expect("a root element");
    let tree = layout_document_in(&arena, &root, px(VIEW.0), Some(px(VIEW.1))).expect("a page");
    let mut ids = BTreeMap::new();
    for (_, f) in tree.in_layout_order() {
        let Some(node) = tree.get(f).and_then(|x| x.node) else {
            continue;
        };
        let id = arena.get(node).and_then(|x| {
            let a = x.attrs()?.iter().find(|a| &*a.name.local == "id")?;
            Some(a.value.to_string())
        });
        if let Some(id) = id {
            ids.entry(id).or_insert((node, f));
        }
    }
    Page { tree, ids }
}

impl Page {
    fn frag(&self, id: &str) -> FragmentId {
        self.ids[id].1
    }

    /// `(x, y, width, height)` of a box as layout left it.
    fn at(&self, id: &str) -> (i32, i32, i32, i32) {
        let f = self.tree.get(self.frag(id)).unwrap();
        (
            n(f.inline_offset),
            n(f.block_offset),
            n(f.size.inline),
            n(f.size.block),
        )
    }

    /// `(x, y)` of a box in the window, scrolled.
    fn seen(&self, id: &str, page: (i32, i32), boxes: &[(&str, (i32, i32))]) -> (i32, i32) {
        let at = Positions {
            document: page,
            boxes: boxes.iter().map(|(b, p)| (self.ids[*b].0, *p)).collect(),
        };
        let view = LogicalSize::new(px(VIEW.0), px(VIEW.1));
        let offsets = self.tree.scroll().offsets(&at, view);
        let d = offsets[self.tree.scroll().space_of(self.frag(id)).index()];
        let (x, y, ..) = self.at(id);
        (x + n(d.0), y + n(d.1))
    }

    fn limit(&self, id: &str) -> (i32, i32) {
        let s = self.tree.scroll().inside(self.frag(id));
        let view = LogicalSize::new(px(VIEW.0), px(VIEW.1));
        self.tree.scroll().limits(s, view).far()
    }

    fn document(&self) -> (i32, i32) {
        let d = self.tree.scroll().document();
        (n(d.inline), n(d.block))
    }
}

#[test]
fn scroll_a_fixed_box_is_placed_in_the_window_and_stays() {
    let p = page(
        "<div id=tall></div><div id=in><div id=bar></div><div id=foot></div></div>",
        "#tall { height: 2000px } #in { position: relative; width: 100px; height: 100px }
         #bar { position: fixed; top: 0; left: 0; width: 100%; height: 40px }
         #foot { position: fixed; bottom: 10px; right: 20px; width: 50px; height: 30px }",
    );
    // A positioned parent is not its containing block; the window is.
    assert_eq!(p.at("bar"), (0, 0, 800, 40));
    assert_eq!(p.at("foot"), (730, 560, 50, 30));
    assert_eq!(p.seen("bar", (0, 700), &[]), (0, 0));
    assert_eq!(p.seen("foot", (0, 700), &[]), (730, 560));
    assert_eq!(p.seen("tall", (0, 700), &[]), (0, -700));
    assert_eq!(p.document(), (800, 2100));
}

#[test]
fn scroll_a_transform_holds_its_fixed_descendants() {
    let p = page(
        "<div id=tall></div><div id=t><div id=bar></div></div>",
        "#tall { height: 1000px }
         #t { transform: translate(0, 10px); width: 200px; height: 100px }
         #bar { position: fixed; top: 5px; left: 5px; right: 5px; height: 40px }",
    );
    assert_eq!(p.at("bar"), (5, 1015, 190, 40));
    assert_eq!(p.seen("bar", (0, 300), &[]), (5, 715));
}

#[test]
fn scroll_an_absolute_box_is_sized_by_its_containing_block_not_its_parent() {
    let p = page(
        "<div id=cb><div id=narrow><div id=abs></div></div><div id=rest></div></div>",
        "#cb { position: relative; padding: 10px; width: 400px } #narrow { width: 50px }
         #rest { height: 180px }
         #abs { position: absolute; left: 0; top: 0; width: 50%; height: 50% }",
    );
    // The padding box is 420 by 200; its height comes from its content.
    assert_eq!(p.at("abs"), (0, 0, 210, 100));
}

#[test]
fn scroll_a_percentage_width_is_one_for_floats_and_inline_blocks_too() {
    let p = page(
        "<div id=w><div id=f></div><span id=i></span></div>",
        "#w { width: 400px } #f { float: left; width: 50%; height: 20px }
         #i { display: inline-block; width: 25%; height: 20px }",
    );
    assert_eq!((p.at("f").2, p.at("i").2), (200, 100));
}

#[test]
fn scroll_bottom_of_the_page_is_the_bottom_of_the_first_window() {
    let p = page(
        "<div id=tall></div><div id=abs></div>",
        "#tall { height: 2000px }
         #abs { position: absolute; bottom: 0; left: 0; width: 10px; height: 20px }",
    );
    // The initial containing block has the size of the window (CSS 2.1 10.1), but
    // the box goes with the page.
    assert_eq!(p.at("abs"), (0, 580, 10, 20));
    assert_eq!(p.seen("abs", (0, 100), &[]), (0, 480));
}

#[test]
fn scroll_a_box_scrolls_what_is_in_it() {
    let p = page(
        "<div id=box><div id=in></div><div id=out></div></div>",
        "#box { overflow: auto; width: 100px; height: 100px; border: 5px solid; padding: 7px }
         #in { width: 300px; height: 400px }
         #out { position: absolute; left: 500px; top: 900px; width: 10px; height: 10px }",
    );
    // The padding box is 114 by 114; its content is 300 by 400 with 7 of padding on
    // every side (css-overflow-3 section 2.2).
    assert_eq!(p.limit("box"), (7 + 300 + 7 - 114, 7 + 400 + 7 - 114));
    assert_eq!(
        p.seen("in", (0, 0), &[("box", (20, 30))]),
        (12 - 20, 12 - 30)
    );
    assert_eq!(p.seen("box", (0, 0), &[("box", (20, 30))]), (0, 0));
    // No position is past the end.
    assert_eq!(p.seen("in", (0, 0), &[("box", (0, 9999))]).1, 12 - 300);
    // A box contained elsewhere neither scrolls with it nor is clipped by it.
    assert_eq!(p.seen("out", (0, 0), &[("box", (20, 30))]), (500, 900));
    let scroll = p.tree.scroll();
    assert_eq!(scroll.clip_of(p.frag("in")), Some(p.frag("box")));
    assert_eq!(scroll.clip_of(p.frag("out")), None);
    // What it clips does not make the page larger; what escapes it does.
    assert_eq!(p.document(), (800, 910));
}

/// css-overflow-3 section 3.1: `clip` along one axis leaves the other as it is, and what
/// shows past the box along that one can be scrolled to.
#[test]
fn scroll_a_box_can_clip_along_one_axis() {
    let along = |axis: &str| {
        page(
            &format!("<div id=box style='overflow-{axis}: clip'><div id=in></div></div>"),
            "#box { width: 100px; height: 50px } #in { width: 2000px; height: 3000px }",
        )
    };
    let p = along("x");
    let scroll = p.tree.scroll();
    assert_eq!(scroll.clip_of(p.frag("in")), Some(p.frag("box")));
    assert_eq!(scroll.clips_along(p.frag("box")), (true, false));
    assert_eq!(p.document(), (800, 3000));
    let p = along("y");
    let scroll = p.tree.scroll();
    assert_eq!(scroll.clips_along(p.frag("box")), (false, true));
    assert_eq!(p.document().0, 2000);
    assert!(p.document().1 < 3000);
}

/// css-overflow-3 section 2.2: one can scroll to the end of the tracks of a grid, with
/// nothing in them too.
#[test]
fn scroll_a_grid_goes_to_the_end_of_its_tracks() {
    let p = page(
        "<div id=box><div id=in></div></div>",
        "#box { display: grid; grid: 150px / 180px; overflow: auto; width: 100px;
                height: 100px; padding: 7px }
         #in { width: 10px; height: 10px }",
    );
    assert_eq!(p.limit("box"), (7 + 180 + 7 - 114, 7 + 150 + 7 - 114));
}

/// cssom-view-1 section 6: what is read from the right begins there, and is scrolled to the
/// left, which is less than 0.
#[test]
fn scroll_what_is_read_from_the_right_goes_to_the_left() {
    let p = page(
        "<div id=box><div id=in></div></div><div id=grid><div id=cell></div></div>",
        "div { direction: rtl }
         #box, #grid { overflow: auto; width: 100px; height: 100px; padding: 7px }
         #in { width: 300px; height: 400px }
         #grid { display: grid; grid: 150px / 180px } #cell { width: 10px; height: 10px }",
    );
    let far = (7 + 300 + 7 - 114, 7 + 400 + 7 - 114);
    assert_eq!(p.limit("box"), far);
    // The body is read from the left, and so are the boxes put there.
    assert_eq!(p.seen("in", (0, 0), &[]).0, 7 + 100 - 300);
    let at = |x: i32| p.seen("in", (0, 0), &[("box", (x, 0))]).0;
    assert_eq!(at(-50), 7 + 100 - 300 + 50);
    assert_eq!(at(-9999), 7);
    assert_eq!(at(9999), 7 + 100 - 300);
    assert_eq!(p.limit("grid"), (7 + 180 + 7 - 114, 7 + 150 + 7 - 114));
}

#[test]
fn scroll_overflow_hidden_and_clip_are_not_for_the_reader() {
    let p = page(
        "<div id=h><div id=a></div></div><div id=c><div id=b></div></div>",
        "div { height: 50px } #a, #b { height: 200px } #h { overflow: hidden }
         #c { overflow: clip }",
    );
    let s = p.tree.scroll();
    assert_eq!(p.limit("h"), (0, 150));
    assert_eq!(s.by_hand(s.inside(p.frag("h"))), (false, false));
    assert_eq!(s.inside(p.frag("c")), SpaceId::DOCUMENT, "not a scroller");
    assert_eq!(s.clip_of(p.frag("b")), Some(p.frag("c")));
}

#[test]
fn scroll_the_overflow_of_body_is_the_windows() {
    let p = page(
        "<div id=wide></div><p id=p></p>",
        "html, body { height: 100% } body { overflow-x: hidden }
         #wide { width: 2000px; height: 1500px } #p { height: 10px }",
    );
    let s = p.tree.scroll();
    // Not a box of its own: the page scrolls past the body's one window of height.
    assert_eq!(s.clip_of(p.frag("wide")), None);
    assert_eq!(p.document(), (2000, 1510));
    assert_eq!(s.by_hand(SpaceId::DOCUMENT), (false, true));
}

#[test]
fn scroll_a_page_that_a_script_holds_still_keeps_what_it_can_do_itself() {
    // As behind a menu or a cart that is open.
    for at in ["html", "body"] {
        let css = format!("{at} {{ overflow: hidden }} #a {{ height: 1500px }}");
        let p = page("<div id=a></div>", &css);
        assert_eq!(p.tree.scroll().by_hand(SpaceId::DOCUMENT), (false, false));
        assert_eq!(p.document().1, 1500);
    }
}

#[test]
fn scroll_a_sticky_box_stops_at_the_edge_and_leaves_with_its_parent() {
    let p = page(
        "<div id=sec><div id=head></div><div id=text></div></div><div id=rest></div>",
        "#head { position: sticky; top: 10px; height: 40px; margin-bottom: 5px }
         #text { height: 455px } #rest { height: 2000px }",
    );
    // The section is 500 tall, and layout puts the head at its top.
    assert_eq!(p.at("head"), (0, 0, 800, 40));
    let y = |scroll: i32| p.seen("head", (0, scroll), &[]).1;
    assert_eq!(y(0), 10, "already past its edge");
    assert_eq!(y(300), 10);
    // From 445 on the section's end pushes it: 500 - 40 - 5 - scroll.
    assert_eq!(y(445), 10);
    assert_eq!(y(450), 5);
    assert_eq!(y(500), -45);
}

#[test]
fn scroll_a_sticky_box_sticks_to_the_bottom_too() {
    let p = page(
        "<div id=a></div><div id=foot></div>",
        "#a { height: 1000px } #foot { position: sticky; bottom: 0; height: 50px }",
    );
    assert_eq!(p.at("foot").1, 1000);
    assert_eq!(p.seen("foot", (0, 0), &[]), (0, 550));
    assert_eq!(p.seen("foot", (0, 200), &[]), (0, 550));
    assert_eq!(p.seen("foot", (0, 450), &[]), (0, 550));
}

#[test]
fn scroll_a_sticky_box_sticks_to_the_nearest_scroller() {
    let p = page(
        "<div id=top></div><div id=box><div id=head></div><div id=text></div></div>
         <div id=rest></div>",
        "#top { height: 100px } #box { overflow: auto; height: 200px }
         #head { position: sticky; top: 0; height: 20px } #text { height: 1000px }
         #rest { height: 2000px }",
    );
    // Straight inside the scroller it has all of what scrolls to stay in.
    assert_eq!(p.seen("head", (0, 0), &[("box", (0, 700))]), (0, 100));
    assert_eq!(p.seen("head", (0, 60), &[("box", (0, 700))]), (0, 40));
    assert_eq!(p.seen("text", (0, 60), &[("box", (0, 700))]), (0, -640));
}

#[test]
fn scroll_a_sticky_grid_item_stays_in_the_grid() {
    let p = page(
        "<div id=g><div id=side></div><div id=main></div><div id=foot></div></div>
         <div id=rest></div>",
        "#g { display: grid; grid-template-columns: 200px 600px }
         #side { position: sticky; top: 0; align-self: start; height: 100px }
         #main { height: 1000px } #foot { grid-column: 1 / 3; height: 300px }
         #rest { height: 1000px }",
    );
    let y = |scroll: i32| p.seen("side", (0, scroll), &[]).1;
    assert_eq!((y(0), y(500), y(900)), (0, 0, 0));
    // The first row ends at 1000, and the grid at 1300.
    assert_eq!((y(950), y(1250)), (0, -50));
}

#[test]
fn scroll_sticky_table_headings_stay_with_their_table() {
    let p = page(
        "<table><thead><tr><th id=h>H</th></tr></thead><tbody><tr><td>x</td></tr></tbody></table>
                  <div id=rest></div>",
        "th, td { height: 30px } td { height: 900px } #rest { height: 2000px }
         th { position: sticky; top: 0 }",
    );
    let y = |scroll: i32| p.seen("h", (0, scroll), &[]).1;
    assert_eq!((y(0), y(400), y(900)), (0, 0, 0));
    assert_eq!(y(910), -10);
}

#[test]
fn scroll_a_float_starts_below_the_margin_before_it() {
    let p = page(
        "<p id=p></p><div id=f></div>",
        "#p { height: 20px; margin-bottom: 16px }
         #f { float: left; width: 50px; height: 50px; margin-top: 4px }",
    );
    assert_eq!(p.at("f"), (0, 40, 50, 50));
}

/// css-overflow-3 section 2.2: one can scroll to the end of the padding of a flex container,
/// past the margins of what is in it.
#[test]
fn scroll_a_row_goes_to_the_end_of_its_margins() {
    let css = "#box { display: flex; overflow: auto; width: 100px; height: 100px; padding: 7px }
               #in { flex: none; width: 150px; height: 10px; margin: 0 20px 0 5px }";
    let html = "<div id=box><div id=in></div></div>";
    assert_eq!(page(html, css).limit("box").0, 7 + 5 + 150 + 20 + 7 - 114);
    let css = format!("{css} #box {{ direction: rtl }}");
    assert_eq!(page(html, &css).limit("box").0, 7 + 5 + 150 + 20 + 7 - 114);
}
