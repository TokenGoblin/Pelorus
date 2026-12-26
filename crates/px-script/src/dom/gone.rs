//! What a script has thrown away (HTML has no word for it, since nobody can tell): elements
//! that are in no tree that anybody sees, and that no script has a way to.
//!
//! The script engine collects its own objects, and the tree is the page's. An element that a
//! script has had goes on having the same object, with whatever the script put on it, for as
//! long as it can be come by, so its object is kept here. A page that is open all day and
//! changes its rows would so keep every row that it ever had. From time to time it is looked
//! which of the trees that hang on nothing are not held by anybody here either, and the engine
//! is asked which of those scripts can still get at. The rest goes.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use boa_engine::{Context, JsResult};
use px_dom::NodeId;

use super::observe::{Change, Observers};
use super::things::Thing;
use super::{Key, Kind, Page, boa, node_id};

/// It is not looked before there are so many nodes more than there were left the last time.
const FEWEST: usize = 20_000;

/// When it is looked next.
#[derive(Default)]
pub(crate) struct Looks {
    /// At so many nodes; zero for never yet.
    at: usize,
    /// Already, since large pictures have come together.
    pub now: bool,
}

/// The node that a handle is of or belongs to.
fn node_of((index, generation): Key) -> Option<NodeId> {
    match Kind::of(index)? {
        Kind::Thing
        | Kind::AroundWindow
        | Kind::KnownWindow
        | Kind::InnerWindow
        | Kind::OpenedWindow
        | Kind::OpenerWindow
        | Kind::AroundPlace
        | Kind::KnownPlace
        | Kind::InnerPlace
        | Kind::OpenedPlace
        | Kind::OpenerPlace => None,
        _ => node_id(index, generation),
    }
}

impl Page {
    /// Whether enough nodes have come together for it to be worth while.
    pub(super) fn wants_look(&self) -> bool {
        // What is about to be done with a node names it.
        let idle = self.due.is_empty() && self.asks.is_empty() && !self.reading;
        idle && (self.looks.now || self.arena.borrow().len() >= self.looks.at.max(FEWEST))
    }

    /// The nodes that something here goes by.
    fn name_held(&self, say: &mut dyn FnMut(NodeId)) {
        for thing in self.things.all() {
            name_all(thing, say);
        }
        self.observers.named(say);
        self.script.iter().for_each(|n| say(*n));
        self.awaited.iter().for_each(|a| say(a.of()));
        self.pending.iter().for_each(|n| say(*n));
        self.before.iter().for_each(|(a, b)| {
            say(*a);
            say(*b);
        });
        self.targets.values().for_each(|n| say(*n));
        self.workers.keys().for_each(|n| say(*n));
        self.kin.named(say);
        self.edits.named(say);
        self.capture.named(say);
        let mut keyed = |k: Key| {
            if let Some(n) = node_of(k) {
                say(n);
            }
        };
        self.telling.iter().for_each(|k| keyed(*k));
        self.busy.keys().for_each(|k| keyed(*k));
    }

    /// What was known of nodes that are not there any more.
    fn forget_gone(&mut self, gone: &HashSet<NodeId>) {
        let is_gone = |n: &NodeId| gone.contains(n);
        let at_one = |k: &Key| node_of(*k).is_some_and(|n| gone.contains(&n));
        self.events.forget_all(&at_one);
        self.lists.retain(|k, _| !at_one(k));
        self.attrs.retain(|(n, _), _| !is_gone(n));
        self.lives.retain(|(n, ..), _| !is_gone(n));
        self.others.retain(|n, _| !is_gone(n));
        self.made_for.retain(|n, d| !is_gone(n) && !is_gone(d));
        self.loose.retain(|(n, _), _| !is_gone(n));
        self.ways.retain(|n, _| !is_gone(n));
        self.outputs.retain(|n, _| !is_gone(n));
        self.file_lists.retain(|n, _| !is_gone(n));
        self.undecided.retain(|n| !is_gone(n));
        self.answers.retain(|n, _| !is_gone(n));
        self.targets.retain(|(n, _), _| !is_gone(n));
        self.eager.retain(|n| !is_gone(n));
        self.media.retain(|n, _| !is_gone(n));
        self.observers.forget(&is_gone);
        self.custom.forget(&is_gone);
        self.sheets.forget_nodes(&is_gone);
        for n in self.canvases.forget(&is_gone) {
            self.outside.drop_board(n);
        }
        self.ids = None;
    }
}

