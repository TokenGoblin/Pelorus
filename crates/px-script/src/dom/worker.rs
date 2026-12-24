//! Workers (HTML, "Web workers"): scripts that run beside a page, in a process of their own.
//!
//! A worker is a page in a frame that nobody sees, with nothing in it but a script. So all
//! that holds for a frame holds for it: which process it is in, what it may ask the network
//! for, when it ends, and how the two talk. The page has a [`Worker`] for it, which stands
//! for the frame by an element that is in no tree.
//!
//! What a worker has around it is what a page has, without what is of the document and the
//! window ([`have_its_own`]). `importScripts` cannot wait for the network: when it is called
//! for something that is not here, the worker begins again once that is, and nothing that it
//! did until then happened (see [`Work`]).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use boa_engine::object::FunctionObjectBuilder;
use boa_engine::property::{Attribute, PropertyDescriptor, PropertyKey};
use boa_engine::{
    Context, JsNativeError, JsResult, JsString, JsSymbol, JsValue, NativeFunction, Script, Source,
};
use px_dom::NodeId;

use super::events::{self, Event};
use super::host::{self, Worker, rt};
use super::things::Thing;
use super::{Ask, H, Key, Page, R, Whom, boa, dom, from_key, key, parcel, ports};
use crate::{Host, Outcome};

/// What a page and its worker say to each other begins with one of these.
const MESSAGE: u8 = 0;
const WRONG: u8 = 1;
const DONE: u8 = 2;

/// A worker that a page wants.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Worked {
    /// What stands for it.
    pub node: NodeId,
    pub address: String,
    /// What it runs, when that is not to be fetched.
    pub text: Option<String>,
    pub module: bool,
    pub name: String,
}

/// What a worker knows of itself.
#[derive(Default)]
pub(crate) struct Work {
    /// The scripts that are here for `importScripts`; `None` for one that cannot be had.
    scripts: HashMap<String, Option<Rc<str>>>,
    /// Those that it asked for and that are not.
    missing: Vec<String>,
}

/// How the script of a worker went.
#[derive(Clone, Debug, PartialEq)]
pub enum Began {
    Done(Outcome),
    /// It is to begin again in a new host once these are here.
    Needs(Vec<String>),
}

impl Page {
    fn worker(&self, at: Key) -> Option<NodeId> {
        match self.things.get(at) {
            Some(Thing::Worker(node)) => Some(*node).filter(|n| self.workers.contains_key(n)),
            _ => None,
        }
    }

    /// The worker that says something.
    pub(super) fn worker_that(&self, by: Whom) -> Option<Key> {
        match by {
            Whom::Frame(node) => self.workers.get(&node).copied(),
            _ => None,
        }
    }

    fn end_worker(&mut self, at: Key) {
        if let Some(node) = self.worker(at) {
            self.workers.remove(&node);
            self.busy.remove(&at);
            self.ask(Ask::Unwork { node });
        }
    }
}

/// `new Worker(address)`.
pub(super) fn construct(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    address: &str,
    options: host::WorkerOptions,
) -> JsResult<H<Worker>> {
    let made = begin(&mut page.borrow_mut(), address, options);
    let (at, there) = made.map_err(|e| boa::host_error(ctx, e))?;
    super::hold(ctx, page, at)?;
    if !there {
        crate::runtime::as_a_task(ctx, page, move |ctx, page| {
            said(ctx, page, at, &[WRONG])?;
            page.borrow_mut().end_worker(at);
            Ok(())
        });
    }
    Ok(from_key(at))
}

/// Returns whether there is something to run, as far as is known now.
fn begin(p: &mut Page, address: &str, options: host::WorkerOptions) -> R<(Key, bool)> {
    let Some(url) = p.resolve(address).and_then(|a| url::Url::parse(&a).ok()) else {
        return dom("SyntaxError", &format!("'{address}' is not an address"));
    };
    let inside = matches!(url.scheme(), "blob" | "data");
    if !inside && p.origin.as_deref() != Some(&url::quirks::origin(&url)) {
        return dom("SecurityError", "a worker is of the page's own origin");
    }
    let address = String::from(url);
    let text = inside.then(|| p.outside.worker_at(&address));
    let there = text != Some(None);
    let node = p.new_html("worker")?;
    let at = p.things.add(Thing::Worker(node));
    p.workers.insert(node, at);
    if there {
        // One that has no address of its own is where the page is.
        let address = if inside { p.address.clone() } else { address };
        p.ask(Ask::Work(Box::new(Worked {
            node,
            address,
            text: text.flatten(),
            module: options.r#type == host::WorkerType::Module,
            name: options.name,
        })));
    }
    Ok((at, there))
}

