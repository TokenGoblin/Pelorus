//! `TransformStream`, and the two that turn bytes into text and back.

use super::*;

/// Of a transform: the two streams, what is settled when it takes more or does not, and
/// whether it takes more, and its controller.
const OUT: u32 = 1;
const IN: u32 = 2;
const CHANGE: u32 = 3;
const FULL: u32 = 4;
const CONTROLLER: u32 = 5;

/// Of a controller: its transform, what the page's functions are called on, its object,
/// and the functions.
const TRANSFORMS: u32 = 1;
const DOES: u32 = 2;
const FLUSH: u32 = 3;
const CANCEL: u32 = 4;
/// What is settled when it is over, once somebody ends it.
const OVER: u32 = 9;

/// What it does with each piece, and at the end.
struct Transformer {
    this: JsValue,
    start: JsValue,
    transform: JsValue,
    flush: JsValue,
    cancel: JsValue,
}

fn open_both(
    ctx: &mut Context,
    does: Transformer,
    (in_high, in_size): (f64, JsValue),
    (out_high, out_size): (f64, JsValue),
) -> JsResult<State> {
    let t = state(ctx, TRANSFORM)?;
    let c = state(ctx, TRANSFORMER)?;
    for (slot, v) in [
        (TRANSFORMS, t.clone().into()),
        (THIS, does.this.clone()),
        (DOES, does.transform),
        (FLUSH, does.flush),
        (CANCEL, does.cancel),
    ] {
        put(ctx, &c, slot, v)?;
    }
    put(ctx, &t, CONTROLLER, c.clone())?;
    // Both streams wait for what the page does to begin with.
    let began = deferred(ctx)?;
    let began_promise = promise_of(ctx, &began)?;
    let start = {
        let f: Native = |_, with, ctx| match with {
            [d, ..] => Ok(promise_of(ctx, d)?.into()),
            _ => Ok(JsValue::undefined()),
        };
        JsValue::from(native(ctx, f, std::slice::from_ref(&began)))
    };
    handled(ctx, &began_promise)?;
    let only = std::slice::from_ref(&t);
    let sink = Sink {
        this: JsValue::undefined(),
        start: start.clone(),
        write: native(ctx, sink_write, only).into(),
        close: native(ctx, sink_close, only).into(),
        abort: native(ctx, sink_abort, only).into(),
        high: in_high,
        size: in_size,
    };
    let into = open_to(ctx, sink)?;
    put(ctx, &t, IN, into)?;
    let mut source = Source::native(ctx, source_pull, source_cancel, only);
    source.start = start;
    source.high = out_high;
    source.size = out_size;
    let out = open(ctx, source)?;
    put(ctx, &t, OUT, out)?;
    set_full(ctx, &t, true)?;
    let shown = if does.this.is_undefined() {
        JsValue::undefined()
    } else {
        attach::<host::TransformStreamDefaultController>(
            ctx,
            "TransformStreamDefaultController",
            &c,
        )?
    };
    put(ctx, &c, SELF, shown.clone())?;
    let v = call(ctx, &does.start, &does.this, &[shown])?;
    resolve(ctx, &began, v)?;
    Ok(t)
}

/// `new TransformStream(transformer, writableStrategy, readableStrategy)`.
pub(in crate::dom) fn new_transform(
    ctx: &mut Context,
    does: &JsValue,
    into: &JsValue,
    out: &JsValue,
) -> JsResult<H<host::TransformStream>> {
    if !does.is_undefined() && !does.is_object() {
        return Err(type_error("that is no transformer"));
    }
    for name in ["readableType", "writableType"] {
        if !member(ctx, does, name)?.is_undefined() {
            let e = JsNativeError::range().with_message("there is no such type of stream");
            return Err(e.into());
        }
    }
    let out = strategy(ctx, out, 0.0)?;
    let into = strategy(ctx, into, 1.0)?;
    let this = if does.is_undefined() {
        JsObject::with_object_proto(ctx.intrinsics()).into()
    } else {
        does.clone()
    };
    let does = Transformer {
        start: method(ctx, &this, "start")?,
        transform: method(ctx, &this, "transform")?,
        flush: method(ctx, &this, "flush")?,
        cancel: method(ctx, &this, "cancel")?,
        this,
    };
    let t = open_both(ctx, does, into, out)?;
    make(ctx, "TransformStream", &t)
}

