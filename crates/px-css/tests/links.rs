#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

//! `:link` with nothing in front of it, which stylo files apart from other rules.

#[test]
fn a_rule_that_begins_with_link_reaches_links_and_nothing_else() {
    let dom = px_dom::parse("<a id=1 href=x>x</a><a id=2>x</a><p id=3 href=x>x</p>");
    let quirks = px_css::engine::quirks_mode_of(&dom);
    let mut arena = dom.arena;
    let mut engine = px_css::engine::StyleEngine::new(800.0, 600.0, quirks);
    engine.add_author_stylesheet(
        ":link { color: #ff0000 } :any-link { opacity: 1 } :visited { color: #00ff00 }",
        "https://example.invalid/a.css",
    );
    let root = engine.style_document(&mut arena).unwrap();
    let colors: Vec<[u8; 4]> = px_css::view::with_dom(&arena, &root, |dom| {
        arena
            .descendants(arena.document())
            .filter(|n| {
                let node = arena.get(*n).unwrap();
                node.attrs().is_some_and(|a| !a.is_empty())
            })
            .filter_map(|n| px_css::image_style::text_color(dom, n))
            .collect()
    })
    .unwrap();
    assert_eq!(colors, [[255, 0, 0, 255], [0, 0, 0, 255], [0, 0, 0, 255]]);
}
