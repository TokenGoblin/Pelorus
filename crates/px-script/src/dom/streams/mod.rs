//! Streams (<https://streams.spec.whatwg.org/>): what comes or goes piece by piece.
//!
//! The state of a stream is a script object that no script sees, found by the stream
//! object in a `WeakMap`. So streams, their sources and what waits for them refer to each
//! other as they like, and the collector sees all of it. The state is in numbered slots,
//! named by the constants of each module.
//!
//! The parts have the names of the specification's operations, in short. A stream of bytes
//! is a stream whose pieces are bytes: nothing reads into the caller's own buffer.

mod pipe;
mod readable;
mod transform;
mod writable;

use boa_engine::object::builtins::{JsArray, JsFunction, JsPromise, JsWeakMap};
use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::property::PropertyKey;
use boa_engine::{Context, JsError, JsNativeError, JsResult, JsString, JsValue, NativeFunction};

use super::host::{self, rt};
use super::things::Thing;
use super::{H, Page, R, boa, from_key, key};

pub(super) use pipe::{pipe_through, pipe_to};
pub(super) use readable::*;
pub(super) use transform::*;
pub(super) use writable::*;

/// The state of something, by its slots.
pub(super) type State = JsObject;

/// What a state is of, in its first slot.
const WHAT: u32 = 0;
const READABLE: u32 = 1;
const READER: u32 = 2;
const SOURCE: u32 = 3;
const WRITABLE: u32 = 4;
const WRITER: u32 = 5;
const SINK: u32 = 6;
const TRANSFORM: u32 = 7;
const TRANSFORMER: u32 = 8;
const DEFERRED: u32 = 9;
const OTHER: u32 = 10;

/// A function that this side gives the engine, with states it goes with.
type Native = fn(&JsValue, &[State], &mut Context) -> JsResult<JsValue>;

fn state(ctx: &mut Context, what: u32) -> JsResult<State> {
    let s = JsObject::with_null_proto();
    put(ctx, &s, WHAT, what)?;
    Ok(s)
}

fn get(ctx: &mut Context, s: &State, slot: u32) -> JsResult<JsValue> {
    s.get(slot, ctx)
}

fn put(ctx: &mut Context, s: &State, slot: u32, value: impl Into<JsValue>) -> JsResult<()> {
    s.set(slot, value, true, ctx)?;
    Ok(())
}

fn is(ctx: &mut Context, s: &State, slot: u32) -> JsResult<bool> {
    Ok(get(ctx, s, slot)?.to_boolean())
}

fn number(ctx: &mut Context, s: &State, slot: u32) -> JsResult<f64> {
    Ok(get(ctx, s, slot)?.as_number().unwrap_or(0.0))
}

/// The state in a slot, if there is one in it.
fn at(ctx: &mut Context, s: &State, slot: u32) -> JsResult<Option<State>> {
    Ok(get(ctx, s, slot)?.as_object())
}

/// The state in a slot that has one from the beginning.
fn of(ctx: &mut Context, s: &State, slot: u32) -> JsResult<State> {
    at(ctx, s, slot)?.ok_or_else(|| type_error("that stream is not whole"))
}

fn is_what(ctx: &mut Context, s: &State, what: u32) -> JsResult<bool> {
    Ok(number(ctx, s, WHAT)? == f64::from(what))
}

fn type_error(why: &str) -> JsError {
    JsNativeError::typ().with_message(why.to_owned()).into()
}

fn error_value(ctx: &mut Context, e: JsError) -> JsResult<JsValue> {
    e.into_opaque(ctx)
}

fn type_error_value(ctx: &mut Context, why: &str) -> JsResult<JsValue> {
    error_value(ctx, type_error(why))
}

