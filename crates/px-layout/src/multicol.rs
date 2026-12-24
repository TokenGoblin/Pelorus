//! Columns (CSS Multi-column Layout): a list of brands, the links at the foot of a shop,
//! cards that are packed below each other.
//!
//! The content of such a box is laid out like any other, as wide as one column, in one long
//! piece. That is then cut where it can be and the parts are put next to each other
//! ([`Columns::fill`]), as short as they can be with the columns there are.
//!
//! It is cut between lines and between boxes, also inside of boxes that nobody sees. One
//! that has a border, a background or room around what is in it stays whole, where another
//! browser would cut it when it has to.

use app_units::Au;
use px_css::lacking::Break;
use style::properties::ComputedValues;
use style::values::computed::length::NonNegativeLengthPercentageOrNormal as Gap;
use style::values::generics::column::ColumnCount;
use style::values::generics::length::GenericLengthPercentageOrAuto as OrAuto;

use crate::fragment::{FragmentId, FragmentKind, FragmentTree};
use crate::geom::au;

/// The most columns that anybody could tell apart.
const MOST: i32 = 1000;

/// How wide columns are, and how many.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Columns {
    pub(crate) count: i32,
    pub(crate) width: Au,
    gap: Au,
}

/// The middle between two columns that both have something in them, from the start of the
/// first one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Between {
    pub(crate) x: Au,
    pub(crate) top: Au,
    pub(crate) height: Au,
}

/// How a box in columns may be cut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sort {
    /// Not.
    Whole,
    /// Between the things in it.
    Loose,
    /// It is no part of what is cut, and goes where the next thing after it goes.
    Beside,
    /// It goes across all columns, and those after it begin again below.
    Across,
}

/// What is known of a box in columns.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Part {
    pub(crate) sort: Sort,
    pub(crate) before: Break,
    pub(crate) after: Break,
}

/// Says it.
pub(crate) type PartOf<'a> = dyn Fn(&FragmentTree, FragmentId) -> Part + 'a;

/// Something that is not cut.
#[derive(Clone, Copy)]
struct Atom {
    top: Au,
    bottom: Au,
    before: Break,
    /// The column it is in, and how far it goes down for that.
    at: (i32, Au),
}

/// A fragment that has to be put in its place.
struct Placed {
    fragment: FragmentId,
    /// The one around it here, or the box with the columns.
    around: Option<usize>,
    /// Where it was in the box with the columns.
    was: (Au, Au),
    /// The first atom in it and the one after the last. None for what is beside.
    atoms: (usize, usize),
}

impl Columns {
    /// The columns of a box that has this much room, or `None` if it has none.
    pub(crate) fn of(style: &ComputedValues, room: Au) -> Option<Columns> {
        let column = style.get_column();
        let count = match column.clone_column_count() {
            ColumnCount::Auto => None,
            ColumnCount::Integer(n) => Some(n.0.clamp(1, MOST)),
        };
        let width = match column.clone_column_width() {
            OrAuto::Auto => None,
            OrAuto::LengthPercentage(w) => Some(Au::from(w.0)),
        };
        if count.is_none() && width.is_none() {
            return None;
        }
        let gap = match style.clone_column_gap() {
            Gap::Normal => Au::from(style.get_font().clone_font_size().computed_size()),
            Gap::LengthPercentage(g) => g.0.to_used_value(room),
        };
        let count = match width {
            None => count.unwrap_or(1),
            Some(width) => {
                let most = count.unwrap_or(MOST);
                let fits = |n: &i32| width * *n + gap * (*n - 1) <= room;
                (2..=most).take_while(fits).last().unwrap_or(1)
            }
        };
        let width = ((room - gap * (count - 1)) / count).max(Au(0));
        Some(Columns { count, width, gap })
    }

    /// How wide a box with columns is that are this wide.
    pub(crate) fn around(style: &ComputedValues, one: Au) -> Au {
        match Columns::of(style, Au(0)) {
            Some(c) => match style.get_column().clone_column_width() {
                OrAuto::LengthPercentage(w) => {
                    let one = one.max(Au::from(w.0));
                    match style.get_column().clone_column_count() {
                        ColumnCount::Integer(n) => {
                            let n = n.0.clamp(1, MOST);
                            one * n + c.gap * (n - 1)
                        }
                        ColumnCount::Auto => one,
                    }
                }
                OrAuto::Auto => one * c.count + c.gap * (c.count - 1),
            },
            None => one,
        }
    }

