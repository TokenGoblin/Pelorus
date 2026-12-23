//! A page for tests of its scripts. Selectors, styles and boxes are its process's: here a
//! few simple selectors stand in for them, and `px-page` tests the real ones.

#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use px_dom::form::Flaw;
use px_dom::{Arena, NodeId};
use px_script::{
    Boxed, Edit, Held, Holds, Host, HostOptions, Outcome, Outside, PageOptions, SheetOf, SheetText,
    Sight,
};

pub struct Around {
    arena: Rc<RefCell<Arena>>,
    focused: Option<NodeId>,
    held: HashMap<(NodeId, Holds), Held>,
}

fn simple(arena: &Arena, id: NodeId, one: &str) -> bool {
    match one {
        ":modal" => return arena.raised(id) == Some(px_dom::top::Top::Modal),
        ":popover-open" => return arena.raised(id) == Some(px_dom::top::Top::Popover),
        _ => {}
    }
    let Some(node) = arena.get(id).filter(|n| n.is_element()) else {
        return false;
    };
    if let Some(i) = one.strip_prefix('#') {
        return node.attribute("id") == Some(i);
    }
    if let Some(c) = one.strip_prefix('.') {
        let class = node.attribute("class").unwrap_or_default();
        return class.split(' ').any(|x| x == c);
    }
    one == "*" || node.element_name().is_some_and(|n| *n.local == *one)
}

impl Outside for Around {
    fn select(&mut self, root: NodeId, selector: &str, first: bool) -> Option<Vec<NodeId>> {
        if selector.is_empty() || selector.contains(['[', '!']) {
            return None;
        }
        let arena = self.arena.borrow();
        let all = arena.descendants(root).filter(|n| *n != root);
        let found = all.filter(|n| selector.split(',').any(|s| simple(&arena, *n, s.trim())));
        Some(found.take(if first { 1 } else { usize::MAX }).collect())
    }
    fn matches(&mut self, node: NodeId, selector: &str) -> Option<bool> {
        if selector.contains(['[', '!']) {
            return None;
        }
        Some(simple(&self.arena.borrow(), node, selector))
    }
    fn changed(&mut self) {}
    fn style(&mut self, text: &str) -> Vec<(String, String, bool)> {
        let all = text.split(';').filter_map(|d| d.split_once(':'));
        all.map(|(n, v)| (n.trim().to_owned(), v.trim().to_owned(), false))
            .collect()
    }
    fn style_value(&mut self, text: &str, property: &str) -> (String, bool) {
        let found = self.style(text).into_iter().find(|d| d.0 == property);
        (found.map(|d| d.1).unwrap_or_default(), false)
    }
    fn style_with(&mut self, text: &str, name: &str, value: &str, _: bool) -> Option<String> {
        if value == "nonsense" {
            return None;
        }
        let mut all = self.style(text);
        all.retain(|d| d.0 != name);
        all.push((name.to_owned(), value.to_owned(), false));
        Some(all.iter().map(|d| format!("{}: {};", d.0, d.1)).collect())
    }
    fn style_without(&mut self, text: &str, property: &str) -> String {
        let mut all = self.style(text);
        all.retain(|d| d.0 != property);
        all.iter().map(|d| format!("{}: {};", d.0, d.1)).collect()
    }
    fn descriptors(&mut self, text: &str) -> Vec<(String, String, bool)> {
        self.style(text)
    }
    fn rules(&mut self, _: &str, _: &str) -> Vec<px_dom::rule::Rule> {
        Vec::new()
    }
    fn media_queries(&mut self, _: &str) -> Vec<String> {
        Vec::new()
    }
    fn sheet(&mut self, _: NodeId) -> Option<SheetText> {
        None
    }
    fn sheets_in(&mut self, _: NodeId) -> Vec<NodeId> {
        Vec::new()
    }
    fn edit_sheet(&mut self, _: SheetOf, _: Edit) {}
    fn adopt(&mut self, _: NodeId, _: Vec<u32>) {}
    fn properties(&mut self) -> Vec<String> {
        vec!["color".to_owned(), "background-color".to_owned()]
    }
    fn computed(&mut self, _: NodeId, property: &str) -> String {
        if property == "display" { "block" } else { "" }.to_owned()
    }
    fn boxed(&mut self, _: NodeId) -> Option<Boxed> {
        Some(Boxed {
            border: [10.0, 20.0, 300.0, 40.0],
            placed: [10.0, 20.0, 300.0, 40.0],
            ..Boxed::default()
        })
    }
    fn cut_by(&mut self, _: NodeId) -> Vec<NodeId> {
        Vec::new()
    }
    fn at_point(&mut self, _: f64, _: f64) -> Option<NodeId> {
        None
    }
    fn sight(&mut self) -> Sight {
        Sight {
            width: 800.0,
            height: 600.0,
            scrolled: (0.0, 0.0),
        }
    }
    fn scroll(&mut self, _: Option<NodeId>, _: f64, _: f64) {}
    fn scroll_to_show(&mut self, _: NodeId) {}
    fn media(&mut self, query: &str) -> bool {
        query == "screen"
    }
    fn picture(&mut self, _: NodeId) -> Option<(u32, u32)> {
        None
    }
    fn held(&mut self, node: NodeId, what: Holds) -> Option<Held> {
        self.held.get(&(node, what)).cloned()
    }
    fn hold(&mut self, node: NodeId, held: Held) {
        let what = match held {
            Held::Text(_) => Holds::Text,
            Held::On(_) => Holds::On,
            Held::Chosen(_) => Holds::Chosen,
            Held::Selected(..) => Holds::Selected,
            Held::Wrong(_) => Holds::Wrong,
        };
        self.held.insert((node, what), held);
    }
    /// Only what script says is wrong with it.
    fn flaws(&mut self, node: NodeId) -> Option<(Vec<Flaw>, String)> {
        Some(match self.held.get(&(node, Holds::Wrong)) {
            Some(Held::Wrong(text)) if !text.is_empty() => (vec![Flaw::Said], text.clone()),
            _ => (Vec::new(), String::new()),
        })
    }
    fn unready(&mut self, _: NodeId, _: Option<NodeId>) -> Vec<NodeId> {
        Vec::new()
    }
    fn complain(&mut self, _: NodeId) {}
    fn play(&mut self, _: Vec<px_script::Animated>) {}
    fn supports(&mut self, condition: &str) -> bool {
        condition == "(display: grid)" || condition.contains("cubic-bezier(")
    }
    fn reset(&mut self, _: NodeId) {}
    fn focused(&mut self) -> Option<NodeId> {
        self.focused
    }
    fn focus(&mut self, node: Option<NodeId>) -> bool {
        self.focused = node;
        true
    }
    fn entries(&mut self, form: NodeId, _: Option<NodeId>) -> Vec<(String, Option<String>)> {
        let arena = self.arena.borrow();
        let get = |n: NodeId, a: &str| arena.attribute(n, a).map(str::to_owned);
        let all = arena.descendants(form);
        all.filter_map(|n| Some((get(n, "name")?, get(n, "value"))))
            .collect()
    }
    fn random(&mut self, bytes: &mut [u8]) -> bool {
        // Not at all: a test has to know what comes.
        bytes.fill(0xAB);
        true
    }
    fn cookies(&mut self) -> String {
        "a=1".to_owned()
    }
    fn set_cookie(&mut self, _: &str) {}
    fn names(&mut self) -> (String, String) {
        ("Mozilla/5.0 (test)".to_owned(), "en-US".to_owned())
    }
    fn allows_script(&mut self, _: NodeId, _: &str) -> bool {
        true
    }
    fn allows_handler(&mut self, _: &str) -> bool {
        true
    }
}

