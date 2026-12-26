//! Scheduling a table's boxes and placing them once the cells are laid out.

use super::*;
use crate::geom::au;

/// What a cell or caption is told about itself before it is entered.
#[derive(Clone, Copy)]
pub(crate) struct Forced {
    /// Whether `height` and `min-height` apply to the box itself (a caption)
    /// rather than to the row it sits in (a cell).
    pub honour_height: bool,
    /// Content-box inline size.
    pub content_inline: Au,
    /// Border, padding and margin (margin is zero for a cell).
    pub edges: Edges,
}

/// A box the block algorithm must visit on behalf of a table.
pub(crate) enum Sched {
    /// A real cell or caption: `Enter` it as a child of `parent` in `slot`.
    Real {
        node: NodeId,
        parent: FragmentId,
        slot: usize,
    },
    /// An anonymous cell, already created: lay out `nodes` in it.
    Anon {
        fragment: FragmentId,
        parent: FragmentId,
        container: NodeId,
        nodes: Vec<NodeId>,
        width: Au,
    },
}

/// A row, or a group of rows.
pub(crate) struct RowPart {
    pub fragment: FragmentId,
    pub node: Option<NodeId>,
    pub around: FragmentId,
}

/// Tables between their `Children` and `Exit` visits, and the cells' forced sizes.
#[derive(Default)]
pub(crate) struct State {
    tables: BTreeMap<usize, Table>,
    forced: BTreeMap<(usize, usize), Forced>,
    /// `(parent fragment, slot)` of each cell/caption, to find its fragment.
    slots: BTreeMap<(usize, usize), (usize, SlotRole)>,
    /// The fragments of those.
    parts: std::collections::BTreeSet<usize>,
}

#[derive(Clone, Copy)]
enum SlotRole {
    Cell(usize),
    Caption(usize),
}

impl State {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn register(&mut self, fragment: FragmentId, table: Table) {
        self.tables.insert(fragment.index(), table);
    }

    pub(crate) fn is_table(&self, fragment: FragmentId) -> bool {
        self.tables.contains_key(&fragment.index())
    }

    pub(crate) fn forced(&self, parent: FragmentId, slot: usize) -> Option<Forced> {
        self.forced.get(&(parent.index(), slot)).copied()
    }

    /// `Enter` created `fragment` for the cell or caption at `(parent, slot)`.
    pub(crate) fn entered(&mut self, parent: FragmentId, slot: usize, fragment: FragmentId) {
        let Some((table, role)) = self.slots.get(&(parent.index(), slot)).copied() else {
            return;
        };
        self.parts.insert(fragment.index());
        if let Some(t) = self.tables.get_mut(&table) {
            match role {
                SlotRole::Cell(i) => {
                    if let Some(c) = t.cells.get_mut(i) {
                        c.frag = Some(fragment);
                    }
                }
                SlotRole::Caption(i) => {
                    if let Some(c) = t.captions.get_mut(i) {
                        c.frag = Some(fragment);
                    }
                }
            }
        }
    }

