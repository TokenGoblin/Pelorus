//! Which parts of a document are edited in place (HTML, "contenteditable").

use crate::{Arena, NodeId};

/// The outermost element whose contents are edited together, an *editing host*.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditingHost {
    pub node: NodeId,
    /// Only its text is, and not how it looks.
    pub plain: bool,
}

/// What an element says of itself: whether it is edited, and then whether only as text.
fn says(arena: &Arena, node: NodeId) -> Option<Option<bool>> {
    let value = arena.attribute(node, "contenteditable")?;
    let is = |what: &str| value.eq_ignore_ascii_case(what);
    if value.is_empty() || is("true") {
        Some(Some(false))
    } else if is("plaintext-only") {
        Some(Some(true))
    } else if is("false") {
        Some(None)
    } else {
        None
    }
}

/// The editing host that a node is in, or is.
#[must_use]
pub fn editing_host_of(arena: &Arena, node: NodeId) -> Option<EditingHost> {
    let mut found = None;
    for n in std::iter::once(node).chain(arena.ancestors(node)) {
        match says(arena, n) {
            Some(Some(plain)) => found = Some(EditingHost { node: n, plain }),
            Some(None) => break,
            None => {}
        }
    }
    found
}

/// Whether this element is one.
#[must_use]
pub fn is_editing_host(arena: &Arena, node: NodeId) -> bool {
    editing_host_of(arena, node).is_some_and(|h| h.node == node)
}

/// Whether this element says that it is not edited, within one that is.
#[must_use]
pub fn is_kept_whole(arena: &Arena, node: NodeId) -> bool {
    says(arena, node) == Some(None)
}
