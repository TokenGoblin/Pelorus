//! What is out of sight is left out of the list of a scrolled page, and nobody sees that.

use px_layout::geom::{LogicalSize, px};
use px_layout::scroll::Positions;
use px_paint::ImageSet;
use px_paint::build::build_scene;
use px_paint::fonts::LayoutFonts;
use px_paint::raster::rasterize_with;
use px_paint::scene::Scene;

const UA: &str = "html, body, div, p { display: block } head, style { display: none } \
     body { margin: 0; font: 16px/20px 'Noto Sans' } p { margin: 0 } \
     .big { font-size: 90px; line-height: 20px; color: #a00 } \
     .turned { transform: rotate(30deg); width: 300px } .soft { filter: blur(3px) } \
     .bar { position: fixed; top: 0; left: 400px; background: #dde } \
     .s { height: 300px } .in { height: 30px; background: #ff0 } \
     .b { height: 100px; border: 10px solid #0f0; \
     background: linear-gradient(red 50%, blue 50%) fixed } .t { transform: scale(1, 2) }";

fn scene(html: &str) -> Scene {
    scene_with(html, &ImageSet::default())
}

fn scene_with(html: &str, images: &ImageSet) -> Scene {
    let dom = px_dom::parse(html);
    let quirks = px_css::engine::quirks_mode_of(&dom);
    let arena = dom.arena;
    let mut engine = px_css::engine::StyleEngine::new(800.0, 200.0, quirks);
    engine.add_author_stylesheet(UA, "about:ua");
    let root = engine.style_root_for(&arena);
    assert!(engine.resolve(&arena, &root).is_some());
    let tree = px_layout::block::layout_document(&arena, &root, px(800)).expect("laid out");
    build_scene(&arena, &root, &tree, px(800), px(200), images)
}

#[test]
fn text_that_is_out_of_sight_is_not_in_the_list_and_not_missed() {
    let line = |i: usize| match i % 30 {
        7 => format!("<p class=big>Large {i}</p>"),
        13 => format!("<p class=turned>Turned as far as it goes {i}</p>"),
        21 => format!("<p class=soft>Soft {i}</p>"),
        _ => format!("<p>Line {i} of many lines</p>"),
    };
    let html: String = (0..200).map(line).collect();
    let still = scene(&html);
    let (width, height) = (800, 200);
    let size = |h: i32| LogicalSize {
        inline: px(width),
        block: px(h),
    };
    let whole = still.draw_still(size(4000), &mut |_, _| {});
    let picture = rasterize_with(&whole, 800, 4000, &LayoutFonts).expect("drawn");
    let row = 800 * 4;
    for y in [0, 137, 1000, 2411, 3800] {
        let at = Positions {
            document: (0, y),
            ..Positions::default()
        };
        let list = still.at(&at, size(height));
        assert!(list.glyphs.len() * 3 < whole.glyphs.len(), "{y}");
        let seen = rasterize_with(&list, 800, 200, &LayoutFonts).expect("drawn");
        for r in 0..200 {
            // But for the bar at the side.
            let (a, b) = (r * row, r * row + 700 * 4);
            let from = (y as usize + r) * row;
            assert_eq!(
                seen.pixels[a..b],
                picture.pixels[from..from + 700 * 4],
                "row {r} at {y}"
            );
        }
    }

    // What does not move with the page is there wherever it is scrolled to.
    let html = format!("<div class=bar>Menu</div>{html}");
    let fixed = scene(&html);
    let at = Positions {
        document: (0, 3000),
        ..Positions::default()
    };
    let list = fixed.at(&at, size(height));
    let seen = rasterize_with(&list, 800, 200, &LayoutFonts).expect("drawn");
    let corner = |x: usize| &seen.pixels[(3 * 800 + x) * 4..][..3];
    assert_eq!(corner(402), [0xdd, 0xdd, 0xee]);
}

#[test]
fn a_background_that_does_not_scroll_is_seen_through_its_box() {
    let images = ImageSet {
        window: Some((px(800), px(200))),
        ..ImageSet::default()
    };
    let colors = |class: &str, y: i32, rows: &[usize]| -> Vec<[u8; 3]> {
        let body = format!(
            "<div class=s></div><div class='b {class}'><div class=in></div></div><div class=s>"
        );
        let at = Positions {
            document: (0, y),
            ..Positions::default()
        };
        let size = LogicalSize {
            inline: px(800),
            block: px(200),
        };
        let list = scene_with(&body, &images).at(&at, size);
        let seen = rasterize_with(&list, 800, 200, &LayoutFonts).expect("drawn");
        let of = |r: &usize| seen.pixels[(r * 800 + 400) * 4..][..3].try_into().unwrap();
        rows.iter().map(of).collect()
    };
    let (red, blue, green) = ([255, 0, 0], [0, 0, 255], [0, 255, 0]);
    let (yellow, white) = ([255, 255, 0], [255; 3]);
    // The box is from 40 to 160, and what is in it moves with it.
    assert_eq!(
        colors("", 260, &[39, 45, 65, 85, 99, 100, 149, 155, 161]),
        [white, green, yellow, red, red, blue, blue, green, white]
    );
    assert_eq!(
        colors("", 220, &[79, 85, 105, 125, 189, 195]),
        [white, green, yellow, blue, blue, green]
    );
    assert_eq!(colors("", 320, &[25, 85, 95]), [red, red, green]);
    // It scrolls in a box that is turned or made larger.
    assert_eq!(colors("t", 220, &[85, 120, 150]), [yellow, red, blue]);
}