/// The function of a script under a name, if it has any.
fn method(ctx: &mut Context, of: &JsValue, name: &str) -> JsResult<JsValue> {
    let Some(o) = of.as_object() else {
        return Ok(JsValue::undefined());
    };
    let f = o.get(PropertyKey::from(JsString::from(name)), ctx)?;
    if f.is_undefined() || f.is_callable() {
        Ok(f)
    } else {
        Err(type_error(&format!("'{name}' is no function")))
    }
}

fn member(ctx: &mut Context, of: &JsValue, name: &str) -> JsResult<JsValue> {
    match of.as_object() {
        Some(o) => o.get(PropertyKey::from(JsString::from(name)), ctx),
        None => Ok(JsValue::undefined()),
    }
}

/// Call what may be a function.
fn call(ctx: &mut Context, f: &JsValue, this: &JsValue, args: &[JsValue]) -> JsResult<JsValue> {
    match f.as_callable() {
        Some(f) => f.call(this, args, ctx),
        None => Ok(JsValue::undefined()),
    }
}

/// The same as a promise: what it throws is what that is rejected with.
fn promised(
    ctx: &mut Context,
    f: &JsValue,
    this: &JsValue,
    args: &[JsValue],
) -> JsResult<JsPromise> {
    match call(ctx, f, this, args) {
        Ok(v) => JsPromise::resolve(v, ctx),
        Err(e) => {
            let e = error_value(ctx, e)?;
            rejected(ctx, e)
        }
    }
}

fn resolved(ctx: &mut Context) -> JsResult<JsPromise> {
    JsPromise::resolve(JsValue::undefined(), ctx)
}

fn rejected(ctx: &mut Context, why: JsValue) -> JsResult<JsPromise> {
    JsPromise::reject(JsError::from_opaque(why), ctx)
}

fn native(ctx: &mut Context, f: Native, with: &[State]) -> JsFunction {
    let f = NativeFunction::from_copy_closure_with_captures(
        move |_, args, with: &Vec<State>, ctx| {
            f(&args.first().cloned().unwrap_or_default(), with, ctx)
        },
        with.to_vec(),
    );
    FunctionObjectBuilder::new(ctx.realm(), f).build()
}

/// What to do once a promise is settled.
fn upon(
    ctx: &mut Context,
    p: &JsPromise,
    with: &[State],
    good: Native,
    bad: Native,
) -> JsResult<JsPromise> {
    let good = native(ctx, good, with);
    let bad = native(ctx, bad, with);
    p.then(Some(good), Some(bad), ctx)
}

fn nothing(_: &JsValue, _: &[State], _: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::undefined())
}

fn again(why: &JsValue, _: &[State], _: &mut Context) -> JsResult<JsValue> {
    Err(JsError::from_opaque(why.clone()))
}

/// Nobody need see to it that this one is rejected.
fn handled(ctx: &mut Context, p: &JsPromise) -> JsResult<()> {
    let f = native(ctx, nothing, &[]);
    p.then(None, Some(f), ctx)?;
    Ok(())
}

/// Do something after what runs now.
fn soon(ctx: &mut Context, with: &[State], f: Native) -> JsResult<()> {
    let p = resolved(ctx)?;
    let f = native(ctx, f, with);
    p.then(Some(f), None, ctx)?;
    Ok(())
}

// -- promises that are settled from here ----------------------------------------------

const PROMISE: u32 = 1;
const RESOLVE: u32 = 2;
const REJECT: u32 = 3;

fn deferred(ctx: &mut Context) -> JsResult<State> {
    let (promise, f) = JsPromise::new_pending(ctx);
    let s = state(ctx, DEFERRED)?;
    put(ctx, &s, PROMISE, promise)?;
    put(ctx, &s, RESOLVE, f.resolve)?;
    put(ctx, &s, REJECT, f.reject)?;
    Ok(s)
}

fn promise_of(ctx: &mut Context, d: &State) -> JsResult<JsPromise> {
    let p = of(ctx, d, PROMISE)?;
    JsPromise::from_object(p)
}

fn resolve(ctx: &mut Context, d: &State, v: JsValue) -> JsResult<()> {
    settle(ctx, d, RESOLVE, v)
}

