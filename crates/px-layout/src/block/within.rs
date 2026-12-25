//! Boxes that are placed in an inline element (CSS 2.1, section 10.1): the number on a cart
//! that is a link, what covers a link, a list that opens under a word.
//!
//! An inline element with `position: relative` has no box, but a piece on every line that it
//! is on. What it contains is placed in the box from the start of the first to the end of
//! the last, and those are there only when the lines are. So such a box is entered twice: at
//! first only to have a place in its parent, and once the box that the element is in is
//! done, with the size that it is placed in ([`fit`]).

use std::ops::Add as _;

use app_units::Au;
use px_dom::{Arena, NodeId};

use super::{
    Blocks, Step, Tables, Waiting, computed_style, is_in_the_text, is_positioned, resolve_edges,
};
use crate::fragment::{FragmentId, FragmentKind, FragmentTree};
use crate::relay::Relay;

/// A side of the box around the pieces: so far from the start of this fragment.
pub(super) type Side = (FragmentId, Au);

/// The inline element that a box is placed in.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Within {
    /// The element.
    pub(super) node: NodeId,
    /// The block in it that the box is in, if there is one: then it is placed in the box
    /// that is made up around that block and those beside it (section 9.2.1.1), which is
    /// what a badge on a card that is a link is made for.
    pub(super) block: Option<NodeId>,
    /// The box that it is in.
    pub(super) owner: FragmentId,
    /// How wide and tall it is around the pieces, once that is known.
    pub(super) size: Option<(Au, Au)>,
    /// Its left, top, right and bottom side. None where it has no piece, and then it is where
    /// the box itself would be.
    pub(super) sides: Option<[Side; 4]>,
}

impl Within {
    /// The sides, in a tree in which everything has its place, for the box `id`.
    pub(super) fn around(&self, tree: &FragmentTree, id: FragmentId) -> [Au; 4] {
        let at = |f: FragmentId| {
            tree.get(f)
                .map_or((Au(0), Au(0)), |f| (f.inline_offset, f.block_offset))
        };
        let across = |(f, by): Side| at(f).0.add(by);
        let down = |(f, by): Side| at(f).1.add(by);
        if let Some([left, top, right, bottom]) = self.sides {
            return [across(left), down(top), across(right), down(bottom)];
        }
        let (x, y) = at(id);
        let (wide, tall) = self.size.unwrap_or_default();
        [x, y, x + wide, y + tall]
    }

    /// The same in a copy, where the elements have these names, it is in `owner` and each
    /// fragment went `to` another.
    pub(super) fn renamed(
        self,
        name: &dyn Fn(NodeId) -> NodeId,
        owner: FragmentId,
        to: &dyn Fn(FragmentId) -> Option<FragmentId>,
    ) -> Self {
        let side = |s: Side| Some((to(s.0)?, s.1));
        let sides = self
            .sides
            .and_then(|[a, b, c, d]| Some([side(a)?, side(b)?, side(c)?, side(d)?]));
        Self {
            node: name(self.node),
            block: self.block.map(name),
            owner,
            size: self.size,
            sides,
        }
    }
}

/// The inline element that `node` is placed in, if it is not a box.
pub(super) fn of(
    dom: px_css::view::Dom<'_>,
    arena: &Arena,
    node: NodeId,
    boxes: &crate::quick::Map<NodeId, FragmentId>,
) -> Option<Within> {
    let mut found = None;
    let mut block = None;
    let mut at = arena.get(node)?.parent()?;
    loop {
        let style = computed_style(dom, at)?;
        let text = is_in_the_text(&style) && !crate::replaced::is_replaced(at);
        match found {
            None if style.clone_display().is_contents() => {}
            None if text && is_positioned(&style) => found = Some(at),
            None if is_positioned(&style) || px_css::paint::contains_fixed(&style) => return None,
            None if text => {}
            // The last of these is the one that is in the element itself.
            None => {
                let there = super::is_block_level(&style) && super::float_side(&style).is_none();
                block = there.then_some(at);
            }
            Some(node) if !text => {
                return Some(Within {
                    node,
                    block,
                    owner: *boxes.get(&at)?,
                    size: None,
                    sides: None,
                });
            }
            Some(_) => {}
        }
        at = arena.get(at)?.parent()?;
    }
}

/// A piece of the element, or a block that is in it.
struct Piece {
    fragment: FragmentId,
    /// It is a block.
    block: bool,
    /// Where that is in the box around.
    at: (Au, Au),
    /// Where its padding box starts and ends in it.
    across: [Au; 2],
    down: [Au; 2],
}

/// `node` and what is in its lines, or its blocks, in the order they are in.
fn pieces(
    dom: px_css::view::Dom<'_>,
    arena: &Arena,
    tree: &FragmentTree,
    tables: &Tables,
    (owner, node): (FragmentId, NodeId),
) -> Vec<Piece> {
    let mut out = Vec::new();
    let edges = computed_style(dom, node).map(|s| resolve_edges(&s, Au(0)));
    let border = edges.map_or(crate::geom::LogicalEdges::ZERO, |e| e.border);
    let into = |stack: &mut Vec<_>, id, x, y| {
        stack.extend(tree.children(id).iter().rev().map(|kid| (*kid, x, y)));
    };
    let mut stack = Vec::new();
    into(&mut stack, owner, Au(0), Au(0));
    while let Some((id, x, y)) = stack.pop() {
        let Some(f) = tree.get(id).filter(|_| !tables.is_away(id)) else {
            continue;
        };
        let (x, y) = (x + f.inline_offset, y + f.block_offset);
        let (wide, tall) = (f.size.inline, f.size.block);
        let (across, down) = match f.kind {
            FragmentKind::Line | FragmentKind::AnonymousBlock => {
                into(&mut stack, id, x, y);
                continue;
            }
            FragmentKind::Inline { left, right } if f.node == Some(node) => {
                let start = if left { border.inline_start } else { Au(0) };
                let end = if right { border.inline_end } else { Au(0) };
                (
                    [start, wide - end],
                    [border.block_start, tall - border.block_end],
                )
            }
            // The empty lines before and after it.
            FragmentKind::Block
                if tables.atomic.get(id.index()).is_none_or(Option::is_none)
                    && f.node.is_some_and(|n| interrupts(dom, arena, n, node)) =>
            {
                ([Au(0), Au(0)], [Au(0), tall])
            }
            _ => continue,
        };
        out.push(Piece {
            fragment: id,
            block: f.kind == FragmentKind::Block,
            at: (x, y),
            across,
            down,
        });
    }
    out
}

