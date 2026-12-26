//! `XMLHttpRequest`: the older way to ask for something, over the same [`Asked`].
//!
//! One that is to be answered before `send` returns holds up the pages of its site, but
//! nothing else in the window (ADR 136).

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use boa_engine::{Context, JsResult, JsString, JsValue};
use px_dom::encoding::{Encoding, utf8};
use px_websec::cors::{
    CredentialsMode, RequestMode, is_forbidden_method, is_forbidden_request_header,
    normalize_method,
};
use url::Url;

use super::blob::{Blob, progress};
use super::document::Other;
use super::events::{self, Fired};
use super::fetch::{Answer, Asked, By, Cached, Redirect, Referrer};
use super::headers::{Guard, Header, HeaderList, kind_and_charset, token, trimmed};
use super::host::{self, XMLHttpRequestResponseType as Kind, rt};
use super::things::Thing;
use super::{H, Key, Page, R, boa, dom, from_key, key, on};

const OPENED: u16 = host::XMLHttpRequest::OPENED;
const DONE: u16 = host::XMLHttpRequest::DONE;

pub(crate) struct Xhr {
    state: u16,
    method: String,
    url: Option<Url>,
    headers: Vec<Header>,
    waits: bool,
    sent: bool,
    /// What it is on its way as.
    id: Option<u32>,
    with_credentials: bool,
    timeout_ms: u32,
    kind: Kind,
    /// What script says the answer is.
    mime: Option<Vec<u8>>,
    pub upload: Key,
    /// How long the body is that is still to be told of.
    sending: Option<usize>,
    answer: Option<Answer>,
    /// `response`, once it has been made.
    pub shown: Option<u64>,
}

pub(crate) type XhrBody = host::DocumentOrBlobOrBufferSourceOrFormDataOrURLSearchParamsOrUsvString;

impl Page {
    fn xhr<T>(&mut self, this: H<T>) -> R<&mut Xhr> {
        match self.things.get_mut(key(this)) {
            Some(Thing::Xhr(x)) => Ok(x),
            _ => Err(rt::HostError::Stale),
        }
    }

    fn xhr_at(&mut self, at: Key) -> R<&mut Xhr> {
        self.xhr(from_key::<host::XMLHttpRequest>(at))
    }
}

impl Xhr {
    /// The type of the answer, and its character set.
    fn said(&self) -> (String, Option<Encoding>) {
        let of_answer = || {
            let list = HeaderList::with(self.answer.as_ref()?.headers.clone(), Guard::None);
            list.borrow().get("content-type")
        };
        let own = of_answer().and_then(|v| kind_and_charset(&v));
        let over = self.mime.as_deref().map(kind_and_charset);
        // What script says that is no type is this one.
        let nothing = || ("application/octet-stream".to_owned(), None);
        let over = over.map(|o| o.unwrap_or_else(nothing));
        let charset = |of: &Option<(String, Option<String>)>| {
            let named = of.as_ref()?.1.as_deref()?;
            Encoding::of_label(named)
        };
        let charset = charset(&over).or_else(|| charset(&own));
        let kind = over.or(own).map(|o| o.0);
        (kind.unwrap_or_else(|| "text/xml".to_owned()), charset)
    }

    fn body(&self) -> &[u8] {
        self.answer.as_ref().map_or(&[], |a| a.body.as_slice())
    }

    fn text(&self) -> String {
        if self.state < host::XMLHttpRequest::LOADING {
            return String::new();
        }
        let encoding = self.said().1.unwrap_or(Encoding::Utf8);
        encoding.decode(self.body())
    }

    /// Forget what came of the last time.
    fn forget(&mut self) {
        self.answer = None;
        self.shown = None;
    }
}

