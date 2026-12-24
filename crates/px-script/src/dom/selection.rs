//! `getSelection()` (the Selection API): what script has selected of the page's text.
//!
//! What the reader selects with the mouse is not told here yet, so to a page nothing is
//! selected until it selects something itself. In a text that is edited in place both are
//! one ([`super::write`]).

use px_dom::{BoundaryPoint, NodeId, Position, RangeId};

use super::host::{self, Range, Selection, rt};
use super::write::Stride;
use super::{Ask, H, Page, R, dom, on};

/// A selection: a range of its own, and whether it was made from its end to its start.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Selected {
    range: RangeId,
    backward: bool,
}

impl Page {
    pub(super) fn selected_ends(&self) -> Option<(BoundaryPoint, BoundaryPoint, bool)> {
        let s = self.selected?;
        let r = self.arena.borrow().range(s.range)?;
        // One whose nodes have left the page selects nothing.
        let here = self.is_shown(r.start.node());
        here.then_some((r.start, r.end, s.backward))
    }

    /// Where it was begun, and where it goes to.
    pub(super) fn anchor_and_focus(&self) -> Option<(BoundaryPoint, BoundaryPoint)> {
        let (start, end, backward) = self.selected_ends()?;
        Some(if backward { (end, start) } else { (start, end) })
    }

    fn select_nothing(&mut self) {
        if let Some(s) = self.selected.take() {
            self.arena.borrow_mut().drop_range(s.range);
            self.tell_selected();
        }
    }

    /// Select from one point to another. Points that are not in the page change nothing.
    pub(super) fn select_from(&mut self, anchor: BoundaryPoint, focus: BoundaryPoint) -> R<()> {
        if !self.is_shown(anchor.node()) || !self.is_shown(focus.node()) {
            return Ok(());
        }
        let order = self.arena.borrow().compare_boundaries(focus, anchor);
        let Some(order) = order else {
            return Ok(());
        };
        let backward = order == Position::Before;
        let (start, end) = if backward {
            (focus, anchor)
        } else {
            (anchor, focus)
        };
        let range = self.arena.borrow_mut().new_range(start, end);
        let range = range.map_err(super::refused)?;
        if let Some(old) = self.selected.replace(Selected { range, backward }) {
            self.arena.borrow_mut().drop_range(old.range);
        }
        self.tell_selected();
        Ok(())
    }

    fn tell_selected(&mut self) {
        let node = self.document_node();
        self.ask(Ask::Fire {
            node,
            event: "selectionchange",
        });
    }

    fn end_told(
        &self,
        which: fn((BoundaryPoint, BoundaryPoint)) -> BoundaryPoint,
    ) -> R<(Option<NodeId>, u32)> {
        match self.anchor_and_focus().map(which) {
            Some(p) => Ok((Some(p.node()), self.told(p)?)),
            None => Ok((None, 0)),
        }
    }

    fn collapse_at(&mut self, start: bool) -> R<()> {
        let Some((s, e, _)) = self.selected_ends() else {
            return dom("InvalidStateError", "nothing is selected");
        };
        let at = if start { s } else { e };
        self.select_from(at, at)
    }
}

impl host::SelectionHost for Page {
    fn anchor_node(&mut self, _: H<Selection>) -> R<Option<H<host::Node>>> {
        Ok(self.end_told(|e| e.0)?.0.map(on))
    }

    fn anchor_offset(&mut self, _: H<Selection>) -> R<u32> {
        Ok(self.end_told(|e| e.0)?.1)
    }

    fn focus_node(&mut self, _: H<Selection>) -> R<Option<H<host::Node>>> {
        Ok(self.end_told(|e| e.1)?.0.map(on))
    }

    fn focus_offset(&mut self, _: H<Selection>) -> R<u32> {
        Ok(self.end_told(|e| e.1)?.1)
    }

    fn is_collapsed(&mut self, _: H<Selection>) -> R<bool> {
        Ok(self.selected_ends().is_none_or(|(s, e, _)| s == e))
    }

    fn range_count(&mut self, _: H<Selection>) -> R<u32> {
        Ok(u32::from(self.selected_ends().is_some()))
    }