/// The box around `block` and the blocks beside it, of these pieces: as wide as `owner` has
/// room for.
fn wrapper(
    tree: &FragmentTree,
    tables: &Tables,
    all: &[Piece],
    (owner, block): (FragmentId, NodeId),
) -> Option<([Side; 4], (Au, Au))> {
    let node = |p: &Piece| tree.get(p.fragment).and_then(|f| f.node);
    let at = all.iter().position(|p| p.block && node(p) == Some(block))?;
    let (before, after) = all.split_at_checked(at)?;
    let first = before.iter().rev().take_while(|p| p.block).last();
    let last = after.iter().take_while(|p| p.block).last()?;
    let first = first.or(after.first())?;
    let edges = tables.edges.get(owner.index())?;
    let left = edges.border.inline_start + edges.padding.inline_start;
    let wide = *tables.inline_sizes.get(owner.index())?;
    let sides = [
        (first.fragment, left - first.at.0),
        (first.fragment, first.down[0]),
        (first.fragment, left + wide - first.at.0),
        (last.fragment, last.down[1]),
    ];
    let tall = last.at.1 + last.down[1] - first.at.1 - first.down[0];
    Some((sides, (wide, tall.max(Au(0)))))
}

/// Whether `block` is a block in the inline element `node`.
fn interrupts(dom: px_css::view::Dom<'_>, arena: &Arena, block: NodeId, node: NodeId) -> bool {
    let mut at = block;
    while let Some(above) = arena.get(at).and_then(|n| n.parent()) {
        if above == node {
            return true;
        }
        if !computed_style(dom, above).is_some_and(|s| is_in_the_text(&s)) {
            return false;
        }
        at = above;
    }
    false
}

/// `owner` is done, and so are the lines in it: lay out what is placed in an element of those
/// and has not been, or was for one of another size.
pub(super) fn fit(
    dom: px_css::view::Dom<'_>,
    arena: &Arena,
    tree: &FragmentTree,
    tables: &mut Tables,
    relay: &mut Relay,
    stack: &mut Vec<Step>,
    owner: FragmentId,
) {
    let waiting = tables.within.get(&owner).cloned().unwrap_or_default();
    for w in waiting {
        let Some(mut within) = tables
            .absolute
            .get(w.fragment.index())
            .and_then(Option::as_ref)
            .and_then(|p| p.within)
        else {
            continue;
        };
        let Some(style) = computed_style(dom, within.node) else {
            continue;
        };
        let all = pieces(dom, arena, tree, tables, (owner, within.node));
        let had = within.size;
        let around = within
            .block
            .and_then(|b| wrapper(tree, tables, &all, (owner, b)));
        let size = if let Some((sides, size)) = around {
            within.sides = Some(sides);
            size
        } else if let (Some(first), Some(last)) = (all.first(), all.last()) {
            let ends = if crate::grid::is_rtl(&style) {
                (last, first)
            } else {
                (first, last)
            };
            let (left, right) = ends;
            within.sides = Some([
                (left.fragment, left.across[0]),
                (first.fragment, first.down[0]),
                (right.fragment, right.across[1]),
                (last.fragment, last.down[1]),
            ]);
            let ((from, _), (to, _)) = (left.at, right.at);
            let ((_, above), (_, below)) = (first.at, last.at);
            let wide = to + right.across[1] - from - left.across[0];
            let tall = below + last.down[1] - above - first.down[0];
            (wide.max(Au(0)), tall.max(Au(0)))
        } else {
            let text = crate::text::TextStyle::of(&style);
            let m = text.metrics();
            let tall = m.ascent + m.descent;
            let lead = m.baseline_in(text.line_height) - m.ascent;
            within.sides = tables.stands.get(&w.fragment).map(|(line, x, y)| {
                let (x, y) = ((*line, *x), (*line, *y + lead));
                [x, y, x, (*line, y.1 + tall)]
            });
            (Au(0), tall)
        };
        within.size = Some(size);
        if had == Some(size) {
            let row = tables.absolute.get_mut(w.fragment.index());
            if let Some(p) = row.and_then(Option::as_mut) {
                p.within = Some(within);
            }
            continue;
        }
        relay.fit(w.node, within);
        again(stack, &w);
    }
}

fn again(stack: &mut Vec<Step>, w: &Waiting) {
    stack.push(Step::Swap {
        parent: w.parent,
        slot: w.slot,
        old: w.fragment,
    });
    let blocks: Blocks = w.blocks;
    stack.push(Step::Enter {
        node: w.node,
        parent: w.parent,
        slot: w.slot,
        blocks,
    });
}
