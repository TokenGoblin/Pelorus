//! How wide a box is that is out of the flow and says neither where nor how wide it is
//! (CSS 2.1 section 10.3.7, css-position-3 section 4): a menu that opens under a word, a tip
//! beside a price.
//!
//! It begins where it would be in the flow, and so it has the room from there to the end of
//! the box that contains it. Where that is follows from what is around it, which is known
//! only when that is done. So it is laid out as if it began where that box does, and once
//! everything has its place, those that do not fit from where they are, are laid out again
//! ([`narrow`]).

use app_units::Au;

use super::{AbsolutePlacement, Edges, Step, Tables, Waiting, again};
use crate::fragment::{FragmentId, FragmentTree};
use crate::relay::Relay;

/// How often boxes are done again because one around them was. Those that are deeper in each
/// other stay as they are.
const ROUNDS: u8 = 8;

/// How often [`narrow`] has looked.
#[derive(Default)]
pub(super) struct Rounds(u8);

impl Rounds {
    /// Everything is done: what comes next, if there is something after all.
    pub(super) fn next(
        &mut self,
        tree: &FragmentTree,
        tables: &Tables,
        relay: &mut Relay,
        stack: &mut Vec<Step>,
    ) -> Option<Step> {
        if tables.asides.is_empty() || self.0 >= ROUNDS {
            return None;
        }
        self.0 = self.0.saturating_add(1);
        narrow(tree, tables, relay, stack);
        stack.pop()
    }
}

/// How far each fragment is from the left of the page before relative boxes are moved.
fn lefts(tree: &FragmentTree) -> Vec<Au> {
    let mut out = vec![Au(0); tree.len()];
    let mut stack: Vec<(FragmentId, Au)> = tree.root().map(|r| (r, Au(0))).into_iter().collect();
    while let Some((id, x)) = stack.pop() {
        let Some(f) = tree.get(id) else { continue };
        let x = x + f.inline_offset;
        if let Some(own) = out.get_mut(id.index()) {
            *own = x;
        }
        stack.extend(tree.children(id).iter().map(|k| (*k, x)));
    }
    out
}

/// Have those laid out again that have another room than they were laid out with. What is in
/// one of those comes the next time.
fn narrow(tree: &FragmentTree, tables: &Tables, relay: &mut Relay, stack: &mut Vec<Step>) {
    let lefts = lefts(tree);
    let mut left: Vec<FragmentId> = tree.root().into_iter().collect();
    while let Some(id) = left.pop() {
        let node = tree.get(id).and_then(|f| f.node);
        let aside = node.and_then(|n| tables.asides.get(&n));
        if let Some(w) = aside.filter(|w| w.fragment == id)
            && let Some(Some(placement)) = tables.absolute.get(id.index())
            && let Some(room) = other_room(tree, tables, &lefts, w, placement)
        {
            relay.confine(w.node, room);
            if let Some(within) = placement.within {
                relay.fit(w.node, within);
            }
            // How tall it is may follow from what contains it.
            let around = placement.containing_block;
            let waits = tables.waiting.get(around.index());
            if waits.is_some_and(|l| l.iter().any(|w| w.fragment == id)) {
                stack.push(Step::Settle { fragment: around });
            }
            again(stack, w);
            continue;
        }
        left.extend(tree.children(id));
    }
}

/// How much room `w` has, if that is not what it was laid out with and it minds.
fn other_room(
    tree: &FragmentTree,
    tables: &Tables,
    lefts: &[Au],
    w: &Waiting,
    placement: &AbsolutePlacement,
) -> Option<Au> {
    let at = |f: FragmentId| lefts.get(f.index()).copied();
    let edges = |f: FragmentId| tables.edges.get(f.index()).copied().unwrap_or(Edges::ZERO);
    let (start, end) = if let Some(within) = placement.within {
        let [(left, a), _, (right, b), _] = within.sides?;
        (at(left)? + a, at(right)? + b)
    } else {
        let f = placement.containing_block;
        let border = edges(f).border;
        let start = at(f)? + border.inline_start;
        let wide = tree.get(f)?.size.inline - border.inline_sum();
        match placement.area {
            Some((area, _)) => (start + area.left, start + area.left + area.width),
            None => (start, start + wide),
        }
    };
    let margin = edges(w.fragment).margin;
    let own = tree.get(w.fragment)?.size.inline + margin.inline_sum();
    let from = at(w.fragment)? - margin.inline_start;
    let [rest, _] = placement.rests;
    let room = match rest.halves {
        0 => end - from,
        1 => {
            let middle = from + rest.room / 2;
            (middle - start).min(end - middle) * 2
        }
        _ => from + rest.room - start,
    };
    let room = room.max(Au(0));
    let had = placement.confined.unwrap_or(end - start);
    let other = own > room || (own >= had && room > had);
    (room != had && other).then_some(room)
}
