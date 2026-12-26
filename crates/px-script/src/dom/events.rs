//! Events: who listens, and the way an event takes (DOM, "dispatching events").

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use boa_engine::native_function::NativeFunction;
use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::{Context, JsError, JsNativeError, JsResult, JsString, JsValue, js_string};
use px_dom::NodeId;
use px_websec::storage::Store;

use super::host::{self, EventListener, EventTarget, rt};
use super::things::Thing;
use super::{H, Key, Kind, Page, R, boa, cast, key, on};

type Members = Vec<(&'static str, rt::ScriptValue)>;

pub(crate) struct Event {
    pub interface: &'static str,
    pub kind: String,
    pub members: Members,
    pub bubbles: bool,
    pub cancelable: bool,
    pub composed: bool,
    pub trusted: bool,
    pub target: Option<Key>,
    pub current: Option<Key>,
    pub phase: u16,
    pub stop: bool,
    pub stop_now: bool,
    pub canceled: bool,
    pub passive: bool,
    pub dispatching: bool,
    /// Made by `createEvent()` and not told yet what it is.
    pub blank: bool,
    pub at_ms: f64,
    pub path: Vec<Key>,
}

impl Event {
    pub fn new(interface: &'static str, kind: String, members: Members, at_ms: f64) -> Event {
        let says = |name: &str| {
            members
                .iter()
                .any(|m| m.0 == name && m.1 == rt::ScriptValue::Boolean(true))
        };
        Event {
            interface,
            kind,
            bubbles: says("bubbles"),
            cancelable: says("cancelable"),
            composed: says("composed"),
            members,
            trusted: false,
            target: None,
            current: None,
            phase: host::Event::NONE,
            stop: false,
            stop_now: false,
            canceled: false,
            passive: false,
            dispatching: false,
            blank: false,
            at_ms,
            path: Vec::new(),
        }
    }

    /// What else the event has to do with (`relatedTarget`).
    fn related(&self) -> Option<NodeId> {
        let found = self.members.iter().find(|m| m.0 == "relatedTarget")?;
        let rt::ScriptValue::Platform(index, generation, _) = found.1 else {
            return None;
        };
        (Kind::of(index)? == Kind::Node).then(|| super::node_id(index, generation))?
    }

    fn set_related(&mut self, to: Option<NodeId>) {
        let found = self.members.iter_mut().find(|m| m.0 == "relatedTarget");
        let Some((_, value)) = found else { return };
        *value = match to {
            Some(id) => value_of(&Member::Node(id)),
            None => rt::ScriptValue::Null,
        };
    }

    pub(super) fn cancel(&mut self) {
        if self.cancelable && !self.passive {
            self.canceled = true;
        }
    }
}

/// An event the browser makes.
#[derive(Clone, Debug, PartialEq)]
pub struct Fired {
    pub interface: &'static str,
    pub kind: String,
    pub bubbles: bool,
    pub cancelable: bool,
    pub members: Vec<(&'static str, Member)>,
}

/// A member of it.
#[derive(Clone, Debug, PartialEq)]
pub enum Member {
    Flag(bool),
    Number(f64),
    Text(String),
    Node(NodeId),
    Storage(Store),
    /// One of the page's things, and what it is.
    Of(Key, &'static str),
    /// What the reader pastes.
    Pasted(String),
    Nothing,
}

impl Fired {
    /// One that does not bubble and cannot be stopped.
    #[must_use]
    pub fn plain(kind: &str) -> Fired {
        Fired {
            interface: "Event",
            kind: kind.to_owned(),
            bubbles: false,
            cancelable: false,
            members: Vec::new(),
        }
    }

    /// One that bubbles, and that a page may answer for itself.
    #[must_use]
    pub fn of(interface: &'static str, kind: &str) -> Fired {
        Fired {
            interface,
            bubbles: true,
            cancelable: true,
            ..Fired::plain(kind)
        }
    }

    #[must_use]
    pub fn with(mut self, name: &'static str, member: Member) -> Fired {
        self.members.push((name, member));
        self
    }
}

/// What an event handler attribute holds.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Handler {
    Function(u64),
    /// What the content attribute says: of the element itself, or for the window of this one.
    Text(Option<NodeId>, String),
    /// Script took it away. Without one of these it is what the content attribute said when
    /// the page was read.
    Nothing,
}

#[derive(Clone, Debug, PartialEq)]
enum Callee {
    Callback(u64),
    /// The event handler for its type, whatever it is when the event comes.
    Handler,
}

#[derive(Clone, Debug)]
struct Listener {
    id: u64,
    kind: String,
    callee: Callee,
    capture: bool,
    once: bool,
    passive: Option<bool>,
}

impl Listener {
    fn handler(event: &str) -> Listener {
        Listener {
            id: 0,
            kind: kind_of(event).to_owned(),
            callee: Callee::Handler,
            capture: false,
            once: false,
            passive: None,
        }
    }
}

/// Who listens to what.
#[derive(Default)]
pub(crate) struct Listening {
    next: u64,
    by: HashMap<Key, Vec<Listener>>,
    handlers: HashMap<(Key, String), Handler>,
    /// An error is being reported, and one in that is not reported again.
    reporting: bool,
    /// The address of a script that could not be read, until that is reported.
    pub unread: Option<String>,
    /// Those of scripts of other sites that keep what is wrong with them to themselves.
    pub strangers: HashSet<String>,
}

/// Those who listen to something that goes to another page.
pub(crate) struct Moved {
    all: Vec<Listener>,
    handlers: Vec<(String, Handler)>,
}

/// The interfaces of what a reader does, which is told out of a shadow tree too.
const OF_THE_READER: &[&str] = &[
    "ClipboardEvent",
    "CompositionEvent",
    "DragEvent",
    "FocusEvent",
    "InputEvent",
    "KeyboardEvent",
    "MouseEvent",
    "PointerEvent",
    "UIEvent",
    "WheelEvent",
];

/// What the reader does to scroll.
const SCROLLING: &[&str] = &["touchstart", "touchmove", "wheel", "mousewheel"];

/// Event handlers of `<body>` that are the window's (HTML, "`body` element").
const OF_THE_WINDOW: &[&str] = &[
    "blur",
    "error",
    "focus",
    "load",
    "resize",
    "scroll",
    "afterprint",
    "beforeprint",
    "beforeunload",
    "hashchange",
    "languagechange",
    "message",
    "messageerror",
    "offline",
    "online",
    "pagehide",
    "pageshow",
    "popstate",
    "rejectionhandled",
    "storage",
    "unhandledrejection",
    "unload",
];

/// Events that had another name while they were new, and the name of the handler for that
/// (DOM, "inner invoke"; Compatibility Standard).
const RENAMED: &[(&str, &str, &str)] = &[
    ("animationend", "webkitAnimationEnd", "webkitanimationend"),
    (
        "animationiteration",
        "webkitAnimationIteration",
        "webkitanimationiteration",
    ),
    (
        "animationstart",
        "webkitAnimationStart",
        "webkitanimationstart",
    ),
    (
        "transitionend",
        "webkitTransitionEnd",
        "webkittransitionend",
    ),
];

/// The event that a handler of this name is for.
fn kind_of(handler: &str) -> &str {
    let old = RENAMED.iter().find(|r| r.2 == handler);
    old.map_or(handler, |r| r.1)
}

/// The name of the handler for an event.
fn handler_for(kind: &str) -> &str {
    let old = RENAMED.iter().find(|r| r.1 == kind);
    old.map_or(kind, |r| r.2)
}

/// What an event was called when it was new.
fn old_name(kind: &str) -> Option<&'static str> {
    RENAMED.iter().find(|r| r.0 == kind).map(|r| r.1)
}

impl Listening {
    fn add(&mut self, at: Key, mut listener: Listener) {
        self.next += 1;
        listener.id = self.next;
        self.by.entry(at).or_default().push(listener);
    }

    /// What was taken away gives up its place among the listeners.
    pub fn set_handler(&mut self, at: Key, event: &str, handler: Handler) {
        if handler == Handler::Nothing {
            let all = self.by.entry(at).or_default();
            all.retain(|l| l.callee != Callee::Handler || l.kind != kind_of(event));
        } else {
            self.listen_with_handler(at, event);
        }
        self.handlers.insert((at, event.to_owned()), handler);
    }

    /// Everybody who listens to `at`, who does so no longer.
    pub fn take(&mut self, at: Key) -> Moved {
        let all = self.by.remove(&at).unwrap_or_default();
        let ours = self.handlers.extract_if(|(k, _), _| *k == at);
        let handlers = ours.map(|((_, event), h)| (event, h)).collect();
        Moved { all, handlers }
    }

    /// They listen to this from here on. `renew` gives the numbers that values have here.
    pub fn have(
        &mut self,
        at: Key,
        moved: Moved,
        mut renew: impl FnMut(u64) -> JsResult<u64>,
    ) -> JsResult<()> {
        for mut l in moved.all {
            if let Callee::Callback(id) = &mut l.callee {
                *id = renew(*id)?;
            }
            self.add(at, l);
        }
        for (event, mut h) in moved.handlers {
            if let Handler::Function(id) = &mut h {
                *id = renew(*id)?;
            }
            self.handlers.insert((at, event), h);
        }
        Ok(())
    }

    /// Its place among the listeners is that of the first time there was one.
    fn listen_with_handler(&mut self, at: Key, event: &str) {
        let known = self.by.get(&at).is_some_and(|l| {
            l.iter()
                .any(|l| l.callee == Callee::Handler && l.kind == kind_of(event))
        });
        if !known {
            self.add(at, Listener::handler(event));
        }
    }

    /// Whether anybody listens to it.
    pub fn has_any(&self, at: Key) -> bool {
        self.by.get(&at).is_some_and(|l| !l.is_empty())
    }

    /// Nothing is told of anything any more.
    pub fn forget(&mut self, at: Key) {
        self.by.remove(&at);
        self.handlers.retain(|(k, _), _| *k != at);
    }

    pub fn forget_all(&mut self, gone: &dyn Fn(&Key) -> bool) {
        self.by.retain(|k, _| !gone(k));
        self.handlers.retain(|(k, _), _| !gone(k));
    }

    pub fn held(&self, held: &mut dyn FnMut(u64)) {
        self.held_by(&mut |_, id| held(id));
    }

    /// What is held for whom.
    pub fn held_by(&self, held: &mut dyn FnMut(Key, u64)) {
        for (k, all) in &self.by {
            for l in all {
                if let Callee::Callback(id) = l.callee {
                    held(*k, id);
                }
            }
        }
        for ((k, _), h) in &self.handlers {
            if let Handler::Function(id) = h {
                held(*k, *id);
            }
        }
    }
}

impl Page {
    pub fn event<T>(&mut self, h: H<T>) -> R<&mut Event> {
        match self.things.get_mut(key(h)) {
            Some(Thing::Event(e)) => Ok(e),
            _ => Err(rt::HostError::Stale),
        }
    }

    /// The body, or the frameset in its place.
    pub fn is_body(&self, at: Key) -> bool {
        let Ok(id) = self.node::<EventTarget>(rt::Handle::new(at.0, at.1)) else {
            return false;
        };
        self.is_html(id, "body") || self.is_html(id, "frameset")
    }

    /// Where a handler that is set on `at` belongs: some of the body's are the window's.
    pub fn home(&self, at: Key, event: &str) -> Key {
        if OF_THE_WINDOW.contains(&event) && self.is_body(at) {
            return key::<EventTarget>(Kind::Window.only());
        }
        at
    }

    /// A content attribute like `onclick` has changed: it is what counts again.
    pub fn handler_attribute(&mut self, id: NodeId, name: &str) {
        let Some(event) = name.strip_prefix("on") else {
            return;
        };
        let at = self.home(Page::target_of(id), event);
        let handler = match self.attribute_of(id, name) {
            Some(text) => Handler::Text((at != Page::target_of(id)).then_some(id), text),
            None => Handler::Nothing,
        };
        self.events.set_handler(at, event, handler);
    }

    /// The element whose attributes are the handlers of a target, and the text of that for
    /// this event.
    fn handler_text(&self, at: Key, event: &str) -> Option<(NodeId, String)> {
        let id = if Kind::of(at.0) == Some(Kind::Window) {
            if !OF_THE_WINDOW.contains(&event) {
                return None;
            }
            self.body_element()?
        } else {
            self.node::<EventTarget>(rt::Handle::new(at.0, at.1)).ok()?
        };
        Some((id, self.attribute_of(id, &format!("on{event}"))?))
    }

    /// Those who listen here.
    fn listeners(&self, at: Key, kind: &str) -> Vec<Listener> {
        let all = self.events.by.get(&at).map(Vec::as_slice);
        let mut all: Vec<Listener> = all
            .unwrap_or_default()
            .iter()
            .filter(|l| l.kind == kind)
            .cloned()
            .collect();
        // An attribute that was there when the page was read has not been put down.
        if !all.iter().any(|l| l.callee == Callee::Handler)
            && self.handler_text(at, handler_for(kind)).is_some()
        {
            all.insert(0, Listener::handler(handler_for(kind)));
        }
        all
    }

    /// Whether a listener cannot answer for its event (DOM, "default passive value"). Pages
    /// that listen to how the reader scrolls on the whole page mostly only want to know.
    fn is_passive(&self, at: Key, l: &Listener) -> bool {
        l.passive.unwrap_or_else(|| {
            SCROLLING.contains(&l.kind.as_str())
                && match Kind::of(at.0) {
                    Some(Kind::Window) => true,
                    _ => self
                        .node::<EventTarget>(rt::Handle::new(at.0, at.1))
                        .is_ok_and(|id| self.is_the_page(id)),
                }
        })
    }

    /// The document, or the elements that stand for all of it.
    fn is_the_page(&self, id: NodeId) -> bool {
        let arena = self.arena.borrow();
        let top = arena.get(id).and_then(px_dom::Node::parent);
        id == arena.document()
            || top == Some(arena.document()) && arena.get(id).is_some_and(|n| n.is_html("html"))
            || self.body_element() == Some(id)
    }

    /// Whether some listener may answer for an event of this kind, wherever it is.
    pub fn may_stop(&self, kind: &str) -> bool {
        let all = self.events.by.iter();
        let mut all = all.flat_map(|(at, l)| l.iter().map(move |l| (at, l)));
        all.any(|(at, l)| l.kind == kind && !self.is_passive(*at, l))
    }

    /// Whether anybody would hear an event.
    pub fn heard(&self, at: Key, kind: &str) -> bool {
        self.path_from(at, kind, true, None).into_iter().any(|k| {
            let old = old_name(kind);
            !self.listeners(k.at, kind).is_empty()
                || old.is_some_and(|o| !self.listeners(k.at, o).is_empty())
        })
    }
}

fn flatten(options: &host::EventListenerOptionsOrBoolean) -> bool {
    match options {
        host::EventListenerOptionsOrBoolean::EventListenerOptions(o) => o.capture,
        host::EventListenerOptionsOrBoolean::Boolean(b) => *b,
    }
}

impl host::EventTargetHost for Page {
    fn construct(&mut self) -> R<H<EventTarget>> {
        let (i, g) = self.things.add(Thing::Target);
        Ok(rt::Handle::new(i, g))
    }

    fn add_event_listener(
        &mut self,
        this: H<EventTarget>,
        kind: String,
        callback: Option<rt::Callback<EventListener>>,
        options: host::AddEventListenerOptionsOrBoolean,
    ) -> R<()> {
        let Some(callback) = callback else {
            return Ok(());
        };
        let (capture, once, passive, signal) = match options {
            host::AddEventListenerOptionsOrBoolean::Boolean(capture) => {
                (capture, false, None, None)
            }
            host::AddEventListenerOptionsOrBoolean::AddEventListenerOptions(o) => {
                (o.parent.capture, o.once, o.passive, o.signal)
            }
        };
        let (at, callee) = (key(this), Callee::Callback(callback.id));
        let same = |l: &Listener| l.kind == kind && l.callee == callee && l.capture == capture;
        if self.events.by.get(&at).is_some_and(|l| l.iter().any(same)) {
            return Ok(());
        }
        if let Some(signal) = signal {
            if let Some(Thing::Signal { aborted: true, .. }) = self.things.get(key(signal)) {
                return Ok(());
            }
            self.events
                .on_abort(key(signal), at, &kind, callback.id, capture);
        }
        self.events.add(
            at,
            Listener {
                id: 0,
                kind,
                callee,
                capture,
                once,
                passive,
            },
        );
        Ok(())
    }

    fn remove_event_listener(
        &mut self,
        this: H<EventTarget>,
        kind: String,
        callback: Option<rt::Callback<EventListener>>,
        options: host::EventListenerOptionsOrBoolean,
    ) -> R<()> {
        if let Some(callback) = callback {
            let capture = flatten(&options);
            self.events
                .drop_callback(key(this), &kind, callback.id, capture);
        }
        Ok(())
    }
}

/// What to do when a signal says stop.
#[derive(Clone, Debug)]
pub(crate) struct OnAbort {
    signal: Key,
    at: Key,
    kind: String,
    callback: u64,
    capture: bool,
}

thread_local! {
    /// Listeners that go when a signal says so. There are few, and none in most pages.
    static ON_ABORT: RefCell<Vec<OnAbort>> = const { RefCell::new(Vec::new()) };
}

impl Listening {
    fn drop_callback(&mut self, at: Key, kind: &str, callback: u64, capture: bool) {
        if let Some(l) = self.by.get_mut(&at) {
            l.retain(|l| {
                l.kind != kind || l.callee != Callee::Callback(callback) || l.capture != capture
            });
        }
    }

    fn on_abort(&mut self, signal: Key, at: Key, kind: &str, callback: u64, capture: bool) {
        let entry = OnAbort {
            signal,
            at,
            kind: kind.to_owned(),
            callback,
            capture,
        };
        ON_ABORT.with(|a| a.borrow_mut().push(entry));
    }

    fn aborted(&mut self, signal: Key) {
        let gone: Vec<OnAbort> = ON_ABORT.with(|a| {
            let mut all = a.borrow_mut();
            let (gone, left) = all.drain(..).partition(|e| e.signal == signal);
            *all = left;
            gone
        });
        for e in gone {
            self.drop_callback(e.at, &e.kind, e.callback, e.capture);
        }
    }
}

/// Make an event of the browser's own and dispatch it. Returns whether the page left it to
/// the browser to do what it does.
pub(crate) fn fire(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    at: Key,
    fired: &Fired,
    from_script: bool,
) -> JsResult<bool> {
    let presses = ["pointerdown", "mousedown", "pointerup", "keydown", "click"];
    if !from_script && OF_THE_READER.contains(&fired.interface) && presses.contains(&&*fired.kind) {
        page.borrow_mut().note_press();
    }
    // Nobody would hear it.
    if !page.borrow().heard(at, &fired.kind) {
        return Ok(true);
    }
    let event = make(page, fired);
    let done = dispatch(ctx, page, at, event, from_script);
    if matches!(fired.interface, "ClipboardEvent" | "InputEvent") {
        page.borrow_mut().put_away(event);
    }
    done
}

/// Make one of the browser's own events.
pub(crate) fn make(page: &Rc<RefCell<Page>>, fired: &Fired) -> Key {
    let mut p = page.borrow_mut();
    let members = fired
        .members
        .iter()
        .map(|(name, m)| match m {
            Member::Pasted(text) => (*name, p.pasted(text)),
            m => (*name, value_of(m)),
        })
        .collect();
    let at_ms = (p.now_ms)();
    let mut event = Event::new(fired.interface, fired.kind.clone(), members, at_ms);
    event.trusted = true;
    event.bubbles = fired.bubbles;
    event.cancelable = fired.cancelable;
    event.composed = OF_THE_READER.contains(&fired.interface) && fired.kind != "scroll";
    p.things.add(Thing::Event(Box::new(event)))
}

fn value_of(m: &Member) -> rt::ScriptValue {
    match m {
        Member::Flag(b) => rt::ScriptValue::Boolean(*b),
        Member::Number(n) => rt::ScriptValue::Number(*n),
        Member::Text(t) => rt::ScriptValue::String(t.clone()),
        Member::Pasted(_) | Member::Nothing => rt::ScriptValue::Null,
        Member::Of((i, g), name) => rt::ScriptValue::Platform(*i, *g, name),
        Member::Storage(store) => {
            let kind = match store {
                Store::Tab => Kind::TabStore,
                Store::Site => Kind::SiteStore,
            };
            let (i, g) = key::<host::Storage>(kind.only());
            rt::ScriptValue::Platform(i, g, "Storage")
        }
        Member::Node(id) => {
            let (i, g) = key::<EventTarget>(on(*id));
            rt::ScriptValue::Platform(i, g, "EventTarget")
        }
    }
}

/// Send an event on its way. Returns whether nobody stopped what it stands for.
///
/// `from_script` when script is running already: then what it put off for later stays
/// for later, and otherwise it is done after each listener.
pub(crate) fn dispatch(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    at: Key,
    event: Key,
    from_script: bool,
) -> JsResult<bool> {
    let handle: H<host::Event> = rt::Handle::new(event.0, event.1);
    let object = boa::wrap::<Page, _>(ctx, "Event", handle)?;
    let path = {
        let mut p = page.borrow_mut();
        let kind = p.event(handle).map(|e| e.kind.clone()).unwrap_or_default();
        let composed = p.event(handle).is_ok_and(|e| e.composed);
        let related = p.event(handle).ok().and_then(|e| e.related());
        let path = p.path_from(at, &kind, composed, related);
        if let Ok(e) = p.event(handle) {
            e.dispatching = true;
            e.target = Some(at);
            e.path = path.iter().map(|s| s.at).collect();
        }
        path
    };
    // Whoever still has the event afterwards is told of nothing in a shadow tree.
    let inside = path.last().is_none_or(|s| {
        let p = page.borrow();
        p.is_under_shadow(s.target)
            || s.related
                .is_some_and(|r| p.is_under_shadow(Page::target_of(r)))
    });
    let bubbles = page.borrow_mut().event(handle).is_ok_and(|e| e.bubbles);
    // HTML's "legacy target override flag": the window is told, and it is about the document.
    let of_document = {
        let mut p = page.borrow_mut();
        let document = Page::target_of(p.document_node());
        let at_window = at == key::<EventTarget>(Kind::Window.only());
        let is = |e: &mut Event| {
            let kinds = ["load", "pageshow", "pagehide", "unload"];
            e.trusted && kinds.contains(&&*e.kind)
        };
        (at_window && p.event(handle).is_ok_and(is)).then_some(document)
    };
    let way_down = path.iter().rev().map(|s| (*s, true));
    let way_up = path.iter().filter(|s| bubbles || s.is_target());
    for (step, capture) in way_down.chain(way_up.map(|s| (*s, false))) {
        if let Ok(e) = page.borrow_mut().event(handle) {
            if e.stop {
                break;
            }
            e.target = Some(of_document.unwrap_or(step.target));
            e.set_related(step.related);
        }
        let mut tell = || {
            invoke(
                ctx,
                page,
                step.at,
                handle,
                &object,
                capture,
                step.is_target(),
                from_script,
            )
        };
        if tell()? {
            continue;
        }
        // Whoever only listens to the name from when it was new is told by that.
        let rename = |to: &str| match page.borrow_mut().event(handle) {
            Ok(e) if e.trusted => Some(std::mem::replace(&mut e.kind, to.to_owned())),
            _ => None,
        };
        let kind = page.borrow_mut().event(handle).map(|e| e.kind.clone());
        if let Some(old) = kind.ok().and_then(|k| old_name(&k))
            && let Some(now) = rename(old)
        {
            let told = tell();
            rename(&now);
            told?;
        }
    }
    let mut p = page.borrow_mut();
    let Ok(e) = p.event(handle) else {
        return Ok(true);
    };
    if inside {
        e.target = None;
        e.set_related(None);
    }
    e.dispatching = false;
    e.phase = host::Event::NONE;
    e.current = None;
    e.stop = false;
    e.stop_now = false;
    e.path.clear();
    Ok(!e.canceled)
}

#[allow(
    clippy::too_many_arguments,
    reason = "the parts of one step of dispatch"
)]
/// Tell those who listen here. Returns whether there was anybody.
fn invoke(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    here: Key,
    event: H<host::Event>,
    object: &JsValue,
    capture: bool,
    at_target: bool,
    from_script: bool,
) -> JsResult<bool> {
    let listeners: Vec<Listener> = {
        let mut p = page.borrow_mut();
        let Ok(e) = p.event(event) else {
            return Ok(false);
        };
        let kind = e.kind.clone();
        e.current = Some(here);
        e.phase = match (at_target, capture) {
            (true, _) => host::Event::AT_TARGET,
            (false, true) => host::Event::CAPTURING_PHASE,
            (false, false) => host::Event::BUBBLING_PHASE,
        };
        let mut all = p.listeners(here, &kind);
        all.retain(|l| l.capture == capture);
        all
    };
    if listeners.is_empty() {
        return Ok(false);
    }
    let this = wrap_target(ctx, here)?;
    for l in listeners {
        {
            let mut p = page.borrow_mut();
            let passive = p.is_passive(here, &l);
            // One before it may have taken it away. A handler is asked for as it is.
            if l.id != 0 {
                let all = p.events.by.get_mut(&here);
                let Some(all) = all.filter(|a| a.iter().any(|x| x.id == l.id)) else {
                    continue;
                };
                if l.once {
                    all.retain(|x| x.id != l.id);
                }
            }
            if let Ok(e) = p.event(event) {
                e.passive = passive;
            }
        }
        // Not in a shadow tree, which is nobody's business outside.
        let before = {
            let mut p = page.borrow_mut();
            let hidden = p.is_under_shadow(here);
            let now = (!hidden).then(|| key(event));
            std::mem::replace(&mut p.telling, now)
        };
        let result = match l.callee {
            Callee::Callback(id) => {
                let f = boa::kept_value(ctx, id)?;
                call_listener(ctx, &f, &this, object)
            }
            Callee::Handler => call_handler(ctx, page, here, &l.kind, event, &this, object),
        };
        page.borrow_mut().telling = before;
        if let Err(error) = result {
            page.borrow_mut().threw = true;
            crate::runtime::caught(ctx, page, error);
        }
        let done = {
            let mut p = page.borrow_mut();
            p.event(event).is_ok_and(|e| {
                e.passive = false;
                e.stop_now
            })
        };
        if !from_script {
            crate::runtime::checkpoint(ctx, page);
        }
        if done {
            break;
        }
    }
    Ok(true)
}

