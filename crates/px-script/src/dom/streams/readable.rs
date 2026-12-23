//! `ReadableStream`, its readers, and what it is filled by.

use super::*;

/// Of a stream: how it stands, who reads it, why it failed, whether anybody has read from
/// it, and its controller.
const STANDS: u32 = 1;
const READ_BY: u32 = 2;
const WHY: u32 = 3;
const DISTURBED: u32 = 4;
const CONTROLLER: u32 = 5;

/// How it stands.
const OPEN: f64 = 0.0;
const CLOSED: f64 = 1.0;
const FAILED: f64 = 2.0;

/// Of a reader: its stream, what is settled when that ends, and the reads that wait.
const OF: u32 = 1;
const ENDED: u32 = 2;
const READS: u32 = 3;

/// Of a controller, beside what all have.
const CLOSING: u32 = 9;
const PULLING: u32 = 10;
const AGAIN: u32 = 11;
const PULL: u32 = 12;
const CANCEL: u32 = 13;
const BYTES: u32 = 14;

/// Of a read: what is done with a piece, at the end, and when it fails.
const ON_PIECE: u32 = 2;
const ON_END: u32 = 3;
const ON_FAIL: u32 = 4;

/// What fills a stream.
pub(super) struct Source {
    pub this: JsValue,
    pub start: JsValue,
    pub pull: JsValue,
    pub cancel: JsValue,
    pub high: f64,
    pub size: JsValue,
    pub bytes: bool,
}

impl Source {
    /// One of this side's.
    pub fn native(ctx: &mut Context, pull: Native, cancel: Native, with: &[State]) -> Source {
        Source {
            this: JsValue::undefined(),
            start: JsValue::undefined(),
            pull: native(ctx, pull, with).into(),
            cancel: native(ctx, cancel, with).into(),
            high: 1.0,
            size: JsValue::undefined(),
            bytes: false,
        }
    }
}

// -- streams ------------------------------------------------------------------------------

pub(super) fn stands(ctx: &mut Context, s: &State) -> JsResult<f64> {
    number(ctx, s, STANDS)
}

pub(super) fn is_open(ctx: &mut Context, s: &State) -> JsResult<bool> {
    Ok(stands(ctx, s)? == OPEN)
}

pub(super) fn has_failed(ctx: &mut Context, s: &State) -> JsResult<Option<JsValue>> {
    Ok(if stands(ctx, s)? == FAILED {
        Some(get(ctx, s, WHY)?)
    } else {
        None
    })
}

pub(super) fn is_locked(ctx: &mut Context, s: &State) -> JsResult<bool> {
    is(ctx, s, READ_BY)
}

pub(super) fn disturb(ctx: &mut Context, s: &State) -> JsResult<()> {
    put(ctx, s, DISTURBED, true)
}

/// Make a stream of a source, and start it.
pub(super) fn open(ctx: &mut Context, source: Source) -> JsResult<State> {
    let s = state(ctx, READABLE)?;
    put(ctx, &s, STANDS, OPEN)?;
    fill(ctx, &s, source)?;
    Ok(s)
}

/// SetUpReadableStreamDefaultController.
fn fill(ctx: &mut Context, s: &State, source: Source) -> JsResult<()> {
    let c = state(ctx, SOURCE)?;
    reset_queue(ctx, &c)?;
    for (slot, v) in [
        (STREAM, s.clone().into()),
        (THIS, source.this.clone()),
        (PULL, source.pull),
        (CANCEL, source.cancel),
        (HIGH, source.high.into()),
        (SIZE, source.size),
        (BYTES, source.bytes.into()),
    ] {
        put(ctx, &c, slot, v)?;
    }
    put(ctx, s, CONTROLLER, c.clone())?;
    // Only a source of the page's is shown its controller.
    let shown = if source.this.is_undefined() {
        JsValue::undefined()
    } else if source.bytes {
        attach::<host::ReadableByteStreamController>(ctx, "ReadableByteStreamController", &c)?
    } else {
        attach::<host::ReadableStreamDefaultController>(ctx, "ReadableStreamDefaultController", &c)?
    };
    put(ctx, &c, SELF, shown.clone())?;
    let began = call(ctx, &source.start, &source.this, &[shown])?;
    let began = JsPromise::resolve(began, ctx)?;
    upon(
        ctx,
        &began,
        &[c],
        |_, with, ctx| {
            if let [c, ..] = with {
                put(ctx, c, STARTED, true)?;
                pull_if_needed(ctx, c)?;
            }
            Ok(JsValue::undefined())
        },
        |why, with, ctx| {
            if let [c, ..] = with {
                fail_controller(ctx, c, why.clone())?;
            }
            Ok(JsValue::undefined())
        },
    )?;
    Ok(())
}

