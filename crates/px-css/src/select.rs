//! Selectors asked for by script: `querySelector`, `matches`, `closest`.
//!
//! A style pass sets up a record for every node first (ADR 027), which pays when every
//! element is matched against every rule. A script asks about one selector at a time,
//! thousands of times, and of elements that are in no document. [`Plain`] is an element as
//! the arena has it, with nothing set up.

use std::collections::HashMap;

use px_dom::{Arena, Node, NodeId};
use selectors::SelectorList;
use selectors::context::{
    MatchingContext, MatchingForInvalidation, MatchingMode, NeedsSelectorFlags, QuirksMode,
    SelectorCaches,
};
use style::selector_parser::{NonTSPseudoClass, SelectorImpl, SelectorParser};
use stylo_dom::ElementState;

use crate::controls::States;
use crate::dom::{local_name_of, namespace_of};

/// The most selectors remembered.
const MOST: usize = 512;

/// Whether an answer to a selector may hang on what a control holds, on what has the keyboard
/// or on where the pointer is. To know that of a page is a walk over all of it, and most
/// selectors ask for names and places in the tree.
#[must_use]
pub fn asks_for_states(selector: &str) -> bool {
    const TREE: [&str; 22] = [
        "not",
        "is",
        "where",
        "has",
        "root",
        "empty",
        "scope",
        "first-child",
        "last-child",
        "only-child",
        "first-of-type",
        "last-of-type",
        "only-of-type",
        "nth-child",
        "nth-last-child",
        "nth-of-type",
        "nth-last-of-type",
        "link",
        "any-link",
        "visited",
        "defined",
        "host",
    ];
    let mut rest = selector;
    while let Some(at) = rest.find([':', '\\']) {
        let (escape, after) = (rest[at..].starts_with('\\'), &rest[at + 1..]);
        if escape {
            // What comes next is part of a name.
            let mut left = after.chars();
            left.next();
            rest = left.as_str();
            continue;
        }
        let end = after.find(|c: char| !c.is_ascii_alphanumeric() && c != '-');
        let (name, next) = after.split_at(end.unwrap_or(after.len()));
        // Without a name it is in a text, unless the name begins in a roundabout way.
        let odd = next.starts_with('\\') || next.starts_with(|c: char| !c.is_ascii());
        if odd || !name.is_empty() && !TREE.iter().any(|t| t.eq_ignore_ascii_case(name)) {
            return true;
        }
        rest = next;
    }
    false
}

/// An element and nothing else.
#[derive(Clone, Copy)]
pub(crate) struct Plain<'a> {
    arena: &'a Arena,
    id: NodeId,
    node: &'a Node,
    states: &'a States,
}

impl core::fmt::Debug for Plain<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_tuple("Plain").field(&self.id).finish()
    }
}

/// What an element says for itself, for whoever matches it.
pub(crate) mod facts {
    use super::{ElementState, Node, NonTSPseudoClass, SelectorImpl, local_name_of, namespace_of};
    use selectors::attr::{AttrSelectorOperation, NamespaceConstraint};
    use selectors::parser::SelectorImpl as Impl;

    pub fn is_html(node: &Node) -> bool {
        node.element_name()
            .is_some_and(|n| n.ns == html5ever::ns!(html))
    }

