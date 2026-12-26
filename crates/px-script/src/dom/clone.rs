//! A value as another page would get it: a copy of everything in it (HTML, "structured
//! clone"), and what is given away with it.
//!
//! Script can nest a value as deep as it likes, so nothing here calls itself: what a copy
//! holds is filled in from a list.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use boa_engine::builtins::error::Error;
use boa_engine::builtins::promise::Promise;
use boa_engine::builtins::typed_array::TypedArrayKind;
use boa_engine::object::builtins::{
    JsArray, JsArrayBuffer, JsDataView, JsDate, JsMap, JsRegExp, JsSet, JsTypedArray, JsWeakMap,
    JsWeakSet,
};
use boa_engine::object::{JsObject, ObjectInitializer};
use boa_engine::property::PropertyKey;
use boa_engine::{
    Context, JsBigInt, JsError, JsNativeError, JsResult, JsString, JsValue, js_string,
};

use super::blob::Blob;
use super::host::{self, MessagePort, rt};
use super::ports::Port;
use super::things::Thing;
use super::{H, Page, boa, canvas, from_key, loose, subtle};

/// What came out.
pub(super) struct Sent {
    pub value: JsValue,
    /// The ports that were given away, as they are at the other end.
    pub ports: Vec<JsValue>,
}

pub(super) fn cannot(ctx: &mut Context, why: &str) -> JsError {
    boa::dom_exception(ctx, "DataCloneError", why)
}

/// The objects behind these.
pub(super) fn kept_all(ctx: &Context, all: &[rt::ObjectHandle]) -> JsResult<Vec<JsValue>> {
    all.iter().map(|o| boa::kept_value(ctx, o.0)).collect()
}

/// What a copy still lacks.
enum Fill {
    /// Its own properties.
    Own(JsObject, JsObject),
    Map(JsMap, JsMap),
    Set(JsSet, JsSet),
}

#[derive(Default)]
struct Copier {
    /// What each object became: one that is in there twice, or in itself, is so in the copy.
    done: HashMap<JsObject, JsValue>,
    left: Vec<Fill>,
}

/// Copy a value and give away what is in `transfer`.
pub(super) fn send(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    value: &JsValue,
    transfer: &[JsValue],
) -> JsResult<Sent> {
    let mut c = Copier::default();
    let (mut ports, mut moved, mut buffers) = (Vec::new(), Vec::new(), Vec::new());
    let mut pictures = Vec::new();
    for (i, v) in transfer.iter().enumerate() {
        let twice = transfer.iter().take(i).any(|t| t == v);
        let Some(o) = v.as_object().filter(|_| !twice) else {
            return Err(cannot(ctx, "something is given away twice"));
        };
        if let Some(from) = boa::handle_of::<Page>(ctx, v, "MessagePort")? {
            if !page.borrow().can_send_port(from) {
                return Err(cannot(ctx, "the port was given away before"));
            }
            let to = page.borrow_mut().things.add(Thing::Port(Port::default()));
            let new = boa::wrap::<Page, MessagePort>(ctx, "MessagePort", from_key(to))?;
            c.done.insert(o, new.clone());
            moved.push((from, to));
            ports.push(new);
        } else if let Some(at) = boa::handle_of::<Page>(ctx, v, "ImageBitmap")? {
            pictures.push(at);
        } else if let Ok(b) = JsArrayBuffer::from_object(o)
            && b.data().is_some()
        {
            buffers.push(b);
        } else {
            return Err(cannot(ctx, "that cannot be given away"));
        }
    }
    let value = c.copy(ctx, page, value)?;
    while let Some(fill) = c.left.pop() {
        c.fill(ctx, page, fill)?;
    }
    for b in buffers {
        b.detach(&JsValue::undefined())?;
    }
    let mut p = page.borrow_mut();
    for at in pictures {
        if let Some(Thing::Bitmap(b)) = p.things.get_mut(at) {
            *b = None;
        }
    }
    for (from, to) in moved {
        p.move_port(from, to);
    }
    Ok(Sent { value, ports })
}

