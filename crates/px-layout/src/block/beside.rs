//! What floats, and the boxes beside it (CSS 2.1 section 9.5).
//!
//! A block formatting context is more than one container. A picture that floats shortens
//! the lines of the paragraphs after it, moves what floats after it, and keeps a box that is
//! a context of its own (one with `overflow: hidden`, a table, a flex container) from lying
//! over it. But a box is laid out before the one around it knows where it will be, so it
//! cannot know what floats there.
//!
//! So it is looked at when it is put in its place ([`super::lay_out`], the `Exit` step).
//! The floats around are told to it as they are from there. When they are not those that it
//! was laid out with, its container stops where it is ([`Halt`]), the box is done again, and
//! the container goes on from there. A box is as wide as ever then, and so is all that is in
//! it: only its lines are broken again and its own boxes are looked at, so that is no more
//! than its `Exit` once more. One that comes from the layout before ([`super::graft`]) has
//! kept nothing to do that with, and is entered again instead.
//!
//! What floats in a box and hangs out of it is handed to the one around it, up to the root
//! of the context.
//!
//! A context of its own gets a place beside the floats ([`stand`]), as wide as there is
//! room, or below them if it does not fit.

use app_units::Au;

use crate::float::FloatContext;
use crate::fragment::FragmentId;
use crate::geom::{LogicalSize, au};

/// How often a box is done again in one place before it stays as it is.
pub(super) const MOST: u8 = 4;

/// And in how many places a [`Guest`] is tried.
pub(super) const PLACES: u8 = 100;

/// After how many boxes a document of `nodes` has no box laid out again for a place that
/// suits it better: a page can be made such that this has no end.
pub(super) fn entries(nodes: usize) -> usize {
    nodes.saturating_mul(100).saturating_add(20_000)
}

/// How far down floats matter to a box with something in it that clears them.
pub(super) const ALL: Au = app_units::MAX_AU;

/// Where a container is in stacking its boxes, before the one in a slot.
#[derive(Clone, Copy)]
pub(super) struct Place {
    pub(super) slot: usize,
    pub(super) cursor: Au,
    pub(super) pending_margin: Au,
    pub(super) first_in_flow: bool,
    pub(super) hoisted_top: Au,
    pub(super) cleared: bool,
}

/// A container that waits for the box in its slot to be done again.
pub(super) struct Halt {
    pub(super) place: Place,
    pub(super) floats: FloatContext,
    pub(super) kids: Vec<FragmentId>,
    /// How often it has waited for this one.
    pub(super) times: u8,
    /// Where that is to be tried, if it is a [`Guest`].
    pub(super) trial: Option<Trial>,
}

/// A context of its own that is to have a place among floats.
pub(super) struct Guest<'a> {
    pub(super) size: LogicalSize,
    /// Its margins to the sides, and where it is without floats.
    pub(super) margin: (Au, Au),
    pub(super) usual: Au,
    /// Which of those are `auto`: they share what room it leaves.
    pub(super) auto: (bool, bool),
    /// The width it was laid out for because of floats.
    pub(super) room: Option<Au>,
    /// It is as wide as there is room, and not only no wider.
    pub(super) fills: bool,
    /// How narrow it can get, if nobody says how wide it is.
    pub(super) least: Option<&'a mut dyn FnMut() -> Au>,
}

/// A place that a [`Guest`] is tried in: from here, beside what floats so far down.
///
/// The first is only as deep as its upper edge. What it comes to must not hang on how the
/// guest was laid out before, so each layout begins with that.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Trial {
    pub(super) from: Au,
    pub(super) deep: Au,
}

impl Trial {
    pub(super) fn at(from: Au) -> Self {
        Self { from, deep: au(1) }
    }
}

/// What becomes of a [`Guest`].
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Stand {
    /// Its border box starts here.
    At(Au, Au),
    /// It has to be laid out again, this wide or as if there were no floats, and then to be
    /// tried in this place.
    Room(Option<Au>, Trial),
}

