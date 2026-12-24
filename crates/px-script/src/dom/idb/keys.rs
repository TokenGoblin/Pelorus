//! Keys as script has them, and as bytes that are in the same order.
//!
//! A number, then a date, then text, then bytes, then a list. Each kind begins with a byte
//! that says so. Text and bytes have a one before every unit and a zero at the end, so that
//! what begins like another and goes on is after it.

use boa_engine::object::JsObject;
use boa_engine::object::builtins::{JsArray, JsArrayBuffer, JsDataView, JsDate, JsTypedArray};
use boa_engine::{Context, JsResult, JsString, JsValue, js_string};

use super::data::{Key, Path};

const NUMBER: u8 = 0x10;
const DATE: u8 = 0x20;
const TEXT: u8 = 0x30;
const BYTES: u8 = 0x40;
const LIST: u8 = 0x50;

/// How deep lists may be in one another.
const DEEP: usize = 64;

fn put_number(out: &mut Key, n: f64) {
    // `-0` is `0`.
    let bits = if n == 0.0 { 0 } else { n.to_bits() };
    let sign = 1 << 63;
    let ordered = if bits & sign == 0 { bits | sign } else { !bits };
    out.extend(ordered.to_be_bytes());
}

fn number(bytes: &[u8]) -> f64 {
    let ordered = bytes.try_into().map_or(0, u64::from_be_bytes);
    let sign = 1 << 63;
    f64::from_bits(if ordered & sign == 0 {
        !ordered
    } else {
        ordered ^ sign
    })
}

fn put_bytes(out: &mut Key, bytes: &[u8]) {
    out.push(BYTES);
    bytes.iter().for_each(|b| out.extend([1, *b]));
    out.push(0);
}

/// The key that a value is; `None` when it is none.
pub(super) fn key_of(ctx: &mut Context, v: &JsValue) -> JsResult<Option<Key>> {
    let mut out = Key::new();
    Ok(add(ctx, v, &mut out, &mut Vec::new())?.then_some(out))
}

fn add(
    ctx: &mut Context,
    v: &JsValue,
    out: &mut Key,
    within: &mut Vec<JsObject>,
) -> JsResult<bool> {
    if let Some(n) = v.as_number() {
        out.push(NUMBER);
        put_number(out, n);
        return Ok(!n.is_nan());
    }
    if let Some(s) = v.as_string() {
        out.push(TEXT);
        for unit in s.iter() {
            let [high, low] = unit.to_be_bytes();
            out.extend([1, high, low]);
        }
        out.push(0);
        return Ok(true);
    }
    let Some(o) = v.as_object() else {
        return Ok(false);
    };
    if let Ok(date) = JsDate::from_object(o.clone()) {
        let n = date.get_time(ctx)?.as_number().unwrap_or(f64::NAN);
        out.push(DATE);
        put_number(out, n);
        return Ok(!n.is_nan());
    }
    if let Some(bytes) = bytes_of(ctx, &o)? {
        put_bytes(out, &bytes);
        return Ok(true);
    }
    if !o.is_array() || within.len() >= DEEP || within.contains(&o) {
        return Ok(false);
    }
    out.push(LIST);
    within.push(o.clone());
    let length = o.get(js_string!("length"), ctx)?.to_length(ctx)?;
    for i in 0..length {
        if !o.has_own_property(i, ctx)? {
            return Ok(false);
        }
        let item = o.get(i, ctx)?;
        if !add(ctx, &item, out, within)? {
            return Ok(false);
        }
    }
    within.pop();
    out.push(0);
    Ok(true)
}

