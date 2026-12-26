//! The frames of a page (HTML, "iframe").
//!
//! What is in a frame is another page, in another process unless it is of the same origin,
//! and this one never sees it. It says which frames there are, what each is to have in it
//! and where they are; the window does the rest. So a page knows of a frame that it is
//! there, and once that something came, whatever it was.

use std::collections::{BTreeMap, HashMap, HashSet};

use px_dom::{Arena, NodeId};
use px_ipc::gpu::Bounded;
use px_ipc::page::{
    FrameNo, FrameSaid, FromPage, Inside, ItemText, LongText, MAX_CHUNK_BYTES, MAX_COVERS,
    MAX_FRAMES, PageId, Pixels, Placed, Raw, ShortText, UrlText, Work,
};
use px_paint::frame::{Area, Layer, Shown};
use px_script::{Fired, Target};
use px_websec::reference::resolve;

use crate::live::{Live, P};
use crate::page::Resources;
use crate::view::View;

/// One of them.
struct Nested {
    node: NodeId,
    said: FrameSaid,
    /// It waits until it is nearly in sight (`loading=lazy`).
    lazy: bool,
    /// What is in it came, or nothing will.
    there: bool,
    /// Nothing has ever come.
    fresh: bool,
    /// The window knows of it, so that it can be told where it is.
    known: bool,
    /// It is a worker: the page has it for as long as its scripts do.
    works: bool,
}

/// See the module documentation.
#[derive(Default)]
pub(crate) struct Frames {
    next: u32,
    all: BTreeMap<FrameNo, Nested>,
    /// Where the window was told that they are, and what is over them.
    places: Vec<Placed>,
    over: HashMap<FrameNo, Layer>,
    /// Those that a script has looked into while they were empty, so that there is a page in
    /// them.
    own: HashSet<NodeId>,
    /// Those with nothing in them that have been told so already.
    told: HashSet<NodeId>,
    /// Those for which script has said anew what is in them.
    again: HashSet<NodeId>,
    /// Those that were taken out of the page, though what they were for may be in it again.
    gone: Vec<FrameNo>,
}

impl Frames {
    /// There is an empty page in this one, which was made here.
    pub fn holds(&mut self, node: NodeId) {
        self.own.insert(node);
    }

    /// Whether an empty one has been told that it is there.
    pub fn has_heard(&self, node: NodeId) -> bool {
        self.told.contains(&node) || self.number_of(node).is_some()
    }

    pub fn is_own(&self, node: NodeId) -> bool {
        self.own.contains(&node)
    }

    /// Whether what is in it is still to come for the first time.
    pub fn is_fresh(&self, node: NodeId) -> bool {
        let mut all = self.all.values();
        all.find(|n| n.node == node).is_none_or(|n| n.fresh)
    }

    pub fn is_none(&self) -> bool {
        self.all.is_empty()
    }

    pub fn nodes(&self) -> HashMap<FrameNo, NodeId> {
        self.all.iter().map(|(no, n)| (*no, n.node)).collect()
    }

    /// Whether the page is not all there because of one.
    pub fn are_awaited(&self) -> bool {
        self.all.values().any(|n| !n.there && !n.lazy)
    }

    pub fn number_of(&self, node: NodeId) -> Option<FrameNo> {
        let found = self.all.iter().find(|(_, n)| n.node == node);
        found.map(|(no, _)| *no)
    }

    pub fn node_of(&self, no: FrameNo) -> Option<NodeId> {
        self.all.get(&no).map(|n| n.node)
    }

    /// Whether there are any.
    pub fn has_any(&self) -> bool {
        !self.all.is_empty()
    }

    /// The one that goes by a name.
    pub fn named(&self, name: &str) -> Option<FrameNo> {
        let is = |n: &Nested| n.said.name.as_str() == name;
        let found = self.all.iter().find(|(_, n)| !name.is_empty() && is(n));
        found.map(|(no, _)| *no)
    }
}

/// Whether a frame says that what is in it is not to scroll (HTML section 15.3.3).
pub(crate) fn is_still(arena: &Arena, node: NodeId) -> bool {
    let is = |v: &str| {
        ["no", "off", "noscroll"]
            .iter()
            .any(|n| v.eq_ignore_ascii_case(n))
    };
    arena.attribute(node, "scrolling").is_some_and(is)
}

/// Whether it is between the tags of an `<object>` that has a page itself.
fn is_instead(arena: &Arena, node: NodeId) -> bool {
    let embeds = arena.get(node).is_some_and(|n| n.embeds().is_some());
    embeds
        && arena.ancestors(node).any(|up| {
            let up = arena.get(up).and_then(|n| n.embeds());
            matches!(up, Some((px_dom::Embeds::Page, _)))
        })
}

