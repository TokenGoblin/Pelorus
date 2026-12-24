//! Texts that the reader edits in place (`contenteditable`).
//!
//! No standard says what a key does to the document. The events are those of Input
//! Events 2, which every browser has, and what happens to the document when the page
//! leaves it to the browser is what most of them do: a new `<div>` for a new paragraph, a
//! `<br>` that keeps an empty one open, a no-break space where a plain one would not be
//! seen. Editors with ideas of their own stop `beforeinput` or the key and do it
//! themselves.
//!
//! Offsets are in bytes here, as in the arena.

use boa_engine::{Context, JsResult};
use px_dom::{BoundaryPoint, EditingHost, Node, NodeId, editing_host_of, is_kept_whole};

use super::events::{self, Fired, Member};
use super::node::{length, units};
use super::{H, Page, R, host, on};

type This = std::rc::Rc<std::cell::RefCell<Page>>;

/// What the reader does to a text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Writing {
    /// Type this.
    Text(String),
    /// Put this there from the clipboard.
    Paste(String),
    /// Text that was dragged there.
    Drop(String),
    /// Begin a new paragraph, or only a new line.
    Paragraph,
    Line,
    /// Take away what is selected, or else what is between here and the point given, before
    /// or after it.
    Delete {
        what: Deleted,
        to: Option<(NodeId, usize)>,
    },
    Undo,
    Redo,
    /// Have the words selected look otherwise, or as they did.
    Look(Look),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Deleted {
    Before,
    WordBefore,
    LineBefore,
    After,
    WordAfter,
    LineAfter,
    Cut,
}

/// How far a caret goes at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stride {
    Letter,
    Word,
    /// To the line above or below.
    Line,
    /// To the start or the end of its own.
    LineEdge,
    All,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Bold,
    Italic,
    Underline,
    Struck,
}

impl Look {
    /// The element for it, and others that mean the same.
    fn names(self) -> &'static [&'static str] {
        match self {
            Look::Bold => &["b", "strong"],
            Look::Italic => &["i", "em"],
            Look::Underline => &["u"],
            Look::Struck => &["strike", "s", "del"],
        }
    }
}

impl Writing {
    /// `inputType` (Input Events 2, 4.1.2).
    #[must_use]
    pub fn input_type(&self) -> &'static str {
        match self {
            Writing::Text(_) => "insertText",
            Writing::Paste(_) => "insertFromPaste",
            Writing::Drop(_) => "insertFromDrop",
            Writing::Paragraph => "insertParagraph",
            Writing::Line => "insertLineBreak",
            Writing::Delete { what, .. } => match what {
                Deleted::Before => "deleteContentBackward",
                Deleted::WordBefore => "deleteWordBackward",
                Deleted::LineBefore => "deleteSoftLineBackward",
                Deleted::After => "deleteContentForward",
                Deleted::WordAfter => "deleteWordForward",
                Deleted::LineAfter => "deleteSoftLineForward",
                Deleted::Cut => "deleteByCut",
            },
            Writing::Undo => "historyUndo",
            Writing::Redo => "historyRedo",
            Writing::Look(l) => match l {
                Look::Bold => "formatBold",
                Look::Italic => "formatItalic",
                Look::Underline => "formatUnderline",
                Look::Struck => "formatStrikeThrough",
            },
        }
    }

    /// An event that says how a text came to be another.
    #[must_use]
    pub fn told(&self, of: &Fired) -> Fired {
        let mut e = self.event(&of.kind);
        e.cancelable = of.cancelable;
        e
    }

    pub(super) fn event(&self, kind: &str) -> Fired {
        let data = match self {
            Writing::Text(t) => Member::Text(t.clone()),
            _ => Member::Nothing,
        };
        let e = Fired::of("InputEvent", kind)
            .with("inputType", Member::Text(self.input_type().to_owned()))
            .with("data", data);
        match self {
            Writing::Paste(t) | Writing::Drop(t) => {
                e.with("dataTransfer", Member::Pasted(t.clone()))
            }
            _ => e,
        }
    }
}

/// What there was before, to go back to.
#[derive(Default)]
pub(crate) struct Edits {
    host: Option<NodeId>,
    back: Vec<Was>,
    on: Vec<Was>,
    /// What it became by the last of what the reader did, and whether that was typing.
    last: Option<(String, Option<BoundaryPoint>)>,
    /// What an event that is being told of is about.
    pub about: Option<(BoundaryPoint, BoundaryPoint)>,
}

impl Edits {
    pub fn named(&self, say: &mut dyn FnMut(NodeId)) {
        self.host.iter().for_each(|n| say(*n));
        if let Some((from, to)) = &self.about {
            say(from.node());
            say(to.node());
        }
    }
}

/// The contents of an editing host, and where the selection began and ended in it.
struct Was {
    html: String,
    chosen: Option<[Vec<usize>; 2]>,
}

/// The most steps back that are kept, and the most text of all of them.
const STEPS: usize = 200;
const KEPT: usize = 4 << 20;

const BLOCKS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "center",
    "dd",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "legend",
    "li",
    "main",
    "menu",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "summary",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "ul",
];

/// What stands for one character and has nothing in it to edit.
const WHOLE: &[&str] = &[
    "audio", "button", "canvas", "embed", "hr", "iframe", "img", "input", "math", "meter",
    "object", "progress", "select", "svg", "textarea", "video",
];

