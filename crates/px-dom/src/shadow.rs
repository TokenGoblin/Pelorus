//! Shadow trees (DOM, "shadow trees" and "slots").
//!
//! A shadow root is a fragment that hangs on an element, its host. It is no child of the
//! host: a walk of the tree does not come by it unless it asks to
//! ([`Arena::with_shadows`]), which is what keeps what is in it a component's own affair.
//!
//! What a reader sees is another tree, the *flat* one: the shadow tree is in the host in
//! the place of the host's children, and those are in the slots of the shadow tree.
//! [`Arena::flatten`] makes it, for a copy of the document that is to be laid out, and
//! gives back how everything it moved was linked before: selectors go by that.

use std::collections::{BTreeMap, HashMap};

use crate::{Arena, Node, NodeData, NodeId, TreeError};

/// A shadow root and what its maker said of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shadow {
    pub root: NodeId,
    /// Whether script outside may have it.
    pub open: bool,
    pub delegates_focus: bool,
    /// It came with the markup, and no script has asked for it yet.
    pub declared: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Shadows {
    by_host: BTreeMap<NodeId, Shadow>,
    hosts: BTreeMap<NodeId, NodeId>,
}

impl Shadows {
    /// The node is about to be gone. What hung on it goes with it.
    pub fn forget(&mut self, id: NodeId) -> Option<NodeId> {
        if let Some(host) = self.hosts.remove(&id) {
            self.by_host.remove(&host);
        }
        let shadow = self.by_host.remove(&id)?;
        self.hosts.remove(&shadow.root);
        Some(shadow.root)
    }
}

impl Arena {
    /// Every shadow root, with its host.
    pub(crate) fn shadow_roots(&self) -> impl Iterator<Item = (NodeId, NodeId)> {
        self.shadows.hosts.iter().map(|(root, host)| (*root, *host))
    }
}

/// How a node was linked in the document.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Links {
    pub parent: Option<NodeId>,
    pub prev: Option<NodeId>,
    pub next: Option<NodeId>,
    pub first: Option<NodeId>,
    pub last: Option<NodeId>,
}

impl Links {
    fn of(n: &Node) -> Links {
        Links {
            parent: n.parent(),
            prev: n.prev_sibling(),
            next: n.next_sibling(),
            first: n.first_child(),
            last: n.last_child(),
        }
    }
}

/// What a flat tree does not say of the document it was made of.
#[derive(Clone, Debug, Default)]
pub struct Flat {
    /// The links of every node that is linked otherwise now.
    pub links: HashMap<NodeId, Links>,
    /// The shadow root of each host, and the host of each root.
    pub roots: HashMap<NodeId, NodeId>,
    pub hosts: HashMap<NodeId, NodeId>,
    /// The slot of each node that is in one.
    pub slots: HashMap<NodeId, NodeId>,
    /// The shadow root each node is under, those in shadow trees only.
    pub within: HashMap<NodeId, NodeId>,
}

impl Flat {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.roots.is_empty()
    }
}

/// The elements of HTML that a shadow root can be hung on, besides custom ones.
const HOSTS: &[&str] = &[
    "article",
    "aside",
    "blockquote",
    "body",
    "div",
    "footer",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "main",
    "nav",
    "p",
    "section",
    "span",
];

/// A node and everything in it, in order, with the shadow tree of each host before the
/// host's own children.
pub struct WithShadows<'a> {
    arena: &'a Arena,
    stack: Vec<NodeId>,
    budget: usize,
}

impl Iterator for WithShadows<'_> {
    type Item = NodeId;

    fn next(&mut self) -> Option<NodeId> {
        self.budget = self.budget.checked_sub(1)?;
        let id = self.stack.pop()?;
        let at = self.stack.len();
        self.stack.extend(self.arena.child_ids(id));
        if let Some(new) = self.stack.get_mut(at..) {
            new.reverse();
        }
        self.stack.extend(self.arena.shadow_of(id).map(|s| s.root));
        Some(id)
    }
}

impl Arena {
    /// Whether a shadow root can be hung on an element.
    #[must_use]
    pub fn takes_shadow(&self, id: NodeId) -> bool {
        self.get(id).and_then(Node::element_name).is_some_and(|n| {
            n.ns == html5ever::ns!(html) && (HOSTS.contains(&&*n.local) || n.local.contains('-'))
        })
    }