/// `xhr.open()`.
pub(crate) fn open(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<host::XMLHttpRequest>,
    method: &[u8],
    address: &str,
    waits: bool,
) -> JsResult<()> {
    let begun = {
        let mut p = page.borrow_mut();
        let url = p.resolve_url(address);
        let method = match token(method) {
            Some(m) if is_forbidden_method(m) => {
                dom("SecurityError", "that method is not one for a script")
            }
            Some(m) => Ok(normalize_method(m)),
            None => dom("SyntaxError", "that is no method"),
        };
        method.and_then(|method| {
            let Some(url) = url else {
                return dom("SyntaxError", "that is not an address");
            };
            let x = p.xhr(this)?;
            if waits && (x.timeout_ms != 0 || x.kind != Kind::Empty) {
                return dom("InvalidAccessError", "one that waits has neither");
            }
            x.method = method;
            x.url = Some(url);
            x.waits = waits;
            x.headers.clear();
            x.sent = false;
            x.sending = None;
            x.forget();
            let (id, before) = (x.id.take(), std::mem::replace(&mut x.state, OPENED));
            if let Some(id) = id {
                p.forget(id);
            }
            Ok(before)
        })
    };
    let before = begun.map_err(|e| boa::host_error(ctx, e))?;
    if before != OPENED {
        changed(ctx, page, key(this))?;
    }
    Ok(())
}

fn changed(ctx: &mut Context, page: &Rc<RefCell<Page>>, at: Key) -> JsResult<()> {
    events::fire(ctx, page, at, &Fired::plain("readystatechange"), false).map(|_| ())
}

fn tell(ctx: &mut Context, page: &Rc<RefCell<Page>>, at: Key, event: &Fired) -> JsResult<()> {
    events::fire(ctx, page, at, event, false).map(|_| ())
}

/// The part of `send` that no script sees.
fn prepare(p: &mut Page, this: H<host::XMLHttpRequest>, body: Option<XhrBody>) -> R<Asked> {
    let x = p.xhr(this)?;
    if x.state != OPENED || x.sent {
        return dom("InvalidStateError", "it is not open, or has been sent");
    }
    let (upload, bare) = (x.upload, matches!(x.method.as_str(), "GET" | "HEAD"));
    let body = body.filter(|_| !bare);
    type Init = super::fetch::BodyInit;
    let body = match body {
        Some(XhrBody::Document(d)) => {
            let id = p.node(d)?;
            let text = px_dom::html_of(&p.arena.borrow(), id);
            let kind = "text/html;charset=UTF-8".to_owned();
            Some((Arc::from(text.into_bytes()), Some(kind)))
        }
        Some(XhrBody::Blob(b)) => Some(p.body_from(Init::Blob(b))?),
        Some(XhrBody::BufferSource(b)) => Some(p.body_from(Init::BufferSource(b))?),
        Some(XhrBody::FormData(f)) => Some(p.body_from(Init::FormData(f))?),
        Some(XhrBody::URLSearchParams(u)) => Some(p.body_from(Init::URLSearchParams(u))?),
        Some(XhrBody::UsvString(t)) => Some(p.body_from(Init::UsvString(t))?),
        None => None,
    };
    let watched = p.events.has_any(upload);
    let x = p.xhr(this)?;
    let mut bytes: Vec<u8> = Vec::new();
    x.sending = None;
    if let Some((body, kind)) = body {
        bytes = body.to_vec();
        // Whoever listens later hears nothing of it.
        x.sending = watched.then_some(bytes.len());
        let has = |h: &Header| h.0.eq_ignore_ascii_case("content-type");
        if let Some(kind) = kind.filter(|_| !x.headers.iter().any(has)) {
            x.headers
                .push(("Content-Type".to_owned(), kind.into_bytes()));
        }
    }
    let watched = x.sending.is_some();
    x.sent = true;
    x.forget();
    let mut url = x.url.clone();
    if let Some(u) = &mut url {
        u.set_fragment(None);
    }
    Ok(Asked {
        id: 0,
        method: x.method.clone(),
        address: url.map(String::from).unwrap_or_default(),
        headers: x.headers.clone(),
        body: bytes,
        mode: RequestMode::Cors,
        credentials: if x.with_credentials {
            CredentialsMode::Include
        } else {
            CredentialsMode::SameOrigin
        },
        redirect: Redirect::Follow,
        referrer: Referrer::Page,
        policy: None,
        integrity: String::new(),
        watched,
        live: false,
        cache: Cached::Default,
    })
}

