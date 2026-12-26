//! Inline layout: inline content into line boxes (CSS 2.1 sections 9.4.2, 10.8, 16).
//!
//! # Anonymous block boxes, and why they are the point
//!
//! CSS 2.1 §9.2.1.1: when a block container has both inline and block-level
//! children, the inline content is wrapped in **anonymous block boxes**. So
//!
//! ```text
//! <span>text <div>block</div> text</span>
//! ```
//!
//! produces three block-level boxes, two of them anonymous, not one inline box
//! containing a block.
//!
//! That rule is most of what ADR 029's reftest comparison exercises.
//! `normal-flow/block-in-inline-align-001.html` — the pair read while writing
//! that ADR — relies on the anonymous boxes its test generates lining up with the
//! three explicit `<div>`s its reference spells out. An engine that skipped
//! anonymous box generation would produce a *shorter* fragment list, which is why
//! [`crate::fragment::FragmentKind::AnonymousBlock`] is a distinct kind: the bug
//! does not look wrong, it looks absent.
//!
//! # The inline formatting context
//!
//! A run of inline content is an [`InlineRunData`]: the **concatenated, white-space
//! processed text** of the run, and beside it the structure that text came from.
//! Every character belongs to a [`StyleRange`] (the innermost element's text style
//! and the node whose `color` paints it); every inline element is an
//! [`InlineBox`] with a start and an end byte offset and the margin, border and
//! padding it puts on the line; an `inline-block` is one `U+FFFC` in the text; a
//! `<br>` is one `U+2028`, a forced break. White space collapses across element
//! boundaries because it is collapsed over the whole run as it is built.
//!
//! Lines are broken by [`crate::text::Prepared`] over that whole text, so a break
//! may fall at a span boundary, bidi is resolved over the whole paragraph and then
//! cut by style, and the measure of a line is its glyph advances plus the edges of
//! the boxes that open and close on it. Each shaped piece is in its own element's
//! font and size.
//!
//! # Line boxes (CSS 2.1 §10.8.1)
//!
//! A line box is as tall as its tallest part. The block's own strut (its font and
//! `line-height`, as if an empty inline box started the line), every inline box
//! on the line (each with *its* `line-height`, half-leading above and below its
//! content area) and every atomic inline (its margin box, on its baseline) are
//! aligned on one baseline; the line's top is the highest of them and its bottom
//! the lowest. Only `vertical-align: baseline` is implemented.
//!
//! # Fragments
//!
//! An inline box with a border or a background gets one
//! [`crate::fragment::FragmentKind::Inline`] fragment **per line it occupies**,
//! a child of that line, so paint can draw it. Margins, borders and padding are
//! only on the first and last of them, or on each with `box-decoration-break: clone`
//! (see `clones`); the kind
//! records which of the left and right edges that fragment owns. An inline box
//! with neither gets no fragment: it changes where glyphs go and what colour they
//! are, not what is drawn behind them. An atomic inline's own fragment is a child
//! of its line.
//!
//! # What is not done
//!
//! `text-underline-position` and `text-decoration-skip-ink: all`; `text-indent: hanging | each-line`
//! and its share of intrinsic widths; `text-transform: full-width | full-size-kana`;
//! `unicode-bidi` embeds and overrides on spans (the paragraph direction is the
//! block's); a span's own `white-space` collapses its text but the breaking options
//! are the block's; a percentage margin, border or padding on an inline box
//! resolves against zero; a float's band is queried with the block's strut height,
//! not the line's final one; a mixed-direction line gives a box one fragment
//! spanning the extent of its content rather than one per visual piece; an atomic
//! inline inside a `vertical-align: top | bottom` subtree is aligned to the
//! baseline of its parent, not placed with the subtree; the subtree root of a box
//! reopened after a block interrupts it keeps its old subtree index.

use app_units::Au;
use px_dom::{Arena, NodeId};
use style::properties::ComputedValues;

use crate::block::Edges;
use crate::fragment::{Fragment, FragmentId, FragmentKind, FragmentTree, RunDeco, TextRun};
use crate::geom::{LogicalEdges, LogicalSize, px};
use crate::indent::Indent;
use crate::prose::{Held, LineText, cells_of};
use crate::text::{
    self, Align, Atomic, Deco, Edge, OBJECT, Prepared, StyleRange, TextStyle, WhiteSpace,
};
use crate::whence::{How, Whence};

mod clones;

/// The forced break `<br>` stands for in a run's text.
pub const LINE_BREAK: char = '\u{2028}';

/// One inline element in a run.
#[derive(Clone)]
pub(crate) struct InlineBox {
    /// The element.
    pub node: NodeId,
    /// Its text style (font, size, `line-height`, direction).
    pub text: TextStyle,
    /// Its resolved margin, border and padding.
    pub edges: Edges,
    /// Whether anything is painted for it: a border, a background, a shadow or an
    /// outline.
    pub decorated: bool,
    /// Whether what is out of the flow in it is placed in it: a positioned one.
    pub holds: bool,
    /// The start edge is not here: the box began in an earlier run, before a
    /// block-level box interrupted it (§9.2.1.1).
    pub no_start: bool,
    /// The end edge is not here: a block-level box interrupts the box.
    pub no_end: bool,
    /// How far `vertical-align` raises it (and so its text) above the baseline
    /// of the line, including its ancestors' shifts.
    pub raise: Au,
    /// The `text-decoration` lines on its text: its own and those propagated
    /// from its ancestors.
    pub deco: Deco,
    /// How far it is drawn from its place, with those that it is in ([`StyleRange::moved`]).
    pub moved: (Au, Au),
    /// See [`Edge::gives`].
    pub gives: bool,
    /// Whether each of its pieces has its edges (`box-decoration-break: clone`).
    pub clones: bool,
    /// First byte of its content in the run's text.
    pub start: usize,
    /// One past its last byte.
    pub end: usize,
}

/// A box edge in document order.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BoxEvent {
    /// Where in the text.
    pub offset: usize,
    /// Start (`true`) or end.
    pub open: bool,
    /// The box, an index into [`InlineRunData::boxes`].
    pub owner: usize,
}

/// An `inline-block` in a run.
#[derive(Clone, Copy, Debug)]
pub(crate) struct AtomicSpec {
    /// The element.
    pub node: NodeId,
    /// Where its `U+FFFC` is.
    pub offset: usize,
    /// The text style of the element it is inside: `vertical-align: middle`,
    /// `text-top` and `text-bottom` are measured against it.
    pub parent: TextStyle,
    /// How far that element's baseline is raised above the line's.
    pub parent_raise: Au,
    /// It stands above the text before it, which is this wide, and takes no room in the line
    /// (`<rt>`).
    pub over: Option<Au>,
    /// How far the element that it is in is drawn from its place.
    pub moved: (Au, Au),
}

