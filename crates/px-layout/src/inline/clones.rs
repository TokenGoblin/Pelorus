//! `box-decoration-break: clone`: each piece of an inline box has the edges of the whole one.
//!
//! The edges that a box has where it opens and closes are measured with the text. Those that
//! it has again are of a line, not of the text: which line they are on is known once it is
//! broken. So a line is broken for the room that they leave, and they are put around what is
//! on it.

use app_units::Au;

use super::{InlineRunData, sides_of};
use crate::text::{EdgeOut, LineBreak, LineContent, Prepared};

/// A box whose pieces all have their edges, and how wide those are with the margin and what
/// of it is margin.
struct Clone {
    owner: usize,
    start: usize,
    end: usize,
    opens: (Au, Au),
    closes: (Au, Au),
}

/// Those of a paragraph, outermost first.
pub(super) struct Clones {
    all: Vec<Clone>,
    rtl: bool,
}

/// The ones that go on over the start of a line and over its end.
pub(super) struct Again<'a> {
    opens: Vec<&'a Clone>,
    closes: Vec<&'a Clone>,
}

impl Again<'_> {
    /// How much of the line they take.
    fn width(&self) -> Au {
        let opens = self.opens.iter().map(|c| c.opens.0);
        opens
            .chain(self.closes.iter().map(|c| c.closes.0))
            .fold(Au(0), |a, w| a + w)
    }
}

impl Clones {
    pub(super) fn of(run: Option<&InlineRunData>, rtl: bool) -> Self {
        let boxes = run.map_or(&[][..], |r| &r.boxes).iter().enumerate();
        let all = boxes
            .filter(|(_, b)| b.clones && b.text.rtl == rtl)
            .map(|(owner, b)| Clone {
                owner,
                start: b.start,
                end: b.end,
                opens: sides_of(b, true),
                closes: sides_of(b, false),
            })
            .collect();
        Self { all, rtl }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    fn on(&self, line: &LineBreak) -> Again<'_> {
        let there = |c: &&Clone| c.start < line.shown && c.end > line.start;
        let on = || self.all.iter().filter(there);
        Again {
            opens: on().filter(|c| c.start < line.start).collect(),
            closes: on().filter(|c| c.end > line.shown).collect(),
        }
    }

    /// The line that begins at `from`, as wide as it is with what it has again.
    pub(super) fn next_line<'a>(
        &'a self,
        prepared: &Prepared<'_>,
        from: usize,
        room: Au,
        origin: Au,
    ) -> Option<(LineBreak, Again<'a>)> {
        let mut line = prepared.next_line_at(from, room, origin)?;
        let mut again = self.on(&line);
        // With less room it ends sooner, where others may be open.
        for _ in 0..3 {
            let width = again.width();
            if width == Au(0) || line.width + width <= room {
                break;
            }
            let shorter = prepared.next_line_at(from, (room - width).max(Au(0)), origin)?;
            let done = shorter == line;
            line = shorter;
            again = self.on(&line);
            if done {
                break;
            }
        }
        line.width += again.width();
        Some((line, again))
    }

    /// Put what the line has again around its content.
    pub(super) fn around(&self, again: &Again<'_>, content: &mut LineContent, width: Au) {
        let opening = |c: &&Clone| (c.owner, c.opens, true);
        let closing = |c: &&Clone| (c.owner, c.closes, false);
        let opens: Vec<_> = again.opens.iter().map(opening).collect();
        let closes: Vec<_> = again.closes.iter().map(closing).collect();
        let (left, right) = if self.rtl {
            (closes, opens)
        } else {
            (opens, closes)
        };
        let mut pen = Au(0);
        let mut edges = Vec::new();
        for (owner, (wide, outer), open) in left {
            edges.push(EdgeOut {
                edge: usize::MAX,
                owner,
                open,
                left: true,
                x0: pen + outer,
                x1: pen + wide,
            });
            pen += wide;
        }
        for run in &mut content.runs {
            run.inline_offset += pen;
        }
        for slot in &mut content.slots {
            slot.x0 += pen;
            slot.x1 += pen;
        }
        for edge in &mut content.edges {
            edge.x0 += pen;
            edge.x1 += pen;
        }
        let mut pen = width;
        for (owner, (wide, outer), open) in right {
            pen -= wide;
            edges.push(EdgeOut {
                edge: usize::MAX,
                owner,
                open,
                left: false,
                x0: pen,
                x1: pen + wide - outer,
            });
        }
        content.edges.append(&mut edges);
    }
}
