//! An inline `<svg>` is styled by the page's cascade and drawn by px-image: what a rule, an
//! attribute, a `style` and an ancestor say reaches the pixels, in the cascade's order.

use std::sync::Arc;

use px_paint::svg::{File, Inline, inline_images};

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
            &|n, place| px_css::svg_style::declarations(dom, n, place),
            &|file| match file {
                "icons.svg" => px_image::svg::Document::parse(ICONS.as_bytes())
                    .ok()
                    .map(|d| File::There(Arc::new(d))),
                "/this/page" => Some(File::Here),
                _ => None,
            },
            &px_paint::Kept::default(),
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

/// A file of icons.
const ICONS: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='10' height='10'>\
    <style>.g { fill: green }</style>\
    <linearGradient id='c'><stop stop-color='red'/></linearGradient>\
    <symbol id='plain' viewBox='0 0 1 1'><path d='M0 0h1v1h-1z'/></symbol>\
    <symbol id='ruled'><rect class='g' width='10' height='10'/></symbol>\
    <symbol id='shaded'><rect fill='url(#c)' width='10' height='10'/></symbol>\
    <g id='again'><use href='#shaded'/></g>\
    <circle r='1'/></svg>";

#[test]
fn a_use_shows_what_is_in_a_file_of_icons() {
    let of = |css: &str, name: &str| middle(&page(css, &format!("<use href='{name}' />")));
    assert_eq!(of("", "icons.svg#plain"), [0, 0, 0, 255]);
    assert_eq!(of(".i{fill:red}", "icons.svg#plain"), RED, "it inherits");
    let page_has = "path{fill:green}#plain{display:none}";
    assert_eq!(of(page_has, "icons.svg#plain"), [0, 0, 0, 255], "no more");
    assert_eq!(of("", "icons.svg#ruled"), GREEN, "a rule of the file's");
    assert_eq!(of("", " icons.svg#shaded "), RED, "what it names there");
    assert_eq!(of("", "icons.svg#again"), RED);
    assert_eq!(of("", "icons.svg"), RED, "the whole of it");
    assert_eq!(of("", "icons.svg#none"), NONE);
    assert_eq!(of("", "others.svg#plain"), NONE);
}

#[test]
fn a_name_in_a_file_is_not_one_of_the_page() {
    let inside = "<linearGradient id=c><stop stop-color=green /></linearGradient>\
                  <symbol id=plain></symbol><use href='icons.svg#shaded' />";
    assert_eq!(middle(&page("", inside)), RED);
    let inside = "<rect id=c fill=green width=10 height=10 />\
                  <use x=20 href='icons.svg#shaded' />";
    assert_eq!(middle(&page("", inside)), GREEN);
}

