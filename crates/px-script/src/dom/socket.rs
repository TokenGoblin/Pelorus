//! `WebSocket` (WebSockets; RFC 6455).
//!
//! The window opens the connection, by the rules for everything a page asks for, and has a
//! server agree to it. It gives us what the server says as it comes, and that is read here,
//! in the process of the page that it is for. What the page says goes back as whole
//! messages, which the window puts on the wire.

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::{Context, JsResult, JsValue};

use super::blob::Blob;
use super::events::{self, Event, Fired, Member};
use super::fetch::{Answer, By};
use super::headers::token;
use super::host::{self, WebSocket, rt};
use super::things::Thing;
use super::{Ask, H, Key, Page, R, boa, dom, from_key, key};

/// The longest message.
const MOST_SAID: usize = 32 << 20;
/// No status was given.
const NO_STATUS: u16 = 1005;
/// It ended without a word.
const LOST: u16 = 1006;

/// What a page says on one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Word {
    Text,
    Binary,
    Close,
    /// To a server that asks whether anybody is there.
    Pong,
}

#[derive(Debug)]
pub(crate) struct Socket {
    address: String,
    state: u16,
    /// What the connection is known by, as long as it is there.
    id: Option<u32>,
    protocol: String,
    binary: host::BinaryType,
    /// How much of what was said cannot have gone yet.
    waiting: u64,
    heard: Heard,
    origin: String,
    /// We have said that we are done.
    said_goodbye: bool,
    /// Why it ends, by the server's word.
    goodbye: Option<(u16, String)>,
}

/// One thing the server said.
#[derive(Debug, PartialEq, Eq)]
enum Came {
    Text(String),
    Binary(Vec<u8>),
    Close(u16, String),
    Ping(Vec<u8>),
    Pong,
}

/// What has come and could not be read yet.
#[derive(Debug, Default)]
struct Heard {
    raw: Vec<u8>,
    /// A message of which there is more to come, and whether it is text.
    message: Option<(bool, Vec<u8>)>,
}

impl Heard {
    /// Everything that is whole, and what is wrong with the rest if anything is, as the
    /// status to close with.
    fn read(&mut self, bytes: &[u8]) -> (Vec<Came>, Option<u16>) {
        self.raw.extend_from_slice(bytes);
        let mut all = Vec::new();
        let mut used = 0;
        let wrong = loop {
            match piece(self.raw.get(used..).unwrap_or_default()) {
                Ok(Some((head, bytes, size))) => {
                    used += size;
                    match take(&mut self.message, head, bytes) {
                        Ok(came) => all.extend(came),
                        Err(status) => break Some(status),
                    }
                }
                Ok(None) => break None,
                Err(status) => break Some(status),
            }
        };
        self.raw.drain(..used);
        (all, wrong)
    }
}

/// One piece: its first byte, what is in it, and its size.
type Piece<'a> = (u8, &'a [u8], usize);

/// The first piece of what came, if it is whole.
fn piece(raw: &[u8]) -> Result<Option<Piece<'_>>, u16> {
    let [head, len, rest @ ..] = raw else {
        return Ok(None);
    };
    // Only pages mask what they say, and nothing was agreed on for the bits between.
    if len & 0x80 != 0 || head & 0x70 != 0 {
        return Err(1002);
    }
    let of = |n: usize| {
        let bytes = rest.get(..n)?.iter();
        Some(bytes.fold(0u64, |all, b| all << 8 | u64::from(*b)))
    };
    let (long, len) = match len {
        126 => (2, of(2)),
        127 => (8, of(8)),
        n => (0, Some(u64::from(*n))),
    };
    let Some(len) = len else { return Ok(None) };
    let len = usize::try_from(len).ok().filter(|l| *l <= MOST_SAID);
    let len = len.ok_or(1009u16)?;
    let bytes = rest.get(long..).and_then(|r| r.get(..len));
    Ok(bytes.map(|b| (*head, b, 2 + long + len)))
}

fn take(
    message: &mut Option<(bool, Vec<u8>)>,
    head: u8,
    bytes: &[u8],
) -> Result<Option<Came>, u16> {
    let (last, what) = (head & 0x80 != 0, head & 0x0f);
    if what >= 8 {
        if !last || bytes.len() > 125 {
            return Err(1002);
        }
        return match what {
            8 => goodbye(bytes).map(Some),
            9 => Ok(Some(Came::Ping(bytes.to_vec()))),
            10 => Ok(Some(Came::Pong)),
            _ => Err(1002),
        };
    }
    match (what, &mut *message) {
        (0, Some((_, all))) => {
            if all.len() + bytes.len() > MOST_SAID {
                return Err(1009);
            }
            all.extend_from_slice(bytes);
        }
        (1 | 2, None) => *message = Some((what == 1, bytes.to_vec())),
        _ => return Err(1002),
    }
    let Some((is_text, all)) = message.take_if(|_| last) else {
        return Ok(None);
    };
    Ok(Some(if is_text {
        Came::Text(String::from_utf8(all).map_err(|_| 1007u16)?)
    } else {
        Came::Binary(all)
    }))
}

