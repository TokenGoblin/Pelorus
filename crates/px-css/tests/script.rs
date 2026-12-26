//! What script asks about style: selectors, declarations, computed values, media.

use px_css::controls::{Attention, Focus, States};
use px_css::engine::{StyleEngine, quirks_mode_of};
use px_css::script::{Declarations, properties};
use px_css::select::Selectors;
use px_dom::form::Forms;
use px_dom::{Arena, NodeId};

fn id(arena: &Arena, name: &str) -> NodeId {
    arena
        .descendants(arena.document())
        .find(|n| arena.attribute(*n, "id") == Some(name))
        .expect("the element")
}

/// The `id`s of what matches, or `no selector`.
#[track_caller]
fn found(html: &str, selector: &str, under: Option<&str>) -> String {
    let dom = px_dom::parse(html);
    let arena = &dom.arena;
    let root = under.map_or(arena.document(), |u| id(arena, u));
    let states = States::of(arena, &Forms::read(arena), Attention::default());
    let quirks = quirks_mode_of(&dom);
    let all = Selectors::default().all(arena, root, selector, usize::MAX, &states, quirks);
    let Some(all) = all else {
        return "no selector".to_owned();
    };
    let names = all.iter().map(|n| arena.attribute(*n, "id").unwrap_or("-"));
    names.collect::<Vec<_>>().join(" ")
}

const PAGE: &str = "<!doctype html><div id=a class='x y'><p id=b>one<p id=c class=x \
    data-k=V>two <b id=d></b></div><a id=e href=/><input id=f checked type=checkbox>";

#[test]
fn selectors_find_what_they_match_in_order() {
    for (selector, expected) in [
        (".x", "a c"),
        ("div > .x, #e", "c e"),
        ("p + p b:empty", "d"),
        ("[data-k=v i]", "c"),
        ("p:not(:first-child)", "c"),
        (":link", "e"),
        (":checked", "f"),
        ("div:has(b)", "a"),
        ("p:nth-child(1 of .x)", "c"),
        ("p:nth-of-type(2)", "c"),
        ("#B", ""),
        ("p >", "no selector"),
        ("", "no selector"),
        (":scope > div", ""),
    ] {
        assert_eq!(found(PAGE, selector, None), expected, "{selector}");
    }
}

#[test]
fn a_selector_is_about_the_whole_tree_and_finds_what_is_under_one_element() {
    assert_eq!(found(PAGE, "div p", Some("a")), "b c");
    assert_eq!(found(PAGE, "div", Some("a")), "");
    assert_eq!(found(PAGE, ":scope > p", Some("a")), "b c");
    assert_eq!(found(PAGE, ":scope b", Some("a")), "d");
}

#[test]
fn names_have_no_case_in_quirks_mode() {
    assert_eq!(found("<p id=b class=X>", ".x, #B", None), "b");
}

#[test]
fn elements_in_no_document_match_too() {
    let mut arena = px_dom::parse(PAGE).arena;
    let a = id(&arena, "a");
    let c = id(&arena, "c");
    arena.detach(a).expect("it is in the document");
    let (states, mut s) = (States::default(), Selectors::default());
    let quirks = quirks_mode_of(&px_dom::parse(PAGE));
    let all = s.all(&arena, a, "p.x", 9, &states, quirks);
    assert_eq!(all, Some(vec![c]));
    assert_eq!(s.matches(&arena, c, "div > p", &states, quirks), Some(true));
    assert_eq!(s.matches(&arena, c, ":root", &states, quirks), Some(false));
    assert_eq!(s.matches(&arena, c, "{", &states, quirks), None);
}

#[test]
fn focus_is_a_state_that_script_can_ask_for() {
    let dom = px_dom::parse(PAGE);
    let e = id(&dom.arena, "e");
    let focus = Focus {
        node: e,
        visible: false,
    };
    let on = Attention {
        focus: Some(focus),
        ..Attention::default()
    };
    let states = States::of(&dom.arena, &Forms::read(&dom.arena), on);
    let mut s = Selectors::default();
    let quirks = quirks_mode_of(&dom);
    assert_eq!(
        s.matches(&dom.arena, e, ":focus", &states, quirks),
        Some(true)
    );
}

