//! Replaced elements: `<img>` sizing (intrinsic size, `width`/`height`
//! attributes, CSS, ratio, min/max), placement as an atomic inline or a block,
//! shrink-to-fit contribution, and the `alt` fallback when there is no picture.
//!
//! Metrics: `div { font: 10px/10px Ahem }`, so a glyph is 10px wide, a line with
//! only text is 10px tall and its baseline is 8px down.

use std::collections::BTreeMap;

use app_units::Au;
use px_dom::NodeId;
use px_layout::fragment::{FragmentId, FragmentKind, FragmentTree};
use px_layout::geom::px;
use px_layout::replaced::{layout_document_with_images, layout_document_with_pictures};

const BASE: &str = "html, body, div { display: block; margin: 0; padding: 0 } \
                    div { font: 10px/10px Ahem } head, style, title { display: none }";

struct Laid {
    tree: FragmentTree,
    arena: px_dom::Arena,
}

fn id_of(arena: &px_dom::Arena, id: &str) -> NodeId {
    let document = arena.document();
    core::iter::once(document)
        .chain(arena.descendants(document))
        .find(|n| {
            arena
                .get(*n)
                .and_then(|node| node.attrs())
                .is_some_and(|attrs| {
                    attrs
                        .iter()
                        .any(|a| &*a.name.local == "id" && &*a.value == id)
                })
        })
        .expect("an element with that id")
}

/// `images` are `(id, width, height)` in CSS px.
fn lay(body: &str, css: &str, images: &[(&str, u32, u32)]) -> Laid {
    let dom = px_dom::parse(&format!("<html><body>{body}</body></html>"));
    let quirks = px_css::engine::quirks_mode_of(&dom);
    let arena = dom.arena;
    let mut engine = px_css::engine::StyleEngine::new(800.0, 600.0, quirks);
    engine.add_author_stylesheet(&format!("{BASE} {css}"), "https://example.invalid/a.css");
    let root = engine.style_root_for(&arena);
    engine.resolve(&arena, &root).expect("a root element");
    let table: BTreeMap<NodeId, (u32, u32)> = images
        .iter()
        .map(|(id, w, h)| (id_of(&arena, id), (*w, *h)))
        .collect();
    let tree = layout_document_with_images(&arena, &root, px(800), None, &table).expect("laid out");
    Laid { tree, arena }
}

/// As `lay`, with the `ratio_only` elements marked (an SVG with a viewBox only).
fn lay_ratio(body: &str, css: &str, images: &[(&str, u32, u32)], ratio_only: &[&str]) -> Laid {
    let dom = px_dom::parse(&format!("<html><body>{body}</body></html>"));
    let quirks = px_css::engine::quirks_mode_of(&dom);
    let arena = dom.arena;
    let mut engine = px_css::engine::StyleEngine::new(800.0, 600.0, quirks);
    engine.add_author_stylesheet(&format!("{BASE} {css}"), "https://example.invalid/a.css");
    let root = engine.style_root_for(&arena);
    engine.resolve(&arena, &root).expect("a root element");
    let table: BTreeMap<NodeId, (u32, u32)> = images
        .iter()
        .map(|(id, w, h)| (id_of(&arena, id), (*w, *h)))
        .collect();
    let ro = ratio_only.iter().map(|id| id_of(&arena, id)).collect();
    let tree =
        layout_document_with_pictures(&arena, &root, px(800), None, &table, &ro).expect("laid out");
    Laid { tree, arena }
}

impl Laid {
    fn frag(&self, id: &str) -> (Au, Au, Au, Au) {
        let node = id_of(&self.arena, id);
        let f = self
            .tree
            .in_layout_order()
            .into_iter()
            .filter_map(|(_, i)| self.tree.get(i))
            .find(|f| f.node == Some(node))
            .expect("a fragment for that element");
        (f.inline_offset, f.block_offset, f.size.inline, f.size.block)
    }

    /// `(width, height)` in whole px.
    fn size(&self, id: &str) -> (i32, i32) {
        let (_, _, w, h) = self.frag(id);
        (w.0 / 60, h.0 / 60)
    }

