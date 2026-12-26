//! A page as it is now: its document, what came with it, what the reader has done with
//! it, and how all of that is laid out.
//!
//! [`crate::view::View`] has one, and lends it to the page's scripts while they run
//! ([`crate::run`]): a script that asks where something is has the page laid out there
//! and then.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use px_css::controls::{Attention, States};
use px_css::engine::StyleEngine;
use px_css::select::Selectors;
use px_css::view::StyleRoot;
use px_dom::NodeId;
use px_dom::form::Forms;
use px_ipc::page::{CookieText, FromPage, Look, PageId, Scrolled};
use px_layout::scroll::Positions;
use px_script::Pace;
use px_websec::reference::percent_text;

use crate::ahead::Ahead;
use crate::boards::Boards;
use crate::forms::{At, Filling};
use crate::frames::Frames;
use crate::load::cannot;
use crate::page::{self, Begin, Document, Laid, Resources, Use};
use crate::steady::{self, Anchor, Tired};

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
    /// How it was when a script had it printed that still runs.
    pub sight_kept: Option<crate::paper::Sight>,
    /// The same, once the window has been asked whether it may.
    pub sight_asked: Option<crate::paper::Sight>,
    /// The controls as the reader and the scripts left them.
    pub filling: Option<Filling>,
    pub scroll: Positions,
    /// What is on its way to where it is scrolled to.
    glides: Vec<Glide>,
    /// How often it was scrolled of late so that what is seen stays in its place.
    tired: Tired,
    /// It has been put where its address says, so from now on that is another place in it.
    arranged: bool,
    /// Where to put it once it is laid out.
    pub place: Option<Scrolled>,
    /// The fragment to scroll to then.
    pub seek: Option<String>,
    /// A script went there, which is not to wait until all of the page is there.
    by_script: bool,
    /// The one that the address names, which stays that.
    aim: Option<String>,
    /// It is to be painted again.
    pub dirty: bool,
    /// It can be read, so it may be laid out to be shown.
    pub ready: bool,
    /// Its scripts may ask where things are.
    pub asked: bool,
    /// What is laid out is not how it is any more.
    old: bool,
    /// How it was styled since for a script that asked, and whether it still is like that.
    styled: Option<Box<page::Styled>>,
    fresh: bool,
    /// The document has changed since its controls were read, and since it was laid out.
    unread: bool,
    changed: bool,
    /// The control that asks for the keyboard has been given it.
    started: bool,
    /// What had the keyboard when the page was last told.
    pub told_focus: Option<NodeId>,
    /// The page is being asked about what a form sends, and sends none meanwhile.
    pub gathering: bool,
    /// Where it is in the history of its tab, and of how many places, once that is known.
    pub places: Option<(u32, u32)>,
    /// The pages of its origin in the frames of those around it.
    pub beside: std::collections::BTreeMap<u8, Vec<px_script::Beside>>,
    pub selectors: Selectors,
    states: Option<States>,
    /// The site's cookies, as scripts see them.
    pub cookies: String,
    /// A script has set one since, and nobody has said what came of it.
    pub unsure: bool,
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
    /// What the pointer is on. What has the keyboard is not in it.
    pointed: Attention,
    /// The page was last laid out only because of that.
    by_pointer: bool,
    /// When the page was first shown, which its clock for what moves counts from.
    begun: Option<Instant>,
    /// What its scripts play on its elements.
    pub played: Vec<px_css::scripted::Scripted>,
    /// What they draw on its canvases.
    pub boards: Boards,
    /// Who may be drawing it meanwhile, and which page that knows it as.
    pub ahead: Ahead,
    pub page: Option<PageId>,
}

/// The page, or a box in it, on its way to where it is scrolled to.
#[derive(Debug)]
struct Glide {
    node: Option<NodeId>,
    from: P,
    to: P,
    /// Since it was first drawn, which on a busy page is a while after it was asked for.
    begun: Option<Instant>,
    lasts: Duration,
    /// The reader turned the wheel. It is under way at once then, and the next notch goes on
    /// from there.
    by_hand: bool,
}

/// How long a page takes to go by a notch of the wheel.
const NOTCH_TAKES: Duration = Duration::from_millis(120);

