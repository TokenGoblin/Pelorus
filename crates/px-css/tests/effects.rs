#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

//! Filters, shapes, masks and shadows as a page writes them.

use app_units::Au;
use px_css::effects::{
    self, Blend, Composite, Effects, Filter, ONE, Outline, Reach, Shadow, mask_urls, text_shadows,
};
use px_css::engine::StyleEngine;
use px_css::image_style::RefBox;
use px_css::script::supports;
use px_css::view::{Dom, with_dom};
use px_dom::NodeId;

/// What `ask` says of an element with `style`.
fn of<T>(style: &str, ask: impl FnOnce(Dom<'_>, NodeId) -> T) -> T {
    let mut dom = px_dom::parse("<!doctype html><body><p id=p>x");
    let mut engine = StyleEngine::new(800.0, 600.0, selectors::matching::QuirksMode::NoQuirks);
    engine.add_author_stylesheet(&format!("p{{{style}}}"), "https://e.invalid/css/a.css");
    let root = engine.style_document(&mut dom.arena).expect("styled");
    let p = dom
        .arena
        .descendants(dom.arena.document())
        .find(|n| {
            let node = dom.arena.get(*n).and_then(|n| n.attrs());
            node.is_some_and(|a| a.iter().any(|a| &*a.value == "p"))
        })
        .expect("the paragraph");
    with_dom(&dom.arena, &root, |view| ask(view, p)).expect("a view")
}

fn effects(style: &str) -> Effects {
    of(style, effects::effects)
}

/// A gray pixel is still that gray, and full red is `red`.
fn colors(filter: &str) -> ([i32; 3], [i32; 3]) {
    let made = effects(&format!("filter:{filter}")).filters;
    let [Filter::Colors(m)] = made[..] else {
        panic!("{filter}: {made:?}")
    };
    let of = |c: [i64; 3]| {
        m.map(|row| {
            let sum: i64 = (0..3).map(|i| i64::from(row[i]) * c[i]).sum();
            i32::try_from((sum + i64::from(row[3]) * 255 + i64::from(ONE / 2)) >> 16).unwrap()
        })
    };
    (of([100, 100, 100]), of([255, 0, 0]))
}

#[test]
fn filters_are_sums_of_colours() {
    assert_eq!(colors("grayscale(1)"), ([100; 3], [54; 3]));
    assert_eq!(colors("grayscale(0)"), ([100; 3], [255, 0, 0]));
    assert_eq!(colors("saturate(100%)"), ([100; 3], [255, 0, 0]));
    assert_eq!(colors("brightness(.5)").0, [50; 3]);
    assert_eq!(colors("brightness(2)").0, [200; 3]);
    assert_eq!(colors("contrast(0)").0, [128; 3]);
    assert_eq!(colors("invert(1)"), ([155; 3], [0, 255, 255]));
    assert_eq!(colors("hue-rotate(360deg)"), ([100; 3], [255, 0, 0]));
    let (gray, red) = colors("sepia(1)");
    assert!(
        gray[0] > gray[1] && gray[1] > gray[2] && red[0] == 100,
        "{gray:?} {red:?}"
    );
}

#[test]
fn a_list_of_filters_keeps_its_order() {
    let made = effects("color:#010203;filter:opacity(50%) blur(2px) drop-shadow(1px -2px 4px)");
    let shadow = Shadow {
        x: Au::from_px(1),
        y: Au::from_px(-2),
        blur: Au::from_px(4),
        color: [1, 2, 3, 255],
    };
    assert_eq!(
        made.filters,
        [
            Filter::Fade(ONE / 2),
            Filter::Blur(Au::from_px(2)),
            Filter::Shadow(shadow)
        ]
    );
    assert_eq!(effects("filter:none"), Effects::default());
    let glass = effects("-webkit-backdrop-filter:blur(1px);backdrop-filter:blur(3px)");
    assert_eq!(glass.behind, [Filter::Blur(Au::from_px(3))]);
    // However many are written, a page cannot ask for work without end.
    let many = format!("filter:{}", "blur(1px) ".repeat(500));
    assert!(effects(&many).filters.len() <= 16);
}

#[test]
fn shapes_and_the_old_clip() {
    let outline = |style: &str| effects(style).outline.map(|(o, _)| o);
    let circle = outline("clip-path:circle(farthest-side at 0 0)");
    let Some(Outline::Ellipse { x, y, .. }) = circle else {
        panic!("{circle:?}")
    };
    assert_eq!((x, y), (Reach::Farthest, None));
    let Some(Outline::Polygon { even_odd, corners }) =
        outline("clip-path:polygon(evenodd, 0 0, 100% 0, 50% 100%)")
    else {
        panic!("a polygon")
    };
    assert!(even_odd && corners.len() == 3);
    assert!(matches!(
        outline("clip-path:inset(1px round 2px)"),
        Some(Outline::Inset { .. })
    ));
    let made = effects("clip-path:content-box").outline;
    assert_eq!(made, Some((Outline::Box, RefBox::Content)));
    // `clip` is only for what is positioned.
    assert_eq!(outline("clip:rect(0 0 0 0)"), None);
    let side = |v| Some(Au::from_px(v));
    assert_eq!(
        outline("position:absolute;clip:rect(1px, auto, 3px, 4px)"),
        Some(Outline::Rect([side(1), None, side(3), side(4)]))
    );
}

#[test]
fn masks_have_layers_and_pictures_to_load() {
    let made = effects(
        "mask:url(a.svg) center/contain no-repeat, linear-gradient(red,blue) luminance;\
         mask-composite:intersect,add",
    );
    let of: Vec<_> = made
        .mask
        .iter()
        .map(|m| (m.composite, m.luminance))
        .collect();
    assert_eq!(of, [(Composite::Intersect, false), (Composite::Add, true)]);
    let url = made.mask[0].picture.url();
    assert_eq!(url, Some("https://e.invalid/css/a.svg"));
    let urls = of_urls("-webkit-mask-image:url(a.svg),none,url('/b.png')");
    assert_eq!(
        urls,
        ["https://e.invalid/css/a.svg", "https://e.invalid/b.png"]
    );
    assert!(of_urls("mask-image:none").is_empty());
}

fn of_urls(style: &str) -> Vec<String> {
    of(style, mask_urls)
}

#[test]
fn text_has_shadows_and_boxes_blend() {
    let made = of("color:#fff;text-shadow:1px 2px, 0 0 4px red", text_shadows);
    assert_eq!(made.len(), 2);
    assert_eq!((made[0].color, made[0].blur), ([255; 4], Au(0)));
    // A shadow is blurred by half of its radius, and a filter by all of it.
    assert_eq!(
        (made[1].color, made[1].blur),
        ([255, 0, 0, 255], Au::from_px(2))
    );
    assert_eq!(effects("mix-blend-mode:multiply").blend, Blend::Multiply);
    assert_eq!(
        effects("mix-blend-mode:plus-lighter").blend,
        Blend::PlusLighter
    );
}

#[test]
fn a_page_can_ask_for_them() {
    for yes in [
        "backdrop-filter:blur(1px)",
        "clip-path:polygon(0 0,1px 1px,2px 0)",
        "mask-image:url(a.svg)",
        "background-clip:text",
        "-webkit-background-clip:text",
        "mix-blend-mode:screen",
    ] {
        assert!(supports(yes), "{yes}");
    }
}