fn reject(ctx: &mut Context, d: &State, why: JsValue) -> JsResult<()> {
    settle(ctx, d, REJECT, why)
}

fn settle(ctx: &mut Context, d: &State, how: u32, v: JsValue) -> JsResult<()> {
    let f = get(ctx, d, how)?;
    put(ctx, d, RESOLVE, JsValue::undefined())?;
    put(ctx, d, REJECT, JsValue::undefined())?;
    call(ctx, &f, &JsValue::undefined(), &[v])?;
    Ok(())
}

/// Whether nothing has settled it yet.
fn waits(ctx: &mut Context, d: &State) -> JsResult<bool> {
    is(ctx, d, RESOLVE)
}

/// One that is rejected already, and need not be seen to.
fn deferred_rejected(ctx: &mut Context, why: JsValue) -> JsResult<State> {
    let d = deferred(ctx)?;
    let p = promise_of(ctx, &d)?;
    handled(ctx, &p)?;
    reject(ctx, &d, why)?;
    Ok(d)
}

fn deferred_resolved(ctx: &mut Context) -> JsResult<State> {
    let d = deferred(ctx)?;
    resolve(ctx, &d, JsValue::undefined())?;
    Ok(d)
}

// -- lines of things that wait ----------------------------------------------------------

/// A list to be taken from at the front.
const FIRST: u32 = 1;
const LAST: u32 = 2;
/// Its entries come after this.
const ENTRIES: u32 = 8;

fn line(ctx: &mut Context) -> JsResult<State> {
    let s = state(ctx, OTHER)?;
    put(ctx, &s, FIRST, 0)?;
    put(ctx, &s, LAST, 0)?;
    Ok(s)
}

fn length(ctx: &mut Context, l: &State) -> JsResult<u32> {
    let (first, last) = (number(ctx, l, FIRST)?, number(ctx, l, LAST)?);
    Ok((last - first).max(0.0) as u32)
}

fn push(ctx: &mut Context, l: &State, v: impl Into<JsValue>) -> JsResult<()> {
    let last = number(ctx, l, LAST)? as u32;
    put(ctx, l, ENTRIES + last, v)?;
    put(ctx, l, LAST, last + 1)
}

fn front(ctx: &mut Context, l: &State) -> JsResult<JsValue> {
    let first = number(ctx, l, FIRST)? as u32;
    get(ctx, l, ENTRIES + first)
}

fn shift(ctx: &mut Context, l: &State) -> JsResult<Option<JsValue>> {
    let (first, last) = (number(ctx, l, FIRST)? as u32, number(ctx, l, LAST)? as u32);
    if first == last {
        return Ok(None);
    }
    let v = get(ctx, l, ENTRIES + first)?;
    l.delete_property_or_throw(ENTRIES + first, ctx)?;
    let empty = first + 1 == last;
    put(ctx, l, FIRST, if empty { 0 } else { first + 1 })?;
    if empty {
        put(ctx, l, LAST, 0)?;
    }
    Ok(Some(v))
}

// -- queues with sizes ------------------------------------------------------------------

/// The slots that every controller has in the same places: its stream, its queue and the
/// size of all in it, how much it is to have and how each is measured, what the page's
/// object for it is, and what the page's functions are called on.
const STREAM: u32 = 1;
const QUEUE: u32 = 2;
const TOTAL: u32 = 3;
const HIGH: u32 = 4;
const SIZE: u32 = 5;
const SELF: u32 = 6;
const THIS: u32 = 7;
const STARTED: u32 = 8;

/// Of an entry in a queue.
const VALUE: u32 = 1;
const MEASURE: u32 = 2;

fn reset_queue(ctx: &mut Context, c: &State) -> JsResult<()> {
    let q = line(ctx)?;
    put(ctx, c, QUEUE, q)?;
    put(ctx, c, TOTAL, 0)
}

