//! `BroadcastChannel`: what a page tells the others of its site that are open (HTML,
//! "Broadcasting to other browsing contexts").
//!
//! Which those are is for the window to know, by the same rule as for what a site keeps:
//! the same site in the same place, so that two sites that have the same page in them
//! do not learn of each other by it.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use boa_engine::{Context, JsResult, JsValue};

use super::events::{self, Event};
use super::host::{self, BroadcastChannel, rt};
use super::things::Thing;
use super::{Ask, H, Key, Page, R, boa, dom, from_key, key, parcel};

impl Page {
    fn channel(&self, at: Key) -> Option<&str> {
        match self.things.get(at) {
            Some(Thing::Broadcast(name)) => Some(name),
            _ => None,
        }
    }
}

/// `new BroadcastChannel(name)`.
pub(super) fn construct(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    name: String,
) -> JsResult<H<BroadcastChannel>> {
    let at = {
        let mut p = page.borrow_mut();
        let at = p.things.add(Thing::Broadcast(name));
        p.channels.push(at);
        at
    };
    super::hold(ctx, page, at)?;
    Ok(from_key(at))
}

/// `channel.postMessage(value)`.
pub(super) fn post(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    from: H<BroadcastChannel>,
    value: &JsValue,
) -> JsResult<()> {
    let from = key(from);
    if !page.borrow().channels.contains(&from) {
        let e: R<()> = dom("InvalidStateError", "that channel is closed");
        return e.map_err(|e| boa::host_error(ctx, e));
    }
    let data = parcel::wrap_up(ctx, page, value, &[], px_websec::parcel::MOST_BYTES)?;
    let name = page.borrow().channel(from).unwrap_or_default().to_owned();
    came(ctx, page, &name, &data, Some(from));
    page.borrow_mut().ask(Ask::Broadcast { name, data });
    Ok(())
}

/// Every channel of that name is told, but the one it is from.
pub(super) fn came(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    name: &str,
    data: &[u8],
    from: Option<Key>,
) {
    let mut to = page.borrow().channels.clone();
    to.retain(|at| Some(*at) != from && page.borrow().channel(*at) == Some(name));
    if to.is_empty() {
        return;
    }
    let data: Arc<[u8]> = data.into();
    for at in to {
        page.borrow_mut()
            .broadcast
            .push_back((at, Arc::clone(&data)));
        crate::runtime::as_a_task(ctx, page, tell);
    }
}

fn tell(ctx: &mut Context, page: &Rc<RefCell<Page>>) -> JsResult<()> {
    let next = page.borrow_mut().broadcast.pop_front();
    let Some((at, data)) = next.filter(|(at, _)| page.borrow().channels.contains(at)) else {
        return Ok(());
    };
    let items = px_websec::parcel::from_bytes(&data);
    let value = items.and_then(|items| parcel::unwrap(ctx, page, &items).ok());
    let kind = if value.is_some() {
        "message"
    } else {
        "messageerror"
    };
    let value = boa::conv_any(ctx, &value.unwrap_or_else(JsValue::null))?;
    let event = {
        let mut p = page.borrow_mut();
        let origin = rt::ScriptValue::String(p.origin_text());
        let members = vec![("data", value), ("origin", origin)];
        let mut e = Event::new("MessageEvent", kind.to_owned(), members, (p.now_ms)());
        e.trusted = true;
        p.things.add(Thing::Event(Box::new(e)))
    };
    events::dispatch(ctx, page, at, event, false).map(|_| ())
}

impl host::BroadcastChannelHost for Page {
    fn name(&mut self, this: H<BroadcastChannel>) -> R<String> {
        let name = self.channel(key(this)).map(str::to_owned);
        name.ok_or(rt::HostError::Stale)
    }

    fn close(&mut self, this: H<BroadcastChannel>) -> R<()> {
        self.channels.retain(|c| *c != key(this));
        self.busy.remove(&key(this));
        Ok(())
    }
}
