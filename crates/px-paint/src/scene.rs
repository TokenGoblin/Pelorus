//! A display list that can be scrolled, and asked what is at a point.
//!
//! [`crate::build`] makes one list for the whole page, in page space, as if nothing
//! were scrolled. A [`Scene`] is that list with the space each item moves with (see
//! [`px_layout::scroll`]), so that [`Scene::at`] gives the list for any scroll
//! position without building another: every item is moved by its space's offset, and
//! the scrollbars are put in.
//!
//! It also keeps, in painting order, where each box and piece of text is and which
//! node it came from. The last one that covers a point is what the reader sees there,
//! which is what [`Scene::hit`] answers: a link under a fixed header is not there to
//! be clicked.
//!
//! # Scrollbars
//!
//! Drawn over the content, taking no room, and only where there is something to
//! scroll by hand. A box's own is painted right after its content, so that what
//! covers the box covers its bar too; the page's is over everything. The thumb is a
//! squircle, in a grey that shows on light and dark alike.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::OnceLock;

use px_css::controls::Zoom;
use px_dom::NodeId;
use px_layout::fragment::FragmentId;
use px_layout::geom::{Au, LogicalSize, px};
use px_layout::scroll::{Positions, ScrollTree, SpaceId};
use px_layout::turn::Turn;

use crate::control::Slot;
use crate::display_list::{Color, Corner, CornerShape, DisplayList, Item, Rect, RoundedRect};
use crate::frame::FrameSlot;

/// How thick a scrollbar's thumb is, and its gap to the edge, in px.
const BAR: i32 = 6;
const BAR_GAP: i32 = 2;
/// How far beyond its inner edge a thumb can still be taken hold of, in px.
const BAR_REACH: i32 = 6;
/// The shortest thumb, in px.
const BAR_MIN: i32 = 24;

const BAR_COLOR: Color = Color {
    r: 118,
    g: 118,
    b: 126,
    a: 176,
};

/// Something at a point of the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hit {
    /// Where it is, unscrolled: what is around it, when it is in a box that is turned.
    pub rect: Rect,
    /// Where it is as that box has it.
    own: Rect,
    turn: Option<usize>,
    /// What it moves with.
    pub space: SpaceId,
    /// The element whose box it is, or whose text.
    pub node: NodeId,
    /// The nearest box that clips it.
    clip: Option<FragmentId>,
}

/// Where in a box a point is, from its top left corner, and how large that is.
#[derive(Clone, Copy, Debug)]
pub struct Spot {
    pub at: (Au, Au),
    pub size: (Au, Au),
}

/// A box that clips what is in it.
#[derive(Clone, Copy, Debug)]
struct Clip {
    rect: Rect,
    space: SpaceId,
    outer: Option<FragmentId>,
    turn: Option<usize>,
}

/// A box that is turned, and the one that it is in.
#[derive(Clone, Copy, Debug)]
struct Turned {
    turn: Turn,
    space: SpaceId,
    outer: Option<usize>,
    node: Option<NodeId>,
    /// It is what is in `node` that is turned, and not that itself.
    within: bool,
}

/// A scrollbar, in the window's page area.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bar {
    /// What it scrolls.
    pub space: SpaceId,
    /// Along the block axis; otherwise the inline one.
    pub vertical: bool,
    /// The thumb.
    pub thumb: Rect,
    /// How far the thumb can go, from its start.
    pub travel: Au,
    /// The scroll position, in px, at the end of that.
    pub limit: i32,
    /// Where it is on the way there.
    pub at: i32,
    pub color: Color,
}

