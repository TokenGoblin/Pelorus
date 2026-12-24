//! What is in no tree that anybody sees: elements that a script made and put nowhere, or took
//! out. The arena keeps them, since a script may still have them. Whether one has is not for
//! this crate to say; here is only which there are, and what goes together.

use std::collections::HashMap;

use crate::{Arena, NodeId};

impl Arena {
    /// All that there are, in whatever tree.
    pub fn all(&self) -> impl Iterator<Item = NodeId> {
        self.nodes().map(|(id, _)| id)
    }

    /// Every tree that is not the document's, with all that hangs on it: its shadow trees and
    /// what is in its templates. The first of each is its root.
    #[must_use]
    pub fn adrift(&self) -> Vec<Vec<NodeId>> {
        let mut around: HashMap<NodeId, NodeId> = self
            .nodes()
            .filter_map(|(id, _)| Some((self.template_contents(id)?, id)))
            .collect();
        around.extend(self.shadow_roots());
        // The root of each, found once.
        let mut roots: HashMap<NodeId, NodeId> = HashMap::new();
        let mut out: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
        let mut way = Vec::new();
        for (id, _) in self.nodes() {
            let mut at = id;
            // No way up is longer than there are nodes.
            let root = loop {
                if let Some(root) = roots.get(&at) {
                    break *root;
                }
                way.push(at);
                let up = self.get(at).and_then(|n| n.parent());
                match up.or_else(|| around.get(&at).copied()) {
                    Some(up) if way.len() <= self.slot_count() => at = up,
                    _ => break at,
                }
            };
            roots.extend(way.drain(..).map(|n| (n, root)));
            if root != self.document() {
                out.entry(root).or_default().push(id);
            }
        }
        out.into_iter()
            .map(|(root, mut all)| {
                all.retain(|n| *n != root);
                all.insert(0, root);
                all
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree_adrift_has_all_that_hangs_on_it() {
        let mut a =
            crate::parse("<p id=p>one<template><b>two</b></template></p><i>three</i>").arena;
        // The reader of the markup leaves one behind that it needed itself.
        for all in a.adrift() {
            assert_eq!(all.len(), 1);
            a.remove_subtree(all[0]).unwrap();
        }
        assert!(a.adrift().is_empty());
        let find = |a: &Arena, name: &str| {
            let all: Vec<NodeId> = a.descendants(a.document()).collect();
            all.into_iter()
                .find(|n| a.get(*n).is_some_and(|n| n.is_html(name)))
                .unwrap()
        };
        let (p, i) = (find(&a, "p"), find(&a, "i"));
        a.detach(p).unwrap();
        a.detach(i).unwrap();
        let mut all = a.adrift();
        all.sort_by_key(Vec::len);
        let [small, large] = &all[..] else {
            panic!("{}", all.len())
        };
        assert_eq!((small.len(), small[0]), (2, i));
        // The paragraph, its text, the template, what is in it, and that one's text.
        assert_eq!((large.len(), large[0]), (6, p));
        let before = a.len();
        assert_eq!(a.remove_subtree(p), Ok(6));
        assert_eq!(a.len(), before - 6);
        assert_eq!(a.adrift().len(), 1);
        assert_eq!(a.validate(), Ok(()));
    }
}
