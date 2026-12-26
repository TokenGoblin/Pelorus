//! `Range` (DOM, "live ranges"). Script counts text in UTF-16 units and the arena in
//! bytes: they are changed into each other here, and nowhere else.

use px_dom::{BoundaryPoint, Node, NodeData, NodeId, Position, RangeId};

use super::host::{self, AbstractRange, NodeRange, Range, rt};
use super::node::{bytes, length, units};
use super::things::Thing;
use super::{H, Page, R, dom, from_key, key, on, refused};

fn wrong_offset<T>() -> R<T> {
    dom("IndexSizeError", "the offset is after the end of the node")
}

impl Page {
    pub fn new_range(&mut self, at: NodeId) -> R<H<Range>> {
        let p = BoundaryPoint::new(at, 0);
        self.range_between(p, p)
    }

    pub(super) fn range_between(
        &mut self,
        start: BoundaryPoint,
        end: BoundaryPoint,
    ) -> R<H<Range>> {
        let id = self.arena.borrow_mut().new_range(start, end);
        Ok(from_key(
            self.things.add(Thing::Range(id.map_err(refused)?)),
        ))
    }

    fn still<T>(&self, h: H<T>) -> Option<[(NodeId, u32); 2]> {
        match self.things.get(key(h)) {
            Some(Thing::Still(ends)) => Some(*ends),
            _ => None,
        }
    }

    fn range_id<T>(&self, h: H<T>) -> R<RangeId> {
        match self.things.get(key(h)) {
            Some(Thing::Range(id)) => Ok(*id),
            _ => Err(rt::HostError::Stale),
        }
    }

    pub(super) fn ends<T>(&self, h: H<T>) -> R<(BoundaryPoint, BoundaryPoint)> {
        let id = self.range_id(h)?;
        let r = self.arena.borrow().range(id);
        r.map(|r| (r.start, r.end)).ok_or(rt::HostError::Stale)
    }

    fn set_ends<T>(&mut self, h: H<T>, start: BoundaryPoint, end: BoundaryPoint) -> R<()> {
        let id = self.range_id(h)?;
        if self.arena.borrow_mut().set_range(id, start, end) {
            Ok(())
        } else {
            wrong_offset()
        }
    }

    /// The point script means.
    pub(super) fn point(&self, node: H<host::Node>, offset: u32) -> R<BoundaryPoint> {
        let id = self.node(node)?;
        let offset = offset as usize;
        let doctype = |n: &Node| matches!(n.data(), NodeData::Doctype { .. });
        if self.look(id, doctype)? {
            return dom("InvalidNodeTypeError", "a doctype has no inside");
        }
        let text = self.look(id, |n| {
            n.characters()
                .map(|t| (offset <= units(t, t.len()), bytes(t, offset)))
        })?;
        match text {
            Some((true, at)) => Ok(BoundaryPoint::new(id, at)),
            None if offset <= self.children_of(id).len() => Ok(BoundaryPoint::new(id, offset)),
            _ => wrong_offset(),
        }
    }

    /// A point's offset as script counts it.
    pub(super) fn told(&self, p: BoundaryPoint) -> R<u32> {
        self.look(p.node(), |n| {
            length(match n.characters() {
                Some(t) => units(t, p.offset()),
                None => p.offset(),
            })
        })
    }

    /// The point before a node, `after` it by so many.
    fn beside(&self, node: H<host::Node>, after: usize) -> R<BoundaryPoint> {
        let id = self.node(node)?;
        let Some(parent) = self.parent_of(id) else {
            return dom("InvalidNodeTypeError", "the node is in nothing");
        };
        let index = self.children_of(parent).iter().position(|c| *c == id);
        Ok(BoundaryPoint::new(parent, index.unwrap_or(0) + after))
    }

    fn move_end(&mut self, this: H<Range>, to: BoundaryPoint, is_start: bool) -> R<()> {
        let (start, end) = self.ends(this)?;
        let other = if is_start { end } else { start };
        let order = self.arena.borrow().compare_boundaries(to, other);
        let past = if is_start {
            Position::After
        } else {
            Position::Before
        };
        // One that is past the other, or in another tree, takes it along.
        let other = if order.is_none() || order == Some(past) {
            to
        } else {
            other
        };
        if is_start {
            self.set_ends(this, to, other)
        } else {
            self.set_ends(this, other, to)
        }
    }