pub(crate) fn wrap_target(ctx: &mut Context, at: Key) -> JsResult<JsValue> {
    boa::wrap::<Page, EventTarget>(ctx, "EventTarget", rt::Handle::new(at.0, at.1))
}

/// A listener is a function, or an object with a `handleEvent`.
fn call_listener(
    ctx: &mut Context,
    f: &JsValue,
    this: &JsValue,
    event: &JsValue,
) -> JsResult<JsValue> {
    let Some(o) = f.as_object() else {
        return Ok(JsValue::undefined());
    };
    if o.is_callable() {
        return o.call(this, std::slice::from_ref(event), ctx);
    }
    let method = o.get(js_string!("handleEvent"), ctx)?;
    match method.as_object().filter(JsObject::is_callable) {
        Some(m) => m.call(f, std::slice::from_ref(event), ctx),
        None => Err(JsNativeError::typ()
            .with_message("the listener has no handleEvent")
            .into()),
    }
}

/// The event handler of something (HTML, "getting the current value of the event
/// handler"): text is made into a function the first time it is needed.
pub(crate) fn handler_of(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    at: Key,
    event: &str,
) -> JsResult<JsValue> {
    let (slot, handler, text) = {
        let p = page.borrow();
        let slot = (p.home(at, event), event.to_owned());
        let handler = p.events.handlers.get(&slot).cloned();
        let text = match &handler {
            Some(Handler::Text(id, text)) => {
                let own = || p.node(H::<EventTarget>::new(slot.0.0, slot.0.1)).ok();
                let of = id.filter(|id| p.arena.borrow().contains(*id)).or_else(own);
                of.map(|id| (id, text.clone()))
            }
            Some(_) => None,
            None => p.handler_text(slot.0, event),
        };
        (slot, handler, text)
    };
    let (element, text) = match (handler, text) {
        (Some(Handler::Function(id)), _) => return boa::kept_value(ctx, id),
        (_, Some(found)) => found,
        (_, None) => return Ok(JsValue::null()),
    };
    // In a document that is in no window nothing runs.
    let is_seen = {
        let p = page.borrow();
        p.document_of(element) == p.document_node()
    };
    if !is_seen {
        return Ok(JsValue::null());
    }
    let made = if page.borrow_mut().outside.allows_handler(&text) {
        compile(ctx, page, element, slot.0, event, &text)
    } else {
        Ok(JsValue::null())
    };
    let kept = match &made {
        Ok(f) if !f.is_null() => Handler::Function(boa::keep(ctx, f)?),
        _ => Handler::Nothing,
    };
    page.borrow_mut().events.handlers.insert(slot, kept);
    made.or_else(|error| {
        crate::runtime::caught(ctx, page, error);
        Ok(JsValue::null())
    })
}