fn message(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    value: &JsValue,
    options: &JsValue,
) -> JsResult<Vec<u8>> {
    let transfer = ports::given_away(ctx, options)?;
    let mut data = vec![MESSAGE];
    let most = px_websec::parcel::MOST_POSTED - 1;
    data.extend(parcel::wrap_up(ctx, page, value, &transfer, most)?);
    Ok(data)
}

/// `worker.postMessage(value)`.
pub(super) fn post(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    to: H<Worker>,
    value: &JsValue,
    options: &JsValue,
) -> JsResult<()> {
    let data = message(ctx, page, value, options)?;
    let mut p = page.borrow_mut();
    if let Some(node) = p.worker(key(to)) {
        tell(&mut p, Whom::Frame(node), data);
    }
    Ok(())
}

fn tell(p: &mut Page, to: Whom, data: Vec<u8>) {
    p.ask(Ask::Post {
        to,
        // Nothing but a worker is ever in there, and nothing but its page around it.
        meant_for: "*".to_owned(),
        data,
    });
}

/// A worker says something to the page that has it.
pub(super) fn said(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    from: Key,
    data: &[u8],
) -> JsResult<()> {
    let Some((what, data)) = data.split_first() else {
        return Ok(());
    };
    let (interface, kind, members) = match *what {
        MESSAGE => {
            let items = px_websec::parcel::from_bytes(data);
            let value = items.and_then(|items| parcel::unwrap(ctx, page, &items).ok());
            let kind = if value.is_some() {
                "message"
            } else {
                "messageerror"
            };
            let value = boa::conv_any(ctx, &value.unwrap_or_else(JsValue::null))?;
            let origin = rt::ScriptValue::String(String::new());
            (
                "MessageEvent",
                kind,
                vec![("data", value), ("origin", origin)],
            )
        }
        // One whose script cannot be had has nothing to say.
        WRONG if data.is_empty() => ("Event", "error", Vec::new()),
        WRONG => {
            let said = String::from_utf8_lossy(data).into_owned();
            let members = vec![("message", rt::ScriptValue::String(said))];
            ("ErrorEvent", "error", members)
        }
        DONE => {
            page.borrow_mut().end_worker(from);
            return Ok(());
        }
        _ => return Ok(()),
    };
    let event = {
        let mut p = page.borrow_mut();
        let mut e = Event::new(interface, kind.to_owned(), members, (p.now_ms)());
        e.trusted = true;
        e.cancelable = kind == "error";
        p.things.add(Thing::Event(Box::new(e)))
    };
    events::dispatch(ctx, page, from, event, false).map(|_| ())
}

impl host::WorkerHost for Page {
    fn terminate(&mut self, this: H<Worker>) -> R<()> {
        self.end_worker(key(this));
        Ok(())
    }
}

// -- in the worker --------------------------------------------------------------------

/// An error that nobody caught in a worker is one of the page's too.
pub(super) fn tell_of_error(page: &Rc<RefCell<Page>>, said: &str) {
    let mut p = page.borrow_mut();
    if p.work.is_some() {
        let mut data = vec![WRONG];
        data.extend(said.as_bytes());
        tell(&mut p, Whom::Around(1), data);
    }
}