fn set_full(ctx: &mut Context, t: &State, full: bool) -> JsResult<()> {
    if let Some(d) = at(ctx, t, CHANGE)?
        && waits(ctx, &d)?
    {
        resolve(ctx, &d, JsValue::undefined())?;
    }
    let d = deferred(ctx)?;
    put(ctx, t, CHANGE, d)?;
    put(ctx, t, FULL, full)
}

fn forget(ctx: &mut Context, c: &State) -> JsResult<()> {
    for slot in [DOES, FLUSH, CANCEL] {
        put(ctx, c, slot, JsValue::undefined())?;
    }
    Ok(())
}

/// TransformStreamError.
fn fail_both(ctx: &mut Context, t: &State, why: &JsValue) -> JsResult<()> {
    let out = of(ctx, t, OUT)?;
    let c = controller(ctx, &out)?;
    fail_controller(ctx, &c, why.clone())?;
    fail_into(ctx, t, why)
}

/// TransformStreamErrorWritableAndUnblockWrite.
fn fail_into(ctx: &mut Context, t: &State, why: &JsValue) -> JsResult<()> {
    let c = of(ctx, t, CONTROLLER)?;
    forget(ctx, &c)?;
    let into = of(ctx, t, IN)?;
    fail_writable(ctx, &into, why.clone())?;
    if is(ctx, t, FULL)? {
        set_full(ctx, t, false)?;
    }
    Ok(())
}

/// TransformStreamDefaultControllerEnqueue.
fn put_out(ctx: &mut Context, t: &State, chunk: JsValue) -> JsResult<()> {
    let out = of(ctx, t, OUT)?;
    let c = controller(ctx, &out)?;
    if !may_go_on(ctx, &c)? {
        return Err(type_error("that stream has ended"));
    }
    if let Err(e) = give(ctx, &c, chunk) {
        let why = error_value(ctx, e)?;
        fail_into(ctx, t, &why)?;
        let why = has_failed(ctx, &out)?.unwrap_or(why);
        return Err(JsError::from_opaque(why));
    }
    let full = wanted(ctx, &c)?.unwrap_or(0.0) <= 0.0;
    if full && !is(ctx, t, FULL)? {
        set_full(ctx, t, true)?;
    }
    Ok(())
}

/// TransformStreamDefaultControllerPerformTransform.
fn perform(ctx: &mut Context, t: &State, chunk: JsValue) -> JsResult<JsValue> {
    let c = of(ctx, t, CONTROLLER)?;
    let (f, this) = (get(ctx, &c, DOES)?, get(ctx, &c, THIS)?);
    let shown = get(ctx, &c, SELF)?;
    let done = if f.is_undefined() {
        // Nothing is done with it: it goes on as it is.
        match put_out(ctx, t, chunk) {
            Ok(()) => resolved(ctx)?,
            Err(e) => {
                let why = error_value(ctx, e)?;
                rejected(ctx, why)?
            }
        }
    } else {
        promised(ctx, &f, &this, &[chunk, shown])?
    };
    let p = upon(
        ctx,
        &done,
        std::slice::from_ref(t),
        nothing,
        |why, with, ctx| {
            if let [t, ..] = with {
                fail_both(ctx, t, why)?;
            }
            Err(JsError::from_opaque(why.clone()))
        },
    )?;
    Ok(p.into())
}

fn sink_write(chunk: &JsValue, with: &[State], ctx: &mut Context) -> JsResult<JsValue> {
    let [t, ..] = with else {
        return Ok(JsValue::undefined());
    };
    if !is(ctx, t, FULL)? {
        return perform(ctx, t, chunk.clone());
    }
    let kept = state(ctx, OTHER)?;
    put(ctx, &kept, VALUE, chunk.clone())?;
    let d = of(ctx, t, CHANGE)?;
    let p = promise_of(ctx, &d)?;
    let f: Native = |_, with, ctx| {
        let [t, kept] = with else {
            return Ok(JsValue::undefined());
        };
        let into = of(ctx, t, IN)?;
        if let Some(why) = write_error(ctx, &into)? {
            return Err(JsError::from_opaque(why));
        }
        let chunk = get(ctx, kept, VALUE)?;
        perform(ctx, t, chunk)
    };
    Ok(upon(ctx, &p, &[t.clone(), kept], f, again)?.into())
}

