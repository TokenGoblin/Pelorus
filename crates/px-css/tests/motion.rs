//! What moves: transitions and animations at a moment of a page's clock, and what the page
//! is told of them.

use px_css::controls::Attention;
use px_css::engine::StyleEngine;
use px_css::shadow::Shadows;
use px_css::view::StyleRoot;
use px_dom::form::Forms;
use px_dom::{Arena, NodeId};

struct Page {
    arena: Arena,
    engine: StyleEngine,
    root: Option<StyleRoot>,
}

impl Page {
    fn new(css: &str, html: &str) -> Page {
        let dom = px_dom::parse(html);
        let quirks = px_css::engine::quirks_mode_of(&dom);
        let mut engine = StyleEngine::new(800.0, 600.0, quirks);
        engine.add_author_stylesheet(css, "https://example.invalid/a.css");
        Page {
            arena: dom.arena,
            engine,
            root: None,
        }
    }

    /// Work its styles out at a moment, after telling of what has happened till then.
    fn at(&mut self, now: f64) -> Vec<String> {
        let (told, _) = self.engine.motion.advance(now);
        self.style();
        let mut told: Vec<String> = told
            .iter()
            .map(|t| format!("{} {}{} {:.1}", t.event, t.name, t.pseudo, t.elapsed))
            .collect();
        told.sort();
        told
    }

    fn style(&mut self) {
        let mut copy = self.arena.clone();
        let forms = Forms::default();
        let styled = self.engine.style_flat_document(
            &mut copy,
            &forms,
            Attention::default(),
            Shadows::default(),
            None,
        );
        self.root = Some(styled.expect("a root element"));
    }

    fn x(&self) -> NodeId {
        let mut all = self.arena.descendants(self.arena.document());
        let is = |n: &NodeId| self.arena.attribute(*n, "id") == Some("x");
        all.find(is).expect("the element")
    }

    fn get(&self, property: &str) -> String {
        let root = self.root.as_ref().expect("styles");
        self.engine.computed(&self.arena, root, self.x(), property)
    }

    fn set(&mut self, name: &str, value: &str) {
        let x = self.x();
        let name = px_dom::name_of("", None, name);
        self.arena
            .set_attribute(x, name, value.into())
            .expect("an element");
    }
}

#[test]
fn a_change_takes_its_time() {
    let mut p = Page::new(
        "#x{opacity:0;transition:opacity 1s linear 1s}#x.on{opacity:1}",
        "<p id=x>x",
    );
    assert!(p.at(0.0).is_empty());
    assert_eq!(p.get("opacity"), "0");
    p.set("class", "on");
    p.at(10.0);
    assert_eq!(p.get("opacity"), "0", "it waits");
    assert_eq!(p.engine.motion.next(), Some(0.0), "to be told of");
    assert_eq!(p.at(10.0), ["transitionrun opacity 0.0"]);
    assert_eq!(p.engine.motion.next(), Some(11.0));
    assert!(p.engine.motion.moving().is_empty());
    assert_eq!(p.at(11.5), ["transitionstart opacity 0.0"]);
    assert_eq!(p.get("opacity"), "0.5");
    assert_eq!(p.engine.motion.moving(), [p.x()]);
    assert_eq!(p.at(12.5), ["transitionend opacity 1.0"]);
    assert_eq!(p.get("opacity"), "1");
    assert_eq!(p.engine.motion.next(), None);
    // Back, and on again before it is there.
    p.set("class", "");
    p.at(20.0);
    p.at(21.25);
    assert_eq!(p.get("opacity"), "0.75");
}

#[test]
fn what_is_hidden_stops() {
    let mut p = Page::new(
        "#x{margin-left:0;transition:margin-left 1s linear}#x.on{margin-left:100px}",
        "<div id=y><p id=x>x</div>",
    );
    p.at(0.0);
    p.set("class", "on");
    p.at(0.0);
    p.at(0.5);
    assert_eq!(p.get("margin-left"), "50px");
    p.set("style", "display:none");
    p.at(0.6);
    assert_eq!(p.at(0.7), ["transitioncancel margin-left 0.6"]);
    p.set("style", "");
    p.at(0.8);
    assert_eq!(p.get("margin-left"), "100px", "it does not begin again");
}

#[test]
fn what_is_before_an_element_begins_when_the_element_is_shown() {
    let css = "@keyframes k{from{opacity:0}to{opacity:1}}\
               #x{display:none}#x.on{display:block}\
               #x::before{content:'';animation:k 2s linear}";
    let mut p = Page::new(css, "<div id=x>x</div>");
    assert!(p.at(0.0).is_empty());
    assert!(p.at(1.0).is_empty(), "nobody sees it");
    p.set("class", "on");
    assert!(p.at(5.0).is_empty());
    assert_eq!(p.at(6.0), ["animationstart k::before 0.0"]);
    assert_eq!(p.at(7.5), ["animationend k::before 2.0"]);
    p.set("class", "");
    p.at(8.0);
    p.set("class", "on");
    p.at(9.0);
    assert_eq!(p.at(10.0), ["animationstart k::before 0.0"], "and again");
}

#[test]
fn an_animation_runs_and_stays_where_it_ends() {
    let mut p = Page::new(
        "@keyframes in{from{opacity:0}to{opacity:.8}}\
         #x{animation:in 2s linear 1s 2 alternate-reverse both}",
        "<p id=x>x",
    );
    p.at(0.0);
    assert_eq!(p.get("opacity"), "0.8", "it is as it begins before it does");
    assert!(p.at(0.5).is_empty());
    assert_eq!(p.at(2.0), ["animationstart in 0.0"]);
    assert_eq!(p.get("opacity"), "0.4");
    assert_eq!(p.at(3.5), ["animationiteration in 0.0"]);
    assert_eq!(p.get("opacity"), "0.2");
    assert_eq!(p.at(9.0), ["animationend in 2.0"]);
    assert_eq!(p.get("opacity"), "0.8");
    assert_eq!(p.engine.motion.next(), None);
    // Other rules: it is still the one that has ended.
    p.engine
        .add_author_stylesheet("p{color:red}", "https://example.invalid/b.css");
    p.engine.motion.forget_styles();
    assert!(p.at(10.0).is_empty());
    assert!(p.at(10.1).is_empty());
    assert_eq!(p.get("opacity"), "0.8");
    p.set("style", "animation:none");
    p.at(11.0);
    assert_eq!(p.get("opacity"), "1");
}

#[test]
fn one_without_end_goes_round() {
    let mut p = Page::new(
        "@keyframes go{from{left:0}to{left:100px}}#x{position:relative}\
         #x::before{content:'a';position:relative;animation:go 1s linear infinite}",
        "<p id=x>x",
    );
    p.at(0.0);
    assert_eq!(p.at(0.1), ["animationstart go::before 0.0"]);
    let told = p.at(1000.25);
    assert!(told.len() < 40 && told.iter().all(|t| t.starts_with("animationiteration")));
    assert_eq!(p.engine.motion.moving(), [p.x()]);
    let next = p.engine.motion.next().expect("it goes on");
    assert!((1000.0..1001.5).contains(&next), "{next}");
}

#[test]
fn a_page_that_is_only_looked_at_stays_as_it_is() {
    let mut p = Page::new(
        "#x{opacity:0;transition:opacity 1s}#x.on{opacity:1}",
        "<p id=x>x",
    );
    p.style();
    p.set("class", "on");
    p.style();
    assert_eq!(p.get("opacity"), "1");
}
