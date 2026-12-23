//! `WritableStream`, its writers, and what it fills.

use super::*;
use crate::dom::events;

/// Of a stream: how it stands, who writes to it, why it failed, its controller, the writes
/// that wait, the one that is being done, a close that waits, one that is being done, an
/// abort that waits, and whether there is as much in it as there is to be.
const STANDS: u32 = 1;
const WRITTEN_BY: u32 = 2;
const WHY: u32 = 3;
const CONTROLLER: u32 = 4;
const WRITES: u32 = 5;
const WRITE_NOW: u32 = 6;
const CLOSE: u32 = 7;
const CLOSE_NOW: u32 = 8;
const ABORT: u32 = 9;
const FULL: u32 = 10;

/// How it stands.
const OPEN: f64 = 0.0;
const FAILING: f64 = 1.0;
const FAILED: f64 = 2.0;
const CLOSED: f64 = 3.0;

/// Of a writer: its stream, what is settled when that ends, and when it takes more.
const OF: u32 = 1;
const ENDED: u32 = 2;
const READY: u32 = 3;

/// Of a controller, beside what all have.
const WRITE: u32 = 9;
const FINISH: u32 = 10;
const GIVE_UP: u32 = 11;
const SIGNAL: u32 = 12;

/// Of an entry in its queue that is no piece but the end.
const IS_END: u32 = 3;

/// Of an abort that waits.
const PROMISED: u32 = 1;
const REASON: u32 = 2;
const WAS_FAILING: u32 = 3;

/// What a stream is written to.
pub(super) struct Sink {
    pub this: JsValue,
    pub start: JsValue,
    pub write: JsValue,
    pub close: JsValue,
    pub abort: JsValue,
    pub high: f64,
    pub size: JsValue,
}

// -- streams ------------------------------------------------------------------------------

fn stands(ctx: &mut Context, s: &State) -> JsResult<f64> {
    number(ctx, s, STANDS)
}

pub(super) fn is_writable(ctx: &mut Context, s: &State) -> JsResult<bool> {
    Ok(stands(ctx, s)? == OPEN)
}

pub(super) fn write_error(ctx: &mut Context, s: &State) -> JsResult<Option<JsValue>> {
    let stands = stands(ctx, s)?;
    Ok(if stands == FAILED || stands == FAILING {
        Some(get(ctx, s, WHY)?)
    } else {
        None
    })
}

/// It has been closed, or is about to be.
pub(super) fn is_closing(ctx: &mut Context, s: &State) -> JsResult<bool> {
    Ok(stands(ctx, s)? == CLOSED || is(ctx, s, CLOSE)? || is(ctx, s, CLOSE_NOW)?)
}

/// Make a stream to a sink, and start it.
pub(super) fn open_to(ctx: &mut Context, sink: Sink) -> JsResult<State> {
    let s = state(ctx, WRITABLE)?;
    put(ctx, &s, STANDS, OPEN)?;
    let writes = line(ctx)?;
    put(ctx, &s, WRITES, writes)?;
    let c = state(ctx, SINK)?;
    reset_queue(ctx, &c)?;
    for (slot, v) in [
        (STREAM, s.clone().into()),
        (THIS, sink.this.clone()),
        (WRITE, sink.write),
        (FINISH, sink.close),
        (GIVE_UP, sink.abort),
        (HIGH, sink.high.into()),
        (SIZE, sink.size),
    ] {
        put(ctx, &c, slot, v)?;
    }
    put(ctx, &s, CONTROLLER, c.clone())?;
    let shown = if sink.this.is_undefined() {
        JsValue::undefined()
    } else {
        let page = boa::host_of::<Page>(ctx)?;
        let signal = page.borrow_mut().new_signal();
        let signal = boa::wrap::<Page, host::AbortSignal>(ctx, "AbortSignal", from_key(signal))?;
        put(ctx, &c, SIGNAL, signal)?;
        attach::<host::WritableStreamDefaultController>(ctx, "WritableStreamDefaultController", &c)?
    };
    put(ctx, &c, SELF, shown.clone())?;
    let full = wants(ctx, &c)? <= 0.0;
    set_full(ctx, &s, full)?;
    let began = call(ctx, &sink.start, &sink.this, &[shown])?;
    let began = JsPromise::resolve(began, ctx)?;
    upon(
        ctx,
        &began,
        &[c],
        |_, with, ctx| {
            if let [c, ..] = with {
                put(ctx, c, STARTED, true)?;
                go_on(ctx, c)?;
            }
            Ok(JsValue::undefined())
        },
        |why, with, ctx| {
            if let [c, ..] = with {
                put(ctx, c, STARTED, true)?;
                let s = of(ctx, c, STREAM)?;
                deal_with(ctx, &s, why.clone())?;
            }
            Ok(JsValue::undefined())
        },
    )?;
    Ok(s)
}