/// Find a place for `guest`, from the one that is to be tried next on, in a container that
/// is `available` wide.
pub(super) fn stand(
    floats: &FloatContext,
    available: Au,
    mut trial: Trial,
    mut guest: Guest<'_>,
) -> Stand {
    let wide = guest.size.inline;
    let high = guest.size.block.max(au(1));
    if guest.least.is_none() {
        // It is as tall anywhere.
        trial.deep = high;
    }
    let mut least = None;
    loop {
        let (start, end) = floats.band(trial.from, trial.from + trial.deep, available);
        let next = floats.next_edge_below(trial.from);
        let free = start == Au(0) && end == available;
        let left = start.max(guest.margin.0);
        let room = (end.min(available - guest.margin.1) - left).max(Au(0));
        let narrow = match (&mut guest.least, least) {
            (_, Some(known)) => known,
            (Some(ask), None) if !free => ask(),
            _ => wide,
        };
        if !free {
            least = Some(narrow);
        }
        if let (false, Some(next)) = (free || narrow <= room, next) {
            trial = Trial {
                from: next,
                deep: if guest.least.is_some() { au(1) } else { high },
            };
            continue;
        }
        // It may stand here, if it is as wide as that makes it.
        let given = (!free).then_some(room);
        let ready = guest.room == given
            || guest.least.is_none()
            || guest.room.is_none() && !guest.fills && wide <= room;
        if !ready {
            return Stand::Room(given, trial);
        }
        if high > trial.deep
            && floats.band(trial.from, trial.from + high, available) != (start, end)
        {
            trial.deep = high;
            continue;
        }
        if free {
            return Stand::At(guest.usual, trial.from);
        }
        let spare = (room - wide).max(Au(0));
        let push = match guest.auto {
            (true, true) => spare / 2,
            (true, false) => spare,
            _ => Au(0),
        };
        return Stand::At(left + push, trial.from);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::float::FloatSide;
    use crate::geom::px;

    fn guest(wide: i32, deep: i32) -> Guest<'static> {
        Guest {
            size: LogicalSize::new(px(wide), px(deep)),
            margin: (Au(0), Au(0)),
            usual: Au(0),
            auto: (false, false),
            room: None,
            fills: false,
            least: None,
        }
    }

    fn one() -> FloatContext {
        let mut floats = FloatContext::new();
        let size = LogicalSize::new(px(100), px(50));
        floats.place(FloatSide::Start, size, Au(0), px(300));
        floats
    }

    #[test]
    fn one_that_fits_stands_beside_and_another_below() {
        let at = |g| stand(&one(), px(300), Trial::at(Au(0)), g);
        assert_eq!(at(guest(200, 80)), Stand::At(px(100), Au(0)));
        assert_eq!(at(guest(201, 80)), Stand::At(Au(0), px(50)));
    }

    #[test]
    fn one_without_a_width_takes_the_room() {
        let mut least = || px(150);
        let fills = |wide, room| Guest {
            room,
            fills: true,
            ..guest(wide, 20)
        };
        let g = Guest {
            least: Some(&mut least),
            ..fills(300, None)
        };
        assert_eq!(
            stand(&one(), px(300), Trial::at(Au(0)), g),
            Stand::Room(Some(px(200)), Trial::at(Au(0)))
        );
        let mut least = || px(150);
        let g = Guest {
            least: Some(&mut least),
            ..fills(200, Some(px(200)))
        };
        assert_eq!(
            stand(&one(), px(300), Trial::at(Au(0)), g),
            Stand::At(px(100), Au(0))
        );
        // Too wide for that, so it goes below, where it is as wide as ever.
        let mut least = || px(250);
        let g = Guest {
            least: Some(&mut least),
            ..fills(250, Some(px(200)))
        };
        assert_eq!(
            stand(&one(), px(300), Trial::at(Au(0)), g),
            Stand::Room(None, Trial::at(px(50)))
        );
    }
}