    pub(super) fn common(&self, a: NodeId, b: NodeId) -> NodeId {
        let mut at = a;
        while !self.is_in(b, at) {
            match self.parent_of(at) {
                Some(p) => at = p,
                None => break,
            }
        }
        at
    }

    fn end_of(&self, id: NodeId) -> usize {
        let text = self.look(id, |n| n.characters().map(str::len));
        match text {
            Ok(Some(n)) => n,
            _ => self.children_of(id).len(),
        }
    }

    fn is_text(&self, id: NodeId) -> bool {
        self.look(id, |n| n.characters().is_some()).unwrap_or(false)
    }

    /// A copy of a text node, with a part of the text.
    fn part_of(&mut self, id: NodeId, from: usize, to: usize) -> R<NodeId> {
        let copy = self.arena.borrow_mut().clone_node(id, &mut Vec::new());
        let copy = copy.map_err(refused)?;
        let part = self.look(id, |n| {
            let t = n.characters().unwrap_or_default();
            t.get(from..to).unwrap_or_default().to_owned()
        })?;
        self.arena
            .borrow_mut()
            .set_text(copy, &part)
            .map_err(refused)?;
        Ok(copy)
    }

    fn cut(&mut self, id: NodeId, from: usize, to: usize) -> R<()> {
        let (from, to) = self.look(id, |n| {
            let t = n.characters().unwrap_or_default();
            (units(t, from), units(t, to))
        })?;
        self.replace_data(id, length(from), length(to.saturating_sub(from)), "")
    }

    /// What is between two points, taken out of the page when `take`, copied into a
    /// fragment when `keep`. Goes down the two edges with a list of what is left to do.
    pub(super) fn contents(
        &mut self,
        start: BoundaryPoint,
        end: BoundaryPoint,
        take: bool,
        keep: bool,
    ) -> R<NodeId> {
        let out = self.new_fragment()?;
        let mut left = vec![(start, end, out)];
        while let Some((start, end, into)) = left.pop() {
            if start == end {
                continue;
            }
            if start.node() == end.node() && self.is_text(start.node()) {
                if keep {
                    let part = self.part_of(start.node(), start.offset(), end.offset())?;
                    self.insert(into, part, None)?;
                }
                if take {
                    self.cut(start.node(), start.offset(), end.offset())?;
                }
                continue;
            }
            let top = self.common(start.node(), end.node());
            let children = self.children_of(top);
            // The child of `top` that a point is in, or where it is among them.
            let place = |p: BoundaryPoint| {
                if p.node() == top {
                    return (None, p.offset());
                }
                let at = children.iter().position(|c| self.is_in(p.node(), *c));
                (at.and_then(|i| children.get(i).copied()), at.unwrap_or(0))
            };
            let (first, from) = place(start);
            let (last, to) = place(end);
            let from = if first.is_some() { from + 1 } else { from };
            let whole: Vec<NodeId> = children
                .get(from..to.max(from))
                .unwrap_or_default()
                .to_vec();
            let doctype = |n: &Node| matches!(n.data(), NodeData::Doctype { .. });
            for w in &whole {
                if self.look(*w, doctype)? {
                    return dom("HierarchyRequestError", "a doctype cannot be taken along");
                }
            }
            if let Some(f) = first {
                let edge = BoundaryPoint::new(f, self.end_of(f));
                let inner = self.edge(f, start, edge, into, take, keep)?;
                left.extend(inner);
            }
            for w in whole {
                if take && keep {
                    self.insert(into, w, None)?;
                } else if take {
                    self.take_out(w, true)?;
                } else if keep {
                    let copy = self.arena.borrow_mut().clone_subtree(w).map_err(refused)?;
                    self.insert(into, copy, None)?;
                }
            }
            if let Some(l) = last {
                let edge = BoundaryPoint::new(l, 0);
                let inner = self.edge(l, edge, end, into, take, keep)?;
                left.extend(inner);
            }
        }
        Ok(out)
    }

    /// One of the two children a range is only partly in.
    fn edge(
        &mut self,
        child: NodeId,
        start: BoundaryPoint,
        end: BoundaryPoint,
        into: NodeId,
        take: bool,
        keep: bool,
    ) -> R<Option<(BoundaryPoint, BoundaryPoint, NodeId)>> {
        if self.is_text(child) {
            if keep {
                let part = self.part_of(child, start.offset(), end.offset())?;
                self.insert(into, part, None)?;
            }
            if take {
                self.cut(child, start.offset(), end.offset())?;
            }
            return Ok(None);
        }
        let copy = if keep {
            let copy = self.arena.borrow_mut().clone_node(child, &mut Vec::new());
            let copy = copy.map_err(refused)?;
            self.insert(into, copy, None)?;
            copy
        } else {
            into
        };
        Ok(Some((start, end, copy)))
    }

