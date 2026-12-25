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
use px_script::Blank;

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
    /// Something is on its way into the frame, and this is there until that comes.
    early: bool,
    scripts: Scripts,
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
    let stays = |m: &Made| match m.early {
        true => frames.is_fresh(m.frame),
        false => frames.is_own(m.frame),
    };
    let gone = |m: &Made| m.of == page && !stays(m);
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

/// The scripts of the page that was made for this frame, into which one comes now.
pub(crate) fn taken(kin: &Kin, (page, frame): (PageId, FrameNo)) -> Option<Scripts> {
    let mut kin = kin.borrow_mut();
    let node = *kin.pages.get(&page)?.frames.get(&frame)?;
    let is = |m: &Made| m.of == page && m.frame == node;
    let at = kin.made.iter().position(is)?;
    let made = kin.made.remove(at);
    drop(kin);
    Some(made).filter(|m| !m.early).map(|m| m.scripts)
}

/// Whether whoever looks into this frame may have all of what it begins with.
fn is_open(live: &Live, frame: NodeId) -> bool {
    let Some(doc) = &live.doc else { return false };
    let has_all = |boxed: &str| {
        let has = |w: &str| boxed.split_ascii_whitespace().any(|b| b == w);
        has("allow-same-origin") && has("allow-scripts")
    };
    let arena = doc.arena.borrow();
    arena.attribute(frame, "sandbox").is_none_or(has_all)
}

/// Whether nothing is in this frame and nothing is to be.
fn is_empty(live: &Live, frame: NodeId) -> bool {
    let Some(doc) = &live.doc else { return false };
    let arena = doc.arena.borrow();
    let blank = |src: &str| {
        let src = src.trim();
        let is = |scheme: &str| {
            src.get(..scheme.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(scheme))
        };
        // Of an address that is a script nothing is made: most say that there is nothing.
        src.is_empty() || src.split('#').next() == Some("about:blank") || is("javascript:")
    };
    arena.attribute(frame, "srcdoc").is_none() && arena.attribute(frame, "src").is_none_or(blank)
}

/// Make an empty page in a frame of the page that `own` is, where nothing is in it, or, if
/// that will do, nothing has come yet.
pub(crate) fn blank(
    live: &mut Live,
    own: &Whose,
    means: &Means,
    (frame, may_be_early): (NodeId, bool),
    around: Vec<Option<u32>>,
) -> Option<Blank> {
    let origin = own.origin.clone()?;
    let early = !is_empty(live, frame);
    if !is_open(live, frame) || early && !(may_be_early && live.frames.is_fresh(frame)) {
        return None;
    }
    let mut inner = Live::default();
    inner.ahead = means.ahead.clone();
    // It is as free as the page that it is in, and no more so.
    inner.res.rules.clone_from(&live.res.rules);
    inner.res.base.clone_from(&live.res.base);
    inner.res.at.clone_from(&live.res.at);
    inner.cookies.clone_from(&live.cookies);
    inner.read(crate::page::Document::read(
        "<html><head></head><body></body></html>",
        true,
    ));
    inner.ready = true;
    inner.asked = true;
    let depth = u8::try_from(around.len()).unwrap_or(u8::MAX);
    let (name, still) = live.doc.as_ref().map_or((None, false), |d| {
        let arena = d.arena.borrow();
        let name = arena.attribute(frame, "name").map(str::to_owned);
        (name, crate::frames::is_still(&arena, frame))
    });
    inner.res.still = still;
    inner.fills(live, frame);
    let within = Within {
        name: ShortText::truncated(name.unwrap_or_default()),
        depth,
        safe: own.safe,
        written: true,
        of: None,
        still,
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
    // Of what is to come it hears when it comes.
    let told = early || live.frames.number_of(frame).is_some();
    if !early {
        live.frames.holds(frame);
        live.frames_old = true;
    }
    let of = live.page?;
    means.kin.borrow_mut().made.push(Made {
        of,
        frame,
        early,
        scripts,
    });
    Some(Blank {
        number,
        told,
        early,
    })
}