pub struct Page {
    pub host: Host,
    pub arena: Rc<RefCell<Arena>>,
}

#[cfg(test)]
impl Page {
    pub fn new(html: &str) -> Page {
        let arena = Rc::new(RefCell::new(px_dom::parse(html).arena));
        let mut host = Host::with_options(HostOptions::new(1)).expect("a host");
        let outside = Around {
            arena: Rc::clone(&arena),
            focused: None,
            held: HashMap::new(),
        };
        host.open(PageOptions {
            arena: Rc::clone(&arena),
            outside: Box::new(outside),
            address: "https://example.com/dir/page?q=1#top".to_owned(),
            origin: Some("https://example.com".to_owned()),
            base: None,
            within: None,
            referrer: String::new(),
            charset: "UTF-8",
            quirks: false,
            stores: Some(px_script::Stores::default()),
        })
        .expect("a page");
        Page { host, arena }
    }

    pub fn run(&mut self, js: &str) -> String {
        match self.host.eval(js) {
            Outcome::Value(v) => v,
            Outcome::Error(e) => format!("threw {e}"),
            Outcome::Terminated(r) => format!("ended {r:?}"),
        }
    }

    pub fn body(&self) -> String {
        let arena = self.arena.borrow();
        let mut all = arena.descendants(arena.document());
        let body = all.find(|n| arena.get(*n).is_some_and(|n| n.is_html("body")));
        px_dom::html_of(&arena, body.expect("a body"))
    }

    pub fn find(&self, id: &str) -> NodeId {
        let arena = self.arena.borrow();
        arena
            .descendants(arena.document())
            .find(|n| arena.attribute(*n, "id") == Some(id))
            .expect("the element")
    }
}