/// Something that is drawn while a [`Scene`] is, and is not in its list.
#[derive(Clone, Copy, Debug)]
pub enum Place<'a> {
    /// The inside of a form control, where it is now.
    Control(&'a Slot),
    /// The page in a frame.
    Frame(&'a FrameSlot),
    /// Under the text of this line, which is moved by this much.
    Line(FragmentId, (Au, Au)),
}

#[derive(Clone, Copy, Debug)]
enum Inside {
    Control(Slot),
    Frame(FrameSlot),
    Line(FragmentId, SpaceId),
}

/// A page's display list, and what moves in it. See the module documentation.
#[derive(Clone, Debug, Default)]
pub struct Scene {
    /// The list, unscrolled and without scrollbars.
    pub list: DisplayList,
    scroll: ScrollTree,
    /// The items, as runs in one space each: where the run ends, and its space.
    runs: Vec<(usize, SpaceId)>,
    /// Before which item each scroller's bars go, and their colour, in item order.
    slots: Vec<(usize, SpaceId, Color)>,
    /// Before which item the inside of each form control goes, and what is under each
    /// line of text, in item order.
    insides: Vec<(usize, Inside)>,
    hits: Vec<Hit>,
    clips: BTreeMap<FragmentId, Clip>,
    turns: Vec<Turned>,
    /// The turned box that what is added is in.
    inner: Option<usize>,
    /// How large scrollbars are.
    zoom: Zoom,
    /// Between which heights each run of text is, with what it can reach over that.
    texts: OnceLock<Vec<(Au, Au)>>,
}

/// How far a glyph is drawn from its place at most, in sizes of its font. Nothing that is
/// read comes near that, and what a page has further away is not on the screen.
const GLYPH_REACH: i32 = 12;

impl Scene {
    pub(crate) fn new(scroll: ScrollTree, zoom: u32) -> Self {
        Self {
            scroll,
            // Those of a page made small are as easy to take hold of as ever.
            zoom: Zoom(zoom.clamp(100, 400)),
            ..Self::default()
        }
    }

    /// Say that the items added since the last call move with `space`.
    pub(crate) fn mark(&mut self, space: SpaceId) {
        let end = self.list.items.len();
        match self.runs.last_mut() {
            Some((e, s)) if *s == space => *e = end,
            Some((e, _)) if *e == end => {}
            _ => self.runs.push((end, space)),
        }
    }

    /// The items between these move with `to`, among those of a box in `space`.
    pub(crate) fn mark_apart(&mut self, own: Range<usize>, space: SpaceId, to: SpaceId) {
        for (end, space) in [(own.start, space), (own.end, to)] {
            match self.runs.last_mut() {
                Some((e, s)) if *s == space => *e = end.max(*e),
                Some((e, _)) if *e >= end => {}
                _ => self.runs.push((end, space)),
            }
        }
    }

    /// Whether what is added is in a turned box.
    pub(crate) fn is_turned(&self) -> bool {
        self.inner.is_some()
    }

    /// What is added from here on is in a turned box.
    pub(crate) fn turn(&mut self, turn: Turn, space: SpaceId, node: Option<NodeId>, within: bool) {
        let outer = self.inner.replace(self.turns.len());
        self.turns.push(Turned {
            turn,
            space,
            outer,
            node,
            within,
        });
    }

    /// The box ends here.
    pub(crate) fn turn_back(&mut self) {
        let inner = self.inner.and_then(|i| self.turns.get(i));
        self.inner = inner.and_then(|t| t.outer);
    }

    /// The turned box that what is added is in.
    pub(crate) fn turned_in(&self) -> Option<usize> {
        self.inner
    }

    /// What is added from here on is in that one.
    pub(crate) fn turn_to(&mut self, index: Option<usize>) {
        self.inner = index;
    }

    /// The turned boxes around what is in the `at`th, that one first, where they are at these
    /// offsets.
    fn turned<'a>(
        &'a self,
        at: Option<usize>,
        offsets: &'a [(Au, Au)],
    ) -> impl Iterator<Item = Turn> + 'a {
        let own = |i: Option<usize>| i.and_then(|i| self.turns.get(i));
        std::iter::successors(own(at), move |t| own(t.outer)).map(|t| {
            let d = offsets.get(t.space.index()).copied().unwrap_or_default();
            let (x, y) = t.turn.at;
            Turn {
                at: (Au(x.0.saturating_add(d.0.0)), Au(y.0.saturating_add(d.1.0))),
                ..t.turn
            }
        })
    }

    /// Put the bars of the scroller whose content is `space` here.
    pub(crate) fn slot(&mut self, space: SpaceId, color: Option<Color>) {
        let color = color.unwrap_or(BAR_COLOR);
        self.slots.push((self.list.items.len(), space, color));
    }

    /// Leave room for the inside of a form control here.
    pub(crate) fn inside(&mut self, slot: Slot) {
        self.insides
            .push((self.list.items.len(), Inside::Control(slot)));
    }

    /// Leave room for the page in a frame here.
    pub(crate) fn frame(&mut self, slot: FrameSlot) {
        self.insides
            .push((self.list.items.len(), Inside::Frame(slot)));
    }

    /// The text of a line starts here.
    pub(crate) fn line(&mut self, line: FragmentId) {
        let space = self.scroll.space_of(line);
        self.insides
            .push((self.list.items.len(), Inside::Line(line, space)));
    }

    pub(crate) fn add_hit(&mut self, f: FragmentId, rect: Rect, node: NodeId) {
        self.hits.push(Hit {
            rect: self.placed(rect, self.inner, &[]),
            own: rect,
            turn: self.inner,
            space: self.scroll.space_of(f),
            node,
            clip: self.scroll.clip_of(f),
        });
    }

    pub(crate) fn add_clip(&mut self, f: FragmentId, rect: Rect) {
        self.clips.entry(f).or_insert(Clip {
            rect,
            space: self.scroll.space_of(f),
            outer: self.scroll.clip_of(f),
            turn: self.inner,
        });
    }

    /// What is around a rectangle once the boxes that it is in are turned.
    fn placed(&self, r: Rect, turn: Option<usize>, offsets: &[(Au, Au)]) -> Rect {
        if turn.is_none() {
            return r;
        }
        let corners = [r.x, r.y, r.x + r.width, r.y + r.height];
        let mut all = self.turned(turn, offsets);
        let [left, top, right, bottom] = all.by_ref().fold(corners, |r, t| t.around(r));
        Rect {
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
        }
    }

    /// What is around `rect`, the place of the first of `nodes`, once the boxes that it is in
    /// are turned: `nodes` are its element and those around that. `offsets` say how far each
    /// space is moved, and `rect` has moved.
    #[must_use]
    pub fn turned_around(
        &self,
        nodes: impl Iterator<Item = NodeId>,
        rect: Rect,
        offsets: &[(Au, Au)],
    ) -> Rect {
        if self.turns.is_empty() {
            return rect;
        }
        let of = |(i, n): (usize, NodeId)| {
            let by = |within| {
                let is = |t: &Turned| t.node == Some(n) && t.within == within;
                self.turns.iter().position(is)
            };
            by(true).filter(|_| i > 0).or_else(|| by(false))
        };
        self.placed(rect, nodes.enumerate().find_map(of), offsets)
    }

    /// What scrolls with what.
    #[must_use]
    pub fn scroll(&self) -> &ScrollTree {
        &self.scroll
    }

    /// The boxes and texts of the page, bottom first.
    #[must_use]
    pub fn hits(&self) -> &[Hit] {
        &self.hits
    }

    /// The list for these scroll positions, with its scrollbars, in the coordinates of
    /// a page area of size `viewport`.
    #[must_use]
    pub fn at(&self, positions: &Positions, viewport: LogicalSize) -> DisplayList {
        self.draw(positions, viewport, &mut |_, _| {})
    }

    /// The form control `node`, where it is at these scroll positions.
    #[must_use]
    pub fn control(
        &self,
        node: NodeId,
        positions: &Positions,
        viewport: LogicalSize,
    ) -> Option<Slot> {
        let slot = self.insides.iter().find_map(|(_, i)| match i {
            Inside::Control(s) if s.node == node => Some(s),
            _ => None,
        })?;
        let offsets = self.scroll.offsets(positions, viewport);
        let d = offsets.get(slot.space.index()).copied().unwrap_or_default();
        Some(slot.shifted(d))
    }

    /// As [`Scene::at`], calling `inside` at each [`Place`] to draw what is there.
    #[must_use]
    pub fn draw(
        &self,
        positions: &Positions,
        viewport: LogicalSize,
        inside: &mut dyn FnMut(&mut DisplayList, Place<'_>),
    ) -> DisplayList {
        let bars = self.bars(positions, viewport);
        self.drawn_with(positions, viewport, &bars, true, inside)
    }

    /// The same, not scrolled and without anything to scroll it by.
    #[must_use]
    pub fn draw_still(
        &self,
        viewport: LogicalSize,
        inside: &mut dyn FnMut(&mut DisplayList, Place<'_>),
    ) -> DisplayList {
        self.drawn_with(&Positions::default(), viewport, &[], false, inside)
    }

    /// See [`Scene::texts`].
    fn texts(&self) -> &[(Au, Au)] {
        self.texts.get_or_init(|| {
            let of = |item: &Item| match item {
                Item::GlyphRun {
                    size, start, len, ..
                } => {
                    let glyphs = self.list.run_glyphs(*start, *len).unwrap_or_default();
                    let reach = size.0.saturating_mul(GLYPH_REACH);
                    let top = glyphs.iter().map(|g| g.y.0).min().unwrap_or(0);
                    let bottom = glyphs.iter().map(|g| g.y.0).max().unwrap_or(0);
                    (
                        Au(top.saturating_sub(reach)),
                        Au(bottom.saturating_add(reach)),
                    )
                }
                _ => (Au(0), Au(0)),
            };
            self.list.items.iter().map(of).collect()
        })
    }

    /// `seen` when only what is in the viewport matters: text that is out of it is left out.
    fn drawn_with(
        &self,
        positions: &Positions,
        viewport: LogicalSize,
        bars: &[Bar],
        seen: bool,
        inside: &mut dyn FnMut(&mut DisplayList, Place<'_>),
    ) -> DisplayList {
        let offsets = self.scroll.offsets(positions, viewport);
        let mut out = DisplayList {
            items: Vec::with_capacity(self.list.items.len() + bars.len()),
            glyphs: Vec::new(),
            images: self.list.images.clone(),
            gradients: self.list.gradients.clone(),
            effects: self.list.effects.clone(),
        };
        let texts = self.texts();
        // In a box that is turned, or that an effect smears, it may be seen from further away.
        let mut within = 0_usize;
        let draw = |out: &mut DisplayList, space: SpaceId| {
            for b in bars.iter().filter(|b| b.space == space) {
                out.push(thumb_item(b.thumb, b.color));
            }
        };
        let mut runs = self.runs.iter();
        let mut run = runs.next();
        let mut slots = self.slots.iter().peekable();
        let mut insides = self.insides.iter().peekable();
        let mut fill = |out: &mut DisplayList, place: &Inside| {
            let by = |s: SpaceId| offsets.get(s.index()).copied().unwrap_or_default();
            match place {
                Inside::Control(slot) => {
                    inside(out, Place::Control(&slot.shifted(by(slot.space))));
                }
                Inside::Frame(slot) => {
                    inside(out, Place::Frame(&slot.shifted(by(slot.space))));
                }
                Inside::Line(line, space) => inside(out, Place::Line(*line, by(*space))),
            }
        };
        for (i, item) in self.list.items.iter().enumerate() {
            while let Some((_, s)) = insides.next_if(|(at, _)| *at <= i) {
                fill(&mut out, s);
            }
            while let Some((_, s, _)) = slots.next_if(|(at, ..)| *at <= i) {
                draw(&mut out, *s);
            }
            while run.is_some_and(|(end, _)| *end <= i) {
                run = runs.next();
            }
            let d = run
                .and_then(|(_, s)| offsets.get(s.index()).copied())
                .unwrap_or_default();
            let mut item = *item;
            match &mut item {
                Item::PushTurn { .. } | Item::PushEffect { .. } => within += 1,
                Item::PopTurn | Item::PopEffect => within = within.saturating_sub(1),
                Item::GlyphRun { start, len, .. } => {
                    let (top, bottom) = texts.get(i).copied().unwrap_or_default();
                    let below = top.0.saturating_add(d.1.0) >= viewport.block.0;
                    let above = bottom.0.saturating_add(d.1.0) < 0;
                    if seen && within == 0 && (below || above) {
                        continue;
                    }
                    // Its glyphs come along.
                    let glyphs = self.list.run_glyphs(*start, *len).unwrap_or_default();
                    *start = u32::try_from(out.glyphs.len()).unwrap_or(u32::MAX);
                    out.glyphs.extend_from_slice(glyphs);
                }
                _ => {}
            }
            shift(&mut item, &mut out.glyphs, d);
            out.items.push(item);
        }
        for (_, s) in insides {
            fill(&mut out, s);
        }
        for (_, s, _) in slots {
            draw(&mut out, *s);
        }
        draw(&mut out, SpaceId::DOCUMENT);
        out
    }

    /// What is on top at a point of the page area.
    #[must_use]
    pub fn hit(
        &self,
        (x, y): (i32, i32),
        positions: &Positions,
        viewport: LogicalSize,
    ) -> Option<&Hit> {
        Some(self.hit_at((x, y), positions, viewport)?.0)
    }

    /// The same, with where in the box of it the point is, and how large that is.
    #[must_use]
    pub fn hit_at(
        &self,
        (x, y): (i32, i32),
        positions: &Positions,
        viewport: LogicalSize,
    ) -> Option<(&Hit, Spot)> {
        self.hits_at((x, y), positions, viewport, 1).pop()
    }

    /// The same for all that is there, the front first, but no more than `most`.
    #[must_use]
    pub fn hits_at(
        &self,
        (x, y): (i32, i32),
        positions: &Positions,
        viewport: LogicalSize,
        most: usize,
    ) -> Vec<(&Hit, Spot)> {
        let offsets = self.scroll.offsets(positions, viewport);
        // The point as what is in each turned box has it. The outer ones come first.
        let point = Some((px(x), px(y)));
        let mut points: Vec<Option<(Au, Au)>> = Vec::with_capacity(self.turns.len());
        for (i, t) in self.turns.iter().enumerate() {
            let out = t.outer.map_or(point, |o| points.get(o).copied().flatten());
            let turn = self.turned(Some(i), &offsets).next();
            points.push(out.zip(turn).and_then(|(p, t)| t.undo(p)));
        }
        let within = |r: &Rect, s: SpaceId, turn: Option<usize>| {
            let (x, y) = turn.map_or(point, |t| points.get(t).copied().flatten())?;
            let d = offsets.get(s.index()).copied().unwrap_or_default();
            let (x, y) = (x - r.x - d.0, y - r.y - d.1);
            let is_in = x >= Au(0) && x < r.width && y >= Au(0) && y < r.height;
            is_in.then_some((x, y))
        };
        let covers = |r: &Rect, s: SpaceId, turn: Option<usize>| within(r, s, turn).is_some();
        let all = self.hits.iter().rev().filter_map(|h| {
            let at = within(&h.own, h.space, h.turn)?;
            let clips = std::iter::successors(h.clip.and_then(|c| self.clips.get(&c)), |c| {
                c.outer.and_then(|c| self.clips.get(&c))
            });
            let size = (h.own.width, h.own.height);
            let mut clips = clips;
            clips
                .all(|c| covers(&c.rect, c.space, c.turn))
                .then_some((h, Spot { at, size }))
        });
        all.take(most).collect()
    }

    /// What of the page is in front of the box of `node`, bottom first: where it is in the
    /// page area, with what is cut off of it left out.
    #[must_use]
    pub fn in_front_of(
        &self,
        node: NodeId,
        positions: &Positions,
        viewport: LogicalSize,
    ) -> Vec<Rect> {
        let offsets = self.scroll.offsets(positions, viewport);
        let placed = |r: &Rect, s: SpaceId, turn: Option<usize>| {
            let d = offsets.get(s.index()).copied().unwrap_or_default();
            let r = Rect {
                x: r.x + d.0,
                y: r.y + d.1,
                ..*r
            };
            self.placed(r, turn, &offsets)
        };
        let both = |a: Rect, b: Rect| {
            let (x, y) = (a.x.max(b.x), a.y.max(b.y));
            Rect {
                x,
                y,
                width: ((a.x + a.width).min(b.x + b.width) - x).max(Au(0)),
                height: ((a.y + a.height).min(b.y + b.height) - y).max(Au(0)),
            }
        };
        let Some(at) = self.hits.iter().rposition(|h| h.node == node) else {
            return Vec::new();
        };
        let later = self.hits.iter().skip(at + 1);
        let all = later.map(|h| {
            let clip = |c: Option<FragmentId>| c.and_then(|c| self.clips.get(&c));
            std::iter::successors(clip(h.clip), |c| clip(c.outer))
                .fold(placed(&h.own, h.space, h.turn), |r, c| {
                    both(r, placed(&c.rect, c.space, c.turn))
                })
        });
        all.filter(|r| r.width > Au(0) && r.height > Au(0))
            .collect()
    }

    /// Every scrollbar there is to draw at these scroll positions.
    #[must_use]
    pub fn bars(&self, positions: &Positions, viewport: LogicalSize) -> Vec<Bar> {
        let offsets = self.scroll.offsets(positions, viewport);
        let k = |n| self.zoom.px(n);
        let mut out = Vec::new();
        let mut add = |space: SpaceId, port: Rect, color: Color| {
            let limits = self.scroll.limits(space, viewport);
            let limit = limits.far();
            let at = self.scroll.position(space, positions, viewport);
            // From the left, also where it begins on the right.
            let at = (at.0 - limits.across.0, at.1 - limits.down.0);
            let hand = self.scroll.by_hand(space);
            let show = (hand.0 && limit.0 > 0, hand.1 && limit.1 > 0);
            // Where both show, neither reaches into the corner.
            let corner = if show.0 && show.1 {
                k(BAR + BAR_GAP)
            } else {
                Au(0)
            };
            let (thick, gap) = (k(BAR), k(BAR_GAP));
            for vertical in [true, false] {
                let ((shown, limit, at), length) = if vertical {
                    ((show.1, limit.1, at.1), port.height)
                } else {
                    ((show.0, limit.0, at.0), port.width)
                };
                let length = length - corner - gap - gap;
                if !shown || length < k(BAR_MIN) || port.width < k(16) || port.height < k(16) {
                    continue;
                }
                let whole = i64::from(length.0) + i64::from(limit) * i64::from(px(1).0);
                let size = i64::from(length.0) * i64::from(length.0) / whole.max(1);
                let size = Au(i32::try_from(size).unwrap_or(length.0))
                    .max(k(BAR_MIN))
                    .min(length);
                let travel = length - size;
                let start = i64::from(travel.0) * i64::from(at) / i64::from(limit.max(1));
                let start = Au(i32::try_from(start).unwrap_or(0));
                let thumb = if vertical {
                    Rect {
                        x: port.x + port.width - gap - thick,
                        y: port.y + gap + start,
                        width: thick,
                        height: size,
                    }
                } else {
                    Rect {
                        x: port.x + gap + start,
                        y: port.y + port.height - gap - thick,
                        width: size,
                        height: thick,
                    }
                };
                out.push(Bar {
                    space,
                    vertical,
                    thumb,
                    travel,
                    limit,
                    at,
                    color,
                });
            }
        };
        for (_, space, color) in &self.slots {
            let (Some(b), Some(outer)) = (
                self.scroll.scroller(*space),
                self.scroll
                    .spaces()
                    .get(space.index())
                    .and_then(|s| s.parent),
            ) else {
                continue;
            };
            let d = offsets.get(outer.index()).copied().unwrap_or_default();
            if b.bare {
                continue;
            }
            let port = b.port.shifted(d);
            add(
                *space,
                Rect {
                    x: port.left,
                    y: port.top,
                    width: port.right - port.left,
                    height: port.bottom - port.top,
                },
                *color,
            );
        }
        add(
            SpaceId::DOCUMENT,
            Rect {
                x: Au(0),
                y: Au(0),
                width: viewport.inline,
                height: viewport.block,
            },
            BAR_COLOR,
        );
        out
    }

    /// The scrollbar at a point of the page area, if one is on top there.
    #[must_use]
    pub fn bar_at(
        &self,
        point: (i32, i32),
        positions: &Positions,
        viewport: LogicalSize,
    ) -> Option<Bar> {
        let (x, y) = (px(point.0), px(point.1));
        let bars = self.bars(positions, viewport);
        let on = |b: &&Bar| {
            // Wider than it looks: nobody aims at six pixels, and a frameless window
            // keeps the outermost ones for resizing.
            let (inner, outer) = (self.zoom.px(BAR_REACH), self.zoom.px(BAR_GAP));
            let t = b.thumb;
            let (dx, dy) = if b.vertical {
                (inner, Au(0))
            } else {
                (Au(0), inner)
            };
            x >= t.x - dx
                && x < t.x + t.width + outer
                && y >= t.y - dy
                && y < t.y + t.height + outer
        };
        let bar = bars.iter().rev().find(on).copied()?;
        self.is_on_top(&bar, point, positions, viewport)
            .then_some(bar)
    }

    /// The scrollbar whose way a point is on, before its thumb or after it, and whether it
    /// is after. Hardly wider than it looks: beside it is the page.
    #[must_use]
    pub fn beside_bar(
        &self,
        point: (i32, i32),
        positions: &Positions,
        viewport: LogicalSize,
    ) -> Option<(Bar, bool)> {
        let (x, y) = (px(point.0), px(point.1));
        let gap = self.zoom.px(BAR_GAP);
        let along = |b: &Bar| {
            let t = b.thumb;
            let (across, thick, at, start, size) = if b.vertical {
                (x - t.x, t.width, y, t.y, t.height)
            } else {
                (y - t.y, t.height, x, t.x, t.width)
            };
            // The thumb is as far along its way as what it scrolls.
            // The window keeps the outermost pixels for resizing, so some are on the inside.
            let on = across >= Au(0) - self.zoom.px(4) && across < thick + gap;
            let far = i64::from(b.travel.0) * i64::from(b.at) / i64::from(b.limit.max(1));
            let from = start - Au(i32::try_from(far).unwrap_or(0));
            let within = at >= from && at < from + b.travel + size;
            (on && within && (at < start || at >= start + size)).then_some(at >= start)
        };
        let bars = self.bars(positions, viewport);
        let (bar, after) = bars.iter().rev().find_map(|b| Some((*b, along(b)?)))?;
        self.is_on_top(&bar, point, positions, viewport)
            .then_some((bar, after))
    }

    /// Whether no other box is over a scrollbar there: what is on top has to scroll with it.
    fn is_on_top(
        &self,
        bar: &Bar,
        point: (i32, i32),
        positions: &Positions,
        viewport: LogicalSize,
    ) -> bool {
        bar.space == SpaceId::DOCUMENT
            || self.hit(point, positions, viewport).is_none_or(|h| {
                std::iter::successors(Some(h.space), |s| {
                    self.scroll.spaces().get(s.index()).and_then(|s| s.parent)
                })
                .any(|s| s == bar.space)
                    || self
                        .scroll
                        .scroller(bar.space)
                        .is_some_and(|b| b.node == h.node)
            })
    }
}

fn thumb_item(rect: Rect, color: Color) -> Item {
    let r = rect.width.min(rect.height) / 2;
    Item::FillRoundedRect {
        shape: RoundedRect::new(
            rect,
            [Corner {
                rx: r,
                ry: r,
                shape: CornerShape::SQUIRCLE,
            }; 4],
        ),
        color,
    }
}

fn shift(item: &mut Item, glyphs: &mut [crate::display_list::PositionedGlyph], (dx, dy): (Au, Au)) {
    if dx == Au(0) && dy == Au(0) {
        return;
    }
    let by = |r: &mut Rect| {
        r.x = Au(r.x.0.saturating_add(dx.0));
        r.y = Au(r.y.0.saturating_add(dy.0));
    };
    match item {
        Item::FillRect { rect, .. }
        | Item::TextRun { rect, .. }
        | Item::Border { rect, .. }
        | Item::Image { rect, .. }
        | Item::Gradient { rect, .. }
        | Item::PushClip { rect } => by(rect),
        Item::FillRoundedRect { shape, .. }
        | Item::RoundedBorder { shape, .. }
        | Item::PushRoundedClip { shape }
        | Item::Behind { shape, .. } => by(&mut shape.rect),
        Item::Shadow { shape, edge, .. } => {
            by(&mut shape.rect);
            by(&mut edge.rect);
        }
        // Each run has glyphs of its own.
        Item::GlyphRun { start, len, .. } => {
            let from = *start as usize;
            for g in glyphs.iter_mut().skip(from).take(*len as usize) {
                g.x = Au(g.x.0.saturating_add(dx.0));
                g.y = Au(g.y.0.saturating_add(dy.0));
            }
        }
        Item::PushTurn { turn } => {
            turn.at.0 = Au(turn.at.0.0.saturating_add(dx.0));
            turn.at.1 = Au(turn.at.1.0.saturating_add(dy.0));
        }
        Item::PushEffect { at, .. } => {
            at.0 = Au(at.0.0.saturating_add(dx.0));
            at.1 = Au(at.1.0.saturating_add(dy.0));
        }
        Item::PopClip
        | Item::PushOpacity { .. }
        | Item::PopOpacity
        | Item::PopTurn
        | Item::PopEffect => {}
    }
}

impl DisplayList {
    /// Move everything.
    pub(crate) fn shift_all(&mut self, d: (Au, Au)) {
        for item in &mut self.items {
            shift(item, &mut self.glyphs, d);
        }
    }
}