#[test]
fn declarations_are_read_changed_and_written_again() {
    let mut d = Declarations::parse("color: red; margin: 1px 2px; nonsense: 1; top: x");
    assert_eq!(d.text(), "color: red; margin: 1px 2px;");
    assert_eq!(d.get("margin-left"), ("2px".to_owned(), false));
    assert_eq!(d.get("margin"), ("1px 2px".to_owned(), false));
    assert_eq!(d.get("top"), (String::new(), false));
    assert!(d.set("color", "#00f", true));
    assert_eq!(d.get("color"), ("rgb(0, 0, 255)".to_owned(), true));
    assert!(!d.set("color", "red; top: 0", false));
    assert!(!d.set("color", "red !important", false));
    assert!(!d.set("no-such", "1", false));
    assert!(d.set("--own", " a b ", false));
    let mut wraps = Declarations::parse("");
    assert!(wraps.set("text-wrap", "nowrap", true));
    assert_eq!(wraps.get("text-wrap-mode"), ("nowrap".to_owned(), true));
    assert!(wraps.set("scroll-margin", "1px 2px", false));
    assert_eq!(wraps.get("scroll-margin-left").0, "2px");
    assert!(!wraps.set("text-wrap", "sideways", false));
    for (text, name, value) in [
        ("scroll-margin: 1px 2px", "scroll-margin", "1px 2px"),
        ("scroll-margin: 1px", "scroll-margin", "1px"),
        ("scroll-margin: 1px 2px 3px", "scroll-margin", "1px 2px 3px"),
        (
            "scroll-margin: 1px 2px 1px 4px",
            "scroll-margin",
            "1px 2px 1px 4px",
        ),
        ("scroll-margin-top: 1px", "scroll-margin", ""),
        ("scroll-margin-top: 1px", "scroll-margin-block-start", "1px"),
        (
            "scroll-padding-inline: 1px 4px",
            "scroll-padding-inline",
            "1px 4px",
        ),
        ("text-wrap: balance", "text-wrap", "balance"),
        ("text-wrap: nowrap", "text-wrap", "nowrap"),
        ("container: a / inline-size", "container", "a / inline-size"),
        ("container: a", "container", "a"),
        ("column-rule: solid 1px", "column-rule", "1px solid"),
        (
            "-webkit-text-stroke: 1px red",
            "-webkit-text-stroke",
            "1px red",
        ),
        ("marker: none", "marker", "none"),
        ("page-break-after: avoid", "page-break-after", "avoid"),
        ("page-break-after: always", "break-after", "page"),
    ] {
        let mut d = Declarations::parse(text);
        assert_eq!(d.get(name).0, value, "{text}: {name}");
        d.remove(name);
        if !value.is_empty() {
            assert_eq!(d.text(), "", "{text}: {name}");
        }
    }
    assert_eq!(d.get("--own").0, "a b");
    d.remove("margin");
    assert_eq!(d.text(), "color: rgb(0, 0, 255) !important; --own: a b;");
    assert_eq!(d.names(), ["color", "--own"]);
}

#[test]
fn the_properties_have_their_names() {
    let all = properties();
    for p in [
        "color",
        "margin",
        "grid-template-columns",
        "zoom",
        "scroll-margin",
        "page-break-after",
        "text-wrap",
    ] {
        assert!(all.iter().any(|x| x == p), "{p}");
    }
}

#[test]
fn computed_values_are_what_the_cascade_came_to() {
    let dom = px_dom::parse(
        "<!doctype html><div id=a style='margin: 1em; --k: 7'><i id=b style='color: red; \
         display: none'><u id=c>x</u></i></div>\
         <div id=d style='border-top: 2px solid blue; column-rule-style: solid'></div>",
    );
    let mut engine = StyleEngine::new(800.0, 600.0, quirks_mode_of(&dom));
    engine.add_user_agent_stylesheet("div { display: block }", "about:ua");
    engine.add_author_stylesheet("#a { font-size: 20px } u { color: blue }", "about:x");
    let root = engine.style_root_for(&dom.arena);
    engine.resolve(&dom.arena, &root).expect("a root element");
    let of = |node: &str, p: &str| engine.computed(&dom.arena, &root, id(&dom.arena, node), p);
    for (node, property, expected) in [
        ("a", "display", "block"),
        ("a", "margin-left", "20px"),
        ("a", "margin", "20px"),
        ("a", "--k", "7"),
        ("a", "no-such", ""),
        ("b", "color", "rgb(255, 0, 0)"),
        ("b", "display", "none"),
        // A line that is not drawn is 0 wide, however it is asked for.
        ("a", "border-left-width", "0px"),
        ("a", "border-left", "0px none rgb(0, 0, 0)"),
        ("a", "border", "0px none rgb(0, 0, 0)"),
        ("a", "border-width", "0px"),
        ("a", "border-inline-start", "0px none rgb(0, 0, 0)"),
        ("a", "column-rule-width", "0px"),
        ("d", "border-top", "2px solid rgb(0, 0, 255)"),
        ("d", "border", ""),
        ("d", "border-width", "2px 0px 0px"),
        ("d", "column-rule-width", "3px"),
        ("d", "column-rule", "3px solid rgb(0, 0, 0)"),
        ("a", "scroll-margin", "0px"),
        ("a", "text-wrap", "wrap"),
        ("a", "page-break-after", "auto"),
        // In one that is not displayed.
        ("c", "color", "rgb(0, 0, 255)"),
        ("c", "font-size", "20px"),
    ] {
        assert_eq!(of(node, property), expected, "{node} {property}");
    }
}