    fn lines(&self) -> Vec<FragmentId> {
        self.tree
            .in_layout_order()
            .into_iter()
            .map(|(_, i)| i)
            .filter(|i| {
                self.tree
                    .get(*i)
                    .is_some_and(|f| f.kind == FragmentKind::Line)
            })
            .collect()
    }
}

#[test]
fn a_block_image_takes_its_intrinsic_size() {
    let l = lay("<img id=i>", "img { display: block }", &[("i", 40, 20)]);
    assert_eq!(l.size("i"), (40, 20));
}

#[test]
fn one_stated_side_makes_the_other_follow_the_ratio() {
    let l = lay(
        "<img id=a width=100><img id=b height=30><img id=c style='width:60px'><img id=d style='height:10px'>",
        "img { display: block }",
        &[("a", 40, 20), ("b", 40, 20), ("c", 40, 20), ("d", 40, 20)],
    );
    assert_eq!(l.size("a"), (100, 50));
    assert_eq!(l.size("b"), (60, 30));
    assert_eq!(l.size("c"), (60, 30));
    assert_eq!(l.size("d"), (20, 10));
}

#[test]
fn two_stated_sides_are_used_as_given_and_css_beats_attributes() {
    let l = lay(
        "<img id=a width=100 height=10><img id=b width=100 height=10 style='width:30px'>",
        "img { display: block }",
        &[("a", 40, 20), ("b", 40, 20)],
    );
    assert_eq!(l.size("a"), (100, 10));
    // The CSS width wins; the height attribute still applies.
    assert_eq!(l.size("b"), (30, 10));
}

#[test]
fn percentages_resolve_against_the_containing_block_width() {
    let l = lay(
        "<img id=a style='width:50%'><img id=b width='25%'>",
        "img { display: block }",
        &[("a", 40, 20), ("b", 40, 20)],
    );
    assert_eq!(l.size("a"), (400, 200));
    assert_eq!(l.size("b"), (200, 100));
}

#[test]
fn min_and_max_bounds_keep_the_ratio_on_an_auto_axis() {
    let l = lay(
        "<img id=a style='max-width:30px'><img id=b style='min-width:100px'>\
         <img id=c style='max-height:10px'><img id=d style='width:200px; max-width:50px'>",
        "img { display: block }",
        &[("a", 40, 20), ("b", 40, 20), ("c", 40, 20), ("d", 40, 20)],
    );
    assert_eq!(l.size("a"), (30, 15));
    assert_eq!(l.size("b"), (100, 50));
    assert_eq!(l.size("c"), (20, 10));
    // A stated width is still bounded; the auto height follows.
    assert_eq!(l.size("d"), (50, 25));
}

#[test]
fn border_box_sizing_takes_padding_and_border_out_of_a_stated_width() {
    let l = lay(
        "<img id=a style='width:100px; box-sizing:border-box; padding:10px; border:5px solid'>",
        "img { display: block }",
        &[("a", 40, 20)],
    );
    // Border box 100 wide: content 70, height by ratio 35, plus 30 of surround.
    assert_eq!(l.size("a"), (100, 65));
}

#[test]
fn an_inline_image_sits_on_the_baseline_of_its_line() {
    // Strut: 8 above the baseline, 2 below. The image is 20 tall on the
    // baseline, so the line is 20 above + 2 below = 22 tall.
    let l = lay("<div>ab<img id=i>cd</div>", "", &[("i", 30, 20)]);
    let (x, _, w, h) = l.frag("i");
    assert_eq!((x.0 / 60, w.0 / 60, h.0 / 60), (20, 30, 20));
    let lines = l.lines();
    assert_eq!(lines.len(), 1);
    let line = l.tree.get(lines[0]).expect("line");
    assert_eq!(line.size.block.0 / 60, 22);
    // The image's bottom edge is on the baseline: top = baseline - 20.
    let (_, y, _, _) = l.frag("i");
    assert_eq!(y.0, line.block_offset.0 + line.baseline.0 - 20 * 60);
}

