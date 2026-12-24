#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The pseudo-classes that ask about controls and the keyboard, and what a control
//! looks like by default.

use px_css::controls::{Attention, Focus, SHEET, control_style};
use px_css::engine::StyleEngine;
use px_css::view::{StyleRoot, with_dom};
use px_dom::form::Forms;
use px_dom::{Arena, NodeId};

struct Page {
    arena: Arena,
    forms: Forms,
    css: String,
}

fn page(html: &str, css: &str) -> Page {
    let dom = px_dom::parse(html);
    let forms = Forms::read(&dom.arena, &dom.form_owners);
    Page {
        arena: dom.arena,
        forms,
        css: css.to_string(),
    }
}

impl Page {
    fn id(&self, id: &str) -> NodeId {
        self.arena
            .descendants(self.arena.document())
            .find(|n| {
                self.arena.get(*n).is_some_and(|n| {
                    n.attrs().is_some_and(|a| {
                        a.iter().any(|a| &*a.name.local == "id" && &*a.value == id)
                    })
                })
            })
            .expect("an element with that id")
    }

    fn style(&mut self, focus: Option<Focus>) -> StyleRoot {
        self.style_with(Attention {
            focus,
            ..Attention::default()
        })
    }

    fn style_with(&mut self, on: Attention) -> StyleRoot {
        let mut engine = StyleEngine::new(800.0, 600.0, selectors::matching::QuirksMode::NoQuirks);
        engine.add_user_agent_stylesheet(SHEET, "about:ua");
        engine.add_author_stylesheet(&self.css, "https://e.invalid/a.css");
        engine
            .style_document_with(&mut self.arena, &self.forms, on)
            .expect("styled")
    }

    /// The ids of the elements `selector` matches.
    fn matched(&mut self, selector: &str, focus: Option<Focus>) -> Vec<String> {
        let on = Attention {
            focus,
            ..Attention::default()
        };
        self.matched_with(selector, on)
    }

    fn matched_with(&mut self, selector: &str, on: Attention) -> Vec<String> {
        self.css = format!("{selector} {{ color: rgb(1, 2, 3) !important }}");
        let root = self.style_with(on);
        let arena = &self.arena;
        with_dom(arena, &root, |dom| {
            arena
                .descendants(arena.document())
                .filter(|n| px_css::image_style::text_color(dom, *n) == Some([1, 2, 3, 255]))
                .filter_map(|n| {
                    let attrs = arena.get(n)?.attrs()?;
                    let id = attrs.iter().find(|a| &*a.name.local == "id")?;
                    Some(id.value.to_string())
                })
                .collect()
        })
        .unwrap()
    }
}

#[test]
fn selectors_see_what_controls_are_and_hold() {
    let mut p = page(
        "<body><form><input id=t required placeholder=x><input id=ro readonly value=1>\
         <input type=checkbox id=on checked><input type=checkbox id=off disabled>\
         <button id=b>x</button><x-y id=xy>c</x-y></form>",
        "",
    );
    for (selector, want) in [
        ("input:checked", vec!["on"]),
        ("input:disabled", vec!["off"]),
        ("form > :enabled", vec!["t", "ro", "on", "b"]),
        ("input:required", vec!["t"]),
        ("input:optional", vec!["ro", "on", "off"]),
        ("input:read-only", vec!["ro", "on", "off"]),
        ("input:read-write", vec!["t"]),
        ("input:placeholder-shown", vec!["t"]),
        ("input:invalid", vec!["t"]),
        ("input:user-invalid", vec![]),
        ("button:default", vec!["b"]),
        ("form > :not(:defined)", vec!["xy"]),
        ("input:not(:checked)", vec!["t", "ro", "off"]),
        ("input:focus, input:hover", vec![]),
    ] {
        assert_eq!(p.matched(selector, None), want, "{selector}");
    }
    let t = p.id("t");
    p.forms.get_mut(t).unwrap().set_text("hello");
    assert_eq!(p.matched("input:valid", None), ["t", "on"]);
    assert_eq!(p.matched("input:placeholder-shown", None), [""; 0]);
}

