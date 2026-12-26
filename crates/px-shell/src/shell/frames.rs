//! Pages in the frames of other pages.
//!
//! Each is a page like any other, with a load and a process: that of the page at the top
//! when it is of the same origin, and otherwise one that it shares only with what is of its
//! origin in the same tab under the same page. A page and what is in its frames know
//! nothing of each other but what the standards let them say ([`super::going`] has where
//! they may go).
//!
//! What the reader sees is put together here, in the window: a page says where its frames
//! are and what it draws over them, and gets no picture of what is in them. It is here,
//! too, that is found out what the pointer is over. A page could say something false about
//! its own frames, but only about where they are, which it decides anyway.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;

use px_ipc::gpu::Bounded;
use px_ipc::page::{
    Beside, Focus, FrameNo, FrameSaid, Input, Inside, Keys, MAX_CHUNK_BYTES, PageId, Pixels,
    Placed, Raw, ShortText, Shown, ToPage, UrlText, Whom, Within, Work,
};
use px_net::browse::{Ask, Frame, Source};
use px_net::transport::Cancel;
use px_paint::raster::Canvas;
use px_ui::geom::Point;
use px_websec::origin::{Origin, Url};
use px_websec::referrer::ReferrerPolicy;

use super::pages::{Doc, DocId};
use super::{Shell, Trip};
use crate::arrive::Arrived;
use crate::loads::Step;
use crate::nav::{Location, Target};

/// How many pages can be in one another.
const DEEPEST: usize = 8;

/// How many can be in the frames of one tab, however deep.
const MOST: usize = 128;

/// How many pixels the pages in the frames of a tab have together.
const ROOM: usize = 64 << 20;

/// How many bytes of messages wait for a page that does not read them.
const UNREAD: usize = 64 << 20;

/// A frame of a page.
pub(super) struct Nest {
    said: FrameSaid,
    /// The page in it.
    pub(super) shown: Option<DocId>,
    /// One that is on its way.
    coming: Option<Coming>,
    /// Where it is in the picture of its page that is shown, and what is over it there.
    placed: Option<Placed>,
    over: Option<Canvas>,
}

struct Coming {
    /// Its number in [`crate::loads::Loads`], if anything is fetched for it.
    load: Option<u64>,
    cancel: Cancel,
    doc: Option<DocId>,
    /// The reader wanted it, so that going back leads to what was there before.
    steps: bool,
}

/// What a page says of its frames that belongs to its next picture.
#[derive(Default)]
pub(super) struct Next {
    places: Option<Vec<Placed>>,
    over: BTreeMap<FrameNo, Vec<(u16, Vec<u8>)>>,
    /// How much there is over them all.
    bytes: usize,
}

fn has(r: Pixels, (x, y): (i32, i32)) -> bool {
    let end = |at: i32, by: u16| at.saturating_add(i32::from(by));
    (r.0..end(r.0, r.2)).contains(&x) && (r.1..end(r.1, r.3)).contains(&y)
}

/// The part of `r` that is in a picture of this size. That is all of it, or the page says
/// what is not so.
fn within(r: Pixels, (w, h): (u16, u16)) -> Pixels {
    let side = |at: i32, by: u16, most: u16| {
        let end = at.saturating_add(i32::from(by)).min(i32::from(most));
        let at = at.clamp(0, i32::from(most));
        (at, u16::try_from(end.saturating_sub(at)).unwrap_or(0))
    };
    let ((x, w), (y, h)) = (side(r.0, r.2, w), side(r.1, r.3, h));
    (x, y, w, h)
}

/// The size a page is drawn at to be in a frame of this size: all of it, unless nobody has
/// use for so much.
fn size_of(place: &Placed) -> Option<(u16, u16)> {
    let most = px_ipc::page::MAX_EDGE;
    let (w, h) = (place.area.2.min(most), place.area.3.min(most));
    (w > 0 && h > 0).then_some((w, h))
}

impl Nest {
    /// The page whose scripts run in it: one that has begun to come is there already, to
    /// them.
    pub(super) fn running(&self) -> Option<DocId> {
        let coming = self.coming.as_ref().and_then(|c| c.doc);
        coming.or(self.shown)
    }
}

impl Next {
    pub(super) fn place(&mut self, places: Bounded<Placed, { px_ipc::page::MAX_FRAMES }>) {
        self.places = Some(places.into_vec());
    }

    pub(super) fn over(&mut self, frame: FrameNo, y: u16, pixels: Vec<u8>, most: usize) {
        if self.over.len() >= MOST && !self.over.contains_key(&frame) {
            return;
        }
        self.bytes = self.bytes.saturating_add(pixels.len());
        if self.bytes <= most {
            self.over.entry(frame).or_default().push((y, pixels));
        }
    }
}

impl Doc {
    /// The picture has changed to one where the frames are elsewhere.
    pub(super) fn place_frames(&mut self, size: (u16, u16)) {
        let next = std::mem::take(&mut self.next);
        if let Some(places) = next.places {
            for n in self.frames.values_mut() {
                n.placed = None;
            }
            self.order.clear();
            for mut p in places {
                p.seen = within(p.seen, size);
                if let Some(n) = self.frames.get_mut(&p.frame)
                    && n.placed.is_none()
                {
                    self.order.push(p.frame);
                    n.placed = Some(p);
                }
            }
        }
        for (frame, rows) in next.over {
            let Some(n) = self.frames.get_mut(&frame) else {
                continue;
            };
            let Some(p) = n.placed.as_ref().filter(|p| p.over) else {
                continue;
            };
            let (w, h) = (u32::from(p.seen.2), u32::from(p.seen.3));
            let same = n.over.take().filter(|c| (c.width, c.height) == (w, h));
            let mut canvas = same.unwrap_or_else(|| clear(w, h));
            let rows = rows.into_iter().map(|(y, bytes)| Piece::Rows(y, bytes));
            put_rows(&mut canvas, &rows.collect::<Vec<_>>(), false);
            n.over = Some(canvas);
        }
        for n in self.frames.values_mut() {
            if n.placed.as_ref().is_none_or(|p| !p.over) {
                n.over = None;
            }
        }
    }
}