#[test]
fn an_inline_image_wraps_like_a_word() {
    // 800px wide viewport; two 500px images cannot share a line.
    let l = lay(
        "<div><img id=a><img id=b></div>",
        "",
        &[("a", 500, 10), ("b", 500, 10)],
    );
    let (_, ya, _, _) = l.frag("a");
    let (xb, yb, _, _) = l.frag("b");
    assert_eq!(xb, Au(0));
    assert!(yb > ya);
    assert_eq!(l.lines().len(), 2);
}

#[test]
fn vertical_align_applies_to_an_inline_image() {
    let l = lay(
        "<div>a<img id=i style='vertical-align:middle'>b</div>",
        "",
        &[("i", 10, 40)],
    );
    // Middle: the image's midpoint is half an x-height above the baseline;
    // whatever the number, it is not the baseline case (bottom at baseline).
    let lines = l.lines();
    let line = l.tree.get(lines[0]).expect("line");
    let (_, y, _, h) = l.frag("i");
    assert_ne!(y.0 + h.0, line.block_offset.0 + line.baseline.0);
}

#[test]
fn a_floated_image_shrinks_to_its_size() {
    let l = lay(
        "<img id=i style='float:left; margin:5px'>",
        "",
        &[("i", 40, 20)],
    );
    let (x, y, w, h) = l.frag("i");
    assert_eq!((x.0 / 60, y.0 / 60, w.0 / 60, h.0 / 60), (5, 5, 40, 20));
}

#[test]
fn an_image_widens_a_shrink_to_fit_box() {
    let l = lay(
        "<div id=d style='float:left'><img id=i style='display:block'></div>",
        "",
        &[("i", 123, 20)],
    );
    assert_eq!(l.size("d"), (123, 20));
}

#[test]
fn auto_margins_centre_a_block_image() {
    let l = lay(
        "<img id=i style='margin:0 auto'>",
        "img { display: block }",
        &[("i", 100, 20)],
    );
    let (x, _, w, _) = l.frag("i");
    assert_eq!((x.0 / 60, w.0 / 60), (350, 100));
}

#[test]
fn without_a_picture_the_alt_text_is_the_content() {
    // No entry: the img is an inline element holding "abc".
    let l = lay("<div>x<img id=i alt='abc'>y</div>", "", &[]);
    let lines = l.lines();
    assert_eq!(lines.len(), 1);
    let width: i32 = l
        .tree
        .text_runs(lines[0])
        .iter()
        .map(|r| r.width.0 / 60)
        .sum();
    assert_eq!(width, 50, "x + abc + y at 10px per glyph");
}

#[test]
fn alt_is_ignored_when_there_is_a_picture_and_when_it_is_empty() {
    let with = lay("<div>x<img id=i alt='abc'>y</div>", "", &[("i", 10, 10)]);
    let w: i32 = with
        .tree
        .text_runs(with.lines()[0])
        .iter()
        .map(|r| r.width.0 / 60)
        .sum();
    // x, the atomic inline's object character, y: not the three of "abc".
    assert_eq!(w, 30);
    let empty = lay("<div>x<img id=i alt=''>y</div>", "", &[]);
    let w: i32 = empty
        .tree
        .text_runs(empty.lines()[0])
        .iter()
        .map(|r| r.width.0 / 60)
        .sum();
    assert_eq!(w, 20);
}

#[test]
fn layout_is_the_same_on_repeat_runs_and_the_table_is_cleared() {
    let a = lay("<div>a<img id=i>b</div>", "", &[("i", 33, 17)]);
    let b = lay("<div>a<img id=i>b</div>", "", &[("i", 33, 17)]);
    assert_eq!(a.frag("i"), b.frag("i"));
    // A later layout without the table sees no picture.
    let dom = px_dom::parse("<html><body><div><img id=i alt=zz></div>");
    let quirks = px_css::engine::quirks_mode_of(&dom);
    let arena = dom.arena;
    let mut engine = px_css::engine::StyleEngine::new(800.0, 600.0, quirks);
    engine.add_author_stylesheet(BASE, "https://example.invalid/a.css");
    let root = engine.style_root_for(&arena);
    engine.resolve(&arena, &root).expect("root");
    let tree = px_layout::block::layout_document(&arena, &root, px(800)).expect("tree");
    let img = id_of(&arena, "i");
    assert!(
        tree.in_layout_order()
            .into_iter()
            .filter_map(|(_, i)| tree.get(i))
            .all(|f| f.node != Some(img) || f.kind != FragmentKind::Block),
        "no block fragment for an image that has no picture"
    );
}