    pub fn attr<'a>(node: &'a Node, name: &web_atoms::LocalName) -> Option<&'a str> {
        node.attrs()?
            .iter()
            .find(|a| a.name.ns == html5ever::ns!() && a.name.local == *name)
            .map(|a| &*a.value)
    }

    /// An `<a>` or `<area>` with an `href`, which is what makes it a link (HTML, ":link": a
    /// `<link>` is none).
    pub fn is_link(node: &Node) -> bool {
        is_html(node)
            && node
                .element_name()
                .is_some_and(|n| matches!(&*n.local, "a" | "area"))
            && attr(node, &html5ever::local_name!("href")).is_some()
    }

    /// `[attr]`, `[attr=value]`, `[attr~=value]` and the rest.
    ///
    /// The namespace constraint is honoured rather than ignored: `[href]` means
    /// "href in no namespace" and must not match `xlink:href`, which is a real
    /// attribute on real SVG content.
    pub fn attr_matches(
        node: &Node,
        ns: &NamespaceConstraint<&<SelectorImpl as Impl>::NamespaceUrl>,
        local_name: &<SelectorImpl as Impl>::LocalName,
        operation: &AttrSelectorOperation<&<SelectorImpl as Impl>::AttrValue>,
    ) -> bool {
        node.attrs().unwrap_or(&[]).iter().any(|attr| {
            if local_name_of(&attr.name) != local_name {
                return false;
            }
            let ns_ok = match ns {
                NamespaceConstraint::Any => true,
                NamespaceConstraint::Specific(url) => namespace_of(&attr.name) == *url,
            };
            // `eval_str` is selectors' own comparison, so the operators and
            // their case-sensitivity rules come from the selector engine rather
            // than being re-derived here -- which is where a hand-written `~=`
            // splits on the wrong whitespace.
            ns_ok && operation.eval_str(&attr.value)
        })
    }

    /// Whether a language is one that `:lang()` asks for, or a kind of it (RFC 4647, "basic
    /// filtering"). `en` is not `english`.
    pub fn is_language(lang: &str, wanted: &str) -> bool {
        let (lang, wanted) = (lang.as_bytes(), wanted.as_bytes());
        let begins = lang.get(..wanted.len());
        begins.is_some_and(|b| b.eq_ignore_ascii_case(wanted))
            && matches!(lang.get(wanted.len()), None | Some(b'-'))
    }

    /// Pseudo-classes that need more than the selector engine can see.
    ///
    /// Links are read from the element. What a control is or holds, and what has the
    /// keyboard, is `ElementState` (see [`crate::controls`]): the same flags stylo's
    /// own style sharing compares, so two elements never share a style across them.
    pub fn pseudo_class(node: &Node, state: ElementState, pc: &NonTSPseudoClass) -> bool {
        use NonTSPseudoClass as P;
        match pc {
            // :link is an unvisited link; :any-link is either. With no history
            // store there are no visited links, so the two coincide -- and that
            // is also the privacy-preserving answer, which §1's threat model
            // cares about more than the cascade does.
            P::Link | P::AnyLink => is_link(node),
            P::Visited => false,
            // `:root`, `:empty`, `:first-child` and the rest are *structural*
            // and are not NonTSPseudoClass variants at all -- the selector
            // engine answers them itself through `is_root`, `is_empty` and the
            // sibling accessors. Reaching for `P::Root` here is the
            // natural mistake and does not compile, which is the good outcome.
            //
            // Whatever nobody can write in.
            P::ReadOnly => !state.intersects(ElementState::READWRITE),
            // An element with a dash in its name is defined by a script, if at all.
            P::Defined => {
                node.is_defined() || node.element_name().is_none_or(|n| !n.local.contains('-'))
            }
            _ => {
                let flag = pc.state_flag();
                !flag.is_empty() && state.intersects(flag)
            }
        }
    }

    pub fn has_id(
        node: &Node,
        id: &<SelectorImpl as Impl>::Identifier,
        case: selectors::attr::CaseSensitivity,
    ) -> bool {
        attr(node, &html5ever::local_name!("id"))
            .is_some_and(|v| case.eq(v.as_bytes(), id.as_bytes()))
    }

    /// `.name`, over the space-separated `class` attribute.
    pub fn has_class(
        node: &Node,
        name: &<SelectorImpl as Impl>::Identifier,
        case: selectors::attr::CaseSensitivity,
    ) -> bool {
        attr(node, &html5ever::local_name!("class")).is_some_and(|value| {
            value
                .split_ascii_whitespace()
                .any(|c| case.eq(c.as_bytes(), name.as_bytes()))
        })
    }
}

impl<'a> Plain<'a> {
    fn new(arena: &'a Arena, id: NodeId, states: &'a States) -> Option<Self> {
        let node = arena.get(id).filter(|n| n.element_name().is_some())?;
        Some(Self {
            arena,
            id,
            node,
            states,
        })
    }

