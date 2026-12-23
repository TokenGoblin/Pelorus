//! The rules of shadow trees (css-scoping-1): each tree has its own, from its own sheets, and
//! rules outside go for what is in it only through `::part`.
//!
//! A style pass is over the flat tree ([`px_dom::Arena::flatten`]). [`crate::dom`] gives
//! stylo the document's links for its selectors and the flat ones for everything else.

use std::collections::HashMap;

use px_dom::{Flat, NodeId};
use style::servo_arc::Arc;
use style::stylist::CascadeData;

/// One author sheet: its text, what its addresses are relative to, and when it goes.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Sheet {
    pub css: String,
    pub url: String,
    pub media: String,
}

/// The rules made of the same sheets before.
pub(crate) type Authored = HashMap<Vec<Sheet>, Arc<CascadeData>>;

/// The shadow trees of a document and their rules. See [`crate::engine::StyleEngine::style_shadows`].
#[derive(Clone, Default)]
pub struct Shadows {
    pub(crate) flat: Flat,
    pub(crate) styles: HashMap<NodeId, Arc<CascadeData>>,
}

impl Shadows {
    pub(crate) fn is_empty(&self) -> bool {
        self.flat.is_empty() && self.styles.is_empty()
    }

    pub(crate) fn styles(&self, root: NodeId) -> Option<&CascadeData> {
        self.styles.get(&root).map(|d| &**d)
    }
}

impl core::fmt::Debug for Shadows {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Shadows")
            .field("roots", &self.flat.roots.len())
            .finish_non_exhaustive()
    }
}
