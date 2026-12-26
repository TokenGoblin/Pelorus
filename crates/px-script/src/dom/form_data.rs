//! `FormData`, and the two ways its entries are written into the body of a request and
//! read from that of an answer.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use boa_engine::{Context, JsResult};
use px_dom::NodeId;
use px_dom::form::{Picked, Sent};
use url::form_urlencoded;

use super::blob::Blob;
use super::events::{self, Fired, Member};
use super::host::{self, FileOrUsvString, rt};
use super::things::Thing;
use super::{H, Key, Page, R, boa, cast, from_key, key};

#[derive(Clone)]
pub(crate) struct Entry {
    pub name: String,
    pub value: Value,
}

#[derive(Clone)]
pub(crate) enum Value {
    Text(String),
    /// A file, and the object of it that script has seen.
    File(Blob, Option<Key>),
}

/// Every newline as CR LF.
fn crlf(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', "\r\n")
}

fn find(all: &[u8], what: &[u8]) -> Option<usize> {
    if what.is_empty() {
        return None;
    }
    all.windows(what.len()).position(|w| w == what)
}

/// `multipart/form-data`, and the type that names its boundary.
pub(crate) fn multipart(entries: &[Entry]) -> (String, Vec<u8>) {
    // A boundary has to be something that no entry says. Counting up finds one without a
    // random number, which would only be one more thing to tell visits apart by.
    let says = |e: &Entry, b: &[u8]| {
        let in_value = match &e.value {
            Value::Text(t) => find(t.as_bytes(), b),
            Value::File(f, _) => find(&f.bytes, b),
        };
        find(e.name.as_bytes(), b).or(in_value).is_some()
    };
    let mut n = 0u32;
    let boundary = loop {
        let b = format!("----form-boundary-{n:08}");
        if !entries.iter().any(|e| says(e, b.as_bytes())) {
            break b;
        }
        n = n.wrapping_add(1);
    };
    let quoted = |s: &str| {
        s.replace('\r', "%0D")
            .replace('\n', "%0A")
            .replace('"', "%22")
    };
    let mut out = Vec::new();
    for e in entries {
        let name = quoted(&crlf(&e.name));
        let head = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"");
        out.extend_from_slice(head.as_bytes());
        match &e.value {
            Value::Text(t) => {
                out.extend_from_slice(b"\r\n\r\n");
                out.extend_from_slice(crlf(t).as_bytes());
            }
            Value::File(f, _) => {
                let called = f.file.as_ref().map_or("", |f| f.0.as_str());
                let kind = match f.kind.as_str() {
                    "" => "application/octet-stream",
                    kind => kind,
                };
                let head = format!(
                    "; filename=\"{}\"\r\nContent-Type: {kind}\r\n\r\n",
                    quoted(called)
                );
                out.extend_from_slice(head.as_bytes());
                out.extend_from_slice(&f.bytes);
            }
        }
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), out)
}

/// A parameter of a header, quoted or not.
fn parameter(header: &str, name: &str) -> Option<String> {
    let mut rest = header.split_once(';')?.1;
    loop {
        let (key, after) = rest.split_once('=')?;
        let after = after.trim_start();
        let (value, next) = match after.strip_prefix('"') {
            Some(quoted) => {
                let (value, next) = quoted.split_once('"')?;
                (value, next.split_once(';').map_or("", |n| n.1))
            }
            None => after.split_once(';').unwrap_or((after, "")),
        };
        if key.trim().eq_ignore_ascii_case(name) {
            return Some(value.trim_end().to_owned());
        }
        rest = next;
    }
}

