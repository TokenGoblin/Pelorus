//! What the reader has marked in the text of a page: what is selected, and what the find
//! bar found.
//!
//! Both are ranges of the page's text ([`px_layout::prose`]), so they stay on the same
//! words when the page is laid out again. They are drawn under the letters, see-through,
//! because the page may have any colours of its own.

use std::ops::Range;

use px_ipc::page::FindAt;
use px_layout::fragment::FragmentId;
use px_layout::geom::{Au, px};
use px_layout::prose::PageText;
use px_paint::display_list::{Color, Corner, CornerShape, DisplayList, Item, Rect, RoundedRect};

const CHOSEN: Color = Color {
    r: 40,
    g: 120,
    b: 240,
    a: 92,
};
const FOUND: Color = Color {
    r: 250,
    g: 200,
    b: 20,
    a: 120,
};
const SHOWN: Color = Color {
    r: 250,
    g: 130,
    b: 10,
    a: 190,
};

/// Most places that are counted.
const MOST: usize = 9999;

/// How far a press takes the selection at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum By {
    Letter,
    Word,
    Paragraph,
}

/// The text the reader has selected.
#[derive(Clone, Debug, Default)]
pub struct Selection {
    /// Where it was begun: a letter's edge, or the word or paragraph pressed twice or
    /// three times.
    from: Range<usize>,
    to: usize,
    by: Option<By>,
}

impl Selection {
    /// A press at a byte, for the `times`th time.
    pub fn press(&mut self, text: &PageText, at: usize, times: u32, extend: bool) {
        if extend && self.by.is_some() {
            self.to = at;
            return;
        }
        let (from, by) = match times {
            1 => (at..at, By::Letter),
            2 => (text.word_at(at), By::Word),
            _ => (text.paragraph_at(at), By::Paragraph),
        };
        self.to = from.end;
        self.from = from;
        self.by = Some(by);
    }

    /// The pointer is at a byte now.
    pub fn drag(&mut self, at: usize) {
        self.to = at;
    }

    pub fn all(&mut self, text: &PageText) {
        self.from = 0..0;
        self.to = text.text().len();
        self.by = Some(By::Letter);
    }

    /// Select from one byte to another, either way, as if letter by letter.
    pub fn set(&mut self, from: usize, to: usize) {
        self.from = from..from;
        self.to = to;
        self.by = Some(By::Letter);
    }

    pub fn clear(&mut self) {
        *self = Selection::default();
    }

    /// Whether there was a press that it can go on from.
    #[must_use]
    pub fn is_begun(&self) -> bool {
        self.by.is_some()
    }

    /// From where to where it goes: the second is where the pointer is.
    #[must_use]
    pub fn ends(&self, text: &PageText) -> (usize, usize) {
        let whole = match self.by {
            Some(By::Word) => text.word_at(self.to),
            Some(By::Paragraph) => text.paragraph_at(self.to),
            _ => self.to..self.to,
        };
        if self.to < self.from.start {
            (self.from.end, whole.start)
        } else {
            (self.from.start, whole.end.max(self.from.end.min(self.to)))
        }
    }

    /// What is selected, if anything is.
    #[must_use]
    pub fn range(&self, text: &PageText) -> Option<Range<usize>> {
        let whole = match self.by? {
            By::Letter => self.to..self.to,
            By::Word => text.word_at(self.to),
            By::Paragraph => text.paragraph_at(self.to),
        };
        let end = text.text().len();
        let (a, b) = (
            self.from.start.min(whole.start).min(end),
            self.from.end.max(whole.end).min(end),
        );
        // A page that changed under it may have other letters there.
        let sound = text.text().is_char_boundary(a) && text.text().is_char_boundary(b);
        (a < b && sound && !text.chosen(&(a..b)).is_empty()).then_some(a..b)
    }
}

/// What the find bar looks for, and where it is in one page.
#[derive(Clone, Debug, Default)]
pub struct Finding {
    pub what: String,
    pub found: Vec<Range<usize>>,
    /// The one shown, an index into `found`.
    pub at: Option<usize>,
    /// The one to show is in another page.
    beside: bool,
    /// How long the text was that it was looked for in.
    page: Option<usize>,
}