/// `new ReadableStream(source, strategy)`.
pub(in crate::dom) fn new_readable(
    ctx: &mut Context,
    source: &JsValue,
    says: &JsValue,
) -> JsResult<H<host::ReadableStream>> {
    if !source.is_undefined() && !source.is_object() {
        return Err(type_error("that is no source of a stream"));
    }
    let kind = member(ctx, source, "type")?;
    let bytes = !kind.is_undefined();
    if bytes && kind.to_string(ctx)? != "bytes" {
        return Err(type_error("there is no such type of stream"));
    }
    let (high, size) = strategy(ctx, says, if bytes { 0.0 } else { 1.0 })?;
    if bytes && !size.is_undefined() {
        let e = JsNativeError::range().with_message("bytes have the size they have");
        return Err(e.into());
    }
    let this = if source.is_undefined() {
        JsObject::with_object_proto(ctx.intrinsics()).into()
    } else {
        source.clone()
    };
    let source = Source {
        start: method(ctx, &this, "start")?,
        pull: method(ctx, &this, "pull")?,
        cancel: method(ctx, &this, "cancel")?,
        this,
        high,
        size,
        bytes,
    };
    let s = open(ctx, source)?;
    make(ctx, "ReadableStream", &s)
}

/// The object for a stream that this side has made.
pub(super) fn show(ctx: &mut Context, s: &State) -> JsResult<JsValue> {
    let had = get(ctx, s, MADE)?;
    if had.is_object() {
        return Ok(had);
    }
    let shown = attach::<host::ReadableStream>(ctx, "ReadableStream", s)?;
    put(ctx, s, MADE, shown.clone())?;
    Ok(shown)
}

/// ReadableStreamClose.
pub(super) fn end(ctx: &mut Context, s: &State) -> JsResult<()> {
    put(ctx, s, STANDS, CLOSED)?;
    let Some(reader) = at(ctx, s, READ_BY)? else {
        return Ok(());
    };
    let ended = of(ctx, &reader, ENDED)?;
    if waits(ctx, &ended)? {
        resolve(ctx, &ended, JsValue::undefined())?;
    }
    let reads = of(ctx, &reader, READS)?;
    while let Some(read) = shift(ctx, &reads)? {
        answer(ctx, &read, ON_END, JsValue::undefined())?;
    }
    Ok(())
}

/// ReadableStreamError.
pub(super) fn fail(ctx: &mut Context, s: &State, why: JsValue) -> JsResult<()> {
    put(ctx, s, STANDS, FAILED)?;
    put(ctx, s, WHY, why.clone())?;
    let Some(reader) = at(ctx, s, READ_BY)? else {
        return Ok(());
    };
    let ended = of(ctx, &reader, ENDED)?;
    if waits(ctx, &ended)? {
        reject(ctx, &ended, why.clone())?;
    }
    let reads = of(ctx, &reader, READS)?;
    while let Some(read) = shift(ctx, &reads)? {
        answer(ctx, &read, ON_FAIL, why.clone())?;
    }
    Ok(())
}

/// ReadableStreamCancel.
pub(super) fn cancel(ctx: &mut Context, s: &State, why: JsValue) -> JsResult<JsPromise> {
    disturb(ctx, s)?;
    if let Some(why) = has_failed(ctx, s)? {
        return rejected(ctx, why);
    }
    if !is_open(ctx, s)? {
        return resolved(ctx);
    }
    end(ctx, s)?;
    let c = of(ctx, s, CONTROLLER)?;
    reset_queue(ctx, &c)?;
    let (f, this) = (get(ctx, &c, CANCEL)?, get(ctx, &c, THIS)?);
    forget(ctx, &c)?;
    let done = promised(ctx, &f, &this, &[why])?;
    upon(ctx, &done, &[], nothing, again)
}

pub(in crate::dom) fn cancel_shown(
    ctx: &mut Context,
    this: H<host::ReadableStream>,
    why: JsValue,
) -> JsResult<JsValue> {
    let s = mine(ctx, "ReadableStream", this)?;
    let p = if is_locked(ctx, &s)? {
        let e = type_error_value(ctx, "somebody reads that stream")?;
        rejected(ctx, e)?
    } else {
        cancel(ctx, &s, why)?
    };
    Ok(p.into())
}

pub(in crate::dom) fn locked(ctx: &mut Context, this: H<host::ReadableStream>) -> JsResult<bool> {
    let s = mine(ctx, "ReadableStream", this)?;
    is_locked(ctx, &s)
}

// -- controllers ----------------------------------------------------------------------------

/// How much more there may be in the queue. `None` once the stream has failed.
pub(super) fn wanted(ctx: &mut Context, c: &State) -> JsResult<Option<f64>> {
    let s = of(ctx, c, STREAM)?;
    let stands = stands(ctx, &s)?;
    Ok(if stands == FAILED {
        None
    } else if stands == CLOSED {
        Some(0.0)
    } else {
        Some(number(ctx, c, HIGH)? - number(ctx, c, TOTAL)?)
    })
}

fn waiting_reads(ctx: &mut Context, s: &State) -> JsResult<Option<State>> {
    let Some(reader) = at(ctx, s, READ_BY)? else {
        return Ok(None);
    };
    let reads = of(ctx, &reader, READS)?;
    Ok(Some(reads).filter(|r| length(ctx, r).is_ok_and(|n| n > 0)))
}

/// Whether anything may still be put in, or the stream be closed.
pub(super) fn may_go_on(ctx: &mut Context, c: &State) -> JsResult<bool> {
    let s = of(ctx, c, STREAM)?;
    Ok(!is(ctx, c, CLOSING)? && is_open(ctx, &s)?)
}