    fn r#type(&mut self, _: H<Selection>) -> R<String> {
        Ok(match self.selected_ends() {
            None => "None",
            Some((s, e, _)) if s == e => "Caret",
            Some(_) => "Range",
        }
        .to_owned())
    }

    fn direction(&mut self, _: H<Selection>) -> R<String> {
        Ok(match self.selected_ends() {
            Some((s, e, backward)) if s != e => {
                if backward {
                    "backward"
                } else {
                    "forward"
                }
            }
            _ => "none",
        }
        .to_owned())
    }

    fn get_range_at(&mut self, _: H<Selection>, index: u32) -> R<H<Range>> {
        match self.selected_ends().filter(|_| index == 0) {
            Some((start, end, _)) => self.range_between(start, end),
            None => dom("IndexSizeError", "nothing is selected there"),
        }
    }

    fn add_range(&mut self, _: H<Selection>, range: H<Range>) -> R<()> {
        let (start, end) = self.ends(range)?;
        // There is one at most, and the first stays.
        if self.selected_ends().is_some() {
            return Ok(());
        }
        self.select_from(start, end)
    }

    fn remove_range(&mut self, _: H<Selection>, range: H<Range>) -> R<()> {
        let ends = self.ends(range)?;
        if self.selected_ends().is_some_and(|(s, e, _)| (s, e) == ends) {
            self.select_nothing();
            return Ok(());
        }
        dom("NotFoundError", "it is not what is selected")
    }

    fn remove_all_ranges(&mut self, _: H<Selection>) -> R<()> {
        self.select_nothing();
        Ok(())
    }

    fn empty(&mut self, _: H<Selection>) -> R<()> {
        self.select_nothing();
        Ok(())
    }

    fn collapse(&mut self, _: H<Selection>, node: Option<H<host::Node>>, offset: u32) -> R<()> {
        let Some(node) = node else {
            self.select_nothing();
            return Ok(());
        };
        let at = self.point(node, offset)?;
        self.select_from(at, at)
    }

    fn set_position(
        &mut self,
        this: H<Selection>,
        node: Option<H<host::Node>>,
        offset: u32,
    ) -> R<()> {
        self.collapse(this, node, offset)
    }

    fn collapse_to_start(&mut self, _: H<Selection>) -> R<()> {
        self.collapse_at(true)
    }

    fn collapse_to_end(&mut self, _: H<Selection>) -> R<()> {
        self.collapse_at(false)
    }

    fn extend(&mut self, _: H<Selection>, node: H<host::Node>, offset: u32) -> R<()> {
        let to = self.point(node, offset)?;
        let Some((anchor, _)) = self.anchor_and_focus() else {
            return dom("InvalidStateError", "nothing is selected");
        };
        self.select_from(anchor, to)
    }

    fn set_base_and_extent(
        &mut self,
        _: H<Selection>,
        anchor: H<host::Node>,
        anchor_offset: u32,
        focus: H<host::Node>,
        focus_offset: u32,
    ) -> R<()> {
        let anchor = self.point(anchor, anchor_offset)?;
        let focus = self.point(focus, focus_offset)?;
        self.select_from(anchor, focus)
    }

    fn select_all_children(&mut self, _: H<Selection>, node: H<host::Node>) -> R<()> {
        let id = self.node(node)?;
        let end = BoundaryPoint::new(id, self.children_of(id).len());
        self.select_from(BoundaryPoint::new(id, 0), end)
    }

    fn modify(
        &mut self,
        _: H<Selection>,
        alter: Option<String>,
        direction: Option<String>,
        granularity: Option<String>,
    ) -> R<()> {
        let is = |s: &Option<String>, all: &[&str]| {
            let s = s.as_deref().unwrap_or_default();
            all.iter().any(|a| a.eq_ignore_ascii_case(s))
        };
        let back = is(&direction, &["backward", "left"]);
        let by = match granularity
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str()
        {
            "character" => Stride::Letter,
            "word" => Stride::Word,
            "line" => Stride::Line,
            "lineboundary" => Stride::LineEdge,
            "documentboundary" => Stride::All,
            _ => return Ok(()),
        };
        let extend = is(&alter, &["extend"]);
        if !extend && !is(&alter, &["move"]) || !back && !is(&direction, &["forward", "right"]) {
            return Ok(());
        }
        let Some((anchor, _)) = self.anchor_and_focus() else {
            return Ok(());
        };
        match self.caret_beyond(by, back) {
            Some(to) => self.select_from(if extend { anchor } else { to }, to),
            None => Ok(()),
        }
    }

    fn delete_from_document(&mut self, _: H<Selection>) -> R<()> {
        let Some((start, end, _)) = self.selected_ends() else {
            return Ok(());
        };
        let range = self.range_between(start, end)?;
        host::RangeHost::delete_contents(self, range)
    }

    fn contains_node(&mut self, _: H<Selection>, node: H<host::Node>, partly: bool) -> R<bool> {
        let id = self.node(node)?;
        let Some((start, end, _)) = self.selected_ends() else {
            return Ok(false);
        };
        let Some(parent) = self.parent_of(id) else {
            return Ok(false);
        };
        let index = self.children_of(parent).iter().position(|c| *c == id);
        let index = index.unwrap_or(0);
        let (from, to) = (
            BoundaryPoint::new(parent, index),
            BoundaryPoint::new(parent, index + 1),
        );
        let arena = self.arena.borrow();
        let before = |a, b| arena.compare_boundaries(a, b) == Some(Position::Before);
        Ok(if partly {
            before(from, end) && before(start, to)
        } else {
            !before(from, start) && !before(end, to)
        })
    }

    fn stringifier(&mut self, _: H<Selection>) -> R<String> {
        let Some((start, end, _)) = self.selected_ends() else {
            return Ok(String::new());
        };
        let range = self.range_between(start, end)?;
        host::RangeHost::stringifier(self, range)
    }
}

