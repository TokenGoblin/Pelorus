//! A page as it is now: its document, what came with it, what the reader has done with
//! it, and how all of that is laid out.
//!
//! [`crate::view::View`] has one, and lends it to the page's scripts while they run
//! ([`crate::run`]): a script that asks where something is has the page laid out there
//! and then.

use px_css::controls::States;
use px_css::select::Selectors;
use px_dom::NodeId;
use px_dom::form::Forms;
use px_ipc::page::{CookieText, FromPage, Look, PageId, Scrolled};
use px_layout::scroll::Positions;
use px_websec::reference::percent_decode;

use crate::forms::{At, Filling};
use crate::frames::Frames;
use crate::load::cannot;
use crate::page::{self, Document, Laid, Resources, Use};

pub(crate) type P = (i32, i32);

/// How a page that has never been shown is laid out, if a script of it asks.
const UNSEEN: Look = Look {
    size: (1024, 768),
    zoom: 100,
    active: false,
};

/// See the module documentation.
#[derive(Default)]
pub(crate) struct Live {
    pub doc: Option<Document>,
    pub res: Resources,
    /// How it is shown, if it is.
    pub look: Option<Look>,
    /// How it was when it last was.
    seen: Option<Look>,
    pub laid: Option<Laid>,
    /// How often it has been laid out.
    pub times: u64,
    /// The controls as the reader and the scripts left them.
    pub filling: Option<Filling>,
    pub scroll: Positions,
    /// Where to put it once it is laid out.
    pub place: Option<Scrolled>,
    /// The fragment to scroll to then.
    pub seek: Option<String>,
    /// It is to be painted again.
    pub dirty: bool,
    /// It can be read, so it may be laid out to be shown.
    pub ready: bool,
    /// Its scripts may ask where things are.
    pub asked: bool,
    /// What is laid out is not how it is any more.
    old: bool,
    /// The document has changed since its controls were read, and since it was laid out.
    unread: bool,
    changed: bool,
    /// The control that asks for the keyboard has been given it.
    started: bool,
    /// What had the keyboard when the page was last told.
    pub told_focus: Option<NodeId>,
    pub selectors: Selectors,
    states: Option<States>,
    /// The site's cookies, as scripts see them.
    pub cookies: String,
    /// What the scripts have kept, until there are any to have it.
    pub kept: Option<px_script::Stores>,
    /// Those that a script set, to be told.
    pub set: Vec<String>,
    /// Sections that the reader opened or closed, to be told.
    pub folded: Vec<NodeId>,
    /// How often it had been laid out when that was last looked at for what it needs.
    looked: u64,
    /// Its frames, and whether they may be others than when they were last looked at.
    pub frames: Frames,
    pub frames_old: bool,
    /// The page could not be laid out, and says so.
    pub broken: bool,
}

impl Live {
    /// Say which cookies the scripts have set, before whatever is asked for next.
    pub fn tell_cookies(&mut self, page: PageId, out: &mut Vec<FromPage>) {
        for cookie in std::mem::take(&mut self.set) {
            // One that is too long is not a cookie anywhere.
            if let Ok(cookie) = CookieText::new(cookie) {
                out.push(FromPage::SetCookie { page, cookie });
            }
        }
    }

    pub fn view(&self) -> P {
        self.look
            .map_or((1, 1), |l| (i32::from(l.size.0), i32::from(l.size.1)))
    }

    /// How large it is shown, or was, or would be.
    pub fn sight(&self) -> Look {
        self.look.or(self.seen).unwrap_or(UNSEEN)
    }

    /// The page area that scripts are told of.
    pub fn sight_size(&self) -> P {
        let l = self.sight();
        (i32::from(l.size.0), i32::from(l.size.1))
    }

    pub fn show(&mut self, look: Option<Look>) {
        self.seen = self.look.or(self.seen);
        self.look = look;
        self.dirty = true;
    }

    /// How it looks has changed: lay it out again before the next time it is seen.
    pub fn restyle(&mut self) {
        self.old = true;
        self.dirty = true;
        self.states = None;
    }

    /// The document has changed.
    pub fn changed(&mut self) {
        self.unread = true;
        self.changed = true;
        self.frames_old = true;
        self.restyle();
    }