/// Make a function of the text of a handler attribute. What it names is looked for in the
/// element, its form and the document before it is in the page.
fn compile(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    element: NodeId,
    at: Key,
    event: &str,
    text: &str,
) -> JsResult<JsValue> {
    let scopes = {
        let p = page.borrow();
        let document = p.document_of(element);
        let form = p.form_of(element).filter(|_| p.can_have_form(element));
        [Some(document), form, Some(element)]
    };
    let empty = JsValue::from(JsObject::with_null_proto());
    let mut given = Vec::new();
    for s in scopes {
        given.push(match s {
            Some(id) => wrap_target(ctx, key::<EventTarget>(on(id)))?,
            None => empty.clone(),
        });
    }
    let names = if event == "error" && Kind::of(at.0) == Some(Kind::Window) {
        "event, source, lineno, colno, error"
    } else {
        "event"
    };
    let body = format!(
        "with (a) {{ with (b) {{ with (c) {{ return function on{event}({names}) {{\n{text}\n}}; }} }} }}"
    );
    let maker = ctx.intrinsics().constructors().function().constructor();
    let text = |s: &str| JsValue::from(JsString::from(s));
    let outer = maker.call(
        &JsValue::undefined(),
        &[text("a"), text("b"), text("c"), text(&body)],
        ctx,
    )?;
    match outer.as_object() {
        Some(o) => o.call(&JsValue::undefined(), &given, ctx),
        None => Ok(JsValue::null()),
    }
}

