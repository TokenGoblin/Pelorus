//! Where a page is cut into sheets of paper (CSS Fragmentation 3).
//!
//! The page is laid out once, as long as it is, and then each sheet has the next part of
//! it. So a sheet can end early, but nothing is laid out anew for being on another one: what
//! is above a cut is where it would be without. A cut goes between two lines of text, and
//! not through a picture, a row of a table or a box that is to stay whole
//! (`break-inside: avoid`), unless that is longer than a sheet; what is beside it is asked
//! as well. Where a page says so there is a cut (`break-before: page`).

use px_css::lacking::Break;
use px_css::view::StyleRoot;
use px_dom::Arena;
use style::properties::ComputedValues;

use crate::block::computed_style;
use crate::fragment::{Fragment, FragmentId, FragmentKind, FragmentTree};
use crate::geom::Au;
use crate::scroll::{Area, SpaceId};

/// Which part of the page is on a sheet, along the block axis.
pub type Part = (Au, Au);

/// Elements that are one thing.
const WHOLE: [&str; 13] = [
    "img", "svg", "canvas", "video", "iframe", "object", "embed", "input", "button", "select",
    "textarea", "meter", "progress",
];

const HEADINGS: [&str; 6] = ["h1", "h2", "h3", "h4", "h5", "h6"];

/// What is asked before a cut is made.
#[derive(Default)]
struct Found {
    /// What is not to be cut, if it fits on a sheet.
    whole: Vec<Part>,
    /// Where there is to be a cut.
    cuts: Vec<Au>,
}

/// The parts of a page that go on sheets that are this `high`, and no more than `most`.
/// There is one at least.
#[must_use]
pub fn sheets(
    arena: &Arena,
    root: &StyleRoot,
    tree: &FragmentTree,
    high: Au,
    most: usize,
) -> Vec<Part> {
    let end = tree.scroll().document().block;
    let high = high.max(crate::geom::px(1));
    let Found {
        mut whole,
        mut cuts,
    } = px_css::view::with_dom(arena, root, |dom| look(arena, dom, tree)).unwrap_or_default();
    whole.retain(|w| w.1 - w.0 <= high);
    whole.sort_unstable();
    cuts.sort_unstable();
    let mut out = Vec::new();
    let mut start = Au(0);
    // The first that may be on this sheet still.
    let mut first = 0;
    while out.len() < most {
        let limit = start + high;
        let cut = cuts.partition_point(|c| *c <= start);
        let cut = cuts.get(cut).copied().filter(|c| *c <= limit);
        let mut to = cut.unwrap_or(limit).min(end);
        // Those that start on this sheet, from the last one: a cut that goes up for one can
        // only be in the way of one that starts higher.
        let last = whole.partition_point(|w| w.0 < to);
        if to < end && cut.is_none() {
            for w in whole.get(first..last).unwrap_or_default().iter().rev() {
                if w.0 > start && w.0 < to && w.1 > to {
                    to = w.0;
                }
            }
        }
        first = whole.partition_point(|w| w.0 < to);
        out.push((start, to));
        if to >= end {
            break;
        }
        start = to;
    }
    out
}

fn look(arena: &Arena, dom: px_css::view::Dom<'_>, tree: &FragmentTree) -> Found {
    let mut found = Found::default();
    // A heading, how deep it is and whether it has ended: it stays with what comes after.
    let mut heading: Option<(Au, usize, bool)> = None;
    let mut line_before: Option<Part> = None;
    for (deep, id) in tree.in_layout_order() {
        let Some((f, part)) = seen(tree, id) else {
            continue;
        };
        if let Some((_, own, over)) = &mut heading {
            *over |= deep <= *own;
        }
        if f.kind == FragmentKind::Line {
            if let Some((top, _, true)) = heading {
                found.whole.push((top.min(part.0), part.1));
                heading = None;
            }
            found.whole.push(part);
            line_before = Some(part);
            continue;
        }
        let Some(node) = f.node.filter(|_| f.kind == FragmentKind::Block) else {
            continue;
        };
        let is = |all: &[&str]| {
            let name = arena.get(node).and_then(px_dom::Node::element_name);
            name.is_some_and(|n| all.contains(&&*n.local))
        };
        let Some(style) = computed_style(dom, node) else {
            continue;
        };
        if is(&WHOLE) || is_row(&style) || px_css::lacking::stays_on_sheet(&style) {
            found.whole.push(part);
        }
        let (before, after) = px_css::lacking::sheet_breaks(&style);
        match before {
            Break::Always => found.cuts.push(part.0),
            Break::Avoid => {
                let (top, _) = part;
                if let Some(line) = line_before.filter(|l| l.1 <= top) {
                    found.whole.push((line.0, top + crate::geom::px(1)));
                }
            }
            Break::Auto => {}
        }
        match after {
            Break::Always => found.cuts.push(part.1),
            Break::Avoid => heading = Some((part.0, deep, false)),
            Break::Auto if is(&HEADINGS) => heading = Some((part.0, deep, false)),
            Break::Auto => {}
        }
    }
    found
}

/// A fragment that is somewhere on the page, and the part of it that shows.
fn seen(tree: &FragmentTree, id: FragmentId) -> Option<(&Fragment, Part)> {
    let f = tree.get(id)?;
    let space = tree.scroll().space_of(id);
    if space == SpaceId::VIEWPORT {
        return None;
    }
    let own = Area::of(tree, id);
    let mut part = (own.top, own.bottom);
    let clips = std::iter::successors(tree.scroll().clip_of(id), |c| tree.scroll().clip_of(*c));
    if let Some(clip) = { clips }.find(|c| tree.scroll().clips_along(*c).1) {
        let clip = Area::of(tree, clip);
        part = (part.0.max(clip.top), part.1.min(clip.bottom));
    }
    (part.0 < part.1).then_some((f, part))
}

fn is_row(style: &ComputedValues) -> bool {
    use style::values::specified::box_::DisplayInside;
    style.clone_display().inside() == DisplayInside::TableRow
}