#[test]
fn media_queries_are_asked_of_the_window() {
    let quirks = quirks_mode_of(&px_dom::parse("<!doctype html>"));
    let engine = StyleEngine::new(800.0, 600.0, quirks);
    for (query, expected) in [
        ("screen", true),
        ("print", false),
        ("", true),
        ("(min-width: 800px)", true),
        ("(min-width: 801px), (max-height: 599px)", false),
        ("(prefers-color-scheme: dark)", false),
        ("(nonsense", false),
        ("(hover: hover) and (pointer: fine)", true),
        ("(any-hover: none), (pointer: coarse)", false),
        ("(hover)", true),
        // Asked of everybody with the same answer, and nothing of the system.
        ("(prefers-reduced-motion: no-preference)", true),
        ("(prefers-reduced-motion: reduce)", false),
        ("(prefers-reduced-motion)", false),
        (
            "not all and (prefers-reduced-motion:reduce) and (min-width: 1px)",
            true,
        ),
        ("not (Prefers-Reduced-Motion: Reduce)", true),
        (
            "screen and (forced-colors: none) and (display-mode: browser)",
            true,
        ),
        ("(display-mode: standalone)", false),
        ("(update: fast) and (scripting: enabled)", true),
        ("(color) and (min-color: 8) and (monochrome: 0)", true),
        ("(prefers-contrast: more) or (forced-colors: active)", false),
        ("(color-gamut: p3)", false),
        // Not a value of it, so neither it nor its opposite.
        ("(prefers-reduced-motion: maybe)", false),
        ("not (prefers-reduced-motion: maybe)", false),
    ] {
        assert_eq!(engine.matches_media(query), expected, "{query}");
    }
}

#[test]
fn what_a_sheet_asks_of_the_reader_has_an_answer() {
    let dom = px_dom::parse(PAGE);
    let mut engine = StyleEngine::new(800.0, 600.0, quirks_mode_of(&dom));
    engine.add_author_stylesheet_with_imports(
        "@import url(calm.css) (prefers-reduced-motion: reduce);\n\
         @import 'lively.css' screen and (prefers-reduced-motion: no-preference); \
         @media (hover: hover) { div { color: rgb(1, 2, 3) } } \
         @media (hover:none) { div { color: red } } \
         @media screen and (forced-colors:active) , (prefers-contrast: more) { div { top: 1px } } \
         @media not (prefers-reduced-motion) { div { left: 2px } }",
        "https://x.test/a.css",
        "(update: fast)",
        &|url| {
            Some(match url {
                "https://x.test/calm.css" => "div { right: 3px }".into(),
                _ => "div { bottom: 4px }".into(),
            })
        },
    );
    engine.add_author_stylesheet_for_media("div { z-index: 5 }", "about:x", "(grid)");
    let root = engine.style_root_for(&dom.arena);
    engine.resolve(&dom.arena, &root).expect("a root element");
    let of = |p: &str| engine.computed(&dom.arena, &root, id(&dom.arena, "a"), p);
    assert_eq!(of("color"), "rgb(1, 2, 3)");
    assert_eq!(
        [
            of("top"),
            of("left"),
            of("right"),
            of("bottom"),
            of("z-index")
        ],
        ["auto", "2px", "auto", "4px", "auto"]
    );
}

#[test]
fn stylesheets_have_the_newer_parts_too() {
    let dom = px_dom::parse(PAGE);
    let mut engine = StyleEngine::new(800.0, 600.0, quirks_mode_of(&dom));
    engine.add_author_stylesheet(
        "@property --n { syntax: '<number>'; inherits: false; initial-value: 3 } \
         div:has(b) { color: rgb(from red 0 g 255) } \
         @scope (#a) to (b) { p { z-index: var(--n) } }",
        "about:x",
    );
    let root = engine.style_root_for(&dom.arena);
    engine.resolve(&dom.arena, &root).expect("a root element");
    let of = |node: &str, p: &str| engine.computed(&dom.arena, &root, id(&dom.arena, node), p);
    assert_eq!(of("a", "color"), "color(srgb 0 0 1)");
    assert_eq!(of("c", "z-index"), "3");
    assert_eq!(of("d", "z-index"), "auto");
}

/// Found with the web platform tests.
#[test]
fn what_is_important_can_be_set_to_something_that_is_not() {
    let mut d = Declarations::parse("display: none !important; margin: 1px; color: red");
    assert!(!d.have_changed());
    assert!(d.set("color", "red", false) && !d.have_changed());
    assert!(d.set("display", "block", false) && d.have_changed());
    assert_eq!(d.text(), "display: block; margin: 1px; color: red;");
    let mut d = Declarations::parse("margin: 1px");
    d.remove("padding");
    assert!(!d.have_changed());
    d.remove("margin-top");
    assert!(d.have_changed());
}
