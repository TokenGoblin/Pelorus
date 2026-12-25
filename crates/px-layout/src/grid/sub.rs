//! A grid that has the lines of the grid around it (css-grid-2 section 9): cards in a row
//! whose pictures, names and prices each start at one height.
//!
//! What is in such a grid counts for the size of the tracks around it, and those are the
//! tracks that it has then. It goes both ways:
//!
//! - **Up**: a grid around it asks it what each thing in it wants ([`ColumnShare`],
//!   [`RowShare`]) in place of asking what it wants as a whole. For columns that is known
//!   from styles before anything is laid out. For rows it is known when the grid inside has
//!   been laid out by itself, and [`crate::relay`] keeps it.
//! - **Down**: a grid around it lends it its lines ([`Lent`]): how many and how they are
//!   called before, and where they are as soon as that is known. It is laid out again then,
//!   as anything is that was given another height.
//!
//! What is at the edge of the grid inside also needs the room for its border and so on
//! ([`Room`]). One inside another one gets its lines, but for the size of the tracks two
//! further out it counts as a whole.

use app_units::Au;

use super::place::{Names, Resolved};
use super::{Measure, floor0};

/// The lines of the grid around, for one axis.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Lent {
    /// How many tracks.
    pub(crate) count: i32,
    pub(crate) names: Names,
    /// The gutter there, for one that says nothing of its own.
    pub(crate) gap: Au,
    /// Where each track starts, from the content box of the grid that gets them, and how
    /// large it is.
    pub(crate) tracks: Option<(Vec<Au>, Vec<Au>)>,
}

/// What a grid gets from the one around it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Lines {
    pub(crate) columns: Option<Lent>,
    pub(crate) rows: Option<Lent>,
}

/// What something in a grid inside wants of the columns around that.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ColumnShare {
    /// The first track and how many, as the grid inside counts them.
    pub(crate) at: (usize, usize),
    pub(super) measure: Measure,
    pub(super) scrolls: bool,
}

/// What something wants of the rows it is in, with its margins.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RowShare {
    pub(crate) at: (usize, usize),
    pub(crate) outer: Au,
    pub(crate) margins: Au,
    /// Those and its border and padding: it is never less.
    pub(crate) least: Au,
    pub(crate) explicit_min: Option<Au>,
    /// Whether `outer` is what it says of itself.
    pub(crate) definite: bool,
    pub(crate) scrolls: bool,
}

/// What is between the lines around and what is in the grid inside.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Room {
    /// Its margin, border and padding before and after.
    pub(crate) edges: (Au, Au),
    /// By how much its gutters are wider than those around.
    pub(crate) wider: Au,
    /// How many tracks it has.
    pub(crate) count: usize,
}

impl Room {
    fn before(self, track: usize) -> Au {
        if track == 0 {
            self.edges.0
        } else {
            self.wider - self.wider / 2
        }
    }

    /// `end` is the track after the last one.
    fn after(self, end: usize) -> Au {
        if end >= self.count {
            self.edges.1
        } else {
            self.wider / 2
        }
    }

    /// What something in these tracks needs beside itself.
    pub(crate) fn of(self, (start, span): (usize, usize)) -> Au {
        self.before(start) + self.after(start + span)
    }

    /// What a track with nothing in it needs, which is what is at the edges (section 9.6).
    pub(crate) fn empty(self, track: usize) -> Au {
        let first = if track == 0 { self.edges.0 } else { Au(0) };
        let last = if track + 1 >= self.count {
            self.edges.1
        } else {
            Au(0)
        };
        first + last
    }

    /// The tracks inside, from the ones around: `pos` and `size` start at the first one it
    /// is in.
    pub(crate) fn tracks(self, pos: &[Au], size: &[Au]) -> (Vec<Au>, Vec<Au>) {
        let zero = pos.first().copied().unwrap_or(Au(0)) + self.edges.0;
        let all = pos.iter().zip(size).take(self.count).enumerate();
        all.map(|(k, (at, size))| {
            let start = *at + self.before(k);
            let end = *at + *size - self.after(k + 1);
            (start - zero, floor0(end - start))
        })
        .unzip()
    }
}

impl Lent {
    /// The same lines for a grid that is read the other way.
    pub(crate) fn turned(mut self) -> Self {
        for lines in self.names.values_mut() {
            for l in lines.iter_mut() {
                *l = self.count + 2 - *l;
            }
            lines.sort_unstable();
        }
        if let Some((pos, size)) = &mut self.tracks {
            let whole = pos.last().zip(size.last()).map_or(Au(0), |(p, s)| *p + *s);
            for (p, s) in pos.iter_mut().zip(size.iter()) {
                *p = whole - *p - *s;
            }
            pos.reverse();
            size.reverse();
        }
        self
    }
}

/// These of `count` tracks, counted from the other end.
pub(crate) fn from_end((start, span): (usize, usize), count: usize) -> (usize, usize) {
    (count.saturating_sub(start + span), span)
}

/// Tracks of a grid inside, as the one around it counts them, where it is in `outer`.
pub(crate) fn inside(outer: (usize, usize), inner: (usize, usize)) -> (usize, usize) {
    let (first, _) = outer;
    let (start, span) = inner;
    (first + start, span)
}

/// The names of the lines of an area `span` tracks wide that starts at line `first`, counted
/// from there, and those that the grid inside gives them itself.
pub(crate) fn names_in(around: &Names, first: i32, span: i32, mut own: Names) -> Names {
    for (name, lines) in around {
        let inside = lines.iter().map(|l| l - first + 1);
        let inside: Vec<i32> = inside.filter(|l| (1..=span + 1).contains(l)).collect();
        if !inside.is_empty() {
            own.entry(name.clone()).or_default().extend(inside);
        }
    }
    for lines in own.values_mut() {
        lines.sort_unstable();
        lines.dedup();
    }
    own
}

/// Where something goes when there are no more than `count` tracks: a grid inside makes none.
pub(crate) fn within(place: Resolved, count: i32) -> Resolved {
    match place {
        Resolved::Definite { start, span } => {
            let first = start.clamp(1, count);
            let end = start.saturating_add(span).clamp(first + 1, count + 1);
            Resolved::Definite {
                start: first,
                span: end - first,
            }
        }
        Resolved::Auto { span } => Resolved::Auto {
            span: span.min(count),
        },
    }
}