/// What an `ArrayBuffer` or a view of one shows.
fn bytes_of(ctx: &mut Context, o: &JsObject) -> JsResult<Option<Vec<u8>>> {
    let whole = |b: &JsArrayBuffer| b.to_vec().unwrap_or_default();
    if let Ok(b) = JsArrayBuffer::from_object(o.clone()) {
        return Ok(Some(whole(&b)));
    }
    let (buffer, from, length) = if let Ok(a) = JsTypedArray::from_object(o.clone()) {
        (a.buffer(ctx)?, a.byte_offset(ctx)?, a.byte_length(ctx)?)
    } else if let Ok(d) = JsDataView::from_object(o.clone()) {
        let (from, length) = (d.byte_offset(ctx)?, d.byte_length(ctx)?);
        let at = |n: u64| usize::try_from(n).unwrap_or(usize::MAX);
        (d.buffer(ctx)?, at(from), at(length))
    } else {
        return Ok(None);
    };
    let buffer = buffer.as_object().map(JsArrayBuffer::from_object);
    let all = buffer.and_then(Result::ok).map(|b| whole(&b));
    let part = all.and_then(|b| b.get(from..from.checked_add(length)?).map(<[u8]>::to_vec));
    Ok(Some(part.unwrap_or_default()))
}

/// The value that a key is for script.
pub(super) fn value_of(ctx: &mut Context, key: &[u8]) -> JsResult<JsValue> {
    let mut rest = key;
    // The lists that are being read, the innermost last.
    let mut open: Vec<Vec<JsValue>> = Vec::new();
    loop {
        let kind = take(&mut rest, 1).first().copied().unwrap_or(0);
        let made: JsValue = match kind {
            NUMBER => number(take(&mut rest, 8)).into(),
            DATE => {
                let time = number(take(&mut rest, 8));
                let make = ctx.intrinsics().constructors().date().constructor();
                make.construct(&[time.into()], None, ctx)?.into()
            }
            TEXT => {
                let mut units = Vec::new();
                while let [1, high, low, after @ ..] = rest {
                    units.push(u16::from_be_bytes([*high, *low]));
                    rest = after;
                }
                take(&mut rest, 1);
                JsString::from(units.as_slice()).into()
            }
            BYTES => {
                let mut bytes = Vec::new();
                while let [1, byte, after @ ..] = rest {
                    bytes.push(*byte);
                    rest = after;
                }
                take(&mut rest, 1);
                JsArrayBuffer::from_byte_block(
                    boa_engine::object::builtins::AlignedVec::from_iter(0, bytes),
                    ctx,
                )?
                .into()
            }
            LIST => {
                open.push(Vec::new());
                continue;
            }
            // The end of a list.
            _ => match open.pop() {
                Some(all) => JsArray::from_iter(all, ctx).into(),
                None => return Ok(JsValue::undefined()),
            },
        };
        match open.last_mut() {
            Some(list) => list.push(made),
            None => return Ok(made),
        }
    }
}

fn take<'a>(from: &mut &'a [u8], n: usize) -> &'a [u8] {
    let (now, rest) = from.split_at_checked(n).unwrap_or((from, &[]));
    *from = rest;
    now
}

// -- where a key is in a value -------------------------------------------------

/// The path that script says; `None` when it is none.
pub(super) fn path_of(ctx: &mut Context, v: &JsValue) -> JsResult<Option<Path>> {
    let fine = |p: &String| p.is_empty() || p.split('.').all(is_name);
    if let Some(list) = v.as_object().filter(JsObject::is_array) {
        let mut all = Vec::new();
        for i in 0..list.get(js_string!("length"), ctx)?.to_length(ctx)? {
            let item = list.get(i, ctx)?;
            all.push(item.to_string(ctx)?.to_std_string_lossy());
        }
        return Ok((!all.is_empty() && all.iter().all(fine)).then_some(Path::Many(all)));
    }
    let text = v.to_string(ctx)?.to_std_string_lossy();
    Ok(fine(&text).then_some(Path::One(text)))
}

fn is_name(part: &str) -> bool {
    let mut all = part.chars();
    let first = |c: char| c.is_alphabetic() || c == '$' || c == '_';
    all.next().is_some_and(first)
        && all.all(|c| first(c) || c.is_numeric() || matches!(c, '\u{200c}' | '\u{200d}'))
}

pub(super) fn path_value(ctx: &mut Context, path: Option<&Path>) -> JsValue {
    let text = |p: &String| JsValue::from(JsString::from(p.as_str()));
    match path {
        None => JsValue::null(),
        Some(Path::One(p)) => text(p),
        Some(Path::Many(all)) => JsArray::from_iter(all.iter().map(text), ctx).into(),
    }
}

