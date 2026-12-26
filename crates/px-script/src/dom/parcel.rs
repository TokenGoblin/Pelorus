//! A value on its way to a page in another process, and out of it again
//! ([`px_websec::parcel`], which says what may be in one).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use boa_engine::builtins::error::Error;
use boa_engine::object::builtins::{
    JsArray, JsArrayBuffer, JsDataView, JsDate, JsMap, JsRegExp, JsSet, JsTypedArray,
};
use boa_engine::object::{JsObject, ObjectInitializer};
use boa_engine::property::PropertyKey;
use boa_engine::{Context, JsBigInt, JsResult, JsString, JsValue, js_string};

use super::blob::Blob;
use super::host::{self, rt};
use super::things::Thing;
use super::{H, Page, boa, canvas, clone, from_key, loose, subtle};
use px_websec::parcel::{Item, KINDS, MOST, No, Units, to_bytes};

// -- out of the page ----------------------------------------------------------

#[derive(Default)]
struct Packer {
    items: Vec<Item>,
    done: HashMap<JsObject, No>,
    left: Vec<(JsObject, No)>,
}

/// Take a value as it is now, to be sent to another process, in at most so many bytes.
pub(super) fn wrap_up(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    value: &JsValue,
    transfer: &[JsValue],
    most: usize,
) -> JsResult<Vec<u8>> {
    for v in transfer {
        if boa::handle_of::<Page>(ctx, v, "MessagePort")?.is_some() {
            return Err(clone::cannot(ctx, "a port cannot go to another page yet"));
        }
    }
    // What is copied runs what script the value has, and has none left of its own.
    let copy = clone::send(ctx, page, value, transfer)?.value;
    let mut p = Packer::default();
    p.add(ctx, &copy)?;
    while let Some((o, no)) = p.left.pop() {
        let item = p.object(ctx, page, &o)?;
        if let Some(there) = p.items.get_mut(no as usize) {
            *there = item;
        }
    }
    let bytes = to_bytes(&p.items);
    if bytes.len() > most {
        return Err(clone::cannot(ctx, "that is too much for one message"));
    }
    Ok(bytes)
}

impl Packer {
    fn add(&mut self, ctx: &mut Context, v: &JsValue) -> JsResult<No> {
        if let Some(no) = v.as_object().and_then(|o| self.done.get(&o).copied()) {
            return Ok(no);
        }
        let no = u32::try_from(self.items.len()).unwrap_or(u32::MAX);
        if self.items.len() >= MOST {
            return Err(clone::cannot(ctx, "that is too much for one message"));
        }
        let item = if let Some(o) = v.as_object() {
            self.done.insert(o.clone(), no);
            self.left.push((o, no));
            Item::Undefined
        } else if v.is_null() {
            Item::Null
        } else if let Some(b) = v.as_boolean() {
            Item::Bool(b)
        } else if let Some(n) = v.as_number() {
            Item::Number(n)
        } else if let Some(n) = v.as_bigint() {
            Item::BigInt(n.to_string().encode_utf16().collect())
        } else if let Some(s) = v.as_string() {
            Item::Text(s.to_vec())
        } else {
            Item::Undefined
        };
        self.items.push(item);
        Ok(no)
    }

    fn own(&mut self, ctx: &mut Context, o: &JsObject) -> JsResult<Vec<(Units, No)>> {
        let mut out = Vec::new();
        for k in o.own_property_keys(ctx)? {
            let name = match &k {
                PropertyKey::String(s) => s.to_vec(),
                PropertyKey::Index(i) => i.get().to_string().encode_utf16().collect(),
                PropertyKey::Symbol(_) => continue,
            };
            let own = o.borrow().properties().get(&k);
            // `length` of an array is none.
            if own.and_then(|d| d.enumerable()) != Some(true) {
                continue;
            }
            let v = o.get(k, ctx)?;
            out.push((name, self.add(ctx, &v)?));
        }
        Ok(out)
    }

