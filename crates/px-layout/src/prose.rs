//! The text of a page as a reader has it: one string, in reading order, and where each
//! piece of it is.
//!
//! Selecting, copying and finding all speak of ranges of that string, in bytes. It
//! depends on the document and its style, and not on where lines break, so a range keeps
//! its meaning when the window is resized or the page is laid out again.
//!
//! What is between boxes is what HTML's `innerText` puts there: a line break around a
//! block, an empty line around a paragraph, a tab between the cells of a row. Text inside
//! an inline-block is where the inline-block is. The insides of form controls and
//! pictures are not text of the page.
//!
//! [`Piece`]s are what can be shown of it: the part of one line that is one stretch of
//! the string, with the place of each character on it.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::sync::OnceLock;

use px_dom::{Arena, NodeId};

use crate::fragment::{FragmentId, FragmentKind, FragmentTree};
use crate::geom::Au;
use crate::scroll::SpaceId;
use crate::text::Slot;
use crate::whence::Whence;

/// The room of one cluster on a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    /// Its first byte, in whatever text the line is of.
    pub at: usize,
    pub x0: Au,
    pub x1: Au,
    pub rtl: bool,
}

/// The cells of a line, left to right. `rtl` is the direction of one that has no
/// neighbour to tell it by.
pub(crate) fn cells_of(slots: &[Slot], rtl: bool) -> Vec<Cell> {
    let mut cells: Vec<Cell> = Vec::with_capacity(slots.len());
    for s in slots {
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
            (None, None) => rtl,
        };
        if let Some(c) = cells.get_mut(i) {
            c.rtl = rtl;
        }
    }
    cells
}

/// Where a caret before byte `at` stands among `cells`, or `None` where there are none.
pub(crate) fn caret_in(cells: &[Cell], at: usize) -> Option<Au> {
    let edge = |c: &Cell, before: bool| if before == c.rtl { c.x1 } else { c.x0 };
    if let Some(c) = cells.iter().find(|c| c.at == at) {
        return Some(edge(c, true));
    }
    // After the last character before it, or before the first of all.
    let last = cells.iter().filter(|c| c.at < at).max_by_key(|c| c.at);
    match last {
        Some(c) => Some(edge(c, false)),
        None => cells.iter().min_by_key(|c| c.at).map(|c| edge(c, true)),
    }
}

/// The part of an inline element that is on one line, whether anything of it is painted or
/// not, measured from the corner of the line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Held {
    pub node: NodeId,
    /// Its left edge and its right one: with its borders and its padding.
    pub x: (Au, Au),
    pub y: (Au, Au),
}

/// What a line fragment keeps of the text it shows.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LineText {
    /// The text of its paragraph, an index into [`FragmentTree`]'s.
    pub paragraph: usize,
    /// Its bytes of it, up to the start of the next line.
    pub start: usize,
    pub next: usize,
    pub cells: Vec<Cell>,
    /// The inline elements on it, a `<br>` too, outermost first.
    pub held: Vec<Held>,
    /// The inline-blocks on it: where each is in the text, and its box.
    pub atomics: Vec<(usize, FragmentId)>,
}

/// A stretch of the text on one line.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub range: Range<usize>,
    /// The line it is on.
    pub line: FragmentId,
    /// The line, unscrolled: `x` is what the cells are measured from.
    pub x: Au,
    pub y: Au,
    pub height: Au,
    pub space: SpaceId,
    /// The element whose block the line is in.
    pub node: Option<NodeId>,
    cells: Vec<Cell>,
}

impl Piece {
    /// The left and right edge of what is shown of it.
    #[must_use]
    pub fn span(&self) -> (Au, Au) {
        let left = self.cells.iter().map(|c| c.x0).min().unwrap_or(Au(0));
        let right = self.cells.iter().map(|c| c.x1).max().unwrap_or(left);
        (self.x + left, self.x + right)
    }

    /// The place for a caret nearest to `x`.
    #[must_use]
    pub fn at(&self, x: Au) -> usize {
        let x = x - self.x;
        let far = |at: usize| caret_in(&self.cells, at).map(|c| if c < x { x - c } else { c - x });
        self.cells
            .iter()
            .map(|c| c.at)
            .chain([self.end()])
            .filter_map(|at| Some((far(at)?, at)))
            .min()
            .map_or(self.range.start, |(_, at)| at)
    }

