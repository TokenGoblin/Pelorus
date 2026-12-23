//! `@container` and its units: style that goes by how large a box came out.

use px_page::page::{Resources, layout};

/// How high a page 400 pixels wide is.
fn high(css: &str, body: &str) -> i32 {
    let reset = "*{margin:0;padding:0;font-size:0}";
    let page = format!("<!doctype html><style>{reset}{css}</style>{body}");
    let laid = layout(&page, &Resources::default(), 400, 10).expect("laid out");
    laid.height
}

const BOX: &str = "<div class=c><p></p></div>";

#[test]
fn a_rule_goes_by_the_box_around() {
    let at = |wide: i32, rest: &str| {
        let css = format!(
            ".c{{container-type:inline-size;width:{wide}px}}p{{height:20px}}\
             @container (min-width:200px){{p{{height:50px}}}}{rest}"
        );
        high(&css, BOX)
    };
    assert_eq!(at(199, ""), 20);
    assert_eq!(at(200, ""), 50);
    // Its padding and border are no part of it.
    let more = ".c{box-sizing:border-box;padding:0 5px;border:1px solid}";
    assert_eq!(at(211, more), 22);
    assert_eq!(at(212, more), 52);
    // By its name.
    let named = ".c{container-name:x}@container y (width>0){p{height:90px}}\
                 @container x (width>0){p{height:70px}}";
    assert_eq!(at(100, named), 70);
}

#[test]
fn units_are_parts_of_the_box() {
    let css = ".c{container:x/inline-size;width:300px}p{height:10cqw}";
    assert_eq!(high(css, BOX), 30);
    let css = ".c{container-type:size;width:300px;height:80px}p{height:50cqh}\
               @container (height>=80px){.c>p{margin-top:0;height:25cqh}}";
    assert_eq!(high(css, BOX), 80);
}

#[test]
fn a_container_in_a_container_is_settled_too() {
    let mut css = String::from("div{container-type:inline-size;height:auto}p{height:1px}");
    css.push_str("body>div{width:100px}");
    // Each is wider for how wide the one around it is, which takes a round each.
    css.push_str("@container (min-width:100px){div div{width:150px}}");
    css.push_str("@container (min-width:150px){div div div{width:200px}}");
    css.push_str("@container (min-width:200px){p{height:40px}}");
    let body = "<div><div><div><p></p></div></div></div>";
    assert_eq!(high(&css, body), 40);
}

#[test]
fn one_that_never_settles_ends() {
    // A box around it that is as wide as what the box's own width decides.
    let css = ".o{display:inline-block;width:auto}.c{container-type:size;height:var(--h,100px);\
               width:100px}p{height:10px}@container (height>50px){p{height:30px}}";
    assert_eq!(
        high(css, "<div class=o><div class=c><p></p></div></div>"),
        100
    );
}

#[test]
fn what_is_inside_does_not_say_how_wide_it_is() {
    let css = ".f{display:flex}.c{container-type:inline-size}p{width:100px;height:30px}\
               @container (min-width:1px){p{height:70px}}";
    let body = "<div class=f><div class=c><p></p></div></div>";
    assert_eq!(high(css, body), 30);
    let css = format!("{css}.c{{flex:1}}");
    assert_eq!(high(&css, body), 70);
}
