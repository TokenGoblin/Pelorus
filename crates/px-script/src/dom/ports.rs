//! `MessageChannel` and `MessagePort`, and what a window sends itself.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use boa_engine::object::IntegrityLevel;
use boa_engine::object::builtins::JsArray;
use boa_engine::{Context, JsResult, JsValue};

use super::events::{self, Event};
use super::host::{self, MessageChannel, MessagePort, rt};
use super::things::Thing;
use super::{Ask, H, Key, Page, R, boa, clone, from_key, key};

/// A message on its way: what it says, and the list of the ports that go with it.
#[derive(Clone, Debug)]
pub(crate) struct Message {
    data: rt::ScriptValue,
    ports: rt::ScriptValue,
}

impl Message {
    pub fn held(&self, held: &mut dyn FnMut(u64)) {
        super::things::value_held(&self.data, held);
        super::things::value_held(&self.ports, held);
    }

    /// What the event says that brings it.
    pub fn members(self) -> Vec<(&'static str, rt::ScriptValue)> {
        vec![("data", self.data), ("ports", self.ports)]
    }

    /// Take a value as it is now.
    fn new(
        ctx: &mut Context,
        page: &Rc<RefCell<Page>>,
        value: &JsValue,
        transfer: &[JsValue],
    ) -> JsResult<Message> {
        let sent = clone::send(ctx, page, value, transfer)?;
        let ports = frozen(ctx, sent.ports)?;
        Ok(Message {
            data: boa::conv_any(ctx, &sent.value)?,
            ports: boa::conv_any(ctx, &ports)?,
        })
    }
}

fn frozen(ctx: &mut Context, all: Vec<JsValue>) -> JsResult<JsValue> {
    let list = JsArray::from_iter(all, ctx);
    list.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    Ok(list.into())
}

/// One end of a channel.
#[derive(Clone, Debug, Default)]
pub(crate) struct Port {
    /// The other end, unless one of them was closed.
    peer: Option<Key>,
    /// Whether what comes is told.
    started: bool,
    waiting: VecDeque<Message>,
    /// It was sent elsewhere, and what was here is there now.
    gone: bool,
}

impl Port {
    pub fn held(&self, held: &mut dyn FnMut(u64)) {
        self.waiting.iter().for_each(|m| m.held(held));
    }
}

impl Page {
    fn port(&self, at: Key) -> Option<&Port> {
        match self.things.get(at) {
            Some(Thing::Port(p)) => Some(p),
            _ => None,
        }
    }

    fn port_mut(&mut self, at: Key) -> Option<&mut Port> {
        match self.things.get_mut(at) {
            Some(Thing::Port(p)) => Some(p),
            _ => None,
        }
    }

    /// Whether a port can be sent somewhere.
    pub fn can_send_port(&self, at: Key) -> bool {
        self.port(at).is_some_and(|p| !p.gone)
    }

    /// Everything of a port is another's from now on, which waits to be started.
    pub fn move_port(&mut self, from: Key, to: Key) {
        let Some(old) = self.port_mut(from) else {
            return;
        };
        let mut port = std::mem::take(old);
        old.gone = true;
        port.started = false;
        if let Some(peer) = port.peer.and_then(|p| self.port_mut(p)) {
            peer.peer = Some(to);
        }
        if let Some(new) = self.port_mut(to) {
            *new = port;
        }
    }

    /// From now on what comes to a port is told, and what came before too.
    pub fn start_port(&mut self, at: Key) {
        if let Some(p) = self.port_mut(at)
            && !std::mem::replace(&mut p.started, true)
            && !p.waiting.is_empty()
        {
            self.later(super::Due::Port(at));
        }
    }
}

/// Everything that waits at a port is told, each as a task of its own.
pub(super) fn deliver(ctx: &mut Context, page: &Rc<RefCell<Page>>, at: Key) {
    let waiting = page.borrow().port(at).map_or(0, |p| p.waiting.len());
    for _ in 0..waiting {
        tell_soon(ctx, page, at);
    }
}

fn tell_soon(ctx: &mut Context, page: &Rc<RefCell<Page>>, at: Key) {
    crate::runtime::as_a_task(ctx, page, move |ctx, page| {
        let event = {
            let mut p = page.borrow_mut();
            let next = p.port_mut(at).filter(|p| p.started);
            let Some(message) = next.and_then(|p| p.waiting.pop_front()) else {
                return Ok(());
            };
            let mut members = message.members();
            members.push(("origin", rt::ScriptValue::String(String::new())));
            let at_ms = (p.now_ms)();
            let mut e = Event::new("MessageEvent", "message".to_owned(), members, at_ms);
            e.trusted = true;
            p.things.add(Thing::Event(Box::new(e)))
        };
        events::dispatch(ctx, page, at, event, false).map(|_| ())
    });
}

/// What `postMessage` is to give away.
pub(super) fn given_away(ctx: &mut Context, options: &JsValue) -> JsResult<Vec<JsValue>> {
    // A list of what to give away, or a dictionary that has one.
    let Some(o) = options.as_object() else {
        return Ok(Vec::new());
    };
    let iterator = boa_engine::JsSymbol::iterator();
    let list = if o.get(iterator, ctx)?.is_null_or_undefined() {
        boa::member(ctx, options, "transfer")?
    } else {
        options.clone()
    };
    if list.is_undefined() {
        Ok(Vec::new())
    } else {
        boa::iterate(ctx, &list)
    }
}