/// Tell the page what the reader is about to do, and do it unless the page sees to it
/// itself. Returns whether the document was changed.
pub(crate) fn write(
    ctx: &mut Context,
    page: &This,
    to: NodeId,
    what: &Writing,
    keeps: bool,
) -> JsResult<bool> {
    {
        let mut p = page.borrow_mut();
        let _ = p.caret_into(to);
        let about = p.about_to(what);
        p.edits.about = about;
    }
    let left = events::fire(
        ctx,
        page,
        Page::target_of(to),
        &what.event("beforeinput"),
        false,
    );
    page.borrow_mut().edits.about = None;
    if !left? {
        return Ok(false);
    }
    let done = page.borrow_mut().perform(to, what, keeps);
    if !done.unwrap_or(false) {
        return Ok(false);
    }
    let told = Fired {
        cancelable: false,
        ..what.event("input")
    };
    events::fire(ctx, page, Page::target_of(to), &told, false)?;
    Ok(true)
}

impl Page {
    fn at(&self, node: NodeId, offset: usize) -> BoundaryPoint {
        BoundaryPoint::new(node, offset)
    }

    fn is_words(&self, id: NodeId) -> bool {
        self.look(id, |n| n.text().is_some()).unwrap_or(false)
    }

    fn raw_of(&self, id: NodeId) -> String {
        let text = self.look(id, |n| n.text().map(|t| (**t).to_owned()));
        text.ok().flatten().unwrap_or_default()
    }

    fn size_of(&self, id: NodeId) -> usize {
        if self.is_words(id) {
            self.raw_of(id).len()
        } else {
            self.children_of(id).len()
        }
    }

    fn named(&self, id: NodeId, names: &[&str]) -> bool {
        self.look(id, |n| names.iter().any(|l| n.is_html(l)))
            .unwrap_or(false)
    }

    fn index_in(&self, id: NodeId) -> Option<(NodeId, usize)> {
        let parent = self.parent_of(id)?;
        let at = self.children_of(parent).iter().position(|c| *c == id)?;
        Some((parent, at))
    }

    fn is_whole(&self, id: NodeId) -> bool {
        self.named(id, WHOLE) || is_kept_whole(&self.arena.borrow(), id)
    }

    /// The paragraph or the like that a node is in, or the host.
    fn block_of(&self, id: NodeId, host: NodeId) -> NodeId {
        let mut at = id;
        while at != host && !self.named(at, BLOCKS) {
            match self.parent_of(at) {
                Some(p) => at = p,
                None => return host,
            }
        }
        at
    }

    /// Whether there is nothing in it that a reader sees.
    fn is_bare(&self, id: NodeId) -> bool {
        let arena = self.arena.borrow();
        let mut all = std::iter::once(id).chain(arena.descendants(id));
        all.all(|n| {
            let empty = arena
                .get(n)
                .and_then(Node::text)
                .is_none_or(|t| t.is_empty());
            empty && !self.is_whole(n)
        })
    }

    /// See that something in the host is selected, or the caret is in it.
    pub(crate) fn caret_into(&mut self, to: NodeId) -> R<()> {
        let inside = |p: &Page, at: BoundaryPoint| p.is_in(at.node(), to);
        let ends = self.selected_ends();
        if ends.is_some_and(|(s, e, _)| inside(self, s) && inside(self, e)) {
            return Ok(());
        }
        let at = self.first_place(to);
        self.select_from(at, at)
    }

    /// Before the first thing in it, as deep as that is.
    fn first_place(&self, to: NodeId) -> BoundaryPoint {
        let mut at = to;
        while let Some(first) = self.children_of(at).first().copied() {
            if self.is_whole(first) || self.named(first, &["br"]) {
                break;
            }
            at = first;
            if self.is_words(first) {
                break;
            }
        }
        self.at(at, 0)
    }

    /// What it will change: what is selected, or what goes when nothing is.
    fn about_to(&self, what: &Writing) -> Option<(BoundaryPoint, BoundaryPoint)> {
        let (start, end, _) = self.selected_ends()?;
        if start != end {
            return Some((start, end));
        }
        let Writing::Delete { what, to } = what else {
            return Some((start, end));
        };
        let back = matches!(
            what,
            Deleted::Before | Deleted::WordBefore | Deleted::LineBefore
        );
        if let Some(whole) = self.whole_beside(start, back) {
            let (parent, i) = self.index_in(whole)?;
            return Some((self.at(parent, i), self.at(parent, i + 1)));
        }
        let to = to.map_or(start, |(n, o)| self.at(n, o));
        Some(if back { (to, start) } else { (start, to) })
    }