pub(super) fn pull_if_needed(ctx: &mut Context, c: &State) -> JsResult<()> {
    if !may_go_on(ctx, c)? || !is(ctx, c, STARTED)? {
        return Ok(());
    }
    let s = of(ctx, c, STREAM)?;
    if waiting_reads(ctx, &s)?.is_none() && wanted(ctx, c)?.unwrap_or(0.0) <= 0.0 {
        return Ok(());
    }
    if is(ctx, c, PULLING)? {
        return put(ctx, c, AGAIN, true);
    }
    put(ctx, c, PULLING, true)?;
    let (f, this) = (get(ctx, c, PULL)?, get(ctx, c, THIS)?);
    let shown = get(ctx, c, SELF)?;
    let pulled = promised(ctx, &f, &this, &[shown])?;
    upon(
        ctx,
        &pulled,
        std::slice::from_ref(c),
        |_, with, ctx| {
            if let [c, ..] = with {
                put(ctx, c, PULLING, false)?;
                if is(ctx, c, AGAIN)? {
                    put(ctx, c, AGAIN, false)?;
                    pull_if_needed(ctx, c)?;
                }
            }
            Ok(JsValue::undefined())
        },
        |why, with, ctx| {
            if let [c, ..] = with {
                fail_controller(ctx, c, why.clone())?;
            }
            Ok(JsValue::undefined())
        },
    )?;
    Ok(())
}

/// Let go of what the source gave.
fn forget(ctx: &mut Context, c: &State) -> JsResult<()> {
    for slot in [PULL, CANCEL, SIZE] {
        put(ctx, c, slot, JsValue::undefined())?;
    }
    Ok(())
}

pub(super) fn close_controller(ctx: &mut Context, c: &State) -> JsResult<()> {
    if !may_go_on(ctx, c)? {
        return Ok(());
    }
    put(ctx, c, CLOSING, true)?;
    if queued(ctx, c)? == 0 {
        forget(ctx, c)?;
        let s = of(ctx, c, STREAM)?;
        end(ctx, &s)?;
    }
    Ok(())
}

pub(super) fn fail_controller(ctx: &mut Context, c: &State, why: JsValue) -> JsResult<()> {
    let s = of(ctx, c, STREAM)?;
    if !is_open(ctx, &s)? {
        return Ok(());
    }
    reset_queue(ctx, c)?;
    forget(ctx, c)?;
    fail(ctx, &s, why)
}

/// Put a piece into the stream.
pub(super) fn give(ctx: &mut Context, c: &State, chunk: JsValue) -> JsResult<()> {
    if !may_go_on(ctx, c)? {
        return Ok(());
    }
    let s = of(ctx, c, STREAM)?;
    if let Some(reads) = waiting_reads(ctx, &s)? {
        if let Some(read) = shift(ctx, &reads)? {
            answer(ctx, &read, ON_PIECE, chunk)?;
        }
    } else {
        let size = if is(ctx, c, BYTES)? {
            member(ctx, &chunk, "byteLength")?.to_number(ctx)
        } else {
            measure(ctx, c, &chunk)
        };
        let put_in = size.and_then(|size| enqueue(ctx, c, chunk, size));
        if let Err(e) = put_in {
            let why = error_value(ctx, e)?;
            fail_controller(ctx, c, why.clone())?;
            return Err(JsError::from_opaque(why));
        }
    }
    pull_if_needed(ctx, c)
}

/// The controller of a stream.
pub(super) fn controller(ctx: &mut Context, s: &State) -> JsResult<State> {
    of(ctx, s, CONTROLLER)
}

fn mine_of(ctx: &mut Context, this: H<host::ReadableStreamDefaultController>) -> JsResult<State> {
    mine(ctx, "ReadableStreamDefaultController", this)
}

/// What a script does with its controller.
pub(in crate::dom) enum Does {
    Close,
    Give(JsValue),
    Fail(JsValue),
}

pub(in crate::dom) fn act(ctx: &mut Context, c: &State, what: Does) -> JsResult<()> {
    match what {
        Does::Fail(why) => fail_controller(ctx, c, why),
        _ if !may_go_on(ctx, c)? => Err(type_error("that stream has ended")),
        Does::Close => close_controller(ctx, c),
        Does::Give(chunk) => {
            if is(ctx, c, BYTES)? && member(ctx, &chunk, "byteLength")?.is_undefined() {
                return Err(type_error("that stream is of bytes"));
            }
            give(ctx, c, chunk)
        }
    }
}

pub(in crate::dom) fn act_default(
    ctx: &mut Context,
    this: H<host::ReadableStreamDefaultController>,
    what: Does,
) -> JsResult<()> {
    let c = mine_of(ctx, this)?;
    act(ctx, &c, what)
}

pub(in crate::dom) fn act_bytes(
    ctx: &mut Context,
    this: H<host::ReadableByteStreamController>,
    what: Does,
) -> JsResult<()> {
    let c = mine(ctx, "ReadableByteStreamController", this)?;
    act(ctx, &c, what)
}

pub(super) fn or_null(v: Option<f64>) -> JsValue {
    v.map_or(JsValue::null(), JsValue::from)
}

pub(in crate::dom) fn wanted_default(
    ctx: &mut Context,
    this: H<host::ReadableStreamDefaultController>,
) -> JsResult<JsValue> {
    let c = mine_of(ctx, this)?;
    Ok(or_null(wanted(ctx, &c)?))
}

pub(in crate::dom) fn wanted_bytes(
    ctx: &mut Context,
    this: H<host::ReadableByteStreamController>,
) -> JsResult<JsValue> {
    let c = mine(ctx, "ReadableByteStreamController", this)?;
    Ok(or_null(wanted(ctx, &c)?))
}