    /// Hang a new shadow root on an element, which has none. `shadow.root` is not looked at.
    pub fn attach_shadow(&mut self, host: NodeId, shadow: Shadow) -> Result<NodeId, TreeError> {
        if !self.contains(host) {
            return Err(TreeError::NoSuchNode);
        }
        if self.shadow_of(host).is_some() {
            return Err(TreeError::CannotHaveChildren);
        }
        let root = self.create(NodeData::Fragment)?;
        self.shadows.by_host.insert(host, Shadow { root, ..shadow });
        self.shadows.hosts.insert(root, host);
        Ok(root)
    }

    /// Script has asked for a shadow root that came with the markup.
    pub fn claim_shadow(&mut self, host: NodeId) {
        if let Some(s) = self.shadows.by_host.get_mut(&host) {
            s.declared = false;
        }
    }

    #[must_use]
    pub fn shadow_of(&self, host: NodeId) -> Option<Shadow> {
        self.shadows.by_host.get(&host).copied()
    }

    /// The element a shadow root hangs on.
    #[must_use]
    pub fn host_of(&self, root: NodeId) -> Option<NodeId> {
        self.shadows.hosts.get(&root).copied()
    }

    /// Whether there is any shadow root at all.
    #[must_use]
    pub fn has_shadows(&self) -> bool {
        !self.shadows.by_host.is_empty()
    }

    /// The topmost node of the tree a node is in.
    #[must_use]
    pub fn root_of(&self, id: NodeId) -> NodeId {
        self.ancestors(id).last().unwrap_or(id)
    }

    /// The shadow root a node is under or is, if it is in a shadow tree.
    #[must_use]
    pub fn shadow_around(&self, id: NodeId) -> Option<NodeId> {
        if !self.has_shadows() {
            return None;
        }
        Some(self.root_of(id)).filter(|r| self.host_of(*r).is_some())
    }

    /// The topmost node, going on from each shadow root at its host.
    #[must_use]
    pub fn outermost_of(&self, id: NodeId) -> NodeId {
        let mut at = self.root_of(id);
        for _ in 0..self.shadows.hosts.len() {
            match self.host_of(at) {
                Some(host) => at = self.root_of(host),
                None => break,
            }
        }
        at
    }

    /// Whether a node is in the document, or in a shadow tree of something that is.
    #[must_use]
    pub fn is_in_page(&self, id: NodeId) -> bool {
        self.outermost_of(id) == self.document()
    }

    /// Whether `inner` is `outer`, or in it or in a shadow tree of something in it.
    #[must_use]
    pub fn holds(&self, outer: NodeId, inner: NodeId) -> bool {
        let mut at = inner;
        for _ in 0..=self.shadows.hosts.len() {
            if at == outer || self.ancestors(at).any(|a| a == outer) {
                return true;
            }
            match self.host_of(self.root_of(at)) {
                Some(host) => at = host,
                None => return false,
            }
        }
        false
    }