/// `xhr.send()`.
pub(crate) fn send(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<host::XMLHttpRequest>,
    body: Option<XhrBody>,
) -> JsResult<()> {
    let at = key(this);
    let asked = prepare(&mut page.borrow_mut(), this, body);
    let asked = asked.map_err(|e| boa::host_error(ctx, e))?;
    let (waits, upload, sending, timeout_ms) = {
        let mut p = page.borrow_mut();
        let Ok(x) = p.xhr_at(at) else { return Ok(()) };
        (x.waits, x.upload, x.sending, x.timeout_ms)
    };
    if waits {
        return send_and_wait(ctx, page, at, asked);
    }
    super::hold(ctx, page, at)?;
    tell(ctx, page, at, &progress("loadstart", 0, 0))?;
    if let Some(all) = sending {
        tell(ctx, page, upload, &progress("loadstart", 0, all))?;
    }
    let id = {
        let mut p = page.borrow_mut();
        let on = p
            .xhr_at(at)
            .is_ok_and(|x| x.state == OPENED && x.sent && x.id.is_none());
        if !on {
            return Ok(());
        }
        let id = p.send(None, By::Xhr(at), asked);
        if let Ok(x) = p.xhr_at(at) {
            x.id = Some(id);
        }
        id
    };
    if timeout_ms > 0 {
        crate::runtime::later(ctx, page, u64::from(timeout_ms), move |ctx, page| {
            let on = page.borrow_mut().xhr_at(at).is_ok_and(|x| x.id == Some(id));
            if on {
                page.borrow_mut().forget(id);
                fail(ctx, page, at, "timeout")?;
            }
            Ok(())
        });
    }
    Ok(())
}

/// The rest of `send` for one that is to have its answer before that returns.
fn send_and_wait(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    at: Key,
    asked: Asked,
) -> JsResult<()> {
    let answer = page.borrow_mut().outside.fetch_now(asked);
    let len = answer.as_ref().map(|a| a.body.len());
    if let Ok(x) = page.borrow_mut().xhr_at(at) {
        x.state = DONE;
        x.sent = false;
        x.sending = None;
        x.answer = answer;
    }
    let Some(len) = len else {
        return Err(boa::dom_exception(
            ctx,
            "NetworkError",
            "there is no answer",
        ));
    };
    changed(ctx, page, at)?;
    tell(ctx, page, at, &progress("load", len, len))?;
    tell(ctx, page, at, &progress("loadend", len, len))
}

/// XHR, "request error steps".
fn fail(ctx: &mut Context, page: &Rc<RefCell<Page>>, at: Key, event: &str) -> JsResult<()> {
    let (upload, sending) = {
        let mut p = page.borrow_mut();
        let Ok(x) = p.xhr_at(at) else { return Ok(()) };
        x.state = DONE;
        x.sent = false;
        x.id = None;
        x.forget();
        (x.upload, x.sending.take())
    };
    changed(ctx, page, at)?;
    if sending.is_some() {
        tell(ctx, page, upload, &progress(event, 0, 0))?;
        tell(ctx, page, upload, &progress("loadend", 0, 0))?;
    }
    tell(ctx, page, at, &progress(event, 0, 0))?;
    tell(ctx, page, at, &progress("loadend", 0, 0))?;
    over(page, at);
    Ok(())
}

/// Nothing more comes of it, unless a listener has sent it again.
fn over(page: &Rc<RefCell<Page>>, at: Key) {
    let again = page.borrow_mut().xhr_at(at).is_ok_and(|x| x.sent);
    if !again {
        super::rest(page, at);
    }
}