// -- readers ---------------------------------------------------------------------------------

/// AcquireReadableStreamDefaultReader.
pub(super) fn reader(ctx: &mut Context, s: &State) -> JsResult<State> {
    if is_locked(ctx, s)? {
        return Err(type_error("somebody reads that stream already"));
    }
    let r = state(ctx, READER)?;
    let ended = if let Some(why) = has_failed(ctx, s)? {
        deferred_rejected(ctx, why)?
    } else if is_open(ctx, s)? {
        let d = deferred(ctx)?;
        let p = promise_of(ctx, &d)?;
        handled(ctx, &p)?;
        d
    } else {
        deferred_resolved(ctx)?
    };
    put(ctx, &r, OF, s.clone())?;
    put(ctx, &r, ENDED, ended)?;
    let reads = line(ctx)?;
    put(ctx, &r, READS, reads)?;
    put(ctx, s, READ_BY, r.clone())?;
    Ok(r)
}

/// What is settled when the stream of a reader ends.
pub(super) fn ended(ctx: &mut Context, r: &State) -> JsResult<JsPromise> {
    let d = of(ctx, r, ENDED)?;
    promise_of(ctx, &d)
}

fn answer(ctx: &mut Context, read: &JsValue, how: u32, v: JsValue) -> JsResult<()> {
    if let Some(read) = read.as_object() {
        let f = get(ctx, &read, how)?;
        call(ctx, &f, &JsValue::undefined(), &[v])?;
    }
    Ok(())
}

/// Read the next piece, and do one of these with what comes.
pub(super) fn read(
    ctx: &mut Context,
    r: &State,
    with: &[State],
    piece: Native,
    end_: Native,
    fail_: Native,
) -> JsResult<()> {
    let read = state(ctx, OTHER)?;
    for (slot, f) in [(ON_PIECE, piece), (ON_END, end_), (ON_FAIL, fail_)] {
        let f = native(ctx, f, with);
        put(ctx, &read, slot, f)?;
    }
    let s = of(ctx, r, OF)?;
    disturb(ctx, &s)?;
    if let Some(why) = has_failed(ctx, &s)? {
        return answer(ctx, &read.into(), ON_FAIL, why);
    }
    if !is_open(ctx, &s)? {
        return answer(ctx, &read.into(), ON_END, JsValue::undefined());
    }
    let c = controller(ctx, &s)?;
    if queued(ctx, &c)? > 0 {
        let chunk = dequeue(ctx, &c)?;
        if is(ctx, &c, CLOSING)? && queued(ctx, &c)? == 0 {
            forget(ctx, &c)?;
            end(ctx, &s)?;
        } else {
            pull_if_needed(ctx, &c)?;
        }
        return answer(ctx, &read.into(), ON_PIECE, chunk);
    }
    let reads = of(ctx, r, READS)?;
    push(ctx, &reads, read)?;
    pull_if_needed(ctx, &c)
}

/// What `read()` and an iterator's `next()` give: a value, and whether it is over.
fn result(ctx: &mut Context, value: JsValue, done: bool) -> JsResult<JsValue> {
    let o = JsObject::with_object_proto(ctx.intrinsics());
    o.set(boa_engine::js_string!("value"), value, true, ctx)?;
    o.set(boa_engine::js_string!("done"), done, true, ctx)?;
    Ok(o.into())
}

/// Read the next piece, as a promise of what `read()` gives.
fn read_promise(ctx: &mut Context, r: &State) -> JsResult<JsPromise> {
    let d = deferred(ctx)?;
    let p = promise_of(ctx, &d)?;
    read(
        ctx,
        r,
        &[d],
        |chunk, with, ctx| {
            let v = result(ctx, chunk.clone(), false)?;
            if let [d, ..] = with {
                resolve(ctx, d, v)?;
            }
            Ok(JsValue::undefined())
        },
        |_, with, ctx| {
            let v = result(ctx, JsValue::undefined(), true)?;
            if let [d, ..] = with {
                resolve(ctx, d, v)?;
            }
            Ok(JsValue::undefined())
        },
        |why, with, ctx| {
            if let [d, ..] = with {
                reject(ctx, d, why.clone())?;
            }
            Ok(JsValue::undefined())
        },
    )?;
    Ok(p)
}

/// ReadableStreamDefaultReaderRelease.
pub(super) fn release(ctx: &mut Context, r: &State) -> JsResult<()> {
    let Some(s) = at(ctx, r, OF)? else {
        return Ok(());
    };
    let why = type_error_value(ctx, "it does not read that stream any more")?;
    let ended = of(ctx, r, ENDED)?;
    if waits(ctx, &ended)? {
        reject(ctx, &ended, why.clone())?;
    } else {
        let d = deferred_rejected(ctx, why.clone())?;
        put(ctx, r, ENDED, d)?;
    }
    put(ctx, &s, READ_BY, JsValue::undefined())?;
    put(ctx, r, OF, JsValue::undefined())?;
    let reads = of(ctx, r, READS)?;
    while let Some(read) = shift(ctx, &reads)? {
        answer(ctx, &read, ON_FAIL, why.clone())?;
    }
    Ok(())
}

