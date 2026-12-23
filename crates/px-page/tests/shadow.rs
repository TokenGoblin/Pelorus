//! Shadow trees, laid out and drawn: what is where, and whose rules go for it.

use px_layout::scroll::Positions;
use px_page::page::{Resources, layout};

/// The colour of the middle of each of the strips of 20 px that a page is made of.
#[cfg(test)]
fn strips(markup: &str) -> String {
    let src = format!(
        "<!doctype html><style>body{{margin:0;color:#ff0}}p,i{{display:block;margin:0;height:20px}}</style>{markup}"
    );
    let laid = layout(&src, &Resources::default(), 100, 160).unwrap();
    let drawn = laid.render(&Positions::default(), 100, 160).unwrap();
    let mut out = String::new();
    for y in (10..160).step_by(20) {
        out.push(match drawn.pixel(50, y).unwrap() {
            [255, 0, 0, 255] => 'r',
            [0, 255, 0, 255] => 'g',
            [0, 0, 255, 255] => 'b',
            [255, 255, 0, 255] => 'y',
            [255, 255, 255, 255] => '.',
            _ => '?',
        });
    }
    out.trim_end_matches('.').to_owned()
}

/// A host with this in its shadow tree and this in itself.
#[cfg(test)]
fn host(shadow: &str, light: &str) -> String {
    format!(
        "<div id=h><template shadowrootmode=open><style>.r{{background:#f00}}.g{{background:#0f0}}.b{{background:#00f}}p{{display:block;margin:0;height:20px}}</style>{shadow}</template>{light}</div>"
    )
}

#[test]
fn children_are_drawn_in_their_slots_and_nowhere_else() {
    let light = "<i style='background:#00f'></i><i slot=top style='background:#f00'></i>\
        <i slot=none style='background:#ff0'></i>";
    let shadow =
        "<slot name=top></slot><p class=g></p><slot></slot><slot name=x><p class=r></p></slot>";
    assert_eq!(strips(&host(shadow, light)), "rgbr");
    assert_eq!(strips(&host("<p class=g></p>", light)), "g");
}

#[test]
fn rules_stay_on_their_side() {
    // The page's `.g` does not reach in, and the shadow's `.r` does not reach out.
    let page = "<style>.g{background:#f00!important}</style><i class=r></i>";
    assert_eq!(
        strips(&format!("{page}{}", host("<p class=g></p>", ""))),
        ".g"
    );
    // What is in a slot is the page's, and takes what is inherited from the slot.
    let light = "<i class=g></i><i style='background:currentcolor'></i>";
    let shadow = "<div style='color:#00f'><slot></slot></div>";
    assert_eq!(strips(&format!("{page}{}", host(shadow, light))), ".rb");
}

#[test]
fn a_tree_has_its_say_on_its_host_and_its_slots() {
    let sheet = |css: &str| format!("<style>{css}</style><slot></slot>");
    let light = "<i class=a></i><i></i>";
    let css = ":host{display:block;border-top:20px solid #f00}::slotted(.a){background:#0f0}";
    assert_eq!(strips(&host(&sheet(css), light)), "rg");
    // The page has the last word on both.
    let page = "<style>#h{border-top-color:#00f}.a{background:#ff0}</style>";
    assert_eq!(strips(&format!("{page}{}", host(&sheet(css), light))), "by");
    let css = ":host(.on){background:#f00}:host(#h)>p{background:#00f}";
    assert_eq!(
        strips(&host(&format!("<style>{css}</style><p></p>"), "")),
        "b"
    );
}

#[test]
fn a_part_can_be_reached_from_outside() {
    let page = "<style>#h::part(k){background:#00f}#h::part(j){background:#0f0}</style>";
    let shadow = "<p part='k x'></p><p part=j></p><p></p>";
    assert_eq!(strips(&format!("{page}{}", host(shadow, ""))), "bg");
}

#[test]
fn one_tree_can_be_in_another() {
    let inner = "<section><template shadowrootmode=closed><style>p{background:#f00;height:20px;margin:0}</style><p></p><slot></slot></template><slot></slot></section>";
    let light = "<i style='background:#00f'></i>";
    assert_eq!(
        strips(&host(&format!("{inner}<p class=g></p>"), light)),
        "rbg"
    );
}

#[test]
fn siblings_count_as_they_are_written() {
    let css = "<style>i{background:#f00}i:first-child{background:#0f0}i:first-child+i{background:#00f}</style>";
    let light = "<i slot=b></i><i slot=a></i><i slot=a></i>";
    let shadow = "<slot name=a></slot><slot name=b></slot>";
    assert_eq!(strips(&format!("{css}{}", host(shadow, light))), "brg");
}

#[test]
fn a_template_like_others_makes_no_tree() {
    let odd = "<img><template shadowrootmode=open><p class=r></p></template>";
    assert_eq!(strips(odd), "");
    // Script has not given `x-a` a meaning, and can hang nothing on it that is not there.
    let twice = "<template shadowrootmode=open><p class=r></p></template>";
    assert_eq!(strips(&host("<p class=g></p>", twice)), "g");
}
