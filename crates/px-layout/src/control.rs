//! Form controls: how big one is when nothing says so, and where its baseline is.
//!
//! A control is a box like any other from the outside (margins, borders, padding, a
//! stated `width`) and replaced from the inside: what is in it is not the page's
//! content, so layout only needs the natural size of its content box. That comes from
//! its font: a field is so many characters wide and so many lines high, a menu is as
//! wide as its widest option. Paint draws the inside (`px-paint`'s `control` module),
//! from the same [`FieldText`] this module lays out, so a caret is where the letters
//! are.
//!
//! `<button>` is not one of these: its content is the page's, laid out by
//! [`crate::block`], which centres it.
//!
//! What a control holds never changes its size, so typing needs no layout.

use std::cell::RefCell;
use std::collections::BTreeMap;

use app_units::Au;
use px_dom::NodeId;
use px_dom::form::{Forms, Kind, Row, TextKind};
use px_text::linebreak::{OverflowWrap, WhiteSpace};
use style::properties::ComputedValues;
use style::values::computed::{Appearance, Size};

use crate::geom::px;
use crate::replaced::Inputs;
use crate::text::{Align, LineContent, LineRun, Prepared, TextStyle, font_of};

/// White space as a field of several lines has it: kept, and wrapped.
pub const WRAPS: WhiteSpace = WhiteSpace::PreWrap;

/// The size of a control's content when the page states none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Natural {
    /// So many characters wide and lines high.
    Field { cols: u32, rows: u32 },
    /// As wide as the widest of these, and so many lines high.
    /// `beside` is the px next to them for an arrow or a scrollbar.
    Texts {
        texts: Vec<String>,
        rows: u32,
        beside: i32,
    },
    /// So many px.
    Fixed { w: i32, h: i32 },
}

/// The px at the end of a menu that its arrow has to itself.
pub const MENU_ARROW: i32 = 18;

/// The [`Natural`] size of each control in `forms` that is laid out as one.
#[must_use]
pub fn naturals(forms: &Forms) -> BTreeMap<NodeId, Natural> {
    let one = |texts, beside| Natural::Texts {
        texts,
        rows: 1,
        beside,
    };
    forms
        .controls()
        .iter()
        .filter_map(|c| {
            // The text of a `<button>` is the page's own.
            let natural = match c.kind {
                Kind::Text(_) => Natural::Field {
                    cols: c.size,
                    rows: 1,
                },
                Kind::Area { cols, rows } => Natural::Field { cols, rows },
                Kind::Checkbox | Kind::Radio => Natural::Fixed { w: 13, h: 13 },
                Kind::Range => Natural::Fixed { w: 129, h: 16 },
                Kind::Menu => one(
                    c.choices.iter().map(|o| o.label.clone()).collect(),
                    MENU_ARROW,
                ),
                Kind::List { rows, .. } => Natural::Texts {
                    texts: c
                        .rows()
                        .iter()
                        .map(|r| match r {
                            Row::Group(l) => (*l).to_string(),
                            // Under a group they are set in.
                            Row::Choice(_, o) if o.group.is_some() => format!("    {}", o.label),
                            Row::Choice(_, o) => o.label.clone(),
                        })
                        .collect(),
                    rows,
                    beside: if c.rows().len() > rows as usize { 8 } else { 0 },
                },
                Kind::Submit | Kind::Reset | Kind::Button | Kind::Image | Kind::File
                    if c.is_input =>
                {
                    one(vec![c.label.clone()], 0)
                }
                _ => return None,
            };
            Some((c.node, natural))
        })
        .collect()
}

thread_local! {
    static TABLE: RefCell<BTreeMap<NodeId, Natural>> = const { RefCell::new(BTreeMap::new()) };
}

/// Make `table` the controls layout sees; an empty one takes them away.
pub(crate) fn install(table: BTreeMap<NodeId, Natural>) {
    TABLE.with(|t| *t.borrow_mut() = table);
}

fn natural(node: NodeId) -> Option<Natural> {
    TABLE.with(|t| t.borrow().get(&node).cloned())
}

/// Whether layout sizes this element as a control.
pub(crate) fn is_control(node: NodeId) -> bool {
    TABLE.with(|t| t.borrow().contains_key(&node))
}

