//! Boxes that are turned out of the plane of the page (css-transforms-2), as the pixels that
//! come out and as what a point is on.

use px_layout::geom::px;
use px_paint::Item;
use px_paint::raster::rasterize;
use px_paint::scene::Scene;

const UA: &str = "html, body, div, p { display: block } \
     head, style, script, title, meta, link { display: none } \
     body { margin: 0 } div { position: absolute; left: 0; top: 0 }";

fn scene_of(css: &str, body: &str) -> (px_dom::Arena, Scene) {
    let dom = px_dom::parse(&format!("<!doctype html><body>{body}"));
    let quirks = px_css::engine::quirks_mode_of(&dom);
    let mut engine = px_css::engine::StyleEngine::new(200.0, 200.0, quirks);
    engine.add_author_stylesheet(UA, "about:ua");
    engine.add_author_stylesheet(css, "x:test");
    let root = engine.style_root_for(&dom.arena);
    assert!(engine.resolve(&dom.arena, &root).is_some());
    let tree = px_layout::block::layout_document(&dom.arena, &root, px(200)).expect("laid out");
    let images = px_paint::ImageSet::default();
    let scene = px_paint::build_scene(&dom.arena, &root, &tree, px(200), px(200), &images);
    (dom.arena, scene)
}

/// The colours at these points.
fn colors(css: &str, body: &str, at: &[(u32, u32)]) -> String {
    let (_, scene) = scene_of(css, body);
    assert!(scene.list.clips_balanced());
    let cv = rasterize(&scene.list, 200, 200).expect("drawn");
    let name = |p: &(u32, u32)| match cv.pixel(p.0, p.1) {
        Some([255, 0, 0, _]) => 'r',
        Some([0, 0, 255, _]) => 'b',
        Some([0, 128, 0, _]) => 'g',
        Some([255, 255, 255, _]) => '.',
        _ => '?',
    };
    at.iter().map(name).collect()
}

#[test]
fn what_is_nearer_is_larger() {
    // Half as far away: twice as large, about the middle of what looks at it.
    let css = "#a { width: 100px; height: 100px; perspective: 100px } \
         #b { left: 40px; top: 40px; width: 20px; height: 20px; background: red; \
              transform: translateZ(50px) }";
    let body = "<div id=a><div id=b></div></div>";
    let at = [(31, 31), (68, 68), (28, 50), (72, 50)];
    assert_eq!(colors(css, body, &at), "rr..");
    // And about a corner of it.
    let corner = format!("{css} #a {{ perspective-origin: 0 0 }}");
    let at = [(82, 82), (118, 118), (78, 100), (122, 100)];
    assert_eq!(colors(&corner, body, &at), "rr..");
    // Without anything that looks at it nothing changes.
    let none = format!("{css} #a {{ perspective: none }}");
    assert_eq!(colors(&none, body, &[(41, 41), (38, 50), (62, 50)]), "r..");
    // Behind who looks at it, it is not seen.
    let behind = format!("{css} #b {{ transform: translateZ(120px) }}");
    assert_eq!(colors(&behind, body, &[(50, 50), (45, 45)]), "..");
}

#[test]
fn a_door_that_opens_is_higher_where_it_is_near() {
    let css = "#a { width: 100px; height: 100px; top: 50px; background: red; \
              transform-origin: 0 50%; transform: perspective(200px) rotateY(-60deg) }";
    // The right side comes nearer: it is where the left one is not yet.
    let at = [(2, 60), (80, 45), (2, 45), (80, 155), (90, 100), (86, 100)];
    assert_eq!(colors(css, "<div id=a></div>", &at), "rr.r.r");
}

#[test]
fn the_sides_of_a_cube_are_where_it_turns_them() {
    let css = "#c, #c div { width: 100px; height: 100px } \
         #c { transform-style: preserve-3d } \
         #f { background: red; transform: translateZ(50px) } \
         #r { background: blue; transform: rotateY(90deg) translateZ(50px) } \
         #k { background: green; transform: rotateY(180deg) translateZ(50px) }";
    let body = "<div id=c><div id=f></div><div id=r></div><div id=k></div></div>";
    let turned = |by: &str| {
        let css = format!("{css} #c {{ transform: {by} }}");
        colors(&css, body, &[(20, 50), (80, 50)])
    };
    assert_eq!(turned("none"), "rr");
    assert_eq!(turned("rotateY(-90deg)"), "bb");
    assert_eq!(turned("rotateY(180deg)"), "gg");
    assert_eq!(turned("rotateY(-60deg)"), "rb");
    // What makes one picture of it leaves what is on it flat.
    let flat = format!("{css} #c {{ transform: rotateY(-90deg); overflow: hidden }}");
    assert_eq!(colors(&flat, body, &[(20, 50), (80, 50)]), "..");
}

#[test]
fn a_point_is_on_what_is_drawn_there() {
    let css = "#a { width: 100px; height: 100px; perspective: 100px } \
         #b { left: 40px; top: 40px; width: 20px; height: 20px; background: red; \
              transform: translateZ(50px) }";
    let (arena, scene) = scene_of(css, "<div id=a><div id=b></div></div>");
    let size = px_layout::geom::LogicalSize {
        inline: px(200),
        block: px(200),
    };
    let still = px_layout::scroll::Positions::default();
    let id = |x, y| {
        let node = scene.hit((x, y), &still, size).map(|h| h.node)?;
        let attrs = arena.get(node)?.attrs()?;
        attrs.first().map(|a| a.value.to_string())
    };
    assert_eq!(id(32, 32).as_deref(), Some("b"));
    assert_eq!(id(26, 26).as_deref(), Some("a"));
}

#[test]
fn hostile_depth_draws_nothing_and_does_not_fail() {
    let body = "<div id=a><div id=b><div id=c>x</div></div></div>";
    let many = [
        "perspective(0.001px) rotateX(89.99999deg) translateZ(1e30px)",
        "matrix3d(1e30,1e30,1e30,1e30,-1e30,1,1,1,1,1,1,1,1e30,1e30,1e30,1e-30)",
        "scale3d(1e38, 1e38, 1e38) rotate3d(1, 1, 1, 45deg)",
        "perspective(1px) translate3d(1e9px, -1e9px, 0.9999999px)",
        "matrix3d(0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0)",
    ];
    for one in many {
        for two in many {
            let css = format!(
                "div {{ width: 50px; height: 50px; background: red; perspective: 1px; \
                 transform-style: preserve-3d }} #a, #c {{ transform: {one} }} \
                 #b {{ transform: {two} }}"
            );
            let (_, scene) = scene_of(&css, body);
            assert!(rasterize(&scene.list, 200, 200).is_ok());
            let turns = |i: &&Item| matches!(i, Item::PushTurn { .. });
            assert!(scene.list.items.iter().filter(turns).count() < 12);
        }
    }
}
