//! What is out of sight is left out of the list of a scrolled page, and nobody sees that.

use px_layout::geom::{LogicalSize, px};
use px_layout::scroll::Positions;
use px_paint::build::build_scene;
use px_paint::fonts::LayoutFonts;
use px_paint::raster::rasterize_with;
use px_paint::scene::Scene;

const UA: &str = "html, body, div, p { display: block } head, style { display: none } \
     body { margin: 0; font: 16px/20px 'Noto Sans' } p { margin: 0 } \
     .big { font-size: 90px; line-height: 20px; color: #a00 } \
     .turned { transform: rotate(30deg); width: 300px } .soft { filter: blur(3px) } \
     .bar { position: fixed; top: 0; left: 400px; background: #dde }";

fn scene(html: &str) -> Scene {
    let dom = px_dom::parse(html);
    let quirks = px_css::engine::quirks_mode_of(&dom);
    let arena = dom.arena;
    let mut engine = px_css::engine::StyleEngine::new(800.0, 200.0, quirks);
    engine.add_author_stylesheet(UA, "about:ua");
    let root = engine.style_root_for(&arena);
    assert!(engine.resolve(&arena, &root).is_some());
    let tree = px_layout::block::layout_document(&arena, &root, px(800)).expect("laid out");
    build_scene(&arena, &root, &tree, px(800), px(200), &Default::default())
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