    /// The picture or the like that is right before or after a point.
    fn whole_beside(&self, at: BoundaryPoint, back: bool) -> Option<NodeId> {
        let (mut node, mut offset) = (at.node(), at.offset());
        loop {
            if self.is_words(node) {
                let edge = if back { 0 } else { self.raw_of(node).len() };
                if offset != edge {
                    return None;
                }
            } else {
                let kids = self.children_of(node);
                let next = if back {
                    offset.checked_sub(1).and_then(|i| kids.get(i))
                } else {
                    kids.get(offset)
                };
                if let Some(next) = next.copied() {
                    if self.is_whole(next) {
                        return Some(next);
                    }
                    if self.named(next, BLOCKS) || self.named(next, &["br"]) {
                        return None;
                    }
                    offset = if back { self.size_of(next) } else { 0 };
                    node = next;
                    // One with nothing in it is not in the way.
                    if self.size_of(next) > 0 {
                        continue;
                    }
                }
            }
            if self.named(node, BLOCKS) || is_kept_whole(&self.arena.borrow(), node) {
                return None;
            }
            let (parent, i) = self.index_in(node)?;
            (node, offset) = (parent, if back { i } else { i + 1 });
            editing_host_of(&self.arena.borrow(), node)?;
        }
    }

    /// Do it. Returns whether that changed anything.
    pub(crate) fn perform(&mut self, to: NodeId, what: &Writing, keeps: bool) -> R<bool> {
        // The page may have taken it away meanwhile.
        let host = editing_host_of(&self.arena.borrow(), to);
        let Some(host) = host.filter(|h| h.node == to && self.is_connected_node(to)) else {
            return Ok(false);
        };
        self.caret_into(to)?;
        match what {
            Writing::Undo => return self.step_back(to, false),
            Writing::Redo => return self.step_back(to, true),
            _ => {}
        }
        let Some((start, end)) = self.about_to(what) else {
            return Ok(false);
        };
        let nothing = start == end && matches!(what, Writing::Delete { .. });
        if nothing || host.plain && matches!(what, Writing::Look(_)) {
            return Ok(false);
        }
        let typing = matches!(what, Writing::Text(_)) && start == end;
        self.remember(to, typing.then_some(start));
        let caret = match what {
            Writing::Look(look) => {
                self.put_look(host, *look, start, end)?;
                self.settle(to, false);
                return Ok(true);
            }
            what => {
                let at = self.take_away(host, start, end)?;
                match what {
                    Writing::Text(t) | Writing::Paste(t) | Writing::Drop(t) => {
                        self.type_text(host, at, t, keeps)?
                    }
                    Writing::Paragraph if !host.plain => self.put_paragraph(host, at, keeps)?,
                    Writing::Paragraph | Writing::Line => self.put_line(host, at, keeps)?,
                    _ => at,
                }
            }
        };
        self.select_from(caret, caret)?;
        self.settle(to, typing);
        Ok(true)
    }

    // -- taking away ---------------------------------------------------------------

    /// Take away what is between two points, and make one paragraph of two that it went
    /// across. Returns where that was.
    fn take_away(
        &mut self,
        host: EditingHost,
        start: BoundaryPoint,
        end: BoundaryPoint,
    ) -> R<BoundaryPoint> {
        if start == end {
            return Ok(start);
        }
        let first = self.block_of(start.node(), host.node);
        let last = self.block_of(end.node(), host.node);
        let after = self.kept_as_whole(end, false);
        self.contents(self.kept_as_whole(start, true), after, true, false)?;
        let mut at = start;
        if first != last && self.is_connected_node(last) && self.is_connected_node(first) {
            self.join(host.node, first, last)?;
        }
        at = self.tidy_text(host.node, at)?;
        let block = self.block_of(at.node(), host.node);
        if self.is_bare(block) && block != host.node {
            self.keep_open(block)?;
            at = self.at(block, 0);
        }
        Ok(at)
    }

    /// A point that is in something that is taken or left whole is beside it.
    fn kept_as_whole(&self, at: BoundaryPoint, before: bool) -> BoundaryPoint {
        let around = std::iter::successors(Some(at.node()), |n| self.parent_of(*n));
        let host = editing_host_of(&self.arena.borrow(), at.node());
        if host.is_some() {
            return at;
        }
        let whole = around.take_while(|n| {
            let arena = self.arena.borrow();
            editing_host_of(&arena, *n).is_none()
        });
        match whole.last().and_then(|n| self.index_in(n)) {
            Some((parent, i)) => self.at(parent, i + usize::from(!before)),
            None => at,
        }
    }

    /// What is left of the paragraph `last` goes on in `first`.
    fn join(&mut self, host: NodeId, first: NodeId, last: NodeId) -> R<()> {
        if self.is_in(first, last) {
            // The text goes on beside the paragraph it was in: so far as it is one line.
            let mut top = first;
            while let Some(p) = self.parent_of(top).filter(|p| *p != last) {
                top = p;
            }
            let next = self.index_in(top).map_or(0, |(_, i)| i + 1);
            let rest: Vec<NodeId> = self.children_of(last).into_iter().skip(next).collect();
            self.drop_break(first)?;
            for n in rest {
                if self.named(n, BLOCKS) {
                    break;
                }
                self.insert(first, n, None)?;
            }
            return Ok(());
        }
        // A `<br>` that keeps it open does not come along.
        let kids = if self.is_bare(last) {
            Vec::new()
        } else {
            self.children_of(last)
        };
        if self.is_in(last, first) {
            // What was in a paragraph of its own comes out to where the text before it is.
            let mut top = last;
            while let Some(p) = self.parent_of(top).filter(|p| *p != first) {
                top = p;
            }
            for n in kids {
                self.insert(first, n, Some(top))?;
            }
        } else {
            self.drop_break(first)?;
            for n in kids {
                self.insert(first, n, None)?;
            }
        }
        // It goes, and what was around it and has nothing left.
        let mut gone = last;
        while gone != host && gone != first && !self.is_in(first, gone) {
            let parent = self.parent_of(gone);
            self.take_out(gone, true)?;
            match parent {
                Some(p) if self.children_of(p).is_empty() => gone = p,
                _ => break,
            }
        }
        Ok(())
    }

