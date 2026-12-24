//! Which elements have an `id` or a `name`, without a walk to find out.
//!
//! Scripts ask by `id` all the time, and for what is on the window more often than that: a
//! name that nothing has there is that of an element, maybe. A list that was made anew after
//! each change of the tree cost as much as the tree is long, and a script that adds to a long
//! list looks something up at every step.
//!
//! So this is kept by what elements say of themselves, and not by where they are: moving one
//! changes nothing here. What it has is a guess. Each is looked at again when it is asked for,
//! so an element that is gone, or is called something else by now, may stay until then.

use std::collections::{HashMap, HashSet};

use html5ever::{QualName, local_name, ns};

use crate::arena::Arena;
use crate::handle::NodeId;
use crate::node::Node;

/// By what an element is asked for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum By {
    Id,
    Name,
}

/// How many more there may be than there were after the last time of tidying up.
const SLACK: usize = 1024;

#[derive(Default)]
pub(crate) struct Named {
    /// `None` until somebody asks: a page that no script looks into needs none of it.
    kept: Option<Box<Kept>>,
}

#[derive(Default)]
struct Kept {
    ids: HashMap<Box<str>, Vec<NodeId>>,
    names: HashMap<Box<str>, Vec<NodeId>>,
    /// How many are in both.
    count: usize,
    /// Tidy up when there are more than this.
    most: usize,
}

/// A copy of a tree is for whoever draws it, who does not ask.
impl Clone for Named {
    fn clone(&self) -> Self {
        Named::default()
    }
}

fn by_of(name: &QualName) -> Option<By> {
    if name.ns != ns!() {
        return None;
    }
    match name.local {
        local_name!("id") => Some(By::Id),
        local_name!("name") => Some(By::Name),
        _ => None,
    }
}

impl Kept {
    fn read(&mut self, id: NodeId, node: Option<&Node>) {
        for a in node.and_then(Node::attrs).unwrap_or_default() {
            if let Some(by) = by_of(&a.name) {
                self.add(by, &a.value, id);
            }
        }
    }

    fn add(&mut self, by: By, name: &str, node: NodeId) {
        let all = match by {
            By::Id => &mut self.ids,
            By::Name => &mut self.names,
        };
        match all.get_mut(name) {
            Some(nodes) if nodes.last() == Some(&node) => return,
            Some(nodes) => nodes.push(node),
            None => {
                all.insert(name.into(), vec![node]);
            }
        }
        self.count = self.count.saturating_add(1);
    }
}

impl Arena {
    /// An element is there, or says something else of itself.
    pub(crate) fn note_named(&mut self, id: NodeId, about: Option<&QualName>) {
        if self.named.kept.is_none() || about.is_some_and(|n| by_of(n).is_none()) {
            return;
        }
        let Some(mut kept) = self.named.kept.take() else {
            return;
        };
        kept.read(id, self.get(id));
        if kept.count > kept.most {
            kept = self.find_named();
        }
        self.named.kept = Some(kept);
    }

    /// How many names are kept, with what is out of date among them.
    #[doc(hidden)]
    pub fn names_kept(&self) -> usize {
        self.named.kept.as_ref().map_or(0, |k| k.count)
    }

    fn find_named(&self) -> Box<Kept> {
        let mut kept = Box::<Kept>::default();
        for (id, node) in self.nodes() {
            kept.read(id, Some(node));
        }
        kept.most = kept.count.saturating_mul(2).saturating_add(SLACK);
        kept
    }

    /// The elements in the document that have this `id` or `name`, in the order of the tree.
    pub fn named(&mut self, by: By, name: &str) -> Vec<NodeId> {
        let mut kept = match self.named.kept.take() {
            Some(kept) => kept,
            None => self.find_named(),
        };
        let all = match by {
            By::Id => &mut kept.ids,
            By::Name => &mut kept.names,
        };
        let mut found = Vec::new();
        if let Some(nodes) = all.get_mut(name) {
            let before = nodes.len();
            let attribute = match by {
                By::Id => "id",
                By::Name => "name",
            };
            nodes.sort_unstable();
            nodes.dedup();
            nodes.retain(|n| self.attribute(*n, attribute) == Some(name));
            kept.count = kept.count.saturating_sub(before - nodes.len());
            let document = self.document();
            let there = nodes.iter().copied();
            found.extend(there.filter(|n| self.root_of(*n) == document));
            if nodes.is_empty() {
                all.remove(name);
            }
        }
        self.named.kept = Some(kept);
        if found.len() > 1 {
            // Rare, since two are not to have one `id`, so this may take a walk.
            let in_order = self.descendants(self.document());
            let known: HashSet<NodeId> = found.iter().copied().collect();
            found = in_order.filter(|n| known.contains(n)).collect();
        }
        found
    }
}