    /// Where a caret before this byte is, from the left of the page.
    #[must_use]
    pub fn caret(&self, at: usize) -> Option<Au> {
        if self.cells.is_empty() {
            return (at == self.range.start).then_some(self.x);
        }
        let on = self.range.start <= at && at <= self.range.end;
        caret_in(&self.cells, at).filter(|_| on).map(|x| self.x + x)
    }

    /// After its last character that is shown.
    fn end(&self) -> usize {
        self.range.end
    }

    /// The left and right edges of the parts of it that are in `range`.
    #[must_use]
    pub fn boxes(&self, range: &Range<usize>) -> Vec<(Au, Au)> {
        let mut out: Vec<(Au, Au)> = Vec::new();
        for c in self.cells.iter().filter(|c| range.contains(&c.at)) {
            let (x0, x1) = (self.x + c.x0, self.x + c.x1);
            match out.last_mut() {
                Some(last) if last.1 == x0 => last.1 = x1,
                _ => out.push((x0, x1)),
            }
        }
        out
    }
}

/// A part of the text that is of one node.
#[derive(Clone, Debug, PartialEq)]
struct Stretch {
    range: Range<usize>,
    whence: Whence,
    /// How many bytes of what was laid out of the node are before it, on other lines.
    before: usize,
}

/// The place right before or after a node in what it is in.
fn beside(arena: &Arena, node: NodeId, after: bool) -> Option<(NodeId, usize)> {
    let parent = arena.get(node)?.parent()?;
    let index = arena.children(parent)?.iter().position(|c| *c == node)?;
    Some((parent, index + usize::from(after)))
}

/// How two stretches of text are kept apart, weakest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Gap {
    None,
    Tab,
    Line,
    Blank,
}

/// The text of a page. See the module documentation.
#[derive(Clone, Debug, Default)]
pub struct PageText {
    text: String,
    pieces: Vec<Piece>,
    lines: BTreeMap<FragmentId, Vec<usize>>,
    /// The nodes it is of, in order.
    stretches: Vec<Stretch>,
    /// What the page does not let be selected, in order.
    apart: Vec<Range<usize>>,
    folded: OnceLock<Folded>,
    /// The same without accents.
    plain: OnceLock<Folded>,
}

/// The text as it is searched: lower case, any white space one space. With the byte of
/// the text that each byte of it came from.
#[derive(Clone, Debug, Default)]
struct Folded {
    text: String,
    from: Vec<usize>,
}

