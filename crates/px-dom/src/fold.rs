//! Sections a reader can fold: `<details>` and the `<summary>` that opens and closes it.
//!
//! [`Folds`] is what the reader has done with them, read from the document once and kept
//! beside its controls (it is part of [`crate::form::Forms`]). [`Folds::apply`] writes it
//! into a freshly parsed document before that is styled: the `open` attribute says what
//! is open, for the page's own selectors too, and what a closed one holds is taken out
//! of the tree, so that it makes no boxes whatever `display` the page gives it. HTML does
//! the same with a shadow tree this engine does not have yet.
//!
//! The summary comes before the rest wherever it is written, and a `<details>` that has
//! none gets one ([`arrange`]): without it nothing could open it.

use std::collections::{BTreeMap, BTreeSet};

use html5ever::QualName;

use crate::{Arena, Node, NodeData, NodeId};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Fold {
    open: bool,
    /// Those with the same name are one group: opening one closes the others.
    name: Option<String>,
    /// The `<details>` around it.
    outer: Option<NodeId>,
}

/// See the module documentation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Folds {
    /// By their `<details>`.
    folds: BTreeMap<NodeId, Fold>,
    /// The `<details>` each summary opens.
    summaries: BTreeMap<NodeId, NodeId>,
    /// The summary each node is in, for a click on it.
    touch: BTreeMap<NodeId, NodeId>,
    /// The nearest `<details>` that hides an element when it is closed, by the element's
    /// `id`, or by the name of an `<a>`.
    named: BTreeMap<String, NodeId>,
}

fn is(node: &Node, local: &str) -> bool {
    node.element_name()
        .is_some_and(|q| q.ns == html5ever::ns!(html) && &*q.local == local)
}

fn attr<'a>(node: &'a Node, local: &str) -> Option<&'a str> {
    node.attrs()?
        .iter()
        .find(|a| a.name.ns.is_empty() && &*a.name.local == local)
        .map(|a| &*a.value)
}

/// The first `<summary>` child of a `<details>`: the only one that opens it.
fn summary_of(arena: &Arena, details: NodeId) -> Option<NodeId> {
    arena
        .child_ids(details)
        .find(|c| arena.get(*c).is_some_and(|n| is(n, "summary")))
}

/// Put the summary of every `<details>` before the rest of it, and give one that says
/// `words` to those that have none.
pub fn arrange(arena: &mut Arena, words: &str) {
    let all: Vec<NodeId> = arena
        .descendants(arena.document())
        .filter(|id| arena.get(*id).is_some_and(|n| is(n, "details")))
        .collect();
    for details in all {
        let first = arena.child_ids(details).next();
        if let Some(summary) = summary_of(arena, details) {
            if let Some(f) = first.filter(|f| *f != summary) {
                // It has a parent and so has `f`: there is nothing to refuse.
                let _ = arena.detach(summary);
                let _ = arena.insert_before(f, summary);
            }
            continue;
        }
        let Ok(summary) = arena.create(NodeData::Element {
            name: QualName::new(
                None,
                html5ever::ns!(html),
                html5ever::local_name!("summary"),
            ),
            attrs: Vec::new(),
            template_contents: None,
            script_already_started: false,
        }) else {
            return;
        };
        let Ok(text) = arena.create(NodeData::Text {
            contents: words.into(),
        }) else {
            return;
        };
        // Neither can fail for nodes just made, short of a tree too deep to add to.
        let placed = arena.append_child(summary, text).is_ok()
            && match first {
                Some(f) => arena.insert_before(f, summary),
                None => arena.append_child(details, summary),
            }
            .is_ok();
        if !placed {
            return;
        }
    }
}

impl Folds {
    /// As the markup of `arena` leaves them.
    #[must_use]
    pub fn read(arena: &Arena) -> Folds {
        let mut out = Folds::default();
        // What is around each element: the `<details>`, and the summary.
        let mut above: BTreeMap<NodeId, (Option<NodeId>, Option<NodeId>)> = BTreeMap::new();
        let mut has_summary: BTreeSet<NodeId> = BTreeSet::new();
        let mut open_names: BTreeSet<String> = BTreeSet::new();
        for id in arena.descendants(arena.document()) {
            let Some(node) = arena.get(id) else { continue };
            let parent = node.parent();
            let (mut inside, mut summary) = parent
                .and_then(|p| above.get(&p).copied())
                .unwrap_or_default();
            if is(node, "summary")
                && let Some(details) = parent.filter(|p| out.folds.contains_key(p))
                && has_summary.insert(details)
            {
                out.summaries.insert(id, details);
                // What it says shows when the rest does not.
                inside = out.folds.get(&details).and_then(|f| f.outer);
                summary = Some(id);
            }
            if let Some(s) = summary {
                out.touch.insert(id, s);
            }
            if let Some(d) = inside {
                let own = attr(node, "id").or_else(|| attr(node, "name").filter(|_| is(node, "a")));
                if let Some(n) = own.filter(|n| !n.is_empty()) {
                    out.named.entry(n.to_string()).or_insert(d);
                }
            }
            if is(node, "details") {
                let name = attr(node, "name").filter(|n| !n.is_empty());
                // Of a group, only the first can start open.
                let open = attr(node, "open").is_some()
                    && name.is_none_or(|n| open_names.insert(n.to_string()));
                out.folds.insert(
                    id,
                    Fold {
                        open,
                        name: name.map(str::to_string),
                        outer: inside,
                    },
                );
                inside = Some(id);
            }
            if node.element_name().is_some() && (inside, summary) != (None, None) {
                above.insert(id, (inside, summary));
            }
        }
        out
    }