/// `new WritableStream(sink, strategy)`.
pub(in crate::dom) fn new_writable(
    ctx: &mut Context,
    sink: &JsValue,
    says: &JsValue,
) -> JsResult<H<host::WritableStream>> {
    if !sink.is_undefined() && !sink.is_object() {
        return Err(type_error("that is nothing to write to"));
    }
    if !member(ctx, sink, "type")?.is_undefined() {
        let e = JsNativeError::range().with_message("there is no such type of stream");
        return Err(e.into());
    }
    let (high, size) = strategy(ctx, says, 1.0)?;
    let this = if sink.is_undefined() {
        JsObject::with_object_proto(ctx.intrinsics()).into()
    } else {
        sink.clone()
    };
    let sink = Sink {
        start: method(ctx, &this, "start")?,
        write: method(ctx, &this, "write")?,
        close: method(ctx, &this, "close")?,
        abort: method(ctx, &this, "abort")?,
        this,
        high,
        size,
    };
    let s = open_to(ctx, sink)?;
    make(ctx, "WritableStream", &s)
}

/// The object for a stream that this side has made.
pub(super) fn show_writable(ctx: &mut Context, s: &State) -> JsResult<JsValue> {
    let had = get(ctx, s, MADE)?;
    if had.is_object() {
        return Ok(had);
    }
    let shown = attach::<host::WritableStream>(ctx, "WritableStream", s)?;
    put(ctx, s, MADE, shown.clone())?;
    Ok(shown)
}

pub(super) fn is_written(ctx: &mut Context, s: &State) -> JsResult<bool> {
    is(ctx, s, WRITTEN_BY)
}

/// WritableStreamAbort.
pub(super) fn abort(ctx: &mut Context, s: &State, why: JsValue) -> JsResult<JsPromise> {
    let ended = |stands: f64| stands == CLOSED || stands == FAILED;
    if ended(stands(ctx, s)?) {
        return resolved(ctx);
    }
    let c = of(ctx, s, CONTROLLER)?;
    let signal = get(ctx, &c, SIGNAL)?;
    if signal.is_object() {
        let page = boa::host_of::<Page>(ctx)?;
        let signal = boa::this_handle::<Page, host::AbortSignal>(ctx, &signal, "AbortSignal")?;
        events::signal_abort(ctx, &page, key(signal), why.clone())?;
        // What listens to it may have done anything.
        if ended(stands(ctx, s)?) {
            return resolved(ctx);
        }
    }
    if let Some(had) = at(ctx, s, ABORT)? {
        let d = of(ctx, &had, PROMISED)?;
        return promise_of(ctx, &d);
    }
    let failing = stands(ctx, s)? == FAILING;
    let d = deferred(ctx)?;
    let a = state(ctx, OTHER)?;
    put(ctx, &a, PROMISED, d.clone())?;
    let reason = if failing {
        JsValue::undefined()
    } else {
        why.clone()
    };
    put(ctx, &a, REASON, reason)?;
    put(ctx, &a, WAS_FAILING, failing)?;
    put(ctx, s, ABORT, a)?;
    if !failing {
        start_failing(ctx, s, why)?;
    }
    promise_of(ctx, &d)
}