#[test]
fn degenerate_pictures_and_huge_stated_sizes_do_not_break_layout() {
    let l = lay(
        "<img id=a style='width:99999999px'><img id=b width=99999999999999999999>",
        "img { display: block }",
        &[("a", 1, 1), ("b", 0, 5)],
    );
    let (w, h) = l.size("a");
    assert!(w <= 1_000_000 && h <= 1_000_000);
}

#[test]
fn a_ratio_only_picture_fills_the_containing_width() {
    // Intrinsic 300x150 (the ratio 2:1), but no size of its own: 800 wide.
    let l = lay_ratio(
        "<img id=i>",
        "img { display: block }",
        &[("i", 300, 150)],
        &["i"],
    );
    assert_eq!(l.size("i"), (800, 400));
    // Inside a 200px box it is 200 wide; a stated width still wins.
    let l = lay_ratio(
        "<div style='width:200px'><img id=a><img id=b width=50></div>",
        "img { display: block }",
        &[("a", 300, 150), ("b", 300, 150)],
        &["a", "b"],
    );
    assert_eq!(l.size("a"), (200, 100));
    assert_eq!(l.size("b"), (50, 25));
    // Without the mark, the intrinsic size.
    let l = lay(
        "<div style='width:200px'><img id=a></div>",
        "img { display: block }",
        &[("a", 300, 150)],
    );
    assert_eq!(l.size("a"), (300, 150));
    // Max-width bounds it, the ratio follows.
    let l = lay_ratio(
        "<img id=i style='max-width:100px'>",
        "img { display: block }",
        &[("i", 300, 150)],
        &["i"],
    );
    assert_eq!(l.size("i"), (100, 50));
}

#[test]
fn a_picture_that_may_shrink_still_says_how_wide_it_would_like_to_be() {
    // A box as wide as what is in it, around a picture that is never wider than that box
    // (CSS Sizing 3, section 5.2): the picture's own width decides.
    let l = lay(
        "<div class=f><img id=a style='max-width:100%'></div>\
         <div class=f><img id=b style='width:100%'></div>\
         <div class=f><img id=c width='50%'></div>\
         <div class=f style='max-width:30px'><img id=d style='max-width:100%; height:auto'></div>",
        ".f { float: left; clear: left } img { display: block }",
        &[("a", 40, 20), ("b", 40, 20), ("c", 40, 20), ("d", 40, 20)],
    );
    assert_eq!(l.size("a"), (40, 20));
    assert_eq!(l.size("b"), (40, 20));
    // Half of a box that it made as wide as itself.
    assert_eq!(l.size("c"), (20, 10));
    assert_eq!(l.size("d"), (30, 15));
}

#[test]
fn a_picture_with_a_relative_width_does_not_keep_its_box_from_shrinking() {
    let l = lay(
        "<div style='display:flex; width:60px'><div id=a><img id=i style='width:100%'></div>\
         <div id=b>XXXXX</div></div>",
        "img { display: block } #b { flex: none }",
        &[("i", 400, 200)],
    );
    assert_eq!(l.size("a").0, 10);
    assert_eq!(l.size("b").0, 50);
    assert_eq!(l.size("i"), (10, 5));
}