/// A run of inline content: the text and the structure it came from.
#[derive(Clone, Default)]
pub(crate) struct InlineRunData {
    /// The concatenated, white-space processed text.
    pub text: String,
    /// Style ranges tiling `text`; empty means all of it in the container's style.
    pub ranges: Vec<StyleRange>,
    /// Inline elements, in document (open) order.
    pub boxes: Vec<InlineBox>,
    /// Box starts and ends in document order.
    pub events: Vec<BoxEvent>,
    /// Inline-blocks, in text order.
    pub atomics: Vec<AtomicSpec>,
    /// Which node each part of the text is of, in text order.
    pub whence: Vec<Whence>,
    /// The boxes that are out of the flow, where they would be in the text.
    pub asides: Vec<Aside>,
    /// Where each `<br>` is in the text.
    pub breaks: Vec<(usize, NodeId)>,
    /// `text-indent` of the block that it is in.
    pub indent: Option<crate::indent::Said>,
    /// How far what comes next is drawn from its place.
    pub moved: (Au, Au),
}

/// A box that is out of the flow (`position: absolute`) and in a run of text.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Aside {
    pub node: NodeId,
    pub offset: usize,
    /// Whether it would be on the line. A block goes below it.
    pub on_line: bool,
}

impl std::fmt::Debug for InlineRunData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InlineRunData")
            .field("text", &self.text)
            .field("boxes", &self.boxes.len())
            .field("atomics", &self.atomics.len())
            .finish()
    }
}

/// What stands in an empty box that has a side with some width, for that makes a line (CSS
/// 2.1, section 9.4.2): it has no width of its own, and no line ends at it.
pub(crate) const HOLDS: char = '\u{2060}';