/// What the markup says of a frame.
fn said_of(arena: &Arena, node: NodeId, res: &Resources) -> FrameSaid {
    let attr = |n: &str| arena.attribute(node, n);
    let short = |n: &str| ShortText::truncated(attr(n).unwrap_or_default().to_owned());
    let embeds = arena.get(node).and_then(|n| n.embeds());
    let address = || {
        let src = embeds.map(|e| e.1).or_else(|| attr("src"))?.trim();
        // Everything else has nothing that could be loaded into it.
        let url = resolve(res.base.as_deref()?, src).filter(|_| !src.is_empty())?;
        let web = url.starts_with("http:") || url.starts_with("https:");
        let may = embeds.is_none() || res.may_embed(&url);
        UrlText::new(url).ok().filter(|_| web && may)
    };
    let inside = match attr("srcdoc").filter(|_| embeds.is_none()) {
        Some(text) => LongText::new(text.to_owned()).map_or(Inside::Nothing, Inside::Written),
        None => address().map_or(Inside::Nothing, Inside::Address),
    };
    FrameSaid {
        inside,
        sandbox: attr("sandbox").map(|_| short("sandbox")),
        policy: short("referrerpolicy"),
        name: short("name"),
        still: is_still(arena, node),
    }
}

impl Live {
    /// Whether a frame that has come into the page has nothing in it and has not heard yet that
    /// it has loaded, which it has at once (HTML, "process the iframe attributes"). It counts
    /// as told then.
    pub fn is_at_once(&mut self, node: NodeId) -> bool {
        let new = crate::kin::is_empty(self, node) && !self.frames.has_heard(node);
        if new {
            self.frames.told.insert(node);
            self.frames_old = true;
        }
        new
    }

    /// Script has said what is to be in a frame. It goes there also when that is where it is
    /// (HTML, "process the iframe attributes"): some begin a frame anew by that.
    pub fn told_again(&mut self, node: NodeId) {
        if self.frames.number_of(node).is_some() {
            self.frames.again.insert(node);
            self.frames_old = true;
        }
    }

    /// An element is taken out of the page, and with it what is in the frames in it: one that
    /// is put in again begins anew (HTML, "destroy a child navigable"). Returns which they are.
    pub fn leaves(&mut self, top: NodeId) -> Vec<NodeId> {
        let frames = &mut self.frames;
        if frames.all.is_empty() && frames.own.is_empty() && frames.told.is_empty() {
            return Vec::new();
        }
        let Some(doc) = &self.doc else {
            return Vec::new();
        };
        let arena = doc.arena.borrow();
        let goes = |n: &NodeId| *n == top || arena.on_the_way(*n).any(|up| up == top);
        let of_all = frames.all.values().filter(|n| !n.works).map(|n| n.node);
        let all = of_all.chain(frames.own.iter().chain(&frames.told).copied());
        let out: HashSet<NodeId> = all.filter(goes).collect();
        drop(arena);
        let of_these = |_: &FrameNo, n: &mut Nested| !n.works && out.contains(&n.node);
        let gone = frames.all.extract_if(.., of_these);
        let gone: Vec<FrameNo> = gone.map(|(no, _)| no).collect();
        frames.gone.extend(gone);
        frames.own.retain(|n| !out.contains(n));
        frames.told.retain(|n| !out.contains(n));
        self.frames_old |= !out.is_empty();
        out.into_iter().collect()
    }