/// The letter that a small one is without its accents, and whatever else is in it or through
/// it that not every keyboard has.
fn bare(c: char) -> char {
    match c {
        'à'..='å' | 'ā' | 'ă' | 'ą' | 'ǎ' | 'ǟ' | 'ǡ' | 'ǻ' | 'ȁ' | 'ȃ' | 'ȧ' | 'ḁ' => {
            'a'
        }
        'ạ' | 'ả' | 'ấ' | 'ầ' | 'ẩ' | 'ẫ' | 'ậ' | 'ắ' | 'ằ' | 'ẳ' | 'ẵ' | 'ặ' => {
            'a'
        }
        'ḃ' | 'ḅ' | 'ḇ' => 'b',
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' | 'ḉ' => 'c',
        'ď' | 'đ' | 'ḋ' | 'ḍ' | 'ḏ' | 'ḑ' | 'ḓ' => 'd',
        'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' | 'ȅ' | 'ȇ' | 'ȩ' | 'ḕ' | 'ḗ' | 'ḙ' | 'ḛ' => {
            'e'
        }
        'ḝ' | 'ẹ' | 'ẻ' | 'ẽ' | 'ế' | 'ề' | 'ể' | 'ễ' | 'ệ' => 'e',
        'ḟ' => 'f',
        'ĝ' | 'ğ' | 'ġ' | 'ģ' | 'ǧ' | 'ǵ' | 'ḡ' => 'g',
        'ĥ' | 'ħ' | 'ȟ' | 'ḣ' | 'ḥ' | 'ḧ' | 'ḩ' | 'ḫ' | 'ẖ' => 'h',
        'ì'..='ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' | 'ǐ' | 'ȉ' | 'ȋ' | 'ḭ' | 'ḯ' | 'ỉ' | 'ị' => {
            'i'
        }
        'ĵ' | 'ǰ' => 'j',
        'ķ' | 'ǩ' | 'ḱ' | 'ḳ' | 'ḵ' => 'k',
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' | 'ḷ' | 'ḹ' | 'ḻ' | 'ḽ' => 'l',
        'ḿ' | 'ṁ' | 'ṃ' => 'm',
        'ñ' | 'ń' | 'ņ' | 'ň' | 'ǹ' | 'ṅ' | 'ṇ' | 'ṉ' | 'ṋ' => 'n',
        'ò'..='ö' | 'ø' | 'ō' | 'ŏ' | 'ő' | 'ơ' | 'ǒ' | 'ǫ' | 'ǭ' | 'ǿ' | 'ȍ' | 'ȏ' => {
            'o'
        }
        'ȫ' | 'ȭ' | 'ȯ' | 'ȱ' | 'ṍ' | 'ṏ' | 'ṑ' | 'ṓ' | 'ọ' | 'ỏ' | 'ố' | 'ồ' | 'ổ' => {
            'o'
        }
        'ỗ' | 'ộ' | 'ớ' | 'ờ' | 'ở' | 'ỡ' | 'ợ' => 'o',
        'ṕ' | 'ṗ' => 'p',
        'ŕ' | 'ŗ' | 'ř' | 'ȑ' | 'ȓ' | 'ṙ' | 'ṛ' | 'ṝ' | 'ṟ' => 'r',
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' | 'ṡ' | 'ṣ' | 'ṥ' | 'ṧ' | 'ṩ' => 's',
        'ţ' | 'ť' | 'ŧ' | 'ț' | 'ṫ' | 'ṭ' | 'ṯ' | 'ṱ' | 'ẗ' => 't',
        'ù'..='ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' | 'ư' | 'ǔ' | 'ǖ' | 'ǘ' | 'ǚ' | 'ǜ' => {
            'u'
        }
        'ȕ' | 'ȗ' | 'ṳ' | 'ṵ' | 'ṷ' | 'ṹ' | 'ṻ' | 'ụ' | 'ủ' | 'ứ' | 'ừ' | 'ử' | 'ữ' | 'ự' => {
            'u'
        }
        'ṽ' | 'ṿ' => 'v',
        'ŵ' | 'ẁ' | 'ẃ' | 'ẅ' | 'ẇ' | 'ẉ' | 'ẘ' => 'w',
        'ẋ' | 'ẍ' => 'x',
        'ý' | 'ÿ' | 'ŷ' | 'ȳ' | 'ẏ' | 'ẙ' | 'ỳ' | 'ỵ' | 'ỷ' | 'ỹ' => 'y',
        'ź' | 'ż' | 'ž' | 'ẑ' | 'ẓ' | 'ẕ' => 'z',
        'ά' => 'α',
        'έ' => 'ε',
        'ή' => 'η',
        'ί' | 'ϊ' | 'ΐ' => 'ι',
        'ό' => 'ο',
        'ύ' | 'ϋ' | 'ΰ' => 'υ',
        'ώ' => 'ω',
        'ё' => 'е',
        _ => c,
    }
}

/// Whether it is put on the letter before it.
fn is_accent(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}' | '\u{1ab0}'..='\u{1aff}' | '\u{1dc0}'..='\u{1dff}')
}

/// With `plain`, letters are what they are without accents.
fn fold(text: &str, plain: bool) -> Folded {
    let mut out = Folded::default();
    let mut put = |c: char, at: usize| {
        out.text.push(c);
        out.from.extend(std::iter::repeat_n(at, c.len_utf8()));
    };
    let mut space = false;
    for (at, c) in text.char_indices() {
        if c.is_whitespace() {
            if !space {
                put(' ', at);
            }
            space = true;
            continue;
        }
        // A place a word may be broken is no part of the word.
        if matches!(c, '\u{ad}' | '\u{200b}'..='\u{200d}' | '\u{feff}') {
            continue;
        }
        space = false;
        if plain && is_accent(c) {
            continue;
        }
        match c {
            '\u{2018}' | '\u{2019}' => put('\'', at),
            '\u{201c}' | '\u{201d}' => put('"', at),
            _ => c
                .to_lowercase()
                .filter(|c| !(plain && is_accent(*c)))
                .for_each(|c| put(if plain { bare(c) } else { c }, at)),
        }
    }
    out.from.push(text.len());
    out
}

