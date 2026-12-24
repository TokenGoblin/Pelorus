//! What script needs of the tree: reading a document with it running, changing text
//! under live ranges, moving nodes between arenas, writing markup, and keeping what is
//! filled in while the document changes.

use std::cell::RefCell;
use std::rc::Rc;

use px_dom::form::Forms;
use px_dom::{
    Arena, BoundaryPoint, NodeId, Pause, Reader, html_of, name_of, outer_html_of, text_of,
};

#[cfg(test)]
fn id(arena: &Arena, name: &str) -> NodeId {
    arena
        .descendants(arena.document())
        .find(|n| arena.attribute(*n, "id") == Some(name))
        .expect("the element")
}

#[cfg(test)]
fn element(arena: &Arena, name: &str) -> NodeId {
    arena
        .descendants(arena.document())
        .find(|n| arena.get(*n).is_some_and(|n| n.is_html(name)))
        .expect("the element")
}

#[test]
fn a_reader_stops_at_every_script_with_what_is_before_it() {
    let arena = Rc::new(RefCell::new(Arena::new()));
    let html = "<!doctype html><p>one<script>1</script>two<script src=x></script>three";
    let mut r = Reader::new(html.to_owned(), Rc::clone(&arena));
    let mut seen = Vec::new();
    while let Pause::Script(node) = r.read_on() {
        let a = arena.borrow();
        seen.push((text_of(&a, node), text_of(&a, element(&a, "body"))));
    }
    assert_eq!(
        seen,
        [
            ("1".to_owned(), "one1".to_owned()),
            (String::new(), "one1two".to_owned())
        ]
    );
    assert_eq!(
        r.quirks_mode(),
        px_dom::parse("<!doctype html>").quirks_mode
    );
    let dom = r.finish();
    assert!(!dom.abandoned);
    let a = arena.borrow();
    assert_eq!(text_of(&a, element(&a, "body")), "one1twothree");
}

#[test]
fn what_script_writes_is_read_where_it_stopped() {
    let arena = Rc::new(RefCell::new(Arena::new()));
    let html = "<p>a<script></script>c".to_owned();
    let mut r = Reader::new(html, Rc::clone(&arena));
    assert!(matches!(r.read_on(), Pause::Script(_)));
    r.write("<b>b<script>2</script></b>");
    assert!(matches!(r.read_on(), Pause::Script(_)));
    assert_eq!(r.read_on(), Pause::End);
    let _ = r.finish();
    let a = arena.borrow();
    assert_eq!(
        html_of(&a, element(&a, "p")),
        "a<script></script><b>b<script>2</script></b>c"
    );
}

#[test]
fn a_document_nests_no_deeper_with_script_than_without() {
    let arena = Rc::new(RefCell::new(Arena::new()));
    let mut r = Reader::new("<div>".repeat(1_000_000), Rc::clone(&arena));
    assert_eq!(r.read_on(), Pause::End);
    assert!(r.finish().abandoned);
}

#[test]
fn markup_is_written_as_the_standard_has_it() {
    let html = "<p title=\"a &amp; &quot;b&quot;\">x &lt; y &amp; z&nbsp;<br>\
        <script>1 < 2</script><!--c--><template><i>t</i></template></p>";
    let a = px_dom::parse(html).arena;
    let p = element(&a, "p");
    assert_eq!(outer_html_of(&a, p), html);
}

#[test]
fn a_template_is_copied_with_what_is_in_it() {
    let mut a = px_dom::parse("<template id=t><p>x<b>y</b></p></template>").arena;
    let t = id(&a, "t");
    let copy = a.clone_subtree(t).expect("a copy");
    let inside = a.template_contents(copy).expect("contents");
    assert_ne!(Some(inside), a.template_contents(t));
    assert_eq!(html_of(&a, inside), "<p>x<b>y</b></p>");
}

#[test]
fn a_tree_of_another_arena_is_taken_whole() {
    let other = px_dom::parse("<div id=d><i>1</i><template><u>2</u></template>3</div>").arena;
    let mut a = Arena::new();
    let taken = a.take_from(&other, id(&other, "d")).expect("a copy");
    let same = outer_html_of(&other, id(&other, "d"));
    assert_eq!(outer_html_of(&a, taken), same);
    assert_eq!(a.get(taken).and_then(px_dom::Node::parent), None);
}

#[test]
fn ranges_follow_text_that_is_changed_split_and_joined() {
    let mut a = px_dom::parse("<p>hello world</p>").arena;
    let p = element(&a, "p");
    let t = a.child_ids(p).next().expect("text");
    let at = |n: NodeId, o: usize| BoundaryPoint::new(n, o);
    let r = a.new_range(at(t, 6), at(t, 11)).expect("a range");
    a.replace_text(t, 0, 5, "hi").expect("in bounds");
    let now = a.range(r).expect("still there");
    assert_eq!((now.start, now.end), (at(t, 3), at(t, 8)));
    let rest = a.split_text(t, 2).expect("a split");
    let now = a.range(r).expect("still there");
    assert_eq!((now.start, now.end), (at(rest, 1), at(rest, 6)));
    a.join_text(t, rest).expect("joined");
    let now = a.range(r).expect("still there");
    assert_eq!((now.start, now.end), (at(t, 3), at(t, 8)));
    assert_eq!(a.get(t).and_then(|n| n.characters()), Some("hi world"));
    // Not in the middle of a character.
    a.set_text(t, "\u{e9}").expect("any text");
    assert!(a.replace_text(t, 1, 1, "").is_err());
}

