//! What a script may ask of a page as it is laid out: where the box of an element is and
//! what it says of its style (CSSOM View, and `getComputedStyle`).
//!
//! Layout is in pixels of the screen. A page that is shown larger is told of its own, so
//! everything here is divided by how large it is shown.

use std::cell::OnceCell;
use std::sync::Arc;

use px_css::engine::StyleEngine;
use px_css::view::StyleRoot;
use px_dom::{Arena, NodeId};
use px_layout::block::Memo;
use px_layout::fontset::PageFonts;
use px_layout::fragment::{FragmentId, FragmentKind, FragmentTree};
use px_layout::geom::{Au, LogicalSize};
use px_layout::scroll::{Area, Moves, Positions, SpaceId};
use px_paint::display_list::Rect;
use px_paint::scene::Scene;
use px_script::Boxed;

/// One of the places an element is at: a box, or the piece of one on a line.
#[derive(Clone, Copy)]
struct Piece {
    area: Area,
    space: SpaceId,
    /// The box itself, where it is one.
    of: Option<FragmentId>,
    /// The box it is, or the line it is on.
    at: FragmentId,
}

/// The pieces of every node, those of one node in a chain: a script that asks for one place
/// after each change has this made each time.
#[derive(Default)]
struct Places {
    /// By the number of the node: its first piece and its last, both counted from one.
    ends: Vec<(u32, u32)>,
    all: Vec<(NodeId, Piece, u32)>,
}

impl Places {
    fn of(nodes: usize) -> Places {
        Places {
            ends: vec![(0, 0); nodes],
            all: Vec::with_capacity(nodes),
        }
    }

    fn add(&mut self, node: NodeId, piece: Piece) {
        let now = u32::try_from(self.all.len() + 1).unwrap_or(0);
        let Some(ends) = self.ends.get_mut(node.index() as usize).filter(|_| now > 0) else {
            return;
        };
        let last = std::mem::replace(&mut ends.1, now);
        if ends.0 == 0 {
            ends.0 = now;
        }
        if let Some(last) = (last as usize)
            .checked_sub(1)
            .and_then(|i| self.all.get_mut(i))
        {
            last.2 = now;
        }
        self.all.push((node, piece, 0));
    }

    fn get(&self, node: NodeId) -> impl Iterator<Item = &Piece> {
        let at = |i: u32| self.all.get((i as usize).checked_sub(1)?);
        let first = self.ends.get(node.index() as usize).and_then(|e| at(e.0));
        std::iter::successors(first, move |p| at(p.2))
            .filter(move |p| p.0 == node)
            .map(|p| &p.1)
    }
}

/// So much of the screen in the page's own pixels, when it is shown so large, in percent.
pub(crate) fn css_px(a: Au, zoom: u32) -> f64 {
    a.to_f64_px() * 100.0 / f64::from(zoom.max(1))
}

/// The document as it was laid out.
pub(crate) struct Kept {
    // It goes before the engine whose rules it holds.
    pub root: StyleRoot,
    /// The copy of the document that was laid out, with what was generated in it.
    pub arena: Arena,
    pub tree: FragmentTree,
    /// What the next layout can go by.
    pub memo: Option<Memo>,
    /// The fonts of the page that it was measured with.
    pub fonts: Arc<PageFonts>,
    places: OnceCell<Places>,
}

fn around(a: Area, b: Area) -> Area {
    Area {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
    }
}

