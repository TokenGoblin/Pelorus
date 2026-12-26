//! What stays of the last layout of a page.
//!
//! A script that changes one thing on a page and asks where another is has the page laid
//! out again, and all but a few of its boxes come out as they were. What is inside a box
//! follows from what is in the document there and from what the box was entered with
//! ([`Entry`]): its width, the height that percentages are of, and little more. Where both
//! are what they were, the fragments of the last time are copied instead of being made, with
//! what layout wrote down about them ([`Tables`]). What is done to the finished tree, from
//! relative offsets to scrolling, is done to all of it as ever.
//!
//! Layout with a past comes to exactly what it comes to without one. Where that is not
//! certain nothing is copied: the content of a box that takes part in what is decided
//! outside it ([`Memo::lowest`]) is laid out as if it were new.

use std::collections::{BTreeMap, BTreeSet};

use app_units::Au;
use px_css::changed::{Differs, differs};
use px_css::view::StyleRoot;
use px_dom::{Arena, NodeId};
use style::servo_arc::Arc;

use super::{Blocks, Bounds, Edges, Intrinsic, Tables};
use crate::control::Natural as OwnSize;
use crate::fragment::{Fragment, FragmentId, FragmentTree};
use crate::geom::LogicalSize;
use crate::quick::{Map, Set};
use crate::relay::Relay;

/// What the sizes of elements that are not made of boxes are taken from.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Natures {
    pub(crate) pictures: BTreeMap<NodeId, (u32, u32)>,
    pub(crate) shapes: BTreeSet<NodeId>,
    pub(crate) controls: BTreeMap<NodeId, OwnSize>,
    pub(crate) frames: BTreeSet<NodeId>,
}

impl Natures {
    /// Whether an element's own size is what it was.
    fn same(&self, node: NodeId, was: &Natures, before: NodeId) -> bool {
        self.pictures.get(&node) == was.pictures.get(&before)
            && self.controls.get(&node) == was.controls.get(&before)
            && self.shapes.contains(&node) == was.shapes.contains(&before)
            && self.frames.contains(&node) == was.frames.contains(&before)
    }
}

/// What the inside of a box is laid out with, besides what is in the document.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Entry {
    pub(super) containing: Au,
    pub(super) content_inline: Au,
    pub(super) inline: Au,
    /// What its own percentage height is of, and those in it.
    pub(super) basis: Option<Au>,
    pub(super) percent_basis: Option<Au>,
    pub(super) specified: Option<Au>,
    pub(super) again: bool,
    pub(super) bounds: Bounds,
    pub(super) edges: Edges,
    pub(super) root: bool,
    /// It is in columns, which may cut it anywhere.
    pub(super) columned: bool,
    /// Its height is for the flex container around it to say.
    pub(super) item: bool,
    pub(super) clamp: Option<usize>,
    /// Of the boxes outside it that what is in it may be positioned in: how wide, and how
    /// tall where that is known.
    pub(super) around: [(Au, Option<Au>); 2],
    /// Which areas those have, where they are grids.
    pub(super) areas: [u64; 2],
}

/// What a box was when it was done, before the one around it had its say.
#[derive(Clone, Copy, Debug)]
pub(super) struct Exit {
    size: LogicalSize,
    baseline: Au,
    /// Where the first thing in it was: a table moves what is in its cells.
    first: Option<Au>,
}

/// What a layout leaves for the next one.
pub struct Memo {
    /// The fragments before the finished tree was put in place: a box's offset is from the
    /// one around it.
    pub(super) fragments: Vec<Fragment>,
    pub(super) tables: Tables,
    pub(super) entries: Vec<Option<Entry>>,
    pub(super) exits: Vec<Option<Exit>>,
    pub(super) centred: Vec<super::Leaning>,
    /// For each fragment the first of those that something in it waits for the height of.
    /// One before the fragment itself is outside it.
    lowest: Vec<u32>,
    /// The last box of each element, by its slot, and the one before each of those: what
    /// follows is another's when a slot had one.
    last: Vec<Option<FragmentId>>,
    earlier: Vec<Option<FragmentId>>,
    pub(super) minds: Set<NodeId>,
    pub(super) widths: Map<(NodeId, bool), Intrinsic>,
    heights: crate::pass::Heights,
    pub(super) natures: Natures,
    pub(super) view: (Au, Option<Au>),
    pub(super) scroller: Option<NodeId>,
}