/// HTML, "the event handler processing algorithm".
fn call_handler(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    here: Key,
    kind: &str,
    event: H<host::Event>,
    this: &JsValue,
    object: &JsValue,
) -> JsResult<JsValue> {
    let f = handler_of(ctx, page, here, handler_for(kind))?;
    let Some(f) = f.as_object().filter(JsObject::is_callable) else {
        return Ok(JsValue::undefined());
    };
    let of_error = kind == "error" && Kind::of(here.0) == Some(Kind::Window);
    let members = match page.borrow_mut().event(event) {
        Ok(e) if of_error && e.interface == "ErrorEvent" => Some(e.members.clone()),
        _ => None,
    };
    let of_error = members.is_some();
    let args = if let Some(members) = members {
        let mut args = Vec::new();
        for name in ["message", "filename", "lineno", "colno", "error"] {
            let v = members.iter().find(|m| m.0 == name).map(|m| m.1.clone());
            args.push(boa::script_value(
                ctx,
                v.unwrap_or(rt::ScriptValue::Undefined),
            )?);
        }
        args
    } else {
        vec![object.clone()]
    };
    let answer = f.call(this, &args, ctx)?;
    let stops = if of_error {
        answer.as_boolean() == Some(true)
    } else if kind == "beforeunload" {
        !answer.is_null_or_undefined()
    } else {
        answer.as_boolean() == Some(false)
    };
    if stops && let Ok(e) = page.borrow_mut().event(event) {
        e.cancel();
    }
    Ok(JsValue::undefined())
}