fn enqueue(ctx: &mut Context, c: &State, v: JsValue, size: f64) -> JsResult<()> {
    if !size.is_finite() || size < 0.0 {
        let e = JsNativeError::range().with_message("that is no size");
        return Err(e.into());
    }
    let entry = state(ctx, OTHER)?;
    put(ctx, &entry, VALUE, v)?;
    put(ctx, &entry, MEASURE, size)?;
    let q = of(ctx, c, QUEUE)?;
    push(ctx, &q, entry)?;
    let total = number(ctx, c, TOTAL)?;
    put(ctx, c, TOTAL, total + size)
}

fn dequeue(ctx: &mut Context, c: &State) -> JsResult<JsValue> {
    let q = of(ctx, c, QUEUE)?;
    let Some(entry) = shift(ctx, &q)?.and_then(|v| v.as_object()) else {
        return Ok(JsValue::undefined());
    };
    let size = number(ctx, &entry, MEASURE)?;
    let total = number(ctx, c, TOTAL)?;
    put(ctx, c, TOTAL, (total - size).max(0.0))?;
    get(ctx, &entry, VALUE)
}

fn queued(ctx: &mut Context, c: &State) -> JsResult<u32> {
    let q = of(ctx, c, QUEUE)?;
    length(ctx, &q)
}

/// How large a piece is by the page's own measure.
fn measure(ctx: &mut Context, c: &State, chunk: &JsValue) -> JsResult<f64> {
    let f = get(ctx, c, SIZE)?;
    if f.is_undefined() {
        return Ok(1.0);
    }
    let size = call(ctx, &f, &JsValue::undefined(), std::slice::from_ref(chunk))?;
    size.to_number(ctx)
}

/// What a `QueuingStrategy` says: how much there is to be in a queue, and how it is
/// measured.
fn strategy(ctx: &mut Context, says: &JsValue, or: f64) -> JsResult<(f64, JsValue)> {
    if !says.is_null_or_undefined() && !says.is_object() {
        return Err(type_error("that is no strategy"));
    }
    let high = member(ctx, says, "highWaterMark")?;
    let high = if high.is_undefined() {
        or
    } else {
        high.to_number(ctx)?
    };
    if high.is_nan() || high < 0.0 {
        let e = JsNativeError::range().with_message("that is no high water mark");
        return Err(e.into());
    }
    let size = method(ctx, says, "size")?;
    Ok((high, size))
}

// -- the objects that script has ----------------------------------------------------------

/// The map from those to their states.
fn states(ctx: &mut Context) -> JsResult<JsWeakMap> {
    let page = boa::host_of::<Page>(ctx)?;
    let had = page.borrow().streams;
    if let Some(at) = had {
        let map = boa::kept_value(ctx, at)?;
        let map = map.as_object().and_then(|o| JsWeakMap::from_object(o).ok());
        return map.ok_or_else(|| type_error("the streams are gone"));
    }
    let map = JsWeakMap::new(ctx);
    let at = boa::keep(ctx, &JsObject::from(map.clone()).into())?;
    page.borrow_mut().streams = Some(at);
    Ok(map)
}

/// Make the object that script has of a state.
fn attach<T>(ctx: &mut Context, name: &'static str, s: &State) -> JsResult<JsValue> {
    let page = boa::host_of::<Page>(ctx)?;
    let made = page.borrow_mut().things.add(Thing::Flow(name));
    let shown = boa::wrap::<Page, T>(ctx, name, from_key(made))?;
    attach_to(ctx, &shown, s)?;
    Ok(shown)
}

fn attach_to(ctx: &mut Context, shown: &JsValue, s: &State) -> JsResult<()> {
    let map = states(ctx)?;
    if let Some(o) = shown.as_object() {
        map.set(&o, s.clone().into(), ctx)?;
    }
    Ok(())
}