/// WritableStreamClose.
pub(super) fn close(ctx: &mut Context, s: &State) -> JsResult<JsPromise> {
    let stands = stands(ctx, s)?;
    if stands == CLOSED || stands == FAILED {
        let e = type_error_value(ctx, "that stream has ended")?;
        return rejected(ctx, e);
    }
    let d = deferred(ctx)?;
    put(ctx, s, CLOSE, d.clone())?;
    if let Some(w) = at(ctx, s, WRITTEN_BY)?
        && is(ctx, s, FULL)?
        && stands == OPEN
    {
        ready_now(ctx, &w)?;
    }
    let c = of(ctx, s, CONTROLLER)?;
    let entry = state(ctx, OTHER)?;
    put(ctx, &entry, IS_END, true)?;
    let q = of(ctx, &c, QUEUE)?;
    push(ctx, &q, entry)?;
    go_on(ctx, &c)?;
    promise_of(ctx, &d)
}

fn ready_now(ctx: &mut Context, w: &State) -> JsResult<()> {
    let ready = of(ctx, w, READY)?;
    if waits(ctx, &ready)? {
        resolve(ctx, &ready, JsValue::undefined())?;
    }
    Ok(())
}

/// Reject one of a writer's promises, or put one in its place that is.
fn reject_in(ctx: &mut Context, w: &State, slot: u32, why: JsValue) -> JsResult<()> {
    let d = of(ctx, w, slot)?;
    if waits(ctx, &d)? {
        reject(ctx, &d, why)
    } else {
        let d = deferred_rejected(ctx, why)?;
        put(ctx, w, slot, d)
    }
}

/// WritableStreamDealWithRejection.
fn deal_with(ctx: &mut Context, s: &State, why: JsValue) -> JsResult<()> {
    if stands(ctx, s)? == OPEN {
        start_failing(ctx, s, why)
    } else {
        finish_failing(ctx, s)
    }
}

/// WritableStreamStartErroring.
fn start_failing(ctx: &mut Context, s: &State, why: JsValue) -> JsResult<()> {
    put(ctx, s, STANDS, FAILING)?;
    put(ctx, s, WHY, why.clone())?;
    if let Some(w) = at(ctx, s, WRITTEN_BY)? {
        reject_in(ctx, &w, READY, why)?;
    }
    let c = of(ctx, s, CONTROLLER)?;
    if !is(ctx, s, WRITE_NOW)? && !is(ctx, s, CLOSE_NOW)? && is(ctx, &c, STARTED)? {
        finish_failing(ctx, s)?;
    }
    Ok(())
}

/// WritableStreamFinishErroring.
fn finish_failing(ctx: &mut Context, s: &State) -> JsResult<()> {
    put(ctx, s, STANDS, FAILED)?;
    let c = of(ctx, s, CONTROLLER)?;
    reset_queue(ctx, &c)?;
    let why = get(ctx, s, WHY)?;
    let writes = of(ctx, s, WRITES)?;
    while let Some(d) = shift(ctx, &writes)?.and_then(|d| d.as_object()) {
        reject(ctx, &d, why.clone())?;
    }
    let Some(a) = at(ctx, s, ABORT)? else {
        return reject_close(ctx, s);
    };
    put(ctx, s, ABORT, JsValue::undefined())?;
    let d = of(ctx, &a, PROMISED)?;
    if is(ctx, &a, WAS_FAILING)? {
        reject(ctx, &d, why)?;
        return reject_close(ctx, s);
    }
    let (f, this) = (get(ctx, &c, GIVE_UP)?, get(ctx, &c, THIS)?);
    let reason = get(ctx, &a, REASON)?;
    let done = promised(ctx, &f, &this, &[reason])?;
    forget(ctx, &c)?;
    upon(
        ctx,
        &done,
        &[s.clone(), d],
        |_, with, ctx| {
            if let [s, d] = with {
                resolve(ctx, d, JsValue::undefined())?;
                reject_close(ctx, s)?;
            }
            Ok(JsValue::undefined())
        },
        |why, with, ctx| {
            if let [s, d] = with {
                reject(ctx, d, why.clone())?;
                reject_close(ctx, s)?;
            }
            Ok(JsValue::undefined())
        },
    )?;
    Ok(())
}