/// Where an error came from, by what the engine says of it: the address of the script, and the
/// line and the column in it.
fn place_of(said: &str) -> Option<(&str, u32, u32)> {
    said.lines().find_map(|line| {
        // What is the engine's own has no address.
        let (_, at) = line.strip_prefix("    at ")?.split_once(" (")?;
        let (at, column) = at.strip_suffix(')')?.rsplit_once(':')?;
        let (at, line) = at.rsplit_once(':')?;
        Some((at, line.parse().ok()?, column.parse().ok()?))
    })
}

/// The line and the column that a script could not be read at.
fn unread_at(said: &str) -> Option<(u32, u32)> {
    let (_, at) = said.lines().next()?.rsplit_once(" at line ")?;
    let (line, column) = at.split_once(", col ")?;
    Some((line.parse().ok()?, column.parse().ok()?))
}

/// Tell the page of an error nobody caught (HTML, "report an exception"), of which the engine
/// has said so much. Returns whether the page dealt with it.
pub(crate) fn report(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    mut error: JsValue,
    said: Option<&str>,
) -> bool {
    if std::mem::replace(&mut page.borrow_mut().events.reporting, true) {
        return false;
    }
    let unread = page.borrow_mut().events.unread.take();
    let place = said.and_then(place_of);
    let (mut at, mut line, mut column) = match (place, &unread) {
        (Some((at, line, column)), _) => (at.to_owned(), line, column),
        (None, at) => {
            let (line, column) = said.and_then(unread_at).unwrap_or((0, 0));
            (at.clone().unwrap_or_default(), line, column)
        }
    };
    let is_a_strangers = page.borrow().events.strangers.contains(&at);
    let mut message = match error.as_object() {
        Some(o) => {
            let mut part = |name: &'static str| {
                let v = o.get(JsString::from(name), ctx).ok()?;
                let v = v.as_string()?;
                Some(v.to_std_string_lossy())
            };
            match (part("name"), part("message")) {
                (None, None) => "Uncaught [object Object]".to_owned(),
                (name, message) => format!(
                    "Uncaught {}: {}",
                    name.unwrap_or_else(|| "Error".to_owned()),
                    message.unwrap_or_default()
                ),
            }
        }
        None => match error.as_string() {
            Some(s) => format!("Uncaught {}", s.to_std_string_lossy()),
            None => format!("Uncaught {}", error.display()),
        },
    };
    let told = message.clone();
    if is_a_strangers {
        // What is wrong with it says what is in it.
        (message, at) = ("Script error.".to_owned(), String::new());
        (line, column) = (0, 0);
        error = JsValue::null();
    } else if !at.contains(':') {
        // What was made of a text is the page's.
        at = page.borrow().without_fragment();
    }
    let kept = boa::keep(ctx, &error).map(|id| rt::ScriptValue::Object(rt::ObjectHandle(id)));
    let event = {
        let mut p = page.borrow_mut();
        let members = vec![
            ("message", rt::ScriptValue::String(message)),
            ("filename", rt::ScriptValue::String(at)),
            ("lineno", rt::ScriptValue::Number(f64::from(line))),
            ("colno", rt::ScriptValue::Number(f64::from(column))),
            ("error", kept.unwrap_or(rt::ScriptValue::Null)),
        ];
        let at_ms = (p.now_ms)();
        let mut e = Event::new("ErrorEvent", "error".to_owned(), members, at_ms);
        e.cancelable = true;
        e.trusted = true;
        p.things.add(Thing::Event(Box::new(e)))
    };
    let at = key::<EventTarget>(Kind::Window.only());
    let left = dispatch(ctx, page, at, event, true).unwrap_or(true);
    page.borrow_mut().events.reporting = false;
    if left {
        super::worker::tell_of_error(page, &told);
    }
    !left
}

