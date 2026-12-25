//! What stays of the last time a page was styled.
//!
//! A style is worked out by asking of every rule whether it is for the element, and then
//! what it comes to in this place. Of a page in which a script changed one class most
//! elements get what they had. [`seed`] gives them that, and says which have to be asked
//! about again: stylo knows from what an element was ([`SnapshotMap`]) which rules may
//! begin or cease to hold for it and for those after it and in it.
//!
//! What it does not know is left to be styled from nothing: a page whose rules ask about
//! what is *in* an element (`:has()`), one with shadow trees, and one whose styles go by the
//! size of boxes.

use px_dom::{Arena, Node, NodeId};
use selectors::matching::ElementSelectorFlags as Flags;
use style::invalidation::element::restyle_hints::RestyleHint;
use style::selector_parser::{Snapshot, SnapshotMap};
use style::servo::attr::{AttrIdentifier, AttrValue};
use style::values::GenericAtomIdent;

use crate::engine::StyleEngine;
use crate::view::StyleRoot;

/// A document as it was the last time it was styled, by the same rules.
#[derive(Clone, Copy)]
pub struct Was<'a> {
    pub arena: &'a Arena,
    pub root: &'a StyleRoot,
}

/// What has to be styled again because of one element.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Again {
    /// That element, and whatever follows from it.
    Own,
    /// It and all that is in it.
    Below,
    /// Everything in what it is in.
    Around,
}

/// Whether the rules may ask what is in an element.
pub(crate) fn asks_within(css: &str) -> bool {
    css.as_bytes()
        .windows(5)
        .any(|w| w.eq_ignore_ascii_case(b":has("))
}

/// Whether the rules may ask how large a box came out.
pub(crate) fn asks_sizes(css: &str) -> bool {
    css.as_bytes()
        .windows(10)
        .any(|w| w.eq_ignore_ascii_case(b"@container"))
}

/// Give the elements of `arena` the styles that they had, and mark what has to be asked
/// again. `false` when nothing of them can be used, and then nothing is changed.
pub(crate) fn seed(
    engine: &StyleEngine,
    arena: &Arena,
    root: &mut StyleRoot,
    was: Was<'_>,
) -> bool {
    if !engine.can_go_by_the_last(root) || !was.root.shadows().is_empty() {
        return false;
    }
    let mut snapshots = SnapshotMap::new();
    let mut again: Vec<(NodeId, Again)> = Vec::new();
    let mut fresh: Vec<NodeId> = Vec::new();
    let mut left = vec![arena.document()];
    while let Some(id) = left.pop() {
        for kid in arena.child_ids(id) {
            let Some(node) = arena.get(kid).filter(|n| n.element_name().is_some()) else {
                continue;
            };
            let old = was
                .arena
                .get(kid)
                .filter(|o| o.element_name() == node.element_name() && o.parent() == node.parent());
            let known = old.is_some() && root.take_over(was.root, kid);
            let Some(old) = old.filter(|_| known) else {
                // What is in it is new too, or in another place.
                fresh.push(kid);
                continue;
            };
            left.push(kid);
            if let Some(own) = engine.motion.played.without(kid) {
                if let Some(mut data) = root.data().mutate(kid) {
                    data.styles.primary = Some(own);
                }
                again.push((kid, Again::Own));
            }
            let states = (was.root.state(kid), root.state(kid));
            if let Some((snapshot, how)) = compare(old, node, states) {
                snapshots.insert(style::dom::OpaqueNode(kid.to_opaque().get()), snapshot);
                again.extend(how.map(|h| (kid, h)));
                // Marked, for stylo to come by it.
                again.push((kid, Again::Own));
                let around = was.root.data().selector_flags(id);
                if around.contains(Flags::HAS_SLOW_SELECTOR_NTH_OF) {
                    again.push((kid, Again::Around));
                }
            }
            let side = |a: &Arena| crate::reading::from_the_right(a, kid);
            if side(arena) != side(was.arena) {
                again.push((kid, Again::Below));
            }
            if let Some(how) = inside(arena, was, kid) {
                again.push((kid, how));
            }
        }
    }
    for id in engine.motion.on_the_move() {
        again.push((id, Again::Own));
    }
    for id in fresh {
        mark_way_to(arena, root, id);
    }
    for (id, how) in again {
        let (of, hint) = match how {
            Again::Own => (id, RestyleHint::RESTYLE_SELF),
            Again::Below => (id, RestyleHint::restyle_subtree()),
            Again::Around => {
                let up = arena.get(id).and_then(Node::parent);
                let up = up.filter(|p| root.data().has_data(*p));
                (up.unwrap_or(id), RestyleHint::restyle_subtree())
            }
        };
        if let Some(mut data) = root.data().mutate(of) {
            data.hint.insert(hint);
        }
        mark_way_to(arena, root, of);
    }
    root.set_snapshots(snapshots);
    true
}

