//! Pages of one origin that are in each other, and reach into each other (ADR 093).
//!
//! Each is an engine of its own with a realm of its own; they are in one thread, and their
//! objects are in one heap. A member that is called on an object of another page runs as
//! that page's ([`boa::over_there`]), so what is done to a page is done by its own rules. A
//! node belongs to the page that it is in: one that is put into another moves there, and its
//! object with it ([`take_in`]).
//!
//! Whoever holds the pages says who is whose, and has them all at hand while a script of any
//! of them runs.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::num::NonZeroU32;
use std::rc::Rc;

use boa_engine::object::ObjectInitializer;
use boa_engine::{Context, JsResult, JsString, JsValue};
use px_dom::{NodeId, Pause, Reader};

use super::events::{self, Fired};
use super::host::{self, Window, rt};
use super::things::Thing;
use super::{
    Ask, Due, H, Key, Kind, NUMBER, Page, Whom, boa, clone, from_key, key, on, parcel, ports,
};

type This = Rc<RefCell<Page>>;

thread_local! {
    /// The pages whose scripts are being run, by their numbers, the last begun last.
    static RUNS: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
}

/// Run a script of a page's own, which may be while one of another runs.
pub(super) fn as_its_own<A>(page: &This, f: impl FnOnce() -> A) -> A {
    let number = {
        let mut p = page.borrow_mut();
        p.kin.has_scripts = true;
        p.kin.number
    };
    RUNS.with_borrow_mut(|r| r.push(number));
    let out = f();
    RUNS.with_borrow_mut(Vec::pop);
    out
}

/// A page beside another: in a frame of one that both are in, and of the same origin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Beside {
    /// The number that whoever holds the pages has for it.
    pub page: u64,
    /// The number of its window ([`Whom::Known`]); `None` for the page itself.
    pub known: Option<u32>,
    /// The name of its frame.
    pub name: String,
}

/// Who of a page's own origin is around it and in it, by the numbers of their scripts.
#[derive(Default)]
pub(crate) struct Kin {
    number: u32,
    /// From the inside out; `None` for one that is not to be reached.
    around: Vec<Option<u32>>,
    frames: HashMap<NodeId, u32>,
    /// Those of them with a page that is there only until another comes.
    early: HashSet<NodeId>,
    /// Those with nothing in them but a page made here ([`Page::reach`]).
    empty: HashSet<NodeId>,
    /// The pages in the windows that this one opened, by the numbers of those.
    opened: HashMap<u32, u32>,
    /// The page that opened the window of this one.
    opener: Option<u32>,
    /// The pages of this one's origin in the frames of those around it, by how far around.
    beside: BTreeMap<u8, Vec<Beside>>,
    /// Reads what scripts write into the page once that is there.
    writer: Option<Reader>,
    /// Scripts of its own have run.
    has_scripts: bool,
    /// It is empty, and there only until another comes.
    is_early: bool,
    /// No more is written.
    closes: bool,
    /// The observers that stand for some of this page's in others: which it is, where that
    /// is, and the object there.
    twins: Vec<(Key, u32, u64)>,
}

impl Kin {
    pub fn named(&self, say: &mut dyn FnMut(NodeId)) {
        self.frames.keys().chain(&self.empty).for_each(|n| say(*n));
    }

    pub fn held(&self, held: &mut dyn FnMut(u64)) {
        self.twins.iter().for_each(|(_, _, id)| held(*id));
    }

    fn whom(&self, number: u32) -> Option<Whom> {
        let around = self.around.iter().position(|n| *n == Some(number));
        if let Some(at) = around {
            return Some(Whom::Around(u8::try_from(at + 1).ok()?));
        }
        let frame = self.frames.iter().find(|(_, n)| **n == number);
        frame.map(|(node, _)| Whom::Frame(*node))
    }
}

impl Page {
    /// See [`crate::Host::number`].
    pub fn number(&self) -> u32 {
        self.kin.number
    }