/// `controller.abort()`.
pub(crate) fn abort(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<host::AbortController>,
    reason: JsValue,
) -> JsResult<()> {
    let signal = match page.borrow().things.get(key(this)) {
        Some(Thing::Controller { signal }) => *signal,
        _ => return Ok(()),
    };
    signal_abort(ctx, page, signal, reason)
}

/// `AbortSignal.abort()`.
pub(crate) fn aborted(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    reason: JsValue,
) -> JsResult<H<host::AbortSignal>> {
    let signal = page.borrow_mut().new_signal();
    signal_abort(ctx, page, signal, reason)?;
    Ok(super::from_key(signal))
}

/// `AbortSignal.timeout()`.
pub(crate) fn abort_after(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    delay_ms: u64,
) -> H<host::AbortSignal> {
    let signal = page.borrow_mut().new_signal();
    let f = NativeFunction::from_copy_closure(move |_, _, ctx| {
        let page = boa::host_of::<Page>(ctx)?;
        let reason = boa::dom_exception(ctx, "TimeoutError", "the time is over");
        let reason = reason.into_opaque(ctx)?;
        signal_abort(ctx, &page, signal, reason)?;
        Ok(JsValue::undefined())
    });
    let f = FunctionObjectBuilder::new(ctx.realm(), f).build();
    crate::runtime::after(page, delay_ms, f.into());
    super::from_key(signal)
}

