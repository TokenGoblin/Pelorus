//! Shadow trees: where they hang, and the tree a reader sees.

use px_dom::{Arena, NodeId, Shadow, html_of};

#[cfg(test)]
fn find(a: &Arena, id: &str) -> NodeId {
    a.with_shadows(a.document())
        .find(|n| a.attribute(*n, "id") == Some(id))
        .unwrap()
}

/// A shadow root on the element with this id, with this in it.
#[cfg(test)]
fn hang(a: &mut Arena, id: &str, markup: &str) -> NodeId {
    let host = find(a, id);
    let none = Shadow {
        root: host,
        open: true,
        delegates_focus: false,
        declared: false,
    };
    let root = a.attach_shadow(host, none).unwrap();
    let from = px_dom::parse(markup).arena;
    let body = from
        .descendants(from.document())
        .find(|n| from.get(*n).unwrap().is_html("body"))
        .unwrap();
    for c in from.child_ids(body) {
        let c = a.take_from(&from, c).unwrap();
        a.append_child(root, c).unwrap();
    }
    root
}

#[cfg(test)]
fn body(a: &Arena) -> String {
    let mut all = a.descendants(a.document());
    html_of(a, all.find(|n| a.get(*n).unwrap().is_html("body")).unwrap())
}

#[test]
fn a_shadow_tree_is_apart_from_the_document() {
    let mut a = px_dom::parse("<div id=h><p id=l>light</p></div>").arena;
    let root = hang(&mut a, "h", "<b id=s>shadow</b>");
    let (h, s, l) = (find(&a, "h"), find(&a, "s"), find(&a, "l"));
    assert!(!a.descendants(a.document()).any(|n| n == s));
    assert_eq!((a.root_of(s), a.host_of(root)), (root, Some(h)));
    assert!(a.is_in_page(s) && a.holds(h, s) && !a.holds(l, s) && a.holds(root, s));
    assert_eq!((a.shadow_around(s), a.shadow_around(l)), (Some(root), None));
    assert_eq!(body(&a), "<div id=\"h\"><p id=\"l\">light</p></div>");
    let again = Shadow {
        root,
        open: false,
        delegates_focus: false,
        declared: false,
    };
    assert!(a.attach_shadow(h, again).is_err(), "one is enough");
    assert!(!a.takes_shadow(find(&a, "l")) || a.takes_shadow(h));
    // What hangs on an element goes with it.
    a.remove_subtree(h).unwrap();
    assert!(!a.has_shadows() && !a.contains(s) && !a.contains(root));
    a.validate().unwrap();
}

#[test]
fn slots_take_children_by_name() {
    let mut a = px_dom::parse(
        "<div id=h>t<p id=1></p><p id=2 slot=x></p><p id=3 slot=none></p><!--c--></div>",
    )
    .arena;
    hang(
        &mut a,
        "h",
        "<slot id=x name=x></slot><slot id=x2 name=x></slot><i><slot id=d>else</slot></i><slot id=n name=n>own</slot>",
    );
    let ids = |all: Vec<NodeId>| -> Vec<String> {
        let id = |n: &NodeId| a.attribute(*n, "id").unwrap_or("text").to_owned();
        all.iter().map(id).collect()
    };
    assert_eq!(ids(a.assigned_to(find(&a, "x"))), ["2"]);
    assert_eq!(ids(a.assigned_to(find(&a, "d"))), ["text", "1"]);
    assert!(a.assigned_to(find(&a, "x2")).is_empty());
    assert_eq!(a.slot_of(find(&a, "2")), Some(find(&a, "x")));
    assert_eq!(a.slot_of(find(&a, "3")), None);
}