impl host::BarPropHost for Page {
    fn visible(&mut self, _: H<host::BarProp>) -> R<bool> {
        Ok(true)
    }
}

// No plugin runs here, and none is named (HTML, "PDF viewing support").

impl host::PluginArrayHost for Page {
    fn length(&mut self, _: H<host::PluginArray>) -> R<u32> {
        Ok(0)
    }

    fn refresh(&mut self, _: H<host::PluginArray>) -> R<()> {
        Ok(())
    }

    fn item(&mut self, _: H<host::PluginArray>, _: u32) -> R<Option<H<host::Plugin>>> {
        Ok(None)
    }

    fn named_item(&mut self, _: H<host::PluginArray>, _: String) -> R<Option<H<host::Plugin>>> {
        Ok(None)
    }
}

impl host::MimeTypeArrayHost for Page {
    fn length(&mut self, _: H<host::MimeTypeArray>) -> R<u32> {
        Ok(0)
    }

    fn item(&mut self, _: H<host::MimeTypeArray>, _: u32) -> R<Option<H<host::MimeType>>> {
        Ok(None)
    }

    fn named_item(&mut self, _: H<host::MimeTypeArray>, _: String) -> R<Option<H<host::MimeType>>> {
        Ok(None)
    }
}

impl host::PluginHost for Page {
    fn name(&mut self, _: H<host::Plugin>) -> R<String> {
        Err(rt::HostError::Stale)
    }

    fn description(&mut self, _: H<host::Plugin>) -> R<String> {
        Err(rt::HostError::Stale)
    }

    fn filename(&mut self, _: H<host::Plugin>) -> R<String> {
        Err(rt::HostError::Stale)
    }

    fn length(&mut self, _: H<host::Plugin>) -> R<u32> {
        Err(rt::HostError::Stale)
    }

    fn item(&mut self, _: H<host::Plugin>, _: u32) -> R<Option<H<host::MimeType>>> {
        Err(rt::HostError::Stale)
    }

    fn named_item(&mut self, _: H<host::Plugin>, _: String) -> R<Option<H<host::MimeType>>> {
        Err(rt::HostError::Stale)
    }
}

impl host::MimeTypeHost for Page {
    fn r#type(&mut self, _: H<host::MimeType>) -> R<String> {
        Err(rt::HostError::Stale)
    }

    fn description(&mut self, _: H<host::MimeType>) -> R<String> {
        Err(rt::HostError::Stale)
    }

    fn suffixes(&mut self, _: H<host::MimeType>) -> R<String> {
        Err(rt::HostError::Stale)
    }

    fn enabled_plugin(&mut self, _: H<host::MimeType>) -> R<H<host::Plugin>> {
        Err(rt::HostError::Stale)
    }
}