/// End it one way or another, once: what is settled when that is done, and whether it was
/// begun already.
fn ending(ctx: &mut Context, c: &State) -> JsResult<(State, bool)> {
    if let Some(d) = at(ctx, c, OVER)? {
        return Ok((d, true));
    }
    let d = deferred(ctx)?;
    put(ctx, c, OVER, d.clone())?;
    Ok((d, false))
}

fn sink_close(_: &JsValue, with: &[State], ctx: &mut Context) -> JsResult<JsValue> {
    let [t, ..] = with else {
        return Ok(JsValue::undefined());
    };
    let c = of(ctx, t, CONTROLLER)?;
    let (d, begun) = ending(ctx, &c)?;
    let p = promise_of(ctx, &d)?;
    if begun {
        return Ok(p.into());
    }
    let (f, this) = (get(ctx, &c, FLUSH)?, get(ctx, &c, THIS)?);
    let shown = get(ctx, &c, SELF)?;
    let done = promised(ctx, &f, &this, &[shown])?;
    forget(ctx, &c)?;
    upon(
        ctx,
        &done,
        &[t.clone(), d],
        |_, with, ctx| {
            if let [t, d] = with {
                let out = of(ctx, t, OUT)?;
                if let Some(why) = has_failed(ctx, &out)? {
                    reject(ctx, d, why)?;
                } else {
                    let c = controller(ctx, &out)?;
                    close_controller(ctx, &c)?;
                    resolve(ctx, d, JsValue::undefined())?;
                }
            }
            Ok(JsValue::undefined())
        },
        |why, with, ctx| {
            if let [t, d] = with {
                let out = of(ctx, t, OUT)?;
                let c = controller(ctx, &out)?;
                fail_controller(ctx, &c, why.clone())?;
                reject(ctx, d, why.clone())?;
            }
            Ok(JsValue::undefined())
        },
    )?;
    Ok(p.into())
}

fn sink_abort(why: &JsValue, with: &[State], ctx: &mut Context) -> JsResult<JsValue> {
    let [t, ..] = with else {
        return Ok(JsValue::undefined());
    };
    let (done, d, p) = match stop(ctx, t, why)? {
        Ok(done) => done,
        Err(p) => return Ok(p),
    };
    let kept = state(ctx, OTHER)?;
    put(ctx, &kept, VALUE, why.clone())?;
    upon(
        ctx,
        &done,
        &[t.clone(), d, kept],
        |_, with, ctx| {
            if let [t, d, kept] = with {
                let out = of(ctx, t, OUT)?;
                if let Some(why) = has_failed(ctx, &out)? {
                    reject(ctx, d, why)?;
                } else {
                    let c = controller(ctx, &out)?;
                    let why = get(ctx, kept, VALUE)?;
                    fail_controller(ctx, &c, why)?;
                    resolve(ctx, d, JsValue::undefined())?;
                }
            }
            Ok(JsValue::undefined())
        },
        |why, with, ctx| {
            if let [t, d, _] = with {
                let out = of(ctx, t, OUT)?;
                let c = controller(ctx, &out)?;
                fail_controller(ctx, &c, why.clone())?;
                reject(ctx, d, why.clone())?;
            }
            Ok(JsValue::undefined())
        },
    )?;
    Ok(p)
}

/// What the page's `cancel` promises, what is settled after it, and the promise of that.
type Stopped = (JsPromise, State, JsValue);

/// Have the page's `cancel` run, unless it is over already.
fn stop(ctx: &mut Context, t: &State, why: &JsValue) -> JsResult<Result<Stopped, JsValue>> {
    let c = of(ctx, t, CONTROLLER)?;
    let (d, begun) = ending(ctx, &c)?;
    let p = promise_of(ctx, &d)?.into();
    if begun {
        return Ok(Err(p));
    }
    let (f, this) = (get(ctx, &c, CANCEL)?, get(ctx, &c, THIS)?);
    let done = promised(ctx, &f, &this, std::slice::from_ref(why))?;
    forget(ctx, &c)?;
    Ok(Ok((done, d, p)))
}