    /// Take the `<br>` away that only keeps a paragraph open.
    fn drop_break(&mut self, block: NodeId) -> R<()> {
        let last = self.children_of(block).last().copied();
        if let Some(br) = last.filter(|n| self.named(*n, &["br"])) {
            self.take_out(br, true)?;
        }
        Ok(())
    }

    /// An empty paragraph has a line only by a `<br>` in it.
    fn keep_open(&mut self, block: NodeId) -> R<()> {
        self.replace_all(block, None)?;
        let br = self.new_html("br")?;
        self.insert(block, br, None)
    }

    /// Take away the texts and the elements around the caret that have nothing left in them.
    fn tidy_text(&mut self, host: NodeId, at: BoundaryPoint) -> R<BoundaryPoint> {
        let (mut node, mut offset) = (at.node(), at.offset());
        while node != host && self.size_of(node) == 0 && !self.named(node, BLOCKS) {
            let Some((parent, i)) = self.index_in(node) else {
                break;
            };
            self.take_out(node, true)?;
            (node, offset) = (parent, i);
        }
        Ok(self.in_text(self.at(node, offset)))
    }

    /// In a text if there is one right at a point, to go on in it.
    fn in_text(&self, at: BoundaryPoint) -> BoundaryPoint {
        let (node, offset) = (at.node(), at.offset());
        if !self.is_words(node) {
            let kids = self.children_of(node);
            let before = offset.checked_sub(1).and_then(|i| kids.get(i)).copied();
            if let Some(t) = before.filter(|n| self.is_words(*n)) {
                return self.at(t, self.raw_of(t).len());
            }
            if let Some(t) = kids.get(offset).copied().filter(|n| self.is_words(*n)) {
                return self.at(t, 0);
            }
        }
        self.at(node, offset.min(self.size_of(node)))
    }

    // -- putting there -------------------------------------------------------------

    fn type_text(
        &mut self,
        host: EditingHost,
        at: BoundaryPoint,
        text: &str,
        keeps: bool,
    ) -> R<BoundaryPoint> {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let mut at = at;
        for (i, line) in text.split('\n').enumerate() {
            if i > 0 {
                at = if host.plain {
                    self.put_line(host, at, keeps)?
                } else {
                    self.put_paragraph(host, at, keeps)?
                };
            }
            at = self.put_words(host, at, line, keeps)?;
        }
        Ok(at)
    }

    /// Put words into a line.
    fn put_words(
        &mut self,
        host: EditingHost,
        at: BoundaryPoint,
        words: &str,
        keeps: bool,
    ) -> R<BoundaryPoint> {
        if words.is_empty() {
            return Ok(at);
        }
        let block = self.block_of(at.node(), host.node);
        let was_bare = self.is_bare(block);
        let mut at = self.in_text(at);
        if !self.is_words(at.node()) {
            let text = self.new_text("")?;
            let next = self.children_of(at.node()).get(at.offset()).copied();
            self.insert(at.node(), text, next)?;
            at = self.at(text, 0);
        }
        let (node, offset) = (at.node(), at.offset());
        let old = self.raw_of(node);
        let before = old.get(..offset).unwrap_or_default();
        let after = old.get(offset..).unwrap_or_default();
        let (cut, words) = if keeps {
            (0, words.to_owned())
        } else {
            seen_spaces(before, words, after)
        };
        let from = offset - cut;
        let (a, b) = (units(&old, from), units(&old, offset));
        self.replace_data(node, length(a), length(b - a), &words)?;
        if was_bare {
            self.drop_break(block)?;
        }
        Ok(self.at(node, from + words.len()))
    }

    /// Put a node at a point. Returns the point after it.
    fn put_node(&mut self, at: BoundaryPoint, node: NodeId) -> R<BoundaryPoint> {
        let (parent, i) = self.open_at(at)?;
        let next = self.children_of(parent).get(i).copied();
        self.insert(parent, node, next)?;
        Ok(self.at(parent, i + 1))
    }

    /// Where among the children of an element a point is, once the text that it is in is
    /// two.
    fn open_at(&mut self, at: BoundaryPoint) -> R<(NodeId, usize)> {
        let (node, offset) = (at.node(), at.offset());
        if !self.is_words(node) {
            return Ok((node, offset));
        }
        let text = self.raw_of(node);
        if offset > 0 && offset < text.len() {
            let to = length(units(&text, offset));
            host::TextHost::split_text(self, on(node), to)?;
        }
        let (parent, i) = self.index_in(node).ok_or(host::rt::HostError::Stale)?;
        Ok((parent, i + usize::from(offset > 0)))
    }

    /// Whether nothing comes after a point in its line's paragraph.
    fn is_last(&self, block: NodeId, at: BoundaryPoint) -> bool {
        let (mut node, mut offset) = (at.node(), at.offset());
        loop {
            if self.is_words(node) {
                if offset < self.raw_of(node).len() {
                    return false;
                }
            } else if let Some(next) = self.children_of(node).get(offset).copied() {
                return self.named(next, BLOCKS);
            }
            if node == block {
                return true;
            }
            let Some((parent, i)) = self.index_in(node) else {
                return true;
            };
            (node, offset) = (parent, i + 1);
        }
    }

