//! What is seen of a page stays where it is when something above it changes its height
//! (css-scroll-anchoring-1): a picture that comes late, an advertisement, the next answers of
//! a list.
//!
//! Before the page is laid out anew an element that is in sight is taken for each part that
//! is scrolled, and after that the part is scrolled by as much as the element has moved.

use std::time::{Duration, Instant};

use px_css::steady::Standing;
use px_dom::{Arena, NodeId};
use px_layout::fragment::{FragmentId, FragmentKind, FragmentTree};
use px_layout::geom::{Au, px};
use px_layout::scroll::{Moves, Positions, SpaceId};

use crate::boxes::Kept;
use crate::live::at_of;

/// So many times one after the other a part may be scrolled for this without the reader
/// scrolling it, with less than [`QUIET`] between them. A page that changes something each
/// time that it is scrolled would go on for ever.
const MOST: u32 = 10;
const QUIET: Duration = Duration::from_millis(500);

/// What is held on to in one part.
#[derive(Debug)]
pub struct Anchor {
    /// The box that scrolls, or the page.
    pub port: Option<NodeId>,
    node: NodeId,
    top: i32,
    standing: Standing,
}

/// How often it was done of late.
#[derive(Debug, Default)]
pub struct Tired {
    times: u32,
    last: Option<Instant>,
    at: Positions,
}

impl Tired {
    /// Whether it may be done again, with everything scrolled to here.
    pub fn may(&mut self, at: &Positions) -> bool {
        if self.at != *at || self.last.is_none_or(|l| l.elapsed() >= QUIET) {
            self.times = 0;
        }
        self.times < MOST
    }

    /// It was done, and everything is scrolled to here since.
    pub fn did(&mut self, at: &Positions) {
        self.times += 1;
        self.last = Some(Instant::now());
        self.at.clone_from(at);
    }
}

/// An element in sight for each part that is scrolled down, in a window that is so high.
pub fn hold(kept: &Kept, own: &Arena, at: &Positions, high: i32) -> Vec<Anchor> {
    let tree = &kept.tree;
    let moves = tree.scroll();
    let mut out = Vec::new();
    for i in 0..moves.spaces().len() {
        let Some((space, what)) = moves.nth(i) else {
            continue;
        };
        let (port, from, seen) = match what {
            Moves::Document => (None, tree.root(), (Au(0), px(high))),
            Moves::Scroller(b) => (Some(b.node), Some(b.fragment), (b.port.top, b.port.bottom)),
            _ => continue,
        };
        let down = px(at_of(at, port).1);
        // At its beginning what is new there is to be seen.
        if down <= Au(0) {
            continue;
        }
        let seen = (seen.0 + down, seen.1 + down);
        let Some((node, top)) = from.and_then(|f| choose(kept, own, space, f, port, seen)) else {
            continue;
        };
        if let Some(standing) = Standing::of(&kept.arena, &kept.root, node, port) {
            out.push(Anchor {
                port,
                node,
                top,
                standing,
            });
        }
    }
    out
}

/// The first element in the order of the document that is all in sight, or else the one the
/// furthest in of those that are partly.
fn choose(
    kept: &Kept,
    own: &Arena,
    space: SpaceId,
    from: FragmentId,
    port: Option<NodeId>,
    (top, bottom): (Au, Au),
) -> Option<(NodeId, i32)> {
    let tree = &kept.tree;
    let moves = tree.scroll();
    // With how much was left to look at when it was found: less, and what is in it is over.
    let mut partly: Option<((NodeId, i32), usize)> = None;
    let mut left = vec![from];
    while let Some(id) = left.pop() {
        if let Some((found, _)) = partly.filter(|(_, rest)| left.len() < *rest) {
            return Some(found);
        }
        if id != from || port.is_none() {
            let f = tree.get(id)?;
            // What is fixed or sticks is in a space of its own, and so is what scrolls in
            // another box.
            if moves.space_of(id) == space
                && !matches!(f.kind, FragmentKind::Line)
                && f.size.block > Au(0)
                && let Some(node) = f.node.filter(|n| own.contains(*n))
            {
                let (from, to) = (f.block_offset, f.block_offset + f.size.block);
                if to > top && from < bottom {
                    if Standing::of(&kept.arena, &kept.root, node, port).is_none() {
                        continue;
                    }
                    let found = (node, from.to_nearest_px());
                    if from >= top && to <= bottom {
                        return Some(found);
                    }
                    partly = Some((found, left.len()));
                }
            }
        }
        if id == from || moves.inside(id) == space || moves.space_of(id) != space {
            left.extend(tree.children(id).iter().rev());
        }
    }
    partly.map(|(found, _)| found)
}

impl Anchor {
    /// How much further down it is in what was laid out since, which is shown so much larger.
    /// `None` when it is gone, or was moved by what the page says of it.
    pub fn moved(&self, kept: &Kept, larger: (u32, u32)) -> Option<i32> {
        let now = top_of(&kept.tree, self.node)?.to_nearest_px();
        let (new, old) = (i64::from(larger.0), i64::from(larger.1.max(1)));
        let was = i64::from(self.top) * new / old;
        let by = i32::try_from(i64::from(now) - was).ok()?;
        if by == 0 {
            return None;
        }
        let standing = Standing::of(&kept.arena, &kept.root, self.node, self.port)?;
        (new != old || self.standing.is_still(&standing)).then_some(by)
    }
}

fn top_of(tree: &FragmentTree, node: NodeId) -> Option<Au> {
    let mut left = vec![tree.root()?];
    while let Some(id) = left.pop() {
        let f = tree.get(id)?;
        if f.node == Some(node) && !matches!(f.kind, FragmentKind::Line) {
            return Some(f.block_offset);
        }
        left.extend(tree.children(id).iter().rev());
    }
    None
}