fn goodbye(bytes: &[u8]) -> Result<Came, u16> {
    let [a, b, why @ ..] = bytes else {
        return if bytes.is_empty() {
            Ok(Came::Close(NO_STATUS, String::new()))
        } else {
            Err(1002)
        };
    };
    let status = u16::from_be_bytes([*a, *b]);
    if !matches!(status, 1000..=1003 | 1007..=1014 | 3000..=4999) {
        return Err(1002);
    }
    let why = std::str::from_utf8(why).map_err(|_| 1007u16)?;
    Ok(Came::Close(status, why.to_owned()))
}

impl Page {
    fn socket(&mut self, at: Key) -> R<&mut Socket> {
        match self.things.get_mut(at) {
            Some(Thing::Socket(s)) => Ok(s),
            _ => Err(rt::HostError::Stale),
        }
    }

    /// Say something, if there is anybody.
    fn utter(&mut self, at: Key, word: Word, bytes: Vec<u8>) {
        let Ok(s) = self.socket(at) else { return };
        if s.said_goodbye {
            return;
        }
        s.said_goodbye = word == Word::Close;
        if let Some(id) = s.id {
            self.ask(Ask::Say { id, word, bytes });
        }
    }

    /// Say that this is the end.
    fn say_goodbye(&mut self, at: Key, status: Option<u16>, why: &str) {
        let mut bytes = status.map_or_else(Vec::new, |s| s.to_be_bytes().to_vec());
        bytes.extend_from_slice(why.as_bytes());
        self.utter(at, Word::Close, bytes);
    }

    /// The address of one, as a page names it.
    fn socket_address(&self, said: &str) -> Option<::url::Url> {
        let mut url = self.resolve_url(said)?;
        let scheme = match url.scheme() {
            "http" => "ws",
            "https" => "wss",
            "ws" => "ws",
            "wss" => "wss",
            _ => return None,
        };
        url.set_scheme(scheme).ok()?;
        url.fragment().is_none().then_some(url)
    }
}

/// `new WebSocket(address, protocols)`.
pub(super) fn construct(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    address: &str,
    protocols: &JsValue,
) -> JsResult<H<WebSocket>> {
    let protocols: Vec<JsValue> = if protocols.is_undefined() {
        Vec::new()
    } else if protocols.is_object() {
        boa::iterate(ctx, protocols)?
    } else {
        vec![protocols.clone()]
    };
    let mut names: Vec<String> = Vec::new();
    let mut good = true;
    for p in protocols {
        let name = p.to_string(ctx)?.to_std_string_lossy();
        good &= token(name.as_bytes()).is_some_and(|n| n == name) && !names.contains(&name);
        names.push(name);
    }
    let made = {
        let mut p = page.borrow_mut();
        match p.socket_address(address).filter(|_| good) {
            None => dom(
                "SyntaxError",
                "that is no address or no protocol for a talk",
            ),
            Some(url) => {
                let at = p.things.add(Thing::Socket(Box::new(Socket {
                    address: url.to_string(),
                    state: WebSocket::CONNECTING,
                    id: None,
                    protocol: String::new(),
                    binary: host::BinaryType::Blob,
                    waiting: 0,
                    heard: Heard::default(),
                    origin: url.origin().ascii_serialization(),
                    said_goodbye: false,
                    goodbye: None,
                })));
                let id = p.wait_for(By::Socket(at));
                p.ask(Ask::Talk {
                    id,
                    address: url.into(),
                    protocols: names.join(", "),
                });
                p.socket(at).map(|s| {
                    s.id = Some(id);
                    at
                })
            }
        }
    };
    let at = made.map_err(|e| boa::host_error(ctx, e))?;
    super::hold(ctx, page, at)?;
    Ok(from_key(at))
}

/// The server agrees to talk, or does not.
pub(super) fn answered(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    at: Key,
    answer: Option<Answer>,
) -> JsResult<()> {
    let Some(answer) = answer.filter(|a| a.goes_on && a.status == 101) else {
        return ended(ctx, page, at);
    };
    {
        let mut p = page.borrow_mut();
        let Ok(s) = p.socket(at) else { return Ok(()) };
        s.state = WebSocket::OPEN;
        let about = answer.headers.first();
        s.protocol = about.map_or_else(String::new, |h| String::from_utf8_lossy(&h.1).into_owned());
    }
    events::fire(ctx, page, at, &Fired::plain("open"), false).map(|_| ())
}