/// `signal.throwIfAborted()`.
pub(crate) fn throw_if_aborted(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<host::AbortSignal>,
) -> JsResult<()> {
    let reason = match page.borrow().things.get(key(this)) {
        Some(Thing::Signal {
            aborted: true,
            reason,
        }) => reason.clone(),
        _ => return Ok(()),
    };
    Err(JsError::from_opaque(boa::script_value(ctx, reason)?))
}

impl Page {
    pub fn new_signal(&mut self) -> Key {
        self.things.add(Thing::Signal {
            aborted: false,
            reason: rt::ScriptValue::Undefined,
        })
    }
}

/// DOM, "signal abort".
pub(crate) fn signal_abort(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    signal: Key,
    reason: JsValue,
) -> JsResult<()> {
    let reason = if reason.is_undefined() {
        let e = boa::dom_exception(ctx, "AbortError", "it was aborted");
        e.into_opaque(ctx)?
    } else {
        reason
    };
    let kept = rt::ScriptValue::Object(rt::ObjectHandle(boa::keep(ctx, &reason)?));
    {
        let mut p = page.borrow_mut();
        let Some(Thing::Signal { aborted, reason }) = p.things.get_mut(signal) else {
            return Ok(());
        };
        if std::mem::replace(aborted, true) {
            return Ok(());
        }
        *reason = kept;
        p.events.aborted(signal);
    }
    super::fetch::aborted(ctx, page, signal, &reason)?;
    super::locks::aborted(ctx, page, signal, &reason)?;
    fire(ctx, page, signal, &Fired::plain("abort"), true)?;
    let followers = page.borrow_mut().followers.remove(&signal);
    for f in followers.unwrap_or_default() {
        signal_abort(ctx, page, f, reason.clone())?;
    }
    Ok(())
}

impl host::AbortControllerHost for Page {
    fn construct(&mut self) -> R<H<host::AbortController>> {
        let signal = self.new_signal();
        let (i, g) = self.things.add(Thing::Controller { signal });
        Ok(rt::Handle::new(i, g))
    }