/// What is at a path of a value that was copied, so that nothing in it is a program of the
/// page. `None` when nothing is.
fn find(ctx: &mut Context, value: &JsValue, path: &str) -> JsResult<Option<JsValue>> {
    let mut now = value.clone();
    if path.is_empty() {
        return Ok(Some(now));
    }
    for part in path.split('.') {
        let name = JsString::from(part);
        let Some(o) = now.as_object() else {
            match now.as_string() {
                Some(s) if part == "length" => now = JsValue::from(s.len()),
                _ => return Ok(None),
            }
            continue;
        };
        // What a file says of itself is not its own.
        let known = matches!(part, "size" | "type" | "name" | "lastModified");
        if !o.has_own_property(name.clone(), ctx)?
            && !(known && super::super::boa::is_platform(ctx, &o))
        {
            return Ok(None);
        }
        now = o.get(name, ctx)?;
        if now.is_undefined() {
            return Ok(None);
        }
    }
    Ok(Some(now))
}

/// The keys that a value has at a path: none, one, or with `multi` one for each of a list.
/// `Err(())` in it when there is something that is no key.
pub(super) fn keys_in(
    ctx: &mut Context,
    value: &JsValue,
    path: &Path,
    multi: bool,
) -> JsResult<Result<Vec<Key>, ()>> {
    let found = match path {
        Path::One(p) => find(ctx, value, p)?,
        Path::Many(all) => {
            let mut parts = Vec::new();
            for p in all {
                match find(ctx, value, p)? {
                    Some(v) => parts.push(v),
                    None => return Ok(Ok(Vec::new())),
                }
            }
            Some(JsArray::from_iter(parts, ctx).into())
        }
    };
    let Some(found) = found else {
        return Ok(Ok(Vec::new()));
    };
    let list = found.as_object().filter(|o| multi && o.is_array());
    let Some(list) = list else {
        return Ok(key_of(ctx, &found)?.map(|k| vec![k]).ok_or(()));
    };
    // Of a list, what is no key is passed over.
    let mut all = std::collections::BTreeSet::new();
    for i in 0..list.get(js_string!("length"), ctx)?.to_length(ctx)? {
        let item = list.get(i, ctx)?;
        all.extend(key_of(ctx, &item)?);
    }
    Ok(Ok(all.into_iter().collect()))
}

/// Whether a key can be put into a value at a path.
pub(super) fn has_room(ctx: &mut Context, value: &JsValue, path: &str) -> JsResult<bool> {
    let mut now = value.clone();
    let mut parts = path.split('.').peekable();
    while let Some(part) = parts.next() {
        let Some(o) = now.as_object() else {
            return Ok(false);
        };
        let name = JsString::from(part);
        if parts.peek().is_none() || !o.has_own_property(name.clone(), ctx)? {
            return Ok(true);
        }
        now = o.get(name, ctx)?;
    }
    Ok(false)
}