    fn put_line(&mut self, host: EditingHost, at: BoundaryPoint, keeps: bool) -> R<BoundaryPoint> {
        let block = self.block_of(at.node(), host.node);
        // The last one is not seen unless there is something after it.
        let two = self.is_last(block, at) && !self.is_bare(block);
        if keeps {
            let text = if two { "\n\n" } else { "\n" };
            let end = self.put_words(host, at, text, true)?;
            return Ok(self.at(end.node(), end.offset() - usize::from(two)));
        }
        let br = self.new_html("br")?;
        let after = self.put_node(at, br)?;
        if two || self.is_bare(block) && self.is_last(block, after) {
            let br = self.new_html("br")?;
            self.put_node(after, br)?;
        }
        Ok(after)
    }

    /// Two paragraphs of one.
    fn put_paragraph(
        &mut self,
        host: EditingHost,
        at: BoundaryPoint,
        keeps: bool,
    ) -> R<BoundaryPoint> {
        // What cannot have paragraphs in it has lines.
        if self.named(
            host.node,
            &[
                "p", "span", "h1", "h2", "h3", "h4", "h5", "h6", "pre", "label",
            ],
        ) {
            return self.put_line(host, at, keeps);
        }
        let mut block = self.block_of(at.node(), host.node);
        let mut at = at;
        if self.named(block, &["pre", "td", "th", "table", "tr", "tbody"]) {
            return self.put_line(host, at, keeps);
        }
        if block == host.node {
            (block, at) = self.make_paragraph(host.node, at)?;
        }
        if self.named(block, &["li"]) && self.is_bare(block) {
            return self.leave_list(host.node, block);
        }
        let end = self.at(block, self.children_of(block).len());
        let bare = self.is_bare(block);
        let rest = if bare {
            None
        } else {
            Some(self.contents(at, end, true, true)?)
        };
        // After a heading comes a text.
        let heading = self.named(block, &["h1", "h2", "h3", "h4", "h5", "h6"]);
        let ended = rest.is_none_or(|r| self.is_bare(r));
        let new = if heading && ended {
            self.new_html("div")?
        } else {
            let copy = self.arena.borrow_mut().clone_node(block, &mut Vec::new());
            copy.map_err(super::refused)?
        };
        host::ElementHost::remove_attribute(self, on(new), "id".to_owned())?;
        let (parent, i) = self.index_in(block).ok_or(host::rt::HostError::Stale)?;
        let next = self.children_of(parent).get(i + 1).copied();
        self.insert(parent, new, next)?;
        if let Some(rest) = rest {
            for n in self.children_of(rest) {
                if !self.is_words(n) || self.size_of(n) > 0 {
                    self.insert(new, n, None)?;
                }
            }
        }
        for b in [block, new] {
            if self.is_bare(b) && self.first_words(b).is_none() {
                self.keep_open(b)?;
            }
        }
        Ok(self.first_place(new))
    }

    fn first_words(&self, id: NodeId) -> Option<NodeId> {
        let arena = self.arena.borrow();
        arena.descendants(id).find(|n| {
            arena
                .get(*n)
                .and_then(Node::text)
                .is_some_and(|t| !t.is_empty())
        })
    }

    /// A `<div>` around the line that is directly in the host.
    fn make_paragraph(&mut self, host: NodeId, at: BoundaryPoint) -> R<(NodeId, BoundaryPoint)> {
        let mut top = (at.node() != host).then(|| at.node());
        while let Some(p) = top.and_then(|n| self.parent_of(n)).filter(|p| *p != host) {
            top = Some(p);
        }
        let kids = self.children_of(host);
        let on = match top {
            Some(t) => kids.iter().position(|c| *c == t).unwrap_or(0),
            None => at.offset().min(kids.len()),
        };
        let ends = |n: &NodeId| self.named(*n, BLOCKS) || self.named(*n, &["br"]);
        let (left, right) = kids.split_at(on);
        let before = left.iter().rev().take_while(|n| !ends(n)).count();
        let after = right.iter().take_while(|n| !ends(n)).count();
        let line: Vec<NodeId> = kids
            .get(on - before..on + after)
            .unwrap_or_default()
            .to_vec();
        let next = kids.get(on + after).copied();
        let div = self.new_html("div")?;
        self.insert(host, div, next)?;
        // The line break it ended in is one by the paragraph now.
        if let Some(br) = next.filter(|n| self.named(*n, &["br"])) {
            self.take_out(br, true)?;
        }
        for n in line {
            self.insert(div, n, None)?;
        }
        let at = if top.is_some() {
            at
        } else {
            self.at(div, before)
        };
        Ok((div, at))
    }