    /// The scripts whose window a handle of a window elsewhere is for.
    pub(super) fn stands_in(&self, index: u32, generation: u32) -> Option<u32> {
        match Kind::of(index)? {
            Kind::AroundWindow => {
                let at = usize::try_from(index & NUMBER).ok()?.checked_sub(1)?;
                *self.kin.around.get(at)?
            }
            Kind::InnerWindow => {
                let node = super::node_id(index, NonZeroU32::new(generation)?)?;
                // Whoever keeps the window of one that is still to come means that, and pages
                // take it from an empty frame before they say what is to come into it.
                let known = self.kin.frames.get(&node).copied();
                known.filter(|_| !self.kin.empty.contains(&node))
            }
            _ => None,
        }
    }

    /// [`Page::stands_in`], for somebody who looks into it now.
    pub(super) fn reach_by(&mut self, index: u32, generation: u32) -> Option<u32> {
        match Kind::of(index)? {
            Kind::InnerWindow => {
                let node = super::node_id(index, NonZeroU32::new(generation)?)?;
                self.reach(node, true)
            }
            // Whoever holds one of these goes on with whatever is in it later, so it is not the
            // window of the page that is there now.
            Kind::OpenedWindow => self.kin.opened.get(&(index & NUMBER)).copied(),
            Kind::OpenerWindow => self.kin.opener,
            Kind::KnownWindow => {
                let is = |b: &&Beside| b.known == Some(index & NUMBER);
                let page = self.kin.beside.values().flatten().find(is)?.page;
                self.outside.scripts_of(page)
            }
            _ => self.stands_in(index, generation),
        }
    }

    /// A page that looks for its own window among the frames of the one around it finds that,
    /// also where the others have one that stands for whatever comes into the frame.
    pub(super) fn is_own_window(&self, by: u32, index: u32, generation: u32) -> Option<u32> {
        if Kind::of(index)? != Kind::InnerWindow || self.kin.empty.is_empty() {
            return None;
        }
        let by = RUNS.with_borrow(|r| r.last().copied()).unwrap_or(by);
        let node = super::node_id(index, NonZeroU32::new(generation)?)?;
        let there = self.kin.frames.get(&node).copied();
        there.filter(|n| *n == by && self.kin.empty.contains(&node))
    }

    /// The page around this one and what it has for the window of this one, while nothing is
    /// in this one that did not come from there. No script of its own could tell them apart.
    pub(super) fn is_seen_from(&self) -> Option<(u32, u32, NonZeroU32)> {
        let around = self.kin.around.first().copied().flatten()?;
        if self.kin.has_scripts {
            return None;
        }
        let around_it = boa::host_numbered::<Page>(around)?;
        let around_it = around_it.try_borrow().ok()?;
        let kin = &around_it.kin;
        let (node, _) = kin.frames.iter().find(|(_, n)| **n == self.kin.number)?;
        if !kin.empty.contains(node) {
            return None;
        }
        let window = around_it.window_in(*node)?;
        Some((around, window.index(), window.generation()))
    }

    /// What was in a frame is not in it any more.
    pub(super) fn frame_is_empty(&mut self, frame: NodeId) {
        self.kin.frames.remove(&frame);
        self.kin.early.remove(&frame);
        self.kin.empty.remove(&frame);
    }

    /// How many frames this page knows of in the one so many around it.
    pub(super) fn frames_around(&self, around: u8) -> usize {
        self.kin.beside.get(&around).map_or(0, Vec::len)
    }

    /// The window of one of them, by its number or its name.
    pub(super) fn frame_beside(
        &self,
        window: u32,
        at: Result<u32, String>,
    ) -> Option<(u32, NonZeroU32, &'static str)> {
        if Kind::of(window) != Some(Kind::AroundWindow) {
            return None;
        }
        let all = self.kin.beside.get(&u8::try_from(window & NUMBER).ok()?)?;
        let one = match at {
            Ok(i) => all.get(usize::try_from(i).ok()?),
            Err(name) => all.iter().find(|b| b.name == name && !name.is_empty()),
        }?;
        Some(match one.known {
            Some(n) => {
                let window = Kind::KnownWindow.only::<host::FramedWindow>().index() | (n & NUMBER);
                (window, NonZeroU32::MIN, "FramedWindow")
            }
            None => {
                let own = key(Kind::Window.only::<Window>());
                (own.0, own.1, "Window")
            }
        })
    }

