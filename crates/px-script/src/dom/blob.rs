//! `Blob`, `File` and `FileReader`, `TextEncoder` and `TextDecoder`, and random bytes:
//! what a page does with bytes that are nobody else's.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use boa_engine::object::builtins::{JsArrayBuffer, JsPromise, JsTypedArray, JsUint8Array};
use boa_engine::object::{JsObject, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{Context, JsNativeError, JsResult, JsString, JsValue, js_string};
use px_dom::encoding::{Decoder, Encoding};

use super::events::{self, Fired, Member};
use super::host::{self, rt};
use super::things::Thing;
use super::{H, Key, Page, R, boa, dom, from_key, key};

/// Bytes that stay as they are, and what they are said to be.
#[derive(Clone, Debug)]
pub(crate) struct Blob {
    pub bytes: Arc<[u8]>,
    pub kind: String,
    /// The name and the time of a `File`.
    pub file: Option<(String, i64)>,
}

/// The most that one of them holds.
const MOST: usize = 256 << 20;

type Part = host::BufferSourceOrBlobOrUsvString;

/// A type as it is kept: nothing, when it cannot be one.
pub(super) fn tidy_kind(kind: &str) -> String {
    if kind.chars().all(|c| (' '..='~').contains(&c)) {
        kind.to_ascii_lowercase()
    } else {
        String::new()
    }
}

impl Page {
    pub fn blob<T>(&self, this: H<T>) -> R<&Blob> {
        match self.things.get(key(this)) {
            Some(Thing::Blob(b)) => Ok(b),
            _ => Err(rt::HostError::Stale),
        }
    }

    pub fn new_blob<T>(&mut self, blob: Blob) -> H<T> {
        from_key(self.things.add(Thing::Blob(Box::new(blob))))
    }

    fn put_together(&self, parts: Vec<Part>, endings: host::EndingType) -> R<Arc<[u8]>> {
        let mut out = Vec::new();
        for part in parts {
            match part {
                Part::BufferSource(b) => out.extend_from_slice(&b.0),
                Part::Blob(b) => out.extend_from_slice(&self.blob(b)?.bytes),
                // The same on every computer.
                Part::UsvString(s) if endings == host::EndingType::Native => {
                    out.extend_from_slice(s.replace("\r\n", "\n").replace('\r', "\n").as_bytes());
                }
                Part::UsvString(s) => out.extend_from_slice(s.as_bytes()),
            }
            if out.len() > MOST {
                return dom("QuotaExceededError", "that is too much for one blob");
            }
        }
        Ok(out.into())
    }

    /// Milliseconds since 1970.
    pub fn time_now(&self) -> i64 {
        self.shared.upgrade().map_or(0, |s| s.wall_ms())
    }
}

/// Where in `len` a slice begins or ends that is said to at `at`.
fn within(at: i64, len: usize) -> usize {
    let from_end = |n: i64| len.saturating_sub(usize::try_from(n.unsigned_abs()).unwrap_or(len));
    if at < 0 {
        from_end(at)
    } else {
        usize::try_from(at).unwrap_or(len).min(len)
    }
}

impl host::BlobHost for Page {
    fn construct(
        &mut self,
        parts: Option<Vec<Part>>,
        o: host::BlobPropertyBag,
    ) -> R<H<host::Blob>> {
        let bytes = self.put_together(parts.unwrap_or_default(), o.endings)?;
        Ok(self.new_blob(Blob {
            bytes,
            kind: tidy_kind(&o.r#type),
            file: None,
        }))
    }

    fn size(&mut self, this: H<host::Blob>) -> R<u64> {
        Ok(self.blob(this)?.bytes.len() as u64)
    }

    fn r#type(&mut self, this: H<host::Blob>) -> R<String> {
        Ok(self.blob(this)?.kind.clone())
    }

    fn slice(
        &mut self,
        this: H<host::Blob>,
        start: Option<i64>,
        end: Option<i64>,
        kind: Option<String>,
    ) -> R<H<host::Blob>> {
        let all = Arc::clone(&self.blob(this)?.bytes);
        let from = within(start.unwrap_or(0), all.len());
        let to = end.map_or(all.len(), |e| within(e, all.len())).max(from);
        Ok(self.new_blob(Blob {
            bytes: all.get(from..to).unwrap_or_default().into(),
            kind: tidy_kind(&kind.unwrap_or_default()),
            file: None,
        }))
    }
}

impl host::FileHost for Page {
    fn webkit_relative_path(&mut self, _: H<host::File>) -> R<String> {
        // Files are picked one by one, and no page is told which folder they were in.
        Ok(String::new())
    }

    fn construct(
        &mut self,
        parts: Vec<Part>,
        name: String,
        o: host::FilePropertyBag,
    ) -> R<H<host::File>> {
        let bytes = self.put_together(parts, o.parent.endings)?;
        let at = o.last_modified.unwrap_or_else(|| self.time_now());
        Ok(self.new_blob(Blob {
            bytes,
            kind: tidy_kind(&o.parent.r#type),
            file: Some((name, at)),
        }))
    }

    fn name(&mut self, this: H<host::File>) -> R<String> {
        Ok(self.blob(this)?.file.clone().unwrap_or_default().0)
    }

    fn last_modified(&mut self, this: H<host::File>) -> R<i64> {
        Ok(self.blob(this)?.file.as_ref().map_or(0, |f| f.1))
    }
}

/// `blob.text()` and the others.
pub(crate) fn read_all(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<host::Blob>,
    what: super::fetch::As,
) -> JsResult<JsValue> {
    use super::fetch::As;
    let bytes = page.borrow().blob(this).map(|b| Arc::clone(&b.bytes));
    let bytes = bytes.map_err(|e| boa::host_error(ctx, e))?;
    let value = match what {
        As::Text => JsString::from(px_dom::encoding::utf8(&bytes).as_str()).into(),
        As::Bytes => boa::bytes_out(ctx, rt::Bytes(bytes.to_vec()), "Uint8Array")?,
        _ => boa::bytes_out(ctx, rt::Bytes(bytes.to_vec()), "ArrayBuffer")?,
    };
    Ok(JsPromise::resolve(value, ctx)?.into())
}

/// What bytes are read as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReadAs {
    Text,
    Buffer,
    /// A byte to a character.
    Binary,
    Address,
}

#[derive(Default)]
pub(crate) struct Reader {
    state: u16,
    result: Option<Read>,
    /// Counts the reads, so that one that was given up is known.
    turn: u32,
    what: Option<(Blob, ReadAs, Option<String>)>,
}

#[derive(Clone)]
enum Read {
    Text(String),
    Bytes(Arc<[u8]>),
}

impl Reader {
    /// Whether script has something coming from it.
    pub fn is_busy(&self) -> bool {
        self.state == host::FileReader::LOADING
    }
}

impl Page {
    fn reader(&mut self, this: Key) -> R<&mut Reader> {
        match self.things.get_mut(this) {
            Some(Thing::Reader(r)) => Ok(r),
            _ => Err(rt::HostError::Stale),
        }
    }
}

impl host::FileReaderHost for Page {
    fn construct(&mut self) -> R<H<host::FileReader>> {
        Ok(from_key(self.things.add(Thing::Reader(Box::default()))))
    }

    fn ready_state(&mut self, this: H<host::FileReader>) -> R<u16> {
        Ok(self.reader(key(this))?.state)
    }
}

/// An event about how much has come.
pub(crate) fn progress(kind: &str, loaded: usize, total: usize) -> Fired {
    let n = |n: usize| Member::Number(n as f64);
    Fired {
        interface: "ProgressEvent",
        ..Fired::plain(kind)
    }
    .with("lengthComputable", Member::Flag(total > 0))
    .with("loaded", n(loaded))
    .with("total", n(total))
}

/// `readAsText` and the others.
pub(crate) fn read(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<host::FileReader>,
    blob: H<host::Blob>,
    what: ReadAs,
    label: Option<String>,
) -> JsResult<()> {
    let at = key(this);
    let begun = {
        let mut p = page.borrow_mut();
        let blob = p.blob(blob).cloned();
        blob.and_then(|blob| {
            let r = p.reader(at)?;
            if r.is_busy() {
                return dom("InvalidStateError", "it is reading something already");
            }
            r.state = host::FileReader::LOADING;
            r.result = None;
            r.turn = r.turn.wrapping_add(1);
            r.what = Some((blob, what, label));
            Ok(r.turn)
        })
    };
    let turn = begun.map_err(|e| boa::host_error(ctx, e))?;
    super::hold(ctx, page, at)?;
    crate::runtime::soon(ctx, page, move |ctx, page| have_read(ctx, page, at, turn));
    Ok(())
}

fn have_read(ctx: &mut Context, page: &Rc<RefCell<Page>>, at: Key, turn: u32) -> JsResult<()> {
    let is_on = |page: &Rc<RefCell<Page>>| {
        let mut p = page.borrow_mut();
        p.reader(at).is_ok_and(|r| r.turn == turn && r.is_busy())
    };
    if !is_on(page) {
        return Ok(());
    }
    let what = page
        .borrow_mut()
        .reader(at)
        .ok()
        .and_then(|r| r.what.take());
    let Some((blob, what, label)) = what else {
        return Ok(());
    };
    let len = blob.bytes.len();
    events::fire(ctx, page, at, &progress("loadstart", 0, len), false)?;
    if !is_on(page) {
        return Ok(());
    }
    if len > 0 {
        events::fire(ctx, page, at, &progress("progress", len, len), false)?;
        if !is_on(page) {
            return Ok(());
        }
    }
    let result = match what {
        ReadAs::Buffer => Read::Bytes(Arc::clone(&blob.bytes)),
        ReadAs::Binary => Read::Text(blob.bytes.iter().map(|b| char::from(*b)).collect()),
        ReadAs::Text => {
            let said = label.as_deref().and_then(Encoding::of_label);
            let said = said.or_else(|| {
                let (_, charset) = super::headers::kind_and_charset(blob.kind.as_bytes())?;
                Encoding::of_label(&charset?)
            });
            Read::Text(said.unwrap_or(Encoding::Utf8).decode(&blob.bytes))
        }
        ReadAs::Address => {
            let kind = match blob.kind.as_str() {
                "" => "application/octet-stream",
                kind => kind,
            };
            let coded = super::window::encode64(&blob.bytes);
            Read::Text(format!("data:{kind};base64,{coded}"))
        }
    };
    if let Ok(r) = page.borrow_mut().reader(at) {
        r.state = host::FileReader::DONE;
        r.result = Some(result);
    }
    events::fire(ctx, page, at, &progress("load", len, len), false)?;
    // A listener may have it read something else.
    let again = page.borrow_mut().reader(at).is_ok_and(|r| r.is_busy());
    if !again {
        events::fire(ctx, page, at, &progress("loadend", len, len), false)?;
        super::rest(page, at);
    }
    Ok(())
}

/// `reader.abort()`.
pub(crate) fn give_up(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<host::FileReader>,
) -> JsResult<()> {
    let at = key(this);
    let was = {
        let mut p = page.borrow_mut();
        p.reader(at).is_ok_and(|r| {
            r.result = None;
            r.what = None;
            r.turn = r.turn.wrapping_add(1);
            let was = r.is_busy();
            if was {
                r.state = host::FileReader::DONE;
            }
            was
        })
    };
    if was {
        events::fire(ctx, page, at, &progress("abort", 0, 0), false)?;
        let again = page.borrow_mut().reader(at).is_ok_and(|r| r.is_busy());
        if !again {
            events::fire(ctx, page, at, &progress("loadend", 0, 0), false)?;
            super::rest(page, at);
        }
    }
    Ok(())
}

/// `reader.result`.
pub(crate) fn result_of(
    page: &Rc<RefCell<Page>>,
    this: H<host::FileReader>,
) -> Option<host::DomStringOrArrayBuffer> {
    let mut p = page.borrow_mut();
    Some(match p.reader(key(this)).ok()?.result.clone()? {
        Read::Text(t) => host::DomStringOrArrayBuffer::DomString(t),
        Read::Bytes(b) => host::DomStringOrArrayBuffer::ArrayBuffer(rt::Bytes(b.to_vec())),
    })
}

/// A `TextDecoder`.
pub(crate) struct Reading {
    encoding: Encoding,
    fatal: bool,
    keep_mark: bool,
    decoder: Decoder,
    /// The first character has not come: a mark there is not part of the text.
    fresh: bool,
}

impl Page {
    fn reading<T>(&mut self, this: H<T>) -> R<&mut Reading> {
        match self.things.get_mut(key(this)) {
            Some(Thing::Reading(r)) => Ok(r),
            _ => Err(rt::HostError::Stale),
        }
    }
}

impl host::TextDecoderHost for Page {
    fn construct(&mut self, label: String, o: host::TextDecoderOptions) -> R<H<host::TextDecoder>> {
        self.new_reading(&label, &o)
    }

    fn encoding(&mut self, this: H<host::TextDecoder>) -> R<String> {
        Ok(self.reading(this)?.encoding.name().to_owned())
    }

    fn fatal(&mut self, this: H<host::TextDecoder>) -> R<bool> {
        Ok(self.reading(this)?.fatal)
    }

    fn ignore_bom(&mut self, this: H<host::TextDecoder>) -> R<bool> {
        Ok(self.reading(this)?.keep_mark)
    }

    fn decode(
        &mut self,
        this: H<host::TextDecoder>,
        input: Option<rt::Bytes>,
        o: host::TextDecodeOptions,
    ) -> R<String> {
        self.read_text(key(this), input, o.stream)
    }
}

impl host::TextDecoderStreamHost for Page {
    fn encoding(&mut self, this: H<host::TextDecoderStream>) -> R<String> {
        Ok(self.reading(this)?.encoding.name().to_owned())
    }

    fn fatal(&mut self, this: H<host::TextDecoderStream>) -> R<bool> {
        Ok(self.reading(this)?.fatal)
    }

    fn ignore_bom(&mut self, this: H<host::TextDecoderStream>) -> R<bool> {
        Ok(self.reading(this)?.keep_mark)
    }
}

impl host::TextEncoderStreamHost for Page {
    fn encoding(&mut self, _: H<host::TextEncoderStream>) -> R<String> {
        Ok("utf-8".to_owned())
    }
}

impl Page {
    /// What decodes text, for the two interfaces that do.
    pub(super) fn new_reading<T>(&mut self, label: &str, o: &host::TextDecoderOptions) -> R<H<T>> {
        let Some(encoding) = Encoding::of_label(label) else {
            return Err(rt::HostError::Range(format!("'{label}' is not read here")));
        };
        let new = Reading {
            encoding,
            fatal: o.fatal,
            keep_mark: o.ignore_bom,
            decoder: Decoder::new(encoding),
            fresh: true,
        };
        Ok(from_key(self.things.add(Thing::Reading(Box::new(new)))))
    }

    /// The text of these bytes, of which there are more to come or not.
    pub(super) fn read_text(&mut self, of: Key, input: Option<rt::Bytes>, more: bool) -> R<String> {
        let r = self.reading(from_key::<host::TextDecoder>(of))?;
        let bytes = input.map(|b| b.0).unwrap_or_default();
        let (mut text, good) = r.decoder.decode(&bytes, !more);
        if r.fresh && !text.is_empty() {
            r.fresh = false;
            if !r.keep_mark && text.starts_with('\u{feff}') {
                text.remove(0);
            }
        }
        if !more {
            r.fresh = true;
        }
        if r.fatal && !good {
            r.decoder = Decoder::new(r.encoding);
            r.fresh = true;
            return Err(rt::HostError::Type("those bytes are no text".to_owned()));
        }
        Ok(text)
    }
}

impl host::TextEncoderHost for Page {
    fn construct(&mut self) -> R<H<host::TextEncoder>> {
        Ok(from_key(self.things.add(Thing::Writing)))
    }

    fn encoding(&mut self, _: H<host::TextEncoder>) -> R<String> {
        Ok("utf-8".to_owned())
    }

    fn encode(&mut self, _: H<host::TextEncoder>, input: String) -> R<rt::Bytes> {
        Ok(rt::Bytes(input.into_bytes()))
    }
}

/// The part of its buffer that an array of numbers is of, to be written to.
fn write_to(
    ctx: &mut Context,
    array: JsObject,
    write: impl FnOnce(&mut [u8]) -> bool,
) -> JsResult<bool> {
    let array = JsTypedArray::from_object(array)?;
    let (from, len) = (array.byte_offset(ctx)?, array.byte_length(ctx)?);
    let of = array.buffer(ctx)?.as_object();
    let Some(of) = of.and_then(|o| JsArrayBuffer::from_object(o).ok()) else {
        return Ok(false);
    };
    let Some(mut all) = of.data_mut() else {
        return Ok(false);
    };
    let end = from.saturating_add(len);
    Ok(all.get_mut(from..end).is_some_and(write))
}

/// `encoder.encodeInto(text, array)`.
pub(crate) fn encode_into(ctx: &mut Context, text: &str, into: &JsValue) -> JsResult<JsValue> {
    let into = into.as_object();
    let Some(into) = into.filter(|o| JsUint8Array::from_object(o.clone()).is_ok()) else {
        let e = JsNativeError::typ().with_message("that is no Uint8Array");
        return Err(e.into());
    };
    let (mut read, mut written) = (0, 0);
    write_to(ctx, into, |to| {
        for c in text.chars() {
            let Some(to) = to.get_mut(written..written + c.len_utf8()) else {
                break;
            };
            c.encode_utf8(to);
            written += c.len_utf8();
            read += c.len_utf16();
        }
        true
    })?;
    let all = Attribute::all();
    let made = ObjectInitializer::new(ctx)
        .property(js_string!("read"), read as f64, all)
        .property(js_string!("written"), written as f64, all)
        .build();
    Ok(made.into())
}

/// The most random bytes that are given at once (Web Cryptography, "getRandomValues").
const MOST_RANDOM: usize = 65_536;

/// `crypto.getRandomValues(array)`.
pub(crate) fn random_values(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    array: JsValue,
) -> JsResult<JsValue> {
    let object = array.as_object();
    let whole = object.as_ref().is_some_and(|o| {
        let kind = JsTypedArray::from_object(o.clone())
            .ok()
            .and_then(|a| a.kind());
        kind.is_some_and(|k| !format!("{k:?}").starts_with("Float"))
    });
    let Some(object) = object.filter(|_| whole) else {
        let e = boa::dom_exception(
            ctx,
            "TypeMismatchError",
            "that is no array of whole numbers",
        );
        return Err(e);
    };
    let len = JsTypedArray::from_object(object.clone())?.byte_length(ctx)?;
    if len > MOST_RANDOM {
        let e = boa::dom_exception(ctx, "QuotaExceededError", "that is too much at once");
        return Err(e);
    }
    let mut bytes = vec![0; len];
    let filled = page.borrow_mut().outside.random(&mut bytes);
    let filled = filled
        && write_to(ctx, object, |to| {
            let fits = to.len() == bytes.len();
            if fits {
                to.copy_from_slice(&bytes);
            }
            fits
        })?;
    if !filled {
        // Nothing here may pass for random that is not.
        let e = boa::dom_exception(ctx, "OperationError", "there is nothing random to be had");
        return Err(e);
    }
    Ok(array)
}

impl host::CryptoHost for Page {
    fn random_uuid(&mut self, _: H<host::Crypto>) -> R<String> {
        let mut b = [0u8; 16];
        if !self.outside.random(&mut b) {
            return dom("OperationError", "there is nothing random to be had");
        }
        b[6] = b[6] & 0x0f | 0x40;
        b[8] = b[8] & 0x3f | 0x80;
        let mut out = String::with_capacity(36);
        for (i, b) in b.iter().enumerate() {
            if matches!(i, 4 | 6 | 8 | 10) {
                out.push('-');
            }
            out.push_str(&format!("{b:02x}"));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slice_counts_from_either_end() {
        assert_eq!(within(2, 5), 2);
        assert_eq!(within(9, 5), 5);
        assert_eq!(within(-2, 5), 3);
        assert_eq!(within(-9, 5), 0);
        assert_eq!(within(i64::MIN, 5), 0);
    }

    #[test]
    fn a_type_that_cannot_be_one_is_none() {
        assert_eq!(tidy_kind("Text/HTML"), "text/html");
        assert_eq!(tidy_kind("te\u{e9}xt"), "");
    }
}