fn source_pull(_: &JsValue, with: &[State], ctx: &mut Context) -> JsResult<JsValue> {
    let [t, ..] = with else {
        return Ok(JsValue::undefined());
    };
    set_full(ctx, t, false)?;
    let d = of(ctx, t, CHANGE)?;
    Ok(promise_of(ctx, &d)?.into())
}

fn source_cancel(why: &JsValue, with: &[State], ctx: &mut Context) -> JsResult<JsValue> {
    let [t, ..] = with else {
        return Ok(JsValue::undefined());
    };
    let (done, d, p) = match stop(ctx, t, why)? {
        Ok(done) => done,
        Err(p) => return Ok(p),
    };
    let kept = state(ctx, OTHER)?;
    put(ctx, &kept, VALUE, why.clone())?;
    upon(
        ctx,
        &done,
        &[t.clone(), d, kept],
        |_, with, ctx| {
            if let [t, d, kept] = with {
                let into = of(ctx, t, IN)?;
                if let Some(why) = write_error(ctx, &into)? {
                    reject(ctx, d, why)?;
                } else {
                    let why = get(ctx, kept, VALUE)?;
                    fail_into(ctx, t, &why)?;
                    resolve(ctx, d, JsValue::undefined())?;
                }
            }
            Ok(JsValue::undefined())
        },
        |why, with, ctx| {
            if let [t, d, _] = with {
                fail_into(ctx, t, why)?;
                reject(ctx, d, why.clone())?;
            }
            Ok(JsValue::undefined())
        },
    )?;
    Ok(p)
}

// -- what script sees --------------------------------------------------------------------------

/// The two streams of a state, by which.
fn side(ctx: &mut Context, t: &State, readable: bool) -> JsResult<JsValue> {
    if readable {
        let s = of(ctx, t, OUT)?;
        show(ctx, &s)
    } else {
        let s = of(ctx, t, IN)?;
        show_writable(ctx, &s)
    }
}

/// `.readable` and `.writable` of the three interfaces that have them.
pub(in crate::dom) fn side_of<T>(
    ctx: &mut Context,
    name: &'static str,
    this: H<T>,
    readable: bool,
) -> JsResult<JsValue> {
    let t = mine(ctx, name, this)?;
    side(ctx, &t, readable)
}

fn mine_of(ctx: &mut Context, this: H<host::TransformStreamDefaultController>) -> JsResult<State> {
    let c = mine(ctx, "TransformStreamDefaultController", this)?;
    of(ctx, &c, TRANSFORMS)
}

pub(in crate::dom) fn wanted_transform(
    ctx: &mut Context,
    this: H<host::TransformStreamDefaultController>,
) -> JsResult<JsValue> {
    let t = mine_of(ctx, this)?;
    let out = of(ctx, &t, OUT)?;
    let c = controller(ctx, &out)?;
    Ok(or_null(wanted(ctx, &c)?))
}

pub(in crate::dom) fn act_transform(
    ctx: &mut Context,
    this: H<host::TransformStreamDefaultController>,
    what: Does,
) -> JsResult<()> {
    let t = mine_of(ctx, this)?;
    match what {
        Does::Give(chunk) => put_out(ctx, &t, chunk),
        Does::Fail(why) => fail_both(ctx, &t, &why),
        // `terminate()`.
        Does::Close => {
            let out = of(ctx, &t, OUT)?;
            let c = controller(ctx, &out)?;
            close_controller(ctx, &c)?;
            let why = type_error_value(ctx, "that stream has ended")?;
            fail_into(ctx, &t, &why)
        }
    }
}

// -- text --------------------------------------------------------------------------------------------

/// Of a transform to or from text: the page's object for it, or the half of a character
/// that a piece ended with.
const KEPT: u32 = 10;