    /// Create the structural fragments of the table at `fragment` and say which
    /// boxes inside it must now be laid out.
    ///
    /// `grid` is the fragment of the grid box: `fragment` itself, or a child of it
    /// when there are captions (created here).
    pub(crate) fn schedule(&mut self, tree: &mut FragmentTree, fragment: FragmentId) -> Vec<Sched> {
        let Some(t) = self.tables.get_mut(&fragment.index()) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let key = fragment.index();

        // Captions are children of the wrapper (`fragment`) when there is one.
        let mut forced_new: Vec<((usize, usize), Forced)> = Vec::new();
        let mut slot_new: Vec<((usize, usize), (usize, SlotRole))> = Vec::new();
        if !t.captions.is_empty() {
            for (i, c) in t.captions.iter().enumerate() {
                let width = (t.wrapper_inline - c.edges.margin.inline_sum()).max(Au(0));
                forced_new.push((
                    (key, i),
                    Forced {
                        honour_height: true,
                        content_inline: (width
                            - c.edges.border.inline_sum()
                            - c.edges.padding.inline_sum())
                        .max(Au(0)),
                        edges: c.edges,
                    },
                ));
                slot_new.push(((key, i), (key, SlotRole::Caption(i))));
                out.push(Sched::Real {
                    node: c.node,
                    parent: fragment,
                    slot: i,
                });
            }
        }

        // Column fragments, then groups, rows.
        for g in 0..t.groups.len() {
            let f = tree.push(Fragment::new(FragmentKind::Block, LogicalSize::ZERO));
            if let Some(fr) = tree.get_mut(f) {
                fr.node = t.groups[g].node;
                if fr.node.is_none() {
                    fr.kind = FragmentKind::AnonymousBlock;
                }
            }
            t.groups[g].frag = Some(f);
        }
        for r in 0..t.rows.len() {
            let f = tree.push(Fragment::new(FragmentKind::Block, LogicalSize::ZERO));
            if let Some(fr) = tree.get_mut(f) {
                fr.node = t.rows[r].node;
                if fr.node.is_none() {
                    fr.kind = FragmentKind::AnonymousBlock;
                }
            }
            t.rows[r].frag = Some(f);
        }
        for r in 0..t.rows.len() {
            let Some(row_frag) = t.rows[r].frag else {
                continue;
            };
            for (slot, &ci) in t.rows[r].cells.iter().enumerate() {
                let cell = &t.cells[ci];
                let end = (cell.col + cell.colspan).min(t.col_widths.len());
                let mut width: Au = t.col_widths[cell.col.min(end)..end].iter().copied().sum();
                width += t.spacing.inline * (end.saturating_sub(cell.col) as i32 - 1).max(0);
                match &cell.src {
                    CellSrc::Node(n) => {
                        let e = cell.edges;
                        forced_new.push((
                            (row_frag.index(), slot),
                            Forced {
                                honour_height: false,
                                content_inline: (width
                                    - e.border.inline_sum()
                                    - e.padding.inline_sum())
                                .max(Au(0)),
                                edges: e,
                            },
                        ));
                        slot_new.push(((row_frag.index(), slot), (key, SlotRole::Cell(ci))));
                        out.push(Sched::Real {
                            node: *n,
                            parent: row_frag,
                            slot,
                        });
                    }
                    CellSrc::Anon(nodes) => {
                        let f = tree.push(Fragment::new(
                            FragmentKind::AnonymousBlock,
                            LogicalSize::new(width, Au(0)),
                        ));
                        out.push(Sched::Anon {
                            fragment: f,
                            parent: row_frag,
                            container: cell.around.unwrap_or(t.style_node),
                            nodes: nodes.clone(),
                            width,
                        });
                        // The row's fragment list is assembled in `finish`; the
                        // anonymous cell is known by its slot in the row.
                        t.cells[ci].frag = Some(f);
                    }
                }
            }
        }
        for (k, v) in forced_new {
            self.forced.insert(k, v);
        }
        for (k, v) in slot_new {
            self.slots.insert(k, v);
        }
        out
    }

    /// The groups of the table at `fragment` that have rows and then the rows, each with the
    /// one around it, and how wide they all are.
    pub(crate) fn parts(&self, fragment: FragmentId) -> (Vec<RowPart>, Au) {
        let Some(t) = self.tables.get(&fragment.index()) else {
            return (Vec::new(), Au(0));
        };
        let gaps = i32::try_from(t.col_widths.len()).unwrap_or(0) - 1;
        let wide = t.col_widths.iter().copied().sum::<Au>() + t.spacing.inline * gaps.max(0);
        let part = |fragment: Option<FragmentId>, node, around| {
            Some(RowPart {
                fragment: fragment?,
                node,
                around,
            })
        };
        let groups = t.groups.iter().map(|g| part(g.frag, g.node, fragment));
        let rows = t.rows.iter().map(|r| {
            let group = t.groups.get(r.group).and_then(|g| g.frag);
            part(r.frag, r.node, group.unwrap_or(fragment))
        });
        (groups.chain(rows).flatten().collect(), wide)
    }

    /// Whether `fragment` is a cell, or a caption.
    pub(crate) fn is_in_table(&self, parent: FragmentId) -> bool {
        self.parts.contains(&parent.index())
    }

    /// Place everything, if `fragment` is a table.
    /// What is `away` is out of the flow, and no cell has its line from it. `minds` says
    /// whether a cell that is this tall has to be laid out again when its content box is to be
    /// that tall.
    pub(crate) fn finish(
        &mut self,
        tree: &mut FragmentTree,
        fragment: FragmentId,
        away: &dyn Fn(FragmentId) -> bool,
        minds: &dyn Fn(FragmentId, NodeId, (Au, Au)) -> bool,
    ) -> Finished {
        let Some(mut t) = self.tables.remove(&fragment.index()) else {
            return Finished::Other;
        };
        let again = t.place(tree, fragment, away, minds);
        if again.is_empty() {
            return Finished::Done;
        }
        self.tables.insert(fragment.index(), t);
        Finished::Again(again)
    }
}