/// The nodes that a thing goes by.
fn name_all(thing: &Thing, say: &mut dyn FnMut(NodeId)) {
    let mut keyed = |k: &Key| {
        if let Some(n) = node_of(*k) {
            say(n);
        }
    };
    match thing {
        Thing::Event(e) => {
            e.target
                .iter()
                .chain(&e.current)
                .chain(&e.path)
                .for_each(&mut keyed);
            for (_, v) in &e.members {
                if let super::rt::ScriptValue::Platform(index, generation, _) = v {
                    keyed(&(*index, *generation));
                }
            }
        }
        Thing::List(all) => all.iter().for_each(|n| say(*n)),
        Thing::Live { root: n, .. }
        | Thing::Radios { form: n, .. }
        | Thing::Computed(n, _)
        | Thing::Caret(n, _)
        | Thing::Worker(n) => say(*n),
        Thing::Still(ends) => ends.iter().for_each(|(n, _)| say(*n)),
        Thing::Attr { owner, .. } => owner.iter().for_each(|n| say(*n)),
        Thing::Iterator(i) => i.named(say),
        Thing::Walker(w) => w.named(say),
        Thing::Record(r) => r.named(say),
        Thing::Crossing(c) => c.named(say),
        Thing::Crossed(c) => c.named(say),
        Thing::Sized(m) => m.named(say),
        Thing::Svg(v) => v.named(say),
        Thing::Css(part) => part.named(say),
        Thing::Answer(a) => a.named(say),
        Thing::Effect(e) => e.named(say),
        Thing::Transfer(t) => t.named(say),
        // An observer that watches a node does not hold it, and a range is in the tree.
        _ => {}
    }
}

impl Change {
    pub fn named(&self, say: &mut dyn FnMut(NodeId)) {
        if let Change::Children {
            added,
            removed,
            previous,
            next,
        } = self
        {
            added
                .iter()
                .chain(removed)
                .chain(previous)
                .chain(next)
                .for_each(|n| say(*n));
        }
    }
}

impl Observers {
    fn named(&self, say: &mut dyn FnMut(NodeId)) {
        self.hosts.iter().for_each(|n| say(*n));
    }
}

/// Let go of the trees that nobody has a way to.
pub(super) fn look(ctx: &mut Context, page: &Rc<RefCell<Page>>) -> JsResult<()> {
    // Lists, events and the like that scripts have let go of name nodes no more.
    ctx.clear_kept_objects();
    boa_engine::gc::force_collect();
    boa::sweep::<Page>(ctx)?;
    let trees = page.borrow().arena.borrow().adrift();
    let (trees, all) = not_named(&page.borrow(), trees, ctx);
    let gone = boa::unreached(ctx, &all)?;
    let mut p = page.borrow_mut();
    let mut nodes = HashSet::new();
    for tree in gone.into_iter().filter_map(|i| trees.get(i)) {
        nodes.extend(tree.iter().copied());
        if let Some(root) = tree.first() {
            let _ = p.arena.borrow_mut().remove_subtree(*root);
        }
    }
    if !nodes.is_empty() {
        p.forget_gone(&nodes);
    }
    let left = p.arena.borrow().len();
    p.looks.now = false;
    p.looks.at = left.saturating_mul(2).max(left + FEWEST);
    Ok(())
}

/// Those of the trees that nothing here goes by, and what belongs together with each.
fn not_named(
    p: &Page,
    trees: Vec<Vec<NodeId>>,
    ctx: &Context,
) -> (Vec<Vec<NodeId>>, Vec<boa::Together>) {
    let mut of: HashMap<NodeId, usize> = HashMap::new();
    for (i, tree) in trees.iter().enumerate() {
        of.extend(tree.iter().map(|n| (*n, i)));
    }
    let mut named: HashSet<usize> = HashSet::new();
    p.name_held(&mut |n| named.extend(of.get(&n)));
    for (from, to) in p.arena.borrow().range_ends() {
        named.extend([from, to].iter().filter_map(|n| of.get(n)));
    }
    let of = |k: &Key| {
        let i = of.get(&node_of(*k)?)?;
        (!named.contains(i)).then_some(*i)
    };
    let mut all: Vec<boa::Together> = vec![Default::default(); trees.len()];
    for (index, generation) in boa::lasting(ctx) {
        let Some(g) = std::num::NonZeroU32::new(generation) else {
            continue;
        };
        if let Some(t) = of(&(index, g)).and_then(|i| all.get_mut(i)) {
            t.0.push((index, generation));
        }
    }
    // What listens only to them goes with them, and may be what has a way to them.
    let mut times: HashMap<u64, i64> = HashMap::new();
    boa::ScriptHost::held(p, &mut |id| *times.entry(id).or_default() += 1);
    p.events.held_by(&mut |k, id| {
        if of(&k).is_some() {
            *times.entry(id).or_default() -= 1;
        }
    });
    p.events.held_by(&mut |k, id| {
        if let Some(t) = of(&k).and_then(|i| all.get_mut(i))
            && times.get(&id) == Some(&0)
        {
            t.1.push(id);
        }
    });
    let kept = trees.into_iter().zip(all).enumerate();
    kept.filter(|(i, _)| !named.contains(i))
        .map(|(_, t)| t)
        .unzip()
}