impl Kept {
    /// The document as it was styled for this.
    pub(crate) fn was(&self) -> px_css::restyle::Was<'_> {
        px_css::restyle::Was {
            arena: &self.arena,
            root: &self.root,
        }
    }

    pub fn new(
        root: StyleRoot,
        arena: Arena,
        (tree, memo): (FragmentTree, Option<Memo>),
        fonts: Arc<PageFonts>,
    ) -> Kept {
        Kept {
            root,
            arena,
            tree,
            memo,
            fonts,
            places: OnceCell::new(),
        }
    }

    fn places(&self) -> &Places {
        self.places.get_or_init(|| {
            let mut out = Places::of(self.arena.slot_count());
            for (_, id) in self.tree.in_layout_order() {
                let Some(f) = self.tree.get(id) else { continue };
                let area = Area {
                    left: f.inline_offset,
                    top: f.block_offset,
                    right: f.inline_offset + f.size.inline,
                    bottom: f.block_offset + f.size.block,
                };
                let space = self.tree.scroll().space_of(id);
                if let Some(node) = f.node
                    && !matches!(f.kind, FragmentKind::Line)
                {
                    let (of, at) = (Some(id), id);
                    let piece = Piece {
                        area,
                        space,
                        of,
                        at,
                    };
                    out.add(node, piece);
                }
                for run in self.tree.text_runs(id) {
                    let Some(node) = run.node else { continue };
                    let left = f.inline_offset + run.inline_offset;
                    // As high as its line.
                    let area = Area {
                        left,
                        right: left + run.width,
                        ..area
                    };
                    let (of, at) = (None, id);
                    let piece = Piece {
                        area,
                        space,
                        of,
                        at,
                    };
                    out.add(node, piece);
                }
            }
            out
        })
    }

    /// Everything of an element that is somewhere, and the first of its boxes. One that
    /// makes no box of its own is where the text in it is.
    fn place(&self, node: NodeId) -> Option<Piece> {
        let places = self.places();
        let mut found: Option<Piece> = None;
        let mut add = |p: &Piece| match &mut found {
            None => found = Some(*p),
            Some(f) if f.space == p.space => f.area = around(f.area, p.area),
            Some(_) => {}
        };
        if places.get(node).any(|p| p.of.is_some()) {
            places.get(node).filter(|p| p.of.is_some()).for_each(add);
        } else {
            for n in self.arena.descendants(node) {
                places.get(n).for_each(&mut add);
            }
        }
        found
    }

    /// The elements whose boxes clip this one, from the inside out.
    pub fn cut_by(&self, node: NodeId) -> Vec<NodeId> {
        let Some(p) = self.place(node) else {
            return Vec::new();
        };
        let out = |f: &FragmentId| self.tree.scroll().clip_of(*f);
        std::iter::successors(out(&p.at), out)
            .filter_map(|f| self.tree.get(f)?.node)
            .collect()
    }

    /// Where an element is on the unscrolled page, and what it moves with.
    pub fn area(&self, node: NodeId) -> Option<(Rect, SpaceId)> {
        let p = self.place(node)?;
        let rect = Rect {
            x: p.area.left,
            y: p.area.top,
            width: p.area.right - p.area.left,
            height: p.area.bottom - p.area.top,
        };
        Some((rect, p.space))
    }

    pub fn root_element(&self) -> Option<NodeId> {
        let all = self.arena.children(self.arena.document())?;
        let is_element = |n: &NodeId| {
            self.arena
                .get(*n)
                .is_some_and(|n| n.element_name().is_some())
        };
        all.into_iter().find(is_element)
    }

    /// The border widths of an element: top, right, bottom, left.
    pub fn borders(&self, node: NodeId) -> [Au; 4] {
        let widths = px_css::paint::border_widths(&self.root, node);
        widths.unwrap_or_default()
    }

    /// The furthest that anything in a box goes, right and down.
    fn furthest(&self, of: FragmentId, mut to: (Au, Au)) -> (Au, Au) {
        let mut left = vec![of];
        while let Some(id) = left.pop() {
            for c in self.tree.children(id) {
                let Some(f) = self.tree.get(*c) else { continue };
                // What is in it is as large as the box that it is in.
                if self.tree.sideways(*c).is_some() {
                    continue;
                }
                to.0 = to.0.max(f.inline_offset + f.size.inline);
                to.1 = to.1.max(f.block_offset + f.size.block);
                if self.tree.scroll().inside(*c) == self.tree.scroll().inside(id) {
                    left.push(*c);
                }
            }
        }
        to
    }

    /// See [`Boxed`]. `view` is the size of the page area, and `zoom` how large the page
    /// is shown, in percent.
    pub fn boxed<'s>(
        &self,
        engine: &StyleEngine,
        scene: impl FnOnce() -> &'s Scene,
        node: NodeId,
        at: &Positions,
        view: LogicalSize,
        zoom: u32,
    ) -> Option<Boxed> {
        let own = |a: Au| css_px(a, zoom);
        let whole = |n: i32| f64::from(n) * 100.0 / f64::from(zoom.max(1));
        let p = self.place(node)?;
        let scroll = self.tree.scroll();
        let offsets = scroll.offsets(at, view);
        let (dx, dy) = offsets.get(p.space.index()).copied().unwrap_or_default();
        let [top, right, bottom, left] = self.borders(node);
        let (wide, high) = (p.area.right - p.area.left, p.area.bottom - p.area.top);
        let mut client = (
            (wide - left - right).max(Au(0)),
            (high - top - bottom).max(Au(0)),
        );
        let scroller = scroll
            .spaces()
            .iter()
            .enumerate()
            .find_map(|(i, s)| match s.moves {
                Moves::Scroller(b) if b.node == node => Some((scroll.nth(i)?.0, b)),
                _ => None,
            });
        let (scrolled, contents) = match (scroller, p.of) {
            (Some((space, b)), _) => {
                client = (b.port.right - b.port.left, b.port.bottom - b.port.top);
                (
                    scroll.position(space, at, view),
                    (b.content.inline, b.content.block),
                )
            }
            (None, Some(f)) => {
                let end = (p.area.left + left + client.0, p.area.top + top + client.1);
                let far = self.furthest(f, end);
                let from = (p.area.left + left, p.area.top + top);
                ((0, 0), (far.0 - from.0, far.1 - from.1))
            }
            (None, None) => ((0, 0), client),
        };
        // Text on a line has no box that could have an inside; a picture there has one.
        let inline =
            p.of.is_none() && engine.computed(&self.arena, &self.root, node, "display") == "inline";
        if inline {
            client = (Au(0), Au(0));
        }
        let from = self.offset_parent(engine, node);
        let origin = from.and_then(|n| {
            let p = self.place(n)?;
            // A static `<body>` counts from the page's corner.
            if self.is(n, "body") && !self.is_positioned(engine, n) {
                return Some((Au(0), Au(0)));
            }
            let [top, _, _, left] = self.borders(n);
            Some((p.area.left + left, p.area.top + top))
        });
        let origin = origin.unwrap_or_default();
        let moved = self.moved_in(node, from);
        let border = Rect {
            x: p.area.left + dx,
            y: p.area.top + dy,
            width: wide,
            height: high,
        };
        let around = || std::iter::once(node).chain(self.arena.ancestors(node));
        let turned = |n: NodeId| px_css::paint::is_turned(&self.root, n);
        let placed = if self.tree.has_sideways() || around().any(turned) {
            scene().turned_around(around(), border, &offsets)
        } else {
            border
        };
        let out = |r: Rect| [r.x, r.y, r.width, r.height].map(own);
        Some(Boxed {
            border: out(border),
            placed: out(placed),
            client: [own(left), own(top), own(client.0), own(client.1)],
            scrolled: (whole(scrolled.0), whole(scrolled.1)),
            contents: (own(contents.0), own(contents.1)),
            offset_parent: from,
            offset: (
                own(p.area.left - moved.0 - origin.0),
                own(p.area.top - moved.1 - origin.1),
            ),
        })
    }

    /// How far an element is from where layout put it in one that is around it, by what it
    /// and those between say of themselves (`transform`).
    pub fn moved_in(&self, node: NodeId, around: Option<NodeId>) -> (Au, Au) {
        let all = std::iter::once(node).chain(self.arena.ancestors(node));
        let mut sum = (Au(0), Au(0));
        for n in all.take_while(|n| Some(*n) != around) {
            let moves = |p: &Piece| {
                let (w, h) = (p.area.right - p.area.left, p.area.bottom - p.area.top);
                p.of.and_then(|_| px_css::paint::moves_by(&self.root, n, w, h))
            };
            if px_css::paint::is_held_in(&self.root, n)
                && let Some(by) = self.place(n).as_ref().and_then(moves)
            {
                sum = (sum.0 + by.0, sum.1 + by.1);
            }
        }
        sum
    }

    /// The paddings or the margins of an element of which some are shares of what is around
    /// it, as they came out: left, right, top, bottom.
    pub fn used_sides(&self, node: NodeId, margins: bool) -> Option<[Au; 4]> {
        let f = self.place(node)?.of?;
        let all = match margins {
            true => self.tree.margin(f),
            false => self.tree.padding(f),
        };
        all.map(|[top, right, bottom, left]| [left, right, top, bottom])
    }

    /// How wide the columns of a grid are, or how tall its rows.
    pub fn tracks(&self, node: NodeId, rows: bool) -> Option<&[Au]> {
        let [columns, down] = self.tree.tracks(self.place(node)?.of?)?;
        Some(if rows { down } else { columns })
    }

    /// The `transform` of an element as a script reads it.
    pub fn transform(&self, node: NodeId) -> Option<String> {
        let place = self.place(node).filter(|p| p.of.is_some());
        let size = place.map(|p| (p.area.right - p.area.left, p.area.bottom - p.area.top));
        let (w, h) = size.unwrap_or_default();
        px_css::paint::transform_text(&self.root, node, w, h)
    }

    fn is(&self, node: NodeId, name: &str) -> bool {
        self.arena.get(node).is_some_and(|n| n.is_html(name))
    }

    fn is_positioned(&self, engine: &StyleEngine, node: NodeId) -> bool {
        let position = engine.computed(&self.arena, &self.root, node, "position");
        !matches!(position.as_str(), "" | "static")
    }

    /// CSSOM View, `offsetParent`.
    fn offset_parent(&self, engine: &StyleEngine, node: NodeId) -> Option<NodeId> {
        if self.is(node, "body") || self.is(node, "html") {
            return None;
        }
        let of = |n| engine.computed(&self.arena, &self.root, n, "position");
        let own = of(node);
        if own == "fixed" {
            return None;
        }
        self.arena.ancestors(node).find(|n| {
            self.is(*n, "body")
                || (self.is_positioned(engine, *n) || px_css::paint::is_held_in(&self.root, *n))
                    && self.arena.get(*n).is_some_and(|n| n.is_element())
                || matches!(own.as_str(), "" | "static")
                    && ["td", "th", "table"].iter().any(|t| self.is(*n, t))
        })
    }
}