/// What [`State::finish`] came to.
pub(crate) enum Finished {
    /// It is no table.
    Other,
    Done,
    /// These cells have to be laid out with this height first.
    Again(Vec<Again>),
}

/// A cell in a slot of a row, and how tall its content box is.
pub(crate) struct Again {
    pub(crate) node: NodeId,
    pub(crate) parent: FragmentId,
    pub(crate) slot: usize,
    pub(crate) height: Au,
}

fn first_baseline(
    tree: &FragmentTree,
    root: FragmentId,
    away: &dyn Fn(FragmentId) -> bool,
) -> Option<Au> {
    let mut stack = vec![(root, Au(0))];
    while let Some((id, top)) = stack.pop() {
        let f = tree.get(id)?;
        let here = if id == root {
            top
        } else if away(id) {
            continue;
        } else {
            top + f.block_offset
        };
        match f.kind {
            FragmentKind::Line => return Some(here + f.baseline),
            // A flex container's, or that of a table in the cell.
            FragmentKind::Block if id != root && f.baseline != Au(0) => {
                return Some(here + f.baseline);
            }
            FragmentKind::Block | FragmentKind::AnonymousBlock => {
                for kid in tree.children(id).iter().rev() {
                    stack.push((*kid, here));
                }
            }
            FragmentKind::Inline { .. } => {}
        }
    }
    None
}

fn shift_content(tree: &mut FragmentTree, cell: FragmentId, delta: Au) {
    if delta == Au(0) {
        return;
    }
    let kids: Vec<FragmentId> = tree.children(cell).to_vec();
    for k in kids {
        if let Some(f) = tree.get_mut(k) {
            f.block_offset += delta;
        }
    }
}

