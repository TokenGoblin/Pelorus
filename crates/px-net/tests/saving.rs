//! Answers that are saved: who is asked and what they are told, and that a body goes to
//! where it is to go as it arrives and is never taken for whole when it is not.
#![cfg(feature = "testing")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use px_net::browse::{Ask, Document, LoadError, WebSession};
use px_net::fetch::FetchError;
use px_net::http1::MAX_BODY_BYTES;
use px_net::save::{Answer, Taker};

#[path = "reader/mod.rs"]
mod reader;

/// Send `head` and `body`, `times` times, to everyone who asks for anything but `/to`,
/// which is told to go to `/file`.
fn serve(head: &'static str, body: Vec<u8>, times: usize) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { return };
            let mut got = [0u8; 4096];
            let n = s.read(&mut got).unwrap_or(0);
            if got[..n].starts_with(b"GET /to ") {
                let _ = s.write_all(b"HTTP/1.1 302 F\r\nLocation: /file\r\n\r\n");
                continue;
            }
            let _ = s.write_all(format!("HTTP/1.1 {head}\r\n\r\n").as_bytes());
            for _ in 0..times {
                if s.write_all(&body).is_err() {
                    break;
                }
            }
        }
    });
    addr
}

/// Takes what is to be saved, and keeps the start and the length of it.
#[derive(Default)]
struct Basket {
    told: Mutex<Vec<String>>,
    start: Mutex<Vec<u8>>,
    length: AtomicU64,
    /// Refuse to be written to.
    full: bool,
}

struct Sink(Arc<Basket>);

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.0.full {
            return Err(ErrorKind::StorageFull.into());
        }
        let mut start = self.0.start.lock().unwrap();
        let room = 64 - start.len();
        start.extend_from_slice(&buf[..buf.len().min(room)]);
        self.0.length.fetch_add(buf.len() as u64, Ordering::Relaxed);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct Take(Arc<Basket>);

impl Taker for Take {
    fn take(&self, a: &Answer<'_>) -> Option<Box<dyn Write + Send>> {
        self.0.told.lock().unwrap().push(format!(
            "{} {:?} {} {:?} {}",
            a.name, a.content_type, a.attachment, a.length, a.plaintext
        ));
        (a.attachment || a.content_type != Some("text/html"))
            .then(|| Box::new(Sink(Arc::clone(&self.0))) as Box<dyn Write + Send>)
    }
}

fn ask(addr: SocketAddr, path: &str, basket: &Arc<Basket>) -> Result<Document, LoadError> {
    let session = WebSession::over(reader::wire(module_path!())).unwrap();
    let mut loader = session.loader();
    loader.connect_to(addr);
    loader.navigate_to(&Ask {
        taker: Some(Arc::new(Take(Arc::clone(basket)))),
        ..Ask::for_url(&format!("http://site.test{path}"))
    })
}

fn told(b: &Basket) -> Vec<String> {
    b.told.lock().unwrap().clone()
}

#[test]
fn a_file_is_offered_with_its_name_and_a_page_is_shown() {
    let b = Arc::new(Basket::default());
    let addr = serve(
        "200 OK\r\nContent-Type: application/pdf\r\nContent-Length: 5\r\n\
         Content-Disposition: attachment; filename=\"../r\u{e9}sum\u{e9}.pdf\"",
        b"hello".to_vec(),
        1,
    );
    // Once, for the answer and not for the redirect to it.
    let doc = ask(addr, "/to", &b).unwrap();
    assert!(doc.taken && doc.body.is_empty() && doc.url.ends_with("/file"));
    assert_eq!(*b.start.lock().unwrap(), b"hello");
    assert_eq!(
        told(&b),
        ["r\u{e9}sum\u{e9}.pdf Some(\"application/pdf\") true Some(5) true"]
    );

    let b = Arc::new(Basket::default());
    let page = "200 OK\r\nContent-Type: text/html\r\nContent-Length: 1";
    let doc = ask(serve(page, b"x".to_vec(), 1), "/p", &b).unwrap();
    assert!(!doc.taken && doc.body == b"x" && told(&b).len() == 1);
}