/// Whether a character only says from which side text is read (UAX 9, section 2).
pub(crate) fn turns(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// What begins and ends the text of an element, which says from which side it is read
/// (css-writing-modes-4, section 2.4.3).
pub(crate) fn turning(style: &ComputedValues) -> (&'static str, &'static str) {
    use style::computed_values::unicode_bidi::T as Bidi;
    let rtl = style.clone_direction() == style::computed_values::direction::T::Rtl;
    let by = |ltr, rtl_| if rtl { rtl_ } else { ltr };
    match style.clone_unicode_bidi() {
        Bidi::Normal => ("", ""),
        Bidi::Embed => (by("\u{202a}", "\u{202b}"), "\u{202c}"),
        Bidi::Isolate => (by("\u{2066}", "\u{2067}"), "\u{2069}"),
        Bidi::BidiOverride => (by("\u{202d}", "\u{202e}"), "\u{202c}"),
        Bidi::IsolateOverride => (
            by("\u{2068}\u{202d}", "\u{2068}\u{202e}"),
            "\u{202c}\u{2069}",
        ),
        Bidi::Plaintext => ("\u{2068}", "\u{2069}"),
    }
}

pub(crate) fn is_forced_break(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

impl InlineRunData {
    /// A run of one style and no structure.
    #[must_use]
    #[cfg(test)]
    pub fn plain(text: String) -> Self {
        Self {
            text,
            ..Self::default()
        }
    }

    fn extend_range(
        &mut self,
        start: usize,
        style: TextStyle,
        node: Option<NodeId>,
        raise: Au,
        deco: Deco,
    ) {
        let moved = self.moved;
        let end = self.text.len();
        if end <= start {
            return;
        }
        match self.ranges.last_mut() {
            Some(last)
                if last.node == node
                    && last.style.size == style.size
                    && last.style.breaking == style.breaking
                    && last.end == start
                    && last.raise == raise
                    && last.deco == deco
                    && last.moved == moved =>
            {
                last.end = end;
            }
            _ => self.ranges.push(StyleRange {
                start,
                end,
                style,
                node,
                raise,
                deco,
                moved,
            }),
        }
    }

    /// What comes next is of this text node, whose text will be put in `style`.
    pub fn begin_node(&mut self, node: NodeId, style: TextStyle, part: (usize, usize)) {
        let how = How {
            white_space: style.breaking.white_space,
            transform: style.transform,
            before: self.last(),
            part,
        };
        self.whence.push(Whence {
            at: self.text.len(),
            node,
            how: Some(how),
        });
    }

    /// What comes next is one character for this element.
    pub fn begin_thing(&mut self, node: NodeId) {
        self.whence.push(Whence {
            at: self.text.len(),
            node,
            how: None,
        });
    }

    /// Append the text of one text node, processed for `white_space` and
    /// collapsed against what is already there.
    pub fn push_text(
        &mut self,
        raw: &str,
        white_space: WhiteSpace,
        style: TextStyle,
        node: Option<NodeId>,
        raise: Au,
        deco: Deco,
    ) {
        let start = self.text.len();
        let mapped;
        let raw = if style.transform == text::Transform::None {
            raw
        } else {
            mapped = style.transform.apply(raw, self.last());
            mapped.as_str()
        };
        match white_space {
            WhiteSpace::Normal | WhiteSpace::Nowrap => {
                // CSS Text 3 phase I: a collapsible space after another, or at
                // the start of a line, is removed, whichever element it is in.
                let mut last_space = self.last().is_none_or(|c| c == ' ' || is_forced_break(c));
                for ch in raw.chars() {
                    if matches!(ch, ' ' | '\t' | '\n' | '\r' | '\u{c}') {
                        if !last_space {
                            self.text.push(' ');
                            last_space = true;
                        }
                    } else {
                        self.text.push(ch);
                        last_space = false;
                    }
                }
            }
            other => self.text.push_str(&collapse_for(raw, other)),
        }
        self.extend_range(start, style, node, raise, deco);
    }

    /// The last character of the text, but for those that only turn it.
    fn last(&self) -> Option<char> {
        self.text.chars().rev().find(|c| !turns(*c) && *c != HOLDS)
    }

    /// Append characters that say from which side what follows is read.
    pub(crate) fn turn(&mut self, how: &str, style: TextStyle, raise: Au, deco: Deco) {
        let start = self.text.len();
        self.text.push_str(how);
        self.extend_range(start, style, None, raise, deco);
    }

    /// Append a single structural character (`U+2028` or `U+FFFC`).
    pub fn push_char(
        &mut self,
        ch: char,
        style: TextStyle,
        node: Option<NodeId>,
        raise: Au,
        deco: Deco,
    ) {
        let start = self.text.len();
        self.text.push(ch);
        self.extend_range(start, style, node, raise, deco);
    }

    /// Start a box at the current end of the text; returns its index.
    pub fn open(&mut self, mut b: InlineBox) -> usize {
        b.start = self.text.len();
        b.end = b.start;
        let owner = self.boxes.len();
        self.events.push(BoxEvent {
            offset: b.start,
            open: true,
            owner,
        });
        self.boxes.push(b);
        owner
    }

    /// Whether box `owner` has nothing in it so far, but margin, border or padding before
    /// that, or after it if it `ends` here.
    pub(crate) fn is_hollow(&self, owner: usize, ends: bool) -> bool {
        self.boxes.get(owner).is_some_and(|b| {
            let e = &b.edges;
            let sides = [e.margin, e.border, e.padding].map(|s| (s.inline_start, s.inline_end));
            let left = sides.iter().any(|s| s.0 != Au(0));
            let right = sides.iter().any(|s| s.1 != Au(0));
            let (start, end) = if b.text.rtl {
                (right, left)
            } else {
                (left, right)
            };
            b.start == self.text.len() && (start && !b.no_start || end && ends)
        })
    }

    /// End box `owner` at the current end of the text.
    pub fn close(&mut self, owner: usize) {
        let offset = self.text.len();
        if let Some(b) = self.boxes.get_mut(owner) {
            b.end = offset;
        }
        self.events.push(BoxEvent {
            offset,
            open: false,
            owner,
        });
    }

    /// Append an inline-block's object character.
    pub fn push_atomic(
        &mut self,
        node: NodeId,
        style: TextStyle,
        range_node: Option<NodeId>,
        raise: Au,
        deco: Deco,
    ) {
        let offset = self.text.len();
        self.begin_thing(node);
        self.push_char(OBJECT, style, range_node, raise, deco);
        self.atomics.push(AtomicSpec {
            node,
            offset,
            parent: style,
            parent_raise: raise,
            over: None,
            moved: self.moved,
        });
    }

    /// Whether the run has nothing to lay out: no object, and no text but
    /// collapsible space.
    #[must_use]
    pub fn is_blank(&self, white_space: WhiteSpace) -> bool {
        if !self.atomics.is_empty() {
            return false;
        }
        let blank = |c: char| match white_space {
            WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::BreakSpaces => false,
            WhiteSpace::PreLine => matches!(c, ' ' | '\t'),
            WhiteSpace::Normal | WhiteSpace::Nowrap => c == ' ',
        };
        self.text.chars().all(|c| blank(c) || turns(c))
    }

    /// Remove the trailing collapsible space of a collapsing run and clamp every
    /// offset to the shortened text. A box that starts at or past the end is
    /// dropped with its end.
    pub fn finish(&mut self, white_space: WhiteSpace) {
        // The last of it may be in an element that keeps its spaces.
        let mut last = self.ranges.iter().rev().peekable();
        while self.text.ends_with(' ') {
            while last.next_if(|r| r.start >= self.text.len()).is_some() {}
            let of = last.peek().map(|r| r.style.breaking.white_space);
            if !matches!(
                of.unwrap_or(white_space),
                WhiteSpace::Normal | WhiteSpace::Nowrap
            ) {
                break;
            }
            self.text.pop();
        }
        let len = self.text.len();
        while self.ranges.last().is_some_and(|r| r.start >= len) {
            self.ranges.pop();
        }
        if let Some(last) = self.ranges.last_mut() {
            last.end = last.end.min(len);
        }
        let dead: Vec<bool> = self.boxes.iter().map(|b| b.start >= len).collect();
        self.events
            .retain(|e| !dead.get(e.owner).copied().unwrap_or(true));
        for e in &mut self.events {
            e.offset = e.offset.min(len);
        }
        for b in &mut self.boxes {
            b.end = b.end.min(len);
        }
    }
}

/// Where `vertical-align` puts an atomic inline (CSS 2.1 §10.8.1).
///
/// `sub`, `super`, a length and a percentage raise or lower the box's own
/// baseline against its parent's. `top` and `bottom` align its margin box with the
/// line box's top and bottom edges. `middle`, `text-top` and `text-bottom` are
/// treated as `baseline`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VAlign {
    /// Raise by this much (negative lowers); zero is `baseline`.
    Raise(Au),
    /// Margin-box top at the line's top.
    Top,
    /// Margin-box bottom at the line's bottom.
    Bottom,
    /// Vertical midpoint at the parent's baseline plus half its x-height.
    Middle,
    /// Top at the top of the parent's content area.
    TextTop,
    /// Bottom at the bottom of the parent's content area.
    TextBottom,
}

/// The `vertical-align` of an element, as far as this engine honours it.
///
/// `vertical-align` is a shorthand in the style engine this build links
/// (css-inline-3): `top`, `bottom`, `sub`, `super` and lengths are the
/// `baseline-shift` longhand. A percentage is of the element's own `line-height`;
/// `sub` lowers by a fifth and `super` raises by a third of the font size.
pub(crate) fn vertical_align_of(style: &ComputedValues, text: TextStyle) -> VAlign {
    use style::values::computed::{AlignmentBaseline as A, BaselineShift};
    use style::values::generics::box_::BaselineShiftKeyword as K;
    match style.clone_alignment_baseline() {
        A::Middle => return VAlign::Middle,
        A::TextTop => return VAlign::TextTop,
        A::TextBottom => return VAlign::TextBottom,
        _ => {}
    }
    match style.clone_baseline_shift() {
        BaselineShift::Keyword(K::Top) => VAlign::Top,
        BaselineShift::Keyword(K::Bottom) => VAlign::Bottom,
        BaselineShift::Keyword(K::Sub) => VAlign::Raise(Au(0) - text.size / 5),
        BaselineShift::Keyword(K::Super) => VAlign::Raise(text.size / 3),
        BaselineShift::Keyword(K::Center) => VAlign::Raise(Au(0)),
        BaselineShift::Length(lp) => VAlign::Raise(lp.to_used_value(text.line_height)),
    }
}

/// An inline-block that has been laid out and is waiting to be placed on a line.
#[derive(Clone, Copy, Debug)]
pub(crate) struct AtomicInfo {
    /// Its `vertical-align`.
    pub align: VAlign,
    /// Its fragment, already sized.
    pub fragment: FragmentId,
    /// Its margins.
    pub margin: LogicalEdges,
    /// Its border-box size.
    pub size: LogicalSize,
    /// The baseline, from the top of the border box (CSS 2.1 §10.8.1: the last
    /// line box's, or the bottom margin edge when there is none).
    pub baseline: Au,
}

impl AtomicInfo {
    fn margin_box_inline(&self) -> Au {
        self.size.inline + self.margin.inline_sum()
    }

    /// Margin-box top to baseline.
    fn above(&self) -> Au {
        self.margin.block_start + self.baseline
    }

    /// The margin box's block size.
    fn margin_box_block(&self) -> Au {
        self.size.block + self.margin.block_sum()
    }

    /// Baseline to margin-box bottom.
    fn below(&self) -> Au {
        self.size.block + self.margin.block_sum() - self.above()
    }
}

/// The structure of a run, as `layout_lines` takes it.
#[derive(Clone, Copy)]
pub(crate) struct RunContent<'a> {
    /// The run.
    pub run: &'a InlineRunData,
    /// Its inline-blocks, laid out, in the order of `run.atomics`.
    pub atomics: &'a [AtomicInfo],
}

/// The edges of a run's boxes as the shaper's measure wants them.
#[must_use]
pub(crate) fn run_edges(run: &InlineRunData) -> Vec<Edge> {
    run.events
        .iter()
        .filter_map(|ev| {
            let b = run.boxes.get(ev.owner)?;
            let (width, outer) = sides_of(b, ev.open);
            let absent = !b.clones && if ev.open { b.no_start } else { b.no_end };
            Some(Edge {
                offset: ev.offset,
                open: ev.open,
                width: if absent { Au(0) } else { width },
                outer: if absent { Au(0) } else { outer },
                owner: ev.owner,
                breaking: b.text.breaking,
                gives: b.gives,
            })
        })
        .collect()
}

/// How wide the edge is that a box has where it opens, or closes, and what of that is margin.
fn sides_of(b: &InlineBox, open: bool) -> (Au, Au) {
    let e = b.edges;
    // Physical left for a left-to-right box's start; a right-to-left
    // box starts on its right.
    let left = open != b.text.rtl;
    let pick = |m: LogicalEdges| if left { m.inline_start } else { m.inline_end };
    let outer = pick(e.margin);
    (outer + pick(e.border) + pick(e.padding), outer)
}