/// `new TextDecoderStream(label, options)`: the thing that decodes is the object's own.
pub(in crate::dom) fn new_decoder(
    ctx: &mut Context,
    label: String,
    options: host::TextDecoderOptions,
) -> JsResult<H<host::TextDecoderStream>> {
    let page = boa::host_of::<Page>(ctx)?;
    let made = page.borrow_mut().new_reading(&label, &options);
    let handle: H<host::TextDecoderStream> = made.map_err(|e| boa::host_error(ctx, e))?;
    let shown = boa::wrap::<Page, host::TextDecoderStream>(ctx, "TextDecoderStream", handle)?;
    let kept = state(ctx, OTHER)?;
    put(ctx, &kept, KEPT, shown.clone())?;
    let piece: Native = |chunk, with, ctx| {
        if !chunk.is_object() {
            return Err(type_error("that is not bytes"));
        }
        let bytes = boa::conv_bytes(ctx, chunk, "BufferSource")?;
        decode(ctx, with, Some(bytes))
    };
    let t = text(ctx, &kept, piece, |_, with, ctx| decode(ctx, with, None))?;
    put(ctx, &t, MADE, shown.clone())?;
    attach_to(ctx, &shown, &t)?;
    Ok(handle)
}

fn decode(ctx: &mut Context, with: &[State], bytes: Option<rt::Bytes>) -> JsResult<JsValue> {
    let [kept, ..] = with else {
        return Ok(JsValue::undefined());
    };
    let shown = get(ctx, kept, KEPT)?;
    let this = boa::this_handle::<Page, host::TextDecoderStream>(ctx, &shown, "TextDecoderStream")?;
    let more = bytes.is_some();
    let page = boa::host_of::<Page>(ctx)?;
    let text = page.borrow_mut().read_text(key(this), bytes, more);
    let text = text.map_err(|e| boa::host_error(ctx, e))?;
    if !text.is_empty() {
        let t = of(ctx, kept, TRANSFORMS)?;
        put_out(ctx, &t, JsString::from(text.as_str()).into())?;
    }
    Ok(JsValue::undefined())
}

/// `new TextEncoderStream()`.
pub(in crate::dom) fn new_encoder(ctx: &mut Context) -> JsResult<H<host::TextEncoderStream>> {
    let kept = state(ctx, OTHER)?;
    let t = text(
        ctx,
        &kept,
        |chunk, with, ctx| {
            let [kept, ..] = with else {
                return Ok(JsValue::undefined());
            };
            let text = chunk.to_string(ctx)?;
            let mut units: Vec<u16> = Vec::new();
            if let Some(half) = get(ctx, kept, KEPT)?.as_number() {
                units.push(half as u16);
            }
            units.extend(text.iter());
            // The first half of a character waits for the second.
            let half = units.pop_if(|last| (0xD800..0xDC00).contains(last));
            let half = half.map_or(JsValue::undefined(), |h| u32::from(h).into());
            put(ctx, kept, KEPT, half)?;
            encode(ctx, kept, &units)
        },
        |_, with, ctx| {
            let [kept, ..] = with else {
                return Ok(JsValue::undefined());
            };
            match get(ctx, kept, KEPT)?.as_number() {
                Some(half) => encode(ctx, kept, &[half as u16]),
                None => Ok(JsValue::undefined()),
            }
        },
    )?;
    make(ctx, "TextEncoderStream", &t)
}

fn encode(ctx: &mut Context, kept: &State, units: &[u16]) -> JsResult<JsValue> {
    if !units.is_empty() {
        let bytes = String::from_utf16_lossy(units).into_bytes();
        let chunk = boa::bytes_out(ctx, rt::Bytes(bytes), "Uint8Array")?;
        let t = of(ctx, kept, TRANSFORMS)?;
        put_out(ctx, &t, chunk)?;
    }
    Ok(JsValue::undefined())
}

/// A transform of this side's. What is kept for it knows it.
fn text(ctx: &mut Context, kept: &State, piece: Native, end: Native) -> JsResult<State> {
    let only = std::slice::from_ref(kept);
    let does = Transformer {
        this: JsValue::undefined(),
        start: JsValue::undefined(),
        transform: native(ctx, piece, only).into(),
        flush: native(ctx, end, only).into(),
        cancel: JsValue::undefined(),
    };
    let t = open_both(
        ctx,
        does,
        (1.0, JsValue::undefined()),
        (0.0, JsValue::undefined()),
    )?;
    put(ctx, kept, TRANSFORMS, t.clone())?;
    Ok(t)
}