pub(in crate::dom) fn new_reader(
    ctx: &mut Context,
    of: &JsValue,
) -> JsResult<H<host::ReadableStreamDefaultReader>> {
    let s = known(ctx, of, READABLE)?;
    let r = reader(ctx, &s)?;
    make(ctx, "ReadableStreamDefaultReader", &r)
}

pub(in crate::dom) fn get_reader(
    ctx: &mut Context,
    this: H<host::ReadableStream>,
    options: &JsValue,
) -> JsResult<JsValue> {
    let s = mine(ctx, "ReadableStream", this)?;
    if !member(ctx, options, "mode")?.is_undefined() {
        return Err(type_error("there is no reading into a buffer of one's own"));
    }
    let r = reader(ctx, &s)?;
    attach::<host::ReadableStreamDefaultReader>(ctx, "ReadableStreamDefaultReader", &r)
}

fn mine_reader(ctx: &mut Context, this: H<host::ReadableStreamDefaultReader>) -> JsResult<State> {
    mine(ctx, "ReadableStreamDefaultReader", this)
}

pub(in crate::dom) fn reader_ended(
    ctx: &mut Context,
    this: H<host::ReadableStreamDefaultReader>,
) -> JsResult<JsValue> {
    let r = mine_reader(ctx, this)?;
    Ok(ended(ctx, &r)?.into())
}

pub(in crate::dom) fn reader_read(
    ctx: &mut Context,
    this: H<host::ReadableStreamDefaultReader>,
) -> JsResult<JsValue> {
    let r = mine_reader(ctx, this)?;
    if at(ctx, &r, OF)?.is_none() {
        let e = type_error_value(ctx, "it reads no stream")?;
        return Ok(rejected(ctx, e)?.into());
    }
    Ok(read_promise(ctx, &r)?.into())
}

pub(in crate::dom) fn reader_cancel(
    ctx: &mut Context,
    this: H<host::ReadableStreamDefaultReader>,
    why: JsValue,
) -> JsResult<JsValue> {
    let r = mine_reader(ctx, this)?;
    let Some(s) = at(ctx, &r, OF)? else {
        let e = type_error_value(ctx, "it reads no stream")?;
        return Ok(rejected(ctx, e)?.into());
    };
    Ok(cancel(ctx, &s, why)?.into())
}

pub(in crate::dom) fn reader_release(
    ctx: &mut Context,
    this: H<host::ReadableStreamDefaultReader>,
) -> JsResult<()> {
    let r = mine_reader(ctx, this)?;
    release(ctx, &r)
}

// -- iteration ---------------------------------------------------------------------------------

/// Of an iterator: its reader, what it does now, whether it is over, and whether to leave
/// the stream as it is when it is left early.
const GOES_OVER: u32 = 1;
const NOW: u32 = 2;
const OVER: u32 = 3;
const LEAVES: u32 = 4;

/// `for await (let piece of stream)`.
pub(in crate::dom) fn iterate(
    ctx: &mut Context,
    this: H<host::ReadableStream>,
    options: &JsValue,
) -> JsResult<JsValue> {
    let s = mine(ctx, "ReadableStream", this)?;
    let leaves = member(ctx, options, "preventCancel")?.to_boolean();
    let r = reader(ctx, &s)?;
    let i = state(ctx, OTHER)?;
    put(ctx, &i, GOES_OVER, r)?;
    put(ctx, &i, LEAVES, leaves)?;
    let proto = ctx.intrinsics().objects().iterator_prototypes();
    let proto = proto.async_iterator();
    let o = JsObject::from_proto_and_data(proto, boa_engine::builtins::object::OrdinaryObject);
    let next = native(
        ctx,
        |_, with, ctx| {
            let [i, ..] = with else {
                return Ok(JsValue::undefined());
            };
            let after: Native = |_, with, ctx| match with {
                [i, ..] => next(ctx, i),
                _ => Ok(JsValue::undefined()),
            };
            one_after_another(ctx, i, after)
        },
        std::slice::from_ref(&i),
    );
    let leave = native(
        ctx,
        |v, with, ctx| {
            let [i, ..] = with else {
                return Ok(JsValue::undefined());
            };
            let kept = state(ctx, OTHER)?;
            put(ctx, &kept, VALUE, v.clone())?;
            let after: Native = |_, with, ctx| match with {
                [i, v, ..] => leave(ctx, i, v),
                _ => Ok(JsValue::undefined()),
            };
            one_after(ctx, i, &[i.clone(), kept], after)
        },
        &[i],
    );
    for (name, f) in [("next", next), ("return", leave)] {
        let name = PropertyKey::from(JsString::from(name));
        o.create_data_property_or_throw(name, f, ctx)?;
    }
    Ok(o.into())
}

fn one_after_another(ctx: &mut Context, i: &State, f: Native) -> JsResult<JsValue> {
    one_after(ctx, i, std::slice::from_ref(i), f)
}

/// Do this once what the iterator does now is done.
fn one_after(ctx: &mut Context, i: &State, with: &[State], f: Native) -> JsResult<JsValue> {
    let now = match at(ctx, i, NOW)? {
        Some(p) => JsPromise::from_object(p)?,
        None => resolved(ctx)?,
    };
    let p = upon(ctx, &now, with, f, f)?;
    put(ctx, i, NOW, p.clone())?;
    Ok(p.into())
}