impl Copier {
    fn copy(
        &mut self,
        ctx: &mut Context,
        page: &Rc<RefCell<Page>>,
        v: &JsValue,
    ) -> JsResult<JsValue> {
        if v.is_symbol() {
            return Err(cannot(ctx, "a symbol cannot be copied"));
        }
        let Some(o) = v.as_object() else {
            return Ok(v.clone());
        };
        if let Some(done) = self.done.get(&o) {
            return Ok(done.clone());
        }
        let new = self.object(ctx, page, &o)?;
        self.done.insert(o, new.clone());
        Ok(new)
    }

    fn object(
        &mut self,
        ctx: &mut Context,
        page: &Rc<RefCell<Page>>,
        o: &JsObject,
    ) -> JsResult<JsValue> {
        if o.is_callable() {
            return Err(cannot(ctx, "a function cannot be copied"));
        }
        if boa::is_platform(ctx, o) {
            return platform(ctx, page, &o.clone().into());
        }
        let boxed = o
            .downcast_ref::<f64>()
            .map(|n| JsValue::from(*n))
            .or_else(|| o.downcast_ref::<bool>().map(|b| JsValue::from(*b)))
            .or_else(|| o.downcast_ref::<JsString>().map(|s| s.clone().into()))
            .or_else(|| o.downcast_ref::<JsBigInt>().map(|b| b.clone().into()));
        if let Some(v) = boxed {
            return Ok(v.to_object(ctx)?.into());
        }
        if o.is_array() {
            let length = o.get(js_string!("length"), ctx)?;
            let new = JsArray::new(ctx)?;
            new.set(js_string!("length"), length, true, ctx)?;
            let new: JsObject = new.into();
            self.left.push(Fill::Own(o.clone(), new.clone()));
            return Ok(new.into());
        }
        if let Ok(d) = JsDate::from_object(o.clone()) {
            let time = d.get_time(ctx)?;
            let new = JsDate::new(ctx);
            new.set_time(time, ctx)?;
            return Ok(new.into());
        }
        if let Ok(r) = JsRegExp::from_object(o.clone()) {
            let (source, flags) = (r.source(ctx)?, r.flags(ctx)?);
            return Ok(JsRegExp::new(js_string!(source), js_string!(flags), ctx)?.into());
        }
        if let Ok(b) = JsArrayBuffer::from_object(o.clone()) {
            return match b.to_vec() {
                Some(bytes) => boa::bytes_out(ctx, rt::Bytes(bytes), "ArrayBuffer"),
                None => Err(cannot(ctx, "the buffer was given away")),
            };
        }
        if let Some(v) = self.view(ctx, page, o)? {
            return Ok(v);
        }
        if let Ok(m) = JsMap::from_object(o.clone()) {
            let new = JsMap::new(ctx);
            self.left.push(Fill::Map(m, new.clone()));
            return Ok(new.into());
        }
        if let Ok(s) = JsSet::from_object(o.clone()) {
            let new = JsSet::new(ctx);
            self.left.push(Fill::Set(s, new.clone()));
            return Ok(new.into());
        }
        if o.is::<Error>() {
            return error(ctx, o);
        }
        let has_more = o.is::<Promise>()
            || JsWeakMap::from_object(o.clone()).is_ok()
            || JsWeakSet::from_object(o.clone()).is_ok();
        if has_more || !o.is_ordinary() {
            return Err(cannot(ctx, "an object of that kind cannot be copied"));
        }
        let new = ObjectInitializer::new(ctx).build();
        self.left.push(Fill::Own(o.clone(), new.clone()));
        Ok(new.into())
    }