    /// The page in a frame, if this one may look into it. An empty frame gets one now, and,
    /// if that will do, one that something is on its way into.
    pub(super) fn reach(&mut self, frame: NodeId, early: bool) -> Option<u32> {
        let known = self.kin.frames.get(&frame).copied();
        if known.is_some_and(|n| boa::global_of(n).is_some()) {
            return known.filter(|_| early || !self.kin.early.contains(&frame));
        }
        if !self.is_shown(frame) {
            return None;
        }
        let around = std::iter::once(Some(self.kin.number));
        let around = around.chain(self.kin.around.iter().copied()).collect();
        let made = self.outside.blank(frame, around, early)?;
        if made.early {
            self.kin.early.insert(frame);
        } else {
            self.kin.early.remove(&frame);
        }
        if !made.told {
            // It has loaded the moment that it was put in, so whoever waited for that hears
            // of it before anything else is done with it.
            self.later(Due::Empty(frame));
        }
        self.kin.frames.insert(frame, made.number);
        self.kin.empty.insert(frame);
        if let Some(inner) = boa::host_numbered::<Page>(made.number) {
            // One site has one of each.
            inner.borrow_mut().stores.clone_from(&self.stores);
        }
        boa::let_reach();
        Some(made.number)
    }

    /// A script has opened a window with nothing in it: there is a page in it at once, as in
    /// an empty frame, for whoever writes "please wait" there.
    /// `early` when something is on its way there.
    pub(super) fn fill_window(&mut self, number: u32, name: &str, early: bool) {
        let own = self.kin.number;
        let Some(made) = self.outside.blank_window(number, name, (own, early)) else {
            return;
        };
        self.kin.opened.insert(number, made);
        if let Some(inner) = boa::host_numbered::<Page>(made) {
            inner.borrow_mut().stores.clone_from(&self.stores);
        }
        boa::let_reach();
    }

    /// The page that is in the window by this number, if this one reaches that, has no opener.
    pub(super) fn has_none_there(&self, number: u32) {
        let there = self.kin.opened.get(&number).copied();
        if let Some(there) = there.and_then(boa::host_numbered::<Page>)
            && let Ok(mut there) = there.try_borrow_mut()
        {
            there.opener = Some(rt::ScriptValue::Null);
        }
    }

    /// What comes into the window of this page is to know no more of who opened it.
    pub(super) fn is_told_apart(&mut self) {
        // One that is empty may have no number of its own yet.
        if let Some(by) = self.kin.opener.and_then(boa::host_numbered::<Page>)
            && let Ok(mut by) = by.try_borrow_mut()
        {
            let own = self.kin.number;
            let mut opened = by.kin.opened.iter();
            if let Some(number) = opened.find(|(_, n)| **n == own).map(|(n, _)| *n) {
                return by.ask(Ask::Apart(Some(number)));
            }
        }
        if self.windows.has_opener() {
            self.ask(Ask::Apart(None));
        }
    }

    /// Whether what is written into the page is read here and now, and not as a new page: a
    /// script of the page around it goes on with it in the next line.
    pub(super) fn is_written_into(&self) -> bool {
        self.kin.opener.is_some() || matches!(self.kin.around.first(), Some(Some(_)))
    }

    /// `document.open`: nothing of what is there stays.
    pub(super) fn begin_writing(&mut self) {
        let document = self.document_node();
        for c in self.children_of(document) {
            // It is there, and the document lets it go.
            let _ = self.take_out(c, false);
        }
        self.events.forget(key::<Window>(Kind::Window.only()));
        self.events.forget(Page::target_of(document));
        self.ready = host::DocumentReadyState::Loading;
        self.kin.writer = Some(Reader::new(String::new(), Rc::clone(&self.arena)));
        self.kin.closes = false;
    }

