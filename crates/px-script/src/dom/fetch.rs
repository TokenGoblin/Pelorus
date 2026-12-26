//! `fetch()`, `Request` and `Response` (Fetch).
//!
//! What a page asks for goes out as [`Ask::Fetch`] and comes back by
//! [`crate::Host::answered`]: whole, unless it is one that goes on ([`Answer::goes_on`]),
//! whose body is a stream that [`crate::Host::more`] fills. Whether it may ask, and what it is told of the answer, is for the network to say; nothing here
//! is trusted with that.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use boa_engine::NativeFunction;
use boa_engine::object::FunctionObjectBuilder;
use boa_engine::object::builtins::JsPromise;
use boa_engine::{Context, JsError, JsNativeError, JsResult, JsString, JsValue};
use px_dom::encoding::utf8;
use px_websec::cors::{
    CredentialsMode, RequestMode, is_forbidden_method, is_safelisted_method, normalize_method,
};
use px_websec::referrer::ReferrerPolicy;
use url::Url;

use super::blob::Blob;
use super::form_data::{multipart, read_multipart, read_urlencoded};
use super::headers::{self, Guard, Header, HeaderList, token};
use super::host::{self, rt};
use super::things::Thing;
use super::{Ask, H, Key, Page, R, boa, from_key, key, streams};

/// Whose address a request says it comes from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Referrer {
    /// The page's, as its policy has it.
    #[default]
    Page,
    Nobody,
    /// Another one of its site.
    Address(String),
}

/// What to do when the answer is to look elsewhere.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Redirect {
    #[default]
    Follow,
    Error,
    /// Say that it was, and no more.
    Manual,
}

/// What a page asks for.
#[derive(Clone, Debug, PartialEq)]
pub struct Asked {
    /// What the answer is known by.
    pub id: u32,
    pub method: String,
    pub address: String,
    pub headers: Vec<Header>,
    pub body: Vec<u8>,
    pub mode: RequestMode,
    pub credentials: CredentialsMode,
    pub redirect: Redirect,
    pub referrer: Referrer,
    pub policy: Option<ReferrerPolicy>,
    pub integrity: String,
    /// The page is told how much of the body has gone, so another site is asked first
    /// whether it may send it.
    pub watched: bool,
    /// Whether an answer that goes on is told of when it begins.
    pub live: bool,
    /// Whether what the site was answered before will do.
    pub cache: Cached,
}

/// Fetch's "cache mode".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cached {
    #[default]
    Default,
    NoStore,
    Reload,
    NoCache,
    ForceCache,
    OnlyIfCached,
}

/// How much of an answer a page may see.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnswerKind {
    Basic,
    Cors,
    Opaque,
    OpaqueRedirect,
}

/// What came back.
#[derive(Clone, Debug, PartialEq)]
pub struct Answer {
    pub kind: AnswerKind,
    pub status: u16,
    pub status_text: Vec<u8>,
    /// Where it came from in the end.
    pub address: String,
    pub redirected: bool,
    pub headers: Vec<Header>,
    pub body: Vec<u8>,
    /// There is more of the body to come.
    pub goes_on: bool,
}

/// Something on its way to script.
pub(crate) struct Fetching {
    signal: Option<Key>,
    pub by: By,
}

/// Who waits for it.
pub(crate) enum By {
    /// The two functions of a promise.
    Promise(u64, u64),
    Xhr(Key),
    /// The stream that is the body of an answer script has.
    Stream(u64),
    Feed(Key),
    Socket(Key),
    /// Whether it came is nobody's business.
    Nobody,
}

