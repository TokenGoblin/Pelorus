//! How large a frame is, with the page in it: that of no picture and no text.

use std::collections::{BTreeMap, BTreeSet};

use px_layout::geom::{Au, px};

/// The boxes of the elements that are frames, in order: x, y, width, height.
fn boxes(body: &str) -> Vec<(i32, i32, i32, i32)> {
    let src = format!("<!doctype html><body>{body}");
    let mut dom = px_dom::parse(&src);
    let mut engine =
        px_css::engine::StyleEngine::new(400.0, 300.0, px_css::engine::quirks_mode_of(&dom));
    engine.add_user_agent_stylesheet(
        "html, body, div { display: block } head, style { display: none }",
        "about:ua",
    );
    let root = engine
        .style_document(&mut dom.arena)
        .expect("it can be styled");
    let arena = &dom.arena;
    let all = arena.descendants(arena.document());
    let frames: Vec<_> = all
        .filter(|n| arena.get(*n).is_some_and(|n| n.is_html("iframe")))
        .collect();
    let tree = px_layout::replaced::layout_document_with_frames(
        arena,
        &root,
        (px(400), Some(px(300))),
        (&BTreeMap::new(), &BTreeSet::new()),
        BTreeMap::new(),
        frames.iter().copied().collect(),
    )
    .expect("it can be laid out");
    let find = |n| {
        let mut all = tree.in_layout_order().into_iter();
        let f = all.find_map(|(_, f)| tree.get(f).filter(|f| f.node == Some(n)));
        let f = f.expect("it has a box");
        let r = |a: Au| a.to_nearest_px();
        (
            r(f.inline_offset),
            r(f.block_offset),
            r(f.size.inline),
            r(f.size.block),
        )
    };
    frames.into_iter().map(find).collect()
}

fn size(frame: &str) -> (i32, i32) {
    let b = boxes(frame);
    (b[0].2, b[0].3)
}

#[test]
fn a_frame_is_as_large_as_it_says_or_300_by_150() {
    assert_eq!(size("<iframe>not shown</iframe>"), (300, 150));
    assert_eq!(size("<iframe width=200 height=90></iframe>"), (200, 90));
    // It has no shape that one side would follow from the other by.
    assert_eq!(size("<iframe width=100></iframe>"), (100, 150));
    assert_eq!(size("<iframe style='height:20px'></iframe>"), (300, 20));
    // But one that the style gives.
    let video = "<iframe width=560 height=315 style='width:100%;height:auto;aspect-ratio:2'>";
    assert_eq!(
        size(&format!("<body style='margin:0'>{video}</iframe>")),
        (400, 200)
    );
    let high = "<iframe style='height:50px;aspect-ratio:auto 3/1'></iframe>";
    assert_eq!(size(high), (150, 50));
    assert_eq!(size("<iframe width='50%' height=10></iframe>"), (200, 10));
    assert_eq!(
        size("<iframe width=999 style='max-width:100%'></iframe>"),
        (400, 150)
    );
    assert_eq!(
        size("<iframe style='border:2px solid'></iframe>"),
        (304, 154)
    );
    assert_eq!(size("<iframe style='display:block'></iframe>"), (300, 150));
}

#[test]
fn a_percentage_of_the_height_is_of_what_it_is_in() {
    let within = |outer: &str, inner: &str| {
        size(&format!(
            "<div style='{outer}'><iframe style='{inner}'></iframe></div>"
        ))
    };
    let all = "width:100%;height:100%";
    assert_eq!(within("width:160px;height:90px", all), (160, 90));
    assert_eq!(
        within("width:160px", all),
        (160, 150),
        "of nothing that is known"
    );
    // How a film is given its shape, the old way and the new.
    let over = format!("position:absolute;left:0;top:0;{all}");
    let old = "position:relative;width:200px;height:0;padding-bottom:50%";
    assert_eq!(within(old, &over), (200, 200), "half of what it is in");
    let new = "position:relative;width:160px;aspect-ratio:16/9";
    assert_eq!(within(new, &over), (160, 90));
}

#[test]
fn a_frame_sits_in_a_line_and_in_a_flex_container() {
    let b = boxes("<iframe width=100 height=50></iframe><iframe width=60 height=50></iframe>");
    assert_eq!((b[0].0, b[1].0), (0, 100));
    let b = boxes(
        "<div style='display:flex;height:80px'><iframe style='flex:1;width:0'></iframe>\
         <iframe style='width:100px'></iframe></div>",
    );
    assert_eq!((b[0].2, b[1].2), (300, 100));
}