impl Table {
    #[allow(clippy::needless_range_loop)]
    fn place(
        &mut self,
        tree: &mut FragmentTree,
        fragment: FragmentId,
        away: &dyn Fn(FragmentId) -> bool,
        minds: &dyn Fn(FragmentId, NodeId, (Au, Au)) -> bool,
    ) -> Vec<Again> {
        let sp = self.spacing;
        let nrows = self.rows.len();
        let has_caption = !self.captions.is_empty();

        // Natural cell heights and baselines.
        let mut natural: Vec<Au> = vec![Au(0); self.cells.len()];
        let mut baseline: Vec<Au> = vec![Au(0); self.cells.len()];
        for (i, c) in self.cells.iter().enumerate() {
            let Some(f) = c.frag else { continue };
            let h = tree.get(f).map_or(Au(0), |f| f.size.block);
            natural[i] = h.max(c.spec_h.map_or(Au(0), |(h, _)| h));
            baseline[i] = first_baseline(tree, f, away).unwrap_or_else(|| {
                (h - c.edges.border.block_end - c.edges.padding.block_end).max(Au(0))
            });
        }
        let fresh = self.known.is_none();
        if let Some(known) = self.known.take() {
            (natural, baseline) = known;
        }

        // Row heights from rowspan-1 cells.
        let mut row_base: Vec<Au> = vec![Au(0); nrows];
        for (r, row) in self.rows.iter().enumerate() {
            let mut h = row.spec_h.unwrap_or(Au(0));
            let (mut asc, mut desc) = (Au(0), Au(0));
            for &ci in &row.cells {
                let c = &self.cells[ci];
                if c.rowspan != 1 {
                    continue;
                }
                if c.valign == VAlign::Baseline {
                    asc = asc.max(baseline[ci]);
                    desc = desc.max((natural[ci] - baseline[ci]).max(Au(0)));
                } else {
                    h = h.max(natural[ci]);
                }
            }
            row_base[r] = if row.folded { Au(0) } else { h.max(asc + desc) };
        }
        // Spanning cells: whatever they need beyond their rows is spread equally.
        for (ci, c) in self.cells.iter().enumerate() {
            if c.rowspan <= 1 {
                continue;
            }
            let end = (c.row + c.rowspan).min(nrows);
            let have: Au =
                row_base[c.row..end].iter().copied().sum::<Au>() + self.gaps(c.row..end - 1);
            if natural[ci] > have {
                let rows = self.rows.iter().take(end).skip(c.row);
                let ones: Vec<i64> = rows.map(|r| i64::from(!r.folded)).collect();
                for (k, d) in columns::split(natural[ci] - have, &ones)
                    .into_iter()
                    .enumerate()
                {
                    row_base[c.row + k] += d;
                }
            }
        }

        // The table's height: stated height and min/max-height add to the rows.
        let rows_sum: Au = row_base.iter().copied().sum();
        let spacing_total = if nrows == 0 {
            Au(0)
        } else {
            sp.block + self.gaps(0..nrows)
        };
        let frame = self.edges.border.block_sum() + self.edges.padding.block_sum();
        let base = frame + spacing_total + rows_sum;
        let outside = if self.bare { frame } else { Au(0) };
        let bounds = Bounds {
            min: self.height_bounds.min + outside,
            max: self.height_bounds.max.map(|m| m + outside),
        };
        let wanted = bounds.clamp(self.specified_height.map_or(base, |h| h + outside));
        let target = base.max(wanted);
        if target > base && nrows > 0 {
            self.share_out(&mut row_base, target - base);
        }
        for (r, row) in self.rows.iter_mut().enumerate() {
            row.height = row_base[r];
        }

        if fresh {
            let again = self.again(tree, minds);
            if !again.is_empty() {
                self.known = Some((natural, baseline));
                return again;
            }
        }

        // Positions, in the grid box's coordinates.
        let x0 = self.edges.border.inline_start + self.edges.padding.inline_start;
        let y0 = self.edges.border.block_start + self.edges.padding.block_start;
        let mut col_x: Vec<Au> = Vec::with_capacity(self.ncols + 1);
        let mut x = x0 + sp.inline;
        for w in &self.col_widths {
            col_x.push(x);
            x += *w + sp.inline;
        }
        col_x.push(x);
        let grid_w: Au = self.col_widths.iter().copied().sum::<Au>()
            + sp.inline * (self.ncols as i32 - 1).max(0);
        let grid_x = x0 + sp.inline;

        let mut row_y: Vec<Au> = vec![Au(0); nrows];
        let mut y = y0 + if nrows > 0 { sp.block } else { Au(0) };
        for r in 0..nrows {
            row_y[r] = y;
            y += self.rows[r].height + self.gaps(r..r + 1);
        }
        let rows_end = if nrows > 0 {
            y - self.gaps(nrows - 1..nrows)
        } else {
            y0
        };
        let grid_h = if nrows > 0 {
            rows_end - (y0 + sp.block)
        } else {
            Au(0)
        };

        // Groups.
        let mut group_frags: Vec<FragmentId> = Vec::new();
        for g in &self.groups {
            let Some(gf) = g.frag else { continue };
            if g.rows == 0 {
                continue;
            }
            let (first, last) = (g.first_row, g.first_row + g.rows - 1);
            let top = row_y[first];
            let bottom = row_y[last] + self.rows[last].height;
            if let Some(f) = tree.get_mut(gf) {
                f.inline_offset = grid_x;
                f.block_offset = top;
                f.size = LogicalSize::new(grid_w, bottom - top);
            }
            let mut row_frags = Vec::new();
            for r in first..=last {
                let Some(rf) = self.rows[r].frag else {
                    continue;
                };
                if let Some(f) = tree.get_mut(rf) {
                    f.inline_offset = Au(0);
                    f.block_offset = row_y[r] - top;
                    f.size = LogicalSize::new(grid_w, self.rows[r].height);
                }
                let mut cell_frags = Vec::new();
                for &ci in &self.rows[r].cells {
                    let c = &self.cells[ci];
                    let Some(cf) = c.frag else { continue };
                    let cend = (c.col + c.colspan).min(self.ncols);
                    let cw = col_x[cend] - col_x[c.col] - sp.inline;
                    let rend = (c.row + c.rowspan).min(nrows);
                    let ch: Au = (c.row..rend).map(|k| self.rows[k].height).sum::<Au>()
                        + self.gaps(c.row..rend - 1);
                    let natural_h = natural[ci].min(ch);
                    let extra = (ch - tree.get(cf).map_or(Au(0), |f| f.size.block)).max(Au(0));
                    let shift = match c.valign {
                        VAlign::Top => Au(0),
                        VAlign::Bottom => extra,
                        VAlign::Middle => extra / 2,
                        VAlign::Baseline => {
                            if c.rowspan == 1 {
                                let asc = self.rows[r]
                                    .cells
                                    .iter()
                                    .filter(|k| {
                                        self.cells[**k].rowspan == 1
                                            && self.cells[**k].valign == VAlign::Baseline
                                    })
                                    .map(|k| baseline[*k])
                                    .max()
                                    .unwrap_or(Au(0));
                                (asc - baseline[ci]).max(Au(0))
                            } else {
                                Au(0)
                            }
                        }
                    };
                    let _ = natural_h;
                    shift_content(tree, cf, shift.min(extra));
                    let empty = tree.children(cf).is_empty();
                    if let Some(f) = tree.get_mut(cf) {
                        f.inline_offset = col_x[c.col] - grid_x;
                        f.block_offset = Au(0);
                        f.size = LogicalSize::new(cw, ch);
                        if c.hide_empty && empty && !self.collapsed {
                            f.node = None;
                        }
                    }
                    cell_frags.push(cf);
                }
                tree.set_children(rf, &cell_frags);
                row_frags.push(rf);
            }
            tree.set_children(gf, &row_frags);
            group_frags.push(gf);
        }

        // Columns and column groups paint under the cells.
        let mut grid_kids: Vec<FragmentId> = Vec::new();
        let (cols_top, cols_h) = (y0 + sp.block.min(grid_h), grid_h);
        for cn in &self.col_nodes {
            if cn.count == 0 || cn.first >= self.ncols {
                continue;
            }
            let end = (cn.first + cn.count).min(self.ncols);
            let mut f = Fragment::new(
                FragmentKind::Block,
                LogicalSize::new(col_x[end] - col_x[cn.first] - sp.inline, cols_h),
            );
            f.node = Some(cn.node);
            f.inline_offset = col_x[cn.first];
            f.block_offset = cols_top;
            grid_kids.push(tree.push(f));
        }
        grid_kids.extend(group_frags);

        // Collapsed borders paint as filled rectangles over the cells.
        if let Some(b) = self.borders.take() {
            grid_kids.extend(b.fills(tree, &col_x, &row_y, &self.rows_heights(), sp));
        }

        let height = (frame + spacing_total + rows_sum).max(target);
        let grid_box = if has_caption {
            let mut f = Fragment::new(
                FragmentKind::Block,
                LogicalSize::new(self.grid_inline, height),
            );
            f.node = self.node;
            tree.push(f)
        } else {
            fragment
        };
        tree.set_children(grid_box, &grid_kids);
        // The line that a table in a line sits on is that of its first row: where the cells
        // that go by it have theirs, or else where the contents of the lowest one end (CSS 2.1
        // section 17.5.3). None is said as 0.
        let line = self.rows.first().map(|row| {
            let one = |c: &usize| self.cells[*c].rowspan == 1;
            let by_it = |c: &usize| one(c) && self.cells[*c].valign == VAlign::Baseline;
            let of = |c: &usize| {
                let e = &self.cells[*c].edges;
                (row.height - e.border.block_end - e.padding.block_end).max(Au(0))
            };
            let shared = row.cells.iter().filter(|c| by_it(c)).map(|c| baseline[*c]);
            let least = || row.cells.iter().map(of).max().unwrap_or(row.height);
            (row_y[0] + shared.max().unwrap_or_else(least)).max(crate::geom::au(1))
        });
        if let Some(f) = tree.get_mut(grid_box) {
            f.size = LogicalSize::new(self.grid_inline, height);
            f.baseline = line.unwrap_or(Au(0));
        }

        if !has_caption {
            return Vec::new();
        }
        // Captions above and below the grid box.
        let mut kids: Vec<FragmentId> = Vec::new();
        let mut y = Au(0);
        for want_top in [true, false] {
            if !want_top {
                if let Some(f) = tree.get_mut(grid_box) {
                    f.block_offset = y;
                    f.inline_offset = Au(0);
                }
                kids.push(grid_box);
                y += height;
            }
            for c in self.captions.iter().filter(|c| c.top == want_top) {
                let Some(cf) = c.frag else { continue };
                let h = tree.get(cf).map_or(Au(0), |f| f.size.block);
                y += c.edges.margin.block_start;
                if let Some(f) = tree.get_mut(cf) {
                    f.block_offset = y;
                    f.inline_offset = c.edges.margin.inline_start;
                }
                y += h + c.edges.margin.block_end;
                kids.push(cf);
            }
        }
        tree.set_children(fragment, &kids);
        let top = tree.get(grid_box).map_or(Au(0), |f| f.block_offset);
        if let Some(f) = tree.get_mut(fragment) {
            f.size = LogicalSize::new(self.wrapper_inline, y);
            f.baseline = line.map_or(Au(0), |l| top + l);
        }
        Vec::new()
    }