/// How wide a character is taken to be when a field says how many it is wide.
fn column(style: &TextStyle) -> Au {
    let zero = Prepared::new("0", *style).intrinsic().1;
    if zero > Au(0) { zero } else { style.size / 2 }
}

/// [`TextStyle`] of what is in the control `node`.
#[must_use]
pub fn style_of(dom: px_css::view::Dom<'_>, node: NodeId, many_lines: bool) -> Option<TextStyle> {
    Some(text_style(
        &*crate::block::computed_style(dom, node)?,
        many_lines,
    ))
}

/// The text style of what is in a control: white space as typed, whatever the page says.
fn text_style(style: &ComputedValues, many_lines: bool) -> TextStyle {
    let mut t = TextStyle::of(style);
    t.breaking.white_space = match (many_lines, t.breaking.white_space) {
        (false, _) => WhiteSpace::Pre,
        (true, WhiteSpace::Nowrap | WhiteSpace::Pre) => WhiteSpace::Pre,
        (true, _) => WhiteSpace::PreWrap,
    };
    if many_lines && t.breaking.white_space == WhiteSpace::PreWrap {
        t.breaking.overflow_wrap = OverflowWrap::BreakWord;
    }
    t.align = match t.align {
        Align::Justify => Align::Left,
        a => a,
    };
    t
}

fn natural_size(natural: &Natural, style: &ComputedValues) -> (Au, Au) {
    match natural {
        Natural::Field { cols, rows } => {
            let t = text_style(style, false);
            let n = |v: u32| i32::try_from(v).unwrap_or(1000);
            (column(&t) * n(*cols), t.line_height * n(*rows))
        }
        Natural::Texts {
            texts,
            rows,
            beside,
        } => {
            let t = text_style(style, false);
            let widest = texts
                .iter()
                .map(|s| Prepared::new(s, t).intrinsic().1)
                .max()
                .unwrap_or(Au(0));
            let beside = if style.clone_appearance() == Appearance::None {
                Au(0)
            } else {
                px(*beside)
            };
            (
                widest + beside,
                t.line_height * i32::try_from(*rows).unwrap_or(1),
            )
        }
        Natural::Fixed { w, h } => (px(*w), px(*h)),
    }
}

/// The used content-box size of a control, or `None` when `i` is about something else.
pub(crate) fn used_size(i: &Inputs<'_>) -> Option<(Au, Au)> {
    use style::computed_values::box_sizing::T as BoxSizing;
    let natural = natural(i.node_id)?;
    let border_box = i.style.clone_box_sizing() == BoxSizing::BorderBox;
    let stated = |size: &Size, basis: Option<Au>, surround: Au| match size {
        Size::LengthPercentage(lp) => lp.0.maybe_to_used_value(basis).map(|v| {
            if border_box {
                (v - surround).max(Au(0))
            } else {
                v
            }
        }),
        _ => None,
    };
    let w = stated(&i.style.clone_width(), Some(i.containing), i.surround.0);
    let h = stated(&i.style.clone_height(), i.containing_block, i.surround.1);
    let own = if w.is_some() && h.is_some() {
        (Au(0), Au(0))
    } else {
        natural_size(&natural, i.style)
    };
    let clamp = |v: Au, (min, max): (Au, Option<Au>)| max.map_or(v, |m| v.min(m)).max(min);
    Some((
        clamp(w.unwrap_or(own.0), i.width_bounds),
        clamp(h.unwrap_or(own.1), i.height_bounds),
    ))
}

/// The baseline of a control from the top of its content box, `height` high: that of its
/// text, and the bottom of a box to tick. `None` for one the page draws itself, which sits
/// on the line with its bottom margin edge.
pub(crate) fn baseline(node: NodeId, style: &ComputedValues, height: Au) -> Option<Au> {
    let rows = match natural(node)? {
        Natural::Field { rows, .. } | Natural::Texts { rows, .. } => rows,
        Natural::Fixed { .. } if style.clone_appearance() == Appearance::None => return None,
        Natural::Fixed { .. } => return Some(height),
    };
    let t = text_style(style, rows > 1);
    let above = if rows > 1 {
        Au(0)
    } else {
        centred(height, t.line_height)
    };
    Some(above + t.metrics().baseline_in(t.line_height))
}

