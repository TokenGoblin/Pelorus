//! What there is in the window, as programs that read it to somebody go about in it: what is
//! in what, what is at a point, and what is another than it was (ADR 100). `win32::uia` says it
//! in the terms of Windows; nothing here is of any system.

use std::collections::{HashMap, HashSet};

use px_ui::tell::{Amount, Id, Kind, Marks, PAGE, Thing, Told, Tri, WINDOW};

/// The most that is said of one change. More than that is another window altogether, and
/// whoever listens is told to look again.
const MOST_NEWS: usize = 200;

/// A step from one thing to another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Out,
    Next,
    Before,
    First,
    Last,
}

#[derive(Debug, Default)]
struct Node {
    thing: Thing,
    inner: Vec<Id>,
    /// Which of what is in the same.
    at: usize,
    /// Which of all, in the order they are read. What is later is above.
    order: usize,
    /// What it is in says these words already.
    is_said: bool,
}

#[derive(Debug, Default)]
pub struct Tree {
    nodes: HashMap<Id, Node>,
    focus: Option<Id>,
}

/// Something that is another than it was.
#[derive(Clone, Debug, PartialEq)]
pub enum News {
    Focus(Id),
    /// There is something else in it, or in another order.
    Inner(Id),
    Name(Id, String, String),
    Value(Id, String, String),
    Check(Id, Tri, Tri),
    Open(Id, bool, bool),
    Chosen(Id, bool, bool),
    Amount(Id, Amount, Amount),
    /// Something else is chosen in the field that is typed in, or the caret is elsewhere.
    Caret(Id, [usize; 2]),
    /// What is worth saying unasked: something in this has changed.
    Live(Id),
}

impl Tree {
    /// Of all that is told. What something is in comes before it, and what is in nothing that
    /// is there is left out.
    #[must_use]
    pub fn new(told: Told) -> Tree {
        let mut nodes: HashMap<Id, Node> = HashMap::with_capacity(told.all.len());
        for thing in told.all {
            let id = thing.id;
            if nodes.contains_key(&id) {
                continue;
            }
            let mut node = Node::default();
            if id != WINDOW {
                let Some(around) = nodes.get_mut(&thing.parent) else {
                    continue;
                };
                node.at = around.inner.len();
                around.inner.push(id);
                node.is_said = thing.kind == Kind::Text
                    && !matches!(around.thing.kind, Kind::Document | Kind::Dialog)
                    && around.thing.name.contains(&thing.name);
            }
            node.thing = thing;
            nodes.insert(id, node);
        }
        let mut tree = Tree { nodes, focus: None };
        tree.focus = told.focus.filter(|f| tree.nodes.contains_key(f));
        let mut rest = vec![WINDOW];
        let mut order = 0;
        while let Some(id) = rest.pop() {
            if let Some(n) = tree.nodes.get_mut(&id) {
                n.order = order;
                order += 1;
                rest.extend(n.inner.iter().rev());
            }
        }
        tree
    }

    #[must_use]
    pub fn thing(&self, id: Id) -> Option<&Thing> {
        self.nodes.get(&id).map(|n| &n.thing)
    }

    /// Whether it is only a part of what it is in, that says the same.
    #[must_use]
    pub fn is_said(&self, id: Id) -> bool {
        self.nodes.get(&id).is_some_and(|n| n.is_said)
    }

    /// What is in it, in order, without what it says itself already.
    #[must_use]
    pub fn inner(&self, id: Id) -> Vec<Id> {
        let all = self.nodes.get(&id).map(|n| n.inner.as_slice());
        let mut all = all.unwrap_or_default().to_vec();
        all.retain(|id| !self.is_said(*id));
        all
    }

    /// It and all that is in it, as it is read, without what is said already.
    #[must_use]
    pub fn under(&self, id: Id) -> Vec<Id> {
        let mut out = Vec::new();
        let mut rest = vec![id];
        while let Some(id) = rest.pop() {
            if self.nodes.contains_key(&id) {
                out.push(id);
                rest.extend(self.inner(id).into_iter().rev());
            }
        }
        out
    }

    /// All that are this.
    #[must_use]
    pub fn of_kind(&self, kind: Kind) -> Vec<Id> {
        let all = self.nodes.values().filter(|n| n.thing.kind == kind);
        all.map(|n| n.thing.id).collect()
    }

    #[must_use]
    pub fn focus(&self) -> Option<Id> {
        self.focus
    }

