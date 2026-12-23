//! Changing text, and what that does to the ranges in it (DOM, "replace data", "split a
//! `Text` node" and `normalize()`).
//!
//! Offsets are in bytes, as everywhere in this crate, and one that is not between two
//! characters is refused.

use html5ever::tendril::StrTendril;

use crate::arena::{Arena, TreeError};
use crate::handle::NodeId;
use crate::node::{Node, NodeData};
use crate::range::{BoundaryPoint, Range, RangeId, index_of, node_length};

impl Node {
    /// The text of a text, a comment or a processing instruction.
    pub fn characters(&self) -> Option<&str> {
        match self.data() {
            NodeData::Text { contents }
            | NodeData::Comment { contents }
            | NodeData::ProcessingInstruction { contents, .. } => Some(contents),
            _ => None,
        }
    }
}

impl Arena {
    /// Put a range elsewhere. Returns whether it could be: the points have to be there,
    /// and in order.
    pub fn set_range(&mut self, id: RangeId, start: BoundaryPoint, end: BoundaryPoint) -> bool {
        let Ok(tried) = self.new_range(start, end) else {
            return false;
        };
        self.drop_range(tried);
        self.replace_range(id, Range { start, end })
    }

    /// Put other text in the place of `count` bytes from `at` on.
    pub fn replace_text(
        &mut self,
        id: NodeId,
        at: usize,
        count: usize,
        with: &str,
    ) -> Result<(), TreeError> {
        let node = self.get_mut(id).ok_or(TreeError::NoSuchNode)?;
        let old = node.characters().ok_or(TreeError::CannotHaveChildren)?;
        let end = at.saturating_add(count).min(old.len());
        let (Some(before), Some(after)) = (old.get(..at), old.get(end..)) else {
            return Err(TreeError::NoSuchNode);
        };
        let mut new = StrTendril::from(before);
        new.push_slice(with);
        new.push_slice(after);
        match node.data_mut() {
            NodeData::Text { contents }
            | NodeData::Comment { contents }
            | NodeData::ProcessingInstruction { contents, .. } => *contents = new,
            _ => return Err(TreeError::CannotHaveChildren),
        }
        let moved = |p: &mut BoundaryPoint| {
            if p.node() != id || p.offset() <= at {
                return;
            }
            let to = if p.offset() <= end {
                at
            } else {
                p.offset() - (end - at) + with.len()
            };
            *p = BoundaryPoint::new(id, to);
        };
        self.each_range(|r| {
            moved(&mut r.start);
            moved(&mut r.end);
        });
        Ok(())
    }

    /// Give a text, a comment or a processing instruction other text.
    pub fn set_text(&mut self, id: NodeId, text: &str) -> Result<(), TreeError> {
        self.replace_text(id, 0, usize::MAX, text)
    }

    /// Make two texts of one. Returns the second, which comes after it.
    pub fn split_text(&mut self, id: NodeId, at: usize) -> Result<NodeId, TreeError> {
        let node = self.get(id).ok_or(TreeError::NoSuchNode)?;
        let rest = node.text().ok_or(TreeError::CannotHaveChildren)?;
        let rest = rest.get(at..).ok_or(TreeError::NoSuchNode)?.to_owned();
        let (parent, next) = (node.parent(), node.next_sibling());
        let new = self.new_text(&rest)?;
        if let Some(parent) = parent {
            let index = index_of(self, id).ok_or(TreeError::NoSuchNode)?;
            match next {
                Some(next) => self.insert_before(next, new)?,
                None => self.append_child(parent, new)?,
            }
            let moved = |p: &mut BoundaryPoint| {
                if p.node() == id && p.offset() > at {
                    *p = BoundaryPoint::new(new, p.offset() - at);
                } else if p.node() == parent && p.offset() == index + 1 {
                    *p = BoundaryPoint::new(parent, index + 2);
                }
            };
            self.each_range(|r| {
                moved(&mut r.start);
                moved(&mut r.end);
            });
        }
        self.replace_text(id, at, usize::MAX, "")?;
        Ok(new)
    }

    /// Put the text of the next text at the end of this one, with the ranges that are in
    /// it. It is still there afterwards, for the caller to take away.
    pub fn join_text(&mut self, id: NodeId, next: NodeId) -> Result<(), TreeError> {
        let had = node_length(self, id).ok_or(TreeError::NoSuchNode)?;
        let more = self.get(next).and_then(Node::text);
        let more = more.ok_or(TreeError::CannotHaveChildren)?.to_string();
        let (parent, index) = (
            self.get(next).and_then(Node::parent),
            index_of(self, next).unwrap_or(usize::MAX),
        );
        self.replace_text(id, had, 0, &more)?;
        let moved = |p: &mut BoundaryPoint| {
            if p.node() == next {
                *p = BoundaryPoint::new(id, had + p.offset());
            } else if Some(p.node()) == parent && p.offset() == index {
                *p = BoundaryPoint::new(id, had);
            }
        };
        self.each_range(|r| {
            moved(&mut r.start);
            moved(&mut r.end);
        });
        Ok(())
    }
}