    fn object(
        &mut self,
        ctx: &mut Context,
        page: &Rc<RefCell<Page>>,
        o: &JsObject,
    ) -> JsResult<Item> {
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
            return Ok(Item::Boxed(self.add(ctx, &v)?));
        }
        if o.is_array() {
            let length = o.get(js_string!("length"), ctx)?.to_length(ctx)?;
            let length = u32::try_from(length).unwrap_or(u32::MAX);
            return Ok(Item::Array(length, self.own(ctx, o)?));
        }
        if let Ok(d) = JsDate::from_object(o.clone()) {
            return Ok(Item::Date(d.get_time(ctx)?.to_number(ctx)?));
        }
        if let Ok(r) = JsRegExp::from_object(o.clone()) {
            let units = |s: String| s.encode_utf16().collect();
            return Ok(Item::RegExp(units(r.source(ctx)?), units(r.flags(ctx)?)));
        }
        if let Ok(b) = JsArrayBuffer::from_object(o.clone()) {
            return Ok(Item::Buffer(b.to_vec().unwrap_or_default()));
        }
        if let Some((name, buffer, from, length)) = view(ctx, o)? {
            let kind = KINDS.iter().position(|(n, _)| *n == name);
            let kind = u8::try_from(kind.unwrap_or(0)).unwrap_or(0);
            let small = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
            let buffer = self.add(ctx, &buffer)?;
            return Ok(Item::View(kind, buffer, small(from), small(length)));
        }
        if let Ok(m) = JsMap::from_object(o.clone()) {
            let mut all = Vec::new();
            m.for_each_native(|k, v| {
                all.push((k, v));
                Ok(())
            })?;
            let mut out = Vec::new();
            for (k, v) in all {
                out.push((self.add(ctx, &k)?, self.add(ctx, &v)?));
            }
            return Ok(Item::Map(out));
        }
        if let Ok(s) = JsSet::from_object(o.clone()) {
            let mut all = Vec::new();
            s.for_each_native(|v| {
                all.push(v);
                Ok(())
            })?;
            let out: JsResult<Vec<No>> = all.iter().map(|v| self.add(ctx, v)).collect();
            return Ok(Item::Set(out?));
        }
        if o.is::<Error>() {
            let name = o.get(js_string!("name"), ctx)?.to_string(ctx)?.to_vec();
            let own = o.borrow().properties().get(&js_string!("message").into());
            let says = match own.and_then(|d| d.value().cloned()) {
                Some(m) => Some(m.to_string(ctx)?.to_vec()),
                None => None,
            };
            return Ok(Item::Error(name, says));
        }
        Ok(Item::Object(self.own(ctx, o)?))
    }
}

/// What a view shows: its name, the buffer, from where and how many.
#[allow(clippy::type_complexity)]
fn view(
    ctx: &mut Context,
    o: &JsObject,
) -> JsResult<Option<(&'static str, JsValue, usize, usize)>> {
    if let Ok(a) = JsTypedArray::from_object(o.clone()) {
        let name = a.kind().and_then(clone::name_of);
        let known = KINDS.iter().find(|(n, _)| Some(*n) == name);
        let Some((name, _)) = known else {
            return Err(clone::cannot(ctx, "an array of that kind cannot be copied"));
        };
        let (from, length) = (a.byte_offset(ctx)?, a.length(ctx)?);
        return Ok(Some((name, a.buffer(ctx)?, from, length)));
    }
    if let Ok(d) = JsDataView::from_object(o.clone()) {
        let whole = |n: u64| usize::try_from(n).unwrap_or(usize::MAX);
        let (from, length) = (d.byte_offset(ctx)?, d.byte_length(ctx)?);
        return Ok(Some((
            "DataView",
            d.buffer(ctx)?,
            whole(from),
            whole(length),
        )));
    }
    Ok(None)
}

fn platform(ctx: &mut Context, page: &Rc<RefCell<Page>>, v: &JsValue) -> JsResult<Item> {
    let units = |s: &str| s.encode_utf16().collect();
    if let Some(at) = boa::handle_of::<Page>(ctx, v, "Blob")?
        && let Some(Thing::Blob(b)) = page.borrow().things.get(at)
    {
        let file = b.file.as_ref().map(|(n, at)| (units(n), *at as f64));
        return Ok(Item::Blob(units(&b.kind), file, b.bytes.to_vec()));
    }
    if let Some(key) = subtle::packed(ctx, page, v)? {
        return Ok(Item::Key(Box::new(key)));
    }
    if let Some((size, bytes)) = canvas::pixels_of(ctx, page, v)? {
        return Ok(Item::Pixels(size, bytes));
    }
    if let Some(of) = loose::bits_of(ctx, page, v)? {
        let of = of.filter(|b| b.clean);
        let bytes = of
            .as_ref()
            .and_then(|b| page.borrow_mut().outside.pixels(b));
        return match (of, bytes) {
            (Some(b), Some(bytes)) => Ok(Item::Bitmap(b.size, bytes)),
            _ => Err(clone::cannot(ctx, "the picture cannot leave the page")),
        };
    }
    for name in ["DOMRect", "DOMRectReadOnly"] {
        if let Some(at) = boa::handle_of::<Page>(ctx, v, name)?
            && let Some(Thing::Rect(r)) = page.borrow().things.get(at)
        {
            return Ok(Item::Rect(name == "DOMRect", *r));
        }
    }
    Err(clone::cannot(ctx, "an object of the page cannot be copied"))
}

// -- into the page ------------------------------------------------------------