fn next(ctx: &mut Context, i: &State) -> JsResult<JsValue> {
    if is(ctx, i, OVER)? {
        return result(ctx, JsValue::undefined(), true);
    }
    let r = of(ctx, i, GOES_OVER)?;
    let d = deferred(ctx)?;
    let p = promise_of(ctx, &d)?;
    read(
        ctx,
        &r,
        &[d, i.clone(), r.clone()],
        |chunk, with, ctx| {
            let v = result(ctx, chunk.clone(), false)?;
            if let [d, ..] = with {
                resolve(ctx, d, v)?;
            }
            Ok(JsValue::undefined())
        },
        |_, with, ctx| {
            if let [d, i, r] = with {
                put(ctx, i, OVER, true)?;
                release(ctx, r)?;
                let v = result(ctx, JsValue::undefined(), true)?;
                resolve(ctx, d, v)?;
            }
            Ok(JsValue::undefined())
        },
        |why, with, ctx| {
            if let [d, i, r] = with {
                put(ctx, i, OVER, true)?;
                release(ctx, r)?;
                reject(ctx, d, why.clone())?;
            }
            Ok(JsValue::undefined())
        },
    )?;
    Ok(p.into())
}

fn leave(ctx: &mut Context, i: &State, kept: &State) -> JsResult<JsValue> {
    let v = get(ctx, kept, VALUE)?;
    let over = is(ctx, i, OVER)?;
    put(ctx, i, OVER, true)?;
    if over {
        return result(ctx, v, true);
    }
    let r = of(ctx, i, GOES_OVER)?;
    let s = of(ctx, &r, OF)?;
    let stopped = if is(ctx, i, LEAVES)? {
        resolved(ctx)?
    } else {
        cancel(ctx, &s, v)?
    };
    release(ctx, &r)?;
    let p = upon(
        ctx,
        &stopped,
        std::slice::from_ref(kept),
        |_, with, ctx| match with {
            [kept, ..] => {
                let v = get(ctx, kept, VALUE)?;
                result(ctx, v, true)
            }
            _ => Ok(JsValue::undefined()),
        },
        again,
    )?;
    Ok(p.into())
}

// -- made of other things ------------------------------------------------------------------------

/// `ReadableStream.from(iterable)`.
pub(in crate::dom) fn from(ctx: &mut Context, over: &JsValue) -> JsResult<JsValue> {
    let Some(o) = over.as_object() else {
        return Err(type_error("that cannot be gone over"));
    };
    let mut f = o.get(boa_engine::JsSymbol::async_iterator(), ctx)?;
    if f.is_null_or_undefined() {
        f = o.get(boa_engine::JsSymbol::iterator(), ctx)?;
    }
    if !f.is_callable() {
        return Err(type_error("that cannot be gone over"));
    }
    let Some(iterator) = call(ctx, &f, over, &[])?.as_object() else {
        return Err(type_error("that cannot be gone over"));
    };
    let kept = state(ctx, OTHER)?;
    put(ctx, &kept, VALUE, iterator)?;
    let mut source = Source::native(
        ctx,
        |_, with, ctx| {
            let [kept, ..] = with else {
                return Ok(JsValue::undefined());
            };
            let i = get(ctx, kept, VALUE)?;
            let f = method(ctx, &i, "next")?;
            let step = promised(ctx, &f, &i, &[])?;
            let took: Native = |step, with, ctx| {
                let [kept, ..] = with else {
                    return Ok(JsValue::undefined());
                };
                if !step.is_object() {
                    return Err(type_error("that is no step of an iterator"));
                }
                let done = member(ctx, step, "done")?.to_boolean();
                let v = member(ctx, step, "value")?;
                let v = JsPromise::resolve(v, ctx)?;
                let c = of(ctx, kept, MEASURE)?;
                let p = if done {
                    close_controller(ctx, &c)?;
                    resolved(ctx)?
                } else {
                    let give_it: Native = |v, with, ctx| {
                        if let [c, ..] = with {
                            give(ctx, c, v.clone())?;
                        }
                        Ok(JsValue::undefined())
                    };
                    upon(ctx, &v, &[c], give_it, again)?
                };
                Ok(p.into())
            };
            Ok(upon(ctx, &step, std::slice::from_ref(kept), took, again)?.into())
        },
        |why, with, ctx| {
            let [kept, ..] = with else {
                return Ok(JsValue::undefined());
            };
            let i = get(ctx, kept, VALUE)?;
            let f = method(ctx, &i, "return")?;
            call(ctx, &f, &i, std::slice::from_ref(why))
        },
        std::slice::from_ref(&kept),
    );
    source.high = 0.0;
    let s = open(ctx, source)?;
    let c = controller(ctx, &s)?;
    put(ctx, &kept, MEASURE, c)?;
    show(ctx, &s)
}

/// A stream of bytes that are all here.
pub(in crate::dom) fn of_bytes(ctx: &mut Context, bytes: Vec<u8>) -> JsResult<JsValue> {
    let source = Source::native(ctx, nothing, nothing, &[]);
    let s = open(ctx, source)?;
    let c = controller(ctx, &s)?;
    if !bytes.is_empty() {
        let chunk = boa::bytes_out(ctx, rt::Bytes(bytes), "Uint8Array")?;
        give(ctx, &c, chunk)?;
    }
    close_controller(ctx, &c)?;
    show(ctx, &s)
}