/// What nearly every shop writes: how large the file is in its attributes, so that a browser
/// knows its shape at once, and in the style that it is as wide as there is room for.
#[test]
fn a_style_of_auto_wins_over_the_attribute() {
    let body = "<div style='width:300px'><img id=a width=800 height=600 style='width:100%;height:auto'>\
                <img id=b width=800 height=600 style='max-width:100%;height:auto'>\
                <img id=c width=80 height=60 style='width:auto'></div>";
    let css = "img { display: block }";
    let there = lay(
        body,
        css,
        &[("a", 400, 300), ("b", 400, 300), ("c", 40, 40)],
    );
    assert_eq!(there.size("a"), (300, 225));
    assert_eq!(there.size("b"), (300, 225));
    assert_eq!(there.size("c"), (60, 60));
    // Before they are there they have the same room, by the shape in their attributes.
    let coming = lay(body, css, &[("a", 0, 0), ("b", 0, 0), ("c", 0, 0)]);
    assert_eq!(coming.size("a"), (300, 225));
    assert_eq!(coming.size("b"), (300, 225));
    assert_eq!(coming.size("c"), (80, 60));
}

#[test]
fn a_picture_on_its_way_that_says_nothing_has_no_size() {
    let l = lay(
        "<img id=a><img id=b width=50><img id=c style='width:30px;height:20px'>",
        "img { display: block }",
        &[("a", 0, 0), ("b", 0, 0), ("c", 0, 0)],
    );
    assert_eq!(l.size("a"), (0, 0));
    assert_eq!(l.size("b"), (50, 0));
    assert_eq!(l.size("c"), (30, 20));
}

#[test]
fn the_style_gives_a_picture_another_shape() {
    let l = lay(
        "<img id=a style='width:100px;aspect-ratio:1/1'>\
         <img id=b style='width:100px;aspect-ratio:auto 1/1'>\
         <img id=c style='aspect-ratio:2'><img id=d style='height:50px;aspect-ratio:3/2'>\
         <img id=e style='width:100px;aspect-ratio:1;padding:0 10px;box-sizing:border-box'>",
        "img { display: block }",
        &[
            ("a", 40, 20),
            ("b", 40, 20),
            ("c", 40, 40),
            ("d", 9, 9),
            ("e", 40, 20),
        ],
    );
    assert_eq!(l.size("a"), (100, 100));
    assert_eq!(l.size("b"), (100, 50));
    assert_eq!(l.size("c"), (40, 20));
    assert_eq!(l.size("d"), (75, 50));
    // As wide as it is high with its padding.
    assert_eq!(l.size("e"), (100, 100));
}

/// Icons are written like this: as large as the words beside them.
#[test]
fn an_inline_svg_is_as_large_as_its_attributes_say_in_any_unit() {
    let l = lay(
        "<div style='width:200px;font-size:20px'><svg id=a width='1em' height='1em'></svg>\
         <svg id=b width='50%' height=30></svg><svg id=c width=40 height=40 style='width:10px'>\
         </svg></div>",
        "svg { display: block }",
        &[("a", 16, 16), ("b", 300, 30), ("c", 40, 40)],
    );
    assert_eq!(l.size("a"), (20, 20));
    assert_eq!(l.size("b"), (100, 30));
    assert_eq!(l.size("c"), (10, 40));
}

/// Many boxes with one picture (40 by 20) in each, by the style of the box and the picture.
fn each(cases: &[(&str, &str, (i32, i32))], ratio_only: bool) {
    let mut body = String::new();
    let ids: Vec<String> = (0..cases.len()).map(|i| format!("i{i}")).collect();
    for ((around, own, _), id) in cases.iter().zip(&ids) {
        body += &format!("<div style='{around}'><img id={id} style='{own}'></div>");
    }
    let images: Vec<(&str, u32, u32)> = ids.iter().map(|i| (i.as_str(), 40, 20)).collect();
    let marks: Vec<&str> = if ratio_only {
        ids.iter().map(String::as_str).collect()
    } else {
        Vec::new()
    };
    let l = lay_ratio(&body, "img { display: block }", &images, &marks);
    for ((around, own, want), id) in cases.iter().zip(&ids) {
        assert_eq!(l.size(id), *want, "`{own}` in `{around}`");
    }
}