impl Memo {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        fragments: Vec<Fragment>,
        tables: Tables,
        made: Made,
        centred: Vec<super::Leaning>,
        relay: Relay,
        natures: Natures,
        view: (Au, Option<Au>),
        scroller: Option<NodeId>,
    ) -> Self {
        let mut tables = tables;
        // Text that has been laid out.
        tables.inline_runs = Vec::new();
        let (widths, heights) = crate::pass::widths();
        Self {
            fragments,
            tables,
            entries: made.entries,
            exits: made.exits,
            centred,
            lowest: Vec::new(),
            last: Vec::new(),
            earlier: Vec::new(),
            minds: relay.into_minds(),
            widths,
            heights,
            natures,
            view,
            scroller,
        }
    }

    /// Work out what is asked of it, now that the tree is done.
    pub(super) fn finish(&mut self, tree: &FragmentTree) {
        let mut lowest = vec![u32::MAX; self.fragments.len()];
        let waits = |f: &FragmentId| {
            let of = self.tables.waited.get(f)?;
            u32::try_from(of.index()).ok()
        };
        // What is in a box comes before it. Most of that was made after it, but not all: the
        // rows that a table makes up are newer than the cells in them.
        let mut seen = vec![false; self.fragments.len()];
        let mut left: Vec<(usize, bool)> = Vec::new();
        for i in 0..self.fragments.len() {
            left.push((i, false));
            while let Some((i, done)) = left.pop() {
                let kids = self.kids(tree, i);
                if !done {
                    if !seen.get_mut(i).is_none_or(|s| std::mem::replace(s, true)) {
                        left.push((i, true));
                        left.extend(kids.iter().map(|k| (k.index(), false)));
                    }
                    continue;
                }
                let mut least = u32::MAX;
                for c in kids {
                    let below = lowest.get(c.index()).copied().unwrap_or(0);
                    least = least.min(below).min(waits(c).unwrap_or(u32::MAX));
                }
                if let Some(l) = lowest.get_mut(i) {
                    *l = least;
                }
            }
        }
        self.lowest = lowest;
        self.earlier = vec![None; self.fragments.len()];
        for i in 0..self.entries.len() {
            let entered = self.entries.get(i).is_some_and(Option::is_some);
            let node = self.fragments.get(i).and_then(|f| f.node);
            let Some(slot) = node.filter(|_| entered).map(|n| n.index() as usize) else {
                continue;
            };
            if self.last.len() <= slot {
                self.last.resize(slot + 1, None);
            }
            if let (Some(last), Some(earlier)) = (self.last.get_mut(slot), self.earlier.get_mut(i))
            {
                *earlier = last.replace(FragmentId::at(i));
            }
        }
    }

    /// The boxes of an element, the last one first.
    fn boxes(&self, node: NodeId) -> impl Iterator<Item = FragmentId> {
        let last = self.last.get(node.index() as usize).copied().flatten();
        let earlier = |f: &FragmentId| self.earlier.get(f.index()).copied().flatten();
        std::iter::successors(last, earlier)
            .filter(move |f| self.fragments.get(f.index()).and_then(|f| f.node) == Some(node))
    }

    fn kids<'t>(&self, tree: &'t FragmentTree, of: usize) -> &'t [FragmentId] {
        self.fragments.get(of).map_or(&[], |f| tree.kids_of(f))
    }
}

/// What is written down on the way for a [`Memo`].
#[derive(Default)]
pub(super) struct Made {
    entries: Vec<Option<Entry>>,
    exits: Vec<Option<Exit>>,
}

impl Made {
    pub(super) fn enter(&mut self, at: FragmentId, entry: Entry) {
        put(&mut self.entries, at, entry);
    }

    pub(super) fn exit(&mut self, tree: &FragmentTree, at: FragmentId) {
        let Some(f) = tree.get(at) else { return };
        let first = tree.children(at).first().and_then(|k| tree.get(*k));
        let exit = Exit {
            size: f.size,
            baseline: f.baseline,
            first: first.map(|k| k.block_offset),
        };
        put(&mut self.exits, at, exit);
    }
}

fn put<T>(list: &mut Vec<Option<T>>, at: FragmentId, what: T) {
    if list.len() <= at.index() {
        list.resize_with(at.index() + 1, || None);
    }
    if let Some(slot) = list.get_mut(at.index()) {
        *slot = Some(what);
    }
}

/// The last layout of a page, and what it was of.
#[derive(Clone, Copy)]
pub struct Before<'a> {
    pub arena: &'a Arena,
    pub root: &'a StyleRoot,
    pub tree: &'a FragmentTree,
    pub memo: &'a Memo,
}