    #[must_use]
    pub fn step(&self, id: Id, way: Step) -> Option<Id> {
        let node = self.nodes.get(&id)?;
        let beside = || Some(&self.nodes.get(&node.thing.parent)?.inner);
        match way {
            Step::First => node.inner.first().copied(),
            Step::Last => node.inner.last().copied(),
            _ if id == WINDOW => None,
            Step::Out => Some(node.thing.parent),
            Step::Next => beside()?.get(node.at + 1).copied(),
            Step::Before => beside()?.get(node.at.checked_sub(1)?).copied(),
        }
    }

    /// What is at a point of the frame: the last of those there, as they are read. The panels
    /// of the window are over the page.
    #[must_use]
    pub fn at(&self, x: i32, y: i32) -> Option<Id> {
        let is_there = |n: &&Node| n.thing.place.contains(px_ui::geom::Point { x, y });
        let over = self.nodes.get(&PAGE).map_or(usize::MAX, |n| n.order);
        // What is read after the page, and is not in it, is one of the window's panels.
        let is_panel = |n: &Node| n.thing.id.whose == 0 && n.order > over;
        let there = self.nodes.values().filter(is_there);
        let top = there.max_by_key(|n| (is_panel(n), n.order))?;
        Some(top.thing.id)
    }

    /// The nearest around something, itself included, whose changes are worth saying.
    fn live(&self, id: Id) -> Option<Id> {
        let up = |id: &Id| self.nodes.get(id).map(|n| n.thing.parent);
        let mut around = std::iter::successors(Some(id), up).take(self.nodes.len());
        around.find(|id| self.thing(*id).is_some_and(|t| t.is.has(Marks::LIVE)))
    }

