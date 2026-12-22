//! `@import`: the imported sheet cascades where the rule stands, under the rule's
//! own conditions, and resolves its addresses against itself.
#![allow(clippy::unwrap_used)]

use px_css::engine::{StyleEngine, quirks_mode_of};

/// The colour of the one `<p>` after `css` (a sheet with media attribute `media`)
/// and whatever it imports from `files`.
fn colour(css: &str, media: &str, files: &[(&str, &str)]) -> [u8; 4] {
    let dom = px_dom::parse("<p id=x>hi</p>");
    let quirks = quirks_mode_of(&dom);
    let mut arena = dom.arena;
    let mut engine = StyleEngine::new(800.0, 600.0, quirks);
    engine.add_author_stylesheet_with_imports(css, "https://a.test/css/main.css", media, &|u| {
        files
            .iter()
            .find(|(name, _)| *name == u)
            .map(|(_, css)| (*css).to_string())
    });
    let root = engine.style_document(&mut arena).unwrap();
    let p = arena
        .descendants(arena.document())
        .find(|id| {
            arena
                .get(*id)
                .and_then(|n| n.element_name())
                .is_some_and(|q| &*q.local == "p")
        })
        .unwrap();
    px_css::view::with_dom(&arena, &root, |dom| {
        px_css::image_style::text_color(dom, p).unwrap()
    })
    .unwrap()
}

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const BLACK: [u8; 4] = [0, 0, 0, 255];

const FILES: &[(&str, &str)] = &[
    ("https://a.test/css/red.css", "p { color: red }"),
    ("https://a.test/css/deep/one.css", "@import 'two.css';"),
    ("https://a.test/css/deep/two.css", "p { color: red }"),
];

#[test]
fn an_imported_sheet_applies_before_the_sheet_that_imports_it() {
    assert_eq!(colour("@import 'red.css';", "", FILES), RED);
    assert_eq!(
        colour("@import 'red.css'; p { color: blue }", "", FILES),
        BLUE
    );
    // Relative to the sheet it stands in.
    assert_eq!(colour("@import 'deep/one.css';", "", FILES), RED);
    // One that is not there is as if it were empty.
    assert_eq!(
        colour("@import 'none.css'; p { color: blue }", "", FILES),
        BLUE
    );
}

#[test]
fn the_conditions_on_an_import_decide() {
    for (rule, want) in [
        ("@import 'red.css' screen;", RED),
        ("@import 'red.css' print;", BLACK),
        ("@import 'red.css' (max-width: 100px);", BLACK),
        ("@import 'red.css' supports(display: grid);", RED),
        ("@import 'red.css' supports(display: nonsense);", BLACK),
    ] {
        assert_eq!(colour(rule, "", FILES), want, "{rule}");
    }
    // A layered import loses to unlayered rules, even less specific ones before it.
    let layered = "@import 'red.css' layer(base); * { color: blue }";
    assert_eq!(colour(layered, "", FILES), BLUE);
}

#[test]
fn a_media_attribute_covers_the_imports_too() {
    assert_eq!(colour("@import 'red.css';", "screen", FILES), RED);
    assert_eq!(colour("@import 'red.css';", "print", FILES), BLACK);
    assert_eq!(colour("p { color: red }", "(min-width: 700px)", FILES), RED);
    // Not media queries, whatever `@import` would make of them.
    for media in [
        "layer",
        "layer(x)",
        "supports(color: red)",
        "all; p { color: red }",
    ] {
        assert_eq!(colour("p { color: red }", media, FILES), BLACK, "{media}");
    }
}
