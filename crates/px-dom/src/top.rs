//! The top layer (CSS Positioned Layout 4, section 3): elements that are over all else in
//! the page, in the order in which they came there.

use crate::{Arena, NodeId};

/// Why an element is there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Top {
    /// A `<dialog>` that has to be answered before anything else in the page.
    Modal,
    Popover,
    /// It has all there is for the page (`requestFullscreen`).
    Whole,
}

impl Arena {
    /// Put an element over all else.
    pub fn raise(&mut self, id: NodeId, why: Top) {
        self.lower(id);
        self.top.push((id, why));
    }

    /// Take it away from there. Returns whether it was there.
    pub fn lower(&mut self, id: NodeId) -> bool {
        let had = self.top.len();
        self.top.retain(|t| t.0 != id);
        self.top.len() != had
    }

    /// Take what is in `id` away from there, and `id`: it leaves the page.
    pub(crate) fn lower_within(&mut self, id: NodeId) {
        let gone = |t: NodeId| t == id || self.on_the_way(t).any(|n| n == id);
        let gone: Vec<NodeId> = self.top.iter().map(|t| t.0).filter(|t| gone(*t)).collect();
        self.top.retain(|t| !gone.contains(&t.0));
    }

    /// Why an element is there, if it is.
    #[must_use]
    pub fn raised(&self, id: NodeId) -> Option<Top> {
        let mut all = self.top.iter().filter(|t| t.0 == id);
        all.next().map(|t| t.1)
    }

    /// The elements that are there and in the page, the lowest first.
    pub fn top_layer(&self) -> impl Iterator<Item = (NodeId, Top)> + '_ {
        let document = self.document();
        let here = move |id: NodeId| self.on_the_way(id).any(|n| n == document);
        // The page itself is under them, also when it asked for all there is.
        let is_root = move |id: NodeId| self.get(id).is_some_and(|n| n.parent() == Some(document));
        let all = self.top.iter().copied();
        all.filter(move |t| here(t.0) && !is_root(t.0))
    }

    /// The elements in the page that have all there is for it, the last being the one that
    /// is seen.
    pub fn wholes(&self) -> impl Iterator<Item = NodeId> + '_ {
        let document = self.document();
        let all = self.top.iter().filter(|t| t.1 == Top::Whole).map(|t| t.0);
        all.filter(move |id| self.on_the_way(*id).any(|n| n == document))
    }
}