#[test]
fn a_script_has_its_turn_once() {
    let mut a = px_dom::parse("<script id=s></script>").arena;
    let s = id(&a, "s");
    a.start_script(s);
    assert!(a.get(s).is_some_and(px_dom::Node::script_already_started));
}

const FORM: &str = "<form><input id=a value=x><input id=b type=checkbox>\
    <input id=r type=radio name=g checked><input id=q type=radio name=g>\
    <select id=s><option id=o1>1<option id=o2>2</select></form>";

#[test]
fn what_is_filled_in_stays_when_the_document_changes() {
    let mut a = px_dom::parse(FORM).arena;
    let mut was = Forms::read(&a, &[]);
    was.get_mut(id(&a, "a")).expect("a").set_text("mine");
    was.toggle(id(&a, "q"));
    was.choose(id(&a, "s"), 1, false);
    // The page writes other things, and puts an option in front.
    let (field, select) = (id(&a, "a"), id(&a, "s"));
    a.set_plain_attribute(field, "value", "theirs").expect("ok");
    let new = a.new_element(name_of(px_dom::HTML, None, "option"));
    let new = new.expect("room");
    a.insert_before(id(&a, "o1"), new).expect("placed");
    let box_ = id(&a, "b");
    a.set_plain_attribute(box_, "checked", "").expect("ok");
    let mut now = Forms::read(&a, &[]);
    now.carry(&was);
    let get = |n: &str| now.get(id(&a, n)).expect("a control");
    assert_eq!(get("a").value, "mine");
    assert!(get("b").checked, "nobody had touched it");
    assert!(get("q").checked && !get("r").checked);
    assert_eq!(now.get(select).and_then(|c| c.chosen()), Some(2));
    // Until it is put back.
    now.reset(element(&a, "form"));
    let get = |n: &str| now.get(id(&a, n)).expect("a control");
    assert_eq!(get("a").value, "theirs");
    assert!(get("r").checked && !get("q").checked);
    assert_eq!(now.get(select).and_then(|c| c.chosen()), Some(0));
}

#[test]
fn a_field_nobody_touched_holds_what_its_markup_says() {
    let mut a = px_dom::parse(FORM).arena;
    let was = Forms::read(&a, &[]);
    let field = id(&a, "a");
    a.set_plain_attribute(field, "value", "new").expect("ok");
    let mut now = Forms::read(&a, &[]);
    now.carry(&was);
    assert_eq!(now.get(field).map(|c| &*c.value), Some("new"));
}

#[test]
fn folding_a_section_is_an_attribute_of_it() {
    let mut a = px_dom::parse("<details id=d><summary id=s>x</summary>y</details>").arena;
    let mut folds = px_dom::fold::Folds::read(&a);
    assert_eq!(folds.mark(&mut a), []);
    assert!(folds.toggle(id(&a, "s")));
    assert_eq!(folds.mark(&mut a), [id(&a, "d")]);
    assert_eq!(a.attribute(id(&a, "d"), "open"), Some(""));
    assert_eq!(px_dom::fold::Folds::read(&a), folds);
}

#[test]
fn a_reader_tells_what_it_put_where() {
    let arena = Rc::new(RefCell::new(Arena::new()));
    let html = "<p>a<script></script>b<i>c<script></script><table>d<b>e</table>f</b></i></p><em>g<div>h</em>";
    let mut r = Reader::new(html.to_owned(), Rc::clone(&arena));
    r.read_on();
    assert!(r.grown().is_empty());
    r.tells(true);
    let mut seen = Vec::new();
    loop {
        let pause = r.read_on();
        let a = arena.borrow();
        let name = |n| {
            let n = a.get(n).unwrap();
            match n.data() {
                px_dom::NodeData::Text { contents } => contents.to_string(),
                _ => n.element_name().unwrap().local.to_string(),
            }
        };
        for g in r.grown() {
            let sides = [g.previous, g.next].map(|n| n.map_or("-".into(), name));
            let how = if g.left { "from" } else { "in" };
            seen.push(format!(
                "{} {how} {} {}",
                name(g.node),
                name(g.parent),
                sides.join(" ")
            ));
        }
        if pause == Pause::End {
            break;
        }
        seen.push("|".into());
    }
    assert_eq!(
        seen.join(", "),
        "b in p script -, i in p b -, c in i - -, script in i c -, |, \
         table in i script -, d in i script table, b in i d table, e in b - -, b in i table -, \
         f in b - -, em in body p -, g in em - -, div in em g -, h in div - -, \
         div from em g -, div in body em -, h from div - -, h in em - -, em in div - -"
    );
    r.tells(false);
    assert!(r.grown().is_empty());
}