    /// See which frames there are now, and say what is another than before. Those that have
    /// nothing in them are there at once: they are returned, to be told so.
    pub fn renew_frames(&mut self, page: PageId, out: &mut Vec<FromPage>) -> Vec<NodeId> {
        if !std::mem::take(&mut self.frames_old) {
            return Vec::new();
        }
        let Some(doc) = &self.doc else {
            return Vec::new();
        };
        let arena = doc.arena.borrow();
        let now: Vec<NodeId> = arena
            .with_shadows(arena.document())
            .filter(|n| arena.get(*n).is_some_and(|n| n.is_frame()))
            .filter(|n| !is_instead(&arena, *n))
            .take(MAX_FRAMES)
            .collect();
        let frames = &mut self.frames;
        for frame in std::mem::take(&mut frames.gone) {
            out.push(FromPage::Unframe { page, frame });
        }
        frames.all.retain(|frame, n| {
            let stays = n.works || now.contains(&n.node);
            if !stays {
                out.push(FromPage::Unframe {
                    page,
                    frame: *frame,
                });
            }
            stays
        });
        frames.own.retain(|n| now.contains(n));
        frames.told.retain(|n| now.contains(n));
        let again = std::mem::take(&mut frames.again);
        let mut told = Vec::new();
        for node in now {
            let mut said = said_of(&arena, node, &self.res);
            if frames.own.contains(&node) {
                if said.inside == Inside::Nothing {
                    said.inside = Inside::Own;
                } else {
                    frames.own.remove(&node);
                }
            }
            let lazy = arena.attribute(node, "loading");
            let lazy = lazy.is_some_and(|l| l.eq_ignore_ascii_case("lazy"));
            let nothing = matches!(said.inside, Inside::Nothing | Inside::Own);
            let had_nothing = |h: &Nested| matches!(h.said.inside, Inside::Nothing | Inside::Own);
            let no = match frames.number_of(node) {
                Some(no) => no,
                None => {
                    frames.next = frames.next.wrapping_add(1);
                    FrameNo(frames.next)
                }
            };
            let had = frames.all.get(&no);
            if let Some(had) = had
                && had.said.inside == said.inside
                && (nothing || !again.contains(&node))
            {
                if let Some(n) = frames.all.get_mut(&no) {
                    n.said = said;
                }
                continue;
            }
            let had_fresh = had.is_none_or(|h| h.fresh);
            // An empty one is not told again once there is a page in it.
            let hears = frames.told.remove(&node);
            if said.inside == Inside::Nothing && !had.is_some_and(had_nothing) && !hears {
                told.push(node);
            }
            let ask = if said.inside == Inside::Nothing {
                had.is_some()
            } else {
                nothing || !lazy
            };
            if ask {
                out.push(FromPage::Frame {
                    page,
                    frame: no,
                    said: Box::new(said.clone()),
                });
            }
            let known = ask || had.is_some_and(|h| h.known);
            if ask {
                // It was not said where it is before.
                self.dirty = true;
            }
            frames.all.insert(
                no,
                Nested {
                    node,
                    said,
                    lazy: lazy && !nothing,
                    there: nothing,
                    fresh: !nothing && had_fresh,
                    known,
                    works: false,
                },
            );
        }
        told
    }
}

/// Whole pixels, as they are said.
fn pixels_of(a: Area) -> Pixels {
    let edge = |n: i32| u16::try_from(n.max(0)).unwrap_or(u16::MAX);
    (a.x, a.y, edge(a.w), edge(a.h))
}

/// Both, in whole pixels.
fn both(a: Area, b: Area) -> Area {
    let (x, y) = (a.x.max(b.x), a.y.max(b.y));
    let end = |a: i32, w: i32| a.saturating_add(w);
    Area {
        x,
        y,
        w: end(a.x, a.w).min(end(b.x, b.w)).saturating_sub(x),
        h: end(a.y, a.h).min(end(b.y, b.h)).saturating_sub(y),
    }
}

/// A frame as it was drawn: where, what is over it, and what the pointer meets first.
pub struct Framed {
    pub shown: Shown,
    pub over: Option<Layer>,
    pub covers: Vec<Area>,
}

impl View {
    /// See to the frames of the page as it is now.
    pub(crate) fn see_to_frames(&mut self) {
        let empty = self.live.renew_frames(self.id, &mut self.out);
        crate::kin::has_frames(&self.means.kin, self.id, &self.live.frames);
        for node in empty {
            // What was in it until now is not what it has.
            self.with_scripts(|h| h.frame_is_empty(node));
            self.with_scripts(|h| h.fire(Target::Node(node), &Fired::plain("load")));
        }
    }

    /// Have the window know of a frame that something is to go into. One with nothing in it was
    /// nothing to it until now.
    pub(crate) fn make_known(&mut self, no: FrameNo) {
        let frame = self.live.frames.all.get_mut(&no);
        if let Some(n) = frame.filter(|n| !n.known) {
            n.known = true;
            self.out.push(FromPage::Frame {
                page: self.id,
                frame: no,
                said: Box::new(n.said.clone()),
            });
            // Where it is it has not heard either.
            self.live.dirty = true;
        }
    }