/// The most of a body that waits for the page to read it.
const MOST_UNREAD: f64 = (32 << 20) as f64;

/// A stream of what the network has to say, and what fills it.
pub(in crate::dom) fn fed(ctx: &mut Context, fetch: u32) -> JsResult<(JsValue, JsValue)> {
    let from = state(ctx, OTHER)?;
    put(ctx, &from, VALUE, fetch)?;
    let mut source = Source::native(
        ctx,
        nothing,
        |_, with, ctx| {
            if let [from, ..] = with {
                let fetch = get(ctx, from, VALUE)?.to_u32(ctx)?;
                boa::host_of::<Page>(ctx)?.borrow_mut().forget(fetch);
            }
            Ok(JsValue::undefined())
        },
        &[from],
    );
    source.size = native(ctx, |chunk, _, ctx| member(ctx, chunk, "byteLength"), &[]).into();
    let s = open(ctx, source)?;
    let c = controller(ctx, &s)?;
    Ok((show(ctx, &s)?, c.into()))
}

/// Something more has come. Returns whether there is still room.
pub(in crate::dom) fn feed(ctx: &mut Context, filler: &JsValue, bytes: Vec<u8>) -> JsResult<bool> {
    let Some(c) = filler.as_object().filter(|_| !bytes.is_empty()) else {
        return Ok(true);
    };
    let chunk = boa::bytes_out(ctx, rt::Bytes(bytes), "Uint8Array")?;
    give(ctx, &c, chunk)?;
    Ok(get(ctx, &c, TOTAL)?.to_number(ctx)? <= MOST_UNREAD)
}

/// Nothing more comes, for this reason if there is one.
pub(in crate::dom) fn fed_up(
    ctx: &mut Context,
    filler: &JsValue,
    why: Option<JsValue>,
) -> JsResult<()> {
    let Some(c) = filler.as_object() else {
        return Ok(());
    };
    match why {
        Some(why) => fail_controller(ctx, &c, why),
        None => close_controller(ctx, &c),
    }
}

/// Whether anybody has read from a stream, or does.
pub(in crate::dom) fn is_taken(ctx: &mut Context, shown: &JsValue) -> JsResult<(bool, bool)> {
    let s = known(ctx, shown, READABLE)?;
    Ok((is(ctx, &s, DISTURBED)?, is_locked(ctx, &s)?))
}

/// All that is still to come from a stream, as a promise of a list of its pieces.
pub(in crate::dom) fn all_of(ctx: &mut Context, shown: &JsValue) -> JsResult<JsPromise> {
    fn go_on(ctx: &mut Context, r: &State, d: &State, list: &State) -> JsResult<()> {
        read(
            ctx,
            r,
            &[r.clone(), d.clone(), list.clone()],
            |chunk, with, ctx| {
                if let [_, _, list] = with {
                    JsArray::from_object(list.clone())?.push(chunk.clone(), ctx)?;
                }
                // Not at once: a stream with all in it would go deeper with every piece.
                soon(ctx, with, |_, with, ctx| {
                    if let [r, d, list] = with {
                        go_on(ctx, r, d, list)?;
                    }
                    Ok(JsValue::undefined())
                })?;
                Ok(JsValue::undefined())
            },
            |_, with, ctx| {
                if let [_, d, list] = with {
                    resolve(ctx, d, list.clone().into())?;
                }
                Ok(JsValue::undefined())
            },
            |why, with, ctx| {
                if let [_, d, _] = with {
                    reject(ctx, d, why.clone())?;
                }
                Ok(JsValue::undefined())
            },
        )
    }
    let s = known(ctx, shown, READABLE)?;
    let r = reader(ctx, &s)?;
    let d = deferred(ctx)?;
    let p = promise_of(ctx, &d)?;
    let list = JsObject::from(JsArray::new(ctx)?);
    go_on(ctx, &r, &d, &list)?;
    Ok(p)
}

// -- two of one ------------------------------------------------------------------------------------

/// Of a stream that is split: its reader, whether it is read from now and is to be again,
/// and of each branch its controller, whether it is wanted no more, and why; and what is
/// settled when neither is.
const TEE_READER: u32 = 1;
const TEE_READS: u32 = 2;
const TEE_AGAIN: u32 = 3;
const TEE_DONE: u32 = 4;
const TEE_OF: u32 = 5;
const TEE_BRANCH: u32 = 10;
const TEE_CANCELED: u32 = 12;
const TEE_WHY: u32 = 14;

pub(super) fn split(ctx: &mut Context, s: &State) -> JsResult<[State; 2]> {
    let r = reader(ctx, s)?;
    let t = state(ctx, OTHER)?;
    put(ctx, &t, TEE_READER, r.clone())?;
    put(ctx, &t, TEE_OF, s.clone())?;
    let done = deferred(ctx)?;
    let p = promise_of(ctx, &done)?;
    handled(ctx, &p)?;
    put(ctx, &t, TEE_DONE, done)?;
    let first = branch(ctx, &t, |why, with, ctx| match with {
        [t, ..] => canceled(ctx, t, 0, why),
        _ => Ok(JsValue::undefined()),
    })?;
    let second = branch(ctx, &t, |why, with, ctx| match with {
        [t, ..] => canceled(ctx, t, 1, why),
        _ => Ok(JsValue::undefined()),
    })?;
    for (n, b) in [(0, &first), (1, &second)] {
        let c = controller(ctx, b)?;
        put(ctx, &t, TEE_BRANCH + n, c)?;
    }
    let ended = ended(ctx, &r)?;
    upon(ctx, &ended, &[t], nothing, |why, with, ctx| {
        if let [t, ..] = with {
            for n in 0..2 {
                let c = of(ctx, t, TEE_BRANCH + n)?;
                fail_controller(ctx, &c, why.clone())?;
            }
            tee_is_done(ctx, t)?;
        }
        Ok(JsValue::undefined())
    })?;
    Ok([first, second])
}