    /// Cut what is in a box, `kids`, which stand below each other from `top` to `end`, and
    /// put it in columns that are no longer than `most`. Returns where it ends now, and says
    /// in `rules` where one column is next to another.
    pub(crate) fn fill(
        &self,
        tree: &mut FragmentTree,
        kids: &[FragmentId],
        (top, end): (Au, Au),
        most: Option<Au>,
        part: &PartOf<'_>,
        rules: &mut Vec<Between>,
    ) -> Au {
        // Where the content is up to now, before it was cut and after.
        let (mut was, mut now) = (top, top);
        let mut from = 0;
        for i in 0..=kids.len() {
            let across = kids.get(i).filter(|k| part(tree, **k).sort == Sort::Across);
            if across.is_none() && i < kids.len() {
                continue;
            }
            let run = kids.get(from..i).unwrap_or_default();
            // The room below what goes across is above the columns, all of them.
            let first = run.iter().find(|k| part(tree, **k).sort != Sort::Beside);
            if from > 0
                && let Some(f) = first.and_then(|k| tree.get(*k))
            {
                now += f.block_offset - was;
                was = f.block_offset;
            }
            from = i + 1;
            let across = across.and_then(|k| Some((*k, *tree.get(*k)?)));
            // What is after the last thing belongs to it, a margin mostly.
            let until = across.map_or(end, |_| was);
            if let Some((bottom, height, last)) =
                self.fill_run(tree, run, was, until, now, most, part)
            {
                let gaps = (0..last.min(self.count - 1)).map(|i| Between {
                    x: (self.width + self.gap) * i + self.width + self.gap / 2,
                    top: now,
                    height,
                });
                rules.extend(gaps);
                was = bottom;
                now += height;
            }
            if let Some((kid, f)) = across {
                let down = now - was;
                if let Some(k) = tree.get_mut(kid) {
                    k.block_offset += down;
                }
                was = f.block_offset + f.size.block;
                now = was + down;
            } else if run.is_empty() {
                now += end - was;
            }
        }
        now
    }

    /// The same for things none of which goes across, which began at `was` and begin at
    /// `now`. Returns where they ended, how high they are now, and the last column.
    #[allow(clippy::too_many_arguments)]
    fn fill_run(
        &self,
        tree: &mut FragmentTree,
        run: &[FragmentId],
        was: Au,
        until: Au,
        now: Au,
        most: Option<Au>,
        part: &PartOf<'_>,
    ) -> Option<(Au, Au, i32)> {
        let (mut atoms, placed) = parts(tree, run, part);
        let last = atoms.iter().map(|a| a.bottom).max()?;
        let spare = (until - last).max(Au(0));

        // As short as can be with the columns there are.
        let (mut least, mut enough) = (Au(0), (last - was).max(Au(0)));
        while enough > least + au(1) {
            let middle = least + (enough - least) / 2;
            if self.cut(&mut atoms, was, middle) {
                enough = middle;
            } else {
                least = middle;
            }
        }
        let height = most.map_or(enough, |m| m.min(enough));
        self.cut(&mut atoms, was, height);
        let reach = atoms.last().map_or(Au(0), |a| a.bottom + a.at.1 - was);
        let height = height.max(reach + spare);

        let step = self.width + self.gap;
        let mut new: Vec<(Au, Au)> = Vec::with_capacity(placed.len());
        for p in &placed {
            let column = |i: usize| atoms.get(i).or(atoms.last()).map_or((0, Au(0)), |a| a.at);
            let ((first, down), (final_, _)) = (column(p.atoms.0), column(p.atoms.1.max(1) - 1));
            let cut = p.atoms.1 > p.atoms.0 && first != final_;
            let (x, y) = p.was;
            let y = if cut { now } else { y + down + now - was };
            let to = (x + step * first, y);
            new.push(to);
            let around = p.around.and_then(|a| new.get(a)).copied();
            let (left, above) = around.unwrap_or((Au(0), Au(0)));
            let (x, y) = to;
            if let Some(f) = tree.get_mut(p.fragment) {
                f.inline_offset = x - left;
                f.block_offset = y - above;
                if cut {
                    f.size.inline += step * (final_ - first);
                    f.size.block = height;
                }
            }
        }
        Some((last, height, atoms.last().map_or(0, |a| a.at.0)))
    }