    pub(super) fn write_into(&mut self, text: &str) {
        if self.kin.writer.is_none() {
            self.begin_writing();
        }
        if let Some(w) = &mut self.kin.writer {
            w.write(text);
        }
        self.later(Due::Written);
    }

    pub(super) fn end_writing(&mut self) {
        if self.kin.writer.is_some() {
            self.kin.closes = true;
            self.later(Due::Written);
        }
    }
}

/// The reader of the page itself, while a script runs that it has met.
pub(crate) struct Lent {
    reader: Reader,
    /// A script in what was written that has to come from somewhere first: nothing after it is
    /// read before that.
    met: Option<NodeId>,
}

/// The most scripts that write one another.
const MOST_DEEP: usize = 20;

impl Page {
    /// See [`crate::Host::lend_reader`].
    pub(super) fn lend(&mut self, reader: Reader) {
        self.lent = Some(Lent { reader, met: None });
    }

    pub(super) fn take_lent(&mut self) -> Option<(Reader, Option<NodeId>)> {
        self.lent.take().map(|l| (l.reader, l.met))
    }

    /// `document.write` by a script that the reader of the page has met. Returns whether it is
    /// such a one.
    pub(super) fn write_here(&mut self, text: &str) -> bool {
        let Some(lent) = &mut self.lent else {
            return false;
        };
        if lent.reader.depth() <= MOST_DEEP {
            lent.reader.put(text);
            if lent.met.is_none() {
                self.later(Due::Written);
            }
        }
        true
    }

    /// Read what was written, to the next script in it that is to run here and now.
    fn read_written(&mut self) -> Option<NodeId> {
        let lent = self.lent.as_mut().filter(|l| l.met.is_none())?;
        let node = lent.reader.read_put();
        let quirks = lent.reader.is_quirks();
        self.changed();
        self.quirks = quirks;
        self.outside.reads_as(quirks);
        let node = node?;
        let plain = {
            let arena = self.arena.borrow();
            arena.attribute(node, "src").is_none()
                && crate::kind_of_script(&arena, node) == crate::ScriptKind::Classic
        };
        let lent = self.lent.as_mut()?;
        if plain {
            lent.reader.begin_script();
            return Some(node);
        }
        lent.met = Some(node);
        None
    }
}

/// Read what a script has written into the page that it is read with.
fn read_here(ctx: &mut Context, page: &This) -> JsResult<()> {
    loop {
        let node = page.borrow_mut().read_written();
        super::names::give(ctx, page)?;
        let Some(node) = node else { break };
        let done = super::scripts::inserted(ctx, page, node);
        if let Some(lent) = &mut page.borrow_mut().lent {
            lent.reader.end_script();
        }
        done?;
    }
    let mut p = page.borrow_mut();
    let document = p.document_node();
    p.may_upgrade_all(document);
    Ok(())
}

/// Read what was written, with every script in it run where it is.
pub(super) fn read_on(ctx: &mut Context, page: &This) -> JsResult<()> {
    if page.borrow().lent.is_some() {
        return read_here(ctx, page);
    }
    loop {
        let pause = {
            let mut p = page.borrow_mut();
            let Some(w) = &mut p.kin.writer else {
                return Ok(());
            };
            let pause = w.read_on();
            let quirks = w.is_quirks();
            p.changed();
            p.quirks = quirks;
            p.outside.reads_as(quirks);
            pause
        };
        match pause {
            Pause::Script(node) => super::scripts::inserted(ctx, page, node)?,
            Pause::End | Pause::More => break,
        }
    }
    let mut p = page.borrow_mut();
    let document = p.document_node();
    p.may_upgrade_all(document);
    if std::mem::take(&mut p.kin.closes)
        && let Some(w) = p.kin.writer.take()
    {
        w.finish();
        p.changed();
        drop(p);
        crate::runtime::as_a_task(ctx, page, written);
    }
    Ok(())
}