    /// Where a range is to be once what is in it is gone.
    fn after_taking(&self, start: BoundaryPoint, end: BoundaryPoint) -> BoundaryPoint {
        if self.is_in(end.node(), start.node()) {
            return start;
        }
        let mut at = start.node();
        while let Some(p) = self.parent_of(at) {
            if self.is_in(end.node(), p) {
                let index = self.children_of(p).iter().position(|c| *c == at);
                return BoundaryPoint::new(p, index.unwrap_or(0) + 1);
            }
            at = p;
        }
        start
    }

    fn take(&mut self, this: H<Range>, keep: bool) -> R<NodeId> {
        let (start, end) = self.ends(this)?;
        let to = self.after_taking(start, end);
        let out = self.contents(start, end, true, keep)?;
        self.set_ends(this, to, to)?;
        Ok(out)
    }
}

impl host::AbstractRangeHost for Page {
    fn start_offset(&mut self, this: H<AbstractRange>) -> R<u32> {
        if let Some([start, _]) = self.still(this) {
            return Ok(start.1);
        }
        let (start, _) = self.ends(this)?;
        self.told(start)
    }

    fn end_offset(&mut self, this: H<AbstractRange>) -> R<u32> {
        if let Some([_, end]) = self.still(this) {
            return Ok(end.1);
        }
        let (_, end) = self.ends(this)?;
        self.told(end)
    }

    fn collapsed(&mut self, this: H<AbstractRange>) -> R<bool> {
        if let Some([start, end]) = self.still(this) {
            return Ok(start == end);
        }
        let (start, end) = self.ends(this)?;
        Ok(start == end)
    }
}

impl host::NodeRangeHost for Page {
    fn start_container(&mut self, this: H<NodeRange>) -> R<H<host::Node>> {
        Ok(on(match self.still(this) {
            Some([start, _]) => start.0,
            None => self.ends(this)?.0.node(),
        }))
    }

    fn end_container(&mut self, this: H<NodeRange>) -> R<H<host::Node>> {
        Ok(on(match self.still(this) {
            Some([_, end]) => end.0,
            None => self.ends(this)?.1.node(),
        }))
    }
}

impl host::StaticRangeHost for Page {
    fn construct(&mut self, init: host::StaticRangeInit) -> R<H<host::StaticRange>> {
        let of = |p: &Page, node, offset| {
            let id = p.node(node)?;
            let is = |n: &Node| matches!(n.data(), NodeData::Doctype { .. });
            match p.look(id, is)? {
                true => dom("InvalidNodeTypeError", "that has no inside"),
                false => Ok((id, offset)),
            }
        };
        let ends = [
            of(self, init.start_container, init.start_offset)?,
            of(self, init.end_container, init.end_offset)?,
        ];
        Ok(from_key(self.things.add(Thing::Still(ends))))
    }
}

/// Where text is at a point of the window.
impl Page {
    pub(super) fn caret_seen(&mut self, x: f64, y: f64) -> R<Option<(NodeId, u32)>> {
        if !self.is_in_sight(x, y) {
            return Ok(None);
        }
        let Some((node, offset)) = self.outside.text_at_point(x, y) else {
            return Ok(None);
        };
        // What is inside of another tree is its host, for the page.
        let document = self.document_node();
        let seen = self.retarget(node, document);
        if seen != node {
            return Ok(Some((seen, 0)));
        }
        Ok(Some((node, self.told(BoundaryPoint::new(node, offset))?)))
    }

    fn caret(&self, this: H<host::CaretPosition>) -> R<(NodeId, u32)> {
        match self.things.get(key(this)) {
            Some(Thing::Caret(node, offset)) => Ok((*node, *offset)),
            _ => Err(rt::HostError::Stale),
        }
    }
}

impl host::CaretPositionHost for Page {
    fn offset_node(&mut self, this: H<host::CaretPosition>) -> R<H<host::Node>> {
        Ok(on(self.caret(this)?.0))
    }

    fn offset(&mut self, this: H<host::CaretPosition>) -> R<u32> {
        Ok(self.caret(this)?.1)
    }