/// The server says something.
pub(super) fn more(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    at: Key,
    bytes: &[u8],
) -> JsResult<()> {
    let (all, wrong) = {
        let mut p = page.borrow_mut();
        let Ok(s) = p.socket(at) else { return Ok(()) };
        if s.goodbye.is_some() || s.id.is_none() {
            return Ok(());
        }
        s.heard.read(bytes)
    };
    for came in all {
        match came {
            Came::Ping(bytes) => page.borrow_mut().utter(at, Word::Pong, bytes),
            Came::Pong => {}
            Came::Text(text) => {
                let text = rt::ScriptValue::String(text);
                tell(ctx, page, at, text)?;
            }
            Came::Binary(bytes) => {
                let data = data_of(ctx, page, at, bytes)?;
                tell(ctx, page, at, data)?;
            }
            Came::Close(status, why) => {
                {
                    let mut p = page.borrow_mut();
                    p.say_goodbye(at, Some(status).filter(|s| *s != NO_STATUS), "");
                    let Ok(s) = p.socket(at) else { return Ok(()) };
                    s.state = WebSocket::CLOSING;
                    s.goodbye = Some((status, why));
                }
                // Both are done, and what is left is to put the line down, which the
                // window does.
                return ended(ctx, page, at);
            }
        }
    }
    if let Some(status) = wrong {
        page.borrow_mut().say_goodbye(at, Some(status), "");
        return ended(ctx, page, at);
    }
    Ok(())
}

/// What a message that is not text is told as.
fn data_of(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    at: Key,
    bytes: Vec<u8>,
) -> JsResult<rt::ScriptValue> {
    let kind = page.borrow_mut().socket(at).map(|s| s.binary);
    let value = if kind.is_ok_and(|k| k == host::BinaryType::Arraybuffer) {
        boa::bytes_out(ctx, rt::Bytes(bytes), "ArrayBuffer")?
    } else {
        let blob = page.borrow_mut().new_blob::<host::Blob>(Blob {
            bytes: bytes.into(),
            kind: String::new(),
            file: None,
        });
        boa::wrap::<Page, host::Blob>(ctx, "Blob", blob)?
    };
    boa::conv_any(ctx, &value)
}

fn tell(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    at: Key,
    data: rt::ScriptValue,
) -> JsResult<()> {
    let event = {
        let mut p = page.borrow_mut();
        let at_ms = (p.now_ms)();
        let origin = match p.socket(at) {
            Ok(s) if s.state == WebSocket::OPEN => s.origin.clone(),
            _ => return Ok(()),
        };
        let members = vec![("data", data), ("origin", rt::ScriptValue::String(origin))];
        let mut e = Event::new("MessageEvent", "message".to_owned(), members, at_ms);
        e.trusted = true;
        p.things.add(Thing::Event(Box::new(e)))
    };
    events::dispatch(ctx, page, at, event, false).map(|_| ())
}

/// The connection is gone, or was never there.
pub(super) fn ended(ctx: &mut Context, page: &Rc<RefCell<Page>>, at: Key) -> JsResult<()> {
    let (was_clean, status, why) = {
        let mut p = page.borrow_mut();
        let Ok(s) = p.socket(at) else { return Ok(()) };
        if s.state == WebSocket::CLOSED {
            return Ok(());
        }
        s.state = WebSocket::CLOSED;
        let was_clean = s.goodbye.is_some() && s.said_goodbye;
        let (status, why) = s.goodbye.take().unwrap_or((LOST, String::new()));
        // The window sees to the end of it by itself once a goodbye was said.
        let (id, quietly) = (s.id.take(), s.said_goodbye);
        if let Some(id) = id
            && p.fetches.remove(&id).is_some()
            && !quietly
        {
            p.ask(Ask::Forget { id });
        }
        (was_clean, status, why)
    };
    if !was_clean {
        events::fire(ctx, page, at, &Fired::plain("error"), false)?;
    }
    let mut event = Fired::plain("close")
        .with("wasClean", Member::Flag(was_clean))
        .with("code", Member::Number(f64::from(status)))
        .with("reason", Member::Text(why));
    event.interface = "CloseEvent";
    events::fire(ctx, page, at, &event, false)?;
    super::rest(page, at);
    Ok(())
}

/// What was said has had its time to go.
pub(super) fn went(page: &Rc<RefCell<Page>>, at: Key) {
    if let Ok(s) = page.borrow_mut().socket(at)
        && s.state != WebSocket::CLOSED
    {
        s.waiting = 0;
    }
}

impl host::WebSocketHost for Page {
    fn url(&mut self, this: H<WebSocket>) -> R<String> {
        Ok(self.socket(key(this))?.address.clone())
    }

    fn ready_state(&mut self, this: H<WebSocket>) -> R<u16> {
        Ok(self.socket(key(this))?.state)
    }