    /// What is between these rows and the ones after each: one that is folded away takes that
    /// with it.
    fn gaps(&self, rows: std::ops::Range<usize>) -> Au {
        let rows = self.rows.iter().take(rows.end).skip(rows.start);
        let there = rows.filter(|r| !r.folded).count();
        self.spacing.block * i32::try_from(there).unwrap_or(0)
    }

    /// The cells with something in them that is a share of their height, now that the rows
    /// are known (css-tables-3, section 3.9.2).
    fn again(
        &self,
        tree: &FragmentTree,
        minds: &dyn Fn(FragmentId, NodeId, (Au, Au)) -> bool,
    ) -> Vec<Again> {
        let mut out = Vec::new();
        for (r, row) in self.rows.iter().enumerate() {
            let Some(parent) = row.frag else { continue };
            for (slot, ci) in row.cells.iter().enumerate() {
                let Some(c) = self.cells.get(*ci) else {
                    continue;
                };
                let (CellSrc::Node(node), Some(f)) = (&c.src, c.frag) else {
                    continue;
                };
                let end = (r + c.rowspan).min(self.rows.len());
                let rows = self.rows.iter().take(end).skip(r);
                let tall: Au = rows.map(|r| r.height).sum::<Au>() + self.gaps(r..end - 1);
                let height = (tall - c.edges.block_surround()).max(Au(0));
                let had = tree.get(f).map_or(Au(0), |f| f.size.block);
                if minds(f, *node, (had, height)) {
                    out.push(Again {
                        node: *node,
                        parent,
                        slot,
                        height,
                    });
                }
            }
        }
        out
    }