    /// Have a document in the place of the one that was there.
    pub fn read(&mut self, doc: Option<Document>) {
        self.doc = doc;
        self.filling = None;
        self.changed();
    }

    // -- the controls ---------------------------------------------------------------

    fn renew(&mut self, forms: Forms) {
        match &mut self.filling {
            Some(f) => f.renew(forms),
            None => self.filling = Some(Filling::new(forms)),
        }
        self.states = None;
    }

    /// The controls of the document as it is.
    pub fn controls(&mut self) -> Option<&mut Filling> {
        if (self.unread || self.filling.is_none())
            && let Some(doc) = &self.doc
        {
            let forms = Forms::read(&doc.arena.borrow(), &doc.owners);
            self.unread = false;
            self.renew(forms);
        }
        self.filling.as_mut()
    }

    /// Run `f` on the selectors of the page, with the state its controls are in.
    pub fn select<R>(
        &mut self,
        f: impl FnOnce(&mut Selectors, &px_dom::Arena, &States, px_css::engine::QuirksMode) -> R,
    ) -> Option<R> {
        self.controls();
        let doc = self.doc.as_ref()?;
        let arena = doc.arena.borrow();
        let states = self.states.get_or_insert_with(|| {
            let filling = self.filling.as_ref();
            filling.map_or_else(States::default, |f| {
                States::of(&arena, f.forms(), f.focus())
            })
        });
        Some(f(&mut self.selectors, &arena, states, doc.quirks))
    }

    // -- layout -----------------------------------------------------------------------

    /// Open whatever sections hide the fragment that is waiting to be scrolled to.
    /// Whether any was closed: then the page is to be laid out again.
    fn unfold(&mut self) -> bool {
        let (Some(name), Some(filling)) = (&self.seek, &mut self.filling) else {
            return false;
        };
        let any = filling.reveal(name) || percent_decode(name).is_some_and(|n| filling.reveal(&n));
        if any {
            self.fold();
        }
        any
    }

    /// Have the document say which of its sections are open now.
    pub fn fold(&mut self) {
        if let (Some(doc), Some(filling)) = (&self.doc, &self.filling) {
            let folds = &filling.forms().folds;
            self.folded.extend(folds.mark(&mut doc.arena.borrow_mut()));
        }
    }

    /// Whether it was laid out anew since this was last asked.
    pub fn has_news(&mut self) -> bool {
        std::mem::replace(&mut self.looked, self.times) != self.times
    }

    /// Lay the page out for the area it is shown in, if it can be read and is not already.
    pub fn ensure_layout(&mut self) {
        if self.look.is_some() && self.ready {
            self.lay_out();
        }
    }

    /// As [`Live::ensure_layout`], whether it is shown or not.
    pub fn lay_out(&mut self) {
        let look = self.sight();
        let size = (u32::from(look.size.0.max(1)), u32::from(look.size.1.max(1)));
        let zoom = u32::from(look.zoom);
        let opened = self.unfold();
        let same = |l: &Laid| l.view == size && l.zoom == zoom;
        if !opened && !self.old && self.laid.as_ref().is_some_and(same) {
            self.arrange();
            return;
        }
        // Shown larger, the same words are further down.
        if let Some(was) = self.laid.as_ref().map(|l| l.zoom).filter(|z| *z != zoom) {
            let by = |v: &mut i32| {
                let to = i64::from(*v) * i64::from(zoom) / i64::from(was.max(1));
                *v = i32::try_from(to).unwrap_or(*v);
            };
            let all = self.scroll.boxes.values_mut();
            for p in all.chain([&mut self.scroll.document]) {
                by(&mut p.0);
                by(&mut p.1);
            }
        }
        let Some(laid) = self.lay(size, zoom).or_else(|| self.lay(size, zoom)) else {
            return;
        };
        self.old = false;
        self.changed = false;
        self.dirty = true;
        self.times += 1;
        self.laid = Some(laid);
        if self.ready && !std::mem::replace(&mut self.started, true) {
            let (Some(filling), Some(laid)) = (&mut self.filling, &self.laid) else {
                return;
            };
            let took = filling.take_autofocus(laid);
            if self.unfold() || took {
                // Once more, for how the page shows what has the keyboard, or what the
                // address names.
                self.restyle();
                self.lay_out();
                return;
            }
        }
        self.arrange();
        let size = self.sight_size();
        if let Some(laid) = &self.laid {
            laid.clamp(&mut self.scroll, size);
        }
    }