#[test]
fn the_pointer_is_on_an_element_and_all_around_it() {
    let mut p = page(
        "<body id=body><ul id=menu class='Top x'><li id=a><b id=b>x</b><li id=c>y</ul>\
         <p id=p>",
        "",
    );
    let on = Attention {
        over: Some(p.id("b")),
        pressed: Some(p.id("a")),
        focus: None,
        ..Attention::default()
    };
    for (selector, want) in [
        (".x:hover", vec!["menu", "a", "b", "c"]),
        ("li:hover, p:hover", vec!["a", "b"]),
        ("li:active, b:active", vec!["a", "b"]),
        ("#menu:hover > li:not(:hover)", vec!["c"]),
        (
            "p:has(:hover), ul:has(b:hover)",
            vec!["menu", "a", "b", "c"],
        ),
    ] {
        assert_eq!(p.matched_with(selector, on), want, "{selector}");
    }
}

#[test]
fn a_page_is_only_styled_again_for_what_a_rule_asks_about() {
    let mut p = page(
        "<body id=body><p id=a class='One two'><a id=b href=x>x</a>",
        "",
    );
    let minds = |p: &mut Page, css: &str, id: &str, pressing: bool| {
        let mut engine = StyleEngine::new(800.0, 600.0, selectors::matching::QuirksMode::NoQuirks);
        engine.add_author_stylesheet(css, "https://e.invalid/a.css");
        engine
            .style_document_with(&mut p.arena, &p.forms, Attention::default())
            .expect("styled");
        engine.minds(&p.arena, &[p.id(id)], pressing)
    };
    for (css, id, over, pressed) in [
        ("p, a, .two:focus {top:0}", "a", false, false),
        (".two:hover {top:0}", "a", true, false),
        (".two:hover {top:0}", "b", false, false),
        (".Two:hover {top:0}", "a", false, false),
        ("a:active {top:0}", "b", false, true),
        ("#a:hover a {top:0}", "a", true, false),
        ("#a:hover a {top:0}", "b", false, false),
        ("body p:not(:hover) {top:0}", "a", true, false),
        (":hover {top:0}", "b", true, false),
        ("[href]:hover {top:0}", "b", true, false),
        ("p:has(a:hover) {top:0}", "b", true, false),
        ("p { &:hover {top:0} }", "a", true, false),
    ] {
        assert_eq!(minds(&mut p, css, id, false), over, "{css} over {id}");
        assert_eq!(minds(&mut p, css, id, true), pressed, "{css} pressed {id}");
    }
}

#[test]
fn focus_is_seen_on_the_element_and_around_it() {
    let mut p = page(
        "<body id=body><p id=p><a href=x id=a>x</a></p><p id=q>y</p>",
        "",
    );
    let at = |p: &Page, visible| {
        Some(Focus {
            node: p.id("a"),
            visible,
        })
    };
    let (keys, click) = (at(&p, true), at(&p, false));
    assert_eq!(p.matched("a:focus", click), ["a"]);
    assert_eq!(p.matched("a:focus-visible", click), [""; 0]);
    assert_eq!(p.matched("a:focus-visible", keys), ["a"]);
    // The colour is inherited, so everything under what matches has it.
    assert_eq!(p.matched("p:focus-within", keys), ["p", "a"]);
}

#[test]
fn a_page_restyles_controls_and_their_placeholders() {
    let mut p = page(
        "<body><input id=a placeholder=x><input id=b placeholder=x class=own>\
         <input type=checkbox id=c><input type=checkbox id=d class=own>",
        ".own { appearance: none; color: #112233; caret-color: red } \
         .own::placeholder { color: #445566; opacity: 0.5 }",
    );
    let root = p.style(None);
    let ids = ["a", "b", "c", "d"].map(|i| p.id(i));
    let got = with_dom(&p.arena, &root, |dom| {
        ids.map(|i| control_style(dom, i, app_units::Au(0)).unwrap())
    })
    .unwrap();
    let [a, b, c, d] = got;
    assert_eq!(a.placeholder, [0x75, 0x75, 0x7f, 255]);
    assert_eq!((a.caret, a.native), (a.color, true));
    assert_eq!(b.color, [0x11, 0x22, 0x33, 255]);
    assert_eq!(b.placeholder, [0x44, 0x55, 0x66, 128]);
    assert_eq!(b.caret, [255, 0, 0, 255]);
    assert!(c.native && !d.native);
}