/// `xhr.abort()`.
pub(crate) fn give_up(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<host::XMLHttpRequest>,
) -> JsResult<()> {
    let at = key(this);
    let was_on = {
        let mut p = page.borrow_mut();
        let Ok(x) = p.xhr_at(at) else { return Ok(()) };
        let on = x.sent && x.state < DONE;
        if let Some(id) = x.id.take() {
            p.forget(id);
        }
        on
    };
    if was_on {
        fail(ctx, page, at, "abort")?;
    }
    if let Ok(x) = page.borrow_mut().xhr_at(at)
        && x.state == DONE
    {
        x.state = host::XMLHttpRequest::UNSENT;
        x.forget();
    }
    Ok(())
}

/// Its answer has come, or there is none.
pub(crate) fn answered(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    at: Key,
    id: u32,
    answer: Option<Answer>,
) -> JsResult<()> {
    let Some(answer) = answer else {
        return fail(ctx, page, at, "error");
    };
    // A listener may send it for something else, or stop it.
    let is_on = || page.borrow_mut().xhr_at(at).is_ok_and(|x| x.id == Some(id));
    let (upload, sending) = {
        let mut p = page.borrow_mut();
        let Ok(x) = p.xhr_at(at) else { return Ok(()) };
        (x.upload, x.sending.take())
    };
    if let Some(all) = sending {
        for event in ["progress", "load", "loadend"] {
            tell(ctx, page, upload, &progress(event, all, all))?;
            if !is_on() {
                return Ok(());
            }
        }
    }
    let len = answer.body.len();
    let mut answer = Some(answer);
    for state in [
        host::XMLHttpRequest::HEADERS_RECEIVED,
        host::XMLHttpRequest::LOADING,
        DONE,
    ] {
        if state == host::XMLHttpRequest::LOADING && len == 0 {
            continue;
        }
        // The last of it is told while it still loads, and may be stopped then.
        if state == DONE {
            tell(ctx, page, at, &progress("progress", len, len))?;
            if !is_on() {
                return Ok(());
            }
        }
        if let Ok(x) = page.borrow_mut().xhr_at(at) {
            x.state = state;
            x.sent = state != DONE;
            x.answer = answer.take().or(x.answer.take());
        }
        changed(ctx, page, at)?;
        if !is_on() {
            return Ok(());
        }
    }
    if let Ok(x) = page.borrow_mut().xhr_at(at) {
        x.id = None;
    }
    tell(ctx, page, at, &progress("load", len, len))?;
    let again = page.borrow_mut().xhr_at(at).is_ok_and(|x| x.sent);
    if !again {
        tell(ctx, page, at, &progress("loadend", len, len))?;
    }
    over(page, at);
    Ok(())
}

/// `xhr.response`.
pub(crate) fn response(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<host::XMLHttpRequest>,
) -> JsResult<JsValue> {
    let text = |t: &str| JsValue::from(JsString::from(t));
    let (kind, shown, bytes, mime) = {
        let mut p = page.borrow_mut();
        let Ok(x) = p.xhr(this) else {
            return Ok(JsValue::null());
        };
        if matches!(x.kind, Kind::Empty | Kind::Text) {
            return Ok(text(&x.text()));
        }
        if x.state != DONE || x.answer.is_none() {
            return Ok(JsValue::null());
        }
        (x.kind, x.shown, x.body().to_vec(), x.said().0)
    };
    if let Some(id) = shown {
        return boa::kept_value(ctx, id);
    }
    let value = match kind {
        Kind::Arraybuffer => boa::bytes_out(ctx, rt::Bytes(bytes), "ArrayBuffer")?,
        Kind::Blob => {
            let blob = page.borrow_mut().new_blob::<host::Blob>(Blob {
                bytes: bytes.into(),
                kind: mime,
                file: None,
            });
            boa::wrap::<Page, host::Blob>(ctx, "Blob", blob)?
        }
        Kind::Json => match super::fetch::json(ctx, page, &utf8(&bytes)) {
            Ok(v) => v,
            // What stops script for good is not hidden.
            Err(e) if e.as_engine().is_some() => return Err(e),
            Err(_) => JsValue::null(),
        },
        _ => {
            let made = page.borrow_mut().document_in(key(this));
            match made.map_err(|e| boa::host_error(ctx, e))? {
                Some(d) => boa::wrap::<Page, host::Document>(ctx, "Document", d)?,
                None => JsValue::null(),
            }
        }
    };
    let kept = boa::keep(ctx, &value)?;
    if let Ok(x) = page.borrow_mut().xhr(this) {
        x.shown = Some(kept);
    }
    Ok(value)
}