/// Let stylo find its way to an element.
fn mark_way_to(arena: &Arena, root: &StyleRoot, id: NodeId) {
    for up in arena.ancestors(id) {
        if root.data().has_dirty_descendants(up) {
            break;
        }
        root.data().set_dirty_descendants(up, true);
    }
}

/// What an element was, if it is not that any more, and what to style again whatever the
/// rules say.
fn compare(
    old: &Node,
    now: &Node,
    (had, has): (stylo_dom::ElementState, stylo_dom::ElementState),
) -> Option<(Snapshot, Option<Again>)> {
    let all = |n: &Node| n.attrs().map(<[_]>::to_vec).unwrap_or_default();
    let mut snapshot = Snapshot::new();
    let mut how = None;
    if had != has {
        snapshot.state = Some(had);
    }
    if old.attrs() != now.attrs() {
        let (before, after) = (all(old), all(now));
        let differs = |a: &html5ever::Attribute, other: &[html5ever::Attribute]| {
            !other.iter().any(|b| b.name == a.name && b.value == a.value)
        };
        let gone = before.iter().filter(|a| differs(a, &after));
        let new = after.iter().filter(|a| differs(a, &before));
        for a in gone.chain(new) {
            let name = &*a.name.local;
            match name {
                "class" => snapshot.class_changed = true,
                "id" => snapshot.id_changed = true,
                _ => snapshot.other_attributes_changed = true,
            }
            let name = GenericAtomIdent(a.name.local.clone());
            if !snapshot.changed_attrs.contains(&name) {
                snapshot.changed_attrs.push(name);
            }
            let this = match &*a.name.local {
                "class" | "id" => None,
                "style" => Some(Again::Own),
                // What selectors ask by another name (`:any-link`, `:dir()`).
                "href" | "open" | "lang" | "dir" => Some(Again::Around),
                n if n.starts_with("aria-") || n.starts_with("data-") => None,
                // It may be a style too (`width`, `cellpadding`).
                _ => Some(Again::Below),
            };
            how = match (how, this) {
                (Some(Again::Around), _) | (_, Some(Again::Around)) => Some(Again::Around),
                (Some(Again::Below), _) | (_, Some(Again::Below)) => Some(Again::Below),
                (a, b) => a.or(b),
            };
        }
        let value = |a: &html5ever::Attribute| match &*a.name.local {
            "class" | "part" => AttrValue::from_serialized_tokenlist(a.value.to_string()),
            "id" => AttrValue::from_atomic(a.value.to_string()),
            _ => AttrValue::from(a.value.to_string()),
        };
        let name = |a: &html5ever::Attribute| AttrIdentifier {
            local_name: GenericAtomIdent(a.name.local.clone()),
            name: GenericAtomIdent(a.name.local.clone()),
            namespace: GenericAtomIdent(a.name.ns.clone()),
            prefix: None,
        };
        snapshot.attrs = Some(before.iter().map(|a| (name(a), value(a))).collect());
    }
    (snapshot.state.is_some() || snapshot.attrs.is_some()).then_some((snapshot, how))
}