/// The entries of a `multipart/form-data` body. `None` when it is none.
pub(crate) fn read_multipart(kind: &str, body: &[u8], now_ms: i64) -> Option<Vec<Entry>> {
    let boundary = format!("--{}", parameter(kind, "boundary")?);
    let mut rest = body.strip_prefix(b"\r\n").unwrap_or(body);
    rest = rest.strip_prefix(boundary.as_bytes())?;
    let end = format!("\r\n{boundary}");
    let mut out = Vec::new();
    loop {
        if rest.starts_with(b"--") {
            return Some(out);
        }
        rest = rest.strip_prefix(b"\r\n")?;
        let head_len = find(rest, b"\r\n\r\n")?;
        let head = String::from_utf8_lossy(rest.get(..head_len)?).into_owned();
        let after = rest.get(head_len + 4..)?;
        let len = find(after, end.as_bytes())?;
        let bytes = after.get(..len)?;
        rest = after.get(len + end.len()..)?;
        let line = |name: &str| {
            head.split("\r\n").find_map(|l| {
                let (n, v) = l.split_once(':')?;
                n.trim()
                    .eq_ignore_ascii_case(name)
                    .then(|| v.trim().to_owned())
            })
        };
        let said = line("content-disposition")?;
        let plain = |s: String| {
            s.replace("%0D", "\r")
                .replace("%0A", "\n")
                .replace("%22", "\"")
        };
        let name = plain(parameter(&said, "name")?);
        let value = match parameter(&said, "filename") {
            Some(called) => Value::File(
                Blob {
                    bytes: bytes.into(),
                    kind: line("content-type").unwrap_or_else(|| "text/plain".to_owned()),
                    file: Some((plain(called), now_ms)),
                },
                None,
            ),
            None => Value::Text(String::from_utf8_lossy(bytes).into_owned()),
        };
        out.push(Entry { name, value });
    }
}

/// The entries of an `application/x-www-form-urlencoded` body.
pub(crate) fn read_urlencoded(body: &[u8]) -> Vec<Entry> {
    form_urlencoded::parse(body)
        .map(|(name, value)| Entry {
            name: name.into_owned(),
            value: Value::Text(value.into_owned()),
        })
        .collect()
}

impl Page {
    pub fn entries_of(&mut self, this: H<host::FormData>) -> R<&mut Vec<Entry>> {
        match self.things.get_mut(key(this)) {
            Some(Thing::Form(all)) => Ok(all),
            _ => Err(rt::HostError::Stale),
        }
    }

    pub fn new_form_data(&mut self, all: Vec<Entry>) -> H<host::FormData> {
        from_key(self.things.add(Thing::Form(all)))
    }

    /// Script's value of an entry.
    fn value_of(&mut self, this: H<host::FormData>, at: usize) -> R<Option<FileOrUsvString>> {
        let Some(entry) = self.entries_of(this)?.get(at).cloned() else {
            return Ok(None);
        };
        Ok(Some(match entry.value {
            Value::Text(t) => FileOrUsvString::UsvString(t),
            Value::File(blob, seen) => {
                let there = seen.filter(|k| self.things.get(*k).is_some());
                let shown = there.unwrap_or_else(|| key(self.new_blob::<host::File>(blob)));
                if let Some(e) = self.entries_of(this)?.get_mut(at)
                    && let Value::File(_, seen) = &mut e.value
                {
                    *seen = Some(shown);
                }
                FileOrUsvString::File(from_key(shown))
            }
        }))
    }

    /// XHR, "create an entry".
    fn entry(
        &self,
        name: String,
        value: host::BlobOrUsvString,
        called: Option<String>,
    ) -> R<Entry> {
        let value = match value {
            host::BlobOrUsvString::UsvString(_) if called.is_some() => {
                return Err(rt::HostError::Type("only a file has a name".to_owned()));
            }
            host::BlobOrUsvString::UsvString(t) => Value::Text(t),
            host::BlobOrUsvString::Blob(b) => {
                let mut blob = self.blob(b)?.clone();
                let same = blob.file.is_some() && called.is_none();
                let was = blob.file.take();
                let at = was.as_ref().map_or_else(|| self.time_now(), |f| f.1);
                let called = called.or(was.map(|f| f.0));
                blob.file = Some((called.unwrap_or_else(|| "blob".to_owned()), at));
                Value::File(blob, same.then(|| key(b)))
            }
        };
        Ok(Entry { name, value })
    }
}

