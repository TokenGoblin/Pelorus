//! A page and a server that talk (`WebSocket`): who may, what goes over the wire, and how
//! it ends.
#![cfg(feature = "testing")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use px_net::browse::{LoadError, Loader, WebSession};
use px_net::live::{Begun, Live};
use px_net::sock::{Kind, Mouth, accept};
use px_net::transport::Cancel;

#[path = "reader/mod.rs"]
mod reader;

const PAGE: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nSet-Cookie: a=1\r\nContent-Security-Policy: \
                    connect-src 'self' ws://other.test\r\nContent-Length: 1\r\n\r\np";

/// What a server does with one that is open.
type With = fn(TcpStream);

/// A server that has a page at `/`, and talks at `/talk`. What it was asked.
fn serve(with: With) -> (SocketAddr, Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (tell, asked) = channel();
    std::thread::spawn(move || {
        for s in listener.incoming() {
            let mut s = s.unwrap();
            let tell: Sender<String> = tell.clone();
            std::thread::spawn(move || {
                let mut req = Vec::new();
                while !req.ends_with(b"\r\n\r\n") {
                    let mut b = [0];
                    if s.read(&mut b).unwrap_or(0) == 0 {
                        return;
                    }
                    req.push(b[0]);
                }
                let req = String::from_utf8(req).unwrap();
                let _ = tell.send(req.clone());
                if !req.starts_with("GET /talk ") {
                    let _ = s.write_all(PAGE.as_bytes());
                    return;
                }
                let key = req
                    .lines()
                    .find_map(|l| l.strip_prefix("Sec-WebSocket-Key: "));
                let answer = format!(
                    "HTTP/1.1 101 Go\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSet-Cookie: t=1\r\n\
                     Sec-WebSocket-Protocol: news\r\nSec-WebSocket-Accept: {}\r\n\r\n",
                    accept(key.unwrap())
                );
                s.write_all(answer.as_bytes()).unwrap();
                with(s);
            });
        }
    });
    (addr, asked)
}

fn with(server: With, f: impl FnOnce(&Loader<'_>, &Receiver<String>)) {
    let (addr, asked) = serve(server);
    let session = WebSession::over(reader::wire(module_path!())).unwrap();
    let mut loader = session.loader();
    loader.connect_to(addr);
    loader.navigate("http://site.test/").unwrap();
    asked.recv().unwrap();
    f(&loader, &asked);
}

#[derive(Default)]
struct Ear(Arc<Mutex<(Option<Begun>, Vec<u8>)>>);

impl Live for Ear {
    fn begins(&self, begun: Begun) -> Box<dyn Write + Send> {
        self.0.lock().unwrap().0 = Some(begun);
        Box::new(Ear(Arc::clone(&self.0)))
    }
}

impl Write for Ear {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().1.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Read one piece of a page's, unmasked.
fn hear(s: &mut TcpStream) -> Option<(u8, Vec<u8>)> {
    let mut head = [0; 2];
    s.read_exact(&mut head).ok()?;
    assert!(head[1] & 0x80 != 0, "it has a mask");
    let len = match head[1] & 0x7f {
        126 => {
            let mut b = [0; 2];
            s.read_exact(&mut b).ok()?;
            usize::from(u16::from_be_bytes(b))
        }
        127 => {
            let mut b = [0; 8];
            s.read_exact(&mut b).ok()?;
            usize::try_from(u64::from_be_bytes(b)).unwrap()
        }
        n => usize::from(n),
    };
    let mut rest = vec![0; 4 + len];
    s.read_exact(&mut rest).ok()?;
    let mask: [u8; 4] = rest[..4].try_into().unwrap();
    let all = rest[4..].iter().zip(mask.iter().cycle());
    Some((head[0], all.map(|(b, m)| b ^ m).collect()))
}

/// Say everything back, until the page is done.
fn echo(mut s: TcpStream) {
    s.write_all(&[0x81, 2, b'h', b'i']).unwrap();
    while let Some((what, bytes)) = hear(&mut s) {
        if what == 0x88 {
            return;
        }
        s.write_all(&bytes).unwrap();
    }
}

#[test]
fn a_page_and_its_server_talk() {
    with(echo, |l, asked| {
        let (mouth, ear, stop) = (
            Arc::new(Mouth::default()),
            Ear::default(),
            Cancel::default(),
        );
        let heard = Arc::clone(&ear.0);
        std::thread::scope(|s| {
            let talk = s.spawn(|| {
                l.talk(
                    "ws://site.test/talk",
                    "chat, news",
                    &mouth,
                    Arc::new(ear),
                    &stop,
                )
            });
            let until = |n: usize| {
                let since = Instant::now();
                while heard.lock().unwrap().1.len() < n {
                    assert!(since.elapsed() < Duration::from_secs(10));
                    std::thread::sleep(Duration::from_millis(2));
                }
            };
            until(4);
            mouth.say(Kind::Text, true, b"hello", &stop);
            until(9);
            let long = vec![7; 300_000];
            mouth.say(Kind::Binary, true, &long, &stop);
            until(300_009);
            mouth.say(Kind::Close, true, &[], &stop);
            talk.join().unwrap().unwrap();
        });
        let (begun, said) = std::mem::take(&mut *heard.lock().unwrap());
        let begun = begun.unwrap();
        assert_eq!((begun.status, begun.headers.len()), (101, 1));
        assert_eq!(begun.headers[0].value, b"news");
        assert_eq!(said[..9], *b"\x81\x02hihello");
        assert_eq!(said.len(), 300_009);

        let req = asked.recv().unwrap();
        for line in [
            "Host: site.test",
            "Connection: Upgrade",
            "Upgrade: websocket",
            "Origin: http://site.test",
            "Cookie: a=1",
            "Sec-WebSocket-Version: 13",
            "Sec-WebSocket-Protocol: chat, news",
        ] {
            assert!(req.contains(&format!("\r\n{line}\r\n")), "{line}: {req}");
        }
        assert!(!req.contains("Referer"), "{req}");
        assert_eq!(l.script_cookies(), "a=1; t=1");
    });
}

#[test]
fn another_site_is_told_who_asks_and_a_policy_holds() {
    with(drop, |l, asked| {
        let talk = |url: &str| {
            let (mouth, ear) = (Arc::new(Mouth::default()), Arc::new(Ear::default()));
            l.talk(url, "news", &mouth, ear, &Cancel::default())
        };
        talk("ws://other.test/talk").unwrap();
        let req = asked.recv().unwrap();
        assert!(req.contains("\r\nOrigin: http://site.test\r\n"), "{req}");
        assert!(!req.contains("Cookie"), "{req}");

        let e = talk("ws://third.test/talk").unwrap_err();
        assert!(matches!(e, LoadError::Blocked { .. }), "{e:?}");
        assert!(talk("http://site.test/talk").is_err());
        // A server that knows nothing of it.
        assert!(talk("ws://site.test/").is_err());
        assert!(asked.recv().unwrap().starts_with("GET / "));
        assert!(asked.try_recv().is_err());
    });
}

#[test]
fn a_page_that_leaves_ends_it() {
    let wait: With = |mut s| assert!(hear(&mut s).is_none());
    with(wait, |l, _| {
        let (mouth, stop) = (Arc::new(Mouth::default()), Cancel::default());
        let since = Instant::now();
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(200));
                stop.cancel();
            });
            let e = l.talk(
                "ws://site.test/talk",
                "news",
                &mouth,
                Arc::new(Ear::default()),
                &stop,
            );
            assert!(e.is_err());
        });
        assert!(since.elapsed() < Duration::from_secs(5));
    });
}