/// `port.postMessage`.
pub(super) fn post(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    from: Key,
    value: &JsValue,
    options: &JsValue,
) -> JsResult<()> {
    let transfer = given_away(ctx, options)?;
    let itself = boa::wrap::<Page, MessagePort>(ctx, "MessagePort", from_key(from))?;
    if transfer.contains(&itself) {
        return Err(clone::cannot(ctx, "a port cannot be sent through itself"));
    }
    let message = Message::new(ctx, page, value, &transfer)?;
    let to = page.borrow().port(from).and_then(|p| p.peer);
    let Some(to) = to else { return Ok(()) };
    let started = page.borrow_mut().port_mut(to).is_some_and(|p| {
        p.waiting.push_back(message);
        p.started
    });
    if started {
        tell_soon(ctx, page, to);
    }
    Ok(())
}

/// Whom a message to a window is for, and what goes with it: `*` for anybody, `/` for the
/// origin of the page that sends it, or an origin.
pub(super) fn meant_for(
    ctx: &mut Context,
    options: host::WindowPostMessageOptionsOrUsvString,
    transfer: Vec<rt::ObjectHandle>,
) -> JsResult<(String, Vec<rt::ObjectHandle>)> {
    type Options = host::WindowPostMessageOptionsOrUsvString;
    let (to, transfer) = match options {
        Options::UsvString(s) => (s, transfer),
        Options::WindowPostMessageOptions(o) => (o.target_origin, o.parent.transfer),
    };
    if matches!(to.as_str(), "*" | "/") {
        return Ok((to, transfer));
    }
    match url::Url::parse(&to) {
        Ok(u) => Ok((url::quirks::origin(&u), transfer)),
        Err(_) => {
            let said = format!("'{to}' is not an address");
            Err(boa::dom_exception(ctx, "SyntaxError", &said))
        }
    }
}

/// `window.postMessage`.
pub(super) fn to_the_window(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    value: &JsValue,
    options: host::WindowPostMessageOptionsOrUsvString,
    transfer: Vec<rt::ObjectHandle>,
) -> JsResult<()> {
    let (to, transfer) = meant_for(ctx, options, transfer)?;
    let here = matches!(to.as_str(), "*" | "/") || to == page.borrow().origin_text();
    let transfer = clone::kept_all(ctx, &transfer)?;
    let message = Message::new(ctx, page, value, &transfer)?;
    if here {
        let mut p = page.borrow_mut();
        p.messages.push_back(message);
        p.ask(Ask::Message);
    }
    Ok(())
}

/// `event.ports`: the same list every time.
pub(super) fn of_event(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    event: Key,
) -> JsResult<JsValue> {
    let given = {
        let p = page.borrow();
        let members = match p.things.get(event) {
            Some(Thing::Event(e)) => &e.members,
            _ => return Ok(JsValue::undefined()),
        };
        members.iter().find(|m| m.0 == "ports").map(|m| m.1.clone())
    };
    let given = match given {
        Some(v) => boa::script_value(ctx, v)?,
        None => JsValue::undefined(),
    };
    let frozen_already = match given.as_object() {
        Some(o) => o.is_array() && !o.is_extensible(ctx)?,
        None => false,
    };
    if frozen_already {
        return Ok(given);
    }
    // One that a script made with a list of its own.
    let all = if given.is_undefined() {
        Vec::new()
    } else {
        boa::iterate(ctx, &given)?
    };
    let list = frozen(ctx, all)?;
    let value = boa::conv_any(ctx, &list)?;
    if let Some(Thing::Event(e)) = page.borrow_mut().things.get_mut(event) {
        e.members.retain(|m| m.0 != "ports");
        e.members.push(("ports", value));
    }
    Ok(list)
}

impl host::MessageChannelHost for Page {
    fn construct(&mut self) -> R<H<MessageChannel>> {
        let one = self.things.add(Thing::Port(Port::default()));
        let two = self.things.add(Thing::Port(Port {
            peer: Some(one),
            ..Port::default()
        }));
        if let Some(p) = self.port_mut(one) {
            p.peer = Some(two);
        }
        Ok(from_key(self.things.add(Thing::Channel([one, two]))))
    }

    fn port1(&mut self, this: H<MessageChannel>) -> R<H<MessagePort>> {
        match self.things.get(key(this)) {
            Some(Thing::Channel([one, _])) => Ok(from_key(*one)),
            _ => Err(rt::HostError::Stale),
        }
    }

    fn port2(&mut self, this: H<MessageChannel>) -> R<H<MessagePort>> {
        match self.things.get(key(this)) {
            Some(Thing::Channel([_, two])) => Ok(from_key(*two)),
            _ => Err(rt::HostError::Stale),
        }
    }
}

impl host::MessagePortHost for Page {
    fn start(&mut self, this: H<MessagePort>) -> R<()> {
        self.start_port(key(this));
        Ok(())
    }

    fn close(&mut self, this: H<MessagePort>) -> R<()> {
        let peer = self.port_mut(key(this)).and_then(|p| p.peer.take());
        if let Some(p) = peer.and_then(|p| self.port_mut(p)) {
            p.peer = None;
        }
        Ok(())
    }
}