/// `<a download>`: what a page of the same site is asked for so is a file, whatever it is.
#[test]
fn a_link_for_saving_saves_what_would_be_shown_and_only_from_its_own_site() {
    let head = "200 OK\r\nContent-Type: text/html\r\nContent-Length: 1";
    for (at, named, says) in [
        ("site.test", Some("../bill 7.html"), Some("bill 7.html")),
        ("site.test", Some(""), Some("file.html")),
        ("site.test", None, None),
        ("else.test", Some("bill.html"), None),
    ] {
        let b = Arc::new(Basket::default());
        let session = WebSession::over(reader::wire(module_path!())).unwrap();
        let mut loader = session.loader();
        loader.connect_to(serve(head, b"x".to_vec(), 1));
        let page = Ask::for_url("http://site.test/file");
        let page = loader.navigate_to(&page).unwrap();
        let doc = loader.navigate_to(&Ask {
            from: Some(Arc::clone(&page.source)),
            taker: Some(Arc::new(Take(Arc::clone(&b)))),
            named: named.map(str::to_owned),
            ..Ask::for_url(&format!("http://{at}/file"))
        });
        assert_eq!(doc.unwrap().taken, says.is_some(), "{at} {named:?}");
        let told = told(&b).remove(0);
        let name = told.split(" Some").next().unwrap();
        assert_eq!(says.unwrap_or(name), name, "{at} {named:?}");
    }
}

#[test]
fn an_error_is_a_page_to_read() {
    let b = Arc::new(Basket::default());
    let head = "404 Not Found\r\nContent-Type: application/pdf\r\nContent-Length: 1";
    let doc = ask(serve(head, b"x".to_vec(), 1), "/a.pdf", &b).unwrap();
    assert!(!doc.taken && told(&b).is_empty());
}

#[test]
fn a_file_can_be_longer_than_what_is_held() {
    let piece = 1 << 20;
    let times = MAX_BODY_BYTES / piece + 3;
    let whole = (piece * times) as u64;
    // 35 MiB, whichever way its end is told.
    let chunk = [b"100000\r\n".to_vec(), vec![7; piece], b"\r\n".to_vec()].concat();
    let kinds = [
        (
            "200 OK\r\nContent-Type: video/mp4\r\nContent-Length: 36700160",
            vec![7; piece],
        ),
        ("200 OK\r\nContent-Type: video/mp4", vec![7; piece]),
        (
            "200 OK\r\nContent-Type: video/mp4\r\nTransfer-Encoding: chunked",
            chunk,
        ),
    ];
    for (i, (head, body)) in kinds.into_iter().enumerate() {
        let b = Arc::new(Basket::default());
        let got = ask(serve(head, body, times), "/a", &b);
        assert_eq!(b.length.load(Ordering::Relaxed), whole, "{head}");
        // The chunked one never says that it is over, and so is not whole.
        assert_eq!(got.is_ok(), i != 2, "{head}");
    }
    // What is shown is still held, and still bounded.
    let b = Arc::new(Basket::default());
    let head = "200 OK\r\nContent-Type: text/html\r\nContent-Length: 36700160";
    assert!(matches!(
        ask(serve(head, vec![7; piece], times), "/a", &b),
        Err(LoadError::Network(FetchError::Protocol(_)))
    ));
}

#[test]
fn half_a_file_and_a_full_disk_are_errors() {
    let head = "200 OK\r\nContent-Type: video/mp4\r\nContent-Length: 9";
    let b = Arc::new(Basket::default());
    assert!(matches!(
        ask(serve(head, b"half".to_vec(), 1), "/a", &b),
        Err(LoadError::Network(FetchError::Protocol(_)))
    ));
    let b = Arc::new(Basket {
        full: true,
        ..Basket::default()
    });
    assert!(matches!(
        ask(serve(head, b"the whole".to_vec(), 1), "/a", &b),
        Err(LoadError::Network(FetchError::Save(_)))
    ));
}

#[test]
fn a_coding_is_undone_and_an_archive_is_left_alone() {
    // "hello" ten times.
    let gz = vec![
        0x1F, 0x8B, 8, 0, 0, 0, 0, 0, 0, 3, 0xCB, 0x48, 0xCD, 0xC9, 0xC9, 0xCF, 0x20, 0x85, 0, 0,
        0x1A, 0x1C, 0xB4, 0x8D, 50, 0, 0, 0,
    ];
    for (head, length) in [
        (
            "200 OK\r\nContent-Type: text/csv\r\nContent-Encoding: gzip",
            50,
        ),
        (
            "200 OK\r\nContent-Type: application/x-gzip\r\nContent-Encoding: x-gzip",
            gz.len() as u64,
        ),
    ] {
        let b = Arc::new(Basket::default());
        ask(serve(head, gz.clone(), 1), "/a.gz", &b).unwrap();
        assert_eq!(b.length.load(Ordering::Relaxed), length, "{head}");
    }
}