impl Fetching {
    pub fn held(&self, held: &mut dyn FnMut(u64)) {
        match self.by {
            By::Promise(resolve, reject) => {
                held(resolve);
                held(reject);
            }
            By::Stream(stream) => held(stream),
            By::Xhr(_) | By::Feed(_) | By::Socket(_) | By::Nobody => {}
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Body {
    /// `None` is no body, which cannot be used up.
    pub bytes: Option<Arc<[u8]>>,
    pub used: bool,
    /// The same as a `ReadableStream`, once a script has asked for that.
    pub stream: Option<u64>,
}

/// A `Headers` of its own that a request or an answer has.
#[derive(Clone, Debug)]
pub(crate) struct Own {
    pub list: headers::Shared,
    shown: Option<Key>,
}

impl Own {
    fn new(list: headers::Shared) -> Own {
        Own { list, shown: None }
    }

    /// Its own again, with nothing shared.
    fn copied(&self) -> Own {
        let list = self.list.borrow().clone();
        Own::new(Rc::new(RefCell::new(list)))
    }
}

pub(crate) struct Request {
    method: String,
    url: Url,
    headers: Own,
    pub body: Body,
    mode: host::RequestMode,
    credentials: host::RequestCredentials,
    cache: host::RequestCache,
    redirect: host::RequestRedirect,
    referrer: Referrer,
    policy: host::ReferrerPolicy,
    integrity: String,
    keepalive: bool,
    signal: Option<Key>,
}

pub(crate) struct Response {
    kind: host::ResponseType,
    /// Nothing when script made it.
    address: String,
    redirected: bool,
    status: u16,
    status_text: Vec<u8>,
    headers: Own,
    pub body: Body,
}

pub(crate) type BodyInit = host::BlobOrBufferSourceOrFormDataOrURLSearchParamsOrUsvString;
/// The same or a stream.
pub(crate) type AnyBody =
    host::ReadableStreamOrBlobOrBufferSourceOrFormDataOrURLSearchParamsOrUsvString;

fn any(init: BodyInit) -> AnyBody {
    match init {
        BodyInit::Blob(b) => AnyBody::Blob(b),
        BodyInit::BufferSource(b) => AnyBody::BufferSource(b),
        BodyInit::FormData(f) => AnyBody::FormData(f),
        BodyInit::URLSearchParams(p) => AnyBody::URLSearchParams(p),
        BodyInit::UsvString(t) => AnyBody::UsvString(t),
    }
}

/// What is no stream.
fn whole(init: AnyBody) -> R<BodyInit> {
    Ok(match init {
        AnyBody::ReadableStream(_) => return wrong("nothing is sent piece by piece from here"),
        AnyBody::Blob(b) => BodyInit::Blob(b),
        AnyBody::BufferSource(b) => BodyInit::BufferSource(b),
        AnyBody::FormData(f) => BodyInit::FormData(f),
        AnyBody::URLSearchParams(p) => BodyInit::URLSearchParams(p),
        AnyBody::UsvString(t) => BodyInit::UsvString(t),
    })
}

fn wrong<T>(why: &str) -> R<T> {
    Err(rt::HostError::Type(why.to_owned()))
}

/// What the header of a body that says nothing of its type is.
fn say_kind(list: &headers::Shared, kind: Option<String>) -> R<()> {
    match kind {
        Some(kind) if !list.borrow().has("content-type") => {
            let mut list = list.borrow_mut();
            list.append(b"Content-Type", kind.as_bytes())
        }
        _ => Ok(()),
    }
}

impl Page {
    /// Fetch, "extract a body": the bytes, and their type.
    pub fn body_from(&mut self, init: BodyInit) -> R<(Arc<[u8]>, Option<String>)> {
        Ok(match init {
            BodyInit::Blob(b) => {
                let b = self.blob(b)?;
                let kind = Some(b.kind.clone()).filter(|k| !k.is_empty());
                (Arc::clone(&b.bytes), kind)
            }
            BodyInit::BufferSource(b) => (b.0.into(), None),
            BodyInit::FormData(f) => {
                let (kind, bytes) = multipart(self.entries_of(f)?);
                (bytes.into(), Some(kind))
            }
            BodyInit::URLSearchParams(p) => {
                let text = host::URLSearchParamsHost::stringifier(self, p)?;
                let kind = "application/x-www-form-urlencoded;charset=UTF-8";
                (text.into_bytes().into(), Some(kind.to_owned()))
            }
            BodyInit::UsvString(t) => {
                let kind = "text/plain;charset=UTF-8";
                (t.into_bytes().into(), Some(kind.to_owned()))
            }
        })
    }

    fn request<T>(&mut self, this: H<T>) -> R<&mut Request> {
        match self.things.get_mut(key(this)) {
            Some(Thing::Request(r)) => Ok(r),
            _ => Err(rt::HostError::Stale),
        }
    }

    fn response<T>(&mut self, this: H<T>) -> R<&mut Response> {
        match self.things.get_mut(key(this)) {
            Some(Thing::Response(r)) => Ok(r),
            _ => Err(rt::HostError::Stale),
        }
    }

    fn body_and_headers(&mut self, of: Key) -> R<(&mut Body, &mut Own)> {
        match self.things.get_mut(of) {
            Some(Thing::Request(r)) => Ok((&mut r.body, &mut r.headers)),
            Some(Thing::Response(r)) => Ok((&mut r.body, &mut r.headers)),
            _ => Err(rt::HostError::Stale),
        }
    }

    /// The `Headers` of one of them.
    fn headers_of(&mut self, of: Key) -> R<H<host::Headers>> {
        let own = self.body_and_headers(of)?.1.clone();
        if let Some(k) = own.shown
            && self.things.get(k).is_some()
        {
            return Ok(from_key(k));
        }
        let k = self.things.add(Thing::Headers(own.list));
        self.body_and_headers(of)?.1.shown = Some(k);
        Ok(from_key(k))
    }

    /// Fetch, "`new Request(input, init)`".
    fn make_request(
        &mut self,
        input: host::RequestOrUsvString,
        init: host::RequestInit,
    ) -> R<Request> {
        let given = init.body.is_some();
        let mut r = match input {
            host::RequestOrUsvString::UsvString(address) => {
                let Some(url) = self.resolve_url(&address) else {
                    return wrong("that is not an address");
                };
                if !url.username().is_empty() || url.password().is_some() {
                    return wrong("an address with a password in it is not asked for");
                }
                Request {
                    method: "GET".to_owned(),
                    url,
                    headers: Own::new(HeaderList::new(Guard::Request)),
                    body: Body::default(),
                    mode: host::RequestMode::Cors,
                    credentials: host::RequestCredentials::SameOrigin,
                    cache: host::RequestCache::Default,
                    redirect: host::RequestRedirect::Follow,
                    referrer: Referrer::Page,
                    policy: host::ReferrerPolicy::Empty,
                    integrity: String::new(),
                    keepalive: false,
                    signal: None,
                }
            }
            host::RequestOrUsvString::Request(from) => {
                let from = self.request(from)?;
                if from.body.used && !given {
                    return wrong("the body of that request has been used");
                }
                from.copied(!given)
            }
        };
        if let Some(says) = init.referrer {
            r.referrer = self.referrer_from(&says)?;
        }
        r.policy = init.referrer_policy.unwrap_or(r.policy);
        if init.mode == Some(host::RequestMode::Navigate) {
            return wrong("a script does not navigate this way");
        }
        r.mode = init.mode.unwrap_or(r.mode);
        r.credentials = init.credentials.unwrap_or(r.credentials);
        r.cache = init.cache.unwrap_or(r.cache);
        if r.cache == host::RequestCache::OnlyIfCached && r.mode != host::RequestMode::SameOrigin {
            return wrong("only what is of the same origin can be had from a cache alone");
        }
        r.redirect = init.redirect.unwrap_or(r.redirect);
        r.integrity = init.integrity.unwrap_or(r.integrity);
        r.keepalive = init.keepalive.unwrap_or(r.keepalive);
        if let Some(method) = init.method {
            let Some(method) = token(&method).filter(|m| !is_forbidden_method(m)) else {
                return wrong("that method is not one for a script");
            };
            r.method = normalize_method(method);
        }
        if let Some(signal) = init.signal {
            r.signal = signal.map(key);
        }
        if r.mode == host::RequestMode::NoCors {
            if !is_safelisted_method(&r.method) {
                return wrong("without CORS there are only GET, HEAD and POST");
            }
            r.headers.list.borrow_mut().guard = Guard::Quiet;
        }
        if let Some(init) = init.headers {
            let mut list = r.headers.list.borrow_mut();
            list.list.clear();
            list.fill(init)?;
        }
        let body = init.body.flatten();
        let bare = matches!(r.method.as_str(), "GET" | "HEAD");
        if bare && (body.is_some() || r.body.bytes.is_some()) {
            return wrong("GET and HEAD have no body");
        }
        if let Some(body) = body {
            let (bytes, kind) = self.body_from(whole(body)?)?;
            r.body.bytes = Some(bytes);
            say_kind(&r.headers.list, kind)?;
        }
        Ok(r)
    }

    fn referrer_from(&self, says: &str) -> R<Referrer> {
        if says.is_empty() {
            return Ok(Referrer::Nobody);
        }
        let Some(url) = self.resolve_url(says) else {
            return wrong("that referrer is not an address");
        };
        let own = self
            .origin
            .as_ref()
            .is_some_and(|o| *o == url::quirks::origin(&url));
        if url.scheme() == "about" && url.path() == "client" || !own {
            return Ok(Referrer::Page);
        }
        Ok(Referrer::Address(url.into()))
    }

    /// Why a signal says stop, if it does.
    pub fn stopped_by(&self, signal: Option<Key>) -> Option<rt::ScriptValue> {
        match self.things.get(signal?) {
            Some(Thing::Signal {
                aborted: true,
                reason,
            }) => Some(reason.clone()),
            _ => None,
        }
    }

    /// A number for something that comes from the network, and for whom.
    pub fn wait_for(&mut self, by: By) -> u32 {
        let id = self.next_fetch;
        self.next_fetch = self.next_fetch.wrapping_add(1);
        self.fetches.insert(id, Fetching { signal: None, by });
        id
    }

    /// Have something fetched, and remember for whom.
    pub fn send(&mut self, signal: Option<Key>, by: By, asked: Asked) -> u32 {
        let id = self.wait_for(by);
        if let Some(f) = self.fetches.get_mut(&id) {
            f.signal = signal;
        }
        self.ask(Ask::Fetch(Box::new(Asked { id, ..asked })));
        id
    }

    /// Nobody waits for it any more.
    pub fn forget(&mut self, id: u32) {
        if self.fetches.remove(&id).is_some() {
            self.ask(Ask::Forget { id });
        }
    }

    pub fn new_response(&mut self, answer: Answer) -> H<host::Response> {
        let (kind, hidden) = match answer.kind {
            AnswerKind::Basic => (host::ResponseType::Basic, false),
            AnswerKind::Cors => (host::ResponseType::Cors, false),
            AnswerKind::Opaque => (host::ResponseType::Opaque, true),
            AnswerKind::OpaqueRedirect => (host::ResponseType::Opaqueredirect, true),
        };
        let empty = matches!(answer.status, 101 | 103 | 204 | 205 | 304);
        let r = Response {
            kind,
            address: if kind == host::ResponseType::Opaque {
                String::new()
            } else {
                answer.address
            },
            redirected: answer.redirected,
            status: if hidden { 0 } else { answer.status },
            status_text: if hidden {
                Vec::new()
            } else {
                answer.status_text
            },
            headers: Own::new(HeaderList::with(
                if hidden { Vec::new() } else { answer.headers },
                Guard::Immutable,
            )),
            body: Body {
                bytes: (!hidden && !empty).then(|| answer.body.into()),
                used: false,
                stream: None,
            },
        };
        from_key(self.things.add(Thing::Response(Box::new(r))))
    }
}

impl Page {
    /// Another request or answer like this one, but for a body that is a stream.
    fn copy(&mut self, of: Key) -> R<Key> {
        let (body, _) = self.body_and_headers(of)?;
        if body.used {
            return wrong("the body has been read already");
        }
        let new = match self.things.get_mut(of) {
            Some(Thing::Request(r)) => {
                let copy = r.copied(true);
                r.body.used = false;
                Thing::Request(Box::new(copy))
            }
            Some(Thing::Response(r)) => Thing::Response(Box::new(Response {
                kind: r.kind,
                address: r.address.clone(),
                redirected: r.redirected,
                status: r.status,
                status_text: r.status_text.clone(),
                headers: r.headers.copied(),
                body: Body {
                    stream: None,
                    ..r.body.clone()
                },
            })),
            _ => return Err(rt::HostError::Stale),
        };
        Ok(self.things.add(new))
    }
}

impl Request {
    /// Another like it. One that takes the body leaves this one without.
    fn copied(&mut self, takes_body: bool) -> Request {
        let body = Body {
            bytes: self.body.bytes.clone().filter(|_| takes_body),
            used: false,
            stream: None,
        };
        self.body.used |= body.bytes.is_some();
        Request {
            method: self.method.clone(),
            url: self.url.clone(),
            headers: self.headers.copied(),
            body,
            mode: self.mode,
            credentials: self.credentials,
            cache: self.cache,
            redirect: self.redirect,
            referrer: self.referrer.clone(),
            policy: self.policy,
            integrity: self.integrity.clone(),
            keepalive: self.keepalive,
            signal: self.signal,
        }
    }

    fn asked(&self) -> Asked {
        let mut url = self.url.clone();
        url.set_fragment(None);
        Asked {
            id: 0,
            method: self.method.clone(),
            address: url.into(),
            headers: self.headers.list.borrow().list.clone(),
            body: self.body.bytes.as_deref().unwrap_or_default().to_vec(),
            mode: match self.mode {
                host::RequestMode::NoCors => RequestMode::NoCors,
                host::RequestMode::SameOrigin => RequestMode::SameOrigin,
                host::RequestMode::Cors | host::RequestMode::Navigate => RequestMode::Cors,
            },
            credentials: match self.credentials {
                host::RequestCredentials::Omit => CredentialsMode::Omit,
                host::RequestCredentials::SameOrigin => CredentialsMode::SameOrigin,
                host::RequestCredentials::Include => CredentialsMode::Include,
            },
            redirect: match self.redirect {
                host::RequestRedirect::Follow => Redirect::Follow,
                host::RequestRedirect::Error => Redirect::Error,
                host::RequestRedirect::Manual => Redirect::Manual,
            },
            referrer: self.referrer.clone(),
            policy: match self.policy {
                host::ReferrerPolicy::Empty => None,
                p => px_websec::referrer::parse_header(p.as_idl_str()),
            },
            integrity: self.integrity.clone(),
            watched: false,
            // What has to be as its hash says is of no use before all of it is here.
            live: self.integrity.is_empty(),
            cache: match self.cache {
                host::RequestCache::Default => Cached::Default,
                host::RequestCache::NoStore => Cached::NoStore,
                host::RequestCache::Reload => Cached::Reload,
                host::RequestCache::NoCache => Cached::NoCache,
                host::RequestCache::ForceCache => Cached::ForceCache,
                host::RequestCache::OnlyIfCached => Cached::OnlyIfCached,
            },
        }
    }
}

impl Page {
    /// Beacon, `navigator.sendBeacon`: say something and hear nothing back. It is asked
    /// for like anything else, so what stops a tracker stops it.
    pub(super) fn beacon(&mut self, address: String, data: Option<BodyInit>) -> R<bool> {
        let web = |u: &::url::Url| matches!(u.scheme(), "http" | "https");
        if !self.resolve_url(&address).is_some_and(|u| web(&u)) {
            return wrong("that is not an address of the web");
        }
        // A kind that a form could not send is another site's to allow.
        let plain = match &data {
            Some(BodyInit::Blob(b)) => {
                let kind = &self.blob(*b)?.kind;
                kind.is_empty()
                    || px_websec::cors::is_safelisted_request_header(
                        "content-type",
                        kind.as_bytes(),
                    )
            }
            _ => true,
        };
        let init = host::RequestInit {
            method: Some(b"POST".to_vec()),
            body: Some(data.map(any)),
            mode: Some(if plain {
                host::RequestMode::NoCors
            } else {
                host::RequestMode::Cors
            }),
            credentials: Some(host::RequestCredentials::Include),
            ..host::RequestInit::default()
        };
        let request = self.make_request(host::RequestOrUsvString::UsvString(address), init)?;
        let asked = request.asked();
        if asked.body.len() > MOST_SAID {
            return Ok(false);
        }
        self.send(None, By::Nobody, asked);
        Ok(true)
    }
}

/// Most that can be said at once by a beacon.
const MOST_SAID: usize = 64 << 10;

/// `fetch(input, init)`.
pub(crate) fn begin(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    input: host::RequestOrUsvString,
    init: host::RequestInit,
) -> JsResult<JsValue> {
    let request = page.borrow_mut().make_request(input, init);
    let request = request.map_err(|e| boa::host_error(ctx, e))?;
    let stopped = page.borrow().stopped_by(request.signal);
    if let Some(reason) = stopped {
        return Err(JsError::from_opaque(boa::script_value(ctx, reason)?));
    }
    let (promise, f) = JsPromise::new_pending(ctx);
    let resolve = boa::keep(ctx, &f.resolve.into())?;
    let reject = boa::keep(ctx, &f.reject.into())?;
    let by = By::Promise(resolve, reject);
    page.borrow_mut().send(request.signal, by, request.asked());
    Ok(promise.into())
}

fn failed() -> JsError {
    let e = JsNativeError::typ().with_message("it could not be fetched");
    e.into()
}

/// An answer has come, or there is none.
pub(crate) fn answered(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    id: u32,
    answer: Option<Answer>,
) -> JsResult<()> {
    let Some(fetching) = page.borrow_mut().fetches.remove(&id) else {
        return Ok(());
    };
    match (fetching.by, answer) {
        (By::Xhr(at), answer) => super::xhr::answered(ctx, page, at, id, answer),
        (By::Socket(at), answer) => {
            if answer.is_some() {
                let still = Fetching {
                    signal: None,
                    by: By::Socket(at),
                };
                page.borrow_mut().fetches.insert(id, still);
            }
            super::socket::answered(ctx, page, at, answer)
        }
        (By::Feed(at), answer) => {
            if answer.as_ref().is_some_and(|a| a.goes_on) {
                let still = Fetching {
                    signal: None,
                    by: By::Feed(at),
                };
                page.borrow_mut().fetches.insert(id, still);
            }
            super::feed::answered(ctx, page, at, id, answer)
        }
        (By::Stream(_) | By::Nobody, _) => Ok(()),
        (By::Promise(resolve, _), Some(mut answer)) => {
            let bytes = answer.goes_on.then(|| std::mem::take(&mut answer.body));
            let response = page.borrow_mut().new_response(answer);
            if let Some(bytes) = bytes {
                let (stream, filler) = streams::fed(ctx, id)?;
                streams::feed(ctx, &filler, bytes)?;
                let kept = boa::keep(ctx, &filler)?;
                let still = Fetching {
                    signal: fetching.signal,
                    by: By::Stream(kept),
                };
                page.borrow_mut().fetches.insert(id, still);
                put_stream(ctx, page, key(response), &stream)?;
            }
            let response = boa::wrap::<Page, host::Response>(ctx, "Response", response)?;
            settle(ctx, resolve, response)
        }
        (By::Promise(_, reject), None) => {
            let error = failed().into_opaque(ctx)?;
            settle(ctx, reject, error)
        }
    }
}

/// What an answer that goes on says next, and whether that is the last of it. `None` when
/// it broke off.
pub(crate) fn more(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    id: u32,
    bytes: Option<Vec<u8>>,
    last: bool,
) -> JsResult<()> {
    let by = page.borrow().fetches.get(&id).map(|f| match f.by {
        By::Stream(s) => (Some(s), None),
        By::Feed(at) | By::Socket(at) => (None, Some(at)),
        _ => (None, None),
    });
    let talks = matches!(
        page.borrow().fetches.get(&id).map(|f| &f.by),
        Some(By::Socket(_))
    );
    if last || bytes.is_none() {
        page.borrow_mut().fetches.remove(&id);
    }
    match by {
        Some((Some(stream), _)) => {
            let filler = boa::kept_value(ctx, stream)?;
            let Some(bytes) = bytes else {
                let why = failed().into_opaque(ctx)?;
                return streams::fed_up(ctx, &filler, Some(why));
            };
            if !streams::feed(ctx, &filler, bytes)? {
                page.borrow_mut().forget(id);
                let why = failed().into_opaque(ctx)?;
                return streams::fed_up(ctx, &filler, Some(why));
            }
            if last {
                streams::fed_up(ctx, &filler, None)?;
            }
            Ok(())
        }
        Some((_, Some(at))) if talks => {
            if let Some(bytes) = &bytes {
                super::socket::more(ctx, page, at, bytes)?;
            }
            if last || bytes.is_none() {
                super::socket::ended(ctx, page, at)?;
            }
            Ok(())
        }
        Some((_, Some(at))) => {
            if let Some(bytes) = &bytes {
                super::feed::more(ctx, page, at, id, bytes)?;
            }
            if last || bytes.is_none() {
                super::feed::ended(ctx, page, at, id)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn settle(ctx: &mut Context, with: u64, value: JsValue) -> JsResult<()> {
    if let Some(f) = boa::kept_value(ctx, with)?.as_object() {
        f.call(&JsValue::undefined(), &[value], ctx)?;
    }
    Ok(())
}

/// A signal says stop.
pub(crate) fn aborted(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    signal: Key,
    reason: &JsValue,
) -> JsResult<()> {
    let gone: Vec<(u32, u64, bool)> = {
        let mut p = page.borrow_mut();
        let all = p.fetches.iter().filter(|(_, f)| f.signal == Some(signal));
        let gone: Vec<(u32, u64, bool)> = all
            .filter_map(|(id, f)| match f.by {
                By::Promise(_, reject) => Some((*id, reject, true)),
                By::Stream(filler) => Some((*id, filler, false)),
                By::Xhr(_) | By::Feed(_) | By::Socket(_) | By::Nobody => None,
            })
            .collect();
        gone.iter().for_each(|(id, ..)| p.forget(*id));
        gone
    };
    for (_, told, is_promise) in gone {
        if is_promise {
            settle(ctx, told, reason.clone())?;
        } else {
            let filler = boa::kept_value(ctx, told)?;
            streams::fed_up(ctx, &filler, Some(reason.clone()))?;
        }
    }
    Ok(())
}

/// What a body is read as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum As {
    Buffer,
    Blob,
    Bytes,
    Form,
    Json,
    Text,
}

/// `response.json()` and the others.
pub(crate) fn consume(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    of: Key,
    what: As,
) -> JsResult<JsValue> {
    let streamed = page.borrow_mut().body_and_headers(of).map(|b| b.0.stream);
    if let Some(stream) = streamed.map_err(|e| boa::host_error(ctx, e))? {
        return consume_stream(ctx, page, of, what, stream);
    }
    let taken = {
        let mut p = page.borrow_mut();
        p.body_and_headers(of).and_then(|(body, _)| {
            if body.used {
                return wrong("the body has been read already");
            }
            body.used = body.bytes.is_some();
            Ok(body.bytes.take().unwrap_or_else(|| Arc::from([])))
        })
    };
    let bytes = taken.map_err(|e| boa::host_error(ctx, e))?;
    let value = made_of(ctx, page, of, what, bytes)?;
    Ok(JsPromise::resolve(value, ctx)?.into())
}

/// The same once somebody has asked for the body as a stream.
fn consume_stream(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    of: Key,
    what: As,
    stream: u64,
) -> JsResult<JsValue> {
    let stream = boa::kept_value(ctx, stream)?;
    let (disturbed, locked) = streams::is_taken(ctx, &stream)?;
    let used = {
        let mut p = page.borrow_mut();
        let body = p.body_and_headers(of).map(|b| b.0);
        body.is_ok_and(|b| std::mem::replace(&mut b.used, true))
    };
    if disturbed || locked || used {
        let e = JsNativeError::typ().with_message("the body has been read already");
        return Err(e.into());
    }
    let pieces = streams::all_of(ctx, &stream)?;
    let f = NativeFunction::from_copy_closure(move |_, args, ctx: &mut Context| {
        let page = boa::host_of::<Page>(ctx)?;
        let mut bytes = Vec::new();
        for piece in boa::iterate(ctx, &args.first().cloned().unwrap_or_default())? {
            bytes.extend_from_slice(&boa::conv_bytes(ctx, &piece, "BufferSource")?.0);
        }
        made_of(ctx, &page, of, what, bytes.into())
    });
    let f = FunctionObjectBuilder::new(ctx.realm(), f).build();
    Ok(pieces.then(Some(f), None, ctx)?.into())
}

/// `bodyUsed`.
pub(crate) fn is_used(ctx: &mut Context, page: &Rc<RefCell<Page>>, of: Key) -> JsResult<bool> {
    let body = page
        .borrow_mut()
        .body_and_headers(of)
        .map(|b| (b.0.used, b.0.stream));
    Ok(match body.map_err(|e| boa::host_error(ctx, e))? {
        (false, Some(stream)) => {
            let stream = boa::kept_value(ctx, stream)?;
            streams::is_taken(ctx, &stream)?.0
        }
        (used, _) => used,
    })
}

/// `body`: a stream of it, which is what it is from then on.
pub(crate) fn body(ctx: &mut Context, page: &Rc<RefCell<Page>>, of: Key) -> JsResult<JsValue> {
    let taken = {
        let mut p = page.borrow_mut();
        let body = p.body_and_headers(of).map(|b| b.0);
        body.map(|b| match b.stream {
            Some(stream) => Ok(stream),
            None => Err((b.bytes.take(), b.used)),
        })
    };
    let (bytes, used) = match taken.map_err(|e| boa::host_error(ctx, e))? {
        Ok(stream) => return boa::kept_value(ctx, stream),
        Err((None, false)) => return Ok(JsValue::null()),
        Err(taken) => taken,
    };
    let stream = streams::of_bytes(ctx, bytes.map(|b| b.to_vec()).unwrap_or_default())?;
    if used {
        // Its bytes went to somebody, who is still seen to have it.
        streams::take(ctx, &stream)?;
    }
    put_stream(ctx, page, of, &stream)?;
    Ok(stream)
}

fn put_stream(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    of: Key,
    stream: &JsValue,
) -> JsResult<()> {
    let kept = boa::keep(ctx, stream)?;
    if let Ok((body, _)) = page.borrow_mut().body_and_headers(of) {
        body.stream = Some(kept);
    }
    Ok(())
}

/// `new Response(body, init)`.
pub(crate) fn new_response(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    body: Option<AnyBody>,
    init: host::ResponseInit,
) -> JsResult<H<host::Response>> {
    let stream = match &body {
        Some(AnyBody::ReadableStream(s)) => {
            let shown = boa::wrap::<Page, host::ReadableStream>(ctx, "ReadableStream", *s)?;
            let (disturbed, locked) = streams::is_taken(ctx, &shown)?;
            if disturbed || locked {
                let e = JsNativeError::typ().with_message("somebody has that stream already");
                return Err(e.into());
            }
            Some(shown)
        }
        _ => None,
    };
    let made = {
        let mut p = page.borrow_mut();
        let body = match body {
            _ if stream.is_some() => Ok(Some((Arc::from([]), String::new()))),
            Some(b) => whole(b)
                .and_then(|b| p.body_from(b))
                .map(|(b, k)| Some((b, k.unwrap_or_default()))),
            None => Ok(None),
        };
        body.and_then(|body| p.make_response(body, init))
    };
    let made = made.map_err(|e| boa::host_error(ctx, e))?;
    if let Some(stream) = stream {
        if let Ok((body, _)) = page.borrow_mut().body_and_headers(key(made)) {
            body.bytes = None;
        }
        put_stream(ctx, page, key(made), &stream)?;
    }
    Ok(made)
}

/// `clone()` of a request or an answer.
pub(crate) fn cloned<T>(ctx: &mut Context, page: &Rc<RefCell<Page>>, this: H<T>) -> JsResult<H<T>> {
    let of = key(this);
    let split = match page.borrow_mut().body_and_headers(of) {
        Ok((body, _)) => body.stream,
        Err(e) => return Err(boa::host_error(ctx, e)),
    };
    let mut second = None;
    if let Some(stream) = split {
        let stream = boa::kept_value(ctx, stream)?;
        let (disturbed, locked) = streams::is_taken(ctx, &stream)?;
        if disturbed || locked {
            let e = JsNativeError::typ().with_message("the body has been read already");
            return Err(e.into());
        }
        let [a, b] = streams::tee_shown(ctx, &stream)?;
        put_stream(ctx, page, of, &a)?;
        second = Some(b);
    }
    let copy = page.borrow_mut().copy(of);
    let copy = copy.map_err(|e| boa::host_error(ctx, e))?;
    if let Some(b) = second {
        put_stream(ctx, page, copy, &b)?;
    }
    Ok(from_key(copy))
}

/// The bytes of a body as what was asked for.
fn made_of(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    of: Key,
    what: As,
    bytes: Arc<[u8]>,
) -> JsResult<JsValue> {
    let kind = {
        let mut p = page.borrow_mut();
        let own = p.body_and_headers(of).map(|b| b.1.list.clone());
        own.ok().and_then(|list| list.borrow().get("content-type"))
    };
    let value = match what {
        As::Buffer => boa::bytes_out(ctx, rt::Bytes(bytes.to_vec()), "ArrayBuffer")?,
        As::Bytes => boa::bytes_out(ctx, rt::Bytes(bytes.to_vec()), "Uint8Array")?,
        As::Text => JsString::from(utf8(&bytes).as_str()).into(),
        As::Json => json(ctx, page, &utf8(&bytes))?,
        As::Blob => {
            let kind = kind.and_then(|k| {
                headers::kind_and_charset(&k)?;
                Some(String::from_utf8_lossy(&k).to_ascii_lowercase())
            });
            let blob = page.borrow_mut().new_blob::<host::Blob>(Blob {
                bytes,
                kind: kind.unwrap_or_default(),
                file: None,
            });
            boa::wrap::<Page, host::Blob>(ctx, "Blob", blob)?
        }
        As::Form => {
            let whole = kind.unwrap_or_default();
            let whole = String::from_utf8_lossy(&whole).into_owned();
            let kind = headers::kind_and_charset(whole.as_bytes()).map(|k| k.0);
            let entries = {
                let p = page.borrow();
                match kind.as_deref() {
                    Some("multipart/form-data") => read_multipart(&whole, &bytes, p.time_now()),
                    Some("application/x-www-form-urlencoded") => Some(read_urlencoded(&bytes)),
                    _ => None,
                }
            };
            let Some(entries) = entries else {
                let e = JsNativeError::typ().with_message("that is no form");
                return Err(e.into());
            };
            let form = page.borrow_mut().new_form_data(entries);
            boa::wrap::<Page, host::FormData>(ctx, "FormData", form)?
        }
    };
    Ok(value)
}

/// The value that a text of JSON is of.
pub(crate) fn json(ctx: &mut Context, page: &Rc<RefCell<Page>>, text: &str) -> JsResult<JsValue> {
    let parse = page.borrow().json.0;
    let text = JsValue::from(JsString::from(text));
    match boa::kept_value(ctx, parse)?.as_object() {
        Some(f) => f.call(&JsValue::undefined(), &[text], ctx),
        None => Ok(JsValue::undefined()),
    }
}

/// A value as JSON has it. Not every one is something there.
pub(crate) fn to_json(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    data: JsValue,
) -> JsResult<String> {
    let stringify = page.borrow().json.1;
    let text = match boa::kept_value(ctx, stringify)?.as_object() {
        Some(f) => f.call(&JsValue::undefined(), &[data], ctx)?,
        None => JsValue::undefined(),
    };
    match text.as_string() {
        Some(text) => Ok(text.to_std_string_lossy()),
        None => {
            let e = JsNativeError::typ().with_message("that is nothing in JSON");
            Err(e.into())
        }
    }
}

/// `Response.json(data, init)`.
pub(crate) fn from_json(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    data: JsValue,
    init: host::ResponseInit,
) -> JsResult<H<host::Response>> {
    let text = to_json(ctx, page, data)?;
    let body = (Arc::from(text.into_bytes()), "application/json".to_owned());
    let made = page.borrow_mut().make_response(Some(body), init);
    made.map_err(|e| boa::host_error(ctx, e))
}

impl Page {
    /// Fetch, "initialize a response".
    fn make_response(
        &mut self,
        body: Option<(Arc<[u8]>, String)>,
        init: host::ResponseInit,
    ) -> R<H<host::Response>> {
        if !(200..=599).contains(&init.status) {
            return Err(rt::HostError::Range(format!(
                "{} is no status of an answer",
                init.status
            )));
        }
        let plain = |b: &u8| matches!(b, b'\t' | b' '..=b'~' | 0x80..);
        if !init.status_text.iter().all(plain) {
            return wrong("that is no status text");
        }
        let list = HeaderList::new(Guard::Response);
        if let Some(headers) = init.headers {
            list.borrow_mut().fill(headers)?;
        }
        let bytes = match body {
            Some(_) if matches!(init.status, 204 | 205 | 304) => {
                return wrong("an answer with that status has no body");
            }
            Some((bytes, kind)) => {
                say_kind(&list, Some(kind).filter(|k| !k.is_empty()))?;
                Some(bytes)
            }
            None => None,
        };
        let r = Response {
            kind: host::ResponseType::Default,
            address: String::new(),
            redirected: false,
            status: init.status,
            status_text: init.status_text,
            headers: Own::new(list),
            body: Body {
                bytes,
                used: false,
                stream: None,
            },
        };
        Ok(from_key(self.things.add(Thing::Response(Box::new(r)))))
    }
}

impl host::RequestHost for Page {
    fn construct(
        &mut self,
        input: host::RequestOrUsvString,
        init: host::RequestInit,
    ) -> R<H<host::Request>> {
        let r = self.make_request(input, init)?;
        Ok(from_key(self.things.add(Thing::Request(Box::new(r)))))
    }

    fn method(&mut self, this: H<host::Request>) -> R<Vec<u8>> {
        Ok(self.request(this)?.method.clone().into_bytes())
    }

    fn url(&mut self, this: H<host::Request>) -> R<String> {
        Ok(self.request(this)?.url.to_string())
    }

    fn headers(&mut self, this: H<host::Request>) -> R<H<host::Headers>> {
        self.headers_of(key(this))
    }

    fn destination(&mut self, _: H<host::Request>) -> R<host::RequestDestination> {
        Ok(host::RequestDestination::Empty)
    }

    fn referrer(&mut self, this: H<host::Request>) -> R<String> {
        Ok(match &self.request(this)?.referrer {
            Referrer::Page => "about:client".to_owned(),
            Referrer::Nobody => String::new(),
            Referrer::Address(a) => a.clone(),
        })
    }

    fn referrer_policy(&mut self, this: H<host::Request>) -> R<host::ReferrerPolicy> {
        Ok(self.request(this)?.policy)
    }

    fn mode(&mut self, this: H<host::Request>) -> R<host::RequestMode> {
        Ok(self.request(this)?.mode)
    }

    fn credentials(&mut self, this: H<host::Request>) -> R<host::RequestCredentials> {
        Ok(self.request(this)?.credentials)
    }

    fn cache(&mut self, this: H<host::Request>) -> R<host::RequestCache> {
        Ok(self.request(this)?.cache)
    }

    fn redirect(&mut self, this: H<host::Request>) -> R<host::RequestRedirect> {
        Ok(self.request(this)?.redirect)
    }

    fn integrity(&mut self, this: H<host::Request>) -> R<String> {
        Ok(self.request(this)?.integrity.clone())
    }

    fn keepalive(&mut self, this: H<host::Request>) -> R<bool> {
        Ok(self.request(this)?.keepalive)
    }

    fn signal(&mut self, this: H<host::Request>) -> R<H<host::AbortSignal>> {
        if let Some(signal) = self.request(this)?.signal {
            return Ok(from_key(signal));
        }
        let signal = self.new_signal();
        self.request(this)?.signal = Some(signal);
        Ok(from_key(signal))
    }

    fn duplex(&mut self, _: H<host::Request>) -> R<host::RequestDuplex> {
        Ok(host::RequestDuplex::Half)
    }
}

impl host::ResponseHost for Page {
    fn r#type(&mut self, this: H<host::Response>) -> R<host::ResponseType> {
        Ok(self.response(this)?.kind)
    }

    fn url(&mut self, this: H<host::Response>) -> R<String> {
        Ok(self.response(this)?.address.clone())
    }

    fn redirected(&mut self, this: H<host::Response>) -> R<bool> {
        Ok(self.response(this)?.redirected)
    }

    fn status(&mut self, this: H<host::Response>) -> R<u16> {
        Ok(self.response(this)?.status)
    }

    fn ok(&mut self, this: H<host::Response>) -> R<bool> {
        Ok((200..300).contains(&self.response(this)?.status))
    }

    fn status_text(&mut self, this: H<host::Response>) -> R<Vec<u8>> {
        Ok(self.response(this)?.status_text.clone())
    }

    fn headers(&mut self, this: H<host::Response>) -> R<H<host::Headers>> {
        self.headers_of(key(this))
    }

    fn error(&mut self) -> R<H<host::Response>> {
        let r = Response {
            kind: host::ResponseType::Error,
            address: String::new(),
            redirected: false,
            status: 0,
            status_text: Vec::new(),
            headers: Own::new(HeaderList::new(Guard::Immutable)),
            body: Body::default(),
        };
        Ok(from_key(self.things.add(Thing::Response(Box::new(r)))))
    }

    fn redirect(&mut self, address: String, status: u16) -> R<H<host::Response>> {
        let Some(url) = self.resolve_url(&address) else {
            return wrong("that is not an address");
        };
        if !matches!(status, 301 | 302 | 303 | 307 | 308) {
            return Err(rt::HostError::Range(format!("{status} leads nowhere")));
        }
        let to = ("Location".to_owned(), String::from(url).into_bytes());
        let r = Response {
            kind: host::ResponseType::Default,
            address: String::new(),
            redirected: false,
            status,
            status_text: Vec::new(),
            headers: Own::new(HeaderList::with(vec![to], Guard::Immutable)),
            body: Body::default(),
        };
        Ok(from_key(self.things.add(Thing::Response(Box::new(r)))))
    }
}