/// The style ranges of a run, or one range of `style` when it has none.
fn ranges_of(
    run: Option<&InlineRunData>,
    len: usize,
    style: TextStyle,
    node: Option<NodeId>,
) -> Vec<StyleRange> {
    match run {
        Some(r) if !r.ranges.is_empty() => r.ranges.clone(),
        _ => vec![StyleRange {
            start: 0,
            end: len,
            style,
            node,
            raise: Au(0),
            deco: Deco::default(),
            moved: (Au(0), Au(0)),
        }],
    }
}

/// A run of inline content to be laid out into lines.
pub(crate) struct InlineContext<'a> {
    /// The text, already concatenated in document order and white-space
    /// processed (see [`collapse_for`]).
    pub text: &'a str,
    /// The font, size, line height, breaking and direction the text is laid out
    /// with: the block container's.
    pub style: TextStyle,
    /// The element whose computed style gives the text colour of text with no
    /// element of its own; recorded on every text run so paint can find it.
    pub node: Option<NodeId>,
    /// The inline size available for lines, before floats narrow it.
    pub available: Au,
    /// The floats these lines must flow around (§9.5), if any.
    ///
    /// In the same coordinate space as [`InlineContext::block_origin`]: the
    /// content box of the block container these lines belong to.
    pub floats: Option<&'a crate::float::FloatContext>,
    /// Where the first line box starts along the block axis.
    ///
    /// Not always zero, because a run can follow other content in its container —
    /// and because which floats a line has to avoid depends on where it is.
    pub block_origin: Au,
    /// The inline boxes and inline-blocks of the run, if it has any.
    pub content: Option<RunContent<'a>>,
    /// The nodes that the text is of.
    pub whence: &'a [Whence],
    /// `text-indent`: the first line starts this far in from the block's start edge
    /// (the right edge in a right-to-left block) and has that much less room, or others do.
    pub(crate) indent: Indent,
    /// The text that stands for what does not fit on a line (`text-overflow`),
    /// when the container clips and asks for it.
    pub mark: Option<&'a str>,
    /// After how many lines the text ends, with an ellipsis if there is more of it.
    pub clamp: Option<usize>,
}

/// Cut a line that is wider than `room` and end it with `mark`: css-ui-4 section
/// 8.1. One that has room for the mark is not cut and has it after `end`, where its content
/// ends, if that is given. Whole characters and atomic inlines go, from the first that would not
/// leave room for the mark, except that the first thing on a line always stays.
/// Returns where the cut is, for the atomic inlines.
fn cut_line(
    content: &mut text::LineContent,
    mark: &str,
    style: TextStyle,
    room: Au,
    end: Option<Au>,
) -> Option<Au> {
    let plain = TextStyle {
        letter_spacing: Au(0),
        word_spacing: Au(0),
        ..style
    };
    let shaped = Prepared::new(mark, plain);
    let line = shaped.next_line(0, px(1_000_000))?;
    let limit = room - line.width;
    let first = content.slots.iter().map(|s| s.x0).min()?;
    let cut = content
        .slots
        .iter()
        .filter(|s| s.x1 > limit)
        .map(|s| if s.x0 == first { s.x1 } else { s.x0 })
        .min()
        .or(end)?;
    let mut kept = Vec::new();
    for mut run in std::mem::take(&mut content.runs) {
        let fits = |g: &crate::fragment::GlyphPos| run.inline_offset + g.x < cut;
        // In visual order, so a mark on a dropped letter goes with it.
        let n = run.glyphs.iter().take_while(|g| fits(g)).count();
        if n < run.glyphs.len() {
            run.glyphs.truncate(n);
            run.width = cut - run.inline_offset;
        }
        if n > 0 {
            kept.push(run);
        }
    }
    for mut run in shaped.line_runs(&line, Au(0), Au(0)).runs {
        run.inline_offset += cut;
        run.style = MARK_STYLE;
        kept.push(run);
    }
    content.runs = kept;
    Some(cut)
}

/// What ends a text that `-webkit-line-clamp` cuts.
const ELLIPSIS: &str = "\u{2026}";

/// How wide a mark is at the end of a line.
fn mark_width(mark: &str, style: TextStyle) -> Au {
    let plain = TextStyle {
        letter_spacing: Au(0),
        word_spacing: Au(0),
        ..style
    };
    let shaped = Prepared::new(mark, plain);
    shaped
        .next_line(0, px(1_000_000))
        .map_or(Au(0), |l| l.width)
}

/// The style index of a run that [`cut_line`] added: it is the block container's
/// text and belongs to none of the paragraph's ranges.
const MARK_STYLE: usize = usize::MAX;

/// The most lines of a text that are made about as long as each other: it is for headings.
const MOST_EVEN: usize = 6;

/// How narrow the lines of a text can be broken without there being more of them
/// (css-text-4, `text-wrap: balance`), if that is any narrower than they may be.
fn evenly(prepared: &Prepared<'_>, context: &InlineContext<'_>) -> Option<Au> {
    // How many lines there are in this room, if all fit in it.
    let lines = |room: Au| {
        let (mut from, mut n, mut indent) = (0, 0, context.indent.after(None));
        while !prepared.is_done(from) {
            let line = prepared.next_line(from, room - indent)?;
            if line.next <= from || line.forced || line.width > room - indent {
                return None;
            }
            (from, indent) = (line.next, context.indent.after(Some(line.forced)));
            n += 1;
            if n > MOST_EVEN {
                return None;
            }
        }
        Some(n)
    };
    let all = lines(context.available).filter(|n| *n > 1)?;
    let (mut less, mut enough) = (Au(0), context.available);
    while enough - less > px(1) {
        let half = less + (enough - less) / 2;
        if lines(half) == Some(all) {
            enough = half;
        } else {
            less = half;
        }
    }
    Some(enough)
}