/// A server that sends "0123456789" and breaks off after each few bytes of it, and does what
/// `how` says when it is asked for the rest. It notes what it was asked for.
fn breaks_off(how: &'static str) -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    const WHOLE: &[u8] = b"0123456789";
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&asked);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { return };
            let mut got = [0u8; 4096];
            let n = s.read(&mut got).unwrap_or(0);
            let got = String::from_utf8_lossy(&got[..n]).into_owned();
            let says = |name: &str| {
                let line = got.lines().find_map(|l| l.strip_prefix(name));
                line.unwrap_or_default().to_owned()
            };
            let (range, mark) = (says("Range: bytes="), says("If-Range: "));
            let times = {
                let mut log = log.lock().unwrap();
                log.push(format!("{range} {mark} {}", says("Accept-Encoding: ")));
                log.len()
            };
            let from: usize = range.trim_end_matches('-').parse().unwrap_or(0);
            let mut head = match (from, how) {
                (0, _) => "200 OK\r\nContent-Length: 10".to_owned(),
                (_, "busy") if times == 2 => "503 Busy\r\nContent-Length: 0".to_owned(),
                (_, "another") => "200 OK\r\nContent-Length: 10".to_owned(),
                (_, "longer") => format!(
                    "206 P\r\nContent-Range: bytes {from}-10/11\r\nContent-Length: {}",
                    11 - from
                ),
                (_, "elsewhere") => "206 P\r\nContent-Range: bytes 1-9/10\r\n\
                     Content-Length: 9"
                    .to_owned(),
                _ => format!(
                    "206 P\r\nContent-Range: bytes {from}-9/10\r\nContent-Length: {}",
                    10 - from
                ),
            };
            head += match how {
                "weak" => "\r\nETag: W/\"a\"",
                "dated" => "\r\nLast-Modified: Fri, 25 Dec 2026 10:00:00 GMT",
                "never" => "\r\nETag: \"a\"\r\nAccept-Ranges: none",
                _ => "\r\nETag: \"a\"",
            };
            let end = (from + 4).min(10);
            let _ = write!(s, "HTTP/1.1 {head}\r\nContent-Type: a/b\r\n\r\n");
            let _ = s.write_all(&WHOLE[from..end]);
        }
    });
    (addr, asked)
}

/// What broke off is asked for from where it did, if the server can tell that it is the same.
#[test]
fn a_file_that_breaks_off_goes_on_where_it_did() {
    let own = "gzip, deflate, br";
    for (how, asks, comes) in [
        ("well", &["4- \"a\"", "8- \"a\""][..], true),
        ("busy", &["4- \"a\"", "4- \"a\"", "8- \"a\""], true),
        (
            "dated",
            &[
                "4- Fri, 25 Dec 2026 10:00:00 GMT",
                "8- Fri, 25 Dec 2026 10:00:00 GMT",
            ],
            true,
        ),
        ("another", &["4- \"a\""], false),
        ("longer", &["4- \"a\""], false),
        ("elsewhere", &["4- \"a\""], false),
        ("weak", &[], false),
        ("never", &[], false),
    ] {
        let b = Arc::new(Basket::default());
        let (addr, asked) = breaks_off(how);
        let got = ask(addr, "/a.bin", &b);
        let mut all = vec![format!("  {own}")];
        all.extend(asks.iter().map(|a| format!("{a} identity")));
        assert_eq!(*asked.lock().unwrap(), all, "{how}");
        let whole: &[u8] = if comes { b"0123456789" } else { b"0123" };
        assert_eq!(*b.start.lock().unwrap(), whole, "{how}");
        // Whoever takes it is asked once, and what is said in the end is why it broke off.
        assert_eq!(told(&b).len(), 1, "{how}");
        match got {
            Ok(doc) => assert!(comes && doc.taken, "{how}"),
            Err(LoadError::Network(FetchError::Protocol(_) | FetchError::Io(_))) => {
                assert!(!comes, "{how}");
            }
            Err(e) => panic!("{how}: {e:?}"),
        }
    }
}
