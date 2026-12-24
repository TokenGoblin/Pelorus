//! `<text>`: where each piece of it goes. The letters themselves come from whoever has
//! fonts ([`Letters`]), as outlines, and are drawn like any other shape.
//!
//! Done: `x`, `y`, `dx` and `dy` with one value or one for each letter, `<tspan>`s,
//! `text-anchor`, the usual baselines, `letter-spacing`. Not done: `<textPath>`,
//! `rotate`, `textLength`, text from top to bottom, and lines that wrap.

use std::rc::Rc;

use super::doc::Doc;
use super::fixed::Q;
use super::path::Seg;
use super::style::Style;
use super::values::{number_list, parse_length};

/// Most letters of one document. What comes after them is not drawn.
pub const MAX_LETTERS: usize = 20_000;

/// Most bytes that are one shape.
const MAX_PIECE: usize = 1024;

/// What letters are to look like.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Lettering {
    /// The list of families, as CSS has it.
    pub family: Rc<str>,
    pub weight: u16,
    pub italic: bool,
}

/// A part of an outline. One em is 65,536 long, x goes to the right and y down, and the
/// start of the baseline is at nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Move(i64, i64),
    Line(i64, i64),
    /// Two points that it goes by, and the end.
    Curve([i64; 2], [i64; 2], [i64; 2]),
    Close,
}

/// Words that are set in one line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Written {
    /// How far the next words are from the start of these.
    pub advance: i64,
    pub steps: Vec<Step>,
}

/// Whoever has fonts.
pub trait Letters {
    /// Set these words, with this much between two letters.
    fn write(&self, words: &str, how: &Lettering, spacing: i64) -> Option<Written>;
}

/// Where the anchor of a line is in it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Anchor {
    #[default]
    Start,
    Middle,
    End,
}

/// Which line of the letters is at the `y` that is said.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Baseline {
    #[default]
    Alphabetic,
    /// Half as high as an x.
    Middle,
    /// In the middle of the em.
    Central,
    Hanging,
    /// The upper edge of the letters, and the lower one.
    Top,
    Bottom,
}

impl Baseline {
    /// How far below that line the letters stand, for this size. Fonts differ a little;
    /// these are what most have.
    fn down(self, size: Q) -> Q {
        let part = |n: i64| size.scale(n, 1000);
        match self {
            Baseline::Alphabetic => Q::ZERO,
            Baseline::Middle => part(260),
            Baseline::Central => part(350),
            Baseline::Hanging => part(740),
            Baseline::Top => part(900),
            Baseline::Bottom => part(-210),
        }
    }
}

/// Letters that look the same and follow each other, with nothing said of where they go
/// but for the first of them.
pub struct Piece {
    pub words: String,
    pub style: Style,
    /// Where they are, if that is said.
    at: (Option<Q>, Option<Q>),
    /// And how far from there.
    by: (Q, Q),
}

/// The outline of a piece, where it goes.
pub struct Set {
    pub segs: Vec<Seg>,
    pub style: Style,
}

/// What an element says of the places of its letters.
#[derive(Default)]
struct Places {
    /// `x`, `y`, `dx` and `dy`.
    lists: [Vec<Q>; 4],
    /// How many letters have gone by in it.
    seen: usize,
}