/// Tell a form what it is about to send, for its scripts to add to or take from (HTML,
/// "constructing the entry list").
fn tell(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    form: NodeId,
    data: H<host::FormData>,
) -> JsResult<()> {
    let event = Fired {
        interface: "FormDataEvent",
        bubbles: true,
        ..Fired::plain("formdata")
    }
    .with("formData", Member::Of(key(data), "FormData"));
    events::fire(ctx, page, Page::target_of(form), &event, true).map(drop)
}

/// `new FormData(form, submitter)`.
pub(super) fn construct(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    form: Option<H<host::HTMLFormElement>>,
    by: Option<H<host::HTMLElement>>,
) -> JsResult<H<host::FormData>> {
    let made = {
        let mut p = page.borrow_mut();
        p.of_form(form, by)
    };
    let (data, form) = made.map_err(|e| boa::host_error(ctx, e))?;
    if let Some(form) = form {
        tell(ctx, page, form, data)?;
    }
    Ok(data)
}

/// What a form sends, once its scripts have seen it.
pub(super) fn seen(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    form: NodeId,
    sent: Vec<(String, Sent)>,
) -> JsResult<Vec<(String, Sent)>> {
    let data = {
        let mut p = page.borrow_mut();
        let all = p.entries_from(sent);
        p.new_form_data(all)
    };
    tell(ctx, page, form, data)?;
    let mut p = page.borrow_mut();
    let all = p.entries_of(data).map(std::mem::take).unwrap_or_default();
    Ok(all.into_iter().map(sent_as).collect())
}

fn sent_as(entry: Entry) -> (String, Sent) {
    let value = match entry.value {
        Value::Text(t) => Sent::Text(t),
        Value::File(blob, _) => {
            let (name, modified_ms) = blob.file.unwrap_or_default();
            Sent::File(Some(Picked {
                name,
                kind: blob.kind,
                modified_ms,
                bytes: blob.bytes,
            }))
        }
    };
    (entry.name, value)
}

impl Page {
    fn entries_from(&self, sent: Vec<(String, Sent)>) -> Vec<Entry> {
        let entry = |(name, value)| {
            let value = match value {
                Sent::Text(t) => Value::Text(t),
                Sent::File(Some(f)) => Value::File(Blob::of(&f), None),
                Sent::File(None) => {
                    let blob = Blob {
                        bytes: Arc::from([]),
                        kind: "application/octet-stream".to_owned(),
                        file: Some((String::new(), self.time_now())),
                    };
                    Value::File(blob, None)
                }
            };
            Entry { name, value }
        };
        sent.into_iter().map(entry).collect()
    }

    fn of_form(
        &mut self,
        form: Option<H<host::HTMLFormElement>>,
        by: Option<H<host::HTMLElement>>,
    ) -> R<(H<host::FormData>, Option<NodeId>)> {
        let Some(form) = form else {
            return Ok((self.new_form_data(Vec::new()), None));
        };
        let form = self.node(form)?;
        let by = by.map(|by| self.node(by)).transpose()?;
        if let Some(by) = by {
            self.sends(form, by)?;
        }
        let sent = self.outside.entries(form, by);
        let all = self.entries_from(sent);
        Ok((self.new_form_data(all), Some(form)))
    }
}

impl host::FormDataHost for Page {
    fn append(
        &mut self,
        this: H<host::FormData>,
        name: String,
        value: host::BlobOrUsvString,
        called: Option<String>,
    ) -> R<()> {
        let entry = self.entry(name, value, called)?;
        self.entries_of(this)?.push(entry);
        Ok(())
    }