impl Page {
    /// The document an answer is of. There is no reader for XML, so one that says it is
    /// that is none.
    fn document_in(&mut self, at: Key) -> R<Option<H<host::Document>>> {
        let x = self.xhr_at(at)?;
        let (kind, encoding) = x.said();
        let html = kind == "text/html" && x.kind == Kind::Document;
        let xml = matches!(kind.as_str(), "text/xml" | "application/xml") || kind.ends_with("+xml");
        if x.state != DONE || x.answer.is_none() || !html && !xml {
            return Ok(None);
        }
        let text = encoding.unwrap_or(Encoding::Utf8).decode(x.body());
        if xml {
            // One that cannot be read is none.
            let read = px_dom::xml::read_xml(&text).ok();
            let kind = match kind.as_str() {
                "text/xml" => "text/xml",
                "application/xhtml+xml" => "application/xhtml+xml",
                "image/svg+xml" => "image/svg+xml",
                _ => "application/xml",
            };
            let other = Other::xml(kind, Some(self.address.clone()));
            let made = read.map(|r| self.take_document(&r, other)).transpose()?;
            return Ok(made.map(on));
        }
        Ok(Some(on(self.read_document(&text, false)?)))
    }
}

impl host::XMLHttpRequestHost for Page {
    fn construct(&mut self) -> R<H<host::XMLHttpRequest>> {
        let upload = self.things.add(Thing::Upload);
        let new = Xhr {
            state: host::XMLHttpRequest::UNSENT,
            method: "GET".to_owned(),
            url: None,
            headers: Vec::new(),
            waits: false,
            sent: false,
            id: None,
            with_credentials: false,
            timeout_ms: 0,
            kind: Kind::Empty,
            mime: None,
            upload,
            sending: None,
            answer: None,
            shown: None,
        };
        Ok(from_key(self.things.add(Thing::Xhr(Box::new(new)))))
    }

    fn ready_state(&mut self, this: H<host::XMLHttpRequest>) -> R<u16> {
        Ok(self.xhr(this)?.state)
    }

    fn timeout(&mut self, this: H<host::XMLHttpRequest>) -> R<u32> {
        Ok(self.xhr(this)?.timeout_ms)
    }

    fn set_timeout(&mut self, this: H<host::XMLHttpRequest>, value: u32) -> R<()> {
        self.xhr(this)?.timeout_ms = value;
        Ok(())
    }

    fn with_credentials(&mut self, this: H<host::XMLHttpRequest>) -> R<bool> {
        Ok(self.xhr(this)?.with_credentials)
    }

    fn set_with_credentials(&mut self, this: H<host::XMLHttpRequest>, value: bool) -> R<()> {
        let x = self.xhr(this)?;
        if x.state > OPENED || x.sent {
            return dom("InvalidStateError", "it has been sent");
        }
        x.with_credentials = value;
        Ok(())
    }

    fn upload(&mut self, this: H<host::XMLHttpRequest>) -> R<H<host::XMLHttpRequestUpload>> {
        Ok(from_key(self.xhr(this)?.upload))
    }

    fn response_url(&mut self, this: H<host::XMLHttpRequest>) -> R<String> {
        let x = self.xhr(this)?;
        Ok(x.answer
            .as_ref()
            .map_or_else(String::new, |a| a.address.clone()))
    }

