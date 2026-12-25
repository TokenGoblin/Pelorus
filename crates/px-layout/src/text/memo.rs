//! Paragraphs that were measured before.
//!
//! A paragraph is measured to find out how wide it wants to be and again to break it into
//! lines, and a page that changes is laid out anew with nearly all of its words as they
//! were. What a pass over a document measured is kept until the end of the next one, and
//! what that did not ask for is then forgotten: it is never more than one page's worth.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

use px_text::linebreak::Options;

use super::{Asked, Au, Glyph, Measured, TextStyle};
use crate::fontset;

/// The most that is kept, in bytes, more or less.
const MAX_KEPT: usize = 48 << 20;

/// What a paragraph was measured from.
struct From {
    text: Box<str>,
    style: TextStyle,
    ranges: Vec<(usize, usize, TextStyle)>,
    edges: Vec<(usize, bool, Au, Options, bool)>,
    atomics: Vec<(usize, Au)>,
}

impl From {
    fn is(&self, a: &Asked<'_>) -> bool {
        *self.text == *a.text
            && self.style == *a.style
            && self.ranges.len() == a.ranges.len()
            && self.edges.len() == a.edges.len()
            && self.atomics.len() == a.atomics.len()
            && {
                let mut ranges = self.ranges.iter().zip(a.ranges);
                ranges.all(|(k, r)| *k == (r.start, r.end, r.style))
            }
            && {
                let mut edges = self.edges.iter().zip(a.edges);
                edges.all(|(k, e)| *k == (e.offset, e.open, e.width, e.breaking, e.gives))
            }
            && {
                let mut atomics = self.atomics.iter().zip(a.atomics);
                atomics.all(|(k, t)| *k == (t.offset, t.width))
            }
    }
}

type All = HashMap<u64, (From, Rc<Measured>)>;

#[derive(Default)]
struct Memo {
    /// The fonts it was all measured with.
    fonts: u64,
    /// From this pass, and from the last one.
    new: All,
    old: All,
    size: usize,
}

thread_local! {
    static MEMO: RefCell<Memo> = RefCell::default();
}

/// A document is about to be laid out.
pub fn begin_pass() {
    MEMO.with_borrow_mut(|m| {
        m.old = std::mem::take(&mut m.new);
        m.size = 0;
    });
}

/// It has been: what it did not need goes.
pub fn end_pass() {
    MEMO.with_borrow_mut(|m| m.old = HashMap::new());
}

fn number(a: &Asked<'_>) -> u64 {
    let mut h = DefaultHasher::new();
    a.text.hash(&mut h);
    a.style.hash(&mut h);
    for r in a.ranges {
        (r.end, r.style.font.0, r.style.size.0).hash(&mut h);
    }
    for e in a.edges {
        (e.offset, e.width.0).hash(&mut h);
    }
    for t in a.atomics {
        (t.offset, t.width.0).hash(&mut h);
    }
    h.finish()
}

/// What `asked` measures, which `measure` finds out if nobody has.
pub(super) fn of(asked: &Asked<'_>, measure: impl FnOnce() -> Measured) -> Rc<Measured> {
    let fonts = fontset::changes();
    let number = number(asked);
    let known = MEMO.with_borrow_mut(|m| {
        if m.fonts != fonts {
            *m = Memo {
                fonts,
                ..Memo::default()
            };
        }
        if let Some((from, had)) = m.new.get(&number) {
            return from.is(asked).then(|| Rc::clone(had));
        }
        if !m.old.get(&number).is_some_and(|(from, _)| from.is(asked)) {
            return None;
        }
        let (from, had) = m.old.remove(&number)?;
        m.put(number, from, &had);
        Some(had)
    });
    if let Some(known) = known {
        return known;
    }
    let made = Rc::new(measure());
    // While it was measured a font may have come.
    if fonts == fontset::changes() {
        let from = From {
            text: asked.text.into(),
            style: *asked.style,
            ranges: asked
                .ranges
                .iter()
                .map(|r| (r.start, r.end, r.style))
                .collect(),
            edges: asked
                .edges
                .iter()
                .map(|e| (e.offset, e.open, e.width, e.breaking, e.gives))
                .collect(),
            atomics: asked.atomics.iter().map(|t| (t.offset, t.width)).collect(),
        };
        MEMO.with_borrow_mut(|m| m.put(number, from, &made));
    }
    made
}

impl Memo {
    fn put(&mut self, number: u64, from: From, made: &Rc<Measured>) {
        let glyphs: usize = made.runs.iter().map(|r| r.glyphs.len()).sum();
        let size = glyphs * size_of::<Glyph>() + from.text.len() * 10 + 256;
        if self.size + size <= MAX_KEPT {
            self.size += size;
            self.new.insert(number, (from, Rc::clone(made)));
        }
    }
}