    /// Lay the document out. When that cannot be done there is another in its place, which
    /// says so.
    fn lay(&mut self, size: (u32, u32), zoom: u32) -> Option<Laid> {
        let doc = self.doc.as_ref()?;
        let mut copy = doc.copy();
        let forms = std::mem::take(&mut copy.forms);
        if self.changed || self.filling.is_none() {
            self.unread = false;
            self.renew(forms);
        }
        let filling = self.filling.as_ref()?;
        let used = Use {
            focus: filling.focus(),
            zoom,
            asked: self.asked,
        };
        // What was worked out the last time goes first: it holds on to the rules.
        let had = self.laid.take().map(|l| l.engine);
        let doc = self.doc.as_ref()?;
        match page::lay_out(doc, copy, filling.forms(), &self.res, size, used, had) {
            Ok(laid) => Some(laid),
            Err(why) => {
                if !std::mem::replace(&mut self.broken, true) {
                    self.res = Resources::default();
                    self.read(Document::read(&cannot(&why), false));
                }
                None
            }
        }
    }

    /// Put the page where it is waiting to be put.
    fn arrange(&mut self) {
        // Not before there is all of it.
        if !self.ready {
            return;
        }
        let view = self.sight_size();
        let Some(laid) = &self.laid else { return };
        if let Some(to) = self.place.take() {
            self.scroll = Positions {
                document: to.document,
                ..Positions::default()
            };
            for (number, x, y) in to.boxes.as_slice() {
                laid.put_box(*number, (*x, *y), &mut self.scroll);
            }
            laid.clamp(&mut self.scroll, view);
            self.dirty = true;
        }
        if let Some(fragment) = self.seek.take() {
            laid.seek(&fragment, &mut self.scroll, view);
            self.dirty = true;
        }
    }

    // -- scrolling ------------------------------------------------------------------

    /// Change the scroll positions, once the page is laid out.
    pub fn scroll_with(&mut self, f: impl FnOnce(&Laid, &mut Positions, P)) {
        let view = self.sight_size();
        let Some(laid) = &self.laid else { return };
        let before = self.scroll.clone();
        f(laid, &mut self.scroll, view);
        laid.clamp(&mut self.scroll, view);
        self.dirty |= before != self.scroll;
    }

    /// Run `f` on what the reader has filled in, where the page is laid out.
    pub fn fill<R>(&mut self, f: impl FnOnce(&mut Filling, At<'_>) -> R) -> Option<R> {
        let view = self.view();
        let (laid, filling) = (self.laid.as_ref()?, self.filling.as_mut()?);
        let at = At {
            laid,
            scroll: &self.scroll,
            view,
        };
        self.states = None;
        filling.asks = self.asked;
        Some(f(filling, at))
    }

    /// The element or text of the document that is seen at a point.
    pub fn node_at(&self, point: P) -> Option<NodeId> {
        let laid = self.laid.as_ref()?;
        let hit = laid.node_at(point, &self.scroll, self.sight_size());
        hit.and_then(|n| laid.live(n)).or_else(|| {
            // Where nothing is it is the root (CSSOM View, "elementFromPoint").
            let arena = self.doc.as_ref()?.arena.borrow();
            let mut all = arena.children(arena.document())?.into_iter();
            all.find(|n| arena.get(*n).is_some_and(|n| n.element_name().is_some()))
        })
    }

    /// The nearest element at or around a node.
    pub fn element_at(&self, node: NodeId) -> Option<NodeId> {
        let arena = self.doc.as_ref()?.arena.borrow();
        let is = |n: &NodeId| arena.get(*n).is_some_and(px_dom::Node::is_element);
        let up = arena.on_the_way(node);
        std::iter::once(node).chain(up).find(is)
    }
}