/// Lay `context` out into line fragments, appended to `tree`.
///
/// Returns the line fragments in order, and the total block size they occupy.
/// The caller attaches them — this function does not know whether they belong
/// directly to a block container or to an anonymous block wrapping them.
///
/// # One line at a time
///
/// Lines are built individually rather than measured all at once, because with
/// floats they are not all the same width: CSS 2.1 §9.5 shortens a line box to
/// the space its block position leaves free, so how much text fits on a line
/// depends on where that line ended up, which depends on how much text fit on the
/// lines above it. The loop is the dependency.
///
/// Without floats every band is the full width and this reduces to the greedy
/// single-width break.
///
/// A line fragment is as wide as its content (trailing spaces excluded, §16.6.1)
/// and is offset along the inline axis by the float band's edge and `text-align`.
/// Its shaped glyphs are in the tree's side arena
/// ([`FragmentTree::text_runs`]); its children are the fragments of the inline
/// boxes drawn on it and of the inline-blocks sitting on it.
#[expect(
    clippy::too_many_lines,
    reason = "one loop body: a line is measured, aligned and then every part \
              placed against the same baseline; splitting it passes a dozen \
              locals between functions"
)]
pub(crate) fn layout_lines(
    tree: &mut FragmentTree,
    context: &InlineContext<'_>,
) -> (Vec<FragmentId>, Au) {
    let mut lines = Vec::new();
    let mut block_cursor = context.block_origin;
    let style = context.style;

    let run = context.content.map(|c| c.run);
    let infos: &[AtomicInfo] = context.content.map_or(&[], |c| c.atomics);
    let boxes: &[InlineBox] = run.map_or(&[], |r| &r.boxes);
    let specs: &[AtomicSpec] = run.map_or(&[], |r| &r.atomics);
    let ranges = ranges_of(run, context.text.len(), style, context.node);
    let edge_list = run.map(run_edges).unwrap_or_default();
    let atomic_list: Vec<Atomic> = specs
        .iter()
        .zip(infos)
        .map(|(s, i)| Atomic {
            offset: s.offset,
            width: i.margin_box_inline(),
        })
        .collect();
    let prepared = Prepared::paragraph(context.text, style, &ranges, &edge_list, &atomic_list);

    // `vertical-align: middle | text-top | text-bottom` and the shifts, all as a
    // raise from the line's baseline (the parent's own raise included); `top` and
    // `bottom` stay as they are.
    let effective: Vec<VAlign> = infos
        .iter()
        .zip(specs)
        .map(|(i, sp)| match i.align {
            VAlign::Raise(r) => VAlign::Raise(sp.parent_raise + r),
            VAlign::Middle => VAlign::Raise(
                sp.parent_raise + sp.parent.x_height() / 2 - (i.above() - i.below()) / 2,
            ),
            VAlign::TextTop => {
                VAlign::Raise(sp.parent_raise + sp.parent.metrics().ascent - i.above())
            }
            VAlign::TextBottom => {
                VAlign::Raise(sp.parent_raise - sp.parent.metrics().descent + i.below())
            }
            other => other,
        })
        .collect();

    let strut = style.metrics();
    let strut_above = strut.baseline_in(style.line_height);
    let strut_below = style.line_height - strut_above;
    let mut from = 0usize;
    // `text-indent` is spent by the first line that has content.
    let mut indent = context.indent.after(None);
    // Inline boxes that reach the current line, outermost first.
    let mut active: Vec<usize> = Vec::new();
    let mut next_box = 0usize;
    // The text, kept once there is a line of it.
    let mut paragraph: Option<usize> = None;

    let clones = clones::Clones::of(run, style.rtl);

    // The room that lines are broken for, when that is less than they have.
    let even =
        (style.balance && clones.is_empty() && context.floats.is_none() && context.clamp.is_none())
            .then(|| evenly(&prepared, context))
            .flatten();

    while !prepared.is_done(from) {
        // The band is asked for with the strut's height: the line's own height is
        // not known until its content is (see the module documentation).
        let (start, end) = match context.floats {
            Some(floats) => floats.band(
                block_cursor,
                block_cursor + style.line_height,
                context.available,
            ),
            None => (Au(0), context.available),
        };

        // No room at this block position at all. CSS 2.1 §9.5 moves the line box
        // down past the float rather than overflowing it, and the next band edge
        // is strictly below, so this cannot spin.
        if end <= start
            && let Some(below) = context.floats.and_then(|f| f.next_edge_below(block_cursor))
        {
            block_cursor = below;
            continue;
        }

        let room = end - start;
        let wanted = even.unwrap_or(room) - indent;
        let origin = start + indent;
        let Some((line, again)) = clones.next_line(&prepared, from, wanted, origin) else {
            break;
        };
        // §9.5: "If a shortened line box is too small to contain any content,
        // then the line box is shifted downward (and its width recomputed) until
        // either some content fits or there are no more floats present." The line
        // overflows its room only when its first unbreakable piece does not fit;
        // the next float edge is strictly below, so this cannot spin.
        if line.width > room - indent
            && room < context.available
            && let Some(below) = context.floats.and_then(|f| f.next_edge_below(block_cursor))
        {
            block_cursor = below;
            continue;
        }
        // Progress is guaranteed by `next_line` (it returns a break strictly past
        // `from`), but stopping on a violation is what makes that a property of
        // this loop rather than a comment about another function.
        if line.next <= from {
            break;
        }
        from = line.next;

        // A line with no content exists only where a preserved newline made it
        // (`white-space: pre`); collapsible space on its own generates none
        // (§9.4.2).
        if prepared.is_nothing(&line) {
            continue;
        }

        // `text-align`. Overflowing lines align to their start edge.
        // The indent takes room on the start side.
        let line_indent = std::mem::replace(&mut indent, context.indent.after(Some(line.forced)));
        let indent_left = if style.rtl { Au(0) } else { line_indent };
        // The last line that is shown of more: its mark is part of it.
        let ends = context.clamp == Some(lines.len() + 1) && !prepared.is_done(from);
        let more = if ends {
            mark_width(ELLIPSIS, style)
        } else {
            Au(0)
        };
        let line_width = if ends {
            (line.width + more).min((room - line_indent).max(line.width))
        } else {
            line.width
        };
        let slack = (room - line_indent - line_width).max(Au(0));
        let spaces = prepared.gaps(&line);
        let ended = line.last || line.forced;
        let align = style.align_last.filter(|_| ended).unwrap_or(style.align);
        let justify = align == Align::Justify
            && (!ended || style.align_last == Some(Align::Justify))
            && spaces > 0;
        // Justification spreads the slack over the spaces in whole app units: every
        // space gets `each`, and the first one also what did not divide, so the line
        // is exactly full.
        let n = i32::try_from(spaces).unwrap_or(i32::MAX).max(1);
        let (shift, extra_space, remainder) = match align {
            Align::Justify if justify => {
                let each = slack / n;
                (Au(0), each, slack - each * n)
            }
            Align::Right => (slack, Au(0), Au(0)),
            Align::Center => (slack / 2, Au(0), Au(0)),
            Align::Justify if style.rtl => (slack, Au(0), Au(0)),
            Align::Left | Align::Justify => (Au(0), Au(0), Au(0)),
        };
        // One that is wider than its room sticks out where one reads to.
        let over = line_width - (room - line_indent);
        let shift = if style.rtl && over > Au(0) {
            Au(0) - over
        } else {
            shift + indent_left
        };
        let width = if justify {
            line_width + slack
        } else {
            line_width
        };

        let mut content = prepared.line_runs(&line, extra_space, remainder);
        clones.around(&again, &mut content, width);
        // Only the end edge is marked, and only left to right: an overflowing
        // right-to-left line sticks out to the left of its box.
        let room = room - line_indent;
        let cut = if ends && !style.rtl {
            let end = content.slots.iter().map(|s| s.x1).max();
            let end = end.map(|e| e.min(line.width));
            cut_line(&mut content, ELLIPSIS, style, room, end)
        } else {
            context
                .mark
                .filter(|_| line.width > room && !style.rtl)
                .and_then(|mark| cut_line(&mut content, mark, style, room, None))
        };

        // The inline boxes that reach this line. Boxes are in open order, so
        // those starting before the line's end are exactly a prefix; a box that
        // ended before the line starts is gone for every later line too.
        while let Some(b) = boxes.get(next_box)
            && b.start < line.shown.max(line.start + 1)
        {
            active.push(next_box);
            next_box += 1;
        }
        active.retain(|&i| {
            boxes
                .get(i)
                .is_some_and(|b| b.end > line.start || (b.start == b.end && b.start >= line.start))
        });

        // §10.8.1: every part aligned on the baseline; the line is as tall as the
        // highest top and the lowest bottom.
        let mut above = strut_above;
        let mut below = strut_below;
        // Boxes of a `top` or `bottom` subtree are placed against the finished line;
        // only the subtree's own extent (about its root's baseline) can make the
        // line taller.
        let mut tallest_aligned = Au(0);
        let mut pins: Vec<(usize, Au, Au)> = Vec::new();
        for &i in &active {
            let Some(b) = boxes.get(i) else { continue };
            let a = b.text.metrics().baseline_in(b.text.line_height);
            if let Some(id) = b.deco.pin.id() {
                let (pa, pb) = (a + b.raise, b.text.line_height - a - b.raise);
                match pins.iter_mut().find(|p| p.0 == id) {
                    Some(p) => {
                        p.1 = p.1.max(pa);
                        p.2 = p.2.max(pb);
                    }
                    None => pins.push((id, pa, pb)),
                }
                continue;
            }
            above = above.max(a + b.raise);
            below = below.max(b.text.line_height - a - b.raise);
        }
        for p in &pins {
            tallest_aligned = tallest_aligned.max(p.1 + p.2);
        }
        let extent_of = |pin: text::Pin| {
            pin.id()
                .and_then(|id| pins.iter().find(|p| p.0 == id))
                .map_or((Au(0), Au(0)), |p| (p.1, p.2))
        };
        // Atomic inlines that `vertical-align: top | bottom` take out of the
        // baseline alignment: they only make the line taller if they must.
        for slot in content.slots.iter().filter(|s| s.atomic) {
            if let Some((info, align)) = specs
                .binary_search_by_key(&slot.cluster, |s| s.offset)
                .ok()
                .and_then(|k| infos.get(k).zip(effective.get(k)))
            {
                match *align {
                    VAlign::Raise(r) => {
                        above = above.max(info.above() + r);
                        below = below.max(info.below() - r);
                    }
                    _ => {
                        tallest_aligned = tallest_aligned.max(info.margin_box_block());
                    }
                }
            }
        }
        // A tall top- or bottom-aligned box extends the line below the baseline.
        if tallest_aligned > above + below {
            below = tallest_aligned - above;
        }
        let line_height = above + below;
        let baseline = above;

        let fragment = tree.push(Fragment::new(
            FragmentKind::Line,
            LogicalSize::new(width, line_height),
        ));
        if let Some(f) = tree.get_mut(fragment) {
            f.inline_offset = start + shift;
            f.block_offset = block_cursor;
            f.baseline = baseline;
        }
        for r in &content.runs {
            if r.glyphs.is_empty() {
                continue;
            }
            if r.style == MARK_STYLE {
                let record = TextRun::new(
                    r.font,
                    style.size,
                    r.rtl,
                    context.node,
                    r.inline_offset,
                    baseline,
                    r.width,
                );
                tree.add_text_run(fragment, record, &r.glyphs);
                continue;
            }
            let Some(range) = ranges.get(r.style) else {
                continue;
            };
            let record = TextRun::new(
                r.font,
                range.style.size,
                r.rtl,
                range.node,
                r.inline_offset + range.moved.0,
                baseline + range.moved.1
                    - range.raise
                    - range.deco.pin.raise(
                        extent_of(range.deco.pin),
                        baseline,
                        line_height - baseline,
                    ),
                r.width,
            )
            .with_deco(run_deco(&range.style, range.deco));
            tree.add_text_run(fragment, record, &r.glyphs);
        }

        let mut kids: Vec<FragmentId> = Vec::new();
        // Empty ones may be at the very end of the line, which nothing else is.
        let trailing = boxes.iter().enumerate().skip(next_box);
        let trailing = trailing
            .take_while(|(_, b)| {
                b.start == b.end && b.start <= line.shown && (line.last || b.start < line.next)
            })
            .map(|(i, _)| i);
        let on_line: Vec<usize> = active.iter().copied().chain(trailing).collect();
        // Outermost first: where each is, and what is painted of those that have a look.
        let mut held: Vec<Held> = Vec::new();
        let mut by_cluster: Vec<text::Slot> = Vec::new();
        if !on_line.is_empty() || line.forced {
            by_cluster = content.slots.clone();
            by_cluster.sort_by_key(|s| s.cluster);
        }
        for i in on_line {
            let Some(b) = boxes.get(i) else {
                continue;
            };
            let lo = b.start.max(line.start);
            let hi = b.end.min(line.shown);
            let first = by_cluster.partition_point(|s| s.cluster < lo);
            let last = by_cluster.partition_point(|s| s.cluster < hi);
            let mut x0: Option<Au> = None;
            let mut x1: Option<Au> = None;
            for s in by_cluster.get(first..last).unwrap_or(&[]) {
                x0 = Some(x0.map_or(s.x0, |v| v.min(s.x0)));
                x1 = Some(x1.map_or(s.x1, |v| v.max(s.x1)));
            }
            let (mut left, mut right) = (false, false);
            for e in content.edges.iter().filter(|e| e.owner == i) {
                x0 = Some(x0.map_or(e.x0, |v| v.min(e.x0)));
                x1 = Some(x1.map_or(e.x1, |v| v.max(e.x1)));
                // The first side of a box, unless a block came between.
                let first = e.left != b.text.rtl;
                let there = b.clones || if first { !b.no_start } else { !b.no_end };
                if e.left {
                    left = there;
                } else {
                    right = there;
                }
            }
            let m = b.text.metrics();
            let raise = b.raise
                + b.deco
                    .pin
                    .raise(extent_of(b.deco.pin), baseline, line_height - baseline);
            let block = b.edges.block_start_and_end();
            let top = baseline - raise - m.ascent - block.0;
            let bottom = baseline - raise + m.descent + block.1;
            let is_shown = x0.is_some();
            let (x0, x1) = x0.zip(x1).unwrap_or_else(|| {
                let x = place_in(&by_cluster, first, style.rtl);
                (x, x)
            });
            held.push(Held {
                node: b.node,
                x: (x0 + b.moved.0, x1 + b.moved.0),
                y: (top + b.moved.1, bottom + b.moved.1),
            });
            // An empty box with no edges has no area to paint.
            if !is_shown || !(b.decorated || b.holds) || x1 <= x0 && !b.holds {
                continue;
            }
            let mut f = Fragment::new(
                FragmentKind::Inline { left, right },
                LogicalSize::new(x1 - x0, bottom - top),
            );
            f.node = Some(b.node);
            // The line itself is where the alignment put it.
            f.inline_offset = x0 + b.moved.0;
            f.block_offset = top + b.moved.1;
            kids.push(tree.push(f));
        }
        let breaks = run.map_or(&[][..], |r| &r.breaks);
        let br = breaks.partition_point(|b| b.0 < line.shown);
        if line.forced
            && let Some((at, node)) = breaks.get(br).filter(|b| b.0 < line.next).copied()
        {
            let r = ranges.partition_point(|r| r.end <= at);
            let (text, raise) = ranges.get(r).map_or((style, Au(0)), |r| (r.style, r.raise));
            let (m, y) = (text.metrics(), baseline - raise);
            let x = place_in(&by_cluster, usize::MAX, style.rtl);
            held.push(Held {
                node,
                x: (x, x),
                y: (y - m.ascent, y + m.descent),
            });
        }
        for slot in content
            .slots
            .iter()
            .filter(|s| s.atomic && cut.is_none_or(|c| s.x0 < c))
        {
            let of = specs.binary_search_by_key(&slot.cluster, |s| s.offset);
            let moved = of.ok().and_then(|k| specs.get(k)).map(|s| s.moved);
            let moved = moved.unwrap_or_default();
            if let Some((info, align)) = of.ok().and_then(|k| infos.get(k).zip(effective.get(k)))
                && let Some(f) = tree.get_mut(info.fragment)
            {
                f.inline_offset = slot.x0 + info.margin.inline_start + moved.0;
                f.block_offset = moved.1
                    + match *align {
                        VAlign::Raise(r) => baseline - info.above() - r + info.margin.block_start,
                        VAlign::Top => info.margin.block_start,
                        _ => line_height - info.margin_box_block() + info.margin.block_start,
                    };
                kids.push(info.fragment);
            }
        }
        if !kids.is_empty() {
            tree.set_children(fragment, &kids);
        }
        let paragraph = *paragraph
            .get_or_insert_with(|| tree.add_paragraph(context.text, context.whence.into()));
        let glyphs: Vec<text::Slot> = content
            .slots
            .iter()
            .filter(|s| !s.atomic && cut.is_none_or(|c| s.x0 < c))
            .copied()
            .collect();
        let rtl = content.runs.first().is_some_and(|r| r.rtl);
        tree.set_line_text(
            fragment,
            LineText {
                paragraph,
                held,
                start: line.start,
                next: line.next,
                cells: cells_of(&glyphs, rtl),
                atomics: specs
                    .iter()
                    .zip(infos)
                    .filter(|(s, _)| s.offset >= line.start && s.offset < line.next)
                    .map(|(s, i)| (s.offset, i.fragment))
                    .collect(),
            },
        );

        lines.push(fragment);
        block_cursor += line_height;
        if ends {
            break;
        }
    }

    (lines, block_cursor - context.block_origin)
}

