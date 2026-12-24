//! Pages of one origin in one another: who is whose, and the empty ones that scripts made
//! in the frames of others (ADR 093). `px_script`'s `kin` is what they do with each other.
//!
//! The window says which page is in a frame of which, and only of two of one origin, so
//! nothing here finds out who may reach whom. An empty frame is another matter: a script
//! looks into it in the line after the one that made it. It gets a page here and now; the
//! window hears of it, and gives it its number.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use px_dom::NodeId;
use px_ipc::page::{FrameNo, PageId, ShortText, Within};

use crate::frames::Frames;
use crate::live::Live;
use crate::run::{Means, Place, Scripts, Whose};

/// The pages of a process, as far as they are in each other.
pub(crate) type Kin = Rc<RefCell<Circle>>;

#[derive(Default)]
pub(crate) struct Circle {
    pages: BTreeMap<PageId, Known>,
    /// Those that the window does not know yet.
    made: Vec<Made>,
}

#[derive(Default)]
struct Known {
    /// The numbers of its scripts and of those around it, as one in it has them.
    around: Vec<Option<u32>>,
    frames: HashMap<FrameNo, NodeId>,
}

/// An empty page in a frame. What it is, is lent to its scripts until it has a number.
pub(crate) struct Made {
    of: PageId,
    frame: NodeId,
    pub scripts: Scripts,
}

/// A page that is in others and has no scripts yet.
pub(crate) fn has_come(kin: &Kin, page: PageId, of: (PageId, FrameNo)) {
    let known = around(kin, of).map(|(around, _)| around);
    let around = std::iter::once(None).chain(known.into_iter().flatten());
    has_scripts(kin, page, around.collect());
}

/// A page that has scripts, for those in it.
pub(crate) fn has_scripts(kin: &Kin, page: PageId, around: Vec<Option<u32>>) {
    kin.borrow_mut().pages.entry(page).or_default().around = around;
}

/// The frames that a page has now, and those in which there is a page that was made here.
pub(crate) fn has_frames(kin: &Kin, page: PageId, frames: &Frames) {
    let mut kin = kin.borrow_mut();
    // What was made for a frame that is gone, or that something else goes into now.
    let gone = |m: &Made| m.of == page && !frames.is_own(m.frame);
    let gone: Vec<Made> = kin.made.extract_if(.., |m| gone(m)).collect();
    kin.pages.entry(page).or_default().frames = frames.nodes();
    drop(kin);
    // Their scripts let go of what they have here.
    drop(gone);
}

pub(crate) fn is_gone(kin: &Kin, page: PageId) {
    let mut kin = kin.borrow_mut();
    kin.pages.remove(&page);
    let gone: Vec<Made> = kin.made.extract_if(.., |m| m.of == page).collect();
    drop(kin);
    drop(gone);
}

/// Who is around a page that is in this frame, and the frame.
pub(crate) fn around(
    kin: &Kin,
    (page, frame): (PageId, FrameNo),
) -> Option<(Vec<Option<u32>>, NodeId)> {
    let kin = kin.borrow();
    let known = kin.pages.get(&page).filter(|k| !k.around.is_empty())?;
    Some((known.around.clone(), *known.frames.get(&frame)?))
}

/// The page that was made for this frame.
pub(crate) fn taken(kin: &Kin, (page, frame): (PageId, FrameNo)) -> Option<Made> {
    let mut kin = kin.borrow_mut();
    let node = *kin.pages.get(&page)?.frames.get(&frame)?;
    let is = |m: &Made| m.of == page && m.frame == node;
    let at = kin.made.iter().position(is)?;
    Some(kin.made.remove(at))
}

/// Whether nothing is in this frame and nothing is to be, and whoever looks into it may
/// have all of it.
fn is_open(live: &Live, frame: NodeId) -> bool {
    let Some(doc) = &live.doc else { return false };
    let arena = doc.arena.borrow();
    let blank = |src: &str| {
        let src = src.trim();
        src.is_empty() || src.split('#').next() == Some("about:blank")
    };
    let has_all = |boxed: &str| {
        let has = |w: &str| boxed.split_ascii_whitespace().any(|b| b == w);
        has("allow-same-origin") && has("allow-scripts")
    };
    arena.attribute(frame, "srcdoc").is_none()
        && arena.attribute(frame, "src").is_none_or(blank)
        && arena.attribute(frame, "sandbox").is_none_or(has_all)
}

/// Make an empty page in a frame of the page that `own` is. Returns the number of its
/// scripts, and whether the page knows that the frame has loaded.
pub(crate) fn blank(
    live: &mut Live,
    own: &Whose,
    means: &Means,
    frame: NodeId,
    around: Vec<Option<u32>>,
) -> Option<(u32, bool)> {
    let origin = own.origin.clone()?;
    if !is_open(live, frame) {
        return None;
    }
    let mut inner = Live::default();
    inner.ahead = means.ahead.clone();
    // It is as free as the page that it is in, and no more so.
    inner.res.rules.clone_from(&live.res.rules);
    inner.res.base.clone_from(&live.res.base);
    inner.cookies.clone_from(&live.cookies);
    inner.read(crate::page::Document::read(
        "<html><head></head><body></body></html>",
        true,
    ));
    inner.ready = true;
    inner.asked = true;
    let depth = u8::try_from(around.len()).unwrap_or(u8::MAX);
    let name = live.doc.as_ref().and_then(|d| {
        let arena = d.arena.borrow();
        arena.attribute(frame, "name").map(str::to_owned)
    });
    let within = Within {
        name: ShortText::truncated(name.unwrap_or_default()),
        depth,
        safe: own.safe,
        written: true,
        of: None,
    };
    let place = Place {
        address: "about:blank",
        base: Some(live.res.base.as_ref().unwrap_or(&own.address)),
        origin: Some(&origin),
        within: Some(&within),
        opened: None,
        is_worker: false,
    };
    let mut scripts = Scripts::new(&mut inner, &place, "UTF-8", means)?;
    let number = scripts.host().number();
    scripts.host_mut().is_blank();
    scripts.host_mut().is_within(around, None);
    scripts.lend(&mut inner);
    let told = live.frames.number_of(frame).is_some();
    live.frames.holds(frame);
    live.frames_old = true;
    let of = live.page?;
    means
        .kin
        .borrow_mut()
        .made
        .push(Made { of, frame, scripts });
    Some((number, told))
}