/// The last layout, and what of its document is as it was.
pub(super) struct Past<'a> {
    before: Before<'a>,
    /// By the slot of an element of the document as it is now: nothing in it has changed
    /// that layout goes by.
    same: Vec<bool>,
    /// Generated elements that are what another was the last time.
    renamed: Map<NodeId, NodeId>,
    /// The same, the other way.
    names: Map<NodeId, NodeId>,
    /// Where each fragment of the last time went, for the box being copied.
    went: Vec<Option<FragmentId>>,
}

impl<'a> Past<'a> {
    /// Compare the document with what it was. `None` when nothing can stay.
    pub(super) fn of(
        before: Before<'a>,
        arena: &Arena,
        root: &StyleRoot,
        natures: &Natures,
        view: (Au, Option<Au>),
        scroller: Option<NodeId>,
    ) -> Option<Self> {
        let memo = before.memo;
        if memo.view != view || memo.scroller != scroller {
            return None;
        }
        let mut past = Self {
            before,
            same: vec![false; arena.slot_count()],
            renamed: Map::default(),
            names: Map::default(),
            went: vec![None; memo.fragments.len()],
        };
        // Parents first, with what holds for all that is in them.
        let mut order: Vec<(NodeId, NodeId, bool)> = Vec::with_capacity(arena.len());
        let mut left = vec![(arena.document(), before.arena.document(), true)];
        let mut unlike: Vec<NodeId> = Vec::new();
        while let Some((now, was, fine)) = left.pop() {
            let below = fine && past.is_same(arena, root, natures, now, was, &mut unlike);
            order.push((now, was, fine));
            let from = left.len();
            let (mut kids, mut had) = (arena.child_ids(now), before.arena.child_ids(was));
            let paired = loop {
                match (kids.next(), had.next()) {
                    (Some(k), Some(h)) => left.push((k, h, below)),
                    (None, None) => break true,
                    _ => break false,
                }
            };
            if paired {
                for i in from..left.len() {
                    if let Some((k, h, _)) = left.get(i).copied() {
                        past.pair(arena, now, k, h, &mut unlike);
                    }
                }
            } else {
                unlike.push(now);
                left.truncate(from);
                // What is still there is compared with itself.
                let there: Set<NodeId> = before.arena.child_ids(was).collect();
                let kids = arena.child_ids(now).filter(|k| there.contains(k));
                left.extend(kids.map(|k| (k, k, below)));
            }
        }
        let mut differs = vec![false; arena.slot_count()];
        let mark = |list: &mut Vec<bool>, n: NodeId| {
            if let Some(d) = list.get_mut(n.index() as usize) {
                *d = true;
            }
        };
        for n in unlike {
            mark(&mut differs, n);
        }
        for (now, _, fine) in order.iter().rev() {
            let own = *fine && !differs.get(now.index() as usize).copied().unwrap_or(true);
            let kids = arena.child_ids(*now);
            let is = |k: NodeId| past.same.get(k.index() as usize).copied().unwrap_or(false);
            if own && { kids }.all(is) {
                mark(&mut past.same, *now);
            }
        }
        past.names = past.renamed.iter().map(|(a, b)| (*b, *a)).collect();
        Some(past)
    }

    /// Two children that stand in the same place.
    fn pair(
        &mut self,
        arena: &Arena,
        parent: NodeId,
        now: NodeId,
        was: NodeId,
        unlike: &mut Vec<NodeId>,
    ) {
        if now == was {
            return;
        }
        let ours = |a: &Arena, n: NodeId| {
            px_css::generated::is_generated(a, n)
                || a.get(n)
                    .and_then(px_dom::Node::parent)
                    .is_some_and(|p| px_css::generated::is_generated(a, p))
        };
        if ours(arena, now) && ours(self.before.arena, was) {
            self.renamed.insert(now, was);
        } else {
            unlike.push(parent);
        }
    }