    fn get_client_rect(&mut self, this: H<host::CaretPosition>) -> R<Option<H<host::DOMRect>>> {
        let (node, offset) = self.caret(this)?;
        let at = self.point(on(node), offset)?;
        let range = self.range_between(at, at)?;
        let rect = host::RangeHost::get_bounding_client_rect(self, range);
        if let Some(Thing::Range(id)) = self.things.remove(key(range)) {
            self.arena.borrow_mut().drop_range(id);
        }
        rect.map(Some)
    }
}

impl host::RangeHost for Page {
    fn construct(&mut self) -> R<H<Range>> {
        let document = self.document_node();
        self.new_range(document)
    }

    fn common_ancestor_container(&mut self, this: H<Range>) -> R<H<host::Node>> {
        let (start, end) = self.ends(this)?;
        Ok(on(self.common(start.node(), end.node())))
    }

    fn stringifier(&mut self, this: H<Range>) -> R<String> {
        let (start, end) = self.ends(this)?;
        let arena = self.arena.borrow();
        let text = |id: NodeId| arena.get(id).and_then(Node::text).map(|t| &**t);
        if start.node() == end.node()
            && let Some(t) = text(start.node())
        {
            let part = t.get(start.offset()..end.offset());
            return Ok(part.unwrap_or_default().to_owned());
        }
        let mut out = String::new();
        let top = self.common(start.node(), end.node());
        for id in arena.descendants(top) {
            let Some(t) = text(id) else {
                continue;
            };
            let from = if id == start.node() {
                start.offset()
            } else {
                0
            };
            let to = if id == end.node() {
                end.offset()
            } else {
                t.len()
            };
            let first = arena.compare_boundaries(BoundaryPoint::new(id, from), start);
            let last = arena.compare_boundaries(BoundaryPoint::new(id, to), end);
            if first != Some(Position::Before) && last != Some(Position::After) {
                out.push_str(t.get(from..to).unwrap_or_default());
            }
        }
        Ok(out)
    }

    fn set_start(&mut self, this: H<Range>, node: H<host::Node>, offset: u32) -> R<()> {
        let p = self.point(node, offset)?;
        self.move_end(this, p, true)
    }

    fn set_end(&mut self, this: H<Range>, node: H<host::Node>, offset: u32) -> R<()> {
        let p = self.point(node, offset)?;
        self.move_end(this, p, false)
    }

    fn set_start_before(&mut self, this: H<Range>, node: H<host::Node>) -> R<()> {
        let p = self.beside(node, 0)?;
        self.move_end(this, p, true)
    }

    fn set_start_after(&mut self, this: H<Range>, node: H<host::Node>) -> R<()> {
        let p = self.beside(node, 1)?;
        self.move_end(this, p, true)
    }

    fn set_end_before(&mut self, this: H<Range>, node: H<host::Node>) -> R<()> {
        let p = self.beside(node, 0)?;
        self.move_end(this, p, false)
    }

    fn set_end_after(&mut self, this: H<Range>, node: H<host::Node>) -> R<()> {
        let p = self.beside(node, 1)?;
        self.move_end(this, p, false)
    }

    fn collapse(&mut self, this: H<Range>, to_start: bool) -> R<()> {
        let (start, end) = self.ends(this)?;
        let p = if to_start { start } else { end };
        self.set_ends(this, p, p)
    }

    fn select_node(&mut self, this: H<Range>, node: H<host::Node>) -> R<()> {
        let (start, end) = (self.beside(node, 0)?, self.beside(node, 1)?);
        self.set_ends(this, start, end)
    }

    fn select_node_contents(&mut self, this: H<Range>, node: H<host::Node>) -> R<()> {
        let start = self.point(node, 0)?;
        let end = BoundaryPoint::new(start.node(), self.end_of(start.node()));
        self.set_ends(this, start, end)
    }

    fn compare_boundary_points(&mut self, this: H<Range>, how: u16, source: H<Range>) -> R<i16> {
        let (own, other) = (self.ends(this)?, self.ends(source)?);
        let (a, b) = match how {
            Range::START_TO_START => (own.0, other.0),
            Range::START_TO_END => (own.1, other.0),
            Range::END_TO_END => (own.1, other.1),
            Range::END_TO_START => (own.0, other.1),
            _ => return dom("NotSupportedError", "that is no way to compare"),
        };
        match self.arena.borrow().compare_boundaries(a, b) {
            Some(p) => Ok(sign(p)),
            None => dom("WrongDocumentError", "the ranges are in different trees"),
        }
    }

    fn delete_contents(&mut self, this: H<Range>) -> R<()> {
        self.take(this, false).map(|_| ())
    }