pub(super) fn origin_of(url: &str) -> Option<String> {
    let origin = Origin::from_url(&Url::parse(url)?);
    (!origin.is_opaque()).then(|| origin.serialize())
}

/// Nothing, of this size.
fn clear(width: u32, height: u32) -> Canvas {
    Canvas {
        width,
        height,
        pixels: vec![0; width as usize * height as usize * 4],
    }
}

/// What comes of a picture of a page.
pub(super) enum Piece {
    /// Rows from this one on.
    Rows(u16, Vec<u8>),
    /// So many rows from this one on are those that were so much further down.
    Moved(u16, u16, i16),
}

/// Put rows where they belong. What is not of this size is left out. `solid` when nothing can be
/// seen through them.
pub(super) fn put_rows(canvas: &mut Canvas, pieces: &[Piece], solid: bool) {
    let row = canvas.width as usize * 4;
    for piece in pieces {
        match piece {
            Piece::Rows(y, bytes) => {
                let from = usize::from(*y) * row;
                let to = from.saturating_add(bytes.len());
                let Some(there) = canvas.pixels.get_mut(from..to) else {
                    continue;
                };
                there.copy_from_slice(bytes);
                if solid {
                    // What is under a page is white, whatever it says of itself.
                    for p in there.as_chunks_mut::<4>().0 {
                        p[3] = 255;
                    }
                }
            }
            Piece::Moved(y, rows, by) => {
                let to = usize::from(*y);
                let Some(from) = to.checked_add_signed(isize::from(*by)) else {
                    continue;
                };
                let rows = usize::from(*rows);
                if from.max(to) + rows <= canvas.height as usize {
                    canvas
                        .pixels
                        .copy_within(from * row..(from + rows) * row, to * row);
                }
            }
        }
    }
}

/// Draw a part of `src` over `dst` with its corner at `at`. The colours of both are times
/// how solid they are.
fn lay(dst: &mut Canvas, src: &Canvas, at: (i32, i32), part: Pixels, alpha: u8) {
    let whole = |c: &Canvas| (c.width as i32, c.height as i32);
    let ((dw, dh), (sw, sh)) = (whole(dst), whole(src));
    let right = part.0.saturating_add(i32::from(part.2));
    let bottom = part.1.saturating_add(i32::from(part.3));
    let x0 = part.0.max(at.0).max(0);
    let x1 = right.min(at.0.saturating_add(sw)).min(dw);
    let y1 = bottom.min(at.1.saturating_add(sh)).min(dh);
    if x0 >= x1 {
        return;
    }
    let bytes = (x1 - x0) as usize * 4;
    let run = |c: &Canvas, x: i32, y: i32| {
        let from = (y as usize * c.width as usize + x as usize) * 4;
        from..from + bytes
    };
    for y in part.1.max(at.1).max(0)..y1 {
        let from = src.pixels.get(run(src, x0 - at.0, y - at.1));
        let range = run(dst, x0, y);
        let (Some(from), Some(to)) = (from, dst.pixels.get_mut(range)) else {
            continue;
        };
        let (to, from) = (to.as_chunks_mut::<4>().0, from.as_chunks::<4>().0);
        for (to, from) in to.iter_mut().zip(from) {
            let [_, _, _, solid] = *from;
            match (solid, alpha) {
                (255, 255) => to.copy_from_slice(from),
                (0, _) | (_, 0) => {}
                _ => {
                    let times = |a: u32, b: u32| (a * b + 127) / 255;
                    let through = 255 - times(u32::from(solid), u32::from(alpha));
                    for (t, f) in to.iter_mut().zip(from) {
                        let own = times(u32::from(*f), u32::from(alpha));
                        let sum = own + times(u32::from(*t), through);
                        *t = u8::try_from(sum).unwrap_or(255);
                    }
                }
            }
        }
    }
}

/// How a page is scrolled by the reader's hand.
#[derive(Copy, Clone, PartialEq, Eq)]
pub(super) enum Turning {
    /// By so many pixels.
    Wheel,
    /// By a wheel that goes by notches.
    Notch,
    /// By itself, towards the pointer.
    Drift,
}

impl Shell {
    // -- who is in whom -----------------------------------------------------------

    /// The page at the top of what a page is in, which is the page itself if it is in none.
    pub(super) fn root_of(&self, doc: DocId) -> DocId {
        let up = |d: &DocId| self.docs.get(d)?.inside.map(|(d, _)| d);
        std::iter::successors(Some(doc), up).last().unwrap_or(doc)
    }

    /// Whether `doc` is somewhere in `around`.
    pub(super) fn is_in(&self, doc: DocId, around: DocId) -> bool {
        let up = |d: &DocId| self.docs.get(d)?.inside.map(|(d, _)| d);
        std::iter::successors(Some(doc), up)
            .skip(1)
            .any(|d| d == around)
    }

    /// A page and all that are in its frames, those that are on their way with them.
    pub(super) fn tree_of(&self, doc: DocId) -> Vec<DocId> {
        let mut out = vec![doc];
        let mut i = 0;
        while let Some(d) = out.get(i).copied() {
            i += 1;
            if let Some(d) = self.docs.get(&d) {
                for n in d.frames.values() {
                    out.extend(n.shown);
                    out.extend(n.coming.as_ref().and_then(|c| c.doc));
                }
            }
        }
        out
    }

    /// The frame in the tab of a page that has the name which the page has said, if it may be
    /// moved by it: it is in the page, or in one of the page's own origin (HTML, "familiar
    /// with").
    pub(super) fn called(&self, by: DocId) -> Option<(DocId, FrameNo)> {
        let of = |d: DocId| self.docs.get(&d)?.from.as_ref()?.origin();
        let own = of(by);
        let up = |d: &DocId| self.docs.get(d)?.inside.map(|(d, _)| d);
        let may = |around: DocId| {
            let mut all = std::iter::successors(Some(around), up);
            all.any(|d| d == by || own.is_some() && of(d) == own)
        };
        let name = &self.docs.get(&by)?.calls;
        if name.as_str().is_empty() {
            return None;
        }
        self.tree_of(self.root_of(by)).into_iter().find_map(|d| {
            let mut frames = self.docs.get(&d)?.frames.iter();
            let (no, _) = frames.find(|(_, n)| n.said.name == *name)?;
            may(d).then_some((d, *no))
        })
    }