    /// Begin a worker.
    pub(crate) fn begin_work(&mut self, w: px_script::Worked) {
        let Ok(url) = UrlText::new(w.address) else {
            return;
        };
        let text = w.text.map(ItemText::new).transpose();
        let frames = &mut self.live.frames;
        let (Ok(text), true) = (text, frames.all.len() < MAX_FRAMES) else {
            // More than there is room for: it goes as one that cannot be had.
            self.with_scripts(|h| h.posted(px_script::Whom::Frame(w.node), "", &[1]));
            return;
        };
        let said = FrameSaid {
            inside: Inside::Work(Box::new(Work {
                url,
                text,
                module: w.module,
            })),
            sandbox: None,
            policy: ShortText::truncated(String::new()),
            name: ShortText::truncated(w.name),
            still: false,
        };
        frames.next = frames.next.wrapping_add(1);
        let no = FrameNo(frames.next);
        self.out.push(FromPage::Frame {
            page: self.id,
            frame: no,
            said: Box::new(said.clone()),
        });
        let nested = Nested {
            node: w.node,
            said,
            lazy: false,
            there: true,
            fresh: false,
            known: true,
            works: true,
        };
        frames.all.insert(no, nested);
    }

    /// End one.
    pub(crate) fn end_work(&mut self, node: NodeId) {
        let frames = &mut self.live.frames;
        if let Some(frame) = frames.number_of(node) {
            frames.all.remove(&frame);
            let page = self.id;
            self.out.push(FromPage::Unframe { page, frame });
        }
    }

    /// Something came into a frame, or nothing will.
    pub(crate) fn frame_came(&mut self, no: FrameNo) {
        let Some(n) = self.live.frames.all.get_mut(&no) else {
            return;
        };
        n.there = true;
        n.fresh = false;
        if n.works || n.said.inside == Inside::Own {
            return;
        }
        let node = n.node;
        // What was there until it came is gone.
        crate::kin::has_frames(&self.means.kin, self.id, &self.live.frames);
        self.with_scripts(|h| h.fire(Target::Node(node), &Fired::plain("load")));
        self.loading(crate::load::Load::go_on);
    }

    /// Say where the frames are in the picture that is drawn now, and what is over them.
    pub(crate) fn place_frames(&mut self, drawn: Vec<Framed>, view: P) {
        let page = self.id;
        let frames = &mut self.live.frames;
        let mut places = Vec::new();
        for f in drawn {
            let Some(no) = frames.number_of(f.shown.node) else {
                continue;
            };
            let area = f.shown.area;
            let near = area.y < view.1.saturating_mul(2)
                && area.y.saturating_add(area.h) > view.1.saturating_neg();
            if near
                && let Some(n) = frames.all.get_mut(&no)
                && std::mem::take(&mut n.lazy)
            {
                n.known = true;
                self.out.push(FromPage::Frame {
                    page,
                    frame: no,
                    said: Box::new(n.said.clone()),
                });
            }
            if frames.all.get(&no).is_none_or(|n| !n.known) {
                continue;
            }
            let mut covers: Vec<Area> = f.covers;
            covers.retain_mut(|c| {
                *c = both(*c, f.shown.seen);
                !c.is_empty()
            });
            // The smallest are left out when there are too many.
            covers.sort_by_key(|c| std::cmp::Reverse(i64::from(c.w) * i64::from(c.h)));
            let covers: Vec<Pixels> = covers.into_iter().map(pixels_of).take(MAX_COVERS).collect();
            places.push(Placed {
                frame: no,
                area: pixels_of(area),
                seen: pixels_of(f.shown.seen),
                alpha: f.shown.alpha,
                over: f.over.is_some(),
                covers: f.shown.touchable.then(|| Bounded::truncated(covers)),
            });
            match f.over {
                None => {
                    frames.over.remove(&no);
                }
                Some(layer) if frames.over.get(&no) == Some(&layer) => {}
                Some(layer) => {
                    let row = layer.width as usize * 4;
                    let most = (MAX_CHUNK_BYTES / row.max(1)).max(1) * row.max(1);
                    for (i, part) in layer.pixels.chunks(most).enumerate() {
                        let y = u16::try_from(i * most / row.max(1));
                        if let (Ok(y), Ok(pixels)) = (y, Raw::new(part.to_vec())) {
                            self.out.push(FromPage::Over {
                                page,
                                frame: no,
                                y,
                                pixels,
                            });
                        }
                    }
                    frames.over.insert(no, layer);
                }
            }
        }
        let known = &frames.all;
        frames.over.retain(|no, _| known.contains_key(no));
        if places != frames.places {
            frames.places.clone_from(&places);
            self.out.push(FromPage::Frames {
                page,
                places: Bounded::truncated(places),
            });
        }
    }

    /// The window knows of none of it any more: say it again with the next picture.
    pub(crate) fn forget_places(&mut self) {
        self.live.frames.places.clear();
        self.live.frames.over.clear();
    }
}