    fn signal(&mut self, this: H<host::AbortController>) -> R<H<host::AbortSignal>> {
        match self.things.get(key(this)) {
            Some(Thing::Controller { signal }) => Ok(rt::Handle::new(signal.0, signal.1)),
            _ => Err(rt::HostError::Stale),
        }
    }
}

impl host::AbortSignalHost for Page {
    fn any(&mut self, signals: Vec<H<host::AbortSignal>>) -> R<H<host::AbortSignal>> {
        let new = self.new_signal();
        for s in &signals {
            if let Some(Thing::Signal {
                aborted: true,
                reason,
            }) = self.things.get(key(*s))
            {
                let reason = reason.clone();
                if let Some(Thing::Signal { aborted, reason: r }) = self.things.get_mut(new) {
                    *aborted = true;
                    *r = reason;
                }
                return Ok(super::from_key(new));
            }
        }
        for s in signals {
            self.followers.entry(key(s)).or_default().push(new);
        }
        Ok(super::from_key(new))
    }

    fn aborted(&mut self, this: H<host::AbortSignal>) -> R<bool> {
        match self.things.get(key(this)) {
            Some(Thing::Signal { aborted, .. }) => Ok(*aborted),
            _ => Err(rt::HostError::Stale),
        }
    }

    fn reason(&mut self, this: H<host::AbortSignal>) -> R<rt::ScriptValue> {
        match self.things.get(key(this)) {
            Some(Thing::Signal { reason, .. }) => Ok(reason.clone()),
            _ => Err(rt::HostError::Stale),
        }
    }
}

impl host::EventHost for Page {
    fn r#type(&mut self, this: H<host::Event>) -> R<String> {
        Ok(self.event(this)?.kind.clone())
    }

    fn target(&mut self, this: H<host::Event>) -> R<Option<H<EventTarget>>> {
        Ok(self.event(this)?.target.map(|k| rt::Handle::new(k.0, k.1)))
    }

    fn src_element(&mut self, this: H<host::Event>) -> R<Option<H<EventTarget>>> {
        self.target(this)
    }

    fn current_target(&mut self, this: H<host::Event>) -> R<Option<H<EventTarget>>> {
        Ok(self.event(this)?.current.map(|k| rt::Handle::new(k.0, k.1)))
    }

    fn event_phase(&mut self, this: H<host::Event>) -> R<u16> {
        Ok(self.event(this)?.phase)
    }

    fn cancel_bubble(&mut self, this: H<host::Event>) -> R<bool> {
        Ok(self.event(this)?.stop)
    }

    fn set_cancel_bubble(&mut self, this: H<host::Event>, value: bool) -> R<()> {
        self.event(this)?.stop |= value;
        Ok(())
    }

    fn bubbles(&mut self, this: H<host::Event>) -> R<bool> {
        Ok(self.event(this)?.bubbles)
    }

    fn cancelable(&mut self, this: H<host::Event>) -> R<bool> {
        Ok(self.event(this)?.cancelable)
    }

    fn return_value(&mut self, this: H<host::Event>) -> R<bool> {
        Ok(!self.event(this)?.canceled)
    }

    fn set_return_value(&mut self, this: H<host::Event>, value: bool) -> R<()> {
        if !value {
            self.event(this)?.cancel();
        }
        Ok(())
    }

    fn default_prevented(&mut self, this: H<host::Event>) -> R<bool> {
        Ok(self.event(this)?.canceled)
    }

    fn composed(&mut self, this: H<host::Event>) -> R<bool> {
        Ok(self.event(this)?.composed)
    }

    fn is_trusted(&mut self, this: H<host::Event>) -> R<bool> {
        Ok(self.event(this)?.trusted)
    }

    fn time_stamp(&mut self, this: H<host::Event>) -> R<f64> {
        Ok(self.event(this)?.at_ms)
    }

    fn composed_path(&mut self, this: H<host::Event>) -> R<Vec<H<EventTarget>>> {
        let e = self.event(this)?;
        let (mut path, current) = (e.path.clone(), e.current);
        path.retain(|k| !self.is_hidden_from(*k, current));
        Ok(path.iter().map(|k| rt::Handle::new(k.0, k.1)).collect())
    }

    fn stop_propagation(&mut self, this: H<host::Event>) -> R<()> {
        self.event(this)?.stop = true;
        Ok(())
    }

    fn stop_immediate_propagation(&mut self, this: H<host::Event>) -> R<()> {
        let e = self.event(this)?;
        e.stop = true;
        e.stop_now = true;
        Ok(())
    }

    fn prevent_default(&mut self, this: H<host::Event>) -> R<()> {
        self.event(this)?.cancel();
        Ok(())
    }

    fn init_event(
        &mut self,
        this: H<host::Event>,
        kind: String,
        bubbles: bool,
        cancelable: bool,
    ) -> R<()> {
        let e = self.event(this)?;
        if !e.dispatching {
            e.kind = kind;
            e.bubbles = bubbles;
            e.cancelable = cancelable;
            e.canceled = false;
            e.stop = false;
            e.stop_now = false;
            e.trusted = false;
            e.blank = false;
            e.target = None;
        }
        Ok(())
    }
}

impl host::CustomEventHost for Page {
    fn init_custom_event(
        &mut self,
        this: H<host::CustomEvent>,
        kind: String,
        bubbles: bool,
        cancelable: bool,
        detail: rt::ScriptValue,
    ) -> R<()> {
        host::EventHost::init_event(self, cast(this), kind, bubbles, cancelable)?;
        let e = self.event(this)?;
        if !e.dispatching {
            e.members.retain(|m| m.0 != "detail");
            e.members.push(("detail", detail));
        }
        Ok(())
    }
}
