//! `pipeTo` and `pipeThrough`: from one stream into another.

use super::*;

/// Of a pipe: who reads, who writes, the promise it gave, whether it is being shut down,
/// the last write, what is not to be done at an end, what makes it stop, and what came of
/// it.
const READS: u32 = 1;
const WRITES: u32 = 2;
const DONE: u32 = 3;
const SHUTTING: u32 = 4;
const LAST: u32 = 5;
const KEEP_OPEN: u32 = 6;
const NO_ABORT: u32 = 7;
const NO_CANCEL: u32 = 8;
const SIGNAL: u32 = 9;
const LISTENER: u32 = 10;
const FAILED: u32 = 11;
const WHY: u32 = 12;
const FROM: u32 = 13;
const TO: u32 = 14;

/// `source.pipeTo(destination, options)`.
pub(in crate::dom) fn pipe_to(
    ctx: &mut Context,
    this: H<host::ReadableStream>,
    to: &JsValue,
    options: &JsValue,
) -> JsResult<JsValue> {
    let begun = begin(ctx, this, to, options);
    match begun {
        Ok(p) => Ok(p.into()),
        Err(e) => {
            let why = error_value(ctx, e)?;
            Ok(rejected(ctx, why)?.into())
        }
    }
}

/// `source.pipeThrough(transform, options)`.
pub(in crate::dom) fn pipe_through(
    ctx: &mut Context,
    this: H<host::ReadableStream>,
    through: &JsValue,
    options: &JsValue,
) -> JsResult<JsValue> {
    let out = member(ctx, through, "readable")?;
    known_readable(ctx, &out)?;
    let into = member(ctx, through, "writable")?;
    let p = begin(ctx, this, &into, options)?;
    handled(ctx, &p)?;
    Ok(out)
}

fn begin(
    ctx: &mut Context,
    this: H<host::ReadableStream>,
    to: &JsValue,
    options: &JsValue,
) -> JsResult<JsPromise> {
    let from = mine(ctx, "ReadableStream", this)?;
    let to = known_writable(ctx, to)?;
    let p = state(ctx, OTHER)?;
    for (name, slot) in [
        ("preventAbort", NO_ABORT),
        ("preventCancel", NO_CANCEL),
        ("preventClose", KEEP_OPEN),
    ] {
        let v = member(ctx, options, name)?.to_boolean();
        put(ctx, &p, slot, v)?;
    }
    let signal = member(ctx, options, "signal")?;
    if !signal.is_undefined() {
        // It is one, or this throws.
        boa::this_handle::<Page, host::AbortSignal>(ctx, &signal, "AbortSignal")?;
    }
    if is_locked(ctx, &from)? || is_written(ctx, &to)? {
        return Err(type_error("somebody has that stream already"));
    }
    let r = reader(ctx, &from)?;
    let w = writer(ctx, &to)?;
    disturb(ctx, &from)?;
    let done = deferred(ctx)?;
    let promise = promise_of(ctx, &done)?;
    for (slot, v) in [
        (READS, &r),
        (WRITES, &w),
        (DONE, &done),
        (FROM, &from),
        (TO, &to),
    ] {
        put(ctx, &p, slot, v.clone())?;
    }
    if signal.is_object() {
        put(ctx, &p, SIGNAL, signal.clone())?;
        let stop: Native = |_, with, ctx| {
            if let [p, ..] = with {
                stopped(ctx, p)?;
            }
            Ok(JsValue::undefined())
        };
        if is_stopped(ctx, &signal)? {
            stopped(ctx, &p)?;
            return Ok(promise);
        }
        let f = JsValue::from(native(ctx, stop, std::slice::from_ref(&p)));
        put(ctx, &p, LISTENER, f.clone())?;
        listen(ctx, &signal, "addEventListener", f)?;
    }
    watch(ctx, &p, &r, &w)?;
    step(ctx, &p)?;
    Ok(promise)
}

fn is_stopped(ctx: &mut Context, signal: &JsValue) -> JsResult<bool> {
    let page = boa::host_of::<Page>(ctx)?;
    let h = boa::this_handle::<Page, host::AbortSignal>(ctx, signal, "AbortSignal")?;
    let page = page.borrow();
    Ok(matches!(
        page.things.get(key(h)),
        Some(Thing::Signal { aborted: true, .. })
    ))
}