/// What a page has for its scripts that a worker has too.
const INTERFACES: [&str; 88] = [
    "AbortController",
    "AbortSignal",
    "Blob",
    "BroadcastChannel",
    "ByteLengthQueuingStrategy",
    "CanvasGradient",
    "CanvasPattern",
    "CloseEvent",
    "CountQueuingStrategy",
    "Crypto",
    "CryptoKey",
    "CustomEvent",
    "DOMException",
    "DOMMatrix",
    "DOMMatrixReadOnly",
    "DOMPoint",
    "DOMPointReadOnly",
    "DOMRect",
    "DOMRectReadOnly",
    "ErrorEvent",
    "Event",
    "EventSource",
    "EventTarget",
    "File",
    "FileList",
    "FileReader",
    "FontFace",
    "FontFaceSet",
    "FormData",
    "Headers",
    "ImageBitmap",
    "ImageData",
    "MessageChannel",
    "MessageEvent",
    "MessagePort",
    "OffscreenCanvas",
    "OffscreenCanvasRenderingContext2D",
    "Path2D",
    "Performance",
    "PerformanceEntry",
    "PerformanceMark",
    "PerformanceMeasure",
    "PerformanceObserver",
    "PerformanceObserverEntryList",
    "ProgressEvent",
    "PromiseRejectionEvent",
    "ReadableByteStreamController",
    "ReadableStream",
    "ReadableStreamDefaultController",
    "ReadableStreamDefaultReader",
    "Request",
    "Response",
    "SubtleCrypto",
    "TextDecoder",
    "TextDecoderStream",
    "TextEncoder",
    "TextEncoderStream",
    "TextMetrics",
    "TransformStream",
    "TransformStreamDefaultController",
    "URL",
    "URLSearchParams",
    "WebSocket",
    "Worker",
    "WritableStream",
    "WritableStreamDefaultController",
    "WritableStreamDefaultWriter",
    "XMLHttpRequest",
    "XMLHttpRequestEventTarget",
    "XMLHttpRequestUpload",
    // What the window itself has.
    "atob",
    "btoa",
    "clearInterval",
    "clearTimeout",
    "console",
    "createImageBitmap",
    "crossOriginIsolated",
    "crypto",
    "fetch",
    "isSecureContext",
    "name",
    "navigator",
    "origin",
    "performance",
    "queueMicrotask",
    "reportError",
    "self",
    "structuredClone",
];
const MORE: [&str; 12] = [
    "constructor",
    "location",
    "onerror",
    "onlanguagechange",
    "onmessage",
    "onmessageerror",
    "onoffline",
    "ononline",
    "onrejectionhandled",
    "onunhandledrejection",
    "setInterval",
    "setTimeout",
];

fn stays(name: &PropertyKey) -> bool {
    let PropertyKey::String(name) = name else {
        return true;
    };
    let name = name.to_std_string_lossy();
    INTERFACES.contains(&name.as_str()) || MORE.contains(&name.as_str())
}

type Native = fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>;

/// Have the global object be a worker's: what is of the document and the window goes, and
/// what only a worker has comes. `before` are the names that the language has.
pub(super) fn have_its_own(ctx: &mut Context, before: &[PropertyKey]) -> JsResult<()> {
    let global = ctx.global_object();
    let window = global.get(JsString::from("Window"), ctx)?;
    for name in global.own_property_keys(ctx)? {
        if !before.contains(&name) && !stays(&name) {
            global.delete_property_or_throw(name, ctx)?;
        }
    }
    let around = window
        .as_object()
        .map(|w| w.get(JsString::from("prototype"), ctx))
        .transpose()?;
    let Some(around) = around.and_then(|p| p.as_object()) else {
        return Err(JsNativeError::typ()
            .with_message("there is no window")
            .into());
    };
    for name in around.own_property_keys(ctx)? {
        if !stays(&name) {
            around.delete_property_or_throw(name, ctx)?;
        }
    }
    let named = |name: &str| {
        PropertyDescriptor::builder()
            .value(JsString::from(name))
            .configurable(true)
            .build()
    };
    const OWN: &str = "DedicatedWorkerGlobalScope";
    around.define_property_or_throw(JsSymbol::to_string_tag(), named(OWN), ctx)?;
    if let Some(w) = window.as_object() {
        w.define_property_or_throw(JsString::from("name"), named(OWN), ctx)?;
    }
    let may = Attribute::WRITABLE | Attribute::CONFIGURABLE;
    for name in [OWN, "WorkerGlobalScope"] {
        ctx.register_global_property(JsString::from(name), window.clone(), may)?;
    }
    let ours: [(&str, usize, Native); 3] = [
        ("postMessage", 1, post_out),
        ("importScripts", 0, import_scripts),
        ("close", 0, close),
    ];
    for (name, length, f) in ours {
        let f = NativeFunction::from_fn_ptr(f);
        let f = FunctionObjectBuilder::new(ctx.realm(), f)
            .name(JsString::from(name))
            .length(length)
            .build();
        ctx.register_global_property(JsString::from(name), f, may)?;
    }
    Ok(())
}