    /// A view of a buffer, which is one of the copy of that buffer.
    fn view(
        &mut self,
        ctx: &mut Context,
        page: &Rc<RefCell<Page>>,
        o: &JsObject,
    ) -> JsResult<Option<JsValue>> {
        let (buffer, from, length, make) = if let Ok(a) = JsTypedArray::from_object(o.clone()) {
            let Some(kind) = a.kind() else {
                return Ok(None);
            };
            let (from, length) = (a.byte_offset(ctx)?, a.length(ctx)?);
            let make = maker(ctx, kind);
            (a.buffer(ctx)?, from as f64, length as f64, make)
        } else if let Ok(d) = JsDataView::from_object(o.clone()) {
            let (from, length) = (d.byte_offset(ctx)?, d.byte_length(ctx)?);
            let make = ctx.intrinsics().constructors().data_view().constructor();
            (d.buffer(ctx)?, from as f64, length as f64, Some(make))
        } else {
            return Ok(None);
        };
        let Some(make) = make else { return Ok(None) };
        let buffer = self.copy(ctx, page, &buffer)?;
        let args = [buffer, JsValue::from(from), JsValue::from(length)];
        Ok(Some(make.construct(&args, None, ctx)?.into()))
    }

    fn fill(&mut self, ctx: &mut Context, page: &Rc<RefCell<Page>>, fill: Fill) -> JsResult<()> {
        match fill {
            Fill::Own(from, to) => {
                for k in from.own_property_keys(ctx)? {
                    if matches!(k, PropertyKey::Symbol(_)) {
                        continue;
                    }
                    let own = from.borrow().properties().get(&k);
                    if own.and_then(|d| d.enumerable()) != Some(true) {
                        continue;
                    }
                    let v = from.get(k.clone(), ctx)?;
                    let v = self.copy(ctx, page, &v)?;
                    to.create_data_property_or_throw(k, v, ctx)?;
                }
            }
            Fill::Map(from, to) => {
                let mut all = Vec::new();
                from.for_each_native(|k, v| {
                    all.push((k, v));
                    Ok(())
                })?;
                for (k, v) in all {
                    let k = self.copy(ctx, page, &k)?;
                    let v = self.copy(ctx, page, &v)?;
                    to.set(k, v, ctx)?;
                }
            }
            Fill::Set(from, to) => {
                let mut all = Vec::new();
                from.for_each_native(|v| {
                    all.push(v);
                    Ok(())
                })?;
                for v in all {
                    let v = self.copy(ctx, page, &v)?;
                    to.add(v, ctx)?;
                }
            }
        }
        Ok(())
    }
}

fn maker(ctx: &Context, kind: TypedArrayKind) -> Option<JsObject> {
    let all = ctx.intrinsics().constructors();
    let of = match kind {
        TypedArrayKind::Int8 => all.typed_int8_array(),
        TypedArrayKind::Uint8 => all.typed_uint8_array(),
        TypedArrayKind::Uint8Clamped => all.typed_uint8clamped_array(),
        TypedArrayKind::Int16 => all.typed_int16_array(),
        TypedArrayKind::Uint16 => all.typed_uint16_array(),
        TypedArrayKind::Int32 => all.typed_int32_array(),
        TypedArrayKind::Uint32 => all.typed_uint32_array(),
        TypedArrayKind::BigInt64 => all.typed_bigint64_array(),
        TypedArrayKind::BigUint64 => all.typed_biguint64_array(),
        TypedArrayKind::Float32 => all.typed_float32_array(),
        TypedArrayKind::Float64 => all.typed_float64_array(),
        #[allow(unreachable_patterns)]
        _ => return None,
    };
    Some(of.constructor())
}

pub(super) fn name_of(kind: TypedArrayKind) -> Option<&'static str> {
    use TypedArrayKind as K;
    Some(match kind {
        K::Int8 => "Int8Array",
        K::Uint8 => "Uint8Array",
        K::Uint8Clamped => "Uint8ClampedArray",
        K::Int16 => "Int16Array",
        K::Uint16 => "Uint16Array",
        K::Int32 => "Int32Array",
        K::Uint32 => "Uint32Array",
        K::BigInt64 => "BigInt64Array",
        K::BigUint64 => "BigUint64Array",
        K::Float32 => "Float32Array",
        K::Float64 => "Float64Array",
        #[allow(unreachable_patterns)]
        _ => return None,
    })
}