/// All of it is read.
fn written(ctx: &mut Context, page: &This) -> JsResult<()> {
    page.borrow_mut().ready = host::DocumentReadyState::Interactive;
    let document = Page::target_of(page.borrow().document_node());
    let event = Fired {
        bubbles: true,
        ..Fired::plain("DOMContentLoaded")
    };
    events::fire(ctx, page, document, &event, false)?;
    // What it still waits for, whoever holds it knows.
    page.borrow_mut().ask(Ask::Written);
    Ok(())
}

/// Say around a page that it has loaded.
fn tell_around(ctx: &mut Context, page: &This) -> JsResult<()> {
    let (number, around) = {
        let p = page.borrow();
        (p.kin.number, p.kin.around.first().copied().flatten())
    };
    let Some(around) = around.filter(|n| boa::global_of(*n).is_some()) else {
        return Ok(());
    };
    boa::over_there(ctx, around, |ctx| {
        let page = boa::host_of::<Page>(ctx)?;
        let frame = page.borrow().kin.whom(number);
        if let Some(Whom::Frame(node)) = frame {
            is_loaded(ctx, &page, node)?;
        }
        Ok(())
    })
}

/// See [`crate::Host::goes_on_from`].
fn goes_on(ctx: &mut Context, page: &This, was: u32) -> JsResult<()> {
    let (Some(old), Some(there)) = (boa::host_numbered::<Page>(was), boa::global_of(was)) else {
        return Ok(());
    };
    let window = key::<Window>(Kind::Window.only());
    let heard = {
        let mut old = old.borrow_mut();
        if !old.kin.is_early {
            return Ok(());
        }
        let mut page = page.borrow_mut();
        if page.window_name.is_empty() {
            page.window_name = std::mem::take(&mut old.window_name);
        }
        if matches!(old.opener, Some(rt::ScriptValue::Null)) {
            page.opener = old.opener.take();
        }
        old.events.take(window)
    };
    page.borrow_mut().events.have(window, heard, |id| {
        let function = boa::over_there(ctx, was, |ctx| boa::kept_value(ctx, id))?;
        boa::keep(ctx, &function)
    })?;
    let here = ctx.global_object();
    for name in there.own_property_keys(ctx)? {
        if here.has_own_property(name.clone(), ctx)? {
            continue;
        }
        let value = there.get(name.clone(), ctx)?;
        here.create_data_property(name, value, ctx)?;
    }
    Ok(())
}

/// A frame has loaded.
pub(super) fn is_loaded(ctx: &mut Context, page: &This, frame: NodeId) -> JsResult<()> {
    let at = Page::target_of(frame);
    events::fire(ctx, page, at, &Fired::plain("load"), false)?;
    Ok(())
}

/// `iframe.contentWindow`.
pub(super) fn window_in(
    ctx: &mut Context,
    page: &This,
    frame: H<host::HTMLIFrameElement>,
) -> JsResult<JsValue> {
    let frame = super::root_of(ctx, page, frame)?;
    page.borrow_mut().reach(frame, false);
    super::settle(ctx, page)?;
    let window = page.borrow().window_in(frame);
    match window {
        Some(w) => boa::wrap::<Page, _>(ctx, "FramedWindow", w),
        None => Ok(JsValue::null()),
    }
}

/// `iframe.contentDocument`.
pub(super) fn document_in(
    ctx: &mut Context,
    page: &This,
    frame: H<host::HTMLIFrameElement>,
) -> JsResult<JsValue> {
    let frame = super::root_of(ctx, page, frame)?;
    let there = page.borrow_mut().reach(frame, true);
    super::settle(ctx, page)?;
    let Some(there) = there else {
        return Ok(JsValue::null());
    };
    boa::over_there(ctx, there, |ctx| {
        let document = boa::host_of::<Page>(ctx)?.borrow().document_node();
        boa::wrap::<Page, host::Document>(ctx, "Document", on(document))
    })
}