/// Where something with no width is on a line that comes before slot `at` of it.
fn place_in(slots: &[text::Slot], at: usize, rtl: bool) -> Au {
    let (before, after) = slots.split_at(at.min(slots.len()));
    let of = |s: &text::Slot, end: bool| if end == rtl { s.x0 } else { s.x1 };
    let before = before.last().map(|s| of(s, true));
    before
        .or_else(|| after.first().map(|s| of(s, false)))
        .unwrap_or(Au(0))
}

/// The decoration lines of text in `style`, as geometry from the baseline.
///
/// The thickness is a sixteenth of the font size, rounded to whole pixels and at
/// least one. An underline sits half way down the descent, an overline at the
/// top of the ascent and a line-through a little over a quarter of the ascent
/// above the baseline. Integer app-unit arithmetic throughout.
pub(crate) fn run_deco(style: &TextStyle, deco: Deco) -> RunDeco {
    if deco.is_none() {
        return RunDeco::default();
    }
    let m = style.metrics();
    let half = px(1) / 2;
    let thickness = px((style.size / 16 + half).to_px().max(1));
    // To whole pixels, half away from zero.
    let snap = |v: Au| {
        if v < Au(0) {
            Au(0) - px((Au(0) - v + half).to_px())
        } else {
            px((v + half).to_px())
        }
    };
    RunDeco {
        under: deco.under,
        over: deco.over,
        through: deco.through,
        thickness,
        under_top: snap((m.descent / 2 - thickness / 2).max(thickness)),
        over_top: Au(0) - m.ascent,
        through_top: snap(Au(0) - m.ascent * 3 / 10 - thickness / 2),
    }
}

