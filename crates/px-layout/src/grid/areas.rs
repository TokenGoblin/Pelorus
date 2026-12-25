//! Where a box is that is out of the flow and has a grid for its containing block: between
//! the lines that its `grid-column` and `grid-row` name, or at the edge of the padding of
//! the grid where they name none (css-grid-1 section 9.1).

use std::hash::{DefaultHasher, Hash as _, Hasher as _};

use app_units::Au;
use style::properties::ComputedValues;

use super::place::{self, Names};
use super::{Axis, Container, from_start};

/// The lines of one axis.
#[derive(Clone, Debug, Hash)]
struct Lines {
    names: Names,
    explicit: i32,
    /// The number of the first one, and of the last.
    range: (i32, i32),
}

impl Lines {
    fn of(axis: &Axis) -> Self {
        let count = i32::try_from(axis.specs.len()).unwrap_or(0);
        Self {
            names: axis.names.clone(),
            explicit: axis.explicit,
            range: (axis.first, axis.first.saturating_add(count)),
        }
    }

    /// Which of them these name, by their place among them: one that is not there is none.
    fn between(&self, (start, end): (&place::Line, &place::Line)) -> Between {
        let (start, end) = place::edges(start, end, self.explicit, &self.names);
        let at = |line: Option<i32>| {
            let line = line.filter(|l| (self.range.0..=self.range.1).contains(l))?;
            usize::try_from(line - self.range.0).ok()
        };
        Between(at(start), at(end))
    }
}

/// Two lines, counted from the first one; the edge of the grid where there is none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Between(Option<usize>, Option<usize>);

impl Between {
    /// Where that starts and ends in a box `room` long, where each of these tracks starts
    /// and ends, and `none` is where the only line is if there are none. A gutter is
    /// outside on both sides.
    fn on(self, tracks: &[(Au, Au)], none: Au, room: Au) -> (Au, Au) {
        let last = tracks.last().map_or(none, |t| t.1);
        let first = tracks.first().map_or(none, |t| t.0);
        let start = self.0.map(|i| tracks.get(i).map_or(last, |t| t.0));
        let end = self.1.map(|i| {
            let before = i.checked_sub(1);
            before.map_or(first, |i| tracks.get(i).map_or(last, |t| t.1))
        });
        let start = start.unwrap_or(Au(0));
        (start, end.unwrap_or(room).max(start))
    }
}

/// What is left of a grid for the boxes in it that are out of the flow.
#[derive(Clone, Debug)]
pub(crate) struct Areas {
    columns: Lines,
    rows: Lines,
    /// Where each column starts and ends, from where the padding box begins.
    tracks: Vec<(Au, Au)>,
    /// How wide that is, and the padding there.
    width: Au,
    before: Au,
    rtl: bool,
}

/// The part of a grid that a box is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Area {
    /// How far it is from the left of the padding box.
    pub(crate) left: Au,
    pub(crate) width: Au,
    rows: Between,
}

impl Area {
    /// Whether it is as tall as the grid.
    pub(crate) fn is_whole(self) -> bool {
        self.rows == Between::default()
    }

    /// From where to where it is in a padding box that is this tall, with these rows after
    /// this much padding.
    pub(crate) fn along(self, rows: &[(Au, Au)], above: Au, height: Au) -> (Au, Au) {
        self.rows.on(rows, above, height)
    }
}

impl Areas {
    /// Of a grid with this padding on the left and the right.
    pub(crate) fn of(grid: &Container, padding: (Au, Au)) -> Self {
        let (before, after) = from_start(padding, grid.cs.rtl);
        let tracks = grid.col_pos.iter().zip(&grid.col_size);
        Self {
            columns: Lines::of(&grid.cols),
            rows: Lines::of(&grid.rows),
            tracks: tracks
                .map(|(at, size)| (before + *at, before + *at + *size))
                .collect(),
            width: before + grid.width + after,
            before,
            rtl: grid.cs.rtl,
        }
    }

    /// Which area a box of this style has, if it says so.
    pub(crate) fn area(&self, style: &ComputedValues) -> Option<Area> {
        let line = super::props::line;
        let (start, end) = (
            style.clone_grid_column_start(),
            style.clone_grid_column_end(),
        );
        let columns = self.columns.between((&line(&start), &line(&end)));
        let (start, end) = (style.clone_grid_row_start(), style.clone_grid_row_end());
        let rows = self.rows.between((&line(&start), &line(&end)));
        if (columns, rows) == (Between::default(), Between::default()) {
            return None;
        }
        let (start, end) = columns.on(&self.tracks, self.before, self.width);
        Some(Area {
            left: if self.rtl { self.width - end } else { start },
            width: end - start,
            rows,
        })
    }

    /// A number that is another one when a box could have another area here.
    pub(crate) fn mark(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.columns.hash(&mut hasher);
        self.rows.hash(&mut hasher);
        (self.rtl, self.before.0).hash(&mut hasher);
        for (start, end) in &self.tracks {
            (start.0, end.0).hash(&mut hasher);
        }
        hasher.finish()
    }
}