/// The constructor of the views that go by this name.
pub(super) fn maker_called(ctx: &Context, name: &str) -> Option<JsObject> {
    use TypedArrayKind as K;
    let kind = match name {
        "DataView" => return Some(ctx.intrinsics().constructors().data_view().constructor()),
        "Int8Array" => K::Int8,
        "Uint8Array" => K::Uint8,
        "Uint8ClampedArray" => K::Uint8Clamped,
        "Int16Array" => K::Int16,
        "Uint16Array" => K::Uint16,
        "Int32Array" => K::Int32,
        "Uint32Array" => K::Uint32,
        "BigInt64Array" => K::BigInt64,
        "BigUint64Array" => K::BigUint64,
        "Float32Array" => K::Float32,
        "Float64Array" => K::Float64,
        _ => return None,
    };
    maker(ctx, kind)
}

/// One of ours: those that are only what they hold.
fn platform(ctx: &mut Context, page: &Rc<RefCell<Page>>, v: &JsValue) -> JsResult<JsValue> {
    if let Some(at) = boa::handle_of::<Page>(ctx, v, "Blob")? {
        let blob: Option<Blob> = match page.borrow().things.get(at) {
            Some(Thing::Blob(b)) => Some((**b).clone()),
            _ => None,
        };
        if let Some(b) = blob {
            let new: H<host::Blob> = page.borrow_mut().new_blob(b);
            return boa::wrap::<Page, _>(ctx, "Blob", new);
        }
    }
    if let Some(key) = subtle::copied(ctx, page, v)? {
        return Ok(key);
    }
    if let Some((size, bytes)) = canvas::pixels_of(ctx, page, v)? {
        return canvas::picture(ctx, page, size, Some(bytes));
    }
    if let Some(of) = loose::bits_of(ctx, page, v)? {
        return match of.filter(|b| b.clean) {
            None => Err(cannot(ctx, "the picture is closed, or of another site")),
            of => loose::bitmap(ctx, page, of),
        };
    }
    for name in ["DOMRect", "DOMRectReadOnly"] {
        if let Some(at) = boa::handle_of::<Page>(ctx, v, name)? {
            let rect = match page.borrow().things.get(at) {
                Some(Thing::Rect(r)) => *r,
                _ => continue,
            };
            let new: H<host::DOMRectReadOnly> =
                from_key(page.borrow_mut().things.add(Thing::Rect(rect)));
            return boa::wrap::<Page, _>(ctx, name, new);
        }
    }
    Err(cannot(ctx, "an object of the page cannot be copied"))
}

/// An error: its name, where it is one of the language's, and what it says.
fn error(ctx: &mut Context, o: &JsObject) -> JsResult<JsValue> {
    let name = o.get(js_string!("name"), ctx)?;
    let name = name.to_string(ctx)?.to_std_string_lossy();
    let says = PropertyKey::from(js_string!("message"));
    let own = o.borrow().properties().get(&says);
    let message = match own.and_then(|d| d.value().cloned()) {
        Some(m) => Some(m.to_string(ctx)?.to_std_string_lossy()),
        None => None,
    };
    Ok(error_called(ctx, &name, message))
}

pub(super) fn error_called(ctx: &mut Context, name: &str, message: Option<String>) -> JsValue {
    let new = match name {
        "EvalError" => JsNativeError::eval(),
        "RangeError" => JsNativeError::range(),
        "ReferenceError" => JsNativeError::reference(),
        "SyntaxError" => JsNativeError::syntax(),
        "TypeError" => JsNativeError::typ(),
        "URIError" => JsNativeError::uri(),
        _ => JsNativeError::error(),
    };
    let new = match message {
        Some(m) => new.with_message(m),
        None => new,
    };
    new.into_opaque(ctx).into()
}