fn listen(ctx: &mut Context, signal: &JsValue, how: &str, f: JsValue) -> JsResult<()> {
    let add = method(ctx, signal, how)?;
    let abort = JsValue::from(boa_engine::js_string!("abort"));
    call(ctx, &add, signal, &[abort, f])?;
    Ok(())
}

/// The signal says to stop.
fn stopped(ctx: &mut Context, p: &State) -> JsResult<()> {
    let signal = get(ctx, p, SIGNAL)?;
    let why = member(ctx, &signal, "reason")?;
    if is(ctx, p, SHUTTING)? {
        return Ok(());
    }
    put(ctx, p, SHUTTING, true)?;
    let mut waits = Vec::new();
    let (from, to) = (of(ctx, p, FROM)?, of(ctx, p, TO)?);
    if !is(ctx, p, NO_ABORT)? && is_writable(ctx, &to)? {
        waits.push(abort(ctx, &to, why.clone())?);
    }
    if !is(ctx, p, NO_CANCEL)? && is_open(ctx, &from)? {
        waits.push(cancel(ctx, &from, why.clone())?);
    }
    let all = JsPromise::all(waits, ctx)?;
    finish_after(ctx, p, &all, Some(why))
}

/// Do what is to be done when either of them ends.
fn watch(ctx: &mut Context, p: &State, r: &State, w: &State) -> JsResult<()> {
    let only = std::slice::from_ref(p);
    let read_ends = ended(ctx, r)?;
    upon(
        ctx,
        &read_ends,
        only,
        |_, with, ctx| {
            if let [p, ..] = with {
                let to = of(ctx, p, TO)?;
                let action = if is(ctx, p, KEEP_OPEN)? || is_closing(ctx, &to)? {
                    None
                } else {
                    Some(End::Close)
                };
                shut(ctx, p, action, None)?;
            }
            Ok(JsValue::undefined())
        },
        |why, with, ctx| {
            if let [p, ..] = with {
                let action = (!is(ctx, p, NO_ABORT)?).then_some(End::Abort);
                shut(ctx, p, action, Some(why.clone()))?;
            }
            Ok(JsValue::undefined())
        },
    )?;
    let write_ends = writer_ended(ctx, w)?;
    upon(
        ctx,
        &write_ends,
        only,
        |_, with, ctx| {
            if let [p, ..] = with {
                let why = type_error_value(ctx, "what it goes into has ended")?;
                let action = (!is(ctx, p, NO_CANCEL)?).then_some(End::Cancel);
                shut(ctx, p, action, Some(why))?;
            }
            Ok(JsValue::undefined())
        },
        |why, with, ctx| {
            if let [p, ..] = with {
                let action = (!is(ctx, p, NO_CANCEL)?).then_some(End::Cancel);
                shut(ctx, p, action, Some(why.clone()))?;
            }
            Ok(JsValue::undefined())
        },
    )?;
    Ok(())
}

/// What is done to the other stream when one ends.
#[derive(Clone, Copy)]
enum End {
    Close,
    Abort,
    Cancel,
}