    /// This node and everything in it, shadow trees and what is in them included.
    #[must_use]
    pub fn with_shadows(&self, id: NodeId) -> WithShadows<'_> {
        WithShadows {
            arena: self,
            stack: Vec::from_iter(self.contains(id).then_some(id)),
            budget: self.slot_count(),
        }
    }

    /// Whether it is a `<slot>` in a shadow tree: elsewhere it is an element like others.
    fn is_slot(&self, id: NodeId) -> bool {
        self.get(id).is_some_and(|n| n.is_html("slot"))
    }

    fn name_in(&self, id: NodeId, attribute: &str) -> &str {
        self.attribute(id, attribute).unwrap_or_default()
    }

    /// The slot a child of a host is in.
    #[must_use]
    pub fn slot_of(&self, id: NodeId) -> Option<NodeId> {
        let host = self.get(id)?.parent()?;
        let shadow = self.shadow_of(host)?;
        let node = self.get(id)?;
        if !node.is_element() && node.text().is_none() {
            return None;
        }
        let name = self.name_in(id, "slot");
        let mut all = self.descendants(shadow.root);
        all.find(|s| self.is_slot(*s) && self.name_in(*s, "name") == name)
    }

    /// What is in a slot: children of the host, in their order.
    #[must_use]
    pub fn assigned_to(&self, slot: NodeId) -> Vec<NodeId> {
        let host = self.is_slot(slot).then(|| self.host_of(self.root_of(slot)));
        let Some(host) = host.flatten() else {
            return Vec::new();
        };
        let all = self.child_ids(host);
        all.filter(|c| self.slot_of(*c) == Some(slot)).collect()
    }

    /// Every slot in the shadow tree of a host, with what is in it.
    #[must_use]
    pub fn assignments(&self, host: NodeId) -> Vec<(NodeId, Vec<NodeId>)> {
        let mut out: Vec<(NodeId, Vec<NodeId>)> = Vec::new();
        let Some(shadow) = self.shadow_of(host) else {
            return out;
        };
        let mut by_name: HashMap<&str, usize> = HashMap::new();
        for id in self.descendants(shadow.root).filter(|id| self.is_slot(*id)) {
            // The first of a name has it.
            by_name.entry(self.name_in(id, "name")).or_insert(out.len());
            out.push((id, Vec::new()));
        }
        for c in self.child_ids(host) {
            let Some(node) = self.get(c) else { continue };
            if !node.is_element() && node.text().is_none() {
                continue;
            }
            let slot = by_name.get(self.name_in(c, "slot"));
            if let Some((_, all)) = slot.and_then(|at| out.get_mut(*at)) {
                all.push(c);
            }
        }
        out
    }

    /// Where an event goes on from a node: to the slot it is in, its parent, or the host of
    /// the shadow root it is.
    #[must_use]
    pub fn parent_on_the_way(&self, id: NodeId) -> Option<NodeId> {
        let parent = self.get(id)?.parent();
        if !self.has_shadows() {
            return parent;
        }
        self.slot_of(id).or(parent).or_else(|| self.host_of(id))
    }

    /// All of those, nearest first.
    pub fn on_the_way(&self, id: NodeId) -> impl Iterator<Item = NodeId> {
        let up = |id: &NodeId| self.parent_on_the_way(*id);
        std::iter::successors(up(&id), up).take(self.slot_count())
    }

    /// Turn the document into its flat tree.
    pub fn flatten(&mut self) -> Flat {
        let mut out = Flat::default();
        if !self.has_shadows() {
            return out;
        }
        let hosts: Vec<(NodeId, NodeId)> = self
            .with_shadows(self.document())
            .filter_map(|id| Some((id, self.shadow_of(id)?.root)))
            .collect();
        // Each slot with what goes into it, all found before anything is moved.
        let mut filled: Vec<(NodeId, Vec<NodeId>)> = Vec::new();
        for (host, root) in &hosts {
            out.roots.insert(*host, *root);
            out.hosts.insert(*root, *host);
            self.remember(&mut out, *host);
            self.remember(&mut out, *root);
            let inside = self.descendants(*root).skip(1);
            out.within.extend(inside.map(|id| (id, *root)));
            for (slot, all) in self.assignments(*host) {
                out.slots.extend(all.iter().map(|c| (*c, slot)));
                filled.push((slot, all));
            }
        }
        filled.retain(|f| !f.1.is_empty());
        for (slot, _) in &filled {
            self.remember(&mut out, *slot);
        }
        for (host, root) in hosts {
            let light: Vec<NodeId> = self.child_ids(host).collect();
            let shadow: Vec<NodeId> = self.child_ids(root).collect();
            for c in light {
                let _ = self.detach(c);
            }
            for c in shadow {
                let _ = self.detach(c);
                let _ = self.append_child(host, c);
            }
        }
        for (slot, all) in filled {
            let own: Vec<NodeId> = self.child_ids(slot).collect();
            for c in own {
                let _ = self.detach(c);
            }
            // One that would be too deep is left out, as when the page is read.
            for c in all {
                let _ = self.append_child(slot, c);
            }
        }
        out
    }

    /// Write down how a node and its children are linked.
    fn remember(&self, out: &mut Flat, id: NodeId) {
        for id in std::iter::once(id).chain(self.child_ids(id)) {
            if let Some(n) = self.get(id) {
                out.links.entry(id).or_insert_with(|| Links::of(n));
            }
        }
    }
}