    fn at(self, id: Option<NodeId>) -> Option<(NodeId, &'a Node)> {
        let id = id?;
        Some((id, self.arena.get(id)?))
    }

    /// The nearest element from `from` on, along `step`.
    fn find(self, from: Option<NodeId>, step: fn(&Node) -> Option<NodeId>) -> Option<Self> {
        let mut next = from;
        while let Some((id, node)) = self.at(next) {
            if node.element_name().is_some() {
                return Some(Self { id, node, ..self });
            }
            next = step(node);
        }
        None
    }
}

impl selectors::Element for Plain<'_> {
    type Impl = SelectorImpl;

    /// ADR 018's packed handle, as `StyleElement` has it.
    fn opaque(&self) -> selectors::OpaqueElement {
        let packed = self.id.to_opaque().get();
        let ptr = core::ptr::NonNull::new(core::ptr::without_provenance_mut::<()>(packed))
            .expect("NodeId::to_opaque is documented never to return zero");
        selectors::OpaqueElement::from_non_null_ptr(ptr)
    }

    fn parent_element(&self) -> Option<Self> {
        Self::new(self.arena, self.node.parent()?, self.states)
    }

    fn parent_node_is_shadow_root(&self) -> bool {
        false
    }

    fn containing_shadow_host(&self) -> Option<Self> {
        None
    }

    fn is_pseudo_element(&self) -> bool {
        false
    }

    fn prev_sibling_element(&self) -> Option<Self> {
        self.find(self.node.prev_sibling(), Node::prev_sibling)
    }

    fn next_sibling_element(&self) -> Option<Self> {
        self.find(self.node.next_sibling(), Node::next_sibling)
    }

    fn first_element_child(&self) -> Option<Self> {
        self.find(self.node.first_child(), Node::next_sibling)
    }

    fn is_html_element_in_html_document(&self) -> bool {
        facts::is_html(self.node)
    }

    fn has_local_name(&self, local_name: &web_atoms::LocalName) -> bool {
        self.node
            .element_name()
            .is_some_and(|n| n.local == *local_name)
    }

    fn has_namespace(&self, ns: &web_atoms::Namespace) -> bool {
        self.node.element_name().is_some_and(|n| n.ns == *ns)
    }

    fn is_same_type(&self, other: &Self) -> bool {
        match (self.node.element_name(), other.node.element_name()) {
            (Some(a), Some(b)) => a.local == b.local && a.ns == b.ns,
            _ => false,
        }
    }

    fn is_link(&self) -> bool {
        facts::is_link(self.node)
    }

    fn is_html_slot_element(&self) -> bool {
        self.node.is_html("slot")
    }

    fn has_custom_state(&self, name: &style::values::AtomIdent) -> bool {
        let own = self.arena.own(self.id);
        own.is_some_and(|o| o.states.iter().any(|s| **s == **name))
    }

    fn imported_part(&self, _: &style::values::AtomIdent) -> Option<style::values::AtomIdent> {
        None
    }

    fn is_part(&self, _: &style::values::AtomIdent) -> bool {
        false
    }

    fn is_empty(&self) -> bool {
        self.arena.child_ids(self.id).all(|c| {
            self.arena
                .get(c)
                .is_none_or(|n| n.element_name().is_none() && n.text().is_none_or(|t| t.is_empty()))
        })
    }

    fn is_root(&self) -> bool {
        self.node.parent() == Some(self.arena.document())
    }

    fn apply_selector_flags(&self, _: selectors::matching::ElementSelectorFlags) {}

    fn attr_matches(
        &self,
        ns: &selectors::attr::NamespaceConstraint<
            &<SelectorImpl as selectors::parser::SelectorImpl>::NamespaceUrl,
        >,
        local_name: &<SelectorImpl as selectors::parser::SelectorImpl>::LocalName,
        operation: &selectors::attr::AttrSelectorOperation<
            &<SelectorImpl as selectors::parser::SelectorImpl>::AttrValue,
        >,
    ) -> bool {
        facts::attr_matches(self.node, ns, local_name, operation)
    }

    fn match_non_ts_pseudo_class(
        &self,
        pc: &NonTSPseudoClass,
        _: &mut MatchingContext<'_, SelectorImpl>,
    ) -> bool {
        if let NonTSPseudoClass::CustomState(name) = pc {
            return selectors::Element::has_custom_state(self, &name.0);
        }
        if let NonTSPseudoClass::Lang(wanted) = pc {
            let mut at = Some(*self);
            while let Some(el) = at {
                if let Some(lang) = el.node.attribute("lang") {
                    return facts::is_language(lang, wanted);
                }
                at = selectors::Element::parent_element(&el);
            }
            return false;
        }
        facts::pseudo_class(self.node, self.states.get(self.id), pc)
    }

    fn match_pseudo_element(
        &self,
        _: &style::selector_parser::PseudoElement,
        _: &mut MatchingContext<'_, SelectorImpl>,
    ) -> bool {
        false
    }

    fn has_id(
        &self,
        id: &style::values::AtomIdent,
        case: selectors::attr::CaseSensitivity,
    ) -> bool {
        facts::has_id(self.node, id, case)
    }

    fn has_class(
        &self,
        name: &style::values::AtomIdent,
        case: selectors::attr::CaseSensitivity,
    ) -> bool {
        facts::has_class(self.node, name, case)
    }

    fn add_element_unique_hashes(&self, _: &mut selectors::bloom::BloomFilter) -> bool {
        false
    }
}