/// WritableStreamRejectCloseAndClosedPromiseIfNeeded.
fn reject_close(ctx: &mut Context, s: &State) -> JsResult<()> {
    let why = get(ctx, s, WHY)?;
    if let Some(d) = at(ctx, s, CLOSE)? {
        put(ctx, s, CLOSE, JsValue::undefined())?;
        reject(ctx, &d, why.clone())?;
    }
    if let Some(w) = at(ctx, s, WRITTEN_BY)? {
        reject_in(ctx, &w, ENDED, why)?;
    }
    Ok(())
}

/// WritableStreamUpdateBackpressure.
fn set_full(ctx: &mut Context, s: &State, full: bool) -> JsResult<()> {
    if let Some(w) = at(ctx, s, WRITTEN_BY)?
        && full != is(ctx, s, FULL)?
    {
        if full {
            let d = deferred(ctx)?;
            let p = promise_of(ctx, &d)?;
            handled(ctx, &p)?;
            put(ctx, &w, READY, d)?;
        } else {
            ready_now(ctx, &w)?;
        }
    }
    put(ctx, s, FULL, full)
}

// -- controllers ----------------------------------------------------------------------------

fn wants(ctx: &mut Context, c: &State) -> JsResult<f64> {
    Ok(number(ctx, c, HIGH)? - number(ctx, c, TOTAL)?)
}

fn forget(ctx: &mut Context, c: &State) -> JsResult<()> {
    for slot in [WRITE, FINISH, GIVE_UP, SIZE] {
        put(ctx, c, slot, JsValue::undefined())?;
    }
    Ok(())
}

/// WritableStreamDefaultControllerAdvanceQueueIfNeeded.
fn go_on(ctx: &mut Context, c: &State) -> JsResult<()> {
    let s = of(ctx, c, STREAM)?;
    if !is(ctx, c, STARTED)? || is(ctx, &s, WRITE_NOW)? {
        return Ok(());
    }
    if stands(ctx, &s)? == FAILING {
        return finish_failing(ctx, &s);
    }
    if queued(ctx, c)? == 0 {
        return Ok(());
    }
    let q = of(ctx, c, QUEUE)?;
    let Some(entry) = front(ctx, &q)?.as_object() else {
        return Ok(());
    };
    if is(ctx, &entry, IS_END)? {
        finish(ctx, &s, c)
    } else {
        let chunk = get(ctx, &entry, VALUE)?;
        write_next(ctx, &s, c, chunk)
    }
}

/// WritableStreamDefaultControllerProcessClose.
fn finish(ctx: &mut Context, s: &State, c: &State) -> JsResult<()> {
    let d = get(ctx, s, CLOSE)?;
    put(ctx, s, CLOSE_NOW, d)?;
    put(ctx, s, CLOSE, JsValue::undefined())?;
    let q = of(ctx, c, QUEUE)?;
    shift(ctx, &q)?;
    let (f, this) = (get(ctx, c, FINISH)?, get(ctx, c, THIS)?);
    let done = promised(ctx, &f, &this, &[])?;
    forget(ctx, c)?;
    upon(
        ctx,
        &done,
        std::slice::from_ref(s),
        |_, with, ctx| {
            if let [s, ..] = with {
                closed(ctx, s)?;
            }
            Ok(JsValue::undefined())
        },
        |why, with, ctx| {
            if let [s, ..] = with {
                let d = of(ctx, s, CLOSE_NOW)?;
                put(ctx, s, CLOSE_NOW, JsValue::undefined())?;
                reject(ctx, &d, why.clone())?;
                if let Some(a) = at(ctx, s, ABORT)? {
                    put(ctx, s, ABORT, JsValue::undefined())?;
                    let d = of(ctx, &a, PROMISED)?;
                    reject(ctx, &d, why.clone())?;
                }
                deal_with(ctx, s, why.clone())?;
            }
            Ok(JsValue::undefined())
        },
    )?;
    Ok(())
}

