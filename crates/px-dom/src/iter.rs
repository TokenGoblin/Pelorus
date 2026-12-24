//! Traversal.
//!
//! Every walk here is iterative. None of them recurses over tree depth, which is the
//! structural half of the Phase 4 gate: a hundred thousand levels of nesting overflows the
//! stack of any recursive tree walk, and a DOM has walks everywhere.
//!
//! # Mutation safety
//!
//! These iterators borrow the arena, so the compiler already refuses to let a
//! caller mutate the tree mid-walk. That is most of the problem, but not the
//! interesting part of it — the interesting part is a caller who *collects*
//! handles from a walk, mutates, and then uses what it collected.
//!
//! That case is safe here for a reason that has nothing to do with borrowing:
//! a collected handle whose node was removed stops resolving, so the second
//! loop gets `None` rather than whatever now occupies the slot. Mutation
//! safety in this DOM is the generation check, and iteration merely does not
//! undermine it.

use crate::arena::Arena;
use crate::handle::NodeId;

/// A node's children, in order.
pub struct Children<'a> {
    arena: &'a Arena,
    next: Option<NodeId>,
    /// Bounds the walk at the number of slots that exist. A sibling ring
    /// cannot be built through the public API; this is what makes that a
    /// checked fact rather than an assumption held by the code that would
    /// hang if it were wrong.
    budget: usize,
}

impl<'a> Children<'a> {
    pub(crate) fn new(arena: &'a Arena, parent: NodeId) -> Self {
        let next = arena.get(parent).and_then(|node| node.first_child());
        Self {
            arena,
            next,
            budget: arena.slot_count(),
        }
    }
}

impl Iterator for Children<'_> {
    type Item = NodeId;

    fn next(&mut self) -> Option<NodeId> {
        if self.budget == 0 {
            return None;
        }
        self.budget -= 1;
        let current = self.next?;
        self.next = self.arena.get(current).and_then(|node| node.next_sibling());
        Some(current)
    }
}

/// A subtree in document order: a node, then its descendants, depth first.
///
/// Document order is what ranges, selection, and `compareDocumentPosition` are
/// defined against, so it is the one traversal the rest of the engine will
/// keep asking for.
///
/// It goes by the links between the nodes and holds nothing but where it is. The way back up
/// from the last child is walked once for each parent, so all of it is as long as the tree
/// is large.
pub struct Descendants<'a> {
    arena: &'a Arena,
    root: NodeId,
    next: Option<NodeId>,
    budget: usize,
}

impl<'a> Descendants<'a> {
    pub(crate) fn new(arena: &'a Arena, root: NodeId) -> Self {
        Self {
            arena,
            root,
            next: arena.contains(root).then_some(root),
            budget: arena.slot_count(),
        }
    }

    /// The node after `current` and all that is in it.
    fn after(&self, current: NodeId) -> Option<NodeId> {
        let mut at = current;
        // No longer than the tree is deep.
        for _ in 0..=crate::arena::MAX_DEPTH {
            if at == self.root {
                return None;
            }
            let node = self.arena.get(at)?;
            if let Some(next) = node.next_sibling() {
                return Some(next);
            }
            at = node.parent()?;
        }
        None
    }
}

impl Iterator for Descendants<'_> {
    type Item = NodeId;

    fn next(&mut self) -> Option<NodeId> {
        self.budget = self.budget.checked_sub(1)?;
        let current = self.next?;
        let node = self.arena.get(current)?;
        self.next = node.first_child().or_else(|| self.after(current));
        Some(current)
    }
}

/// A node's ancestors, nearest first.
pub struct Ancestors<'a> {
    arena: &'a Arena,
    next: Option<NodeId>,
    budget: usize,
}

impl<'a> Ancestors<'a> {
    pub(crate) fn new(arena: &'a Arena, id: NodeId) -> Self {
        let next = arena.get(id).and_then(|node| node.parent());
        Self {
            arena,
            next,
            // One more than the depth limit: a walk that would exceed it is
            // truncated rather than run, and the caller sees a short ancestor
            // chain rather than a hang.
            budget: crate::arena::MAX_DEPTH + 1,
        }
    }
}

impl Iterator for Ancestors<'_> {
    type Item = NodeId;

    fn next(&mut self) -> Option<NodeId> {
        if self.budget == 0 {
            return None;
        }
        self.budget -= 1;
        let current = self.next?;
        self.next = self.arena.get(current).and_then(|node| node.parent());
        Some(current)
    }
}