/// Where something `inner` high starts in the middle of something `outer` high.
#[must_use]
pub fn centred(outer: Au, inner: Au) -> Au {
    (outer - inner) / 2
}

/// The text of a control, laid out in its content box.
pub struct FieldText {
    pub lines: Vec<FieldLine>,
    pub line_height: Au,
    /// The baseline from the top of a line.
    pub baseline: Au,
    /// The widest line.
    pub width: Au,
}

/// One line of a [`FieldText`].
pub struct FieldLine {
    /// Bytes of the text.
    pub start: usize,
    /// Up to its line break, which is not in it.
    pub end: usize,
    /// Where it begins, from the left of the box.
    pub x: Au,
    pub width: Au,
    pub runs: Vec<LineRun>,
    /// `(first byte, left, right)` of each cluster, in the order they are drawn, from
    /// the start of the line.
    cells: Vec<Cell>,
    rtl: bool,
    /// The next line goes on without a line break between.
    wraps: bool,
}

#[derive(Clone, Copy, Debug)]
struct Cell {
    at: usize,
    x0: Au,
    x1: Au,
    rtl: bool,
}

impl FieldText {
    /// `text` in a box `width` wide.
    #[must_use]
    pub fn new(text: &str, style: TextStyle, width: Au) -> FieldText {
        let prepared = Prepared::new(text, style);
        let mut lines = Vec::new();
        let mut from = 0;
        let mut broke = true;
        while let Some(mut l) = prepared.next_line(from, width) {
            // The spaces a line ends in are for the caret to go through here.
            let end = text.get(l.start..l.next).map_or(l.content_end, |s| {
                l.start + s.trim_end_matches(['\n', '\r']).len()
            });
            l.content_end = end;
            let LineContent { runs, slots, .. } = prepared.line_runs(&l, Au(0), Au(0));
            let line_width = slots.iter().map(|s| s.x1).max().unwrap_or(Au(0));
            let mut cells: Vec<Cell> = Vec::with_capacity(slots.len());
            for s in &slots {
                match cells.last_mut() {
                    // The glyphs of one cluster are one cell.
                    Some(c) if c.at == s.cluster => c.x1 = c.x1.max(s.x1),
                    _ => cells.push(Cell {
                        at: s.cluster,
                        x0: s.x0,
                        x1: s.x1,
                        rtl: false,
                    }),
                }
            }
            for i in 0..cells.len() {
                let (Some(a), b) = (cells.get(i).copied(), cells.get(i + 1).copied()) else {
                    continue;
                };
                let before = i.checked_sub(1).and_then(|p| cells.get(p)).copied();
                let rtl = match (b, before) {
                    (Some(b), _) => b.at < a.at,
                    (None, Some(p)) => p.at > a.at,
                    (None, None) => runs.first().is_some_and(|r| r.rtl),
                };
                if let Some(c) = cells.get_mut(i) {
                    c.rtl = rtl;
                }
            }
            lines.push(FieldLine {
                start: l.start,
                end,
                x: Au(0),
                width: line_width,
                runs,
                cells,
                rtl: style.rtl,
                wraps: !l.forced && !l.last,
            });
            broke = l.forced;
            from = l.next;
        }
        // Text that ends in a line break has an empty line after it, and no text has one.
        if broke {
            lines.push(FieldLine {
                start: text.len(),
                end: text.len(),
                x: Au(0),
                width: Au(0),
                runs: Vec::new(),
                cells: Vec::new(),
                rtl: style.rtl,
                wraps: false,
            });
        }
        for l in &mut lines {
            let spare = (width - l.width).max(Au(0));
            l.x = match style.align {
                Align::Left | Align::Justify => Au(0),
                Align::Right => spare,
                Align::Center => spare / 2,
            };
        }
        FieldText {
            width: lines.iter().map(|l| l.x + l.width).max().unwrap_or(Au(0)),
            line_height: style.line_height,
            baseline: style.metrics().baseline_in(style.line_height),
            lines,
        }
    }

    /// How high it is.
    #[must_use]
    pub fn height(&self) -> Au {
        self.line_height * i32::try_from(self.lines.len()).unwrap_or(i32::MAX)
    }