/// WritableStreamFinishInFlightClose.
fn closed(ctx: &mut Context, s: &State) -> JsResult<()> {
    let d = of(ctx, s, CLOSE_NOW)?;
    put(ctx, s, CLOSE_NOW, JsValue::undefined())?;
    resolve(ctx, &d, JsValue::undefined())?;
    if stands(ctx, s)? == FAILING {
        put(ctx, s, WHY, JsValue::undefined())?;
        if let Some(a) = at(ctx, s, ABORT)? {
            put(ctx, s, ABORT, JsValue::undefined())?;
            let d = of(ctx, &a, PROMISED)?;
            resolve(ctx, &d, JsValue::undefined())?;
        }
    }
    put(ctx, s, STANDS, CLOSED)?;
    if let Some(w) = at(ctx, s, WRITTEN_BY)? {
        let ended = of(ctx, &w, ENDED)?;
        if waits(ctx, &ended)? {
            resolve(ctx, &ended, JsValue::undefined())?;
        }
    }
    Ok(())
}

/// WritableStreamDefaultControllerProcessWrite.
fn write_next(ctx: &mut Context, s: &State, c: &State, chunk: JsValue) -> JsResult<()> {
    let writes = of(ctx, s, WRITES)?;
    let d = shift(ctx, &writes)?.unwrap_or_default();
    put(ctx, s, WRITE_NOW, d)?;
    let (f, this) = (get(ctx, c, WRITE)?, get(ctx, c, THIS)?);
    let shown = get(ctx, c, SELF)?;
    let done = promised(ctx, &f, &this, &[chunk, shown])?;
    upon(
        ctx,
        &done,
        &[s.clone(), c.clone()],
        |_, with, ctx| {
            let [s, c] = with else {
                return Ok(JsValue::undefined());
            };
            let d = of(ctx, s, WRITE_NOW)?;
            put(ctx, s, WRITE_NOW, JsValue::undefined())?;
            resolve(ctx, &d, JsValue::undefined())?;
            dequeue(ctx, c)?;
            if !is_closing(ctx, s)? && stands(ctx, s)? == OPEN {
                let full = wants(ctx, c)? <= 0.0;
                set_full(ctx, s, full)?;
            }
            go_on(ctx, c)?;
            Ok(JsValue::undefined())
        },
        |why, with, ctx| {
            if let [s, c] = with {
                if stands(ctx, s)? == OPEN {
                    forget(ctx, c)?;
                }
                let d = of(ctx, s, WRITE_NOW)?;
                put(ctx, s, WRITE_NOW, JsValue::undefined())?;
                reject(ctx, &d, why.clone())?;
                deal_with(ctx, s, why.clone())?;
            }
            Ok(JsValue::undefined())
        },
    )?;
    Ok(())
}

/// `controller.error()`.
pub(super) fn fail_writable(ctx: &mut Context, s: &State, why: JsValue) -> JsResult<()> {
    if stands(ctx, s)? != OPEN {
        return Ok(());
    }
    let c = of(ctx, s, CONTROLLER)?;
    forget(ctx, &c)?;
    start_failing(ctx, s, why)
}

pub(in crate::dom) fn fail_shown(
    ctx: &mut Context,
    this: H<host::WritableStreamDefaultController>,
    why: JsValue,
) -> JsResult<()> {
    let c = mine(ctx, "WritableStreamDefaultController", this)?;
    let s = of(ctx, &c, STREAM)?;
    fail_writable(ctx, &s, why)
}

pub(in crate::dom) fn signal(
    ctx: &mut Context,
    this: H<host::WritableStreamDefaultController>,
) -> JsResult<JsValue> {
    let c = mine(ctx, "WritableStreamDefaultController", this)?;
    get(ctx, &c, SIGNAL)
}

// -- writers ---------------------------------------------------------------------------------