    /// An empty entry of a list is the end of the list.
    fn leave_list(&mut self, host: NodeId, item: NodeId) -> R<BoundaryPoint> {
        let (list, i) = self.index_in(item).ok_or(host::rt::HostError::Stale)?;
        let rest: Vec<NodeId> = self.children_of(list).into_iter().skip(i + 1).collect();
        self.take_out(item, true)?;
        let outer = self.parent_of(list).unwrap_or(host);
        let is_inner = self.named(outer, &["li"]);
        let new = self.new_html(if is_inner { "li" } else { "div" })?;
        let after = if is_inner { outer } else { list };
        let (parent, at) = self.index_in(after).ok_or(host::rt::HostError::Stale)?;
        let next = self.children_of(parent).get(at + 1).copied();
        self.insert(parent, new, next)?;
        self.keep_open(new)?;
        let rest: Vec<NodeId> = rest
            .into_iter()
            .filter(|n| !self.is_words(*n) || !self.raw_of(*n).trim().is_empty())
            .collect();
        if !rest.is_empty() {
            let copy = self.arena.borrow_mut().clone_node(list, &mut Vec::new());
            let copy = copy.map_err(super::refused)?;
            if is_inner {
                self.insert(new, copy, None)?;
            } else {
                self.insert(parent, copy, next)?;
            }
            for n in rest {
                self.insert(copy, n, None)?;
            }
        }
        if self.element_children(list).is_empty() {
            self.take_out(list, true)?;
        }
        Ok(self.at(new, 0))
    }

    // -- how it looks --------------------------------------------------------------

    /// The nearest element around a node that makes it look so.
    fn look_around(&self, look: Look, node: NodeId, host: NodeId) -> Option<NodeId> {
        let mut up = std::iter::successors(Some(node), |n| self.parent_of(*n));
        up.by_ref()
            .take_while(|n| *n != host)
            .find(|n| self.named(*n, look.names()))
    }

    /// The texts between two points, cut so that they have nothing else in them.
    fn texts_in(&mut self, start: BoundaryPoint, end: BoundaryPoint) -> R<Vec<NodeId>> {
        let cut = |p: &mut Page, at: BoundaryPoint| -> R<()> {
            let len = p.raw_of(at.node()).len();
            if p.is_words(at.node()) && at.offset() > 0 && at.offset() < len {
                p.open_at(at)?;
            }
            Ok(())
        };
        cut(self, end)?;
        let mut start = start;
        if self.is_words(start.node()) && start.offset() > 0 {
            cut(self, start)?;
            let (parent, i) = self
                .index_in(start.node())
                .ok_or(host::rt::HostError::Stale)?;
            let end_too = end.node() == start.node();
            start = self.at(parent, i + 1);
            if end_too {
                let next = self.children_of(parent).get(i + 1).copied();
                return Ok(next.into_iter().filter(|n| self.is_words(*n)).collect());
            }
        }
        let top = self.common(start.node(), end.node());
        let arena = self.arena.borrow();
        let all = std::iter::once(top).chain(arena.descendants(top));
        Ok(all
            .filter(|n| {
                let Some(text) = arena.get(*n).and_then(Node::text) else {
                    return false;
                };
                let size = text.len();
                let after = |a: BoundaryPoint, b: BoundaryPoint| {
                    arena.compare_boundaries(a, b) != Some(px_dom::Position::Before)
                };
                size > 0
                    && after(BoundaryPoint::new(*n, 0), start)
                    && after(end, BoundaryPoint::new(*n, size))
            })
            .collect())
    }

    fn put_look(
        &mut self,
        host: EditingHost,
        look: Look,
        start: BoundaryPoint,
        end: BoundaryPoint,
    ) -> R<()> {
        let name = look.names().first().copied().unwrap_or("b");
        if start == end {
            // What is typed next looks so.
            if self.look_around(look, start.node(), host.node).is_none() {
                let new = self.new_html(name)?;
                self.put_node(start, new)?;
                let at = self.at(new, 0);
                self.select_from(at, at)?;
            }
            return Ok(());
        }
        let texts = self.texts_in(start, end)?;
        let all = texts
            .iter()
            .all(|t| self.look_around(look, *t, host.node).is_some());
        for t in &texts {
            if !all {
                if self.look_around(look, *t, host.node).is_none() {
                    let new = self.new_html(name)?;
                    let (parent, _) = self.index_in(*t).ok_or(host::rt::HostError::Stale)?;
                    self.insert(parent, new, Some(*t))?;
                    self.insert(new, *t, None)?;
                }
                continue;
            }
            while let Some(around) = self.look_around(look, *t, host.node) {
                self.part_from(*t, around)?;
                let (parent, _) = self.index_in(around).ok_or(host::rt::HostError::Stale)?;
                for n in self.children_of(around) {
                    self.insert(parent, n, Some(around))?;
                }
                self.take_out(around, true)?;
            }
        }
        if let (Some(a), Some(b)) = (texts.first(), texts.last()) {
            let end = self.at(*b, self.raw_of(*b).len());
            self.select_from(self.at(*a, 0), end)?;
        }
        Ok(())
    }