impl Finding {
    #[must_use]
    pub fn new(what: String) -> Finding {
        Finding {
            what,
            ..Finding::default()
        }
    }

    /// For a page in a frame: none is shown until [`Self::go_to`].
    #[must_use]
    pub fn beside(what: String) -> Finding {
        Finding {
            beside: true,
            ..Finding::new(what)
        }
    }

    /// Show this one.
    pub fn go_to(&mut self, at: FindAt) {
        self.beside = at == FindAt::Nothing;
        self.at = match at {
            FindAt::Nothing => None,
            FindAt::First => (!self.found.is_empty()).then_some(0),
            FindAt::Last => self.found.len().checked_sub(1),
        };
    }

    /// Look in this text unless that is done. The first place at or after `from` is the
    /// one to show; past the last, the first of all. Returns whether it looked.
    pub fn look(&mut self, text: &PageText, from: usize) -> bool {
        let page = Some(text.text().len());
        if self.page == page {
            return false;
        }
        self.page = page;
        self.found = text.find(&self.what, MOST);
        self.at = if self.found.is_empty() || self.beside {
            None
        } else {
            let i = self.found.partition_point(|r| r.start < from);
            Some(if i < self.found.len() { i } else { 0 })
        };
        true
    }

    /// Go to the next place or the one before, round the ends.
    pub fn step(&mut self, back: bool) {
        let n = self.found.len();
        self.at = self
            .at
            .filter(|_| n > 0)
            .map(|i| if back { i + n - 1 } else { i + 1 } % n);
    }

    /// The place that is shown.
    #[must_use]
    pub fn shown(&self) -> Option<&Range<usize>> {
        self.found.get(self.at?)
    }

    /// For the find bar; `None` while nothing is looked for.
    #[must_use]
    pub fn count(&self) -> Option<px_ipc::page::Found> {
        let number = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        (!self.what.trim().is_empty()).then(|| px_ipc::page::Found {
            at: self.at.map_or(0, |i| number(i + 1)),
            of: number(self.found.len()),
            more: self.found.len() == MOST,
        })
    }
}

/// What to draw under the text of a page.
#[derive(Clone, Copy, Debug, Default)]
pub struct Marks<'a> {
    pub chosen: Option<(usize, usize)>,
    pub finding: Option<&'a Finding>,
    /// The byte that the caret is before, in a text that is edited in place, and its color.
    pub caret: Option<(usize, Color)>,
}

impl Marks<'_> {
    /// Draw what is marked of one line, which has been moved by `d`.
    pub fn draw(&self, list: &mut DisplayList, text: &PageText, line: FragmentId, d: (Au, Au)) {
        if self.chosen.is_none()
            && self.caret.is_none()
            && self.finding.is_none_or(|f| f.found.is_empty())
        {
            return;
        }
        for piece in text.on_line(line) {
            if let Some((at, color)) = self.caret
                && let Some(x) = piece.caret(at)
                && !text.is_wrapped(piece, at)
            {
                let rect = Rect {
                    x: x + d.0,
                    y: piece.y + d.1,
                    width: px(1),
                    height: piece.height,
                };
                list.push(Item::FillRect { rect, color });
            }
            let mut mark = |range: &Range<usize>, color: Color, radius: i32| {
                for (x0, x1) in piece.boxes(range) {
                    let r = px(radius).min((x1 - x0) / 2);
                    let corner = Corner {
                        rx: r,
                        ry: r,
                        shape: CornerShape::SQUIRCLE,
                    };
                    let rect = Rect {
                        x: x0 + d.0,
                        y: piece.y + d.1,
                        width: x1 - x0,
                        height: piece.height,
                    };
                    list.push(Item::FillRoundedRect {
                        shape: RoundedRect::new(rect, [corner; 4]),
                        color,
                    });
                }
            };
            if let Some(f) = self.finding {
                let first = f.found.partition_point(|r| r.end <= piece.range.start);
                for (i, r) in f.found.iter().enumerate().skip(first) {
                    if r.start >= piece.range.end {
                        break;
                    }
                    mark(r, if f.at == Some(i) { SHOWN } else { FOUND }, 4);
                }
            }
            if let Some((a, b)) = self.chosen {
                for r in text.chosen(&(a..b)) {
                    mark(&r, CHOSEN, 4);
                }
            }
        }
    }
}