/// SetUpWritableStreamDefaultWriter.
pub(super) fn writer(ctx: &mut Context, s: &State) -> JsResult<State> {
    if is_written(ctx, s)? {
        return Err(type_error("somebody writes to that stream already"));
    }
    let w = state(ctx, WRITER)?;
    put(ctx, &w, OF, s.clone())?;
    let stands = stands(ctx, s)?;
    let why = get(ctx, s, WHY)?;
    let ready = if stands == FAILING || stands == FAILED {
        deferred_rejected(ctx, why.clone())?
    } else if stands == OPEN && !is_closing(ctx, s)? && is(ctx, s, FULL)? {
        waiting(ctx)?
    } else {
        deferred_resolved(ctx)?
    };
    let ended = if stands == FAILED {
        deferred_rejected(ctx, why)?
    } else if stands == CLOSED {
        deferred_resolved(ctx)?
    } else {
        waiting(ctx)?
    };
    put(ctx, &w, READY, ready)?;
    put(ctx, &w, ENDED, ended)?;
    put(ctx, s, WRITTEN_BY, w.clone())?;
    Ok(w)
}

/// One that waits, and that nobody need see to when it is rejected.
fn waiting(ctx: &mut Context) -> JsResult<State> {
    let d = deferred(ctx)?;
    let p = promise_of(ctx, &d)?;
    handled(ctx, &p)?;
    Ok(d)
}

pub(super) fn writer_ready(ctx: &mut Context, w: &State) -> JsResult<JsPromise> {
    let d = of(ctx, w, READY)?;
    promise_of(ctx, &d)
}

pub(super) fn writer_ended(ctx: &mut Context, w: &State) -> JsResult<JsPromise> {
    let d = of(ctx, w, ENDED)?;
    promise_of(ctx, &d)
}

/// WritableStreamDefaultWriterWrite.
pub(super) fn write(ctx: &mut Context, w: &State, chunk: JsValue) -> JsResult<JsPromise> {
    let s = of(ctx, w, OF)?;
    let c = of(ctx, &s, CONTROLLER)?;
    let size = match measure(ctx, &c, &chunk) {
        Ok(size) => size,
        Err(e) => {
            let why = error_value(ctx, e)?;
            fail_writable(ctx, &s, why)?;
            1.0
        }
    };
    // Measuring it ran script, which may have let the stream go.
    if at(ctx, w, OF)?.is_none() {
        let e = type_error_value(ctx, "it writes to no stream")?;
        return rejected(ctx, e);
    }
    if stands(ctx, &s)? == FAILED {
        let why = get(ctx, &s, WHY)?;
        return rejected(ctx, why);
    }
    if is_closing(ctx, &s)? {
        let e = type_error_value(ctx, "that stream has ended")?;
        return rejected(ctx, e);
    }
    if stands(ctx, &s)? == FAILING {
        let why = get(ctx, &s, WHY)?;
        return rejected(ctx, why);
    }
    let d = deferred(ctx)?;
    let writes = of(ctx, &s, WRITES)?;
    push(ctx, &writes, d.clone())?;
    if let Err(e) = enqueue(ctx, &c, chunk, size) {
        let why = error_value(ctx, e)?;
        fail_writable(ctx, &s, why)?;
        return promise_of(ctx, &d);
    }
    if !is_closing(ctx, &s)? && stands(ctx, &s)? == OPEN {
        let full = wants(ctx, &c)? <= 0.0;
        set_full(ctx, &s, full)?;
    }
    go_on(ctx, &c)?;
    promise_of(ctx, &d)
}

/// WritableStreamDefaultWriterRelease.
pub(super) fn release_writer(ctx: &mut Context, w: &State) -> JsResult<()> {
    let Some(s) = at(ctx, w, OF)? else {
        return Ok(());
    };
    let why = type_error_value(ctx, "it does not write to that stream any more")?;
    reject_in(ctx, w, READY, why.clone())?;
    reject_in(ctx, w, ENDED, why)?;
    put(ctx, &s, WRITTEN_BY, JsValue::undefined())?;
    put(ctx, w, OF, JsValue::undefined())
}