/// Make a value of what another process sent.
pub(super) fn unwrap(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    items: &[Item],
) -> JsResult<JsValue> {
    let mut made: Vec<JsValue> = Vec::with_capacity(items.len());
    for item in items {
        made.push(alone(ctx, page, item)?);
    }
    let at = |made: &[JsValue], no: No| made.get(no as usize).cloned().unwrap_or_default();
    // What is of others, once those are there.
    for (i, item) in items.iter().enumerate() {
        let new = match item {
            Item::Boxed(no) => at(&made, *no).to_object(ctx)?.into(),
            Item::View(kind, buffer, from, length) => {
                let name = KINDS.get(usize::from(*kind)).map_or("DataView", |k| k.0);
                let args = [at(&made, *buffer), (*from).into(), (*length).into()];
                let make = clone::maker_called(ctx, name);
                let Some(make) = make else { continue };
                make.construct(&args, None, ctx)?.into()
            }
            _ => continue,
        };
        if let Some(there) = made.get_mut(i) {
            *there = new;
        }
    }
    for (i, item) in items.iter().enumerate() {
        let Some(to) = made.get(i).and_then(JsValue::as_object) else {
            continue;
        };
        match item {
            Item::Array(_, own) | Item::Object(own) => {
                for (name, no) in own {
                    let name = PropertyKey::from(JsString::from(name.as_slice()));
                    to.create_data_property_or_throw(name, at(&made, *no), ctx)?;
                }
            }
            Item::Map(own) => {
                let to = JsMap::from_object(to)?;
                for (k, v) in own {
                    to.set(at(&made, *k), at(&made, *v), ctx)?;
                }
            }
            Item::Set(own) => {
                let Ok(to) = JsSet::from_object(to) else {
                    continue;
                };
                for v in own {
                    to.add(at(&made, *v), ctx)?;
                }
            }
            _ => {}
        }
    }
    Ok(at(&made, 0))
}

/// An item by itself, as far as it is that.
fn alone(ctx: &mut Context, page: &Rc<RefCell<Page>>, item: &Item) -> JsResult<JsValue> {
    let text = |u: &Units| JsString::from(u.as_slice());
    let lossy = |u: &Units| String::from_utf16_lossy(u);
    Ok(match item {
        Item::Undefined | Item::Boxed(_) | Item::View(..) => JsValue::undefined(),
        Item::Null => JsValue::null(),
        Item::Bool(b) => (*b).into(),
        Item::Number(n) => (*n).into(),
        Item::BigInt(t) => match JsBigInt::from_string(&lossy(t)) {
            Some(n) => n.into(),
            None => return Err(clone::cannot(ctx, "that is no number")),
        },
        Item::Text(t) => text(t).into(),
        Item::Date(n) => {
            let new = JsDate::new(ctx);
            new.set_time(*n, ctx)?;
            new.into()
        }
        Item::RegExp(source, flags) => JsRegExp::new(text(source), text(flags), ctx)?.into(),
        Item::Buffer(b) => boa::bytes_out(ctx, rt::Bytes(b.clone()), "ArrayBuffer")?,
        Item::Array(length, _) => {
            let new = JsArray::new(ctx)?;
            new.set(js_string!("length"), *length, true, ctx)?;
            new.into()
        }
        Item::Object(_) => ObjectInitializer::new(ctx).build().into(),
        Item::Map(_) => JsMap::new(ctx).into(),
        Item::Set(_) => JsSet::new(ctx).into(),
        Item::Error(name, says) => clone::error_called(ctx, &lossy(name), says.as_ref().map(lossy)),
        Item::Blob(kind, file, bytes) => {
            let new = Blob {
                bytes: bytes.as_slice().into(),
                kind: super::blob::tidy_kind(&lossy(kind)),
                file: file.as_ref().map(|(n, at)| (lossy(n), *at as i64)),
            };
            let new: H<host::Blob> = page.borrow_mut().new_blob(new);
            boa::wrap::<Page, _>(ctx, "Blob", new)?
        }
        Item::Pixels(size, bytes) => canvas::picture(ctx, page, *size, Some(bytes.clone()))?,
        Item::Bitmap(size, bytes) => loose::bitmap_with(ctx, page, *size, bytes.clone())?,
        Item::Key(key) => match subtle::unpacked(ctx, page, key)? {
            Some(key) => key,
            None => return Err(clone::cannot(ctx, "that is no key")),
        },
        Item::Rect(changes, sides) => {
            let thing = Thing::Rect(*sides);
            let new: H<host::DOMRectReadOnly> = from_key(page.borrow_mut().things.add(thing));
            let name = if *changes {
                "DOMRect"
            } else {
                "DOMRectReadOnly"
            };
            boa::wrap::<Page, _>(ctx, name, new)?
        }
    })
}
