//! Pages and other answers that are handed over while they come, packed or not.
#![cfg(feature = "testing")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use px_net::browse::{
    Ask, CacheMode, Coming, Document, RedirectMode, Referrer, ScriptFetch, Source, WebSession,
};
use px_net::live::{Begun, Live};
use px_net::transport::Cancel;
use px_websec::cors::{CredentialsMode, RequestMode};

const LIMIT: Duration = Duration::from_secs(20);

/// Answer each request with this head, and then with each of these as `next` says so.
fn serve(head: &'static str, pieces: Vec<Vec<u8>>, next: Receiver<()>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { return };
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let _ = s.write_all(format!("HTTP/1.1 {head}\r\n\r\n").as_bytes());
            for piece in &pieces {
                let _ = next.recv_timeout(LIMIT);
                let _ = s.write_all(format!("{:x}\r\n", piece.len()).as_bytes());
                let _ = s.write_all(&[piece, &b"\r\n"[..]].concat());
            }
            let _ = s.write_all(b"0\r\n\r\n");
        }
    });
    addr
}

/// These as a gzip file that can be read as far as each of them goes.
fn packed(parts: &[&[u8]]) -> Vec<Vec<u8>> {
    let mut all: Vec<Vec<u8>> = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        let mut z = if i == 0 {
            vec![0x1F, 0x8B, 8, 0, 0, 0, 0, 0, 0, 3]
        } else {
            Vec::new()
        };
        let n = u16::try_from(part.len()).unwrap();
        z.push(u8::from(i + 1 == parts.len()));
        z.extend_from_slice(&n.to_le_bytes());
        z.extend_from_slice(&(!n).to_le_bytes());
        z.extend_from_slice(part);
        all.push(z);
    }
    let whole = parts.concat();
    let last = all.last_mut().unwrap();
    last.extend_from_slice(&px_compress::inflate::crc32(&whole).to_le_bytes());
    last.extend_from_slice(&(whole.len() as u32).to_le_bytes());
    all
}

struct To(Sender<Vec<u8>>);

impl Write for To {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let _ = self.0.send(bytes.to_vec());
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

type Page = (Arc<Source>, u16, Option<String>);

/// Takes what is a page, and says of it who it is.
struct Taking(Mutex<Sender<Page>>, Mutex<Option<Sender<Vec<u8>>>>);

impl Coming for Taking {
    fn begins(&self, page: Document) -> Option<Box<dyn Write + Send>> {
        assert!(page.body.is_empty());
        let said = (page.source, page.status, page.content_type);
        self.0.lock().unwrap().send(said).unwrap();
        Some(Box::new(To(self.1.lock().unwrap().take()?)))
    }
}

impl Live for Taking {
    fn begins(&self, _: Begun) -> Box<dyn Write + Send> {
        Box::new(To(self.1.lock().unwrap().take().unwrap()))
    }
}

#[test]
fn a_packed_page_is_handed_over_piece_by_piece() {
    let (go, next) = channel();
    let addr = serve(
        "200 OK\r\nContent-Type: text/html; charset=utf-8\r\nSet-Cookie: seen=1\r\n\
         Transfer-Encoding: chunked\r\nContent-Encoding: gzip",
        packed(&[b"<title>One</title>", b"<p>two", b"</html>"]),
        next,
    );
    let session = WebSession::new().unwrap();
    let ((say, begins), (send, pieces)) = (channel(), channel());
    std::thread::scope(|s| {
        let going = s.spawn(|| {
            let mut l = session.loader();
            l.connect_to(addr);
            l.navigate_to(&Ask {
                coming: Some(Arc::new(Taking(Mutex::new(say), Mutex::new(Some(send))))),
                ..Ask::for_url("http://site.test/a")
            })
        });
        let (source, status, kind) = begins.recv_timeout(LIMIT).unwrap();
        assert_eq!((source.url(), status), ("http://site.test/a", 200));
        assert_eq!(kind.as_deref(), Some("text/html; charset=utf-8"));
        go.send(()).unwrap();
        assert_eq!(pieces.recv_timeout(LIMIT).unwrap(), b"<title>One</title>");
        // Its cookies are there for what it asks for, and its scripts may change them. The end of
        // the page does not bring them back.
        let mut l = session.loader();
        l.connect_to(addr);
        l.stand_in(&source);
        assert_eq!(l.script_cookies(), "seen=1");
        l.set_script_cookie("seen=2");
        go.send(()).unwrap();
        assert_eq!(pieces.recv_timeout(LIMIT).unwrap(), b"<p>two");
        go.send(()).unwrap();
        let page = going.join().unwrap().unwrap();
        assert_eq!(page.body, b"<title>One</title><p>two</html>");
        assert_eq!(pieces.iter().collect::<Vec<_>>().concat(), b"</html>");
        assert_eq!(l.script_cookies(), "seen=2");
    });
}

#[test]
fn what_is_no_page_to_look_at_is_waited_for() {
    for head in [
        "404 No\r\nContent-Type: text/html\r\nTransfer-Encoding: chunked",
        "200 OK\r\nContent-Type: text/plain\r\nTransfer-Encoding: chunked",
    ] {
        let (go, next) = channel();
        let addr = serve(head, vec![b"x".to_vec()], next);
        go.send(()).unwrap();
        let session = WebSession::new().unwrap();
        let ((say, begins), (send, _)) = (channel(), channel());
        let mut l = session.loader();
        l.connect_to(addr);
        let _ = l.navigate_to(&Ask {
            coming: Some(Arc::new(Taking(Mutex::new(say), Mutex::new(Some(send))))),
            ..Ask::for_url("http://site.test/a")
        });
        assert!(begins.try_recv().is_err(), "{head}");
    }
}

#[test]
fn news_may_be_packed() {
    let (go, next) = channel();
    let addr = serve(
        "200 OK\r\nContent-Type: text/event-stream\r\nContent-Encoding: gzip\r\n\
         Transfer-Encoding: chunked",
        packed(&[b"data: 1\n\n", b"data: 2\n\n"]),
        next,
    );
    let session = WebSession::new().unwrap();
    let (send, pieces) = channel();
    let live = Arc::new(Taking(Mutex::new(channel().0), Mutex::new(Some(send))));
    let page = Ask::for_url("http://site.test/");
    for _ in 0..2 {
        go.send(()).unwrap();
    }
    let source = {
        let mut l = session.loader();
        l.connect_to(addr);
        l.navigate_to(&page).unwrap().source
    };
    std::thread::scope(|s| {
        s.spawn(|| {
            let mut l = session.loader();
            l.connect_to(addr);
            l.stand_in(&source);
            let ask = ScriptFetch {
                method: "GET",
                url: "http://site.test/news",
                headers: Vec::new(),
                body: &[],
                mode: RequestMode::Cors,
                credentials: CredentialsMode::SameOrigin,
                redirect: RedirectMode::Follow,
                referrer: Referrer::Document,
                referrer_policy: None,
                live: Some(live),
                integrity: "",
                watched: false,
                cache: CacheMode::Default,
            };
            l.fetch(&ask, &Cancel::default()).unwrap();
        });
        for want in [&b"data: 1\n\n"[..], b"data: 2\n\n"] {
            go.send(()).unwrap();
            assert_eq!(pieces.recv_timeout(LIMIT).unwrap(), want);
        }
    });
}