/// `window.frameElement`.
pub(super) fn frame_of(ctx: &mut Context, page: &This) -> JsResult<JsValue> {
    let (own, around) = {
        let p = page.borrow();
        (p.kin.number, p.kin.around.first().copied().flatten())
    };
    let around = around.filter(|n| boa::global_of(*n).is_some());
    let Some(around) = around else {
        return Ok(JsValue::null());
    };
    boa::over_there(ctx, around, |ctx| {
        let frame = boa::host_of::<Page>(ctx)?.borrow().kin.whom(own);
        match frame {
            Some(Whom::Frame(node)) => boa::wrap::<Page, host::Element>(ctx, "Element", on(node)),
            _ => Ok(JsValue::null()),
        }
    })
}

/// `postMessage` of this page's window, called by a script of another page: the window that
/// the message comes from is that page's. Returns whether it was.
pub(super) fn post(
    ctx: &mut Context,
    page: &This,
    value: &JsValue,
    options: &host::WindowPostMessageOptionsOrUsvString,
    transfer: &[rt::ObjectHandle],
) -> JsResult<bool> {
    let own = page.borrow().kin.number;
    let within = RUNS.with_borrow(|r| r.last().copied());
    let caller = within.map_or_else(|| boa::outermost(ctx), Ok)?;
    if caller == own {
        return Ok(false);
    }
    let Some(by) = boa::host_numbered::<Page>(caller) else {
        return Ok(false);
    };
    let Some(to) = by.borrow().kin.whom(own) else {
        return Ok(false);
    };
    let (meant_for, transfer) = ports::meant_for(ctx, options.clone(), transfer.to_vec())?;
    let transfer = clone::kept_all(ctx, &transfer)?;
    let data = boa::over_there(ctx, caller, |ctx| {
        parcel::wrap_up(ctx, &by, value, &transfer, px_websec::parcel::MOST_POSTED)
    })?;
    by.borrow_mut().ask(Ask::Post {
        to,
        meant_for,
        data,
    });
    Ok(true)
}

/// A node or an event of another page becomes one of this one: see `ScriptHost::take_in`.
pub(super) fn take_in(
    ctx: &mut Context,
    from: (&This, &boa::Glue),
    to: &This,
    which: Key,
    copy: bool,
) -> JsResult<Key> {
    let (from, glue) = from;
    if Kind::of(which.0) == Some(Kind::Thing) {
        return event_in(ctx, (from, glue), to, which);
    }
    let old = from
        .borrow()
        .node(rt::Handle::<host::Node>::new(which.0, which.1));
    let old = old.map_err(|e| boa::host_error(ctx, e))?;
    if from.borrow().is_document(old) {
        let says = "a document is in no other";
        return Err(boa::dom_exception(ctx, "NotSupportedError", says));
    }
    if !copy {
        let out = from.borrow_mut().take_out(old, true);
        out.map_err(|e| boa::host_error(ctx, e))?;
    }
    let brought = {
        let (from, to) = (from.borrow(), to.borrow());
        let from = from.arena.borrow();
        to.arena.borrow_mut().bring(&from, old)
    };
    let (new, pairs) = brought.map_err(|e| boa::host_error(ctx, super::refused(e)))?;
    if copy {
        to.borrow_mut().may_upgrade_all(new);
        return Ok(key(on::<host::Node>(new)));
    }
    let number = |n: NodeId| key(on::<host::Node>(n));
    let moved: HashMap<Key, Key> = pairs
        .iter()
        .map(|(a, b)| (number(*a), number(*b)))
        .collect();
    boa::move_objects(ctx, glue, |index, generation| {
        // What there is only one of is of no node, and things are counted by themselves.
        let kind = index & !NUMBER;
        if Kind::of(index) == Some(Kind::Thing) {
            return None;
        }
        let new = moved.get(&(index & NUMBER, NonZeroU32::new(generation)?))?;
        Some((kind | new.0, new.1.get()))
    })?;
    {
        let (mut from, mut to) = (from.borrow_mut(), to.borrow_mut());
        for (a, b) in &pairs {
            let (a, b) = (Page::target_of(*a), Page::target_of(*b));
            let listeners = from.events.take(a);
            to.events
                .have(b, listeners, |id| boa::move_kept(ctx, glue, id))?;
        }
        let ids: HashMap<NodeId, NodeId> = pairs.iter().copied().collect();
        let loose: Vec<_> = from
            .loose
            .extract_if(|(n, _), _| ids.contains_key(n))
            .collect();
        let loose = loose.into_iter();
        let loose = loose.filter_map(|((n, what), held)| Some(((*ids.get(&n)?, what), held)));
        to.loose.extend(loose);
        // Nobody has it there any more.
        let _ = from.arena.borrow_mut().remove_subtree(old);
    }
    let there = from.borrow().kin.number;
    boa::over_there(ctx, there, |ctx| super::settle(ctx, from))?;
    Ok(key(on::<host::Node>(new)))
}