    /// What is another than it was in `old`.
    #[must_use]
    pub fn since(&self, old: &Tree) -> Vec<News> {
        let mut all: Vec<&Node> = self.nodes.values().collect();
        all.sort_unstable_by_key(|n| n.order);
        let mut out = Vec::new();
        let mut lives = Vec::new();
        let mut said = HashSet::new();
        for n in all {
            let (id, now) = (n.thing.id, &n.thing);
            let was = old.nodes.get(&id);
            let is_other = was.is_none_or(|w| w.thing.name != now.name || w.inner != n.inner);
            if is_other && let Some(live) = self.live(id) {
                // One that has just come says itself only when it is urgent.
                let is_there = old.nodes.contains_key(&live);
                let is_urgent = self
                    .thing(live)
                    .is_some_and(|t| t.is.has(Marks::URGENT) && t.kind != Kind::Dialog);
                if (is_there || is_urgent) && said.insert(live) {
                    lives.push(News::Live(live));
                }
            }
            let Some(was) = was else { continue };
            if was.inner != n.inner {
                out.push(News::Inner(id));
            }
            let was = &was.thing;
            if was.name != now.name {
                out.push(News::Name(id, was.name.clone(), now.name.clone()));
            }
            if was.value != now.value {
                let words = |v: &Option<String>| v.clone().unwrap_or_default();
                out.push(News::Value(id, words(&was.value), words(&now.value)));
            }
            if let (Some(a), Some(b)) = (was.check, now.check)
                && a != b
            {
                out.push(News::Check(id, a, b));
            }
            if let (Some(a), Some(b)) = (was.open, now.open)
                && a != b
            {
                out.push(News::Open(id, a, b));
            }
            if let (Some(a), Some(b)) = (was.chosen, now.chosen)
                && a != b
            {
                out.push(News::Chosen(id, a, b));
            }
            if let (Some(a), Some(b)) = (was.amount, now.amount)
                && a != b
            {
                out.push(News::Amount(id, a, b));
            }
            if was.caret != now.caret
                && let Some(at) = now.caret
            {
                out.push(News::Caret(id, at));
            }
        }
        if out.len() > MOST_NEWS {
            out = vec![News::Inner(WINDOW)];
        }
        lives.truncate(MOST_NEWS);
        out.extend(lives);
        // Last, so that what is said of it is what there is now.
        if self.focus != old.focus {
            out.extend(self.focus.map(News::Focus));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use px_ui::geom::Rect;

    fn thing(whose: u64, key: u64, parent: Id, kind: Kind, name: &str, place: Rect) -> Thing {
        Thing {
            id: Id { whose, key },
            parent,
            kind,
            name: name.into(),
            place,
            ..Thing::default()
        }
    }

    const DOCUMENT: Id = Id { whose: 3, key: 9 };

    fn told() -> Told {
        let page = Rect::new(0, 50, 100, 100);
        Told {
            all: vec![
                thing(
                    0,
                    1,
                    Id::default(),
                    Kind::Window,
                    "",
                    Rect::new(0, 0, 100, 150),
                ),
                thing(0, 7, WINDOW, Kind::Button, "Back", Rect::new(0, 0, 20, 20)),
                thing(0, 2, WINDOW, Kind::Group, "", page),
                thing(0, 8, WINDOW, Kind::Dialog, "Ask", Rect::new(10, 60, 20, 20)),
                thing(3, 9, PAGE, Kind::Document, "Shop", page),
                thing(
                    3,
                    10,
                    DOCUMENT,
                    Kind::Heading(1),
                    "Good shoes",
                    Rect::new(0, 50, 90, 40),
                ),
                thing(
                    3,
                    11,
                    Id { whose: 3, key: 10 },
                    Kind::Text,
                    "Good",
                    Rect::new(0, 50, 40, 40),
                ),
                thing(3, 12, DOCUMENT, Kind::Status, "", Rect::new(0, 100, 90, 10)),
                thing(
                    3,
                    13,
                    Id { whose: 3, key: 12 },
                    Kind::Text,
                    "None",
                    Rect::default(),
                ),
                thing(3, 14, Id { whose: 5, key: 1 }, Kind::Text, "nowhere", page),
            ],
            focus: Some(DOCUMENT),
        }
    }

    fn id(key: u64) -> Id {
        Id { whose: 3, key }
    }

    #[test]
    fn it_can_be_gone_about_in() {
        let t = Tree::new(told());
        let own = |key| Id { whose: 0, key };
        assert_eq!(t.step(WINDOW, Step::First), Some(own(7)));
        assert_eq!(t.step(WINDOW, Step::Last), Some(own(8)));
        assert_eq!(t.step(WINDOW, Step::Out), None);
        assert_eq!(t.step(own(7), Step::Next), Some(PAGE));
        assert_eq!(t.step(own(7), Step::Before), None);
        assert_eq!(t.step(PAGE, Step::First), Some(DOCUMENT));
        assert_eq!(t.step(id(12), Step::Before), Some(id(10)));
        assert_eq!(t.step(id(12), Step::Next), None);
        assert_eq!(t.step(id(12), Step::Out), Some(DOCUMENT));
        assert!(t.thing(id(14)).is_none(), "it is in nothing");
        assert!(t.is_said(id(11)) && !t.is_said(id(13)));
        assert_eq!(t.focus(), Some(DOCUMENT));
    }

    #[test]
    fn what_is_at_a_point_is_what_is_seen_there() {
        let t = Tree::new(told());
        assert_eq!(t.at(5, 55), Some(id(11)));
        assert_eq!(t.at(80, 55), Some(id(10)));
        assert_eq!(t.at(15, 65), Some(Id { whose: 0, key: 8 }));
        assert_eq!(t.at(50, 140), Some(DOCUMENT));
        assert_eq!(t.at(500, 5), None);
    }

    #[test]
    fn what_changed_is_said_and_what_did_not_is_not() {
        let old = Tree::new(told());
        assert!(Tree::new(told()).since(&old).is_empty());
        let mut now = told();
        for t in &mut now.all {
            if t.id == id(12) {
                t.is = Marks::LIVE;
            }
            if t.id == id(13) {
                t.name = "One".into();
            }
        }
        now.all.retain(|t| t.id != id(11));
        now.focus = Some(id(10));
        let news = Tree::new(now.clone()).since(&old);
        let want = [
            News::Inner(id(10)),
            News::Name(id(13), "None".into(), "One".into()),
            News::Live(id(12)),
            News::Focus(id(10)),
        ];
        assert_eq!(news, want);
        // Another page altogether is said once.
        let old = Tree::new(now.clone());
        for k in 0..400 {
            now.all.push(thing(
                3,
                100 + k,
                DOCUMENT,
                Kind::Text,
                "x",
                Rect::default(),
            ));
        }
        let more = Tree::new(now.clone());
        assert_eq!(more.since(&old), [News::Inner(DOCUMENT)]);
        for t in &mut now.all {
            t.name.push('y');
        }
        let news = Tree::new(now).since(&more);
        assert_eq!(news.first(), Some(&News::Inner(WINDOW)));
        assert_eq!(news.len(), 2, "{news:?}");
    }
}