#[test]
fn a_picture_in_a_grid_keeps_its_size_and_its_shape() {
    let grid = "display: grid; width: 200px";
    let stretched = "display: grid; width: 200px; justify-items: stretch";
    each(
        &[
            (grid, "", (40, 20)),
            (grid, "height: 40px", (80, 40)),
            (grid, "width: 60px", (60, 30)),
            (grid, "max-width: 30px", (30, 15)),
            ("display: grid; width: 200px; height: 90px", "", (40, 20)),
            (stretched, "", (200, 100)),
            (stretched, "height: 10px", (200, 10)),
        ],
        false,
    );
}

#[test]
fn a_picture_without_a_size_takes_the_room_there_is_in_a_flex_box_or_a_grid() {
    let column = "display: flex; flex-direction: column; align-items: flex-start; width: 80px";
    let row = "display: flex; align-items: flex-start; width: 80px";
    each(
        &[
            (column, "", (80, 40)),
            (column, "height: 10px", (20, 10)),
            (column, "max-height: 10px", (20, 10)),
            (column, "margin: 0 10px", (60, 30)),
            (row, "", (80, 40)),
            (row, "height: 10px", (20, 10)),
            ("display: grid; width: 80px", "", (80, 40)),
            // One as wide as what is in it gets nothing from it.
            ("display: inline-block", "", (0, 0)),
            ("display: inline-block", "height: 10px", (20, 10)),
        ],
        true,
    );
}

#[test]
fn a_flex_box_that_changes_the_width_of_a_picture_leaves_it_its_shape() {
    each(
        &[
            (
                "display: flex; flex-direction: column; width: 80px",
                "",
                (80, 40),
            ),
            (
                "display: flex; align-items: flex-start; width: 20px",
                "min-width: 0",
                (20, 10),
            ),
        ],
        false,
    );
}

#[test]
fn a_height_and_a_shape_make_a_width() {
    let cases = [
        ("", "height: 20px", (40, 20)),
        ("", "max-height: 20px", (40, 20)),
        ("", "min-height: 20px; max-width: 30px", (30, 20)),
        ("", "height: 20px; padding: 4px", (48, 28)),
        (
            "",
            "height: 20px; padding: 4px; box-sizing: border-box",
            (40, 20),
        ),
        ("height: 60px", "height: 50%", (60, 30)),
        ("display: flow-root", "height: 20px; float: left", (40, 20)),
        ("display: inline-block", "height: 20px", (40, 20)),
        ("display: flex", "height: 20px", (40, 20)),
        ("display: flex; height: 36px", "", (72, 36)),
        (
            "display: flex; align-items: flex-start",
            "width: 30px",
            (30, 15),
        ),
        (
            "display: flex; flex-direction: column; width: 80px",
            "",
            (80, 40),
        ),
        ("display: grid; width: 80px", "", (80, 40)),
        ("display: grid; width: 80px", "height: 10px", (20, 10)),
        (
            "position: relative; height: 50px",
            "position: absolute; top: 2px; bottom: 2px",
            (92, 46),
        ),
    ];
    let mut body = String::new();
    for (i, (around, own, _)) in cases.iter().enumerate() {
        body += &format!(
            "<div style='{around}'><div id=b{i} style='aspect-ratio: 2; {own}'></div></div>"
        );
    }
    let l = lay(&body, "", &[]);
    for (i, (around, own, want)) in cases.iter().enumerate() {
        assert_eq!(l.size(&format!("b{i}")), *want, "`{own}` in `{around}`");
    }
}