    fn buffered_amount(&mut self, this: H<WebSocket>) -> R<u64> {
        Ok(self.socket(key(this))?.waiting)
    }

    fn extensions(&mut self, _: H<WebSocket>) -> R<String> {
        Ok(String::new())
    }

    fn protocol(&mut self, this: H<WebSocket>) -> R<String> {
        Ok(self.socket(key(this))?.protocol.clone())
    }

    fn binary_type(&mut self, this: H<WebSocket>) -> R<host::BinaryType> {
        Ok(self.socket(key(this))?.binary)
    }

    fn set_binary_type(&mut self, this: H<WebSocket>, value: host::BinaryType) -> R<()> {
        self.socket(key(this))?.binary = value;
        Ok(())
    }

    fn close(&mut self, this: H<WebSocket>, code: Option<u16>, reason: Option<String>) -> R<()> {
        if code.is_some_and(|c| c != 1000 && !(3000..=4999).contains(&c)) {
            return dom("InvalidAccessError", "that is not a code for a page");
        }
        let why = reason.unwrap_or_default();
        if why.len() > 123 {
            return dom("SyntaxError", "that reason is too long");
        }
        let at = key(this);
        let s = self.socket(at)?;
        match s.state {
            WebSocket::CONNECTING => {
                s.state = WebSocket::CLOSING;
                self.later(super::Due::Unopened(at));
            }
            WebSocket::OPEN => {
                s.state = WebSocket::CLOSING;
                let code = code.or((!why.is_empty()).then_some(1000));
                self.say_goodbye(at, code, &why);
            }
            _ => {}
        }
        Ok(())
    }

    fn send(&mut self, this: H<WebSocket>, data: host::BufferSourceOrBlobOrUsvString) -> R<()> {
        use host::BufferSourceOrBlobOrUsvString as Data;
        let at = key(this);
        if self.socket(at)?.state == WebSocket::CONNECTING {
            return dom("InvalidStateError", "it is not open yet");
        }
        let (word, bytes) = match data {
            Data::UsvString(text) => (Word::Text, text.into_bytes()),
            Data::BufferSource(bytes) => (Word::Binary, bytes.0),
            Data::Blob(blob) => (Word::Binary, self.blob(blob)?.bytes.to_vec()),
        };
        let s = self.socket(at)?;
        s.waiting += bytes.len() as u64;
        if s.state == WebSocket::OPEN {
            self.utter(at, word, bytes);
            self.later(super::Due::Said(at));
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn read(raw: &[u8], size: usize) -> (Vec<Came>, Option<u16>) {
        let (mut heard, mut all) = (Heard::default(), Vec::new());
        for piece in raw.chunks(size) {
            let (came, wrong) = heard.read(piece);
            all.extend(came);
            if wrong.is_some() {
                return (all, wrong);
            }
        }
        (all, None)
    }

    #[test]
    fn what_comes_is_the_same_however_it_is_cut_up() {
        let mut raw = vec![
            0x81, 2, b'h', b'i', 0x01, 1, 0xc3, 0x89, 1, b'p', 0x80, 1, 0xa9,
        ];
        raw.extend([0x82, 126, 0, 200]);
        raw.extend([7; 200]);
        raw.extend([0x8a, 0, 0x88, 5, 0x03, 0xe8, b'b', b'y', b'e']);
        for size in 1..raw.len() {
            let (all, wrong) = read(&raw, size);
            let want = [
                Came::Text("hi".to_owned()),
                Came::Ping(b"p".to_vec()),
                Came::Text("\u{e9}".to_owned()),
                Came::Binary(vec![7; 200]),
                Came::Pong,
                Came::Close(1000, "bye".to_owned()),
            ];
            assert_eq!((all.as_slice(), wrong), (&want[..], None), "{size}");
        }
    }

    #[test]
    fn what_makes_no_sense_ends_it() {
        for (raw, status) in [
            (&[0x81, 0x81, 0, 0, 0, 0, 1][..], 1002),
            (&[0xc1, 0], 1002),
            (&[0x83, 0], 1002),
            (&[0x80, 0], 1002),
            (&[0x01, 0, 0x81, 0], 1002),
            (&[0x09, 0], 1002),
            (&[0x89, 126, 0, 126], 1002),
            (&[0x88, 1, 3], 1002),
            (&[0x88, 2, 3, 0xed], 1002),
            (&[0x81, 1, 0xff], 1007),
            (&[0x82, 127, 0, 0, 0, 1, 0, 0, 0, 0], 1009),
        ] {
            let mut raw = raw.to_vec();
            raw.resize(raw.len() + 200, 0);
            assert_eq!(read(&raw, 1).1, Some(status), "{raw:?}");
        }
    }
}