    /// Whether a page is one of those that the reader is looking at.
    pub(super) fn is_in_active(&self, doc: DocId) -> bool {
        self.active_doc_id() == Some(self.root_of(doc))
    }

    /// Whether somebody is there who can have meant what a page asks for: the reader in the
    /// tab that they see, or a program in the one that it used last.
    pub(super) fn is_attended(&self, doc: DocId) -> bool {
        let of = self.docs.get(&doc).map(|d| d.tab);
        self.is_in_active(doc) || of.is_some_and(|t| self.programs.is_driven(t))
    }

    /// The page that the reader has last pressed something in.
    pub(super) fn focused_id(&self) -> Option<DocId> {
        let top = self.active_doc_id()?;
        let t = self.tabs.get(self.active)?;
        let there = |d: &DocId| self.docs.contains_key(d) && self.root_of(*d) == top;
        Some(t.focus.filter(there).unwrap_or(top))
    }

    pub(super) fn focused(&self) -> Option<&Doc> {
        self.docs.get(&self.focused_id()?)
    }

    /// Where a page begins in the page area.
    pub(super) fn corner_of(&self, doc: DocId) -> (i32, i32) {
        let (mut x, mut y) = (0i32, 0i32);
        let mut at = Some(doc);
        while let Some((around, frame)) = at.and_then(|d| self.docs.get(&d)?.inside) {
            let place = self.docs.get(&around).and_then(|d| d.frames.get(&frame));
            if let Some(p) = place.and_then(|n| n.placed.as_ref()) {
                x = x.saturating_add(p.area.0);
                y = y.saturating_add(p.area.1);
            }
            at = Some(around);
        }
        (x, y)
    }

    /// The page that the reader sees at a point of the page area, and where in it that is.
    pub(super) fn page_at(&self, top: DocId, point: (i32, i32)) -> (DocId, (i32, i32)) {
        let (mut at, mut point) = (top, point);
        while let Some(d) = self.docs.get(&at) {
            let mut nests = d.order.iter().rev().filter_map(|no| d.frames.get(no));
            let inner = nests.find_map(|n| {
                let p = n.placed.as_ref()?;
                let covers = p.covers.as_ref()?;
                let open = has(p.seen, point) && !covers.as_slice().iter().any(|c| has(*c, point));
                Some((n.shown.filter(|_| open)?, (p.area.0, p.area.1)))
            });
            let Some((doc, corner)) = inner else { break };
            at = doc;
            point = (point.0 - corner.0, point.1 - corner.1);
        }
        (at, point)
    }

    /// The size each page in the frames of `top` is to be drawn at.
    pub(super) fn sizes_in(&self, top: DocId) -> Vec<(DocId, (u16, u16))> {
        let mut out = Vec::new();
        let mut room = ROOM;
        for doc in self.tree_of(top) {
            // Only what is in one that is drawn itself.
            if doc != top && !out.iter().any(|(d, _)| *d == doc) {
                continue;
            }
            let Some(d) = self.docs.get(&doc) else {
                continue;
            };
            for n in d.order.iter().filter_map(|no| d.frames.get(no)) {
                let Some(size) = n.placed.as_ref().and_then(size_of) else {
                    continue;
                };
                let coming = n.coming.as_ref().and_then(|c| c.doc);
                for doc in n.shown.into_iter().chain(coming) {
                    let pixels = usize::from(size.0) * usize::from(size.1);
                    if let Some(rest) = room.checked_sub(pixels) {
                        room = rest;
                        out.push((doc, size));
                    }
                }
            }
        }
        out
    }