/// What there is to do next, as the tree is read.
enum Task {
    /// A box, with the breaks around it if it is a block.
    Open(FragmentId),
    /// What is in an inline-block, which is not a block to the text around it.
    Inside(FragmentId),
    /// A block ended.
    Close(Gap),
    /// A stretch of a line's paragraph.
    Text(FragmentId, Range<usize>, Option<NodeId>),
}

impl PageText {
    /// The text of the page that `tree` lays out.
    #[must_use]
    pub fn read(arena: &Arena, tree: &FragmentTree) -> PageText {
        let mut out = PageText::default();
        let mut gap = Gap::None;
        let mut tasks: Vec<(Task, Option<NodeId>)> = tree
            .root()
            .map(|r| (Task::Open(r), None))
            .into_iter()
            .collect();
        while let Some((task, block)) = tasks.pop() {
            let id = match task {
                Task::Close(g) => {
                    gap = gap.max(g);
                    continue;
                }
                Task::Text(line, range, block) => {
                    out.add(tree, line, range, block, &mut gap);
                    continue;
                }
                Task::Open(id) | Task::Inside(id) => id,
            };
            let Some(f) = tree.get(id) else { continue };
            if f.kind == FragmentKind::Line {
                let Some(t) = tree.line_text(id) else {
                    continue;
                };
                let mut parts = Vec::new();
                let mut from = t.start;
                for (at, inner) in &t.atomics {
                    parts.push((Task::Text(id, from..*at, block), block));
                    parts.push((Task::Inside(*inner), block));
                    from = at + crate::text::OBJECT.len_utf8();
                }
                parts.push((Task::Text(id, from..t.next, block), block));
                tasks.extend(parts.into_iter().rev());
                continue;
            }
            if matches!(f.kind, FragmentKind::Inline { .. }) {
                continue;
            }
            let block = f.node.or(block);
            if matches!(task, Task::Open(_)) && f.kind == FragmentKind::Block {
                let around = f.node.map_or(Gap::Line, |n| gap_around(arena, n));
                gap = gap.max(around);
                tasks.push((Task::Close(around), block));
            }
            for kid in tree.children(id).iter().rev() {
                tasks.push((Task::Open(*kid), block));
            }
        }
        out
    }

    fn add(
        &mut self,
        tree: &FragmentTree,
        line: FragmentId,
        range: Range<usize>,
        node: Option<NodeId>,
        gap: &mut Gap,
    ) {
        let (Some(f), Some(t)) = (tree.get(line), tree.line_text(line)) else {
            return;
        };
        let Some(text) = tree
            .paragraph(t.paragraph)
            .and_then(|p| p.get(range.clone()))
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        if !self.text.is_empty() {
            self.text.push_str(match gap {
                Gap::None => "",
                Gap::Tab => "\t",
                Gap::Line => "\n",
                Gap::Blank => "\n\n",
            });
        }
        *gap = Gap::None;
        let start = self.text.len();
        // The line break it may end in is one kind here: `<br>` is another in a paragraph.
        let shown = text.trim_end_matches(['\n', '\r', '\u{2028}', '\u{2029}']);
        self.text.push_str(shown);
        if shown.len() < text.len() {
            self.text.push('\n');
        }
        let whence = tree.whence(t.paragraph).map_or(&[][..], |w| w);
        let first = whence.partition_point(|w| w.at <= range.start).max(1) - 1;
        let nodes = whence.iter().enumerate().skip(first);
        for (i, w) in nodes.take_while(|(_, w)| w.at < range.end) {
            let next = whence.get(i + 1).map_or(usize::MAX, |n| n.at);
            let (from, to) = (w.at.max(range.start), next.min(range.end));
            // One that nothing was laid out of.
            if from >= to {
                continue;
            }
            // The line break at the end is one byte here, whatever it is there.
            let end = self.text.len();
            let here = |at: usize| (at - range.start + start).min(end);
            self.stretches.push(Stretch {
                range: if from - range.start >= shown.len() {
                    end - 1..end
                } else {
                    here(from)..if to == range.end { end } else { here(to) }
                },
                whence: *w,
                before: from - w.at,
            });
        }
        let cells: Vec<Cell> = t
            .cells
            .iter()
            .filter(|c| range.contains(&c.at))
            .map(|c| Cell {
                at: c.at - range.start + start,
                ..*c
            })
            .collect();
        self.lines.entry(line).or_default().push(self.pieces.len());
        self.pieces.push(Piece {
            range: start..start + shown.len(),
            line,
            x: f.inline_offset,
            y: f.block_offset,
            height: f.size.block,
            space: tree.scroll().space_of(line),
            node,
            cells,
        });
    }