/// Put a key into a value at a path that has room for it.
pub(super) fn put_in(ctx: &mut Context, value: &JsValue, path: &str, key: JsValue) -> JsResult<()> {
    let mut now = value.as_object();
    let mut parts = path.split('.').peekable();
    while let (Some(part), Some(o)) = (parts.next(), now.take()) {
        let name = JsString::from(part);
        if parts.peek().is_none() {
            return o.create_data_property_or_throw(name, key, ctx).map(drop);
        }
        if !o.has_own_property(name.clone(), ctx)? {
            let new = JsObject::with_object_proto(ctx.intrinsics());
            o.create_data_property_or_throw(name.clone(), new, ctx)?;
        }
        now = o.get(name, ctx)?.as_object();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use boa_engine::Source;

    fn key(ctx: &mut Context, js: &str) -> Option<Key> {
        let v = ctx.eval(Source::from_bytes(js)).expect(js);
        key_of(ctx, &v).expect(js)
    }

    #[test]
    fn keys_are_in_order_and_come_back() {
        let ctx = &mut Context::default();
        let all = [
            "-Infinity",
            "-2.5",
            "-1e-300",
            "0",
            "1e-300",
            "2",
            "1e9",
            "Infinity",
            "new Date(-5)",
            "new Date(0)",
            "new Date(8e12)",
            "''",
            "'\\0'",
            "'\\0a'",
            "'a'",
            "'a\\0'",
            "'aa'",
            "'b'",
            "'\\uffff'",
            "new Uint8Array([]).buffer",
            "new Uint8Array([0])",
            "new Uint8Array([0,255]).subarray(0,2)",
            "new DataView(new Uint8Array([1]).buffer)",
            "[]",
            "[1]",
            "[1,2]",
            "[2]",
            "['']",
            "[[]]",
            "[[1],1]",
        ];
        let keys: Vec<Key> = all
            .iter()
            .map(|js| key(ctx, js).unwrap_or_else(|| panic!("{js}")))
            .collect();
        for pair in keys.windows(2) {
            assert!(pair[0] < pair[1], "{pair:?}");
        }
        for k in &keys {
            let v = value_of(ctx, k).expect("a value");
            assert_eq!(key_of(ctx, &v).expect("a key").as_ref(), Some(k));
        }
        assert_eq!(key(ctx, "-0"), key(ctx, "0"));
    }

    #[test]
    fn what_is_no_key_is_none() {
        let ctx = &mut Context::default();
        for js in [
            "NaN",
            "undefined",
            "null",
            "true",
            "({})",
            "new Date(NaN)",
            "[undefined]",
            "[,1]",
            "(()=>{let a=[];a.push(a);return a})()",
            "1n",
            "Symbol()",
            "(()=>{})",
        ] {
            assert_eq!(key(ctx, js), None, "{js}");
        }
    }

    #[test]
    fn a_path_finds_its_keys() {
        let ctx = &mut Context::default();
        let js = "({a:{b:3},t:['x','y','x',null],s:'four',u:undefined,o:{}})";
        let v = ctx.eval(Source::from_bytes(js)).expect(js);
        let mut at = |path: Path, multi| {
            let found = keys_in(ctx, &v, &path, multi).expect("found");
            found.map(|all| {
                let text = |k: &Key| {
                    let v = value_of(ctx, k).expect("value");
                    v.display().to_string()
                };
                all.iter().map(text).collect::<Vec<_>>().join(" ")
            })
        };
        let one = |p: &str| Path::One(p.into());
        assert_eq!(at(one("a.b"), false), Ok("3".into()));
        assert_eq!(at(one("s.length"), false), Ok("4".into()));
        assert_eq!(at(one("u"), false), Ok(String::new()));
        assert_eq!(at(one("a.c"), false), Ok(String::new()));
        assert_eq!(at(one("o"), false), Err(()));
        assert_eq!(at(one("t"), true), Ok("\"x\" \"y\"".into()));
        assert_eq!(at(one("t"), false), Err(()));
        let many = Path::Many(vec!["a.b".into(), "s".into()]);
        assert_eq!(at(many, false), Ok("[ 3, \"four\" ]".into()));
        let many = Path::Many(vec!["a.b".into(), "no".into()]);
        assert_eq!(at(many, false), Ok(String::new()));
        for (js, fine) in [
            ("'a.b'", true),
            ("''", true),
            ("'a b'", false),
            ("'a.'", false),
            ("[]", false),
            ("['a','b.c']", true),
        ] {
            let v = ctx.eval(Source::from_bytes(js)).expect(js);
            assert_eq!(path_of(ctx, &v).expect(js).is_some(), fine, "{js}");
        }
    }

    #[test]
    fn a_key_is_put_where_there_is_room() {
        let ctx = &mut Context::default();
        let v = ctx
            .eval(Source::from_bytes("({a:{},n:1})"))
            .expect("an object");
        assert!(has_room(ctx, &v, "a.b.c").expect("asked"));
        assert!(!has_room(ctx, &v, "n.x").expect("asked"));
        put_in(ctx, &v, "a.b.c", 5.into()).expect("put");
        ctx.register_global_property(js_string!("v"), v, boa_engine::property::Attribute::all())
            .expect("a global");
        let json = ctx
            .eval(Source::from_bytes("JSON.stringify(v)"))
            .expect("text");
        assert_eq!(
            json.display().to_string(),
            "\"{\\\"a\\\":{\\\"b\\\":{\\\"c\\\":5}},\\\"n\\\":1}\""
        );
    }
}