#[test]
fn the_page_may_be_named_by_its_address() {
    let inside = "<defs><rect id=r fill=red width=10 height=10 /></defs>\
                  <use xlink:href='/this/page#r' />";
    assert_eq!(middle(&page("", inside)), RED);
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

/// The colours at these places of the first picture, drawn 10 by 10.
fn at(html: &str, places: &[(usize, usize)]) -> Vec<[u8; 4]> {
    let all = pictures(html);
    let v = &all.first().expect("a picture").vector;
    let limits = px_image::Limits::DEFAULT;
    let img = v
        .doc
        .render_on_page(10, 10, 100, v.color, &limits, None)
        .expect("drawn");
    let one = |&(x, y): &(usize, usize)| {
        let i = (y * 10 + x) * 4;
        img.rgba[i..i + 4].try_into().expect("four")
    };
    places.iter().map(one).collect()
}

/// Shops have one drawing of a star and colour it where it is used.
#[test]
fn a_symbol_has_the_variables_of_the_place_where_it_is_used() {
    let one = |css: &str, say: &str| {
        let html = format!(
            "<style>{css}</style><svg class=i viewBox='0 0 10 10'><use href='#s' class=u /></svg>\
             <svg><symbol id=s viewBox='0 0 10 10'><path {say} d='M0 0H10V10H0Z'/></symbol></svg>"
        );
        at(&html, &[(5, 5)])[0]
    };
    let fill = "fill='var(--c, red)'";
    assert_eq!(one("", fill), RED);
    assert_eq!(one(".i{--c:green}", fill), GREEN);
    assert_eq!(one(".u{--c:green}", fill), GREEN);
    assert_eq!(one(".i{--c:var(--d);--d:green}", fill), GREEN);
    assert_eq!(one(".i{--c:green}", "style='x:y;fill:var(--c)'"), GREEN);
    assert_eq!(
        one(".i{--d:green}", "fill='var(--c, var(--d, red))'"),
        GREEN
    );
    assert_eq!(one(".i{--c:green}path{fill:red}", "fill=blue"), RED);
}

/// Without a `viewBox` nothing is stretched: a percentage is one of the box it has.
#[test]
fn one_without_a_view_box_is_as_large_as_its_box() {
    let all = [(1, 1), (8, 1), (1, 8), (8, 8)];
    let html = "<svg><rect fill=red width=5 height='50%' /></svg>";
    assert_eq!(at(html, &all), [RED, NONE, NONE, NONE]);
    let html = "<svg><use href='#s'/></svg><svg><symbol id=s viewBox='0 0 2 2'>\
                <path fill=red d='M0 0H1V1H2V2H1V1H0Z'/></symbol></svg>";
    assert_eq!(at(html, &all), [RED, NONE, NONE, RED]);
}

#[test]
fn a_shape_can_be_cut_by_a_polygon() {
    let all = [(1, 5), (8, 5)];
    let cut = |clip: &str| {
        let html = format!(
            "<svg viewBox='0 0 10 10'><path fill=red clip-path='{clip}' d='M0 0H10V10H0Z'/></svg>"
        );
        at(&html, &all)
    };
    assert_eq!(cut("none"), [RED, RED]);
    let half = "polygon(0 0, 50% 0, 50% 100%, 0 100%)";
    assert_eq!(cut(half), [RED, NONE]);
    assert_eq!(
        cut("polygon(5px 0, 10px 0, 10px 10px, 5px 10px)"),
        [NONE, RED]
    );
}

/// Words are set as the page says, by an attribute, a rule or what is around it.
#[test]
fn words_look_as_the_page_says() {
    // Every letter of Ahem fills its em, a fifth of it below the line.
    let page = |css: &str, inside: &str| {
        let html = format!(
            "<style>svg{{font:5px Ahem}}{css}</style><div class=i>\
             <svg viewBox='0 0 10 10'>{inside}</svg></div>"
        );
        let all = pictures(&html);
        let v = &all.first().expect("a picture").vector;
        let limits = px_image::Limits::DEFAULT;
        let letters = px_paint::svg_words::Writer::default();
        let img = v
            .doc
            .render_on_page(10, 10, 100, v.color, &limits, Some(&letters));
        let img = img.expect("drawn").rgba;
        let row = (0..10).map(|x| match img[(3 * 10 + x) * 4..][..4] {
            [_, _, _, 0] => '.',
            [255, 0, 0, _] => 'r',
            _ => '#',
        });
        row.collect::<String>()
    };
    let x = "<text class=t y=4>x</text>";
    assert_eq!(page("", x), "#####.....");
    assert_eq!(page(".t{fill:red;font-size:3px}", x), "rrr.......");
    assert_eq!(page(".i{font:1px Ahem}svg{font:inherit}", x), "#.........");
    assert_eq!(
        page(".t{text-anchor:middle}", &x.replace("y=4", "x=5 y=4")),
        "..######.."
    );
    let said = "<text x=9 y=4 font-size=3 text-anchor=end letter-spacing=1>x\n x</text>";
    assert_eq!(page("", said), ".....###..");
}

#[test]
fn a_rule_puts_an_arrow_at_the_end_of_a_line() {
    let arrows = "<svg style='fill:none'><marker id=a markerWidth=9 markerHeight=9 refY=5 \
                  markerUnits=userSpaceOnUse orient=auto><path d='M0 0H9V9H0z' /></marker></svg>";
    let with = |css: &str| {
        let line = "<path class=l d='M0 5H3' stroke=green />";
        middle(&(page(css, line) + arrows))
    };
    assert_eq!(with(""), NONE);
    assert_eq!(with("marker path{fill:red}.l{marker-end:url(#a)}"), RED);
    assert_eq!(with("#a{fill:red}.i{marker:url(#a)}"), RED, "inherited");
    assert_eq!(with(".l{marker:url(#a)}"), NONE, "from where it is written");
    let none = "#a{fill:red}.i{marker:url(#a)}.l{marker:none}";
    assert_eq!(with(none), NONE);
}

#[test]
fn a_rule_puts_a_mask_on_a_shape() {
    let inside = "<mask id=m><rect width=2 height=2 fill=white /></mask>\
                  <rect class=r width=10 height=10 fill=red />";
    assert_eq!(middle(&page("", inside)), RED);
    assert_eq!(middle(&page(".r{mask:url(#m)}", inside)), NONE);
}