/// End it, once what has been read is written.
fn shut(ctx: &mut Context, p: &State, action: Option<End>, why: Option<JsValue>) -> JsResult<()> {
    if is(ctx, p, SHUTTING)? {
        return Ok(());
    }
    put(ctx, p, SHUTTING, true)?;
    if let Some(why) = &why {
        put(ctx, p, FAILED, true)?;
        put(ctx, p, WHY, why.clone())?;
    }
    let to = of(ctx, p, TO)?;
    let last = match at(ctx, p, LAST)? {
        Some(last) if is_writable(ctx, &to)? && !is_closing(ctx, &to)? => {
            JsPromise::from_object(last)?
        }
        _ => resolved(ctx)?,
    };
    let then: Native = match action {
        None => |_, with, ctx| {
            if let [p, ..] = with {
                let now = resolved(ctx)?;
                finish_with(ctx, p, &now)?;
            }
            Ok(JsValue::undefined())
        },
        Some(End::Close) => |_, with, ctx| {
            if let [p, ..] = with {
                let to = of(ctx, p, TO)?;
                let done = if is_closing(ctx, &to)? {
                    resolved(ctx)?
                } else if let Some(why) = write_error(ctx, &to)? {
                    rejected(ctx, why)?
                } else {
                    close(ctx, &to)?
                };
                finish_with(ctx, p, &done)?;
            }
            Ok(JsValue::undefined())
        },
        Some(End::Abort) => |_, with, ctx| {
            if let [p, ..] = with {
                let (to, why) = (of(ctx, p, TO)?, get(ctx, p, WHY)?);
                let done = abort(ctx, &to, why)?;
                finish_with(ctx, p, &done)?;
            }
            Ok(JsValue::undefined())
        },
        Some(End::Cancel) => |_, with, ctx| {
            if let [p, ..] = with {
                let (from, why) = (of(ctx, p, FROM)?, get(ctx, p, WHY)?);
                let done = cancel(ctx, &from, why)?;
                finish_with(ctx, p, &done)?;
            }
            Ok(JsValue::undefined())
        },
    };
    upon(ctx, &last, std::slice::from_ref(p), then, then)?;
    Ok(())
}

/// Finish with what it failed with, if it did.
fn finish_with(ctx: &mut Context, p: &State, done: &JsPromise) -> JsResult<()> {
    let why = if is(ctx, p, FAILED)? {
        Some(get(ctx, p, WHY)?)
    } else {
        None
    };
    finish_after(ctx, p, done, why)
}

fn finish_after(
    ctx: &mut Context,
    p: &State,
    done: &JsPromise,
    why: Option<JsValue>,
) -> JsResult<()> {
    put(ctx, p, FAILED, why.is_some())?;
    put(ctx, p, WHY, why.unwrap_or_default())?;
    upon(
        ctx,
        done,
        std::slice::from_ref(p),
        |_, with, ctx| {
            if let [p, ..] = with {
                finish(ctx, p)?;
            }
            Ok(JsValue::undefined())
        },
        |why, with, ctx| {
            if let [p, ..] = with {
                put(ctx, p, FAILED, true)?;
                put(ctx, p, WHY, why.clone())?;
                finish(ctx, p)?;
            }
            Ok(JsValue::undefined())
        },
    )?;
    Ok(())
}

fn finish(ctx: &mut Context, p: &State) -> JsResult<()> {
    let (r, w) = (of(ctx, p, READS)?, of(ctx, p, WRITES)?);
    release_writer(ctx, &w)?;
    release(ctx, &r)?;
    let f = get(ctx, p, LISTENER)?;
    if f.is_object() {
        let signal = get(ctx, p, SIGNAL)?;
        listen(ctx, &signal, "removeEventListener", f)?;
    }
    let d = of(ctx, p, DONE)?;
    if is(ctx, p, FAILED)? {
        let why = get(ctx, p, WHY)?;
        reject(ctx, &d, why)
    } else {
        resolve(ctx, &d, JsValue::undefined())
    }
}

/// Take one piece over once there is room for it, and go on.
fn step(ctx: &mut Context, p: &State) -> JsResult<()> {
    if is(ctx, p, SHUTTING)? {
        return Ok(());
    }
    let w = of(ctx, p, WRITES)?;
    let ready = writer_ready(ctx, &w)?;
    let take: Native = |_, with, ctx| {
        let [p, ..] = with else {
            return Ok(JsValue::undefined());
        };
        if is(ctx, p, SHUTTING)? {
            return Ok(JsValue::undefined());
        }
        let r = of(ctx, p, READS)?;
        read(
            ctx,
            &r,
            with,
            |chunk, with, ctx| {
                if let [p, ..] = with {
                    let w = of(ctx, p, WRITES)?;
                    let written = write(ctx, &w, chunk.clone())?;
                    handled(ctx, &written)?;
                    put(ctx, p, LAST, written)?;
                    step(ctx, p)?;
                }
                Ok(JsValue::undefined())
            },
            nothing,
            nothing,
        )?;
        Ok(JsValue::undefined())
    };
    upon(ctx, &ready, std::slice::from_ref(p), take, nothing)?;
    Ok(())
}