    fn extract_contents(&mut self, this: H<Range>) -> R<H<host::DocumentFragment>> {
        Ok(on(self.take(this, true)?))
    }

    fn clone_contents(&mut self, this: H<Range>) -> R<H<host::DocumentFragment>> {
        let (start, end) = self.ends(this)?;
        Ok(on(self.contents(start, end, false, true)?))
    }

    fn insert_node(&mut self, this: H<Range>, node: H<host::Node>) -> R<()> {
        let new = self.node(node)?;
        let (start, end) = self.ends(this)?;
        let at = start.node();
        let is_text = self.look(at, |n| n.text().is_some())?;
        if at == new || (self.is_text(at) && !is_text) || (is_text && self.parent_of(at).is_none())
        {
            return dom("HierarchyRequestError", "the node cannot be put there");
        }
        let (parent, mut before) = if is_text {
            let offset = self.told(start)?;
            let second = host::TextHost::split_text(self, on(at), offset)?;
            let parent = self.parent_of(at).unwrap_or(at);
            (parent, Some(self.node(second)?))
        } else {
            (at, self.children_of(at).get(start.offset()).copied())
        };
        if before == Some(new) {
            before = self.look(new, Node::next_sibling)?;
        }
        let several = if self.is_fragment(new) {
            self.children_of(new).len()
        } else {
            1
        };
        self.insert(parent, new, before)?;
        if start == end {
            // It was empty, and holds what was put in it now.
            let index = match before {
                Some(b) => self.children_of(parent).iter().position(|c| *c == b),
                None => None,
            };
            let last = index.unwrap_or_else(|| self.children_of(parent).len());
            let (start, _) = self.ends(this)?;
            let first = BoundaryPoint::new(parent, last.saturating_sub(several));
            let start = if is_text { start } else { first };
            self.set_ends(this, start, BoundaryPoint::new(parent, last))?;
        }
        Ok(())
    }

    fn surround_contents(&mut self, this: H<Range>, parent: H<host::Node>) -> R<()> {
        let (start, end) = self.ends(this)?;
        let around = self.node(parent)?;
        let top = self.common(start.node(), end.node());
        // A node that is not text and only partly in it cannot be cut in two.
        let mut edges = [start.node(), end.node()].into_iter();
        let partly = edges.any(|e| {
            let at = if self.is_text(e) {
                self.parent_of(e)
            } else {
                Some(e)
            };
            at.is_some_and(|at| at != top) && e != top
        });
        if partly {
            return dom("InvalidStateError", "a node is only partly in the range");
        }
        if self.look(around, |n| !n.is_element())? {
            return dom("InvalidNodeTypeError", "nothing can be put in that");
        }
        let inside = self.take(this, true)?;
        self.replace_all(around, None)?;
        self.insert_node(this, parent)?;
        self.insert(around, inside, None)?;
        self.select_node(this, parent)
    }

    fn clone_range(&mut self, this: H<Range>) -> R<H<Range>> {
        let (start, end) = self.ends(this)?;
        self.range_between(start, end)
    }

    fn detach(&mut self, _: H<Range>) -> R<()> {
        Ok(())
    }

    fn is_point_in_range(&mut self, this: H<Range>, node: H<host::Node>, offset: u32) -> R<bool> {
        let id = self.node(node)?;
        let (start, _) = self.ends(this)?;
        if self.common(id, start.node()) != self.common(start.node(), id) {
            return Ok(false);
        }
        Ok(self.compare_point(this, node, offset)? == 0)
    }

    fn compare_point(&mut self, this: H<Range>, node: H<host::Node>, offset: u32) -> R<i16> {
        let p = self.point(node, offset)?;
        let (start, end) = self.ends(this)?;
        let arena = self.arena.borrow();
        match (
            arena.compare_boundaries(p, start),
            arena.compare_boundaries(p, end),
        ) {
            (Some(Position::Before), _) => Ok(-1),
            (_, Some(Position::After)) => Ok(1),
            (Some(_), Some(_)) => Ok(0),
            _ => dom("WrongDocumentError", "the node is in another tree"),
        }
    }

    fn intersects_node(&mut self, this: H<Range>, node: H<host::Node>) -> R<bool> {
        let id = self.node(node)?;
        let (start, end) = self.ends(this)?;
        let arena = self.arena.borrow();
        let root = |id: NodeId| arena.ancestors(id).last().unwrap_or(id);
        if root(id) != root(start.node()) {
            return Ok(false);
        }
        if self.parent_of(id).is_none() {
            return Ok(true);
        }
        let (before, after) = (self.beside(node, 0)?, self.beside(node, 1)?);
        Ok(
            arena.compare_boundaries(before, end) == Some(Position::Before)
                && arena.compare_boundaries(after, start) == Some(Position::After),
        )
    }