    /// Cut an element in up to three so that one has nothing but `inner` in it.
    fn part_from(&mut self, inner: NodeId, outer: NodeId) -> R<()> {
        for back in [true, false] {
            let mut path = Vec::new();
            let mut n = inner;
            while n != outer {
                let Some((p, i)) = self.index_in(n) else {
                    return Ok(());
                };
                path.push((p, i));
                n = p;
            }
            let moved = path.iter().any(|(p, i)| {
                if back {
                    *i > 0
                } else {
                    i + 1 < self.children_of(*p).len()
                }
            });
            if !moved {
                continue;
            }
            // From the inside out, each has a copy with what is beside the path.
            let mut made: Option<NodeId> = None;
            for (p, i) in path {
                let kids = self.children_of(p);
                let copy = self.arena.borrow_mut().clone_node(p, &mut Vec::new());
                let copy = copy.map_err(super::refused)?;
                let (left, right) = kids.split_at(i);
                if back {
                    for n in left {
                        self.insert(copy, *n, None)?;
                    }
                    if let Some(m) = made {
                        self.insert(copy, m, None)?;
                    }
                } else {
                    if let Some(m) = made {
                        self.insert(copy, m, None)?;
                    }
                    for n in right.iter().skip(1) {
                        self.insert(copy, *n, None)?;
                    }
                }
                made = Some(copy);
            }
            if let Some(m) = made {
                let (parent, i) = self.index_in(outer).ok_or(host::rt::HostError::Stale)?;
                let next = if back {
                    Some(outer)
                } else {
                    self.children_of(parent).get(i + 1).copied()
                };
                self.insert(parent, m, next)?;
            }
        }
        Ok(())
    }

    // -- going back ----------------------------------------------------------------

    fn html_in(&self, node: NodeId) -> String {
        px_dom::html_of(&self.arena.borrow(), node)
    }

    /// Where a point is, by the numbers of the children on the way, with texts that are
    /// beside each other as one.
    fn path_of(&self, host: NodeId, at: BoundaryPoint) -> Vec<usize> {
        let count = |kids: &[NodeId]| {
            let mut n = 0;
            let mut text = false;
            for k in kids {
                let is = self.is_words(*k);
                n += usize::from(!(is && text));
                text = is;
            }
            n
        };
        let mut out = Vec::new();
        let (mut node, mut offset) = (at.node(), at.offset());
        if self.is_words(node)
            && let Some((parent, i)) = self.index_in(node)
        {
            let kids = self.children_of(parent);
            let beside = kids.get(..i).unwrap_or_default().iter().rev();
            let before = beside.take_while(|n| self.is_words(**n));
            let (mut n, mut len) = (0, 0);
            for b in before {
                n += 1;
                len += self.raw_of(*b).len();
            }
            out.push(offset + len);
            out.push(count(kids.get(..i - n).unwrap_or_default()));
            node = parent;
        } else {
            offset = count(self.children_of(node).get(..offset).unwrap_or_default());
            out.push(offset);
        }
        while node != host {
            let Some((parent, i)) = self.index_in(node) else {
                break;
            };
            out.push(count(self.children_of(parent).get(..i).unwrap_or_default()));
            node = parent;
        }
        out.reverse();
        out
    }

    fn at_path(&self, host: NodeId, path: &[usize]) -> BoundaryPoint {
        let mut node = host;
        let Some((last, way)) = path.split_last() else {
            return self.at(host, 0);
        };
        for i in way {
            match self.children_of(node).get(*i) {
                Some(n) => node = *n,
                None => break,
            }
        }
        self.at(node, (*last).min(self.size_of(node)))
    }

    fn as_it_is(&self, host: NodeId) -> Was {
        let chosen = self
            .anchor_and_focus()
            .map(|(a, f)| [self.path_of(host, a), self.path_of(host, f)]);
        Was {
            html: self.html_in(host),
            chosen,
        }
    }

    /// Before a change: keep what there is, unless it is one more letter of a word that is
    /// being typed.
    fn remember(&mut self, host: NodeId, typing: Option<BoundaryPoint>) {
        let was = self.as_it_is(host);
        let last = self.edits.last.take();
        // Something else changed it meanwhile, and what was before that is gone.
        let ours = last.as_ref().is_some_and(|l| l.0 == was.html);
        if self.edits.host != Some(host) || !ours {
            self.edits.host = Some(host);
            self.edits.back.clear();
        }
        self.edits.on.clear();
        let goes_on = typing.is_some() && last.is_some_and(|l| l.1 == typing);
        if goes_on && !self.edits.back.is_empty() {
            return;
        }
        self.edits.back.push(was);
        let mut size: usize = self.edits.back.iter().map(|w| w.html.len()).sum();
        while size > KEPT || self.edits.back.len() > STEPS {
            size -= self.edits.back.remove(0).html.len();
        }
    }

    /// After it.
    fn settle(&mut self, host: NodeId, typed: bool) {
        let at = self.selected_ends().map(|e| e.0).filter(|_| typed);
        self.edits.last = Some((self.html_in(host), at));
    }

    fn step_back(&mut self, host: NodeId, on: bool) -> R<bool> {
        let now = self.as_it_is(host);
        let ours = self.edits.last.as_ref().is_some_and(|l| l.0 == now.html);
        if self.edits.host != Some(host) || !ours {
            return Ok(false);
        }
        let from = if on {
            &mut self.edits.on
        } else {
            &mut self.edits.back
        };
        let Some(was) = from.pop() else {
            return Ok(false);
        };
        if on {
            self.edits.back.push(now);
        } else {
            self.edits.on.push(now);
        }
        let made = self.fragment_of(host, &was.html)?;
        self.replace_all(host, Some(made))?;
        if let Some([a, f]) = was.chosen {
            let (a, f) = (self.at_path(host, &a), self.at_path(host, &f));
            self.select_from(a, f)?;
        }
        self.settle(host, false);
        Ok(true)
    }