impl Glide {
    /// Where it is now, and whether that is where it goes: slowly at first and at the end.
    fn now(&mut self) -> (P, bool) {
        let t = seconds(&mut self.begun) / self.lasts.as_secs_f64();
        if t >= 1.0 {
            return (self.to, true);
        }
        let done = if self.by_hand {
            1.0 - (1.0 - t).powi(3)
        } else if t < 0.5 {
            4.0 * t * t * t
        } else {
            1.0 - (2.0 - 2.0 * t).powi(3) / 2.0
        };
        let at = |from: i32, to: i32| from + (f64::from(to - from) * done).round() as i32;
        let (from, to) = (self.from, self.to);
        ((at(from.0, to.0), at(from.1, to.1)), false)
    }
}

/// Where something is scrolled to.
pub(crate) fn at_of(all: &Positions, node: Option<NodeId>) -> P {
    match node {
        Some(n) => all.boxes.get(&n).copied().unwrap_or_default(),
        None => all.document,
    }
}

fn put_at(all: &mut Positions, node: Option<NodeId>, to: P) {
    match node {
        Some(n) => {
            all.boxes.insert(n, to);
        }
        None => all.document = to,
    }
}

/// Seconds on the clock of a page that was first shown then, or is now.
fn seconds(begun: &mut Option<Instant>) -> f64 {
    begun
        .get_or_insert_with(Instant::now)
        .elapsed()
        .as_secs_f64()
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

    /// Be as large as a frame is of the page around it, as far as that knows by now. The
    /// window says so too, but a script may ask before it does.
    pub fn fills(&mut self, around: &Live, frame: NodeId) {
        let Some(room) = around.room_in(frame) else {
            return;
        };
        let look = around.sight();
        let edge = |css: f64| {
            let most = f64::from(px_ipc::page::MAX_EDGE);
            (css * f64::from(look.zoom) / 100.0)
                .round()
                .clamp(1.0, most) as u16
        };
        let size = (edge(room.0), edge(room.1));
        self.seen = Some(Look { size, ..look });
    }

    /// It is as large as that one: until the window says otherwise.
    pub fn is_like(&mut self, other: &Live) {
        self.seen = Some(other.sight());
    }

    /// The page area that scripts are told of.
    pub fn sight_size(&self) -> P {
        let l = self.sight();
        (i32::from(l.size.0), i32::from(l.size.1))
    }

    /// Where the picture is from that an element shows, or is to show.
    pub(crate) fn picture_address(&self, node: NodeId) -> Option<String> {
        let arena = self.doc.as_ref()?.arena.borrow();
        let all = self.res.pictures_of(&arena, node, self.window());
        let mut keys = all.into_iter().peekable();
        let first = keys.peek().cloned();
        keys.find(|k| self.res.images.contains_key(k)).or(first)
    }

    /// The pictures that elements and stylesheets show or may show, with the elements. Those
    /// that a script holds without having put them in the page are among them.
    pub(crate) fn pictures_in_use(&self) -> HashMap<String, Vec<NodeId>> {
        let mut out: HashMap<String, Vec<NodeId>> = HashMap::new();
        let mut add = |arena: &px_dom::Arena| {
            let window = self.window();
            for id in arena.all() {
                if let Some(key) = arena.get(id).and_then(|n| self.res.icons_of(n)) {
                    out.entry(key).or_default().push(id);
                }
                if !arena.get(id).is_some_and(crate::page::shows_picture) {
                    continue;
                }
                for key in self.res.pictures_of(arena, id, window) {
                    let nodes = out.entry(key).or_default();
                    if !nodes.contains(&id) {
                        nodes.push(id);
                    }
                }
            }
        };
        if let Some(doc) = &self.doc {
            add(&doc.arena.borrow());
        }
        // Those that a stylesheet puts in are only in what was laid out.
        if let Some(laid) = &self.laid {
            add(&laid.kept.arena);
        }
        for url in self.laid.iter().flat_map(crate::page::Laid::urls) {
            if let Some(key) = self.res.key(url) {
                out.entry(key).or_default();
            }
        }
        out
    }

    /// Those of them that elements in the page show, all of them far from what is seen, and
    /// that can be had again.
    pub(crate) fn pictures_far_away(&self) -> Vec<(String, Vec<NodeId>)> {
        let Some(laid) = &self.laid else {
            return Vec::new();
        };
        let high = f64::from(self.view().1) / self.zoom();
        let far = |node: &NodeId| {
            let at = self.stands_at(*node);
            at.is_some_and(|(top, bottom)| top > high * 4.0 || bottom < -high * 3.0)
        };
        let of_styles: HashSet<String> = laid.urls().filter_map(|u| self.res.key(u)).collect();
        let mut out: Vec<_> = (self.pictures_in_use().into_iter())
            .filter(|(key, nodes)| {
                let is_made = key
                    .get(..5)
                    .is_some_and(|k| k.eq_ignore_ascii_case("blob:"));
                !is_made && !of_styles.contains(key) && nodes.iter().all(far)
            })
            .collect();
        out.sort_unstable();
        out
    }

    /// The same in the lengths of the page, which are longer when it is zoomed in.
    pub(crate) fn window(&self) -> (u32, u32) {
        let (wide, high) = self.sight_size();
        let of = |n: i32| (f64::from(n) / self.zoom()) as u32;
        (of(wide), of(high))
    }

    /// The page has another address now, and is the same.
    pub(crate) fn goes_by(&mut self, address: &str) {
        if let Some(at) = &mut self.res.at {
            address.clone_into(at);
        }
    }

    pub fn show(&mut self, look: Option<Look>) {
        self.seen = self.look.or(self.seen);
        self.look = look;
        self.dirty = true;
    }

    /// How it looks has changed: lay it out again before the next time it is seen.
    pub fn restyle(&mut self) {
        self.old = true;
        self.fresh = false;
        self.dirty = true;
        self.states = None;
    }

    /// The address names this now: scroll to it, and show it as what was asked for.
    pub fn go_to(&mut self, fragment: Option<String>) {
        self.aim_at(fragment.clone());
        self.seek = fragment;
        self.by_script = false;
        self.dirty = true;
    }

    /// The same by a script, which finds the page there at once.
    pub fn goes_to(&mut self, fragment: &str) {
        self.go_to(Some(fragment.to_owned()));
        self.by_script = true;
    }

    /// The address names this now, or nothing.
    pub fn aim_at(&mut self, fragment: Option<String>) {
        let fragment = fragment.filter(|f| !f.is_empty());
        if fragment != self.aim {
            self.aim = fragment;
            self.restyle();
        }
    }

    /// The element that the address names.
    fn target(&self, arena: &px_dom::Arena) -> Option<NodeId> {
        let name = self.aim.as_deref()?;
        page::part_named(name, |name, by_id| {
            let mut all = arena.descendants(arena.document());
            let has = |n: &NodeId, what: &str| arena.attribute(*n, what) == Some(name);
            all.find(|n| match by_id {
                true => has(n, "id"),
                false => arena.get(*n).is_some_and(|e| e.is_html("a")) && has(n, "name"),
            })
        })
    }

    /// The pointer is on this element now, or on none, and pressed on this one.
    pub fn point(&mut self, over: Option<NodeId>, pressed: Option<NodeId>) {
        let had = self.pointed;
        self.pointed = Attention {
            over,
            pressed,
            ..Attention::default()
        };
        if self.pointed == had {
            return;
        }
        self.states = None;
        let (Some(doc), Some(laid)) = (&self.doc, &self.laid) else {
            return;
        };
        let arena = doc.arena.borrow();
        let minds = |was: Option<NodeId>, is: Option<NodeId>, pressing: bool| {
            let around = |n: Option<NodeId>| -> Vec<NodeId> {
                let n = n.filter(|n| arena.contains(*n));
                let up = n.map(|n| std::iter::once(n).chain(arena.on_the_way(n)));
                up.into_iter().flatten().collect()
            };
            let (was, is) = (around(was), around(is));
            let mut all: Vec<NodeId> = was.iter().filter(|n| !is.contains(n)).copied().collect();
            all.extend(is.iter().filter(|n| !was.contains(n)));
            !all.is_empty() && laid.engine.style.minds(&arena, &all, pressing)
        };
        let minds = minds(had.over, over, false) || minds(had.pressed, pressed, true);
        drop(arena);
        if minds {
            let already = self.old;
            self.restyle();
            self.by_pointer = !already;
        }
    }

    /// Whether to see what is under the pointer now that the page is laid out anew. Not
    /// when that was for the pointer: something that moves away from under it would come
    /// and go for ever.
    pub fn has_moved_under(&mut self) -> bool {
        !std::mem::take(&mut self.by_pointer)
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
        self.styled = None;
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
            let mut forms = Forms::read(&doc.arena.borrow());
            forms.check_patterns(px_script::pattern::fits);
            self.unread = false;
            self.renew(forms);
        }
        self.filling.as_mut()
    }

    /// The element that the whole page is in.
    pub fn root(&self) -> Option<NodeId> {
        let arena = self.doc.as_ref()?.arena.borrow();
        let mut top = arena.children(arena.document())?.into_iter();
        top.find(|n| arena.get(*n).is_some_and(px_dom::Node::is_element))
    }

    /// Run `f` on the selectors of the page, with the state its controls are in if `selector`
    /// asks for that.
    pub fn select<R>(
        &mut self,
        selector: &str,
        f: impl FnOnce(&mut Selectors, &px_dom::Arena, &States, px_css::engine::QuirksMode) -> R,
    ) -> Option<R> {
        if !px_css::select::asks_for_states(selector) {
            let doc = self.doc.as_ref()?;
            let arena = doc.arena.borrow();
            let none = States::default();
            return Some(f(&mut self.selectors, &arena, &none, doc.quirks));
        }
        self.controls();
        let doc = self.doc.as_ref()?;
        let arena = doc.arena.borrow();
        let target = match self.states {
            None => self.target(&arena),
            Some(_) => None,
        };
        let states = self.states.get_or_insert_with(|| {
            let filling = self.filling.as_ref();
            filling.map_or_else(States::default, |f| {
                let on = Attention {
                    focus: f.focus(),
                    target,
                    ..self.pointed
                };
                States::of(&arena, f.forms(), on)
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
        let any = filling.reveal(name) || filling.reveal(&percent_text(name));
        if any {
            self.fold();
        }
        any
    }

    /// Say these in the `style` of an element, as other browsers do when the reader has made
    /// its box larger.
    pub fn say_of(&mut self, node: NodeId, all: &[(&str, String)]) {
        let Some(doc) = &self.doc else { return };
        let mut arena = doc.arena.borrow_mut();
        let was = arena
            .attribute(node, "style")
            .unwrap_or_default()
            .to_owned();
        let mut style = px_css::script::Declarations::parse(&was);
        for (name, value) in all {
            style.set(name, value, false);
        }
        let said = arena.say(node, "style", &style.text());
        drop(arena);
        if said.is_ok() {
            self.changed();
        }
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
            self.show_boards();
            if !self.old {
                self.arrange();
                return;
            }
        }
        let held = self.hold_on();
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
        self.stay(&held);
        let size = self.sight_size();
        if let Some(laid) = &self.laid {
            laid.clamp(&mut self.scroll, size);
        }
    }

    /// What is to stay where it is seen, and how large it is shown.
    fn hold_on(&mut self) -> (Vec<Anchor>, u32) {
        let (Some(laid), Some(doc), Some(_)) = (&self.laid, &self.doc, self.look) else {
            return (Vec::new(), 100);
        };
        let still = self.scroll == Positions::default();
        if still || !self.arranged || !self.tired.may(&self.scroll) {
            return (Vec::new(), laid.zoom);
        }
        let (_, high) = self.sight_size();
        let held = steady::hold(&laid.kept, &doc.arena.borrow(), &self.scroll, high);
        (held, laid.zoom)
    }

    /// Scroll what has something to hold on to by as much as that has moved.
    fn stay(&mut self, (held, was): &(Vec<Anchor>, u32)) {
        let Some(laid) = &self.laid else { return };
        let mut done = false;
        for a in held {
            let Some(by) = a.moved(&laid.kept, (laid.zoom, *was)) else {
                continue;
            };
            let to = |at: P| (at.0, at.1.saturating_add(by).max(0));
            let now = to(at_of(&self.scroll, a.port));
            put_at(&mut self.scroll, a.port, now);
            for g in self.glides.iter_mut().filter(|g| g.node == a.port) {
                (g.from, g.to) = (to(g.from), to(g.to));
            }
            done = true;
        }
        if done {
            self.tired.did(&self.scroll);
        }
    }

    /// Lay the document out. When that cannot be done there is another in its place, which
    /// says so.
    fn lay(&mut self, size: (u32, u32), zoom: u32) -> Option<Laid> {
        let styled = self.styled.take();
        let fresh = std::mem::take(&mut self.fresh) && {
            let as_it_is = |l: &Laid| l.view == size && l.zoom == zoom;
            let doc = self.doc.as_ref()?;
            let laid = self.laid.as_ref().filter(|l| as_it_is(l));
            laid.is_some_and(|l| page::is_by_the_same(l, doc, &self.res))
        };
        let begin = match styled {
            Some(s) if fresh => Begin::Styled(s),
            styled => Begin::Copied(self.copied()?.into(), styled),
        };
        let target = {
            let arena = &self.doc.as_ref()?.arena;
            self.target(&arena.borrow())
        };
        let filling = self.filling.as_ref()?;
        self.boards.touched = false;
        let boards = self.boards.shown();
        let used = Use {
            on: Attention {
                focus: filling.focus(),
                target,
                ..self.pointed
            },
            zoom,
            asked: self.asked,
            now: self.look.map(|_| seconds(&mut self.begun)),
            played: &self.played,
            boards: &boards,
            paper: false,
        };
        // What was worked out the last time goes first: it holds on to the rules.
        let had = self.laid.take().map(|l| (Some(l.kept), l.engine));
        let doc = self.doc.as_ref()?;
        match page::lay_out(doc, begin, filling.forms(), &self.res, size, used, had) {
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

    /// A copy of the document, once its controls are known.
    fn copied(&mut self) -> Option<page::Copied> {
        let mut copy = self.doc.as_ref()?.copy();
        let forms = std::mem::take(&mut copy.forms);
        if self.changed || self.filling.is_none() {
            self.unread = false;
            self.changed = false;
            self.renew(forms);
        }
        Some(copy)
    }

    /// The document as it is, styled. It is laid out for that only when it has to be, or is
    /// already: a script that asks for a colour after each change of a long page waits for
    /// a part of the work, and for no more of it once the page is laid out.
    pub(crate) fn styles(&mut self) -> Option<(&px_dom::Arena, &StyleRoot, &StyleEngine)> {
        if !(self.fresh && self.styled.is_some()) && !self.style() {
            self.lay_out();
        }
        let laid = self.laid.as_ref()?;
        let style = &laid.engine.style;
        Some(match &self.styled {
            Some(s) => (&s.arena, &s.root, style),
            None => (&laid.kept.arena, &laid.kept.root, style),
        })
    }

    /// Style the document without laying it out. Whether that could be done.
    fn style(&mut self) -> bool {
        let look = self.sight();
        let size = (u32::from(look.size.0.max(1)), u32::from(look.size.1.max(1)));
        let zoom = u32::from(look.zoom);
        let may = |l: &Laid| {
            let doc = self.doc.as_ref();
            let same = doc.is_some_and(|d| page::is_by_the_same(l, d, &self.res));
            l.view == size && l.zoom == zoom && same
        };
        let begun = (self.started || !self.ready) && self.seek.is_none() && self.old;
        if !begun || !self.laid.as_ref().is_some_and(may) {
            return false;
        }
        let Some(copy) = self.copied() else {
            return false;
        };
        let Some(doc) = &self.doc else { return false };
        let target = self.target(&doc.arena.borrow());
        let (Some(filling), Some(laid)) = (&self.filling, &mut self.laid) else {
            return false;
        };
        let used = Use {
            on: Attention {
                focus: filling.focus(),
                target,
                ..self.pointed
            },
            zoom,
            now: self.look.map(|_| seconds(&mut self.begun)),
            played: &self.played,
            ..Use::default()
        };
        let was = self.styled.take();
        let was = was.as_deref();
        let styled = page::style(doc, copy, filling.forms(), &self.res, used, laid, was);
        self.styled = styled.map(Box::new);
        self.fresh = self.styled.is_some();
        self.fresh
    }

    /// Whether anything that can be seen looks another way from one moment to the next.
    pub fn moves(&self) -> bool {
        let Some(laid) = self.laid.as_ref().filter(|_| self.look.is_some()) else {
            return false;
        };
        if !self.glides.is_empty() {
            return true;
        }
        let (w, h) = self.sight_size();
        let on = (f64::from(w), f64::from(h));
        let seen = |node: NodeId| {
            let Some(b) = self.boxed(node) else {
                return false;
            };
            let zoom = self.zoom();
            let [x, y, width, height] = b.placed.map(|v| v * zoom);
            x < on.0 && y < on.1 && x + width >= 0.0 && y + height >= 0.0
        };
        laid.engine.style.motion.moving().into_iter().any(seen)
    }

    /// Go on with what moves. Returns what the page is to be told of it.
    pub fn go_on(&mut self) -> Vec<px_css::motion::Told> {
        self.glide_on();
        let now = seconds(&mut self.begun);
        let Some(laid) = &self.laid else {
            return Vec::new();
        };
        let (told, changed) = laid.engine.style.motion.advance(now);
        if changed {
            self.restyle();
        }
        told
    }

    /// How long until something that moves begins or ends.
    pub fn next_move(&self) -> Option<Duration> {
        let laid = self.laid.as_ref().filter(|_| self.look.is_some())?;
        if !self.glides.is_empty() {
            return Some(Duration::ZERO);
        }
        let at = laid.engine.style.motion.next()?;
        let now = self.begun.map_or(0.0, |b| b.elapsed().as_secs_f64());
        Some(Duration::try_from_secs_f64(at - now).unwrap_or(Duration::ZERO))
    }

    /// Put the page where it is waiting to be put.
    fn arrange(&mut self) {
        // Not before there is all of it.
        if !self.ready {
            let is_there = |f: &String| self.laid.as_ref().is_some_and(|l| l.anchor(f).is_some());
            if self.by_script && self.seek.as_ref().is_some_and(is_there) {
                self.come_to_part(Pace::Auto);
            }
            return;
        }
        let view = self.sight_size();
        let Some(laid) = &self.laid else { return };
        if let Some(to) = self.place.take() {
            // Where a script has put things while the page was read they stay, unless they were
            // elsewhere when the reader left.
            if self.arranged || to.document != (0, 0) {
                self.scroll = Positions {
                    document: to.document,
                    ..Positions::default()
                };
            }
            for (number, x, y) in to.boxes.as_slice() {
                laid.put_box(*number, (*x, *y), &mut self.scroll);
            }
            laid.clamp(&mut self.scroll, view);
            self.dirty = true;
        }
        self.come_to_part(if self.arranged {
            Pace::Auto
        } else {
            Pace::Instant
        });
        self.arranged = true;
    }

    /// Bring the part that is waited for into sight.
    fn come_to_part(&mut self, pace: Pace) {
        let Some(fragment) = self.seek.take() else {
            return;
        };
        self.scroll_at(pace, None, |laid, at, view| {
            laid.seek(&fragment, at, view);
        });
        let to = self.doc.as_ref().map(|d| self.target(&d.arena.borrow()));
        if let (Some(Some(to)), Some(filling)) = (to, &mut self.filling)
            && filling.go_on_from(to)
        {
            self.restyle();
        }
        self.dirty = true;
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

    /// The same at a pace of its own. What has one is there after a while. `node` is what is
    /// scrolled even if it is at that place already.
    pub fn scroll_at(
        &mut self,
        pace: Pace,
        node: Option<Option<NodeId>>,
        f: impl FnOnce(&Laid, &mut Positions, P),
    ) {
        let before = self.scroll.clone();
        self.scroll_with(f);
        let seen = self.look.is_some();
        let Some(laid) = &self.laid else { return };
        let boxes = self.scroll.boxes.keys().chain(before.boxes.keys());
        let mut all: Vec<Option<NodeId>> = boxes.map(|n| Some(*n)).collect();
        all.push(None);
        all.sort_unstable();
        all.dedup();
        for at in all {
            let (from, to) = (at_of(&before, at), at_of(&self.scroll, at));
            if from == to && node != Some(at) {
                continue;
            }
            let smooth = match pace {
                Pace::Auto => laid.scrolls_smoothly(at),
                Pace::Instant => false,
                Pace::Smooth => true,
            };
            let before = self.glides.iter().position(|g| g.node == at);
            let on_its_way = before.map(|i| self.glides.swap_remove(i));
            if !smooth || !seen || from == to {
                continue;
            }
            put_at(&mut self.scroll, at, from);
            let far = (to.0 - from.0).abs().max((to.1 - from.1).abs());
            let millis = u64::try_from(far / 4).unwrap_or(0).clamp(100, 400) + 100;
            self.glides
                .push(on_its_way.filter(|g| g.to == to).unwrap_or(Glide {
                    node: at,
                    from,
                    to,
                    begun: None,
                    lasts: Duration::from_millis(millis),
                    by_hand: false,
                }));
        }
    }

    /// The same for the wheel. Returns what goes somewhere.
    pub fn roll(&mut self, f: impl FnOnce(&Laid, &mut Positions, P)) -> Option<Option<NodeId>> {
        let before = self.scroll.clone();
        // It goes on from where the last notch would have brought it.
        for g in self.glides.drain(..).filter(|g| g.by_hand) {
            put_at(&mut self.scroll, g.node, g.to);
        }
        self.scroll_with(f);
        // What nobody sees is there at once.
        self.look?;
        let mut all: Vec<Option<NodeId>> = self.scroll.boxes.keys().map(|n| Some(*n)).collect();
        all.insert(0, None);
        for node in all {
            let (from, to) = (at_of(&before, node), at_of(&self.scroll, node));
            if from != to {
                put_at(&mut self.scroll, node, from);
                self.glides.push(Glide {
                    node,
                    from,
                    to,
                    begun: Some(Instant::now()),
                    lasts: NOTCH_TAKES,
                    by_hand: true,
                });
            }
        }
        self.glides.first().map(|g| g.node)
    }

    /// Go on with what is on its way.
    fn glide_on(&mut self) {
        let mut left = std::mem::take(&mut self.glides);
        if left.is_empty() {
            return;
        }
        self.scroll_with(|_, at, _| {
            left.retain_mut(|g| {
                let (now, there) = g.now();
                put_at(at, g.node, now);
                !there
            });
        });
        self.glides = left;
    }

    /// The reader scrolls: they and not the page say where it goes.
    pub fn halt(&mut self) {
        self.glides.clear();
    }

    /// Whether something is on its way.
    pub fn glides(&self, node: Option<NodeId>) -> bool {
        self.glides.iter().any(|g| g.node == node)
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

    /// All of the document that is at a point, the front first.
    pub fn nodes_at(&self, point: P) -> Vec<NodeId> {
        let Some(laid) = self.laid.as_ref() else {
            return Vec::new();
        };
        let all = laid.nodes_at(point, &self.scroll, self.sight_size());
        all.into_iter().filter_map(|n| laid.live(n)).collect()
    }

    /// The dot of the window at a place as a page counts, where that is in sight. What is
    /// there can be asked for next.
    pub fn dot(&mut self, x: f64, y: f64) -> Option<P> {
        self.lay_out();
        let zoom = self.zoom();
        let (w, h) = self.sight_size();
        let within = |n: f64, size: i32| n >= 0.0 && n * zoom < f64::from(size);
        (within(x, w) && within(y, h)).then_some(((x * zoom) as i32, (y * zoom) as i32))
    }

    /// The nearest element at or around a node.
    pub fn element_at(&self, node: NodeId) -> Option<NodeId> {
        let arena = self.doc.as_ref()?.arena.borrow();
        let is = |n: &NodeId| arena.get(*n).is_some_and(px_dom::Node::is_element);
        let up = arena.on_the_way(node);
        std::iter::once(node).chain(up).find(is)
    }
}