    /// Put each in the first column where it fits, when they are this high. Whether there
    /// are as many as that takes.
    fn cut(&self, atoms: &mut [Atom], top: Au, height: Au) -> bool {
        let (mut column, mut start, mut bare, mut fits) = (0, top, true, true);
        for i in 0..atoms.len() {
            // Those that may not be cut from this one count with it.
            let rest = atoms.get(i + 1..).unwrap_or_default();
            let held = rest.iter().take_while(|a| a.before == Break::Avoid);
            let Some(own) = atoms.get(i).copied() else {
                return fits;
            };
            let bottom = held.map(|a| a.bottom).fold(own.bottom, Au::max);
            let over = bottom - start > height && own.before != Break::Avoid;
            if !bare && (over || own.before == Break::Always) {
                column += 1;
                start = own.top;
            }
            bare = false;
            fits &= own.bottom - start <= height;
            if let Some(a) = atoms.get_mut(i) {
                a.at = (column, top - start);
            }
        }
        fits && column < self.count
    }
}

/// Everything in `run` that stays whole, in order, and all fragments that have to be put
/// somewhere for it, each after the one it is in.
fn parts(tree: &FragmentTree, run: &[FragmentId], part: &PartOf<'_>) -> (Vec<Atom>, Vec<Placed>) {
    enum Step {
        In(FragmentId, Option<usize>, Break),
        Out(usize, Break),
    }
    let mut atoms: Vec<Atom> = Vec::new();
    let mut placed: Vec<Placed> = Vec::new();
    let mut next = Break::Auto;
    let push = |stack: &mut Vec<Step>, kids: &[FragmentId], around: Option<usize>| {
        let is_line = |k: &FragmentId| tree.get(*k).is_some_and(|f| f.kind == FragmentKind::Line);
        let lines = kids.iter().filter(|k| is_line(k)).count();
        let mut line = lines;
        for k in kids.iter().rev() {
            // Two lines of a text stay together at its beginning and at its end.
            let mut before = Break::Auto;
            if is_line(k) {
                line -= 1;
                if line == 1 || line > 0 && line + 1 == lines {
                    before = Break::Avoid;
                }
            }
            stack.push(Step::In(*k, around, before));
        }
    };
    let mut stack = Vec::new();
    push(&mut stack, run, None);
    while let Some(step) = stack.pop() {
        match step {
            Step::In(fragment, around, before) => {
                let Some(f) = tree.get(fragment) else {
                    continue;
                };
                let of = around.and_then(|a| placed.get(a)).map(|p| p.was);
                let (left, above) = of.unwrap_or((Au(0), Au(0)));
                let was = (left + f.inline_offset, above + f.block_offset);
                let here = atoms.len();
                let own = part(tree, fragment);
                let kids = tree.children(fragment);
                placed.push(Placed {
                    fragment,
                    around,
                    was,
                    atoms: (here, here),
                });
                if own.sort == Sort::Beside {
                    continue;
                }
                next = next.max(before).max(own.before);
                if own.sort == Sort::Loose && !kids.is_empty() {
                    let at = placed.len() - 1;
                    stack.push(Step::Out(at, own.after));
                    push(&mut stack, kids, Some(at));
                    continue;
                }
                if let Some(p) = placed.last_mut() {
                    p.atoms.1 = here + 1;
                }
                let bottom = was.1 + f.size.block;
                atoms.push(Atom {
                    top: was.1,
                    bottom,
                    before: next,
                    at: (0, Au(0)),
                });
                next = own.after;
            }
            Step::Out(at, after) => {
                if let Some(p) = placed.get_mut(at) {
                    p.atoms.1 = atoms.len();
                }
                next = next.max(after);
            }
        }
    }
    (atoms, placed)
}