/// The preferred minimum and maximum inline sizes of a run (CSS 2.1 §10.3.5):
/// the text, the box edges, and the inline-blocks as wide as `width_of` says.
#[must_use]
pub(crate) fn run_intrinsic(
    run: &InlineRunData,
    style: TextStyle,
    width_of: &dyn Fn(NodeId) -> Au,
) -> (Au, Au) {
    let ranges = ranges_of(Some(run), run.text.len(), style, None);
    let edges = run_edges(run);
    let atomics: Vec<Atomic> = run
        .atomics
        .iter()
        .map(|a| Atomic {
            offset: a.offset,
            width: if a.over.is_some() {
                Au(0)
            } else {
                width_of(a.node)
            },
        })
        .collect();
    Prepared::paragraph(&run.text, style, &ranges, &edges, &atomics)
        .intrinsic(Indent::new(run.indent.as_ref(), Au(0)))
}

/// The text content of `node`'s subtree, in document order.
///
/// Concatenated rather than kept as separate runs, because Phase 6 has no inline
/// boxes — a `<span>` inside a paragraph contributes its text and nothing else.
/// That is wrong the moment a span has its own font size or padding, and it is
/// the next thing inline layout needs rather than a permanent simplification.
#[must_use]
pub fn collect_text(arena: &Arena, node: NodeId) -> String {
    let mut out = String::new();
    // Iterative, like every other walk in this crate.
    let mut stack = vec![node];
    let mut ordered = Vec::new();
    while let Some(id) = stack.pop() {
        ordered.push(id);
        let Some(n) = arena.get(id) else { continue };
        let mut child = n.first_child();
        let mut kids = Vec::new();
        while let Some(c) = child {
            kids.push(c);
            child = arena.get(c).and_then(px_dom::Node::next_sibling);
        }
        for kid in kids.into_iter().rev() {
            stack.push(kid);
        }
    }
    for id in ordered {
        if let Some(n) = arena.get(id)
            && let Some(t) = n.text()
        {
            out.push_str(t);
        }
    }
    out
}

/// Process the white space of a run of text for `white-space` (CSS Text 3,
/// section 4.1, phase I).
///
/// - `normal`, `nowrap`: runs of spaces, tabs and newlines become one space and
///   leading and trailing space is removed (see [`collapse_whitespace`]).
/// - `pre-line`: spaces and tabs collapse and are removed around newlines;
///   newlines stay and force breaks.
/// - `pre`, `pre-wrap`, `break-spaces`: everything is kept, and CR LF becomes LF.
#[must_use]
pub fn collapse_for(text: &str, white_space: WhiteSpace) -> String {
    match white_space {
        WhiteSpace::Normal | WhiteSpace::Nowrap => collapse_whitespace(text),
        WhiteSpace::PreLine => {
            let mut out = String::with_capacity(text.len());
            let mut pending_space = false;
            let mut chars = text.chars().peekable();
            while let Some(ch) = chars.next() {
                match ch {
                    '\r' if chars.peek() == Some(&'\n') => {}
                    '\n' | '\r' => {
                        pending_space = false;
                        while out.ends_with(' ') {
                            out.pop();
                        }
                        out.push('\n');
                    }
                    ' ' | '\t' => pending_space = true,
                    c => {
                        if pending_space && !out.is_empty() && !out.ends_with('\n') {
                            out.push(' ');
                        }
                        pending_space = false;
                        out.push(c);
                    }
                }
            }
            out
        }
        WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::BreakSpaces => {
            let mut out = String::with_capacity(text.len());
            let mut chars = text.chars().peekable();
            while let Some(ch) = chars.next() {
                match ch {
                    '\r' => {
                        if chars.peek() != Some(&'\n') {
                            out.push('\n');
                        }
                    }
                    c => out.push(c),
                }
            }
            out
        }
    }
}