    fn get_client_rects(&mut self, this: H<Range>) -> R<H<host::DOMRectList>> {
        let rects = self.rects(this)?;
        Ok(from_key(self.things.add(Thing::Rects(rects))))
    }

    fn get_bounding_client_rect(&mut self, this: H<Range>) -> R<H<host::DOMRect>> {
        let rects = self.rects(this)?;
        let around = rects.into_iter().reduce(|[x, y, w, h], [x2, y2, w2, h2]| {
            let (left, top) = (x.min(x2), y.min(y2));
            let (right, bottom) = ((x + w).max(x2 + w2), (y + h).max(y2 + h2));
            [left, top, right - left, bottom - top]
        });
        Ok(self.rect(around.unwrap_or_default()))
    }

    fn create_contextual_fragment(
        &mut self,
        this: H<Range>,
        text: String,
    ) -> R<H<host::DocumentFragment>> {
        let (start, _) = self.ends(this)?;
        let near = self.element_from(Some(start.node()), Node::parent);
        let context = match near.filter(|n| !self.is_html(*n, "html")) {
            Some(n) => n,
            None => self.new_html("body")?,
        };
        let made = self.fragment_of(context, &text)?;
        // This is the one way to have scripts out of text: they run once they are in the page.
        let scripts: Vec<NodeId> = {
            let arena = self.arena.borrow();
            let is = |n: &NodeId| arena.get(*n).is_some_and(|n| n.is_html("script"));
            arena.descendants(made).filter(is).collect()
        };
        for id in scripts {
            self.arena.borrow_mut().renew_script(id);
            self.eager.insert(id);
        }
        Ok(on(made))
    }
}

impl Page {
    /// The boxes of what is in a range: those of the elements that are in it whole, and
    /// where the text of others is that is in it (CSSOM View, "Extensions to the Range
    /// Interface").
    fn rects(&mut self, this: H<Range>) -> R<Vec<[f64; 4]>> {
        let (start, end) = self.ends(this)?;
        if start == end {
            return Ok(match self.is_text(start.node()) {
                true => {
                    let at = start.offset();
                    self.outside.text_rects(start.node(), at, at)
                }
                false => Vec::new(),
            });
        }
        let top = self.common(start.node(), end.node());
        // An element whole, or a text from here to there.
        let mut all: Vec<(NodeId, Option<(usize, usize)>)> = Vec::new();
        {
            let arena = self.arena.borrow();
            let is = |a, b, want| arena.compare_boundaries(a, b) == Some(want);
            let mut next = vec![top];
            while let Some(id) = next.pop() {
                let Some(node) = arena.get(id) else { continue };
                if let Some(text) = node.text() {
                    let from = match id == start.node() {
                        true => start.offset(),
                        false => 0,
                    };
                    let to = match id == end.node() {
                        true => end.offset(),
                        false => text.len(),
                    };
                    let (first, last) = (BoundaryPoint::new(id, from), BoundaryPoint::new(id, to));
                    let before = is(last, start, Position::Before);
                    if from < to && !before && !is(first, end, Position::After) {
                        all.push((id, Some((from, to))));
                    }
                    continue;
                }
                let kids = arena.children(id).unwrap_or_default();
                let (first, last) = (
                    BoundaryPoint::new(id, 0),
                    BoundaryPoint::new(id, kids.len()),
                );
                if is(last, start, Position::Before) || is(first, end, Position::After) {
                    continue;
                }
                let whole = !is(first, start, Position::Before) && !is(last, end, Position::After);
                // One that holds an end of the range is not in it whole.
                let holds = [start, end].iter().any(|p| p.node() == id);
                if whole && !holds && id != top && node.element_name().is_some() {
                    all.push((id, None));
                    continue;
                }
                next.extend(kids.iter().rev());
            }
        }
        let mut out = Vec::new();
        for (id, text) in all {
            match text {
                Some((from, to)) => out.extend(self.outside.text_rects(id, from, to)),
                None => out.extend(self.boxed(id).map(|b| b.placed)),
            }
        }
        Ok(out)
    }
}

fn sign(p: Position) -> i16 {
    match p {
        Position::Before => -1,
        Position::Equal => 0,
        Position::After => 1,
    }
}
