//! `EventSource`: what a server has to say from time to time (HTML, "Server-sent events").
//!
//! It is fetched as anything is, so the page's policy, the other site's word and the list of
//! trackers hold for it. When a connection ends another is made after a while, for as long
//! as the page is there and does not say that it is enough.

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::{Context, JsResult};

use super::events::{self, Fired, Member};
use super::fetch::{Answer, AnswerKind, Asked, By, Cached, Redirect, Referrer};
use super::host::{self, EventSource, rt};
use super::things::Thing;
use super::{H, Key, Page, R, boa, dom, from_key, key};
use px_websec::cors::{CredentialsMode, RequestMode};

/// How long until the next connection, unless the server says.
const WAIT_MS: u64 = 3000;
/// The longest a server can say.
const MOST_WAIT_MS: u64 = 10 * 60 * 1000;
/// The longest thing that can be said at once.
const MOST_SAID: usize = 8 << 20;

#[derive(Debug)]
pub(crate) struct Feed {
    address: String,
    with_credentials: bool,
    state: u16,
    /// What is being fetched for it.
    id: Option<u32>,
    wait_ms: u64,
    heard: Heard,
    origin: String,
}

/// One thing the server said.
#[derive(Debug, PartialEq, Eq)]
struct Said {
    kind: String,
    data: String,
    last: String,
}

/// What has come, as far as it can be read.
#[derive(Debug, Default)]
struct Heard {
    /// A line whose end is not here.
    rest: Vec<u8>,
    /// Something was read of this connection.
    begun: bool,
    /// The last byte ended a line, and one that ends the same line may follow it.
    returned: bool,
    data: Option<String>,
    kind: String,
    id: Option<String>,
    last: String,
    wait_ms: Option<u64>,
}

impl Heard {
    /// Another connection begins where nothing of the last one is left but its `id`.
    fn again(&mut self) {
        *self = Heard {
            last: std::mem::take(&mut self.last),
            ..Heard::default()
        };
    }

    /// Read on. `None` when it says more at once than anybody should.
    fn read(&mut self, bytes: &[u8]) -> Option<Vec<Said>> {
        let mut all = Vec::new();
        for byte in bytes {
            let returned = std::mem::replace(&mut self.returned, *byte == b'\r');
            match byte {
                b'\n' if returned => {}
                b'\n' | b'\r' => {
                    let line = std::mem::take(&mut self.rest);
                    let line = String::from_utf8_lossy(&line);
                    let first = !std::mem::replace(&mut self.begun, true);
                    let bare = line.strip_prefix('\u{feff}').filter(|_| first);
                    all.extend(self.line(bare.unwrap_or(&line)));
                }
                byte => self.rest.push(*byte),
            }
        }
        let held = self.rest.len() + self.data.as_ref().map_or(0, String::len);
        (held <= MOST_SAID).then_some(all)
    }

    fn line(&mut self, line: &str) -> Option<Said> {
        if line.is_empty() {
            if let Some(id) = self.id.take() {
                self.last = id;
            }
            let kind = std::mem::take(&mut self.kind);
            let mut data = self.data.take()?;
            data.pop();
            return Some(Said {
                kind: if kind.is_empty() {
                    "message".to_owned()
                } else {
                    kind
                },
                data,
                last: self.last.clone(),
            });
        }
        let (name, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match name {
            "event" => value.clone_into(&mut self.kind),
            "data" => {
                let data = self.data.get_or_insert_default();
                data.push_str(value);
                data.push('\n');
            }
            "id" if !value.contains('\0') => self.id = Some(value.to_owned()),
            "retry" if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) => {
                self.wait_ms = Some(value.parse().unwrap_or(u64::MAX).min(MOST_WAIT_MS));
            }
            _ => {}
        }
        None
    }
}

impl Page {
    fn feed(&mut self, at: Key) -> R<&mut Feed> {
        match self.things.get_mut(at) {
            Some(Thing::Feed(f)) => Ok(f),
            _ => Err(rt::HostError::Stale),
        }
    }