/// Whether a processed run has nothing to lay out: nothing at all when white
/// space is preserved, nothing but collapsible space otherwise.
#[must_use]
pub fn is_blank(text: &str, white_space: WhiteSpace) -> bool {
    match white_space {
        WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::BreakSpaces => text.is_empty(),
        WhiteSpace::PreLine => text.trim_matches([' ', '\t']).is_empty(),
        WhiteSpace::Normal | WhiteSpace::Nowrap => text.trim().is_empty(),
    }
}

/// Collapse white space per CSS 2.1 §16.6.1 for `white-space: normal`.
///
/// Runs of spaces, tabs and newlines become a single space, and leading and
/// trailing space is removed. Markup is written with indentation, so without this
/// every `<div>\n  text\n</div>` measures as if its indentation were content —
/// which would make every box in the vendored corpus wider than its reference.
#[must_use]
pub fn collapse_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            in_space = true;
        } else {
            if in_space && !out.is_empty() {
                out.push(' ');
            }
            in_space = false;
            out.push(ch);
        }
    }
    out
}

/// The line height for `style`, in app units: `normal` from the font's own
/// metrics, a number times the font size, or a length. See
/// [`TextStyle::of`].
#[must_use]
pub fn line_height_of(style: &ComputedValues) -> Au {
    text::TextStyle::of(style).line_height
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::px;

    /// 10px Ahem with a 12px line: an em is 10px wide, so "abc" is 30px.
    fn style() -> TextStyle {
        let mut s = TextStyle::initial();
        s.size = px(10);
        s.line_height = px(12);
        s
    }

    fn context<'a>(text: &'a str, available_px: i32) -> InlineContext<'a> {
        InlineContext {
            text,
            style: style(),
            node: None,
            available: px(available_px),
            floats: None,
            block_origin: Au(0),
            content: None,
            whence: &[],
            indent: Indent::default(),
            mark: None,
            clamp: None,
        }
    }

    /// The width of each line a context produces, in order.
    fn widths(context: &InlineContext<'_>) -> Vec<Au> {
        let mut tree = FragmentTree::new();
        let (lines, _) = layout_lines(&mut tree, context);
        lines
            .into_iter()
            .filter_map(|id| tree.get(id).map(|f| f.size.inline))
            .collect()
    }

    #[test]
    fn inline_text_that_fits_is_one_line() {
        assert_eq!(widths(&context("abc", 100)), vec![px(30)]);
    }

    #[test]
    fn inline_text_breaks_greedily_at_spaces() {
        // Words are 30px; "foo bar" is 70px. At 80px "foo bar" fits and
        // "baz" would make 110.
        let lines = widths(&context("foo bar baz", 80));
        assert_eq!(lines, vec![px(70), px(30)]);
    }

    #[test]
    fn inline_trailing_space_does_not_widen_a_broken_line() {
        let lines = widths(&context("foo bar", 40));
        assert_eq!(lines, vec![px(30), px(30)]);
    }

    #[test]
    fn inline_an_unbreakable_word_overflows_rather_than_breaking() {
        let lines = widths(&context("abcdefgh", 20));
        assert_eq!(lines, vec![px(80)]);
    }

    #[test]
    fn inline_empty_text_produces_no_lines() {
        assert!(widths(&context("", 100)).is_empty());
        assert!(widths(&context("   ", 100)).is_empty());
    }

    /// §9.5: a line box shortens to the space a float leaves it.
    #[test]
    fn inline_a_float_shortens_the_lines_beside_it() {
        let mut floats = crate::float::FloatContext::new();
        // 40px wide and 12px tall: exactly one line box deep.
        floats.place(
            crate::float::FloatSide::Start,
            crate::geom::LogicalSize::new(px(40), px(12)),
            Au(0),
            px(100),
        );

        let mut context = context("foo bar baz", 100);
        context.floats = Some(&floats);

        let mut tree = FragmentTree::new();
        let (lines, _) = layout_lines(&mut tree, &context);

        // Without the float "foo bar" is 70px and fits 100, "baz" would not.
        // With it the first line has 60px: only "foo" fits.
        assert_eq!(lines.len(), 2, "the float pushed a word onto another line");
        assert_eq!(tree.get(lines[0]).map(|f| f.inline_offset), Some(px(40)));
        assert_eq!(
            tree.get(lines[1]).map(|f| f.inline_offset),
            Some(px(0)),
            "the second line is below the float and starts at the edge"
        );
    }

    /// A float leaving no room at all moves the line down rather than overlapping.
    #[test]
    fn inline_a_full_width_float_pushes_the_line_below_it() {
        let mut floats = crate::float::FloatContext::new();
        floats.place(
            crate::float::FloatSide::Start,
            crate::geom::LogicalSize::new(px(100), px(50)),
            Au(0),
            px(100),
        );

        let mut context = context("foo", 100);
        context.floats = Some(&floats);

        let mut tree = FragmentTree::new();
        let (lines, height) = layout_lines(&mut tree, &context);
        assert_eq!(lines.len(), 1);
        assert_eq!(tree.get(lines[0]).map(|f| f.block_offset), Some(px(50)));
        assert_eq!(height, px(62), "the height includes the space skipped");
    }

    /// The run starts where its container's cursor is, not at zero.
    #[test]
    fn inline_the_block_origin_offsets_the_first_line() {
        let mut context = context("foo", 100);
        context.block_origin = px(33);
        let mut tree = FragmentTree::new();
        let (lines, height) = layout_lines(&mut tree, &context);
        assert_eq!(tree.get(lines[0]).map(|f| f.block_offset), Some(px(33)));
        assert_eq!(height, px(12), "the height is the run's, not the offset's");
    }

    #[test]
    fn inline_whitespace_collapses_to_single_spaces() {
        assert_eq!(collapse_whitespace("  foo \n  bar  "), "foo bar");
        assert_eq!(collapse_whitespace("foo"), "foo");
        assert_eq!(collapse_whitespace("\n\t "), "");
    }

    #[test]
    fn inline_lines_stack_by_line_height() {
        let mut tree = FragmentTree::new();
        let (lines, total) = layout_lines(&mut tree, &context("foo bar baz", 40));
        assert_eq!(lines.len(), 3);
        assert_eq!(total, px(36), "three lines at 12px");

        let first = tree.get(lines[0]).expect("resolves");
        let second = tree.get(lines[1]).expect("resolves");
        assert_eq!(first.block_offset, px(0));
        assert_eq!(second.block_offset, px(12));
        assert_eq!(first.kind, FragmentKind::Line);
    }
}