    /// The summary a click on `node` is for.
    #[must_use]
    pub fn summary_at(&self, node: NodeId) -> Option<NodeId> {
        self.touch.get(&node).copied()
    }

    /// Whether `node` is a summary that opens something.
    #[must_use]
    pub fn is_summary(&self, node: NodeId) -> bool {
        self.summaries.contains_key(&node)
    }

    /// Whether what `summary` is over is open.
    #[must_use]
    pub fn is_open(&self, summary: NodeId) -> bool {
        self.summaries
            .get(&summary)
            .and_then(|d| self.folds.get(d))
            .is_some_and(|f| f.open)
    }

    /// Open what `summary` is over, or close it. Whether there was anything to.
    pub fn toggle(&mut self, summary: NodeId) -> bool {
        let Some(details) = self.summaries.get(&summary).copied() else {
            return false;
        };
        let open = self.folds.get(&details).is_some_and(|f| f.open);
        self.set(details, !open)
    }

    fn set(&mut self, details: NodeId, open: bool) -> bool {
        let Some(f) = self.folds.get_mut(&details).filter(|f| f.open != open) else {
            return false;
        };
        f.open = open;
        if let Some(name) = f.name.clone().filter(|_| open) {
            for (id, f) in &mut self.folds {
                if *id != details && f.name.as_deref() == Some(&*name) {
                    f.open = false;
                }
            }
        }
        true
    }

    /// Open everything that hides the element with this `id`, or the `<a>` with this
    /// name. Whether anything was closed.
    pub fn reveal(&mut self, name: &str) -> bool {
        let mut at = self.named.get(name).copied();
        let mut any = false;
        while let Some(details) = at {
            any |= self.set(details, true);
            at = self.folds.get(&details).and_then(|f| f.outer);
        }
        any
    }

    /// Have the `open` attributes of `arena` say this. Returns those of them that said
    /// otherwise.
    pub fn mark(&self, arena: &mut Arena) -> Vec<NodeId> {
        let open = QualName::new(None, html5ever::ns!(), html5ever::local_name!("open"));
        let mut changed = Vec::new();
        for (details, fold) in &self.folds {
            let Some(node) = arena.get(*details) else {
                continue;
            };
            if attr(node, "open").is_some() == fold.open {
                continue;
            }
            let done = if fold.open {
                arena.set_attribute(*details, open.clone(), "".into())
            } else {
                arena.remove_attribute(*details, &open).map(|_| ())
            };
            if done.is_ok() {
                changed.push(*details);
            }
        }
        changed
    }

    /// Make a copy of the document show this.
    pub fn apply(&self, arena: &mut Arena) {
        self.mark(arena);
        for (details, fold) in &self.folds {
            if fold.open {
                continue;
            }
            let summary = summary_of(arena, *details);
            let hidden: Vec<NodeId> = arena
                .child_ids(*details)
                .filter(|c| Some(*c) != summary)
                .collect();
            for c in hidden {
                let _ = arena.detach(c);
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn arena(html: &str) -> Arena {
        crate::parse(html).arena
    }

    fn find(arena: &Arena, name: &str) -> NodeId {
        arena
            .descendants(arena.document())
            .find(|n| arena.get(*n).is_some_and(|n| attr(n, "id") == Some(name)))
            .unwrap()
    }

    fn text(html: &str, folds: &Folds) -> String {
        let mut a = arena(html);
        folds.apply(&mut a);
        a.descendants(a.document())
            .filter_map(|n| a.get(n)?.text().map(ToString::to_string))
            .collect()
    }

    const TWO: &str = "<details id=d><summary id=s>More <b id=b>now</b></summary>one\
        <details id=e name=g open><summary id=t>In</summary><p id=p>two</details></details>\
        <details name=g><summary id=u>Other</summary>three</details>";

    #[test]
    fn a_closed_one_shows_its_summary_and_nothing_else() {
        let a = arena(TWO);
        let mut f = Folds::read(&a);
        let (s, t, u) = (find(&a, "s"), find(&a, "t"), find(&a, "u"));
        assert_eq!(f.summary_at(find(&a, "b")), Some(s));
        assert_eq!(f.summary_at(find(&a, "p")), None);
        assert_eq!(text(TWO, &f), "More nowOther");
        assert!(f.toggle(s));
        assert!(f.is_open(s) && f.is_open(t) && !f.is_open(u));
        assert_eq!(text(TWO, &f), "More nowoneIntwoOther");
        // The same name: one open at a time.
        assert!(f.toggle(u));
        assert!(!f.is_open(t));
        assert_eq!(text(TWO, &f), "More nowoneInOtherthree");
    }

    #[test]
    fn what_an_address_names_inside_is_opened_all_the_way_up() {
        let a = arena(TWO);
        let mut f = Folds::read(&a);
        assert!(!f.reveal("s"), "a summary shows already");
        assert!(!f.reveal("nothing"));
        assert!(f.reveal("p"));
        assert!(f.is_open(find(&a, "s")));
        assert!(!f.reveal("p"), "open now");
    }

    #[test]
    fn one_with_no_summary_gets_one_and_it_comes_first() {
        let mut a = arena(
            "<details>text</details><details>y<summary>x</summary><summary>z</summary></details>",
        );
        arrange(&mut a, "Details");
        let f = Folds::read(&a);
        f.apply(&mut a);
        let said: String = a
            .descendants(a.document())
            .filter_map(|n| a.get(n)?.text().map(ToString::to_string))
            .collect();
        assert_eq!(said, "Detailsx");
    }
}
