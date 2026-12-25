//! Scrolling a page that is too busy to answer.
//!
//! Everything about a page is done by one thread, and a script of it may keep that for
//! seconds. What was painted last can be scrolled all the same: the page's picture is a list
//! of what is drawn and how far each thing moves ([`px_paint::scene`]), so another thread
//! can draw it a little further down. That is what this is for. It changes nothing about the
//! page, which hears of the wheel when it is done with what it does, and then says where it
//! is. Mostly that is where it was shown already.
//!
//! The window says of a wheel twice when the page keeps it waiting: at once
//! ([`ToPage::Ahead`]), and in its turn, together with what came meanwhile. A wheel that is
//! said in its turn stands for all that were said ahead of it.
//!
//! A page that listens to the wheel and may want it for itself, as a map does, is left alone.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use px_ipc::page::{FromPage, Look, MAX_CHUNK_BYTES, PageId, Raw, ToPage};
use px_layout::scroll::Positions;
use px_paint::raster::Canvas;

use crate::forms::Filling;
use crate::live::P;
use crate::page::Drawn;

/// How long a page may take to answer by itself.
const PATIENCE: Duration = Duration::from_millis(40);
/// When to look again while the page's own thread is about to say what it painted.
const SOON: Duration = Duration::from_millis(4);
/// Turns of the wheel that are kept of one page. They come together at most.
const MOST: usize = 256;

/// What was last painted, for whoever paints it scrolled further.
pub(crate) struct Glance {
    pub drawn: Arc<Drawn>,
    pub filling: Filling,
    /// How far it was scrolled.
    pub at: Positions,
    pub look: Look,
    /// The text that the reader has selected.
    pub chosen: Option<(usize, usize)>,
    /// The caret of a text that is edited in place.
    pub caret: Option<(usize, px_paint::display_list::Color)>,
}

/// A turn of the wheel that the page has not heard of.
#[derive(Clone, Copy)]
struct Turn {
    /// The page has once it has taken this many wheels.
    by_then: u64,
    point: P,
    by: P,
    since: Instant,
}

#[derive(Default)]
struct Shown {
    /// What the window has, and how far down the page that is.
    sent: Option<Canvas>,
    down: i32,
    glance: Option<Glance>,
    /// Wheels that were said in their turn, and those of them that the page has taken.
    heard: u64,
    done: u64,
    turns: Vec<Turn>,
    /// How many of the turns are in what the window has.
    seen: usize,
    /// The window has something that is not how the page is.
    off: bool,
}

#[derive(Default)]
struct Inner {
    pages: BTreeMap<PageId, Shown>,
    /// Something was painted that is not on its way yet, and must not be overtaken.
    unsaid: bool,
}

/// See the module documentation. Clones are the same.
#[derive(Clone, Default)]
pub struct Ahead(Arc<Mutex<Inner>>);

/// Fewer rows than this that only moved are said as they are.
const FEW: usize = 8;

/// The rows of `now` that are those of `old` from `by` further down: from which on, and how many.
/// In an order in which each can be moved in place after the other.
fn moved(old: &Canvas, now: &Canvas, by: i32) -> Vec<(usize, usize)> {
    let row = (now.width as usize * 4).max(1);
    let (Ok(by), Ok(by16)) = (isize::try_from(by), i16::try_from(by)) else {
        return Vec::new();
    };
    if by16 == 0 {
        return Vec::new();
    }
    let was = |y: usize| {
        let y = y.checked_add_signed(by)?;
        old.pixels.get(y * row..(y + 1) * row)
    };
    let mut runs = Vec::new();
    let mut from = 0;
    let count = now.pixels.len() / row;
    for (y, is) in now.pixels.chunks_exact(row).enumerate() {
        if was(y) != Some(is) {
            runs.push((from, y - from));
            from = y + 1;
        }
    }
    runs.push((from, count.saturating_sub(from)));
    runs.retain(|r| r.1 >= FEW);
    if by < 0 {
        runs.reverse();
    }
    runs
}