/// A height that is known makes the width of a picture by its shape, also where the box
/// around it is as wide as what is in it. A logo of 400 by 100 is 160 wide at 40.
#[test]
fn a_height_that_is_known_says_how_wide_a_picture_is_to_what_is_around_it() {
    let logo = [("i", 400, 100)];
    let in_a_line = "<div id=o><img id=i></div>";
    for css in [
        "#o { display: inline-block; height: 40px } #i { height: 100% }",
        "#o { float: left; height: 80px } #i { height: 50% }",
        "#o { float: left; display: flex; height: 40px }",
        "#o { float: left; display: flex; height: 40px } #i { max-height: 100% }",
    ] {
        let l = lay(in_a_line, css, &logo);
        assert_eq!(l.size("i"), (160, 40), "{css}");
        assert_eq!(l.size("o").0, 160, "{css}");
    }
    // Through boxes that are stretched to it.
    let l = lay(
        "<div id=h><div id=o><img id=i></div><div id=n>x</div></div>",
        "#h { display: flex; height: 40px } #i { height: 100%; display: block }",
        &logo,
    );
    assert_eq!((l.size("i"), l.size("o")), ((160, 40), (160, 40)));
    // Not where nothing says how high it is.
    let l = lay(in_a_line, "#o { float: left } #i { height: 100% }", &logo);
    assert_eq!(l.size("i"), (400, 100));
}

/// The least width of a picture in a row is by its height, whatever its `width` says, and in
/// a column its least height is by its width (css-flexbox-1, section 4.5).
#[test]
fn a_picture_in_a_flex_container_gives_way_down_to_its_shape() {
    let html = "<div id=o><img id=i></div>";
    let square = [("i", 16, 16)];
    let css = "#o { display: flex; width: 0 } #i { width: 100px; height: 30px }";
    assert_eq!(lay(html, css, &square).size("i"), (30, 30));
    let css = "#o { display: flex; flex-direction: column; height: 0 } \
               #i { width: 30px; height: 100px }";
    assert_eq!(lay(html, css, &square).size("i"), (30, 30));
}

/// CSS 2.1, 10.3.7 and 10.6.4: a box that is out of the flow and has no `top` or `left` is
/// where it would be in the flow. After text that is under the line for a block, as a menu
/// under its word, and on the line for what is on lines. Letters are 5 wide, lines 20 high.
#[test]
fn what_is_out_of_the_flow_is_where_it_would_be_in_the_text() {
    let at = |body: &str, css: &str| {
        let css = format!(
            "#o {{ width: 100px; font: 5px/20px Ahem }} \
                           #m {{ position: absolute; width: 30px }} {css}"
        );
        let (x, y, ..) = lay(body, &css, &[]).frag("m");
        (x.0 / 60, y.0 / 60)
    };
    let after = "<div id=o>word<div id=m>menu</div></div>";
    let before = "<div id=o><div id=m>menu</div>word</div>";
    let on_line = "<div id=o>word<span id=m>menu</span> more</div>";
    assert_eq!(at(after, ""), (0, 20));
    assert_eq!(at(before, ""), (0, 0));
    assert_eq!(at(on_line, ""), (20, 0));
    // The second line, among blocks, after a break and after a box on the line.
    assert_eq!(
        at("<div id=o>one<br>two<span id=m>x</span></div>", ""),
        (15, 20)
    );
    assert_eq!(
        at("<div id=o><div>a</div>one<div id=m>x</div></div>", ""),
        (0, 30)
    );
    assert_eq!(at("<div id=o>one<br><div id=m>x</div></div>", ""), (0, 20));
    assert_eq!(
        at(
            "<div id=o><b>x</b><span id=m>x</span></div>",
            "b { display: inline-block; width: 40px }"
        ),
        (40, 0)
    );
    // Centered, and read from the right.
    assert_eq!(
        at(on_line, "#o { text-align: center }").0,
        (100 - 45) / 2 + 20
    );
    assert_eq!(
        at(
            "<div id=o><span id=m>x</span></div>",
            "#o { text-align: center }"
        ),
        (50, 0)
    );
    assert_eq!(at(after, "#o { direction: rtl }"), (70, 20));
    assert_eq!(
        at("<div id=o><div id=m>x</div></div>", "#o { direction: rtl }"),
        (70, 0)
    );
    assert_eq!(
        at(
            "<div id=o>אבג<span id=m>x</span></div>",
            "#o { direction: rtl }"
        ),
        (100 - 15 - 30, 0)
    );
    // Its margin counts from there.
    assert_eq!(at(after, "#m { margin: 5px 0 0 7px }"), (7, 25));
}
