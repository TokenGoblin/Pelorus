//! Heights that are known only once what is inside them has been laid out.
//!
//! A flex or grid container stretches an item, or hands it a share of what is left, after
//! it has seen how tall the item is by itself; and a box between `top` and `bottom` is as
//! tall as a containing block whose height comes from its content. What is inside such a
//! box may be laid out against its height: a flex container puts its items where its own
//! height says, and `height: 100%` is of it. So it is laid out again, with the height it
//! was given stated (css-flexbox-1 section 9.4 step 11, css-grid-1 section 6.2, CSS 2.1
//! section 10.6.4).
//!
//! Only a box that minds is ([`Relay::minds`]), so most are laid out once. How tall an
//! item is by itself is kept, so a container that is laid out again knows what it will
//! give its items before it lays them out, and a box inside many others is not laid out
//! twice for every one of them.

use std::rc::Rc;

use app_units::Au;
use px_dom::NodeId;
use style::properties::ComputedValues;

use crate::block::Within;
use crate::float::FloatContext;
use crate::grid::sub::{Lent, Lines, RowShare};
use crate::quick::{Map, Set};

/// The height of a content box that was decided from outside.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Stated {
    pub(crate) height: Au,
    /// Whether a percentage of it can be taken: not when it follows from content.
    pub(crate) definite: bool,
}

/// How tall an item was with nothing stated.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Natural {
    /// Its border box.
    pub(crate) height: Au,
    pub(crate) margin: (Au, Au),
    pub(crate) border_padding: Au,
    /// Its first baseline, from the top of that box.
    pub(crate) first: Option<Au>,
    /// How tall its border box would be by what is in it, where it says how tall it is and
    /// what is in it is placed by that.
    pub(crate) content: Option<Au>,
}

/// An item: an element, or the text in a slot of a container.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Who {
    Element(NodeId),
    Text(NodeId, usize),
}

#[derive(Default)]
pub(crate) struct Relay {
    stated: Map<NodeId, Stated>,
    natural: Map<(Who, Au), Natural>,
    minds: Set<NodeId>,
    lines: Map<NodeId, Lines>,
    shares: Map<(Who, Au), Rc<Vec<RowShare>>>,
    room: Map<NodeId, Option<Au>>,
    lost: Map<NodeId, Au>,
    floats: Map<NodeId, FloatContext>,
    seen: Map<NodeId, (FloatContext, Au)>,
    fits: Map<NodeId, Within>,
    confined: Map<NodeId, Au>,
}

impl Relay {
    /// Lay `node` out beside floats when it is entered next: its border box is this wide,
    /// of the `available` width, or as wide as if there were none.
    pub(crate) fn make_room(&mut self, node: NodeId, width: Option<Au>, available: Au) {
        self.room.insert(node, width);
        self.lost
            .insert(node, width.map_or(Au(0), |w| available - w));
    }

    /// How wide the border box of `node` is to be because of floats.
    ///
    /// When what it is in is laid out again nobody knows yet what will be beside it. Then
    /// this guesses that floats take from it what they took before: it is laid out again if
    /// they do not, but each box in a box would be laid out twice as often without.
    pub(crate) fn take_room(&mut self, node: NodeId, available: Au) -> Option<Au> {
        self.room.remove(&node).unwrap_or_else(|| {
            let lost = self.lost.get(&node).filter(|lost| **lost != Au(0))?;
            Some((available - *lost).max(Au(0)))
        })
    }

    /// `node` is among these floats when it is this wide.
    pub(crate) fn see(&mut self, node: NodeId, floats: FloatContext, width: Au) {
        self.seen.insert(node, (floats, width));
    }

    /// Which floats it will be among when it is this wide, as [`Relay::take_room`] guesses.
    pub(crate) fn foresee(&self, node: NodeId, width: Au) -> Option<FloatContext> {
        let (floats, then) = self.seen.get(&node).filter(|(f, _)| !f.is_empty())?;
        Some(floats.widened(width - *then))
    }