#[test]
fn the_flat_tree_is_what_a_reader_sees() {
    let mut a =
        px_dom::parse("<div id=h>t<p id=1></p><p id=2 slot=x></p><p id=3 slot=none></p></div><hr>")
            .arena;
    let root = hang(
        &mut a,
        "h",
        "<slot id=x name=x></slot><i><slot id=d>else</slot></i><slot id=n name=n>own</slot>",
    );
    let before = a.clone();
    let flat = a.flatten();
    a.validate().unwrap();
    assert_eq!(
        body(&a),
        "<div id=\"h\"><slot id=\"x\" name=\"x\"><p id=\"2\" slot=\"x\"></p></slot><i><slot id=\"d\">t<p id=\"1\"></p></slot></i><slot id=\"n\" name=\"n\">own</slot></div><hr>"
    );
    let at = |id: &str| find(&before, id);
    let links = |id: &str| flat.links[&at(id)];
    assert_eq!(links("1").parent, Some(at("h")));
    assert_eq!(links("1").next, Some(at("2")));
    assert_eq!(links("x").parent, Some(root));
    assert_eq!(flat.slots[&at("1")], at("d"));
    assert_eq!(flat.within[&at("d")], root);
    assert!(!flat.within.contains_key(&at("1")));
}

/// A slot of the outer tree is a child of the host of the inner one.
#[test]
fn a_slot_can_be_in_a_slot() {
    let mut a = px_dom::parse("<div id=o><b id=t></b></div>").arena;
    hang(&mut a, "o", "<div id=i><slot id=s></slot></div>");
    hang(&mut a, "i", "<u><slot id=z></slot></u>");
    a.flatten();
    a.validate().unwrap();
    assert_eq!(
        body(&a),
        "<div id=\"o\"><div id=\"i\"><u><slot id=\"z\"><slot id=\"s\"><b id=\"t\"></b></slot></slot></u></div></div>"
    );
}

#[test]
fn a_document_without_any_is_flat_already() {
    let mut a = px_dom::parse("<p>a<slot>b</slot>").arena;
    let before = body(&a);
    assert!(a.flatten().is_empty());
    assert_eq!(body(&a), before);
}

#[test]
fn controls_belong_to_the_form_and_the_label_of_their_own_tree() {
    let mut a = px_dom::parse(
        "<form id=f><fieldset disabled><div id=h><input id=light name=l><input type=hidden id=lost slot=none name=w></div></fieldset>\
         <input type=radio name=r id=r1 checked></form><label id=lab for=in><i id=t></i></label>",
    )
    .arena;
    hang(
        &mut a,
        "h",
        "<label id=lin for=in><i id=tin></i></label><input id=in><slot></slot><form id=g><button id=b><u id=u></u></button></form>\
         <input form=f id=no><input form=g id=yes><input type=radio name=r id=r2 checked>",
    );
    let forms = px_dom::form::Forms::read(&a, &[]);
    let form = |id: &str| forms.get(find(&a, id)).unwrap().form;
    let (f, g) = (Some(find(&a, "f")), Some(find(&a, "g")));
    assert_eq!(
        [form("light"), form("lost"), form("b"), form("yes")],
        [f, f, g, g]
    );
    assert_eq!([form("in"), form("no")], [None, None]);
    let is_off = |id: &str| forms.get(find(&a, id)).unwrap().disabled;
    assert!(
        is_off("light") && !is_off("in"),
        "a fieldset is over its own tree"
    );
    assert_eq!(forms.touched_by(find(&a, "tin")), Some(find(&a, "in")));
    assert_eq!(forms.touched_by(find(&a, "t")), None);
    assert_eq!(forms.touched_by(find(&a, "u")), Some(find(&a, "b")));
    let on = |id: &str| forms.get(find(&a, id)).unwrap().checked;
    assert!(on("r1") && on("r2"), "two groups");
    let stops: Vec<&str> = forms
        .stops()
        .iter()
        .filter_map(|n| a.attribute(*n, "id"))
        .collect();
    assert_eq!(stops, ["in", "b", "no", "yes", "r2", "r1"]);
}

#[test]
fn a_control_that_nothing_shows_is_one_in_a_shadow_tree_too() {
    let mut a = px_dom::parse("<div id=o></div>").arena;
    hang(&mut a, "o", "<div id=h><input id=in value=v></div>");
    let input = find(&a, "in");
    let value = |a: &Arena| {
        let forms = px_dom::form::Forms::read(a, &[]);
        forms.get(input).map(|c| c.value.clone())
    };
    assert_eq!(value(&a).as_deref(), Some("v"));
    // Its host has a tree of its own now, and no place in it for the field yet.
    hang(&mut a, "h", "<p>soon</p>");
    assert_eq!(value(&a).as_deref(), Some("v"));
}