    /// Give rows that are `heights` tall `extra` more between them (CSS Tables 3, "height
    /// distribution algorithm", as the other browsers have it): first to those that ask for a
    /// part of the whole, until they have it, then to those that ask for nothing, and to those
    /// that say how tall they are only where there is no other.
    fn share_out(&self, heights: &mut [Au], mut extra: Au) {
        let units = |h: Au| i64::from(h.max(Au(0)).0);
        let give = |heights: &mut [Au], much: Au, weights: &[i64]| {
            for (h, d) in heights.iter_mut().zip(columns::split(much, weights)) {
                *h += d;
            }
        };
        let whole = units(heights.iter().copied().sum::<Au>() + extra);
        let short: Vec<i64> = self
            .rows
            .iter()
            .zip(heights.iter())
            .map(|(row, h)| {
                let part = if row.folded { 0 } else { row.share };
                (whole * part / 10_000 - units(*h)).max(0)
            })
            .collect();
        let need = short.iter().sum::<i64>().min(units(extra));
        if need > 0 {
            let need = au(need as i32);
            give(heights, need, &short);
            extra -= need;
        }
        let says = |row: &super::Row| {
            let cell = |ci: &usize| {
                let c = &self.cells[*ci];
                c.rowspan == 1 && c.spec_h.is_some()
            };
            row.spec_h.is_some() || row.cells.iter().any(cell)
        };
        let weights = |of: &dyn Fn(&super::Row, i64) -> i64| -> Vec<i64> {
            let all = self.rows.iter().zip(heights.iter());
            all.map(|(row, h)| if row.folded { 0 } else { of(row, units(*h)) })
                .collect()
        };
        let choices = [
            weights(&|row, h| if says(row) { 0 } else { h }),
            weights(&|row, h| i64::from(h == 0 && !says(row))),
            weights(&|_, h| h),
            weights(&|_, _| 1),
        ];
        if let Some(weights) = choices.iter().find(|w| w.iter().any(|w| *w > 0)) {
            give(heights, extra, weights);
        }
    }

    fn rows_heights(&self) -> Vec<Au> {
        self.rows.iter().map(|r| r.height).collect()
    }
}