fn branch(ctx: &mut Context, t: &State, cancel: Native) -> JsResult<State> {
    let pull: Native = |_, with, ctx| {
        if let [t, ..] = with {
            tee_pull(ctx, t)?;
        }
        Ok(JsValue::undefined())
    };
    let source = Source::native(ctx, pull, cancel, std::slice::from_ref(t));
    open(ctx, source)
}

fn tee_is_done(ctx: &mut Context, t: &State) -> JsResult<()> {
    if !is(ctx, t, TEE_CANCELED)? || !is(ctx, t, TEE_CANCELED + 1)? {
        let done = of(ctx, t, TEE_DONE)?;
        if waits(ctx, &done)? {
            resolve(ctx, &done, JsValue::undefined())?;
        }
    }
    Ok(())
}

fn canceled(ctx: &mut Context, t: &State, n: u32, why: &JsValue) -> JsResult<JsValue> {
    put(ctx, t, TEE_CANCELED + n, true)?;
    put(ctx, t, TEE_WHY + n, why.clone())?;
    let done = of(ctx, t, TEE_DONE)?;
    if is(ctx, t, TEE_CANCELED + 1 - n)? {
        let (a, b) = (get(ctx, t, TEE_WHY)?, get(ctx, t, TEE_WHY + 1)?);
        let both = pair(ctx, a, b);
        let s = of(ctx, t, TEE_OF)?;
        let p = cancel(ctx, &s, both)?;
        if waits(ctx, &done)? {
            resolve(ctx, &done, p.into())?;
        }
    }
    Ok(promise_of(ctx, &done)?.into())
}

fn tee_pull(ctx: &mut Context, t: &State) -> JsResult<()> {
    if is(ctx, t, TEE_READS)? {
        return put(ctx, t, TEE_AGAIN, true);
    }
    put(ctx, t, TEE_READS, true)?;
    let r = of(ctx, t, TEE_READER)?;
    read(
        ctx,
        &r,
        std::slice::from_ref(t),
        |chunk, with, ctx| {
            let kept = state(ctx, OTHER)?;
            put(ctx, &kept, VALUE, chunk.clone())?;
            let mut with = with.to_vec();
            with.push(kept);
            soon(ctx, &with, |_, with, ctx| {
                let [t, kept] = with else {
                    return Ok(JsValue::undefined());
                };
                put(ctx, t, TEE_AGAIN, false)?;
                for n in 0..2 {
                    if !is(ctx, t, TEE_CANCELED + n)? {
                        let c = of(ctx, t, TEE_BRANCH + n)?;
                        let chunk = get(ctx, kept, VALUE)?;
                        give(ctx, &c, chunk)?;
                    }
                }
                put(ctx, t, TEE_READS, false)?;
                if is(ctx, t, TEE_AGAIN)? {
                    tee_pull(ctx, t)?;
                }
                Ok(JsValue::undefined())
            })?;
            Ok(JsValue::undefined())
        },
        |_, with, ctx| {
            if let [t, ..] = with {
                put(ctx, t, TEE_READS, false)?;
                for n in 0..2 {
                    if !is(ctx, t, TEE_CANCELED + n)? {
                        let c = of(ctx, t, TEE_BRANCH + n)?;
                        close_controller(ctx, &c)?;
                    }
                }
                tee_is_done(ctx, t)?;
            }
            Ok(JsValue::undefined())
        },
        |_, with, ctx| {
            if let [t, ..] = with {
                put(ctx, t, TEE_READS, false)?;
            }
            Ok(JsValue::undefined())
        },
    )
}

/// `stream.tee()`.
pub(in crate::dom) fn tee(ctx: &mut Context, this: H<host::ReadableStream>) -> JsResult<JsValue> {
    let s = mine(ctx, "ReadableStream", this)?;
    let [a, b] = split(ctx, &s)?;
    let (a, b) = (show(ctx, &a)?, show(ctx, &b)?);
    Ok(pair(ctx, a, b))
}

/// The same for the object of a stream.
pub(in crate::dom) fn tee_shown(ctx: &mut Context, shown: &JsValue) -> JsResult<[JsValue; 2]> {
    let s = known(ctx, shown, READABLE)?;
    let [a, b] = split(ctx, &s)?;
    Ok([show(ctx, &a)?, show(ctx, &b)?])
}

/// The state of an object that is to be a stream.
pub(super) fn known_readable(ctx: &mut Context, shown: &JsValue) -> JsResult<State> {
    known(ctx, shown, READABLE)
}

/// Have a stream be one that somebody has read.
pub(in crate::dom) fn take(ctx: &mut Context, shown: &JsValue) -> JsResult<()> {
    let s = known(ctx, shown, READABLE)?;
    disturb(ctx, &s)
}