/// `self.postMessage(value)`.
fn post_out(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let page = boa::host_of::<Page>(ctx)?;
    let Some(value) = args.first() else {
        return Err(JsNativeError::typ()
            .with_message("there is no message")
            .into());
    };
    let options = args.get(1).cloned().unwrap_or_default();
    let data = message(ctx, &page, value, &options)?;
    tell(&mut page.borrow_mut(), Whom::Around(1), data);
    Ok(JsValue::undefined())
}

/// `self.close()`.
fn close(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let page = boa::host_of::<Page>(ctx)?;
    tell(&mut page.borrow_mut(), Whom::Around(1), vec![DONE]);
    Ok(JsValue::undefined())
}

/// `importScripts(...addresses)`.
fn import_scripts(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let page = boa::host_of::<Page>(ctx)?;
    let mut all = Vec::new();
    for v in args {
        let said = v.to_string(ctx)?.to_std_string_lossy();
        let at = page.borrow().resolve(&said);
        match at {
            Some(at) => all.push(at),
            None => {
                let why = format!("'{said}' is not an address");
                return Err(boa::dom_exception(ctx, "SyntaxError", &why));
            }
        }
    }
    let mut here = Vec::new();
    {
        let mut p = page.borrow_mut();
        let p = &mut *p;
        for at in all {
            let known = p.work.as_ref().and_then(|w| w.scripts.get(&at)).cloned();
            let known = match known {
                None if at.starts_with("blob:") || at.starts_with("data:") => {
                    Some(p.outside.worker_at(&at).map(Rc::from))
                }
                known => known,
            };
            if let Some(w) = p.work.as_mut().filter(|_| known.is_none()) {
                w.missing.push(at.clone());
            }
            here.push((at, known.flatten()));
        }
    }
    for (at, text) in here {
        let Some(text) = text else {
            let why = format!("'{at}' could not be had");
            return Err(boa::dom_exception(ctx, "NetworkError", &why));
        };
        let source = Source::from_bytes(&*text).with_path(std::path::Path::new(&at));
        Script::parse(source, None, ctx)?.evaluate(ctx)?;
    }
    Ok(JsValue::undefined())
}

impl Host {
    /// Have these for the worker's `importScripts`: where each is, and its text if it could
    /// be had.
    pub fn have_scripts(&mut self, all: impl IntoIterator<Item = (String, Option<Rc<str>>)>) {
        if let Some(page) = self.page()
            && let Some(work) = &mut page.borrow_mut().work
        {
            work.scripts.extend(all);
        }
    }

    /// Run the script of a worker, which is from `at`.
    pub fn work(&mut self, text: &str, at: &str) -> Began {
        let done = self.task(Outcome::Value(String::new()), |ctx, page| {
            let source = Source::from_bytes(text).with_path(std::path::Path::new(at));
            let done = Script::parse(source, None, ctx).and_then(|s| s.evaluate(ctx));
            let missing = page.borrow().work.as_ref().map(|w| w.missing.is_empty());
            Ok(match done {
                Err(error) if missing == Some(true) => {
                    let said = Outcome::Error(error.to_string());
                    crate::runtime::caught(ctx, page, error);
                    said
                }
                _ => Outcome::Value(String::new()),
            })
        });
        let missing = self.page().and_then(|p| {
            let mut p = p.borrow_mut();
            Some(std::mem::take(&mut p.work.as_mut()?.missing))
        });
        match missing.filter(|m| !m.is_empty()) {
            Some(missing) => Began::Needs(missing),
            None => Began::Done(self.terminated().map_or(done, Outcome::Terminated)),
        }
    }

    /// Begin with the module that a worker is, which is from `at`. Returns its number.
    pub fn begin_work(&mut self, text: &str, at: &str) -> Option<u32> {
        self.task(None, |ctx, page| {
            super::modules::begin_text(ctx, page, text, at).map(Some)
        })
    }
}