    fn status(&mut self, this: H<host::XMLHttpRequest>) -> R<u16> {
        Ok(self.xhr(this)?.answer.as_ref().map_or(0, |a| a.status))
    }

    fn status_text(&mut self, this: H<host::XMLHttpRequest>) -> R<Vec<u8>> {
        let x = self.xhr(this)?;
        Ok(x.answer
            .as_ref()
            .map(|a| a.status_text.clone())
            .unwrap_or_default())
    }

    fn response_type(&mut self, this: H<host::XMLHttpRequest>) -> R<Kind> {
        Ok(self.xhr(this)?.kind)
    }

    fn set_response_type(&mut self, this: H<host::XMLHttpRequest>, value: Kind) -> R<()> {
        let x = self.xhr(this)?;
        if x.state >= host::XMLHttpRequest::LOADING {
            return dom("InvalidStateError", "the answer is here already");
        }
        x.kind = value;
        Ok(())
    }

    fn response_text(&mut self, this: H<host::XMLHttpRequest>) -> R<String> {
        let x = self.xhr(this)?;
        if !matches!(x.kind, Kind::Empty | Kind::Text) {
            return dom("InvalidStateError", "the answer is not read as text");
        }
        Ok(x.text())
    }

    fn response_xml(&mut self, this: H<host::XMLHttpRequest>) -> R<Option<H<host::Document>>> {
        let x = self.xhr(this)?;
        if !matches!(x.kind, Kind::Empty | Kind::Document) {
            return dom("InvalidStateError", "the answer is not read as a document");
        }
        self.document_in(key(this))
    }

    fn set_request_header(
        &mut self,
        this: H<host::XMLHttpRequest>,
        name: Vec<u8>,
        value: Vec<u8>,
    ) -> R<()> {
        let x = self.xhr(this)?;
        if x.state != OPENED || x.sent {
            return dom("InvalidStateError", "it is not open, or has been sent");
        }
        let value = trimmed(&value);
        let breaks = value.iter().any(|b| matches!(b, 0 | b'\r' | b'\n'));
        let Some(name) = token(&name).filter(|_| !breaks) else {
            return dom("SyntaxError", "that cannot be a header");
        };
        if is_forbidden_request_header(name, value) {
            return Ok(());
        }
        match x
            .headers
            .iter_mut()
            .find(|h| h.0.eq_ignore_ascii_case(name))
        {
            Some(h) => h.1 = [h.1.as_slice(), b", ", value].concat(),
            None => x.headers.push((name.to_owned(), value.to_vec())),
        }
        Ok(())
    }

    fn get_response_header(
        &mut self,
        this: H<host::XMLHttpRequest>,
        name: Vec<u8>,
    ) -> R<Option<Vec<u8>>> {
        let x = self.xhr(this)?;
        let (Some(a), Some(name)) = (&x.answer, token(&name)) else {
            return Ok(None);
        };
        let list = HeaderList::with(a.headers.clone(), Guard::None);
        let found = list.borrow().get(name);
        Ok(found)
    }

    fn get_all_response_headers(&mut self, this: H<host::XMLHttpRequest>) -> R<Vec<u8>> {
        let Some(a) = &self.xhr(this)?.answer else {
            return Ok(Vec::new());
        };
        let list = HeaderList::with(a.headers.clone(), Guard::None);
        let mut out = Vec::new();
        for (name, value) in list.borrow().sorted() {
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(b": ");
            out.extend_from_slice(&value);
            out.extend_from_slice(b"\r\n");
        }
        Ok(out)
    }

    fn override_mime_type(&mut self, this: H<host::XMLHttpRequest>, mime: String) -> R<()> {
        let x = self.xhr(this)?;
        if x.state >= host::XMLHttpRequest::LOADING {
            return dom("InvalidStateError", "the answer is here already");
        }
        x.mime = Some(mime.into_bytes());
        Ok(())
    }
}