    /// Ask the server for more.
    fn connect(&mut self, at: Key) {
        let Ok(f) = self.feed(at) else { return };
        f.heard.again();
        let mut headers = vec![("accept".to_owned(), b"text/event-stream".to_vec())];
        if !f.heard.last.is_empty() {
            headers.push((
                "last-event-id".to_owned(),
                f.heard.last.clone().into_bytes(),
            ));
        }
        let asked = Asked {
            id: 0,
            method: "GET".to_owned(),
            address: f.address.clone(),
            headers,
            body: Vec::new(),
            mode: RequestMode::Cors,
            credentials: if f.with_credentials {
                CredentialsMode::Include
            } else {
                CredentialsMode::SameOrigin
            },
            redirect: Redirect::Follow,
            referrer: Referrer::Page,
            policy: None,
            integrity: String::new(),
            watched: false,
            cache: Cached::NoStore,
            live: true,
        };
        let id = self.send(None, By::Feed(at), asked);
        if let Ok(f) = self.feed(at) {
            f.id = Some(id);
        }
    }
}

/// `new EventSource(address)`.
pub(super) fn construct(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    address: &str,
    init: &host::EventSourceInit,
) -> JsResult<H<EventSource>> {
    let made = {
        let mut p = page.borrow_mut();
        let url = p.resolve_url(address).filter(|u| {
            let scheme = u.scheme();
            matches!(scheme, "http" | "https")
        });
        match url {
            None => dom("SyntaxError", "that is not an address"),
            Some(mut url) => {
                url.set_fragment(None);
                let at = p.things.add(Thing::Feed(Box::new(Feed {
                    address: url.into(),
                    with_credentials: init.with_credentials,
                    state: EventSource::CONNECTING,
                    id: None,
                    wait_ms: WAIT_MS,
                    heard: Heard::default(),
                    origin: String::new(),
                })));
                p.connect(at);
                Ok(at)
            }
        }
    };
    let at = made.map_err(|e| boa::host_error(ctx, e))?;
    super::hold(ctx, page, at)?;
    Ok(from_key(at))
}

fn fire(ctx: &mut Context, page: &Rc<RefCell<Page>>, at: Key, kind: &str) -> JsResult<()> {
    events::fire(ctx, page, at, &Fired::plain(kind), false).map(|_| ())
}

fn is_on(page: &Rc<RefCell<Page>>, at: Key, id: u32) -> bool {
    page.borrow_mut().feed(at).is_ok_and(|f| f.id == Some(id))
}

/// Nothing more comes, now or later.
fn close(page: &Rc<RefCell<Page>>, at: Key) {
    let mut p = page.borrow_mut();
    let id = p.feed(at).ok().and_then(|f| {
        f.state = EventSource::CLOSED;
        f.id.take()
    });
    if let Some(id) = id {
        p.forget(id);
    }
    drop(p);
    super::rest(page, at);
}

/// The server answers, or cannot be reached.
pub(super) fn answered(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    at: Key,
    id: u32,
    answer: Option<Answer>,
) -> JsResult<()> {
    let Some(answer) = answer else {
        return ended(ctx, page, at, id);
    };
    let kind = answer.headers.iter().find(|h| h.0 == "content-type");
    let kind = kind.map(|h| String::from_utf8_lossy(&h.1).to_ascii_lowercase());
    let kind = kind.as_deref().and_then(|k| k.split(';').next());
    let seen = matches!(answer.kind, AnswerKind::Basic | AnswerKind::Cors);
    if !seen || answer.status != 200 || kind.map(str::trim) != Some("text/event-stream") {
        close(page, at);
        return fire(ctx, page, at, "error");
    }
    if let Ok(f) = page.borrow_mut().feed(at) {
        f.state = EventSource::OPEN;
        let from = ::url::Url::parse(&answer.address).ok();
        f.origin = from.map_or_else(String::new, |u| u.origin().ascii_serialization());
    }
    fire(ctx, page, at, "open")?;
    if !answer.body.is_empty() {
        more(ctx, page, at, id, &answer.body)?;
    }
    if answer.goes_on {
        return Ok(());
    }
    ended(ctx, page, at, id)
}