    /// The picture of a page with what is in its frames.
    pub(super) fn picture_of(&self, doc: DocId) -> Option<Cow<'_, Canvas>> {
        let d = self.docs.get(&doc)?;
        let mut out = Cow::Borrowed(d.canvas.as_ref()?);
        for n in d.order.iter().filter_map(|no| d.frames.get(no)) {
            let Some(p) = n.placed.as_ref().filter(|p| p.seen.2 > 0 && p.seen.3 > 0) else {
                continue;
            };
            let Some(inner) = n.shown.and_then(|d| self.picture_of(d)) else {
                continue;
            };
            let out = out.to_mut();
            lay(out, &inner, (p.area.0, p.area.1), p.seen, p.alpha);
            if let Some(over) = &n.over {
                lay(out, over, (p.seen.0, p.seen.1), p.seen, 255);
            }
        }
        Some(out)
    }

    /// Whether a page in a frame that the reader sees is not drawn as it should be yet.
    pub(super) fn has_frames_behind(&self, top: DocId) -> bool {
        self.sizes_in(top).iter().any(|(doc, size)| {
            let has = self.docs.get(doc).and_then(|d| d.canvas.as_ref());
            let size = (u32::from(size.0), u32::from(size.1));
            has.is_some_and(|c| (c.width, c.height) != size) || !self.is_settled(*doc)
        })
    }

    /// Whether anything is on its way into a frame.
    pub(super) fn frames_coming(&self) -> bool {
        let mut all = self.docs.values().flat_map(|d| d.frames.values());
        all.any(|n| n.coming.is_some())
    }

    // -- what goes into them ------------------------------------------------------

    /// A page says that it has a frame, or that one is to have something else in it.
    pub(super) fn frame_said(&mut self, page: DocId, frame: FrameNo, said: FrameSaid) {
        let top = self.root_of(page);
        let many = || {
            let tree = self.tree_of(top);
            let docs = tree.iter().filter_map(|d| self.docs.get(d));
            docs.map(|d| d.frames.len()).sum::<usize>() >= MOST
        };
        let known = self.docs.get(&page).and_then(|d| d.frames.get(&frame));
        // A page that says once more where one goes wants it to go there again.
        let goes = matches!(said.inside, Inside::Address(_) | Inside::Written(_));
        let same = !goes && known.is_some_and(|n| n.said.inside == said.inside);
        if known.is_none() && many() {
            self.tell_framed(page, frame);
            return;
        }
        let Some(d) = self.docs.get_mut(&page) else {
            return;
        };
        let inside = said.inside.clone();
        let nest = d.frames.entry(frame).or_insert_with(|| Nest {
            said: said.clone(),
            shown: None,
            coming: None,
            placed: None,
            over: None,
        });
        nest.said = said;
        if same {
            return;
        }
        let from = d.from.clone();
        match inside {
            Inside::Nothing => self.empty(page, frame),
            Inside::Address(url) => {
                let ask = Ask {
                    url: url.into_string(),
                    from,
                    ..Ask::default()
                };
                self.fill(page, frame, ask);
            }
            Inside::Written(text) => self.write_in(page, frame, text.as_str()),
            Inside::Work(work) => self.work_in(page, frame, &work),
            // It is there. This gives it a place in the window and its number.
            Inside::Own => self.write_in(page, frame, ""),
        }
    }

    /// A page no longer has a frame.
    pub(super) fn unframe(&mut self, page: DocId, frame: FrameNo) {
        self.empty(page, frame);
        if let Some(d) = self.docs.get_mut(&page) {
            d.frames.remove(&frame);
            d.order.retain(|f| *f != frame);
        }
    }

    /// Have nothing in a frame, and nothing on its way there.
    fn empty(&mut self, page: DocId, frame: FrameNo) {
        self.forget_coming(page, frame);
        let nest = self.nest(page, frame);
        if let Some(old) = nest.and_then(|n| n.shown.take()) {
            self.drop_doc(old);
        }
    }

    /// The frames of a page that is gone are gone with it.
    pub(super) fn drop_frames(&mut self, frames: BTreeMap<FrameNo, Nest>) {
        for n in frames.into_values() {
            let coming = n.coming.and_then(|c| {
                c.cancel.cancel();
                if let Some(load) = c.load {
                    self.loads.end(load);
                }
                c.doc
            });
            for doc in n.shown.into_iter().chain(coming) {
                self.drop_doc(doc);
            }
        }
    }

    fn nest(&mut self, page: DocId, frame: FrameNo) -> Option<&mut Nest> {
        self.docs.get_mut(&page)?.frames.get_mut(&frame)
    }

    /// Wait no longer for what is on its way into a frame.
    fn forget_coming(&mut self, page: DocId, frame: FrameNo) {
        let coming = self.nest(page, frame).and_then(|n| n.coming.take());
        let Some(c) = coming else { return };
        c.cancel.cancel();
        if let Some(load) = c.load {
            self.loads.end(load);
        }
        if let Some(doc) = c.doc {
            self.drop_doc(doc);
        }
    }

    /// The page is there that a frame waits for, or there will be none.
    fn tell_framed(&mut self, page: DocId, frame: FrameNo) {
        let page = page.page();
        self.pages.tell(ToPage::Framed { page, frame });
    }

    /// What the network is told of a frame; `None` when nothing can be in it.
    fn frame_for_net(&self, page: DocId, frame: FrameNo) -> Option<Frame> {
        let d = self.docs.get(&page)?;
        let said = &d.frames.get(&frame)?.said;
        let made = Frame {
            of: Arc::clone(d.from.as_ref()?),
            sandbox: said.sandbox.as_ref().map(|s| s.as_str().to_owned()),
            referrer_policy: ReferrerPolicy::from_token(said.policy.as_str()),
        };
        (made.depth() <= DEEPEST).then_some(made)
    }

    /// Load a page into a frame.
    pub(super) fn fill(&mut self, page: DocId, frame: FrameNo, ask: Ask) {
        self.forget_coming(page, frame);
        let bare = |u: &str| u.split('#').next().unwrap_or_default().to_owned();
        let to = bare(&ask.url);
        let up = |d: &DocId| self.docs.get(d)?.inside.map(|(d, _)| d);
        // A page in itself would go on for ever.
        let again = std::iter::successors(Some(page), up).any(|d| {
            let from = self.docs.get(&d).and_then(|d| d.from.as_ref());
            from.is_some_and(|f| bare(f.url()) == to)
        });
        let Some(made) = self.frame_for_net(page, frame).filter(|_| !again) else {
            self.tell_framed(page, frame);
            return;
        };
        let cancel = Cancel::default();
        let ask = Ask {
            frame: Some(made),
            ..ask
        };
        let load = self.loads.start(ask, self.how_for(page), &cancel);
        self.expect(page, frame, Some(load), cancel);
    }

    /// How something is fetched for what is in a page.
    fn how_for(&self, page: DocId) -> crate::loads::How {
        let of = self.docs.get(&page).map(|d| d.tab);
        let tab = self.tabs.iter().position(|t| Some(t.id) == of);
        tab.map(|t| self.how(t)).unwrap_or_default()
    }

    fn expect(&mut self, page: DocId, frame: FrameNo, load: Option<u64>, cancel: Cancel) {
        if let Some(n) = self.nest(page, frame) {
            n.coming = Some(Coming {
                load,
                cancel,
                doc: None,
                steps: false,
            });
        }
    }

    /// Have a page in a frame that is written in the page around it.
    fn write_in(&mut self, page: DocId, frame: FrameNo, text: &str) {
        self.forget_coming(page, frame);
        let Some(made) = self.frame_for_net(page, frame) else {
            self.tell_framed(page, frame);
            return;
        };
        let source = made.written();
        let base = self.docs.get(&page).and_then(|d| d.base.clone());
        let cancel = Cancel::default();
        let how = self.how_for(page);
        let load = self.loads.stand_in(Arc::clone(&source), how, &cancel);
        self.expect(page, frame, Some(load), cancel);
        self.arrive_in(page, frame, Arrived::written(source, base, text));
    }

    /// Have a worker of a page in a frame, which has no place that anybody could see.
    fn work_in(&mut self, page: DocId, frame: FrameNo, work: &Work) {
        let own = self.docs.get(&page).and_then(|d| d.from.as_ref()?.origin());
        let of = origin_of(work.url.as_str());
        let made = self.frame_for_net(page, frame);
        let Some(made) = made.filter(|_| own.is_some() && own == of) else {
            self.tell_framed(page, frame);
            return;
        };
        let source = made.written();
        let cancel = Cancel::default();
        let how = self.how_for(page);
        let load = self.loads.stand_in(Arc::clone(&source), how, &cancel);
        self.expect(page, frame, Some(load), cancel);
        self.arrive_in(page, frame, Arrived::work(source, work));
    }

    /// Hear what a load has to say that is for a frame. Anything else is handed back.
    pub(super) fn hear_of_frame(&mut self, load: u64, step: Step) -> Option<Step> {
        let found = self.docs.iter().find_map(|(id, d)| {
            let waits = |n: &Nest| n.coming.as_ref().is_some_and(|c| c.load == Some(load));
            let (frame, _) = d.frames.iter().find(|(_, n)| waits(n))?;
            Some((*id, *frame))
        });
        let Some((page, frame)) = found else {
            return Some(step);
        };
        match step {
            Step::Page(arrived) => self.arrive_in(page, frame, *arrived),
            Step::Nothing | Step::Saving(_) => {
                self.forget_coming(page, frame);
                self.tell_framed(page, frame);
            }
            Step::Tracker => self.count_tracker(page),
            // Nothing of it is for a page that has not come.
            _ => {}
        }
        None
    }

    /// Something that was there to follow the reader was not fetched for a page: the one at
    /// the top answers for it.
    pub(super) fn count_tracker(&mut self, page: DocId) {
        let top = self.root_of(page);
        if let Some(d) = self.docs.get_mut(&top) {
            d.trackers = d.trackers.saturating_add(1);
        }
    }

    /// A page has come for a frame: hand it to a process.
    fn arrive_in(&mut self, page: DocId, frame: FrameNo, arrived: Arrived) {
        let id = self.new_doc_id();
        let top = self.root_of(page);
        let Some((home, tab, group)) = self.docs.get(&top).map(|t| {
            let of = |s: Option<&Arc<Source>>| s.and_then(|s| s.origin());
            let (own, whole) = (of(arrived.from.as_ref()), of(t.from.as_ref()));
            let works = matches!(arrived.opening.shown, Shown::Work { .. });
            let site = match own {
                _ if arrived.site.is_empty() => String::new(),
                // What it is busy with is not to keep the page from anything.
                Some(own) if works => format!("{}|{own}|#{}", t.site, id.0),
                Some(own) if Some(&own) == whole.as_ref() => t.site.clone(),
                Some(own) => format!("{}|{own}", t.site),
                // Of an origin that is nobody else's.
                None => format!("{}|#{}", t.site, id.0),
            };
            (site, t.tab, t.group)
        }) else {
            return;
        };
        let up = |d: &DocId| self.docs.get(d)?.inside.map(|(d, _)| d);
        let around: Vec<DocId> = std::iter::successors(Some(page), up).collect();
        let depth = u8::try_from(around.len()).unwrap_or(u8::MAX);
        let safe = around.iter().all(|d| {
            let from = self.docs.get(d).and_then(|d| d.from.as_ref());
            from.is_some_and(|f| f.is_secure())
        });
        // One process, and one origin that is somebody's: they may reach into each other.
        let near = self.docs.get(&page).is_some_and(|d| {
            let of = |s: Option<&Arc<Source>>| s.and_then(|s| s.origin());
            let own = of(arrived.from.as_ref());
            !arrived.failed && d.site == home && own.is_some() && own == of(d.from.as_ref())
        });
        let Some(n) = self.nest(page, frame) else {
            return;
        };
        let (name, still) = (n.said.name.clone(), n.said.still);
        let of = near.then(|| (page.page(), frame));
        let Some(coming) = &mut n.coming else { return };
        coming.doc = Some(id);
        let mut load = coming.load;
        if arrived.failed {
            // One of ours in its place, which needs nothing.
            if let Some(l) = coming.load.take() {
                self.loads.end(l);
            }
            load = None;
        }
        let arrived = Arrived {
            site: home,
            ..arrived
        };
        let written = arrived.written;
        let mut opening = arrived.opening.clone();
        opening.within = Some(Within {
            name,
            depth,
            safe,
            written,
            of,
            still,
        });
        let url = arrived.final_url.clone();
        let fragment = arrived.fragment.clone();
        let at = url.map(|u| Target {
            fragment: fragment.clone(),
            ..Target::web(&u)
        });
        let home = arrived.home(group);
        let (body, more) = (arrived.body.clone(), arrived.more);
        let mut doc = Doc::new(tab, arrived, load);
        doc.inside = Some((page, frame));
        doc.group = group;
        doc.at = at;
        doc.ended = None;
        self.docs.insert(id, doc);
        self.pages.open(id.page(), &home, opening);
        if let Some(at) = self.tab_of(self.root_of(id)) {
            self.tell_places(at, id);
        }
        self.tell_beside(page);
        self.tell_looks();
        self.place(id, None, fragment);
        self.send_body(id, &body, !more);
    }

    /// The page of a frame can be shown: it takes the place of what was there. Whether it is
    /// one.
    pub(super) fn commit_in(&mut self, doc: DocId) -> bool {
        let Some((page, frame)) = self.docs.get(&doc).and_then(|d| d.inside) else {
            return false;
        };
        let Some(n) = self.nest(page, frame) else {
            return true;
        };
        if let Some(coming) = n.coming.as_mut().filter(|c| c.doc == Some(doc)) {
            let steps = std::mem::take(&mut coming.steps);
            let old = n.shown.replace(doc);
            if let Some(old) = old.filter(|o| *o != doc) {
                let at = |d: DocId| self.docs.get(&d)?.at.clone();
                let way = at(old).zip(at(doc)).filter(|(a, b)| steps && a != b);
                self.drop_doc(old);
                self.tell_keys();
                if let Some((from, to)) = way {
                    self.stepped((page, frame), from, to);
                }
            }
        }
        true
    }

    /// All of the page of a frame is here.
    pub(super) fn complete_in(&mut self, doc: DocId) {
        let Some((page, frame)) = self.docs.get(&doc).and_then(|d| d.inside) else {
            return;
        };
        self.commit_in(doc);
        if let Some(n) = self.nest(page, frame)
            && n.coming.take_if(|c| c.doc == Some(doc)).is_some()
        {
            self.tell_framed(page, frame);
        }
    }

    /// The process of a page in a frame is gone. The page around it goes on.
    pub(super) fn lost_in(&mut self, page: DocId, frame: FrameNo, doc: DocId, own: bool) {
        let Some(n) = self.nest(page, frame) else {
            return;
        };
        n.shown.take_if(|d| *d == doc);
        let coming = n.coming.take_if(|c| c.doc == Some(doc));
        if own {
            // Not even a page that says so can be shown.
            if coming.is_some() {
                self.tell_framed(page, frame);
            }
            return;
        }
        if matches!(n.said.inside, Inside::Work(_)) {
            n.coming = None;
            self.tell_framed(page, frame);
            return;
        }
        if n.coming.is_none() {
            self.expect(page, frame, None, Cancel::default());
            let why = self.pages.trouble();
            let why = why.unwrap_or_else(|| px_brand::ui::PAGE_LOST.to_string());
            let why = px_pages::error_page("", &why);
            self.arrive_in(page, frame, Arrived::failed(&why));
        }
    }

    /// Wait no longer for anything that the pages in the frames of a page need.
    pub(super) fn stop_frames(&mut self, page: DocId) {
        let Some(d) = self.docs.get(&page) else {
            return;
        };
        for (frame, inner) in d
            .frames
            .iter()
            .map(|(no, n)| (*no, (n.shown, n.coming.as_ref().map(|c| c.doc))))
            .collect::<Vec<_>>()
        {
            // One that has begun to show stays as it is.
            let (shown, coming) = inner;
            if coming.is_some_and(|c| c != shown) {
                self.forget_coming(page, frame);
            } else if coming.is_some()
                && let Some(n) = self.nest(page, frame)
            {
                n.coming = None;
            }
            if let Some(doc) = shown {
                self.stop_page(doc);
            }
        }
    }

    // -- where they go ------------------------------------------------------------

    /// Have a frame show something else, because the page in it or one around it says so.
    pub(super) fn send_frame(&mut self, (page, frame): (DocId, FrameNo), by: DocId, trip: Trip) {
        let Trip { at, post, .. } = &trip;
        let now = self.nest(page, frame).and_then(|n| n.shown);
        let shown = now.and_then(|d| Some((d, self.docs.get(&d)?.at.clone()?)));
        if let Some((doc, here)) = shown
            && at.fragment.is_some()
            && post.is_none()
            && here.loc == at.loc
        {
            let fragment = at.fragment.clone();
            if let Some(d) = self.docs.get_mut(&doc) {
                d.at = Some(at.clone());
            }
            self.stays_at((page, frame), at);
            self.place(doc, None, fragment);
            return;
        }
        let steps = !trip.alone && !trip.replace && post.is_none();
        self.fetch_in((page, frame), by, trip);
        if let Some(c) = self.nest(page, frame).and_then(|n| n.coming.as_mut()) {
            c.steps = steps;
        }
    }

    /// Fetch what is to be in a frame, for the page `by`.
    fn fetch_in(&mut self, (page, frame): (DocId, FrameNo), by: DocId, trip: Trip) {
        let Trip {
            at,
            post,
            form,
            alone,
            refers,
            ..
        } = trip;
        let Location::Web(mut url) = at.loc else {
            return;
        };
        if let Some(f) = at.fragment {
            url = format!("{url}#{f}");
        }
        let from = self.docs.get(&by).and_then(|d| d.from.clone());
        let ask = Ask {
            url,
            post,
            from,
            form,
            acted: !alone,
            refers,
            ..Ask::default()
        };
        self.fill(page, frame, ask);
    }

    /// Load what is in a frame again, because the page in it says so.
    pub(super) fn again(&mut self, (page, frame): (DocId, FrameNo), doc: DocId) {
        let at = self.docs.get(&doc).and_then(|d| d.at.clone());
        let said = self.nest(page, frame).map(|n| n.said.inside.clone());
        match (at, said) {
            (Some(at), _) => {
                self.fetch_in((page, frame), doc, Trip::from_page(at, doc));
            }
            (None, Some(Inside::Written(text))) => self.write_in(page, frame, text.as_str()),
            _ => {}
        }
    }

    // -- what they say to each other ----------------------------------------------

    /// A script of a page sends another a message, if that is of the origin it is meant
    /// for (HTML, "window post message steps").
    pub(super) fn post(&mut self, by: DocId, whom: Whom, meant_for: &str, data: Vec<u8>) {
        let Some(to) = self.whom(by, whom).filter(|to| *to != by) else {
            return;
        };
        let of = |d: DocId| self.docs.get(&d)?.from.as_ref()?.origin();
        let own = of(by);
        let fits = match meant_for {
            "*" => true,
            "/" => own.is_some() && own == of(to),
            other => of(to).as_deref() == Some(other),
        };
        if !fits {
            return;
        }
        let Some(reply_to) = self.known_as(by, to) else {
            return;
        };
        let settled = self.is_settled(to);
        let Some(d) = self.docs.get_mut(&to) else {
            return;
        };
        if settled {
            d.unread = 0;
        }
        d.unread = d.unread.saturating_add(data.len());
        if d.unread > UNREAD {
            // It does not listen, and what it does not take is kept here.
            return;
        }
        let page = to.page();
        let mut pieces = data.chunks(MAX_CHUNK_BYTES);
        let end = pieces.next_back().unwrap_or_default();
        for piece in pieces {
            if let Ok(bytes) = Raw::new(piece.to_vec()) {
                self.pages.tell(ToPage::Sent { page, bytes });
            }
        }
        let Ok(data) = Raw::new(end.to_vec()) else {
            return;
        };
        self.pages.tell(ToPage::Posted {
            page,
            reply_to,
            of: UrlText::truncated(own.unwrap_or_else(|| "null".to_owned())),
            data,
        });
    }

    /// Tell the pages in the frames of a tab which of their own origin are beside them. The
    /// fields for a card's number are such: each is a frame of the company that takes the
    /// payment, and they find each other by way of the shop's page.
    pub(super) fn tell_beside(&mut self, page: DocId) {
        let top = self.root_of(page);
        for d in self.tree_of(top) {
            let up = |d: &DocId| self.docs.get(d)?.inside.map(|(d, _)| d);
            let around: Vec<DocId> = std::iter::successors(up(&d), up).collect();
            for (n, of) in around.into_iter().enumerate() {
                let Ok(n) = u8::try_from(n + 1) else { break };
                let all = self.those_beside(d, of);
                let told = self.docs.get(&d).and_then(|d| d.beside.get(&n));
                if told.map_or(all.is_empty(), |t| *t == all) {
                    continue;
                }
                let page = d.page();
                if let Some(d) = self.docs.get_mut(&d) {
                    d.beside.insert(n, all.clone());
                }
                let all = Bounded::truncated(all);
                self.pages.tell(ToPage::Beside {
                    page,
                    around: n,
                    all,
                });
            }
        }
    }

    /// The pages in the frames of `of` that `to` may reach into, as it knows them.
    fn those_beside(&mut self, to: DocId, of: DocId) -> Vec<Beside> {
        let Some(d) = self.docs.get(&of) else {
            return Vec::new();
        };
        let all: Vec<(DocId, ShortText)> = d
            .frames
            .values()
            .filter(|n| !matches!(n.said.inside, Inside::Work(_)))
            .filter_map(|n| {
                let comes = n.coming.as_ref().and_then(|c| c.doc);
                Some((n.shown.or(comes)?, n.said.name.clone()))
            })
            .collect();
        let mut out = Vec::new();
        for (d, name) in all {
            if d != to && !self.are_near(d, to) {
                continue;
            }
            let known = match self.known_as(d, to).filter(|_| d != to) {
                None => None,
                Some(Whom::Known(n)) => Some(n),
                Some(_) => continue,
            };
            out.push(Beside {
                page: d.page(),
                known,
                name,
            });
        }
        out
    }

    /// How `to` knows the page `by`.
    fn known_as(&mut self, by: DocId, to: DocId) -> Option<Whom> {
        let up = |d: &DocId| self.docs.get(d)?.inside.map(|(d, _)| d);
        let mut around = std::iter::successors(Some(to), up);
        if let Some(n) = around.position(|d| d == by) {
            return Some(Whom::Around(u8::try_from(n).ok()?));
        }
        if let Some((around, frame)) = self.docs.get(&by)?.inside
            && around == to
        {
            return Some(Whom::Frame(frame));
        }
        if let Some(opened) = self.known_as_opened(by, to) {
            return Some(opened);
        }
        let known = &mut self.docs.get_mut(&to)?.known;
        let n = known.iter().position(|k| *k == by).unwrap_or_else(|| {
            known.push(by);
            known.len() - 1
        });
        Some(Whom::Known(u32::try_from(n).ok()?))
    }

    // -- the reader ---------------------------------------------------------------

    /// The wheel was turned over a page in a frame that cannot be scrolled any further.
    pub(super) fn unscrolled(&mut self, doc: DocId, by: (i32, i32)) {
        let Some(d) = self.docs.get_mut(&doc) else {
            return;
        };
        // No more than the reader turned it.
        let (x, y) = std::mem::take(&mut d.turned);
        let by = (by.0.clamp(-x, x), by.1.clamp(-y, y));
        let Some((around, _)) = d.inside.filter(|_| by != (0, 0)) else {
            return;
        };
        let Some((at, mods, how)) = self.wheel_at.filter(|_| self.is_in_active(doc)) else {
            return;
        };
        let corner = self.corner_of(around);
        let at = (at.0 - corner.0, at.1 - corner.1);
        self.turn_wheel(around, at, by, (mods, how));
    }

    pub(super) fn turn_wheel(
        &mut self,
        doc: DocId,
        at: (i32, i32),
        by: (i32, i32),
        (mods, how): (px_ipc::page::Mods, Turning),
    ) {
        let settled = self.is_settled(doc);
        if let Some(d) = self.docs.get_mut(&doc) {
            if settled {
                d.turned = (0, 0);
            }
            let add = |n: i32, by: i32| n.saturating_add(by.saturating_abs());
            d.turned = (add(d.turned.0, by.0), add(d.turned.1, by.1));
        }
        let turned = match how {
            Turning::Wheel => Input::Wheel(at, by, mods),
            Turning::Notch => Input::Notch(at, by, mods),
            Turning::Drift => Input::Drift(at, by),
        };
        self.tell_input(doc, turned);
    }

    /// The pointer is over this page now, at this point of the page area.
    pub(super) fn is_over(&mut self, doc: Option<DocId>, at: Point) {
        let old = std::mem::replace(&mut self.pointed, doc);
        if old == doc {
            return;
        }
        if let Some(old) = old {
            let mods = px_ui::input::Modifiers::default();
            self.tell_pointer(old, px_ipc::page::Pointer::Leave, at, mods);
        }
        self.point_as_page();
    }

    /// The reader has pressed something in this page: what they type goes to it.
    pub(super) fn focus_on(&mut self, doc: DocId) {
        let old = self.focused_id();
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.focus = Some(doc);
        }
        if let Some(old) = old.filter(|o| *o != doc) {
            self.tell_input(old, Input::Elsewhere);
        }
        self.tell_keys();
    }

    /// Tell each page of the active tab where the keyboard is among them, if that is news.
    pub(super) fn tell_keys(&mut self) {
        let (Some(top), Some(now)) = (self.active_doc_id(), self.focused_id()) else {
            return;
        };
        let mut around = BTreeMap::new();
        let mut at = now;
        while let Some((page, frame)) = self.docs.get(&at).and_then(|d| d.inside) {
            around.insert(page, Keys::In(frame));
            at = page;
        }
        for doc in self.tree_of(top) {
            let keys = if doc == now {
                Keys::Own
            } else {
                around.get(&doc).copied().unwrap_or(Keys::Away)
            };
            let Some(d) = self.docs.get_mut(&doc) else {
                continue;
            };
            let first = if doc == top { Keys::Own } else { Keys::Away };
            if d.keys.replace(keys).unwrap_or(first) != keys {
                let page = doc.page();
                self.pages.tell(ToPage::Keys { page, keys });
            }
        }
    }

    /// Tab leads out of a page: into one of its frames, or to the page around, which goes on
    /// from there. Only the page that has the keyboard can say so, and only as often as one
    /// press of the key can take.
    pub(super) fn tab_leads(&mut self, page: DocId, to: Option<FrameNo>, back: bool) {
        let Some(left) = self.tabs_on.checked_sub(1) else {
            return;
        };
        if self.focused_id() != Some(page) {
            return;
        }
        self.tabs_on = left;
        let Some(d) = self.docs.get(&page) else {
            return;
        };
        let (next, begins) = match to {
            Some(no) => match d.frames.get(&no).and_then(|n| n.shown) {
                Some(there) => (there, true),
                // Nothing is in it: past it.
                None => (page, false),
            },
            None => match d.inside {
                Some((around, _)) => (around, false),
                None => return,
            },
        };
        if next != page {
            self.focus_on(next);
        }
        let page = next.page();
        self.pages.tell(ToPage::Tabbed { page, back, begins });
    }

    /// Whether two pages may do with each other what they like: they are in one process, and
    /// of one origin that is somebody's.
    pub(super) fn are_near(&self, a: DocId, b: DocId) -> bool {
        let (Some(x), Some(y)) = (self.docs.get(&a), self.docs.get(&b)) else {
            return false;
        };
        let of = |d: &Doc| d.from.as_ref().and_then(|s| s.origin());
        self.root_of(a) == self.root_of(b) && x.site == y.site && of(x).is_some() && of(x) == of(y)
    }

    /// A page would have what is typed go somewhere. It can give away only what it has, or
    /// what one that it may do anything with has.
    pub(super) fn move_focus(&mut self, page: DocId, to: Focus) {
        let Some(now) = self.focused_id() else {
            return;
        };
        let to = match to {
            _ if page != now && !self.are_near(page, now) => None,
            Focus::Own => Some(page),
            Focus::Frame(no) => {
                let nest = self.docs.get(&page).and_then(|d| d.frames.get(&no));
                nest.and_then(|n| n.shown)
            }
            Focus::Before => self.focus_before.take().filter(|_| page == now),
        };
        if let Some(to) = to.filter(|d| *d != now && self.is_in_active(*d)) {
            self.focus_on(to);
        }
    }

    /// How many pages there are in the frames of the one in the active tab, for tests.
    pub fn frame_count(&self) -> usize {
        let top = self.active_doc_id();
        top.map_or(0, |d| self.tree_of(d).len() - 1)
    }

    /// The pages in the frames of the one in the active tab, for tests.
    pub fn framed_pages(&self) -> Vec<PageId> {
        let top = self.active_doc_id();
        let all = top.map(|d| self.tree_of(d)).unwrap_or_default();
        all.into_iter().skip(1).map(DocId::page).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_page_says_of_its_frames_stays_in_its_picture() {
        let size = (100, 50);
        assert_eq!(within((10, 10, 20, 20), size), (10, 10, 20, 20));
        assert_eq!(within((-10, 40, 20, 20), size), (0, 40, 10, 10));
        let all = (i32::MIN, i32::MIN, u16::MAX, u16::MAX);
        assert_eq!(within(all, size), (0, 0, 0, 0));
        let far = (i32::MAX, i32::MAX, u16::MAX, u16::MAX);
        assert_eq!(within(far, size), (100, 50, 0, 0));
        assert_eq!(within((0, 0, u16::MAX, u16::MAX), size), (0, 0, 100, 50));
    }

    /// Rows move within their picture, one after the other, and nowhere else.
    #[test]
    fn rows_are_moved_in_their_picture() {
        let row = |n: u8| [n; 8].to_vec();
        let mut c = Canvas {
            width: 2,
            height: 6,
            pixels: (0..6).flat_map(row).collect(),
        };
        let rows = |c: &Canvas| c.pixels.iter().step_by(8).copied().collect::<Vec<_>>();
        put_rows(&mut c, &[Piece::Moved(0, 4, 2)], true);
        assert_eq!(rows(&c), [2, 3, 4, 5, 4, 5]);
        put_rows(&mut c, &[Piece::Moved(3, 3, -3)], true);
        assert_eq!(rows(&c), [2, 3, 4, 2, 3, 4]);
        for bad in [
            Piece::Moved(0, 6, 1),
            Piece::Moved(1, 6, -1),
            Piece::Moved(0, 1, -1),
            Piece::Moved(u16::MAX, u16::MAX, i16::MAX),
            Piece::Rows(6, row(9)),
            Piece::Rows(u16::MAX, row(9)),
        ] {
            put_rows(&mut c, &[bad], true);
            assert_eq!(rows(&c), [2, 3, 4, 2, 3, 4]);
        }
        put_rows(&mut c, &[Piece::Rows(1, row(9))], true);
        assert_eq!(c.pixels[8..16], [9, 9, 9, 255, 9, 9, 9, 255]);
    }

    #[test]
    fn one_picture_is_laid_over_another() {
        let one = |w, h, of: [u8; 4]| Canvas {
            width: w,
            height: h,
            pixels: of.repeat((w * h) as usize),
        };
        let mut under = one(4, 4, [255, 255, 255, 255]);
        let red = one(2, 2, [255, 0, 0, 255]);
        // Half of it is cut off, and what is outside is nowhere.
        lay(&mut under, &red, (3, 1), (0, 0, 4, 2), 255);
        let is = |c: &Canvas, x, y| c.pixel(x, y).unwrap();
        assert_eq!(is(&under, 3, 1), [255, 0, 0, 255]);
        for (x, y) in [(2, 1), (3, 0), (3, 2)] {
            assert_eq!(is(&under, x, y), [255; 4]);
        }
        // Half as solid, and then half of that.
        let mut under = one(1, 1, [0, 0, 0, 255]);
        lay(
            &mut under,
            &one(1, 1, [128, 0, 0, 128]),
            (0, 0),
            (0, 0, 1, 1),
            255,
        );
        assert_eq!(is(&under, 0, 0), [128, 0, 0, 255]);
        lay(
            &mut under,
            &one(1, 1, [0, 128, 0, 128]),
            (0, 0),
            (0, 0, 1, 1),
            128,
        );
        assert_eq!(is(&under, 0, 0), [96, 64, 0, 255]);
        let far = (i32::MAX, i32::MIN);
        lay(&mut under, &red, far, (i32::MIN, i32::MAX, 9, 9), 255);
    }
}