    /// Whether an element or a text is what it was, without what is in it. Returns whether
    /// what is in it may be; it is put in `unlike` when it is not itself.
    fn is_same(
        &self,
        arena: &Arena,
        root: &StyleRoot,
        natures: &Natures,
        now: NodeId,
        was: NodeId,
        unlike: &mut Vec<NodeId>,
    ) -> bool {
        let Before {
            arena: old,
            memo,
            root: styles,
            ..
        } = self.before;
        let (Some(a), Some(b)) = (arena.get(now), old.get(was)) else {
            unlike.push(now);
            return false;
        };
        let alike = a.text() == b.text()
            && a.element_name() == b.element_name()
            && a.attrs() == b.attrs()
            && arena.raised(now).is_some() == old.raised(was).is_some()
            && natures.same(now, &memo.natures, was);
        let style =
            |r: &StyleRoot, n: NodeId| Some(r.data().borrow(n)?.styles.get_primary()?.clone());
        let how = match (style(styles, was), style(root, now)) {
            (Some(b), Some(a)) if Arc::ptr_eq(&a, &b) => Differs::Not,
            (Some(b), Some(a)) => differs(&b, &a),
            (None, None) => Differs::Not,
            _ => Differs::All,
        };
        if !alike || how != Differs::Not {
            unlike.push(now);
        }
        how != Differs::All
    }

    /// What `node` was called the last time, if nothing in it has changed.
    fn was(&self, node: NodeId) -> Option<NodeId> {
        let same = self.same.get(node.index() as usize).copied();
        same.unwrap_or(false)
            .then(|| self.renamed.get(&node).copied().unwrap_or(node))
    }

    fn name(&self, was: NodeId) -> NodeId {
        self.names.get(&was).copied().unwrap_or(was)
    }

    /// How wide each element that is as it was wants to be, but for those with something in
    /// them that is as wide as a height makes it which is another now.
    pub(super) fn recall(&self, dom: px_css::view::Dom<'_>, arena: &Arena) {
        let memo = self.before.memo;
        let now = |was: NodeId| Some(self.name(was)).filter(|n| self.was(*n) == Some(was));
        let mut other: Set<NodeId> = Set::default();
        let mut heights = Vec::new();
        for (was, height) in &memo.heights {
            let Some(node) = now(*was) else { continue };
            if crate::shape::definite_height(dom, arena, node) == *height {
                heights.push((node, *height));
                continue;
            }
            let above = |n: &NodeId| arena.get(*n).and_then(px_dom::Node::parent);
            for n in std::iter::successors(Some(node), above) {
                if !other.insert(n) {
                    break;
                }
            }
        }
        let widths = memo.widths.iter().filter_map(|((was, own), w)| {
            let node = now(*was).filter(|n| !other.contains(n))?;
            Some(((node, *own), *w))
        });
        crate::pass::recall(widths, heights.into_iter());
    }

    /// There will be about as much as there was.
    pub(super) fn reserve(&self, tree: &mut FragmentTree, tables: &mut Tables) {
        tree.reserve_as(self.before.tree);
        tables.reserve(self.before.memo.fragments.len());
    }