    /// Leave out of what is selected the text of each element that `is` takes.
    pub fn keep_apart(&mut self, tree: &FragmentTree, is: &mut dyn FnMut(NodeId) -> bool) {
        let mut apart: Vec<Range<usize>> = Vec::new();
        for p in &self.pieces {
            // Mostly there is nothing of the kind in a line.
            let runs = tree.text_runs(p.line);
            let nodes = runs.iter().filter_map(|r| r.node).chain(p.node);
            if !nodes.into_iter().any(&mut *is) {
                continue;
            }
            let mut ends: Vec<usize> = p.cells.iter().map(|c| c.at).chain([p.end()]).collect();
            ends.sort_unstable();
            for c in &p.cells {
                let middle = c.x0 + (c.x1 - c.x0) / 2;
                let has = |r: &&crate::fragment::TextRun| {
                    (r.inline_offset..=r.inline_offset + r.width).contains(&middle)
                };
                let node = runs.iter().find(has).and_then(|r| r.node).or(p.node);
                if node.is_some_and(&mut *is) {
                    let next = ends.partition_point(|e| *e <= c.at);
                    let end = ends.get(next).copied().unwrap_or(p.end());
                    apart.push(c.at..end);
                }
            }
        }
        apart.sort_unstable_by_key(|r| r.start);
        for r in apart {
            // What is only a break between two such is with them.
            let joins = |l: &&mut Range<usize>| {
                let between = self.text.get(l.end..r.start);
                between.is_none_or(|t| t.trim().is_empty())
            };
            match self.apart.last_mut().filter(joins) {
                Some(last) => last.end = last.end.max(r.end),
                None => self.apart.push(r),
            }
        }
    }