/// An observer watches a node of another page: one of that page's does, with the same
/// function. See `ScriptHost::watch_there`.
pub(super) fn watch(
    ctx: &mut Context,
    page: &This,
    own: Key,
    (interface, member): (&'static str, &'static str),
    there: Option<u32>,
    args: &[JsValue],
) -> JsResult<()> {
    let is = |t: &&(Key, u32, u64)| t.0 == own && there.is_none_or(|n| n == t.1);
    let twins: Vec<u64> = page
        .borrow()
        .kin
        .twins
        .iter()
        .filter(is)
        .map(|t| t.2)
        .collect();
    if twins.is_empty()
        && member == "observe"
        && let Some(there) = there
    {
        let twin = twin_of(ctx, page, own, interface, there)?;
        page.borrow_mut()
            .kin
            .twins
            .push((own, there, boa::keep(ctx, &twin)?));
        return call(ctx, &twin, member, args);
    }
    for id in twins {
        let twin = boa::kept_value(ctx, id)?;
        call(ctx, &twin, member, args)?;
    }
    Ok(())
}

fn call(ctx: &mut Context, on: &JsValue, member: &str, args: &[JsValue]) -> JsResult<()> {
    let f = match on.as_object() {
        Some(o) => o.get(JsString::from(member), ctx)?,
        None => return Ok(()),
    };
    if let Some(f) = f.as_object() {
        f.call(on, args, ctx)?;
    }
    Ok(())
}

fn twin_of(
    ctx: &mut Context,
    page: &This,
    own: Key,
    interface: &'static str,
    there: u32,
) -> JsResult<JsValue> {
    let callback = page.borrow().things.callback_of(own);
    let Some(callback) = callback else {
        return Ok(JsValue::undefined());
    };
    let callback = boa::kept_value(ctx, callback)?;
    let options = ObjectInitializer::new(ctx).build();
    if interface == "IntersectionObserver" {
        let own = boa::wrap::<Page, host::IntersectionObserver>(ctx, interface, from_key(own))?;
        for (from, to) in [("thresholds", "threshold"), ("rootMargin", "rootMargin")] {
            let v = boa::member(ctx, &own, from)?;
            options.set(JsString::from(to), v, false, ctx)?;
        }
    }
    let make = boa::global_of(there).map(|w| w.get(JsString::from(interface), ctx));
    let make = make.transpose()?.and_then(|m| m.as_object());
    match make {
        Some(m) => Ok(m.construct(&[callback, options.into()], None, ctx)?.into()),
        None => Ok(JsValue::undefined()),
    }
}

fn event_in(ctx: &mut Context, from: (&This, &boa::Glue), to: &This, which: Key) -> JsResult<Key> {
    let (from, glue) = from;
    let Some(Thing::Event(mut event)) = from.borrow_mut().things.remove(which) else {
        return Err(boa::host_error(ctx, rt::HostError::Stale));
    };
    for (_, value) in &mut event.members {
        match value {
            rt::ScriptValue::Object(o) => o.0 = boa::move_kept(ctx, glue, o.0)?,
            // What it is about there is nothing here.
            rt::ScriptValue::Platform(..) => *value = rt::ScriptValue::Null,
            _ => {}
        }
    }
    let new = to.borrow_mut().things.add(Thing::Event(event));
    boa::move_objects(ctx, glue, |index, generation| {
        (index == which.0 && generation == which.1.get()).then_some((new.0, new.1.get()))
    })?;
    Ok(new)
}