/// Selectors that have been asked for before, by their text; `None` for what is none.
#[derive(Default)]
pub struct Selectors {
    known: HashMap<String, Option<SelectorList<SelectorImpl>>>,
}

impl Selectors {
    fn get(&mut self, text: &str) -> Option<&SelectorList<SelectorImpl>> {
        if !self.known.contains_key(text) {
            if self.known.len() >= MOST {
                self.known.clear();
            }
            crate::engine::enable_the_css_this_engine_claims_to_support();
            let base = crate::script::nowhere();
            let list = SelectorParser::parse_author_origin_no_namespace(
                &crate::lacking::selectors(text),
                &base,
            )
            .ok();
            self.known.insert(text.to_string(), list);
        }
        self.known.get(text)?.as_ref()
    }

    /// The elements under `root` that a selector matches, in document order, but no more
    /// than `most`. `:scope` is `root`. `None` when it is no selector.
    pub fn all(
        &mut self,
        arena: &Arena,
        root: NodeId,
        selector: &str,
        most: usize,
        states: &States,
        quirks: QuirksMode,
    ) -> Option<Vec<NodeId>> {
        let list = self.get(selector)?;
        let mut caches = SelectorCaches::default();
        let mut context = context(&mut caches, quirks);
        context.scope_element = Plain::new(arena, root, states).map(|e| opaque(&e));
        let under = arena.descendants(root).filter(|n| *n != root);
        let found = under.filter(|n| {
            Plain::new(arena, *n, states)
                .is_some_and(|e| selectors::matching::matches_selector_list(list, &e, &mut context))
        });
        Some(found.take(most).collect())
    }

    /// Whether it matches this element, which is `:scope` itself.
    pub fn matches(
        &mut self,
        arena: &Arena,
        node: NodeId,
        selector: &str,
        states: &States,
        quirks: QuirksMode,
    ) -> Option<bool> {
        let list = self.get(selector)?;
        let mut caches = SelectorCaches::default();
        let mut context = context(&mut caches, quirks);
        let Some(element) = Plain::new(arena, node, states) else {
            return Some(false);
        };
        context.scope_element = Some(opaque(&element));
        Some(selectors::matching::matches_selector_list(
            list,
            &element,
            &mut context,
        ))
    }
}

fn opaque(e: &Plain<'_>) -> selectors::OpaqueElement {
    selectors::Element::opaque(e)
}

fn context(caches: &mut SelectorCaches, quirks: QuirksMode) -> MatchingContext<'_, SelectorImpl> {
    MatchingContext::new(
        MatchingMode::Normal,
        None,
        caches,
        quirks,
        NeedsSelectorFlags::No,
        MatchingForInvalidation::No,
    )
}