    /// Put what was in `node`'s box in `at`, which was entered like this, if that is what
    /// laying it out would come to. Whether it did.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn graft(
        &mut self,
        tree: &mut FragmentTree,
        tables: &mut Tables,
        made: &mut Made,
        centred: &mut Vec<super::Leaning>,
        relay: &mut Relay,
        node: NodeId,
        at: FragmentId,
        entry: &Entry,
        (blocks, view): (Blocks, FragmentId),
    ) -> bool {
        let Before {
            memo, tree: old, ..
        } = self.before;
        if entry.columned {
            return false;
        }
        let Some(was) = self.was(node) else {
            return false;
        };
        let fits = |f: &FragmentId| {
            let i = f.index();
            memo.entries.get(i).and_then(Option::as_ref) == Some(entry)
                && memo.exits.get(i).is_some_and(Option::is_some)
                && memo.lowest.get(i).is_some_and(|l| *l as usize >= i)
        };
        let Some(from) = memo.boxes(was).find(fits) else {
            return false;
        };

        let mut copied = vec![(from, at)];
        let mut next = 0;
        while let Some((was, now)) = copied.get(next).copied() {
            next += 1;
            if let Some(w) = self.went.get_mut(was.index()) {
                *w = Some(now);
            }
            let kids: Vec<FragmentId> = memo
                .kids(old, was.index())
                .iter()
                .filter_map(|k| {
                    let mut f = memo.fragments.get(k.index())?.bare();
                    f.node = f.node.map(|n| self.name(n));
                    let new = tree.push(f);
                    copied.push((*k, new));
                    Some(new)
                })
                .collect();
            tree.set_children(now, &kids);
        }
        let last = copied.last().map_or(at, |c| c.1);
        tables.grow_to(last.index());

        let named = |n: Option<NodeId>| n.map(|n| self.name(n));
        for (was, now) in &copied {
            for run in old.text_runs(*was) {
                let mut new = *run;
                new.node = named(run.node);
                new.deco.under = named(run.deco.under);
                new.deco.over = named(run.deco.over);
                new.deco.through = named(run.deco.through);
                tree.add_text_run(*now, new, old.glyphs(run));
            }
        }
        self.copy_words(tree, &copied);

        for (was, now) in &copied {
            let first = was == &from;
            if !first {
                tables.copy_row(&memo.tables, was.index(), now.index());
                let i = was.index();
                if let Some(Some(e)) = memo.entries.get(i) {
                    made.enter(*now, *e);
                }
                if let Some(Some(e)) = memo.exits.get(i) {
                    put(&mut made.exits, *now, *e);
                }
                if let Some(area) = memo.tables.grid_areas.get(was) {
                    tables.grid_areas.insert(*now, *area);
                }
                if let Some(tracks) = memo.tables.grid_tracks.get(was) {
                    tables.grid_tracks.insert(*now, tracks.clone());
                }
            }
            let row = tables.absolute.get_mut(now.index()).filter(|_| !first);
            if let Some(Some(p)) = row {
                let inside = self.went.get(p.containing_block.index()).copied().flatten();
                let raised = p.raised;
                p.containing_block = inside.unwrap_or(match (raised, p.fixed) {
                    (true, _) => view,
                    (_, true) => blocks.fixed,
                    _ => blocks.absolute,
                });
                p.within = p.within.map(|w| {
                    let to = |f: FragmentId| self.went.get(f.index()).copied().flatten();
                    w.renamed(&|n| self.name(n), p.containing_block, &to)
                });
            }
            if let Some(waited) = memo.tables.waited.get(was).filter(|_| !first)
                && let Some(to) = self.went.get(waited.index()).copied().flatten()
            {
                tables.waited.insert(*now, to);
            }
            let node = memo.fragments.get(was.index()).and_then(|f| f.node);
            if let Some(n) = node.filter(|n| memo.minds.contains(n)) {
                relay.mind(self.name(n));
            }
        }
        for lean in &memo.centred {
            if let Some(now) = self.went.get(lean.fragment.index()).copied().flatten() {
                centred.push(super::Leaning {
                    fragment: now,
                    ..*lean
                });
            }
        }
        for (was, _) in &copied {
            if let Some(w) = self.went.get_mut(was.index()) {
                *w = None;
            }
        }

        let i = from.index();
        tables.copy_floats(&memo.tables, i, at.index());
        if let (Some(m), Some(own)) = (
            memo.tables.collapsed_margins.get(i),
            tables.collapsed_margins.get_mut(at.index()),
        ) {
            *own = *m;
        }
        if let (Some(m), Some(own)) = (
            memo.tables.by_content.get(i),
            tables.by_content.get_mut(at.index()),
        ) {
            *own = *m;
        }
        if let (Some(m), Some(own)) = (
            memo.tables.self_collapsing.get(i),
            tables.self_collapsing.get_mut(at.index()),
        ) {
            *own = *m;
        }
        if let Some(Some(exit)) = memo.exits.get(i) {
            let first = tree.children(at).first().and_then(|k| tree.get(*k));
            if let (Some(first), Some(was)) = (first, exit.first) {
                super::shift_children(tree, at, was - first.block_offset);
            }
            if let Some(f) = tree.get_mut(at) {
                f.size = exit.size;
                f.baseline = exit.baseline;
            }
        }
        true
    }

    /// What the copied lines keep of their text.
    fn copy_words(&self, tree: &mut FragmentTree, copied: &[(FragmentId, FragmentId)]) {
        let old = self.before.tree;
        let mut paragraphs: Map<usize, usize> = Map::default();
        for (was, now) in copied {
            let Some(line) = old.line_text(*was) else {
                continue;
            };
            let Some(text) = old.paragraph(line.paragraph) else {
                continue;
            };
            let mut line = line.clone();
            line.paragraph = *paragraphs.entry(line.paragraph).or_insert_with(|| {
                let whence = old.whence(line.paragraph).cloned();
                tree.add_paragraph(text, whence.unwrap_or_default())
            });
            line.atomics.retain_mut(|(_, f)| {
                let to = self.went.get(f.index()).copied().flatten();
                to.is_some_and(|to| {
                    *f = to;
                    true
                })
            });
            tree.set_line_text(*now, line);
        }
    }
}
