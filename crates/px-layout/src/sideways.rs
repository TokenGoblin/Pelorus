//! Text that runs down a page (`writing-mode: vertical-rl` and `vertical-lr`) in one that is
//! read across: a label on the side of the window, the head of a narrow column.
//!
//! What is in such a box is laid out by itself, as if it were read across, and as wide as the
//! box is high. The box then is one that has something in it of the size that came out, turned
//! by a quarter. So everything else that is laid out sees a box with a size, as a picture is,
//! and what is in it knows nothing of being turned: paint, a click and a script go by
//! [`Sideways`], as they do by a `transform`.
//!
//! That is right for a line or a few of letters that lie on their side when they run down.
//! What is in Chinese, Japanese or Korean stands upright then, and a box inside that says
//! how wide or high it is means the page's directions: an element with either in it is laid
//! out as if it were read across, and stays that way ([`can_be_turned`]).

use app_units::Au;
use px_css::view::Dom;
use px_dom::{Arena, NodeId};
use style::properties::ComputedValues;
use style::values::specified::align::AlignFlags;

use crate::fragment::{Fragment, FragmentId, FragmentKind, FragmentTree};
use crate::geom::{LogicalSize, px};
use crate::turn::{ONE, Turn};

/// How a box of the tree is turned that holds what is in a sideways element.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sideways {
    pub turn: Turn,
    /// The element.
    pub of: NodeId,
}

/// What is in an element, laid out by itself.
pub(crate) struct Part {
    pub node: NodeId,
    pub tree: FragmentTree,
    /// How long its lines may be, and how much room all of them take.
    pub size: LogicalSize,
    /// The first line is the leftmost.
    pub from_left: bool,
    /// Whether it is in the middle of a larger box, along its lines and across them.
    pub middle: (bool, bool),
}

/// Whether the text of a box runs down the page.
fn is_vertical(style: &ComputedValues) -> bool {
    style.writing_mode.is_vertical()
}

/// Whether a letter stands upright in text that runs down.
fn stands(c: char) -> bool {
    matches!(c, '\u{1100}'..='\u{11ff}' | '\u{2e80}'..='\u{d7ff}' | '\u{f900}'..='\u{faff}'
        | '\u{fe30}'..='\u{fe4f}' | '\u{ff00}'..='\u{ffef}' | '\u{1b000}'..='\u{1b2ff}'
        | '\u{20000}'..='\u{3ffff}')
}

/// Whether a turn is all that sets what is in an element apart from the same read across.
fn can_be_turned(arena: &Arena, dom: Dom<'_>, node: NodeId) -> bool {
    use style::values::computed::Size;
    arena.descendants(node).filter(|n| *n != node).all(|at| {
        if let Some(text) = arena.get(at).and_then(px_dom::Node::text) {
            return !text.chars().any(stands);
        }
        let Some(style) = crate::block::computed_style(dom, at) else {
            return true;
        };
        let sized = |s: Size| !matches!(s, Size::Auto);
        crate::replaced::is_replaced(at)
            || is_vertical(&style) && !sized(style.clone_width()) && !sized(style.clone_height())
    })
}

/// The outermost elements of a page whose text runs down.
pub(crate) fn roots(arena: &Arena, dom: Dom<'_>) -> Vec<NodeId> {
    let mut found = Vec::new();
    let mut stack = vec![arena.document()];
    while let Some(at) = stack.pop() {
        let page = |n: NodeId| {
            let is = |name| arena.get(n).is_some_and(|x| x.is_html(name));
            is("html") || is("body")
        };
        if at != arena.document()
            && arena.get(at).is_some_and(|n| n.element_name().is_some())
            && !page(at)
        {
            let Some(style) = crate::block::computed_style(dom, at) else {
                continue;
            };
            if crate::block::is_display_none(&style) {
                continue;
            }
            if is_vertical(&style) {
                let own = !crate::block::children_in_order(arena, at).is_empty()
                    && !crate::replaced::is_replaced(at)
                    && can_be_turned(arena, dom, at);
                if own {
                    found.push(at);
                }
                continue;
            }
        }
        stack.extend(crate::block::children_in_order(arena, at));
    }
    found
}

