//! An inline `<svg>` is styled by the page's cascade and drawn by px-image: what a rule, an
//! attribute, a `style` and an ancestor say reaches the pixels, in the cascade's order.

use std::sync::Arc;

use px_paint::svg::{Inline, inline_images};

const UA: &str = "html, body, div { display: block } head, style { display: none }";

fn pictures(html: &str) -> Vec<Inline> {
    let mut arena = px_dom::parse(html).arena;
    let quirks = px_css::engine::quirks_mode_of(&px_dom::parse(html));
    let mut engine = px_css::engine::StyleEngine::new(800.0, 600.0, quirks);
    engine.add_user_agent_stylesheet(UA, "about:ua");
    for id in arena.descendants(arena.document()) {
        if arena.get(id).is_some_and(|n| n.is_html("style")) {
            engine.add_author_stylesheet(&px_layout::inline::collect_text(&arena, id), "x:test");
        }
    }
    let forms = px_dom::form::Forms::default();
    let root = engine
        .style_document_with(&mut arena, &forms, Default::default())
        .expect("styled");
    px_css::view::with_dom(&arena, &root, |dom| {
        inline_images(
            &arena,
            &|n| px_css::image_style::text_color(dom, n),
            &|n, outermost| px_css::svg_style::declarations(dom, n, outermost),
        )
    })
    .expect("a tree")
}

/// The colour in the middle of the first picture, drawn 10 by 10.
fn middle(html: &str) -> [u8; 4] {
    let all = pictures(html);
    let v = &all.first().expect("a picture").vector;
    let limits = px_image::Limits::DEFAULT;
    let img = v.doc.render(10, 10, v.color, &limits).expect("drawn");
    let at = (5 * 10 + 5) * 4;
    img.rgba[at..at + 4].try_into().expect("four")
}

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 128, 0, 255];
const NONE: [u8; 4] = [0; 4];

/// An `<svg>` 10 by 10 with this in it, after the page's `css`.
fn page(css: &str, inside: &str) -> String {
    format!("<style>{css}</style><div class=i><svg viewBox='0 0 10 10'>{inside}</svg></div>")
}

const R: &str = "<rect class=r width=10 height=10 />";

#[test]
fn the_cascade_decides() {
    assert_eq!(middle(&page("", R)), [0, 0, 0, 255], "black at first");
    assert_eq!(middle(&page(".r{fill:red}", R)), RED);
    let green = "<rect class=r fill=green width=10 height=10 />";
    assert_eq!(middle(&page("", green)), GREEN, "an attribute");
    assert_eq!(middle(&page(".r{fill:red}", green)), RED, "a rule is more");
    assert_eq!(middle(&page("*{fill:red}", green)), RED, "any rule is");
    let styled = "<rect class=r style='fill:green' width=10 height=10 />";
    assert_eq!(
        middle(&page(".r{fill:red}", styled)),
        GREEN,
        "style is most"
    );
    assert_eq!(middle(&page(".r{fill:red!important}", styled)), RED);
    assert_eq!(middle(&page(".i>svg>:first-child{fill:red}", R)), RED);
    assert_eq!(middle(&page("svg:not(.x) :is(rect,g){fill:red}", R)), RED);
    assert_eq!(middle(&page(":root{--c:red}.r{fill:var(--c)}", R)), RED);
    assert_eq!(
        middle(&page("@media (min-width:9999px){.r{fill:red}}", green)),
        GREEN
    );
}

#[test]
fn what_is_inherited_comes_from_the_page() {
    assert_eq!(middle(&page(".i{fill:red}", R)), RED);
    assert_eq!(middle(&page(".i{color:red}svg{fill:currentcolor}", R)), RED);
    let g = "<g fill=green><rect width=10 height=10 /></g>";
    assert_eq!(middle(&page(".i{fill:red}", g)), GREEN);
    let own = "<rect class=r fill=currentColor width=10 height=10 />";
    assert_eq!(middle(&page(".r{color:red}", own)), RED);
    let stroke = "<path d='M0 5H10' stroke=red stroke-width=6 />";
    assert_eq!(middle(&page("", stroke)), RED);
    assert_eq!(middle(&page("path{stroke-width:0}", stroke)), NONE);
}

#[test]
fn what_is_hidden_is_not_drawn_and_what_is_faded_is_faint() {
    assert_eq!(middle(&page(".r{display:none}", R)), NONE);
    assert_eq!(middle(&page(".r{visibility:hidden}", R)), NONE);
    let [_, _, _, a] = middle(&page(".r{opacity:.5}", R));
    assert!((126..=129).contains(&a), "{a}");
    // The outermost is a box of the page: that box is faded, not the picture again.
    assert_eq!(middle(&page("svg{opacity:.5}", R)), [0, 0, 0, 255]);
}

#[test]
fn a_gradient_has_the_colors_that_the_page_gives_it() {
    let g = "<linearGradient id=g><stop class=s stop-color=green /></linearGradient>\
             <rect fill='url(#g)' width=10 height=10 />";
    assert_eq!(middle(&page("", g)), GREEN);
}

#[test]
fn an_icon_may_be_kept_in_another_svg_that_is_not_shown() {
    let shown = "<svg viewBox='0 0 10 10' class=k><use href='#a'/></svg>";
    let kept = "<svg style='display:none'><symbol id=a viewBox='0 0 2 2'>\
                <path d='M0 0H2V2H0z'/></symbol></svg>";
    let red = "<style>.k{fill:red}</style>";
    assert_eq!(middle(&format!("{red}{shown}{kept}")), RED, "kept after it");
    let last = pictures(&format!("{red}{kept}{shown}")).pop().expect("it");
    let img = last
        .vector
        .doc
        .render(10, 10, [0, 0, 0, 255], &px_image::Limits::DEFAULT);
    assert_eq!(img.expect("drawn").rgba[220..224], RED, "kept before it");
    // What is named in what is named, and in a ring.
    let two = "<svg hidden><g id=a><use href='#b'/></g><g id=b><use href='#a'/>\
               <rect width=10 height=10 fill=red /></g></svg>";
    assert_eq!(middle(&format!("{shown}{two}")), RED);
    assert_eq!(middle(shown), NONE, "nothing is named so");
}

#[test]
fn those_that_come_to_the_same_are_one_document() {
    let star = "<svg viewBox='0 0 10 10' class=s><path d='M0 0H9V9z'/></svg>";
    let css = "<style>.s{fill:red}.b .s{fill:green}</style>";
    let all = pictures(&format!(
        "{css}{}<div class=b>{star}</div>",
        star.repeat(1000)
    ));
    let doc = |i: usize| &all[i].vector.doc;
    assert_eq!(all.len(), 1001);
    assert!((1..1000).all(|i| Arc::ptr_eq(doc(0), doc(i))));
    assert!(!Arc::ptr_eq(doc(0), doc(1000)), "another color");
}

#[test]
fn an_attribute_is_one_declaration() {
    let odd = "<rect fill='red;display:none' width=10 height=10 />";
    assert_eq!(middle(&page("", odd)), [0, 0, 0, 255]);
    let text = "<rect fill='red}*{fill:red' width=10 height=10 />";
    assert_eq!(middle(&page("", text)), [0, 0, 0, 255]);
}