pub(super) fn known_writable(ctx: &mut Context, shown: &JsValue) -> JsResult<State> {
    known(ctx, shown, WRITABLE)
}

fn mine_writable(ctx: &mut Context, this: H<host::WritableStream>) -> JsResult<State> {
    mine(ctx, "WritableStream", this)
}

pub(in crate::dom) fn writable_locked(
    ctx: &mut Context,
    this: H<host::WritableStream>,
) -> JsResult<bool> {
    let s = mine_writable(ctx, this)?;
    is_written(ctx, &s)
}

fn refused(ctx: &mut Context, why: &str) -> JsResult<JsValue> {
    let e = type_error_value(ctx, why)?;
    Ok(rejected(ctx, e)?.into())
}

pub(in crate::dom) fn writable_abort(
    ctx: &mut Context,
    this: H<host::WritableStream>,
    why: JsValue,
) -> JsResult<JsValue> {
    let s = mine_writable(ctx, this)?;
    if is_written(ctx, &s)? {
        return refused(ctx, "somebody writes to that stream");
    }
    Ok(abort(ctx, &s, why)?.into())
}

pub(in crate::dom) fn writable_close(
    ctx: &mut Context,
    this: H<host::WritableStream>,
) -> JsResult<JsValue> {
    let s = mine_writable(ctx, this)?;
    if is_written(ctx, &s)? {
        return refused(ctx, "somebody writes to that stream");
    }
    if is_closing(ctx, &s)? {
        return refused(ctx, "that stream has ended");
    }
    Ok(close(ctx, &s)?.into())
}

pub(in crate::dom) fn get_writer(
    ctx: &mut Context,
    this: H<host::WritableStream>,
) -> JsResult<JsValue> {
    let s = mine_writable(ctx, this)?;
    let w = writer(ctx, &s)?;
    attach::<host::WritableStreamDefaultWriter>(ctx, "WritableStreamDefaultWriter", &w)
}

pub(in crate::dom) fn new_writer(
    ctx: &mut Context,
    of: &JsValue,
) -> JsResult<H<host::WritableStreamDefaultWriter>> {
    let s = known(ctx, of, WRITABLE)?;
    let w = writer(ctx, &s)?;
    make(ctx, "WritableStreamDefaultWriter", &w)
}

/// What a script asks of its writer.
pub(in crate::dom) enum Asks {
    Ended,
    Ready,
    Wanted,
    Write(JsValue),
    Close,
    Abort(JsValue),
    Release,
}

pub(in crate::dom) fn ask_writer(
    ctx: &mut Context,
    this: H<host::WritableStreamDefaultWriter>,
    what: Asks,
) -> JsResult<JsValue> {
    let w = mine(ctx, "WritableStreamDefaultWriter", this)?;
    match what {
        Asks::Ended => return Ok(writer_ended(ctx, &w)?.into()),
        Asks::Ready => return Ok(writer_ready(ctx, &w)?.into()),
        Asks::Release => return release_writer(ctx, &w).map(|()| JsValue::undefined()),
        _ => {}
    }
    let Some(s) = at(ctx, &w, OF)? else {
        if matches!(what, Asks::Wanted) {
            return Err(type_error("it writes to no stream"));
        }
        return refused(ctx, "it writes to no stream");
    };
    let p = match what {
        Asks::Write(chunk) => write(ctx, &w, chunk)?,
        Asks::Abort(why) => abort(ctx, &s, why)?,
        Asks::Close if is_closing(ctx, &s)? => return refused(ctx, "that stream has ended"),
        Asks::Close => close(ctx, &s)?,
        _ => {
            let stands = stands(ctx, &s)?;
            let c = of(ctx, &s, CONTROLLER)?;
            return Ok(if stands == CLOSED {
                0.into()
            } else if stands == OPEN {
                wants(ctx, &c)?.into()
            } else {
                JsValue::null()
            });
        }
    };
    Ok(p.into())
}