    // -- by script -----------------------------------------------------------------

    /// The host that what is selected is in.
    fn host_chosen(&self) -> Option<EditingHost> {
        let (start, end, _) = self.selected_ends()?;
        let arena = self.arena.borrow();
        let host = editing_host_of(&arena, start.node())?;
        (editing_host_of(&arena, end.node()) == Some(host)).then_some(host)
    }

    /// What a command of `execCommand` is here, if it is one.
    pub(super) fn command(name: &str, value: &str) -> Option<Writing> {
        let delete = |what| Writing::Delete { what, to: None };
        Some(match name.to_ascii_lowercase().as_str() {
            "inserttext" => Writing::Text(value.to_owned()),
            "insertparagraph" => Writing::Paragraph,
            "insertlinebreak" => Writing::Line,
            "delete" => delete(Deleted::Before),
            "forwarddelete" => delete(Deleted::After),
            "undo" => Writing::Undo,
            "redo" => Writing::Redo,
            "bold" => Writing::Look(Look::Bold),
            "italic" => Writing::Look(Look::Italic),
            "underline" => Writing::Look(Look::Underline),
            "strikethrough" => Writing::Look(Look::Struck),
            _ => return None,
        })
    }

    pub(super) fn can_command(&self) -> bool {
        self.host_chosen().is_some()
    }

    pub(super) fn has_look(&self, look: Look) -> bool {
        let (Some(host), Some((start, ..))) = (self.host_chosen(), self.selected_ends()) else {
            return false;
        };
        self.look_around(look, start.node(), host.node).is_some()
    }

    /// `execCommand`. Returns whether it was done, and where, for the page to be told.
    pub(super) fn do_command(&mut self, name: &str, value: &str) -> R<bool> {
        let Some(host) = self.host_chosen() else {
            return Ok(false);
        };
        let to = host.node;
        let (done, told) = if name.eq_ignore_ascii_case("inserthtml") {
            let Some((start, end, _)) = self.selected_ends() else {
                return Ok(false);
            };
            self.remember(to, None);
            let mut at = self.take_away(host, start, end)?;
            let made = self.fragment_of(to, value)?;
            let bare = self.is_bare(to);
            for n in self.children_of(made) {
                at = self.put_node(at, n)?;
            }
            if bare && !self.is_bare(to) {
                self.drop_break(to)?;
            }
            self.select_from(at, at)?;
            self.settle(to, false);
            (true, "insertHTML")
        } else if name.eq_ignore_ascii_case("selectall") {
            let end = self.at(to, self.children_of(to).len());
            self.select_from(self.at(to, 0), end)?;
            return Ok(true);
        } else if let Some(mut what) = Self::command(name, value) {
            if let Writing::Delete { what, to } = &mut what {
                let back = matches!(what, Deleted::Before);
                let place = self.caret_beyond(Stride::Letter, back);
                *to = place.map(|p| (p.node(), p.offset()));
            }
            (self.perform(to, &what, false)?, what.input_type())
        } else {
            return Ok(false);
        };
        if done {
            let event = Fired::of("InputEvent", "input")
                .with("inputType", Member::Text(told.to_owned()))
                .with("data", Member::Nothing);
            let event = Fired {
                cancelable: false,
                ..event
            };
            self.ask(super::Ask::Tell {
                node: to,
                event: Box::new(event),
            });
        }
        Ok(done)
    }

    /// The place that the caret goes to by a step.
    pub(super) fn caret_beyond(&mut self, by: Stride, back: bool) -> Option<BoundaryPoint> {
        let (_, at) = self.anchor_and_focus()?;
        let host = self.host_chosen().map(|h| h.node);
        let to = self
            .outside
            .beyond(host, (at.node(), at.offset()), by, back);
        to.map(|(node, offset)| self.at(node, offset))
    }
}

/// Words with their spaces so that each is seen where white space collapses: one that
/// is beside another, or at an end, is a no-break space. Also how many bytes before them are
/// to be replaced: such a space that need be none any more is a plain one again.
fn seen_spaces(before: &str, words: &str, after: &str) -> (usize, String) {
    const HARD: char = '\u{a0}';
    let mut out = String::with_capacity(words.len());
    let mut cut = 0;
    let mut last = before.chars().next_back();
    let is_plain = |c: Option<char>| c.is_none_or(|c| c == ' ' || c == '\n' || c == '\t');
    if last == Some(HARD) && !words.starts_with(' ') {
        let earlier = before.chars().rev().nth(1);
        if !is_plain(earlier) {
            cut = HARD.len_utf8();
            out.push(' ');
        }
    }
    let mut all = words.chars().peekable();
    while let Some(c) = all.next() {
        let next = all.peek().copied().or_else(|| after.chars().next());
        let c = if c == ' ' && (is_plain(last) || is_plain(next)) {
            HARD
        } else {
            c
        };
        out.push(c);
        last = Some(c);
    }
    (cut, out)
}

impl host::InputEventHost for Page {
    fn get_target_ranges(&mut self, _: H<host::InputEvent>) -> R<Vec<H<host::Range>>> {
        match self.edits.about {
            Some((start, end)) => Ok(vec![self.range_between(start, end)?]),
            None => Ok(Vec::new()),
        }
    }
}