/// The rows of a picture that are not as they were in the one before, which was scrolled by so
/// much less.
fn rows(page: PageId, old: Option<&Canvas>, now: &Canvas, by: i32, out: &mut Vec<FromPage>) {
    let row = (now.width as usize * 4).max(1);
    let old = old.filter(|c| (c.width, c.height) == (now.width, now.height));
    let there = old.map(|o| moved(o, now, by)).unwrap_or_default();
    for (y, rows) in &there {
        if let (Ok(y), Ok(rows), Ok(by)) =
            (u16::try_from(*y), u16::try_from(*rows), i16::try_from(by))
        {
            out.push(FromPage::Slid { page, y, rows, by });
        }
    }
    let most = (MAX_CHUNK_BYTES / row).max(1);
    let mut send = |from: usize, to: usize| {
        let bytes = now.pixels.get(from * row..to * row);
        let bytes = bytes.unwrap_or_default().to_vec();
        if let (Ok(y), Ok(pixels)) = (u16::try_from(from), Raw::new(bytes)) {
            out.push(FromPage::Rows { page, y, pixels });
        }
    };
    // Runs of rows that are not as they were.
    let mut run: Option<usize> = None;
    let count = now.pixels.len() / row;
    for (y, is) in now.pixels.chunks_exact(row).enumerate() {
        let same = there.iter().any(|(a, n)| (*a..a + n).contains(&y))
            || old.is_some_and(|o| o.pixels.get(y * row..(y + 1) * row) == Some(is));
        match (run, !same) {
            (None, true) => run = Some(y),
            (Some(from), true) if y - from >= most => {
                send(from, y);
                run = Some(y);
            }
            (Some(from), false) => {
                send(from, y);
                run = None;
            }
            _ => {}
        }
    }
    if let Some(from) = run {
        send(from, count);
    }
    let size = |n: u32| u16::try_from(n).unwrap_or(u16::MAX);
    out.push(FromPage::Drawn {
        page,
        size: (size(now.width), size(now.height)),
    });
}

impl Shown {
    /// The page as it was, scrolled by what it has not heard of. `None` when that moves
    /// nothing, or when only the page can draw it.
    fn further(&self) -> Option<(Canvas, i32)> {
        let g = self.glance.as_ref()?;
        let view = (i32::from(g.look.size.0), i32::from(g.look.size.1));
        let mut at = g.at.clone();
        let mut moved = false;
        for t in &self.turns {
            moved |= g.turn(t.point, t.by, &mut at, view);
        }
        let down = at.document.1;
        moved.then(|| Some((g.picture(&at)?, down))).flatten()
    }
}

impl Glance {
    fn turn(&self, point: P, by: P, at: &mut Positions, view: P) -> bool {
        // A field or a list that has more than it shows scrolls by itself.
        let node = self.drawn.node_at(point, at, view);
        !node.is_some_and(|n| self.filling.scrolls_inside(n))
            && self.drawn.scroll_under(point, by, at, view)
    }
}

impl Ahead {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    // -- what the thread that reads what the window says does ----------------------------

    /// Take note of what the window says, before the page does. Returns whether it is to be
    /// looked at soon ([`Ahead::look`]).
    #[must_use]
    pub fn hear(&self, message: &ToPage) -> bool {
        let (page, point, by) = match message {
            ToPage::Open { page, .. } => {
                self.open(*page);
                return false;
            }
            ToPage::Ahead { page, point, by } => (*page, *point, *by),
            ToPage::Input { page, input } => {
                let Some((point, by, mods)) = input.turn() else {
                    return false;
                };
                (*page, point, crate::view::turned(by, mods.shift))
            }
            _ => return false,
        };
        let mut inner = self.inner();
        let Some(s) = inner.pages.get_mut(&page) else {
            return false;
        };
        let by_then = s.heard + 1;
        if matches!(message, ToPage::Input { .. }) {
            s.heard = by_then;
            // It is told of what was said ahead.
            if s.turns.last().is_some_and(|t| t.by_then == by_then) {
                return false;
            }
        }
        if s.turns.len() < MOST {
            s.turns.push(Turn {
                by_then,
                point,
                by,
                since: Instant::now(),
            });
        }
        true
    }

    // -- what the thread that has the pages does -----------------------------------------

    pub(crate) fn open(&self, page: PageId) {
        self.inner().pages.entry(page).or_default();
    }

