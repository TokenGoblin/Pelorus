//! The tree: what every node has, and the one way in which it changes (DOM, "mutation
//! algorithms").

use px_dom::{Arena, Node, NodeData, NodeId, QualName};

use super::host::{self, EventTarget, NodeOrDomString, rt};
use super::names;
use super::observe::Change;
use super::things::Thing;
use super::{Ask, Due, H, Held, Holds, Kind, Page, R, cast, dom, key, on, refused};

/// How many bytes the first `units` UTF-16 units of a text are. In the middle of a
/// character counts as after it.
pub(crate) fn bytes(text: &str, units: usize) -> usize {
    let mut left = units;
    for (at, c) in text.char_indices() {
        if left == 0 {
            return at;
        }
        left = left.saturating_sub(c.len_utf16());
    }
    text.len()
}

/// How many UTF-16 units the first `bytes` bytes of a text are.
pub(crate) fn units(text: &str, bytes: usize) -> usize {
    text.get(..bytes)
        .unwrap_or(text)
        .chars()
        .map(char::len_utf16)
        .sum()
}

pub(crate) fn length(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn hierarchy<T>(message: &str) -> R<T> {
    dom("HierarchyRequestError", message)
}

fn is_elem(n: &Node) -> bool {
    n.is_element()
}

impl Page {
    pub fn parent_of(&self, id: NodeId) -> Option<NodeId> {
        self.arena.borrow().get(id)?.parent()
    }

    pub fn children_of(&self, id: NodeId) -> Vec<NodeId> {
        self.arena.borrow().children(id).unwrap_or_default()
    }

    pub fn element_children(&self, id: NodeId) -> Vec<NodeId> {
        let arena = self.arena.borrow();
        arena
            .child_ids(id)
            .filter(|c| arena.get(*c).is_some_and(is_elem))
            .collect()
    }

    /// The next element from here on, `step` by step.
    pub fn element_from(
        &self,
        first: Option<NodeId>,
        step: impl Fn(&Node) -> Option<NodeId>,
    ) -> Option<NodeId> {
        let arena = self.arena.borrow();
        let mut at = first;
        while let Some(id) = at {
            let n = arena.get(id)?;
            if n.is_element() {
                return Some(id);
            }
            at = step(n);
        }
        None
    }

    pub fn first_element(&self, id: NodeId) -> Option<NodeId> {
        let first = self.arena.borrow().get(id)?.first_child();
        self.element_from(first, Node::next_sibling)
    }

    pub fn last_element(&self, id: NodeId) -> Option<NodeId> {
        let last = self.arena.borrow().get(id)?.last_child();
        self.element_from(last, Node::prev_sibling)
    }

    /// Whether it is a document. The page's own is the arena's; the arena has only the
    /// one, and what script makes besides it are fragments that this knows of.
    pub fn is_document(&self, id: NodeId) -> bool {
        id == self.arena.borrow().document() || self.others.contains_key(&id)
    }

    pub fn is_fragment(&self, id: NodeId) -> bool {
        let arena = self.arena.borrow();
        matches!(arena.get(id).map(Node::data), Some(NodeData::Fragment))
            && !self.others.contains_key(&id)
    }

    /// Whether `inner` is `outer` or in it.
    pub fn is_in(&self, inner: NodeId, outer: NodeId) -> bool {
        inner == outer || self.arena.borrow().ancestors(inner).any(|a| a == outer)
    }

    pub fn new_fragment(&mut self) -> R<NodeId> {
        self.arena
            .borrow_mut()
            .create(NodeData::Fragment)
            .map_err(refused)
    }

    pub fn new_text(&mut self, text: &str) -> R<NodeId> {
        self.arena.borrow_mut().new_text(text).map_err(refused)
    }

    pub fn new_element(&mut self, name: QualName) -> R<NodeId> {
        let script = &*name.local == "script";
        let id = self.arena.borrow_mut().new_element(name).map_err(refused)?;
        if script {
            self.eager.insert(id);
        }
        self.may_upgrade(id);
        Ok(id)
    }

    /// A new HTML element.
    pub fn new_html(&mut self, local: &str) -> R<NodeId> {
        self.new_element(px_dom::name_of(px_dom::HTML, None, local))
    }

    /// DOM, "ensure pre-insertion validity", or that of a replacement of `replacing`.
    fn check_insert(
        &self,
        parent: NodeId,
        node: NodeId,
        before: Option<NodeId>,
        replacing: Option<NodeId>,
    ) -> R<()> {
        let arena = self.arena.borrow();
        let kind = |id: NodeId| arena.get(id).map(Node::data);
        let into_document = self.is_document(parent);
        match kind(parent) {
            Some(NodeData::Document | NodeData::Fragment | NodeData::Element { .. }) => {}
            _ => return hierarchy("the node cannot have children"),
        }
        if arena.holds(node, parent) {
            return hierarchy("a node cannot be in itself");
        }
        let at = replacing.or(before);
        if let Some(at) = at
            && arena.get(at).and_then(Node::parent) != Some(parent)
        {
            return dom("NotFoundError", "the node is not a child of this one");
        }
        if self.is_document(node) {
            return hierarchy("a document cannot be put in a node");
        }
        match kind(node) {
            None => return Err(rt::HostError::Stale),
            Some(NodeData::Doctype { .. }) if !into_document => {
                return hierarchy("a doctype can only be in a document");
            }
            Some(NodeData::Text { .. }) if into_document => {
                return hierarchy("text cannot be put directly in a document");
            }
            _ => {}
        }
        if !into_document {
            return Ok(());
        }
        // A document has one element at most, and its doctype before that.
        let is_doctype = |id: NodeId| matches!(kind(id), Some(NodeData::Doctype { .. }));
        let is_element = |id: NodeId| arena.get(id).is_some_and(is_elem);
        let (elements, texts) = if self.is_fragment(node) {
            let inside: Vec<NodeId> = arena.child_ids(node).collect();
            (
                inside.iter().filter(|c| is_element(**c)).count(),
                inside
                    .iter()
                    .any(|c| matches!(kind(*c), Some(NodeData::Text { .. }))),
            )
        } else {
            (usize::from(is_element(node)), false)
        };
        let others: Vec<NodeId> = arena
            .child_ids(parent)
            .filter(|c| Some(*c) != replacing)
            .collect();
        let all: Vec<NodeId> = arena.child_ids(parent).collect();
        let place = at.and_then(|a| all.iter().position(|c| *c == a));
        let from = |at: usize| all.get(at..).unwrap_or_default().iter();
        let doctype_after = place.is_some_and(|p| {
            from(p)
                .filter(|c| Some(**c) != replacing)
                .any(|c| is_doctype(*c))
        });
        if texts
            || elements > 1
            || (elements == 1 && (others.iter().any(|c| is_element(*c)) || doctype_after))
        {
            return hierarchy("a document can have only one element");
        }
        if is_doctype(node) {
            let end = place.unwrap_or(all.len());
            let element_before = all.iter().take(end).any(|c| is_element(*c));
            if others.iter().any(|c| is_doctype(*c)) || element_before {
                return hierarchy("a document can have only one doctype, before its element");
            }
        }
        Ok(())
    }

    /// Put a node, or what is in a fragment, into a node before one of its children or at
    /// its end.
    pub fn insert(&mut self, parent: NodeId, node: NodeId, before: Option<NodeId>) -> R<()> {
        self.check_insert(parent, node, before, None)?;
        let before = if before == Some(node) {
            self.look(node, Node::next_sibling)?
        } else {
            before
        };
        self.put(parent, node, before, true)?;
        Ok(())
    }

    /// Put it there without asking whether it may be. Returns what was put.
    fn put(
        &mut self,
        parent: NodeId,
        node: NodeId,
        before: Option<NodeId>,
        tell: bool,
    ) -> R<Vec<NodeId>> {
        let nodes = if self.is_fragment(node) {
            let nodes = self.children_of(node);
            if nodes.is_empty() {
                return Ok(nodes);
            }
            for n in &nodes {
                self.leaving(*n);
                self.arena.borrow_mut().detach(*n).map_err(refused)?;
            }
            self.record(
                node,
                Change::Children {
                    added: Vec::new(),
                    removed: nodes.clone(),
                    previous: None,
                    next: None,
                },
            );
            nodes
        } else {
            if self.parent_of(node).is_some() {
                self.take_out(node, true)?;
            }
            vec![node]
        };
        let previous = match before {
            Some(b) => self.look(b, Node::prev_sibling)?,
            None => self.look(parent, Node::last_child)?,
        };
        for n in &nodes {
            let mut arena = self.arena.borrow_mut();
            match before {
                Some(b) => arena.insert_before(b, *n),
                None => arena.append_child(parent, *n),
            }
            .map_err(refused)?;
        }
        self.changed();
        if tell {
            self.record(
                parent,
                Change::Children {
                    added: nodes.clone(),
                    removed: Vec::new(),
                    previous,
                    next: before,
                },
            );
        }
        self.slots_may_change(parent, &nodes);
        if self.is_shown(parent) {
            for n in &nodes {
                self.shown(*n);
                self.tell_of_coming(*n);
            }
            if !self.loose.is_empty() {
                self.hand_over();
            }
        }
        self.child_text_changed(parent);
        Ok(nodes)
    }

    /// The controls of a copy hold what the others do: what was written or ticked, and not
    /// only what their attributes say (HTML section 4.10.5, the cloning steps).
    fn copy_what_is_held(&mut self, from: NodeId, to: NodeId, subtree: bool) {
        let controls = |arena: &Arena, top: NodeId| -> Vec<NodeId> {
            let is = |n: &NodeId| {
                let node = arena.get(*n);
                node.is_some_and(|n| n.is_html("input") || n.is_html("textarea"))
            };
            let all = std::iter::once(top).chain(
                subtree
                    .then(|| arena.descendants(top))
                    .into_iter()
                    .flatten(),
            );
            all.filter(is).collect()
        };
        let pairs: Vec<(NodeId, NodeId)> = {
            let arena = self.arena.borrow();
            let copies = controls(&arena, to);
            if copies.is_empty() {
                return;
            }
            controls(&arena, from).into_iter().zip(copies).collect()
        };
        for (old, new) in pairs {
            let written = self.is_html(old, "textarea") || {
                let kind = self.input_type(old);
                !matches!(
                    kind.as_str(),
                    "checkbox"
                        | "radio"
                        | "file"
                        | "hidden"
                        | "submit"
                        | "reset"
                        | "button"
                        | "image"
                )
            };
            for what in [Holds::Text, Holds::On] {
                if !written && what == Holds::Text {
                    continue;
                }
                let Some(held) = self.held(old, what) else {
                    continue;
                };
                let usual = match &held {
                    Held::On(on) => *on == self.attribute_of(old, "checked").is_some(),
                    Held::Text(t) if self.is_html(old, "textarea") => *t == self.child_text(old),
                    Held::Text(t) => *t == self.attribute_of(old, "value").unwrap_or_default(),
                    _ => true,
                };
                if !usual {
                    self.loose.insert((new, what), held);
                }
            }
        }
    }

    /// Nodes have come into the page: its scripts have their turn, and empty frames hear that
    /// they have loaded.
    fn shown(&mut self, top: NodeId) {
        let scripts: Vec<NodeId> = {
            let arena = self.arena.borrow();
            arena
                .with_shadows(top)
                .filter(|n| {
                    arena.get(*n).and_then(Node::element_name).is_some_and(|e| {
                        matches!(
                            &*e.local,
                            "script" | "iframe" | "form" | "img" | "embed" | "object"
                        )
                    })
                })
                .collect()
        };
        for s in scripts {
            self.note_name(s);
            if self.is_html(s, "iframe") {
                if self.outside.is_at_once(s) {
                    self.later(Due::Empty(s));
                }
            } else if !names::KINDS.iter().any(|k| self.is_html(s, k)) {
                self.later(Due::Script(s));
            }
        }
    }

    /// A script that is in the page and was empty runs once it has text.
    fn child_text_changed(&mut self, id: NodeId) {
        if self.is_html(id, "script") && self.is_shown(id) {
            self.later(Due::Script(id));
        }
    }

    /// Before a node goes from where it is.
    fn leaving(&mut self, id: NodeId) {
        super::walk::leaving(self, id);
    }

    /// Take a node out of its parent.
    pub fn take_out(&mut self, id: NodeId, tell: bool) -> R<()> {
        let Some(parent) = self.parent_of(id) else {
            return Ok(());
        };
        self.leaving(id);
        self.watch_on(id, parent);
        let was_shown = self.is_shown(id);
        if was_shown {
            for frame in self.outside.leaves(id) {
                self.frame_is_empty(frame);
            }
        }
        let document = self.document_of(id);
        let (previous, next) = self.look(id, |n| (n.prev_sibling(), n.next_sibling()))?;
        self.arena.borrow_mut().detach(id).map_err(refused)?;
        self.belongs_to(id, document);
        self.changed();
        self.slots_may_change(parent, &[id]);
        if was_shown {
            self.tell_of_going(id);
        }
        if tell {
            self.record(
                parent,
                Change::Children {
                    added: Vec::new(),
                    removed: vec![id],
                    previous,
                    next,
                },
            );
        }
        Ok(())
    }

    /// DOM, "replace".
    pub fn replace(&mut self, parent: NodeId, node: NodeId, child: NodeId) -> R<()> {
        self.check_insert(parent, node, None, Some(child))?;
        let (previous, mut next) = self.look(child, |n| (n.prev_sibling(), n.next_sibling()))?;
        if next == Some(node) {
            next = self.look(node, Node::next_sibling)?;
        }
        let removed = if child == node {
            Vec::new()
        } else {
            self.take_out(child, false)?;
            vec![child]
        };
        let added = self.put(parent, node, next, false)?;
        self.record(
            parent,
            Change::Children {
                added,
                removed,
                previous,
                next,
            },
        );
        Ok(())
    }

    /// DOM, "replace all": what is in a node goes, and this comes.
    pub fn replace_all(&mut self, parent: NodeId, node: Option<NodeId>) -> R<()> {
        let removed = self.children_of(parent);
        for c in &removed {
            self.take_out(*c, false)?;
        }
        let added = match node {
            Some(n) => self.put(parent, n, None, false)?,
            None => Vec::new(),
        };
        if !added.is_empty() || !removed.is_empty() {
            self.record(
                parent,
                Change::Children {
                    added,
                    removed,
                    previous: None,
                    next: None,
                },
            );
        }
        Ok(())
    }

    /// One node of several and of text, a fragment if need be.
    pub fn one_of(&mut self, nodes: Vec<NodeOrDomString>) -> R<NodeId> {
        let mut made = Vec::new();
        for n in nodes {
            made.push(match n {
                NodeOrDomString::Node(h) => self.node(h)?,
                NodeOrDomString::DomString(t) => self.new_text(&t)?,
            });
        }
        if let [only] = made.as_slice() {
            return Ok(*only);
        }
        let all = self.new_fragment()?;
        for n in made {
            self.insert(all, n, None)?;
        }
        Ok(all)
    }

    pub fn prepend_nodes(&mut self, id: NodeId, nodes: Vec<NodeOrDomString>) -> R<()> {
        let node = self.one_of(nodes)?;
        let first = self.look(id, Node::first_child)?;
        self.insert(id, node, first)
    }

    pub fn append_nodes(&mut self, id: NodeId, nodes: Vec<NodeOrDomString>) -> R<()> {
        let node = self.one_of(nodes)?;
        self.insert(id, node, None)
    }

    pub fn replace_nodes(&mut self, id: NodeId, nodes: Vec<NodeOrDomString>) -> R<()> {
        let node = self.one_of(nodes)?;
        self.check_insert(id, node, None, None)?;
        self.replace_all(id, Some(node))
    }

    /// Those of `nodes` that are nodes.
    fn given(&self, nodes: &[NodeOrDomString]) -> Vec<NodeId> {
        nodes
            .iter()
            .filter_map(|n| match n {
                NodeOrDomString::Node(h) => self.node(*h).ok(),
                NodeOrDomString::DomString(_) => None,
            })
            .collect()
    }

    /// The first sibling, `step` by step, that is none of them.
    fn sibling_not(
        &self,
        id: NodeId,
        not: &[NodeId],
        step: impl Fn(&Node) -> Option<NodeId>,
    ) -> R<Option<NodeId>> {
        let mut at = self.look(id, &step)?;
        while let Some(s) = at.filter(|s| not.contains(s)) {
            at = self.look(s, &step)?;
        }
        Ok(at)
    }

    pub fn put_before(&mut self, id: NodeId, nodes: Vec<NodeOrDomString>) -> R<()> {
        let Some(parent) = self.parent_of(id) else {
            return Ok(());
        };
        let previous = self.sibling_not(id, &self.given(&nodes), Node::prev_sibling)?;
        let node = self.one_of(nodes)?;
        let next = match previous {
            Some(p) => self.look(p, Node::next_sibling)?,
            None => self.look(parent, Node::first_child)?,
        };
        self.insert(parent, node, next)
    }

    pub fn put_after(&mut self, id: NodeId, nodes: Vec<NodeOrDomString>) -> R<()> {
        let Some(parent) = self.parent_of(id) else {
            return Ok(());
        };
        let next = self.sibling_not(id, &self.given(&nodes), Node::next_sibling)?;
        let node = self.one_of(nodes)?;
        self.insert(parent, node, next)
    }

    pub fn put_instead(&mut self, id: NodeId, nodes: Vec<NodeOrDomString>) -> R<()> {
        let Some(parent) = self.parent_of(id) else {
            return Ok(());
        };
        let next = self.sibling_not(id, &self.given(&nodes), Node::next_sibling)?;
        let node = self.one_of(nodes)?;
        if self.parent_of(id) == Some(parent) {
            self.replace(parent, node, id)
        } else {
            self.insert(parent, node, next)
        }
    }

    /// Replace a part of a text, in UTF-16 units.
    pub fn replace_data(&mut self, id: NodeId, at: u32, count: u32, with: &str) -> R<()> {
        let old = self.look(id, |n| n.characters().map(str::to_owned))?;
        let old = old.ok_or(rt::HostError::Stale)?;
        let (at, count) = (at as usize, count as usize);
        if at > units(&old, old.len()) {
            return dom("IndexSizeError", "the offset is after the end of the text");
        }
        let start = bytes(&old, at);
        let end = bytes(&old, at.saturating_add(count));
        self.arena
            .borrow_mut()
            .replace_text(id, start, end.saturating_sub(start), with)
            .map_err(refused)?;
        self.changed();
        self.record(id, Change::Text { old });
        if let Some(parent) = self.parent_of(id) {
            self.child_text_changed(parent);
        }
        Ok(())
    }

    pub fn set_data_of(&mut self, id: NodeId, text: &str) -> R<()> {
        self.replace_data(id, 0, u32::MAX, text)
    }

    pub fn text_of(&self, id: NodeId) -> String {
        px_dom::text_of(&self.arena.borrow(), id)
    }

    /// The text that is directly in it.
    pub fn child_text(&self, id: NodeId) -> String {
        let arena = self.arena.borrow();
        let texts = arena.child_ids(id).filter_map(|c| arena.get(c)?.text());
        texts.map(|t| &**t).collect()
    }

    /// Put text in the place of all there is in a node.
    pub fn set_text_of(&mut self, id: NodeId, text: &str) -> R<()> {
        let node = if text.is_empty() {
            None
        } else {
            Some(self.new_text(text)?)
        };
        self.replace_all(id, node)
    }

    /// The address that addresses in this document are from.
    pub fn base(&self) -> Option<url::Url> {
        self.base_of(self.document_node())
    }

    /// The address that addresses in a document are from.
    pub fn base_of(&self, document: NodeId) -> Option<url::Url> {
        let own = self.fallback.as_ref().unwrap_or(&self.address);
        let own = match self.others.get(&document) {
            Some(other) if other.address.is_none() => "about:blank",
            _ => own,
        };
        let own = url::Url::parse(own).ok()?;
        let base = {
            let arena = self.arena.borrow();
            if !arena.may_have_base() {
                return Some(own);
            }
            arena
                .descendants(document)
                .filter_map(|id| arena.get(id))
                .find(|n| n.is_html("base") && n.attribute("href").is_some())
                .and_then(|n| n.attribute("href").map(str::to_owned))
        };
        match base.and_then(|b| own.join(&b).ok()) {
            Some(b) if !matches!(b.scheme(), "data" | "javascript") => Some(b),
            _ => Some(own),
        }
    }

    /// A whole address, given one in this document.
    pub fn resolve(&self, address: &str) -> Option<String> {
        Some(self.resolve_url(address)?.into())
    }

    /// A whole address, given one that an element has.
    pub fn resolve_in(&self, id: NodeId, address: &str) -> Option<String> {
        if self.others.is_empty() {
            return self.resolve(address);
        }
        let base = self.base_of(self.document_of(id))?;
        Some(base.join(address).ok()?.into())
    }

    pub fn resolve_url(&self, address: &str) -> Option<url::Url> {
        match self.base() {
            Some(b) => b.join(address).ok(),
            None => url::Url::parse(address).ok(),
        }
    }

    pub fn ask(&mut self, ask: Ask) {
        if let Ask::Picture { node } | Ask::Script { node, .. } | Ask::ModuleScript { node, .. } =
            &ask
        {
            self.pending.insert(*node);
        }
        self.asks.push(ask);
    }

    /// An attribute's name and value, when the handle is for one.
    fn attr<T>(&self, h: H<T>) -> Option<(String, String)> {
        self.attr_parts(key(h))
            .map(|(_, name, value)| (px_dom::qualified(&name), value))
    }
}

fn some<T>(id: Option<NodeId>) -> R<Option<H<T>>> {
    Ok(id.map(on))
}

impl host::NodeHost for Page {
    fn node_type(&mut self, this: H<host::Node>) -> R<u16> {
        if self.attr(this).is_some() {
            return Ok(host::Node::ATTRIBUTE_NODE);
        }
        let id = self.node(this)?;
        if self.is_document(id) {
            return Ok(host::Node::DOCUMENT_NODE);
        }
        self.look(id, |n| match n.data() {
            NodeData::Document => host::Node::DOCUMENT_NODE,
            NodeData::Doctype { .. } => host::Node::DOCUMENT_TYPE_NODE,
            NodeData::Text { .. } => host::Node::TEXT_NODE,
            NodeData::Comment { .. } => host::Node::COMMENT_NODE,
            NodeData::ProcessingInstruction { .. } => host::Node::PROCESSING_INSTRUCTION_NODE,
            NodeData::Fragment => host::Node::DOCUMENT_FRAGMENT_NODE,
            NodeData::Element { .. } => host::Node::ELEMENT_NODE,
        })
    }

    fn node_name(&mut self, this: H<host::Node>) -> R<String> {
        if let Some((name, _)) = self.attr(this) {
            return Ok(name);
        }
        let id = self.node(this)?;
        if self.is_document(id) {
            return Ok("#document".to_owned());
        }
        self.look(id, |n| match n.data() {
            NodeData::Document => "#document".to_owned(),
            NodeData::Doctype { name, .. } => name.to_string(),
            NodeData::Text { .. } => "#text".to_owned(),
            NodeData::Comment { .. } => "#comment".to_owned(),
            NodeData::ProcessingInstruction { target, .. } => target.to_string(),
            NodeData::Fragment => "#document-fragment".to_owned(),
            NodeData::Element { name, .. } => super::element::tag_name(name),
        })
    }

    fn base_uri(&mut self, this: H<host::Node>) -> R<String> {
        let document = match self.node(this) {
            Ok(id) if !self.is_document(id) => self.document_of(id),
            Ok(id) => id,
            Err(_) => self.document_node(),
        };
        Ok(self
            .base_of(document)
            .map_or_else(|| self.address.clone(), String::from))
    }

    fn is_connected(&mut self, this: H<host::Node>) -> R<bool> {
        Ok(self.node(this).is_ok_and(|id| self.is_connected_node(id)))
    }

    fn owner_document(&mut self, this: H<host::Node>) -> R<Option<H<host::Document>>> {
        let Ok(id) = self.node(this) else {
            return some(Some(self.document_node()));
        };
        if self.is_document(id) {
            return Ok(None);
        }
        some(Some(self.document_of(id)))
    }

    fn parent_node(&mut self, this: H<host::Node>) -> R<Option<H<host::Node>>> {
        some(self.node(this).ok().and_then(|id| self.parent_of(id)))
    }

    fn parent_element(&mut self, this: H<host::Node>) -> R<Option<H<host::Element>>> {
        let parent = self.node(this).ok().and_then(|id| self.parent_of(id));
        some(self.element_from(parent, |_| None))
    }

    fn child_nodes(&mut self, this: H<host::Node>) -> R<H<host::NodeList>> {
        if self.attr(this).is_some() {
            let (i, g) = self.things.add(Thing::List(Vec::new()));
            return Ok(rt::Handle::new(i, g));
        }
        Ok(Kind::ChildNodes.on(self.node(this)?))
    }

    fn first_child(&mut self, this: H<host::Node>) -> R<Option<H<host::Node>>> {
        let id = self.node(this).ok();
        some(id.and_then(|id| self.look(id, Node::first_child).ok()?))
    }

    fn last_child(&mut self, this: H<host::Node>) -> R<Option<H<host::Node>>> {
        let id = self.node(this).ok();
        some(id.and_then(|id| self.look(id, Node::last_child).ok()?))
    }

    fn previous_sibling(&mut self, this: H<host::Node>) -> R<Option<H<host::Node>>> {
        let id = self.node(this).ok();
        some(id.and_then(|id| self.look(id, Node::prev_sibling).ok()?))
    }

    fn next_sibling(&mut self, this: H<host::Node>) -> R<Option<H<host::Node>>> {
        let id = self.node(this).ok();
        some(id.and_then(|id| self.look(id, Node::next_sibling).ok()?))
    }

    fn node_value(&mut self, this: H<host::Node>) -> R<Option<String>> {
        if let Some((_, value)) = self.attr(this) {
            return Ok(Some(value));
        }
        let id = self.node(this)?;
        self.look(id, |n| n.characters().map(str::to_owned))
    }

    fn set_node_value(&mut self, this: H<host::Node>, value: Option<String>) -> R<()> {
        let value = value.unwrap_or_default();
        if self.attr(this).is_some() {
            return host::AttrHost::set_value(self, cast(this), value);
        }
        let id = self.node(this)?;
        if self.look(id, |n| n.characters().is_some())? {
            self.set_data_of(id, &value)?;
        }
        Ok(())
    }

    fn text_content(&mut self, this: H<host::Node>) -> R<Option<String>> {
        if let Some((_, value)) = self.attr(this) {
            return Ok(Some(value));
        }
        let id = self.node(this)?;
        if self.is_document(id) {
            return Ok(None);
        }
        let text = self.look(id, |n| match n.data() {
            NodeData::Document | NodeData::Doctype { .. } => Some(None),
            NodeData::Element { .. } | NodeData::Fragment => None,
            _ => Some(n.characters().map(str::to_owned)),
        })?;
        Ok(match text {
            Some(t) => t,
            None => Some(self.text_of(id)),
        })
    }

    fn set_text_content(&mut self, this: H<host::Node>, value: Option<String>) -> R<()> {
        if self.attr(this).is_some() {
            return self.set_node_value(this, value);
        }
        let id = self.node(this)?;
        if self.is_document(id) {
            return Ok(());
        }
        let whole = self.look(id, |n| {
            matches!(n.data(), NodeData::Element { .. } | NodeData::Fragment)
        })?;
        if whole {
            self.set_text_of(id, &value.unwrap_or_default())
        } else {
            self.set_node_value(this, value)
        }
    }

    fn get_root_node(
        &mut self,
        this: H<host::Node>,
        o: host::GetRootNodeOptions,
    ) -> R<H<host::Node>> {
        let Ok(id) = self.node(this) else {
            return Ok(this);
        };
        let arena = self.arena.borrow();
        Ok(on(if o.composed {
            arena.outermost_of(id)
        } else {
            arena.root_of(id)
        }))
    }

    fn has_child_nodes(&mut self, this: H<host::Node>) -> R<bool> {
        Ok(self.first_child(this)?.is_some())
    }

    fn normalize(&mut self, this: H<host::Node>) -> R<()> {
        let id = self.node(this)?;
        let texts: Vec<NodeId> = {
            let arena = self.arena.borrow();
            let is_text = |n: &NodeId| arena.get(*n).is_some_and(|n| n.text().is_some());
            arena.descendants(id).filter(is_text).collect()
        };
        for t in texts {
            let Ok(text) = self.look(t, |n| n.characters().unwrap_or_default().to_owned()) else {
                continue;
            };
            // One that went into the text before it has no parent any more.
            if self.parent_of(t).is_none() && t != id {
                continue;
            }
            if text.is_empty() {
                self.take_out(t, true)?;
                continue;
            }
            let mut joined = false;
            while let Some(next) = self.look(t, Node::next_sibling)? {
                if self.look(next, |n| n.text().is_none())? {
                    break;
                }
                self.arena
                    .borrow_mut()
                    .join_text(t, next)
                    .map_err(refused)?;
                joined = true;
                self.take_out(next, true)?;
            }
            if joined {
                self.changed();
                self.record(t, Change::Text { old: text });
            }
        }
        Ok(())
    }

    fn clone_node(&mut self, this: H<host::Node>, subtree: bool) -> R<H<host::Node>> {
        if let Some((_, name, value)) = self.attr_parts(key(this)) {
            let (i, g) = self.things.add(Thing::Attr {
                owner: None,
                name,
                value,
            });
            return Ok(rt::Handle::new(i, g));
        }
        let id = self.node(this)?;
        if self.is_document(id) {
            let other = self.others.get(&id).cloned();
            let copy = self.new_document(other.unwrap_or_else(|| self.like_the_page()))?;
            if subtree {
                for c in self.children_of(id) {
                    let c = self.arena.borrow_mut().clone_subtree(c).map_err(refused)?;
                    self.insert(copy, c, None)?;
                }
            }
            return Ok(on(copy));
        }
        let copy = {
            let mut arena = self.arena.borrow_mut();
            let copy = if subtree {
                arena.clone_subtree(id)
            } else {
                arena.clone_node(id, &mut Vec::new())
            };
            copy.map_err(refused)?
        };
        self.belongs_to(copy, self.document_of(id));
        self.copy_what_is_held(id, copy, subtree);
        // What is in a template has no meaning until it is out of it, and neither has a copy.
        let top = self.arena.borrow().ancestors(id).last().unwrap_or(id);
        if !self.is_fragment(top) {
            self.may_upgrade_all(copy);
        }
        Ok(on(copy))
    }

    fn is_equal_node(&mut self, this: H<host::Node>, other: Option<H<host::Node>>) -> R<bool> {
        let Some(other) = other else {
            return Ok(false);
        };
        if let (Some(a), Some(b)) = (self.attr_parts(key(this)), self.attr_parts(key(other))) {
            return Ok(a.1.expanded() == b.1.expanded() && a.2 == b.2);
        }
        let (Ok(a), Ok(b)) = (self.node(this), self.node(other)) else {
            return Ok(false);
        };
        Ok(equal(&self.arena.borrow(), a, b))
    }

    fn is_same_node(&mut self, this: H<host::Node>, other: Option<H<host::Node>>) -> R<bool> {
        Ok(other == Some(this))
    }

    fn compare_document_position(&mut self, this: H<host::Node>, other: H<host::Node>) -> R<u16> {
        if this == other {
            return Ok(0);
        }
        let apart = host::Node::DOCUMENT_POSITION_DISCONNECTED
            | host::Node::DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC;
        // Any order will do for those that have none, as long as it is always the same.
        let some_order = |a: super::Key, b: super::Key| {
            if a < b {
                apart | host::Node::DOCUMENT_POSITION_FOLLOWING
            } else {
                apart | host::Node::DOCUMENT_POSITION_PRECEDING
            }
        };
        let (Ok(a), Ok(b)) = (self.node(this), self.node(other)) else {
            return Ok(some_order(key(this), key(other)));
        };
        if self.is_in(a, b) {
            return Ok(
                host::Node::DOCUMENT_POSITION_CONTAINS | host::Node::DOCUMENT_POSITION_PRECEDING
            );
        }
        if self.is_in(b, a) {
            return Ok(host::Node::DOCUMENT_POSITION_CONTAINED_BY
                | host::Node::DOCUMENT_POSITION_FOLLOWING);
        }
        Ok(match self.arena.borrow().precedes(a, b) {
            Some(true) => host::Node::DOCUMENT_POSITION_FOLLOWING,
            Some(false) => host::Node::DOCUMENT_POSITION_PRECEDING,
            None => some_order(key(this), key(other)),
        })
    }

    fn contains(&mut self, this: H<host::Node>, other: Option<H<host::Node>>) -> R<bool> {
        let Some(other) = other else {
            return Ok(false);
        };
        Ok(match (self.node(this), self.node(other)) {
            (Ok(a), Ok(b)) => self.is_in(b, a),
            _ => this == other,
        })
    }

    fn lookup_prefix(
        &mut self,
        this: H<host::Node>,
        namespace: Option<String>,
    ) -> R<Option<String>> {
        let Some(namespace) = namespace.filter(|n| !n.is_empty()) else {
            return Ok(None);
        };
        let Some(from) = self.namespace_from(this) else {
            return Ok(None);
        };
        let arena = self.arena.borrow();
        for n in std::iter::once(from).chain(arena.ancestors(from)) {
            let Some(node) = arena.get(n).filter(|n| n.is_element()) else {
                continue;
            };
            if let Some(name) = node.element_name()
                && *name.ns == *namespace
                && let Some(p) = &name.prefix
            {
                return Ok(Some(p.to_string()));
            }
            let mut declared = node.attrs().unwrap_or_default().iter();
            let found = declared
                .find(|a| a.name.prefix.as_deref() == Some("xmlns") && *a.value == *namespace);
            if let Some(a) = found {
                return Ok(Some(a.name.local.to_string()));
            }
        }
        Ok(None)
    }

    fn lookup_namespace_uri(
        &mut self,
        this: H<host::Node>,
        prefix: Option<String>,
    ) -> R<Option<String>> {
        let prefix = prefix.filter(|p| !p.is_empty());
        let Some(from) = self.namespace_from(this) else {
            return Ok(None);
        };
        match prefix.as_deref() {
            Some("xml") => return Ok(Some("http://www.w3.org/XML/1998/namespace".to_owned())),
            Some("xmlns") => return Ok(Some("http://www.w3.org/2000/xmlns/".to_owned())),
            _ => {}
        }
        let arena = self.arena.borrow();
        for n in std::iter::once(from).chain(arena.ancestors(from)) {
            let Some(node) = arena.get(n) else {
                continue;
            };
            if let Some(name) = node.element_name()
                && !name.ns.is_empty()
                && name.prefix.as_deref() == prefix.as_deref()
            {
                return Ok(Some(name.ns.to_string()));
            }
            let mut declared = node.attrs().unwrap_or_default().iter();
            let found = declared.find(|a| match &prefix {
                Some(p) => a.name.prefix.as_deref() == Some("xmlns") && *a.name.local == **p,
                None => a.name.prefix.is_none() && &*a.name.local == "xmlns",
            });
            if let Some(a) = found {
                return Ok(Some(a.value.to_string()).filter(|v| !v.is_empty()));
            }
        }
        Ok(None)
    }

    fn is_default_namespace(&mut self, this: H<host::Node>, namespace: Option<String>) -> R<bool> {
        let default = self.lookup_namespace_uri(this, None)?;
        Ok(default == namespace.filter(|n| !n.is_empty()))
    }

    fn insert_before(
        &mut self,
        this: H<host::Node>,
        node: H<host::Node>,
        child: Option<H<host::Node>>,
    ) -> R<H<host::Node>> {
        let id = self.tree_node(this)?;
        let child = child.map(|c| self.tree_node(c)).transpose()?;
        let new = self.tree_node(node)?;
        self.insert(id, new, child)?;
        Ok(node)
    }

    fn append_child(&mut self, this: H<host::Node>, node: H<host::Node>) -> R<H<host::Node>> {
        self.insert_before(this, node, None)
    }

    fn replace_child(
        &mut self,
        this: H<host::Node>,
        node: H<host::Node>,
        child: H<host::Node>,
    ) -> R<H<host::Node>> {
        let id = self.tree_node(this)?;
        let (new, old) = (self.tree_node(node)?, self.tree_node(child)?);
        self.replace(id, new, old)?;
        Ok(child)
    }

    fn remove_child(&mut self, this: H<host::Node>, child: H<host::Node>) -> R<H<host::Node>> {
        let id = self.tree_node(this)?;
        let old = self.tree_node(child)?;
        if self.parent_of(old) != Some(id) {
            return dom("NotFoundError", "the node is not a child of this one");
        }
        self.take_out(old, true)?;
        Ok(child)
    }
}

impl Page {
    /// A node that can be part of a tree: an attribute cannot.
    fn tree_node(&self, h: H<host::Node>) -> R<NodeId> {
        if self.attr(h).is_some() {
            return hierarchy("an attribute is not part of the tree");
        }
        self.node(h)
    }

    /// The element whose namespaces are those of a node.
    fn namespace_from(&self, h: H<host::Node>) -> Option<NodeId> {
        if let Some((owner, ..)) = self.attr_parts(key(h)) {
            return owner;
        }
        let id = self.node(h).ok()?;
        if self.is_document(id) {
            return self.first_element(id);
        }
        let parent = |id| self.parent_of(id);
        if self.look(id, is_elem).ok()? {
            Some(id)
        } else {
            parent(id)
        }
    }

    /// The handle of a node as something events go to.
    pub fn target_of(id: NodeId) -> super::Key {
        key::<EventTarget>(on(id))
    }
}

/// DOM, "equals", without walking down by calling itself.
fn equal(arena: &px_dom::Arena, a: NodeId, b: NodeId) -> bool {
    let mut left = vec![(a, b)];
    while let Some((a, b)) = left.pop() {
        let (Some(x), Some(y)) = (arena.get(a), arena.get(b)) else {
            return false;
        };
        let same = match (x.data(), y.data()) {
            (
                NodeData::Element { name, attrs, .. },
                NodeData::Element {
                    name: n2,
                    attrs: a2,
                    ..
                },
            ) => {
                name == n2
                    && attrs.len() == a2.len()
                    && attrs.iter().all(|a| {
                        a2.iter()
                            .any(|b| a.name.expanded() == b.name.expanded() && a.value == b.value)
                    })
            }
            (
                NodeData::Doctype {
                    name,
                    public_id,
                    system_id,
                },
                NodeData::Doctype {
                    name: n2,
                    public_id: p2,
                    system_id: s2,
                },
            ) => name == n2 && public_id == p2 && system_id == s2,
            (
                NodeData::ProcessingInstruction { target, contents },
                NodeData::ProcessingInstruction {
                    target: t2,
                    contents: c2,
                },
            ) => target == t2 && contents == c2,
            (NodeData::Text { contents }, NodeData::Text { contents: c2 })
            | (NodeData::Comment { contents }, NodeData::Comment { contents: c2 }) => {
                contents == c2
            }
            (NodeData::Document, NodeData::Document) | (NodeData::Fragment, NodeData::Fragment) => {
                true
            }
            _ => false,
        };
        let inside = (arena.children(a), arena.children(b));
        let (Some(ca), Some(cb)) = inside else {
            return false;
        };
        if !same || ca.len() != cb.len() {
            return false;
        }
        left.extend(ca.into_iter().zip(cb));
    }
    true
}