    /// Lay `node` out among these floats of the boxes around it when it is entered next.
    pub(crate) fn surround(&mut self, node: NodeId, floats: FloatContext) {
        self.floats.insert(node, floats);
    }

    pub(crate) fn take_floats(&mut self, node: NodeId) -> Option<FloatContext> {
        self.floats.remove(&node)
    }

    /// Lay `node` out with this height when it is entered next.
    pub(crate) fn state(&mut self, node: NodeId, stated: Stated) {
        self.stated.insert(node, stated);
    }

    /// The height `node` is entered with, once.
    pub(crate) fn take(&mut self, node: NodeId) -> Option<Stated> {
        self.stated.remove(&node)
    }

    /// Place `node` in this inline element when it is entered next.
    pub(crate) fn fit(&mut self, node: NodeId, within: Within) {
        self.fits.insert(node, within);
    }

    pub(crate) fn take_fit(&mut self, node: NodeId) -> Option<Within> {
        self.fits.remove(&node)
    }

    /// Lay `node`, which is out of the flow, out in this much room when it is entered next.
    pub(crate) fn confine(&mut self, node: NodeId, room: Au) {
        self.confined.insert(node, room);
    }

    pub(crate) fn take_confined(&mut self, node: NodeId) -> Option<Au> {
        self.confined.remove(&node)
    }

    /// `who`, whose content box is `width` wide, is this tall by itself.
    pub(crate) fn note(&mut self, who: Who, width: Au, natural: Natural) {
        self.natural.insert((who, width), natural);
    }

    pub(crate) fn natural(&self, who: Who, width: Au) -> Option<Natural> {
        self.natural.get(&(who, width)).copied()
    }

    /// What is in `who`, a grid that has the rows of the one around it, wants of those.
    pub(crate) fn note_shares(&mut self, node: NodeId, width: Au, shares: Vec<RowShare>) {
        let key = (Who::Element(node), width);
        self.shares.insert(key, Rc::new(shares));
    }

    pub(crate) fn shares(&self, who: Who, width: Au) -> Option<Rc<Vec<RowShare>>> {
        self.shares.get(&(who, width)).cloned()
    }

    /// The lines that `node` gets from the grid around it.
    pub(crate) fn lend(&mut self, node: NodeId, lines: Lines) {
        self.lines.insert(node, lines);
    }

    /// Where the rows of those are. Whether that is news.
    pub(crate) fn lend_rows(&mut self, node: NodeId, rows: Lent) -> bool {
        let lines = self.lines.entry(node).or_default();
        let news = lines.rows.as_ref() != Some(&rows);
        lines.rows = Some(rows);
        news
    }

    pub(crate) fn lines(&self, node: NodeId) -> Option<&Lines> {
        self.lines.get(&node)
    }

    /// There is something in `node` whose height or place is a share of its height.
    pub(crate) fn mind(&mut self, node: NodeId) {
        self.minds.insert(node);
    }

    /// The elements that [`Relay::mind`] was told of.
    pub(crate) fn into_minds(self) -> Set<NodeId> {
        self.minds
    }

    /// Whether `node`, laid out `had` tall and now `given`, has to be laid out again.
    pub(crate) fn needed(
        &self,
        node: NodeId,
        style: &ComputedValues,
        had: Had,
        given: Stated,
    ) -> bool {
        let minds = self.minds.contains(&node);
        let other = had.height != given.height
            && (minds
                || crate::flex::is_flex_container(style)
                || crate::grid::is_grid_container(style));
        other || (minds && given.definite && !had.definite)
    }
}

/// What a box was laid out with.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Had {
    /// The height of its content box.
    pub(crate) height: Au,
    pub(crate) definite: bool,
    /// Whether it had been told how tall it is.
    pub(crate) again: bool,
    /// See [`Natural::content`].
    pub(crate) content: Option<Au>,
}