/// The state of an object that a script gave, which is to be one of these.
fn known(ctx: &mut Context, shown: &JsValue, what: u32) -> JsResult<State> {
    let map = states(ctx)?;
    if let Some(o) = shown.as_object()
        && let Some(s) = map.get(&o, ctx)?.as_object()
        && is_what(ctx, &s, what)?
    {
        return Ok(s);
    }
    Err(type_error("that is no stream of this kind"))
}

/// The state of the object that a method was called on.
fn mine<T>(ctx: &mut Context, name: &'static str, this: H<T>) -> JsResult<State> {
    let shown = boa::wrap::<Page, T>(ctx, name, this)?;
    let map = states(ctx)?;
    let s = shown.as_object().map(|o| map.get(&o, ctx)).transpose()?;
    let s = s.and_then(|s| s.as_object());
    s.ok_or_else(|| type_error("that stream is not whole"))
}

/// Make the object for a constructor.
fn make<T>(ctx: &mut Context, name: &'static str, s: &State) -> JsResult<H<T>> {
    let page = boa::host_of::<Page>(ctx)?;
    let made = page.borrow_mut().things.add(Thing::Flow(name));
    let handle = from_key(made);
    let shown = boa::wrap::<Page, T>(ctx, name, handle)?;
    // It stays for as long as its state does, which the constructor's caller has next.
    attach_to(ctx, &shown, s)?;
    put(ctx, s, MADE, shown)?;
    Ok(handle)
}

/// Where a state has the object that a constructor made, so that it is not collected
/// before the caller has it.
const MADE: u32 = 40;

/// A list for script of two things.
fn pair(ctx: &mut Context, a: JsValue, b: JsValue) -> JsValue {
    JsArray::from_iter([a, b], ctx).into()
}

// -- strategies ---------------------------------------------------------------------------

fn high_of(page: &mut Page, k: super::Key) -> R<f64> {
    match page.things.get(k) {
        Some(Thing::Strategy(high)) => Ok(*high),
        _ => Err(rt::HostError::Stale),
    }
}

impl host::CountQueuingStrategyHost for Page {
    fn construct(&mut self, o: host::QueuingStrategyInit) -> R<H<host::CountQueuingStrategy>> {
        Ok(from_key(
            self.things.add(Thing::Strategy(o.high_water_mark)),
        ))
    }

    fn high_water_mark(&mut self, this: H<host::CountQueuingStrategy>) -> R<f64> {
        high_of(self, key(this))
    }
}

impl host::ByteLengthQueuingStrategyHost for Page {
    fn construct(&mut self, o: host::QueuingStrategyInit) -> R<H<host::ByteLengthQueuingStrategy>> {
        Ok(from_key(
            self.things.add(Thing::Strategy(o.high_water_mark)),
        ))
    }

    fn high_water_mark(&mut self, this: H<host::ByteLengthQueuingStrategy>) -> R<f64> {
        high_of(self, key(this))
    }
}

/// `strategy.size` of the two kinds there are: one function each.
pub(super) fn size_of(ctx: &mut Context, bytes: bool) -> JsResult<JsValue> {
    fn one(_: &JsValue, _: &[State], _: &mut Context) -> JsResult<JsValue> {
        Ok(1.into())
    }
    fn length(chunk: &JsValue, _: &[State], ctx: &mut Context) -> JsResult<JsValue> {
        member(ctx, chunk, "byteLength")
    }
    let page = boa::host_of::<Page>(ctx)?;
    let had = page.borrow().stream_sizes.get(usize::from(bytes)).copied();
    if let Some(Some(f)) = had {
        return boa::kept_value(ctx, f);
    }
    let f = JsValue::from(native(ctx, if bytes { length } else { one }, &[]));
    let kept = boa::keep(ctx, &f)?;
    if let Some(slot) = page.borrow_mut().stream_sizes.get_mut(usize::from(bytes)) {
        *slot = Some(kept);
    }
    Ok(f)
}

impl host::ReadableStreamHost for Page {}