/// Whether what is in the box is in the middle of it, along the lines and across them.
fn middle(style: &ComputedValues) -> (bool, bool) {
    use style::computed_values::flex_direction::T as Direction;
    use style::values::computed::TextAlign;
    use style::values::specified::box_::DisplayInside;
    let center = |f: AlignFlags| f.value() == AlignFlags::CENTER;
    let main = center(style.clone_justify_content().primary());
    let cross =
        center(style.clone_align_items().0) || center(style.clone_align_content().primary());
    match style.clone_display().inside() {
        DisplayInside::Flex => match style.clone_flex_direction() {
            Direction::Row | Direction::RowReverse => (main, cross),
            Direction::Column | Direction::ColumnReverse => (cross, main),
        },
        DisplayInside::Grid => (
            main || center(style.clone_justify_items().computed.0.0),
            cross,
        ),
        _ => {
            let along = matches!(
                style.clone_text_align(),
                TextAlign::Center | TextAlign::MozCenter
            );
            (along, false)
        }
    }
}

/// How long the lines of `node` may be: as its height says, or as long as they want to be,
/// but no longer than the window is high.
pub(crate) fn line_length(
    arena: &Arena,
    dom: Dom<'_>,
    node: NodeId,
    view: (Au, Option<Au>),
) -> Option<(Au, bool, (bool, bool))> {
    let style = crate::block::computed_style(dom, node)?;
    let edges = crate::block::resolve_edges(&style, view.0);
    let around = edges.border.block_sum() + edges.padding.block_sum();
    let bounds = crate::block::block_bounds(&style, view.1, around);
    let stated = crate::block::resolve_block_size(&style, None, around);
    let long = stated.unwrap_or_else(|| {
        let wants = crate::block::intrinsic_inline_size_with(dom, arena, node, true);
        let beside =
            edges.margin.inline_sum() + edges.border.inline_sum() + edges.padding.inline_sum();
        let most = view.1.unwrap_or(px(600)) - around - edges.margin.block_sum();
        (wants.max - beside)
            .min(most)
            .max(wants.min - beside)
            .max(Au(0))
    });
    Some((
        bounds.clamp(long),
        style.writing_mode.is_vertical_lr(),
        middle(&style),
    ))
}

impl Part {
    /// Put what was laid out into the box of the element, whose content box is there.
    pub(crate) fn put_into(
        mut self,
        tree: &mut FragmentTree,
        own: FragmentId,
        content: crate::scroll::Area,
    ) {
        let (long, deep) = (self.size.inline, self.size.block);
        let below = (content.bottom - content.top - long).max(Au(0));
        let beside = content.right - content.left - deep;
        let (along, across) = self.middle;
        let down = if along { below / 2 } else { Au(0) };
        let right = if across {
            content.left + beside / 2 + deep
        } else if self.from_left {
            content.left + deep
        } else {
            content.right
        };
        if self.from_left {
            self.tree.first_last(deep);
        }
        // On whole pixels, where its letters are as sharp as others.
        let whole = |v: Au| px(v.to_nearest_px());
        let at = (whole(right), whole(content.top + down));
        let mut holder = Fragment::new(FragmentKind::AnonymousBlock, self.size);
        (holder.inline_offset, holder.block_offset) = at;
        let holder = tree.push(holder);
        let kids = tree.adopt(self.tree, at);
        tree.set_children(holder, &kids);
        tree.set_children(own, &[holder]);
        let turn = Turn {
            m: [0, ONE, -ONE, 0],
            at,
        };
        tree.set_sideways(
            holder,
            Sideways {
                turn,
                of: self.node,
            },
        );
    }
}