    /// The line byte `at` is on. Where one line wraps into the next it is the next.
    #[must_use]
    pub fn line_of(&self, at: usize) -> usize {
        self.lines.iter().rposition(|l| l.start <= at).unwrap_or(0)
    }

    /// Where a caret before byte `at` is: the left of it, and its line.
    #[must_use]
    pub fn caret(&self, at: usize) -> (Au, usize) {
        let n = self.line_of(at);
        let Some(l) = self.lines.get(n) else {
            return (Au(0), 0);
        };
        (l.x + l.caret(at), n)
    }

    /// The byte a point of the text is at: the nearest place for a caret.
    #[must_use]
    pub fn byte_at(&self, x: Au, y: Au) -> usize {
        let n = if y <= Au(0) || self.line_height <= Au(0) {
            0
        } else {
            usize::try_from(y / self.line_height).unwrap_or(0)
        };
        let n = n.min(self.lines.len().saturating_sub(1));
        self.lines.get(n).map_or(0, |l| l.byte_at(x - l.x))
    }

    /// The parts of the text between two bytes, a box to each: left, width and line.
    #[must_use]
    pub fn boxes(&self, from: usize, to: usize) -> Vec<(Au, Au, usize)> {
        let mut out: Vec<(Au, Au, usize)> = Vec::new();
        for (n, l) in self.lines.iter().enumerate() {
            if l.end < from || l.start >= to {
                continue;
            }
            for c in l.cells.iter().filter(|c| c.at >= from && c.at < to) {
                match out.last_mut() {
                    Some((x, w, m)) if *m == n && *x + *w == l.x + c.x0 => *w += c.x1 - c.x0,
                    _ => out.push((l.x + c.x0, c.x1 - c.x0, n)),
                }
            }
            // A chosen line break shows as a sliver, so that an empty line does.
            if !l.wraps && l.end >= from && l.end < to {
                out.push((l.x + l.caret(l.end), self.line_height / 4, n));
            }
        }
        out
    }
}

impl FieldLine {
    /// The last byte a caret on this line can be before. The end of a line that wraps is
    /// the start of the next one.
    #[must_use]
    pub fn last(&self) -> usize {
        if self.wraps {
            self.cells.iter().map(|c| c.at).max().unwrap_or(self.start)
        } else {
            self.end
        }
    }

    fn caret(&self, at: usize) -> Au {
        let edge = |c: &Cell, before: bool| if before == c.rtl { c.x1 } else { c.x0 };
        if let Some(c) = self.cells.iter().find(|c| c.at == at) {
            return edge(c, true);
        }
        // After the last character before it.
        let last = self.cells.iter().filter(|c| c.at < at).max_by_key(|c| c.at);
        match last {
            Some(c) => edge(c, false),
            None if self.rtl => self.width,
            None => Au(0),
        }
    }

    fn byte_at(&self, x: Au) -> usize {
        // Every place a caret can stand, and the nearest of them.
        let mut best = (self.last(), abs(x - self.caret(self.last())));
        for c in &self.cells {
            let d = abs(x - self.caret(c.at));
            if d < best.1 {
                best = (c.at, d);
            }
        }
        best.0
    }
}

fn abs(v: Au) -> Au {
    if v < Au(0) { Au(0) - v } else { v }
}

/// Whether the font of a style can be drawn at all.
#[must_use]
pub fn has_font(style: &TextStyle) -> bool {
    font_of(style.font).is_some()
}

/// What a password shows for `text`, and where in it byte `at` of the text is.
#[must_use]
pub fn masked(text: &str, at: usize) -> (String, usize) {
    const DOT: char = '\u{2022}';
    let shown: String = text.chars().map(|_| DOT).collect();
    let before = text.char_indices().take_while(|(i, _)| *i < at).count();
    (shown, before * DOT.len_utf8())
}

/// The byte of `text` that byte `at` of its masked form stands for.
#[must_use]
pub fn unmasked(text: &str, at: usize) -> usize {
    text.char_indices()
        .nth(at / '\u{2022}'.len_utf8())
        .map_or(text.len(), |(i, _)| i)
}

/// Whether what is typed in a control of this kind is hidden.
#[must_use]
pub fn is_hidden(kind: Kind) -> bool {
    kind == Kind::Text(TextKind::Password)
}
