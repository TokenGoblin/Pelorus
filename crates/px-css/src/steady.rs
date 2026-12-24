//! Whether an element is moved by what is around it or moves itself: what scroll anchoring
//! asks (css-scroll-anchoring-1).

use px_dom::{Arena, NodeId};
use style::properties::ComputedValues;
use style::servo_arc::Arc;

use crate::view::StyleRoot;

/// The styles of an element and of all that it is in, up to what scrolls.
#[derive(Clone, Debug)]
pub struct Standing(Vec<Arc<ComputedValues>>);

impl Standing {
    /// `None` when one of them says that nothing is to go by it. Without `up_to` it is all
    /// of the document that scrolls.
    #[must_use]
    pub fn of(
        arena: &Arena,
        root: &StyleRoot,
        node: NodeId,
        up_to: Option<NodeId>,
    ) -> Option<Self> {
        let mut out = Vec::new();
        let mut next = Some(node);
        while let Some(id) = next {
            if let Some(data) = root.data().borrow(id)
                && let Some(style) = data.styles.get_primary()
            {
                if crate::lacking::is_no_anchor(style) {
                    return None;
                }
                out.push(style.clone());
            }
            if up_to == Some(id) {
                break;
            }
            next = arena.get(id)?.parent();
        }
        Some(Self(out))
    }

    /// Whether nothing has been said of them since that puts them elsewhere (section 2.2.2,
    /// "suppression triggers"). A page that does that moves things itself.
    #[must_use]
    pub fn is_still(&self, now: &Self) -> bool {
        let same = |(a, b): (&Arc<ComputedValues>, &Arc<ComputedValues>)| {
            Arc::ptr_eq(a, b)
                || a.get_position() == b.get_position()
                    && a.get_margin() == b.get_margin()
                    && a.get_padding() == b.get_padding()
                    && a.clone_position() == b.clone_position()
                    && a.clone_transform() == b.clone_transform()
        };
        self.0.len() == now.0.len() && self.0.iter().zip(&now.0).all(same)
    }
}