    /// The parts of a range that can be selected.
    #[must_use]
    pub fn chosen(&self, range: &Range<usize>) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        let mut from = range.start;
        let first = self.apart.partition_point(|a| a.end <= range.start);
        for a in self.apart.iter().skip(first) {
            if a.start >= range.end {
                break;
            }
            if from < a.start {
                out.push(from..a.start);
            }
            from = a.end;
        }
        if from < range.end {
            out.push(from..range.end);
        }
        out
    }

    /// All of it.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Its pieces, in reading order.
    #[must_use]
    pub fn pieces(&self) -> &[Piece] {
        &self.pieces
    }

    /// The pieces on a line.
    pub fn on_line(&self, line: FragmentId) -> impl Iterator<Item = &Piece> {
        self.lines
            .get(&line)
            .into_iter()
            .flatten()
            .filter_map(|i| self.pieces.get(*i))
    }

    /// Whether a piece ends at a byte only because its line does, so that the byte is at the
    /// start of the next.
    #[must_use]
    pub fn is_wrapped(&self, piece: &Piece, at: usize) -> bool {
        piece.range.end == at
            && !piece.range.is_empty()
            && self
                .pieces
                .iter()
                .any(|p| p.range.start == at && p.line != piece.line)
    }

    /// The byte of the text nearest to a point, among the pieces that `among` takes.
    /// `moved` says how far a piece is from where it is laid out.
    #[must_use]
    pub fn nearest(
        &self,
        (x, y): (Au, Au),
        moved: &dyn Fn(SpaceId) -> (Au, Au),
        among: &dyn Fn(&Piece) -> bool,
    ) -> Option<usize> {
        let beyond = |v: Au, lo: Au, hi: Au| {
            if v < lo {
                lo - v
            } else if v >= hi {
                v - hi
            } else {
                Au(0)
            }
        };
        self.pieces
            .iter()
            .filter(|p| !p.cells.is_empty() && among(p))
            .map(|p| {
                let (dx, dy) = moved(p.space);
                let (left, right) = p.span();
                // A line that is beside the point comes before any above or below it.
                let far = (
                    beyond(y - dy, p.y, p.y + p.height),
                    beyond(x - dx, left, right),
                );
                (far, p, x - dx)
            })
            .min_by_key(|(far, ..)| *far)
            .map(|(_, p, x)| p.at(x))
    }

    /// The place in the document of a byte of the text: a text node and a byte of it, or an
    /// element and how many of its children are before. Between two nodes on one line it is
    /// the end of the first.
    #[must_use]
    pub fn node_at(&self, arena: &Arena, at: usize) -> Option<(NodeId, usize)> {
        let i = self.stretches.partition_point(|s| s.range.end < at);
        let near = self.stretches.get(i..)?;
        let ends = near.first()?;
        // The end of a line that is broken, and what is between two blocks, is no place
        // to be after.
        let next = near.get(1).filter(|n| n.range.start == at);
        let broken = self.text.as_bytes().get(at.wrapping_sub(1)) == Some(&b'\n');
        let s = match next {
            Some(n) if ends.range.end == at && (broken || ends.whence.how.is_none()) => n,
            _ => ends,
        };
        let node = s.whence.node;
        let Some(how) = s.whence.how else {
            // The line of an empty text that is edited is of the element that it is in.
            if arena.get(node)?.first_child().is_none() && px_dom::is_editing_host(arena, node) {
                return Some((node, 0));
            }
            let after = at > s.range.start;
            return beside(arena, node, after);
        };
        let raw = arena.get(node)?.text()?;
        let want = at.saturating_sub(s.range.start) + s.before;
        let places = how.places(raw);
        let found = places.iter().find(|p| p.1.at >= want).map(|p| p.1.from);
        // After the last character comes its end, and not the space behind it.
        let last = || places.last().map_or(0, |p| p.1.to);
        Some((node, found.unwrap_or_else(last)))
    }

    /// From where to where the words of each text are, in one go for all of them.
    #[must_use]
    pub fn texts(&self) -> HashMap<NodeId, Range<usize>> {
        let mut out: HashMap<NodeId, Range<usize>> = HashMap::new();
        for s in &self.stretches {
            let all = out.entry(s.whence.node).or_insert_with(|| s.range.clone());
            all.start = all.start.min(s.range.start);
            all.end = all.end.max(s.range.end);
        }
        out
    }

    /// The byte of the text that a place in the document is at. White space that is not
    /// shown is at what comes after it.
    #[must_use]
    pub fn at_node(&self, arena: &Arena, node: NodeId, offset: usize) -> Option<usize> {
        let data = arena.get(node)?;
        if let Some(raw) = data.text() {
            let mut last = None;
            let mut last_how = None;
            let mut places = Vec::new();
            for s in self.stretches.iter().filter(|s| s.whence.node == node) {
                let how = s.whence.how?;
                if last_how != Some(how) {
                    places = how.places(raw);
                    last_how = Some(how);
                }
                let len = s.range.len();
                let on = places.iter().map(|p| p.1).find(|p| p.to > offset);
                match on {
                    Some(p) if p.at < s.before + len => {
                        return Some(s.range.start + p.at.saturating_sub(s.before));
                    }
                    _ => last = Some(s.range.end),
                }
            }
            return last;
        }
        if data.first_child().is_none() {
            return self.span_of(arena, node).map(|r| r.start);
        }
        // The first thing that is there in or after the child, or the last before it.
        let mut inside = arena.children(node)?.into_iter().skip(offset);
        let after = inside
            .find_map(|kid| self.span_of(arena, kid))
            .map(|r| r.start);
        after.or_else(|| {
            let kids = arena.children(node)?;
            let mut before = kids.into_iter().take(offset).rev();
            before
                .find_map(|kid| self.span_of(arena, kid))
                .map(|r| r.end)
        })
    }

    /// The part of the text that is in an element, or of a text node.
    #[must_use]
    pub fn span_of(&self, arena: &Arena, node: NodeId) -> Option<Range<usize>> {
        let is_in = |n: NodeId| n == node || arena.ancestors(n).any(|a| a == node);
        let mut all = self.stretches.iter().filter(|s| is_in(s.whence.node));
        let first = all.next()?;
        let last = all.next_back().unwrap_or(first);
        Some(first.range.start..last.range.end)
    }

    /// Every place in a part of the text that a caret can be at, in order.
    #[must_use]
    pub fn stops(&self, within: &Range<usize>) -> Vec<usize> {
        let mut all: Vec<usize> = self
            .pieces
            .iter()
            .filter(|p| p.range.start >= within.start && p.range.end <= within.end)
            .flat_map(|p| {
                // The space that a line is broken at has no room on it, and is there.
                let shown = p.cells.iter().map(|c| c.at).max();
                let rest = shown.unwrap_or(p.range.start)..p.range.end;
                let left = self.text.get(rest.clone()).unwrap_or_default();
                let behind = left.char_indices().map(move |(i, _)| rest.start + i);
                p.cells
                    .iter()
                    .map(|c| c.at)
                    .chain(behind)
                    .chain([p.range.end])
            })
            .collect();
        all.sort_unstable();
        all.dedup();
        all
    }

    /// The word at a byte, or what is there in place of one.
    #[must_use]
    pub fn word_at(&self, at: usize) -> Range<usize> {
        #[derive(PartialEq, Clone, Copy)]
        enum Class {
            Word,
            Space,
            Break,
            Other,
        }
        let class = |c: char| match c {
            '\n' | '\t' => Class::Break,
            '\'' | '\u{2019}' | '_' => Class::Word,
            c if c.is_alphanumeric() => Class::Word,
            c if c.is_whitespace() => Class::Space,
            _ => Class::Other,
        };
        let (Some(before), Some(after)) = (self.text.get(..at), self.text.get(at..)) else {
            return at..at;
        };
        // At the end of a word the word is meant, and not what comes after it.
        let right = after.chars().next().map(class);
        let left = before.chars().next_back().map(class);
        let Some(want) = (match (left, right) {
            (Some(Class::Word), r) if r != Some(Class::Word) => Some(Class::Word),
            (l, None | Some(Class::Break)) => l,
            (_, r) => r,
        }) else {
            return at..at;
        };
        if want == Class::Break {
            return at..at;
        }
        let run = |chars: &mut dyn Iterator<Item = char>| -> usize {
            chars
                .take_while(|c| class(*c) == want)
                .map(char::len_utf8)
                .sum()
        };
        at - run(&mut before.chars().rev())..at + run(&mut after.chars())
    }

    /// The paragraph at a byte: up to the line breaks around it.
    #[must_use]
    pub fn paragraph_at(&self, at: usize) -> Range<usize> {
        let edge = ['\n', '\t'];
        let from = self
            .text
            .get(..at)
            .and_then(|s| s.rfind(edge))
            .map_or(0, |i| i + 1);
        let to = self
            .text
            .get(at..)
            .and_then(|s| s.find(edge))
            .map_or(self.text.len(), |i| at + i);
        from..to
    }

    /// The text of a range as it is copied: without what cannot be selected and the places
    /// where a word may be broken, and with common spaces.
    #[must_use]
    pub fn copied(&self, range: Range<usize>) -> String {
        self.chosen(&range)
            .into_iter()
            .filter_map(|r| self.text.get(r))
            .flat_map(str::chars)
            .filter(|c| !matches!(c, '\u{ad}' | '\u{200b}'))
            .map(|c| if c == '\u{a0}' { ' ' } else { c })
            .collect()
    }

    /// Every place where `what` is, whatever the case and the white space, at most `most`
    /// of them. Without accents in it, those of the page do not count either.
    #[must_use]
    pub fn find(&self, what: &str, most: usize) -> Vec<Range<usize>> {
        let (as_it_is, bare) = (fold(what, false).text, fold(what, true).text);
        let plain = as_it_is == bare;
        let what = as_it_is;
        if what.trim().is_empty() {
            return Vec::new();
        }
        let folded = if plain { &self.plain } else { &self.folded };
        let folded = folded.get_or_init(|| fold(&self.text, plain));
        folded
            .text
            .match_indices(&what)
            .take(most)
            .filter_map(|(i, m)| {
                let from = *folded.from.get(i)?;
                let last = *folded.from.get(i + m.len() - 1)?;
                let mut rest = self.text.get(last..)?.chars();
                let on_it = rest.clone().skip(1).take_while(|c| is_accent(*c));
                let long = rest.next()?.len_utf8() + on_it.map(char::len_utf8).sum::<usize>();
                let end = last + long;
                Some(from..end)
            })
            .collect()
    }
}

/// What is between the box of an element and what is before and after it.
fn gap_around(arena: &Arena, node: NodeId) -> Gap {
    let name = arena.get(node).and_then(|n| n.element_name());
    match name.map_or("", |n| n.local.as_ref()) {
        "p" => Gap::Blank,
        "td" | "th" => Gap::Tab,
        // It floats beside the word that it is of.
        px_css::generated::LETTER => Gap::None,
        _ => Gap::Line,
    }
}