/// The server says something.
pub(super) fn more(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    at: Key,
    id: u32,
    bytes: &[u8],
) -> JsResult<()> {
    if !is_on(page, at, id) {
        return Ok(());
    }
    let (said, origin) = {
        let mut p = page.borrow_mut();
        let Ok(f) = p.feed(at) else { return Ok(()) };
        let said = f.heard.read(bytes);
        if let Some(ms) = f.heard.wait_ms {
            f.wait_ms = ms;
        }
        (said, f.origin.clone())
    };
    let Some(said) = said else {
        close(page, at);
        return fire(ctx, page, at, "error");
    };
    for s in said {
        // A listener may have had enough.
        if !is_on(page, at, id) {
            return Ok(());
        }
        let mut event = Fired::plain(&s.kind)
            .with("data", Member::Text(s.data))
            .with("origin", Member::Text(origin.clone()))
            .with("lastEventId", Member::Text(s.last));
        event.interface = "MessageEvent";
        events::fire(ctx, page, at, &event, false)?;
    }
    Ok(())
}

/// The connection is over. There will be another.
pub(super) fn ended(ctx: &mut Context, page: &Rc<RefCell<Page>>, at: Key, id: u32) -> JsResult<()> {
    let wait = {
        let mut p = page.borrow_mut();
        let Ok(f) = p.feed(at) else { return Ok(()) };
        if f.id != Some(id) {
            return Ok(());
        }
        f.id = None;
        f.state = EventSource::CONNECTING;
        f.wait_ms
    };
    fire(ctx, page, at, "error")?;
    crate::runtime::later(ctx, page, wait, move |_, page| {
        let mut p = page.borrow_mut();
        let waits = |f: &mut Feed| f.id.is_none() && f.state == EventSource::CONNECTING;
        if p.feed(at).is_ok_and(waits) {
            p.connect(at);
        }
        Ok(())
    });
    Ok(())
}

impl host::EventSourceHost for Page {
    fn url(&mut self, this: H<EventSource>) -> R<String> {
        Ok(self.feed(key(this))?.address.clone())
    }

    fn with_credentials(&mut self, this: H<EventSource>) -> R<bool> {
        Ok(self.feed(key(this))?.with_credentials)
    }

    fn ready_state(&mut self, this: H<EventSource>) -> R<u16> {
        Ok(self.feed(key(this))?.state)
    }

    fn close(&mut self, this: H<EventSource>) -> R<()> {
        let f = self.feed(key(this))?;
        f.state = EventSource::CLOSED;
        if let Some(id) = f.id.take() {
            self.forget(id);
        }
        self.busy.remove(&key(this));
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn said(kind: &str, data: &str, last: &str) -> Said {
        Said {
            kind: kind.to_owned(),
            data: data.to_owned(),
            last: last.to_owned(),
        }
    }

    #[test]
    fn what_is_said_is_the_same_however_it_comes() {
        let text = "\u{feff}data: a\ndata:b\r\nid: 7\r\n\r\n: nothing\n\nevent: price\rdata\r\rid:8\0\n\
                    data:  c\u{e9}\n\nretry: 20\nretry: 2x\ndata: not over";
        let all = [
            said("message", "a\nb", "7"),
            said("price", "", "7"),
            said("message", " c\u{e9}", "7"),
        ];
        for size in 1..text.len() {
            let mut h = Heard::default();
            let pieces = text.as_bytes().chunks(size);
            let got: Vec<Said> = pieces.flat_map(|p| h.read(p).unwrap()).collect();
            assert_eq!(got, all, "{size}");
            assert_eq!((h.wait_ms, h.last.as_str()), (Some(20), "7"));
            h.again();
            assert_eq!(h.read(b"data: d\n\n").unwrap(), [said("message", "d", "7")]);
        }
    }

    #[test]
    fn a_line_without_end_is_not_kept() {
        let mut h = Heard::default();
        assert!(h.read(&vec![b'a'; MOST_SAID + 1]).is_none());
    }
}