    pub(crate) fn close(&self, page: PageId) {
        self.inner().pages.remove(&page);
    }

    /// The page takes a wheel that was said in its turn.
    pub(crate) fn take(&self, page: PageId) {
        if let Some(s) = self.inner().pages.get_mut(&page) {
            s.done = (s.done + 1).min(s.heard);
        }
    }

    /// Whether the window has something else than the page as it is, so that it has to be
    /// painted even if nothing about it has changed.
    pub(crate) fn is_off(&self, page: PageId) -> bool {
        let mut inner = self.inner();
        let Some(s) = inner.pages.get_mut(&page) else {
            return false;
        };
        if !s.off {
            // The page has taken them, and is where it was.
            let done = s.done;
            s.turns.retain(|t| t.by_then > done);
        }
        s.off
    }

    /// Scroll `at` by what the page has yet to hear of: it is shown there already.
    pub(crate) fn go_on(
        &self,
        page: PageId,
        by: impl Fn(P, P, &mut Positions),
        at: &mut Positions,
    ) {
        let inner = self.inner();
        let Some(s) = inner.pages.get(&page).filter(|s| s.off) else {
            return;
        };
        for t in s.turns.iter().take(s.seen).filter(|t| t.by_then > s.done) {
            by(t.point, t.by, at);
        }
    }

    /// What the page looks like now, for the window. `glance` is how to draw it scrolled.
    pub(crate) fn put(
        &self,
        page: PageId,
        (now, down): (Canvas, i32),
        glance: Option<Glance>,
        out: &mut Vec<FromPage>,
    ) {
        let mut inner = self.inner();
        let mut gone = Shown::default();
        let s = inner.pages.get_mut(&page).unwrap_or(&mut gone);
        let done = s.done;
        let before = s.turns.iter().take(s.seen);
        let before = before.filter(|t| t.by_then > done).count();
        s.turns.retain(|t| t.by_then > done);
        (s.seen, s.off) = (before, s.off && before > 0);
        rows(
            page,
            s.sent.as_ref(),
            &now,
            down.saturating_sub(s.down),
            out,
        );
        (s.sent, s.down) = (Some(now), down);
        s.glance = glance;
        inner.unsaid = true;
    }

    /// What was painted is on its way to the window.
    pub fn said(&self) {
        self.inner().unsaid = false;
    }

    /// Nobody sees the page: it is painted whole when somebody does.
    pub(crate) fn hide(&self, page: PageId) {
        if let Some(s) = self.inner().pages.get_mut(&page) {
            (s.sent, s.glance, s.off) = (None, None, false);
        }
    }

    /// What was painted is about to be changed.
    pub(crate) fn forget(&self, page: PageId) {
        if let Some(s) = self.inner().pages.get_mut(&page) {
            s.glance = None;
        }
    }

    // -- what a third thread does --------------------------------------------------------

    /// Show the pages that keep the reader waiting where they will be. Returns when to look
    /// again, if there is something to look for.
    ///
    /// # Errors
    ///
    /// What `say` fails with.
    pub fn look<E>(
        &self,
        mut say: impl FnMut(&FromPage) -> Result<(), E>,
    ) -> Result<Option<Duration>, E> {
        let mut inner = self.inner();
        let mut again: Option<Duration> = None;
        let mut out = Vec::new();
        let Inner { pages, unsaid } = &mut *inner;
        for (page, s) in pages.iter_mut() {
            let Some(first) = s.turns.get(s.seen) else {
                continue;
            };
            let wait = PATIENCE.saturating_sub(first.since.elapsed());
            let wait = if s.off { Duration::ZERO } else { wait };
            if *unsaid || !wait.is_zero() {
                let wait = wait.max(SOON);
                again = Some(again.map_or(wait, |a| a.min(wait)));
                continue;
            }
            s.seen = s.turns.len();
            if let Some((canvas, down)) = s.further() {
                let by = down.saturating_sub(s.down);
                rows(*page, s.sent.as_ref(), &canvas, by, &mut out);
                (s.sent, s.down) = (Some(canvas), down);
                s.off = true;
            }
        }
        for message in &out {
            say(message)?;
        }
        Ok(again)
    }
}