    fn set(
        &mut self,
        this: H<host::FormData>,
        name: String,
        value: host::BlobOrUsvString,
        called: Option<String>,
    ) -> R<()> {
        let entry = self.entry(name, value, called)?;
        let all = self.entries_of(this)?;
        let first = all.iter().position(|e| e.name == entry.name);
        let name = entry.name.clone();
        match first.and_then(|at| all.get_mut(at)) {
            Some(e) => {
                *e = entry;
                let mut seen = false;
                all.retain(|e| e.name != name || !std::mem::replace(&mut seen, true));
            }
            None => all.push(entry),
        }
        Ok(())
    }

    fn delete(&mut self, this: H<host::FormData>, name: String) -> R<()> {
        self.entries_of(this)?.retain(|e| e.name != name);
        Ok(())
    }

    fn get(&mut self, this: H<host::FormData>, name: String) -> R<Option<FileOrUsvString>> {
        match self.entries_of(this)?.iter().position(|e| e.name == name) {
            Some(at) => self.value_of(this, at),
            None => Ok(None),
        }
    }

    fn get_all(&mut self, this: H<host::FormData>, name: String) -> R<Vec<FileOrUsvString>> {
        let all = self.entries_of(this)?.iter().enumerate();
        let at: Vec<usize> = all.filter(|(_, e)| e.name == name).map(|e| e.0).collect();
        let all: R<Vec<_>> = at.into_iter().map(|at| self.value_of(this, at)).collect();
        Ok(all?.into_iter().flatten().collect())
    }

    fn has(&mut self, this: H<host::FormData>, name: String) -> R<bool> {
        Ok(self.entries_of(this)?.iter().any(|e| e.name == name))
    }

    fn iterable_entry(
        &mut self,
        this: H<host::FormData>,
        index: u32,
    ) -> R<Option<(String, FileOrUsvString)>> {
        let at = index as usize;
        let Some(name) = self.entries_of(this)?.get(at).map(|e| e.name.clone()) else {
            return Ok(None);
        };
        Ok(self.value_of(cast(this), at)?.map(|v| (name, v)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_written_is_read_back() {
        let file = Blob {
            bytes: b"\0\r\n--x\xFF"[..].into(),
            kind: "image/png".to_owned(),
            file: Some(("a \"b\".png".to_owned(), 7)),
        };
        let all = [
            Entry {
                name: "t\u{e9}xt".to_owned(),
                value: Value::Text("one\ntwo ----form-boundary-00000000".to_owned()),
            },
            Entry {
                name: "f".to_owned(),
                value: Value::File(file, None),
            },
        ];
        let (kind, body) = multipart(&all);
        assert!(kind.ends_with("00000001"), "{kind}");
        let back = read_multipart(&kind, &body, 7).unwrap();
        assert_eq!(back.len(), 2);
        assert_eq!(back[0].name, "t\u{e9}xt");
        let Value::Text(t) = &back[0].value else {
            panic!("it was text");
        };
        assert_eq!(t, "one\r\ntwo ----form-boundary-00000000");
        let Value::File(f, _) = &back[1].value else {
            panic!("it was a file");
        };
        assert_eq!(&*f.bytes, b"\0\r\n--x\xFF");
        assert_eq!(f.kind, "image/png");
        assert_eq!(f.file, Some(("a \"b\".png".to_owned(), 7)));
    }

    #[test]
    fn what_is_no_form_is_none() {
        assert!(read_multipart("multipart/form-data", b"", 0).is_none());
        let kind = "multipart/form-data; boundary=x";
        for body in [
            &b""[..],
            b"--x",
            b"--x\r\n",
            b"--x\r\nA: b\r\n\r\nc\r\n--x--",
        ] {
            assert!(read_multipart(kind, body, 0).is_none(), "{body:?}");
        }
        assert_eq!(read_multipart(kind, b"--x--", 0).unwrap().len(), 0);
        assert_eq!(read_urlencoded(b"a=1&b=%C3%A9+").len(), 2);
    }
}