impl crate::Host {
    /// The number by which other pages of the thread know the scripts of this one.
    #[must_use]
    pub fn number(&self) -> u32 {
        self.page().map_or(0, |p| p.borrow().kin.number)
    }

    /// What was written into the page is there, with all that it waited for: say so to the
    /// page around it, which knows of no other loading of this one.
    pub fn is_written(&mut self) {
        self.task((), tell_around);
    }

    /// Nothing is in this frame from now on.
    pub fn frame_is_empty(&mut self, frame: NodeId) {
        if let Some(p) = self.page() {
            p.borrow_mut().frame_is_empty(frame);
        }
    }

    /// This page has nothing in it and is all there: no script of its own could be told.
    /// `early` when another is on its way to where it is.
    pub fn is_blank(&mut self, early: bool) {
        if let Some(p) = self.page() {
            let mut p = p.borrow_mut();
            p.kin.is_early = early;
            p.reading = false;
            p.ready = host::DocumentReadyState::Complete;
        }
    }

    /// This page is in a window that a script of that one has opened, and is of its origin.
    /// `window` is the number of that window there, if that one is to know.
    pub fn is_opened_by(&mut self, by: u32, window: Option<u32>) {
        let Some(p) = self.page() else { return };
        let own = p.borrow().kin.number;
        p.borrow_mut().kin.opener = Some(by);
        let was = match (window, boa::host_numbered::<Page>(by)) {
            (Some(window), Some(by)) => by.borrow_mut().kin.opened.insert(window, own),
            _ => None,
        };
        boa::let_reach();
        self.goes_on_from(was);
    }

    /// These are in the frames of the pages around this one, by how far around those are.
    pub fn are_beside(&mut self, all: BTreeMap<u8, Vec<Beside>>) {
        if let Some(p) = self.page() {
            if !all.is_empty() {
                boa::let_reach();
            }
            p.borrow_mut().kin.beside = all;
        }
    }

    /// This page is in others, from the inside out: these are the numbers of those of its
    /// origin.
    /// `frame` is where it is in the first of them, if that is to know.
    pub fn is_within(&mut self, around: Vec<Option<u32>>, frame: Option<NodeId>) {
        let Some(p) = self.page() else { return };
        let number = p.borrow().kin.number;
        let first = around.first().copied().flatten();
        if around.iter().any(Option::is_some) {
            boa::let_reach();
        }
        let mut was = None;
        if let (Some(frame), Some(around)) = (frame, first.and_then(boa::host_numbered::<Page>)) {
            let kin = &mut around.borrow_mut().kin;
            was = kin.frames.insert(frame, number);
            was = was.filter(|_| kin.early.remove(&frame));
            kin.empty.remove(&frame);
        }
        p.borrow_mut().kin.around = around;
        self.goes_on_from(was);
    }

    /// The first page in a window has the window of the empty one that was there until it came,
    /// with all that the page which opened that has put on it (HTML, "create and initialize a
    /// Document object").
    fn goes_on_from(&mut self, was: Option<u32>) {
        if let Some(was) = was.filter(|n| boa::global_of(*n).is_some()) {
            self.task((), |ctx, page| goes_on(ctx, page, was));
        }
    }

    /// The pages around this one, itself first, as one in it has them.
    #[must_use]
    pub fn around(&self) -> Vec<Option<u32>> {
        self.page().map_or(Vec::new(), |p| {
            let p = p.borrow();
            let own = std::iter::once(Some(p.kin.number));
            own.chain(p.kin.around.iter().copied()).collect()
        })
    }
}

impl Kin {
    pub fn numbered(&mut self, number: u32) {
        self.number = number;
    }
}