/// The pieces of the `<text>` at `root`. `style_of` gives the style of an element from
/// that of the one it is in.
pub fn pieces(
    doc: &Doc,
    root: u32,
    style: &Style,
    basis: (Q, Q),
    style_of: &dyn Fn(u32, &Style) -> Style,
) -> Vec<Piece> {
    enum Todo {
        In(u32, Style),
        Words(u32, usize, Style),
        Out,
    }
    let mut out: Vec<Piece> = Vec::new();
    let mut around: Vec<Places> = Vec::new();
    let mut left = MAX_LETTERS;
    // Spaces at the start are none.
    let mut spaced = true;
    let mut todo = vec![Todo::In(root, style.clone())];
    while let Some(next) = todo.pop() {
        match next {
            Todo::Out => {
                around.pop();
            }
            Todo::In(id, style) => {
                let Some(el) = doc.get(id) else { continue };
                let list = |name: &str, basis: Q| -> Vec<Q> {
                    let Some(v) = el.attr(name) else {
                        return Vec::new();
                    };
                    match parse_length(v) {
                        Some(one) => vec![one.resolve(basis)],
                        None => number_list(v),
                    }
                };
                around.push(Places {
                    lists: [
                        list("x", basis.0),
                        list("y", basis.1),
                        list("dx", basis.0),
                        list("dy", basis.1),
                    ],
                    seen: 0,
                });
                todo.push(Todo::Out);
                for (i, kid) in el.kids.iter().enumerate().rev() {
                    todo.push(Todo::Words(id, i + 1, style.clone()));
                    let name = doc.get(*kid).map_or("", |k| k.name.as_str());
                    if matches!(name, "tspan" | "a") {
                        let own = style_of(*kid, &style);
                        if own.display {
                            todo.push(Todo::In(*kid, own));
                        }
                    }
                }
                todo.push(Todo::Words(id, 0, style));
            }
            Todo::Words(id, before, style) => {
                let Some(el) = doc.get(id) else { continue };
                let all = el.words.iter().filter(|w| w.0 == before);
                for c in all.flat_map(|w| w.1.chars()) {
                    let c = match c {
                        '\n' | '\r' | '\t' => ' ',
                        c => c,
                    };
                    if c == ' ' && spaced && !style.keeps_spaces {
                        continue;
                    }
                    if left == 0 {
                        return out;
                    }
                    left -= 1;
                    spaced = c == ' ';
                    // The innermost that says something of this letter says it.
                    let mut said: [Option<Q>; 4] = [None; 4];
                    for p in &mut around {
                        for (s, list) in said.iter_mut().zip(&p.lists) {
                            *s = list.get(p.seen).copied().or(*s);
                        }
                        p.seen += 1;
                    }
                    let [x, y, dx, dy] = said;
                    let goes = said.iter().any(Option::is_some);
                    match out.last_mut() {
                        Some(last)
                            if !goes && last.style == style && last.words.len() < MAX_PIECE =>
                        {
                            last.words.push(c);
                        }
                        _ => out.push(Piece {
                            words: c.to_string(),
                            style: style.clone(),
                            at: (x, y),
                            by: (dx.unwrap_or(Q::ZERO), dy.unwrap_or(Q::ZERO)),
                        }),
                    }
                }
            }
        }
    }
    // Nor is one at the end.
    if let Some(last) = out.last_mut()
        && last.words.ends_with(' ')
        && !last.style.keeps_spaces
    {
        last.words.pop();
    }
    out
}

/// Put the pieces where they go.
pub fn set(all: Vec<Piece>, letters: &dyn Letters) -> Vec<Set> {
    let mut out: Vec<Set> = Vec::new();
    let mut pen = (Q::ZERO, Q::ZERO);
    let mut all = all.into_iter().peekable();
    while let Some(first) = all.next() {
        // What follows without a place of its own is moved with it by its anchor.
        let anchor = first.style.anchor;
        pen = (first.at.0.unwrap_or(pen.0), first.at.1.unwrap_or(pen.1));
        let mut chunk = vec![first];
        while let Some(next) = all.next_if(|p| p.at == (None, None)) {
            chunk.push(next);
        }
        let from = pen.0;
        let mut set: Vec<(Written, (Q, Q), Style)> = Vec::new();
        for p in chunk {
            let size = p.style.font_size;
            pen = (pen.0 + p.by.0, pen.1 + p.by.1);
            if size.0 <= 0 {
                continue;
            }
            let how = Lettering {
                family: Rc::clone(&p.style.font_family),
                weight: p.style.font_weight,
                italic: p.style.italic,
            };
            let spacing = (p.style.letter_spacing / size).0;
            let Some(w) = letters.write(&p.words, &how, spacing) else {
                continue;
            };
            let at = (pen.0, pen.1 + p.style.baseline.down(size));
            pen.0 = pen.0 + Q(w.advance) * size;
            set.push((w, at, p.style));
        }
        let wide = pen.0 - from;
        let back = match anchor {
            Anchor::Start => Q::ZERO,
            Anchor::Middle => wide.half(),
            Anchor::End => wide,
        };
        pen.0 = pen.0 - back;
        for (w, at, style) in set {
            let size = style.font_size;
            let to =
                |[x, y]: [i64; 2]| super::geom::p(at.0 - back + Q(x) * size, at.1 + Q(y) * size);
            let mut segs = Vec::with_capacity(w.steps.len());
            for s in w.steps {
                segs.push(match s {
                    Step::Move(to_x, to_y) => Seg::M(to([to_x, to_y])),
                    Step::Line(to_x, to_y) => Seg::L(to([to_x, to_y])),
                    Step::Curve(a, b, e) => Seg::C(to(a), to(b), to(e)),
                    Step::Close => Seg::Z,
                });
            }
            out.push(Set { segs, style });
        }
    }
    out
}