/// What to style again because of what is in an element: other children, for rules that
/// count them or ask about those before, and whether there is anything.
fn inside(arena: &Arena, was: Was<'_>, id: NodeId) -> Option<Again> {
    let flags = was.root.data().selector_flags(id);
    if flags.is_empty() {
        return None;
    }
    let elements = |a: &Arena| -> Vec<NodeId> {
        let is = |k: &NodeId| {
            a.get(*k).is_some_and(|n| n.element_name().is_some())
                && !crate::generated::is_generated(a, *k)
        };
        a.child_ids(id).filter(is).collect()
    };
    let (now, had) = (elements(arena), elements(was.arena));
    if flags.contains(Flags::HAS_EMPTY_SELECTOR) {
        let empty = |a: &Arena, elements: &[NodeId]| {
            let says = |k: NodeId| a.get(k).and_then(Node::text).is_some_and(|t| !t.is_empty());
            elements.is_empty() && !a.child_ids(id).any(says)
        };
        if empty(arena, &now) != empty(was.arena, &had) {
            return Some(Again::Around);
        }
    }
    let counts = Flags::HAS_SLOW_SELECTOR
        | Flags::HAS_SLOW_SELECTOR_LATER_SIBLINGS
        | Flags::HAS_SLOW_SELECTOR_NTH
        | Flags::HAS_SLOW_SELECTOR_NTH_OF
        | Flags::HAS_EDGE_CHILD_SELECTOR;
    (now != had && flags.intersects(counts)).then_some(Again::Below)
}

/// Both tables have the same style for every element, or a panic.
#[cfg(feature = "checked")]
pub(crate) fn same(arena: &Arena, a: &StyleRoot, b: &StyleRoot) {
    use style::matching::StyleChange;
    use style::selector_parser::RestyleDamage;
    type Style = style::servo_arc::Arc<style::properties::ComputedValues>;
    let alike = |a: Option<&Style>, b: Option<&Style>| match (a, b) {
        (Some(a), Some(b)) => {
            let d = RestyleDamage::compute_style_difference::<crate::dom::StyleElement<'_>>(a, b);
            matches!(d.change, StyleChange::Unchanged)
        }
        (a, b) => a.is_none() && b.is_none(),
    };
    for id in arena.descendants(arena.document()) {
        let (x, y) = (a.data().borrow(id), b.data().borrow(id));
        let (x, y) = (x.as_ref().map(|d| &d.styles), y.as_ref().map(|d| &d.styles));
        let own = |s: Option<&style::data::ElementStyles>| s.and_then(|s| s.primary.clone());
        let mut pairs = vec![(own(x), own(y))];
        // Not of an element that is not displayed: those that would move have begun to for a
        // moment, and nothing shows them.
        let shown = |s: &&style::data::ElementStyles| {
            let own = s.primary.as_ref();
            own.is_some_and(|s| !s.get_box().clone_display().is_none())
        };
        if let (Some(x), Some(y)) = (x.filter(shown), y) {
            let (x, y) = (x.pseudos.as_array(), y.pseudos.as_array());
            pairs.extend(x.iter().cloned().zip(y.iter().cloned()));
        }
        for (x, y) in pairs {
            if !alike(x.as_ref(), y.as_ref()) {
                let told = x.zip(y).map(|(x, y)| differing(&x, &y));
                panic!("styled with a past: {:?} {told:?}", arena.get(id));
            }
        }
    }
}

/// The properties in which two styles differ, and what they are in each.
#[cfg(feature = "checked")]
fn differing(
    a: &style::properties::ComputedValues,
    b: &style::properties::ComputedValues,
) -> Vec<[String; 3]> {
    use style::properties::PropertyDeclarationId as Id;
    let all = style::properties::ShorthandId::All.longhands();
    all.map(|p| {
        let [x, y] = [a, b].map(|s| s.computed_value_to_string(Id::Longhand(p)));
        [p.name().to_string(), x, y]
    })
    .filter(|[_, x, y]| x != y)
    .collect()
}
