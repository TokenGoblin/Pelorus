//! Connection reuse, and what ends it: `px_net::transport`.
//!
//! The server here is a script. Each connection it accepts is numbered, and every
//! request it reads is answered by a function that sees both numbers, so a test says
//! which connection a request came in on and what happens to it afterwards.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use px_net::fetch::{FetchError, RequestSpec};
use px_net::http1::Http1Error;
use px_net::partition::{Origin, PartitionKey};
use px_net::psl::PublicSuffixList;
use px_net::transport::{Cancel, Connections};

#[path = "reader/mod.rs"]
mod reader;

/// What the server does after a request.
enum Then {
    /// Waits for the next request.
    Stay,
    /// Closes the connection.
    Close,
}

/// The same is so whether what comes is read here or in a process of its own
/// (`transport_apart.rs`).
fn kept() -> Connections {
    Connections::over(reader::wire(module_path!()))
}

struct Server {
    port: u16,
    /// `(connection, request line)` in the order requests arrived.
    seen: Arc<Mutex<Vec<(usize, String)>>>,
}

impl Server {
    fn seen(&self) -> Vec<(usize, String)> {
        self.seen.lock().unwrap().clone()
    }
    fn connections(&self) -> Vec<usize> {
        self.seen().into_iter().map(|(c, _)| c).collect()
    }
}

/// One request's head, or `None` when the client has gone.
fn head(s: &mut TcpStream) -> Option<String> {
    let mut raw = Vec::new();
    let mut byte = [0u8; 1];
    while !raw.ends_with(b"\r\n\r\n") {
        if s.read(&mut byte).ok()? == 0 {
            return None;
        }
        raw.push(byte[0]);
    }
    Some(String::from_utf8_lossy(&raw).into_owned())
}

/// `answer(connection, nth request on it, request line)`.
fn serve(
    answer: impl Fn(usize, usize, &str) -> (&'static [u8], Then) + Send + Sync + 'static,
) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (log, answer) = (Arc::clone(&seen), Arc::new(answer));
    std::thread::spawn(move || {
        for (c, stream) in listener.incoming().enumerate() {
            let Ok(mut s) = stream else { return };
            let (log, answer) = (Arc::clone(&log), Arc::clone(&answer));
            std::thread::spawn(move || {
                let mut n = 0;
                while let Some(h) = head(&mut s) {
                    let line = h.lines().next().unwrap_or("").to_string();
                    log.lock().unwrap().push((c, line.clone()));
                    let (bytes, then) = answer(c, n, &line);
                    if s.write_all(bytes).is_err() || matches!(then, Then::Close) {
                        return;
                    }
                    n += 1;
                }
            });
        }
    });
    Server { port, seen }
}

fn key(top: &str, port: u16) -> PartitionKey {
    let psl = PublicSuffixList::parse("test\n").unwrap();
    PartitionKey::new(&psl, top, Origin::new("http", "127.0.0.1", port).unwrap()).unwrap()
}

fn body(c: &Connections, k: &PartitionKey, spec: &RequestSpec) -> Result<Vec<u8>, FetchError> {
    c.request(k, spec, None).map(|r| r.body)
}

const OK: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
const CHUNKED: &[u8] = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nok\r\n0\r\n\r\n";

#[test]
fn requests_of_one_partition_share_a_connection() {
    let s = serve(|_, n, _| (if n % 2 == 0 { OK } else { CHUNKED }, Then::Stay));
    let c = kept();
    let k = key("a.test", s.port);
    for _ in 0..4 {
        assert_eq!(body(&c, &k, &RequestSpec::get("/")).unwrap(), b"ok");
    }
    assert_eq!(s.connections(), [0, 0, 0, 0]);
    assert_eq!(c.idle(), 1);
    // The same server from another site: a connection of its own.
    let other = key("b.test", s.port);
    body(&c, &other, &RequestSpec::get("/")).unwrap();
    assert_eq!(s.connections(), [0, 0, 0, 0, 1]);
    // Clearing a site closes its connections.
    c.forget(&k);
    assert_eq!(c.idle(), 1);
    body(&c, &k, &RequestSpec::get("/")).unwrap();
    assert_eq!(s.connections().last(), Some(&2));
}

#[test]
fn one_shot_connections_say_so_and_are_not_kept() {
    let s = serve(|_, _, _| (OK, Then::Stay));
    let c = kept().one_shot();
    let k = key("a.test", s.port);
    for _ in 0..2 {
        body(&c, &k, &RequestSpec::get("/")).unwrap();
    }
    assert_eq!(s.connections(), [0, 1]);
    assert_eq!(c.idle(), 0);
}

/// A connection that may hold anything but silence is not used again: the rest of a
/// response the browser stopped reading would be taken for the next one.
#[test]
fn a_connection_whose_next_byte_is_in_doubt_is_dropped() {
    for response in [
        &b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"[..],
        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: x, Close\r\n\r\nok",
        b"HTTP/1.0 200 OK\r\nContent-Length: 2\r\nConnection: keep-alive\r\n\r\nok",
        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nokHTTP/1.1 200 OK\r\n",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nok\r\n0\r\n\r\nmore",
        b"HTTP/1.1 204 No Content\r\n\r\nstray",
    ] {
        let s = serve(move |_, _, _| (response, Then::Stay));
        let c = kept();
        body(&c, &key("a.test", s.port), &RequestSpec::get("/")).unwrap();
        assert_eq!(c.idle(), 0, "{}", String::from_utf8_lossy(response));
    }
    // A body that runs until the connection closes leaves nothing to keep.
    let s = serve(|_, _, _| (b"HTTP/1.1 200 OK\r\n\r\nok", Then::Close));
    let c = kept();
    let got = body(&c, &key("a.test", s.port), &RequestSpec::get("/"));
    assert_eq!((got.unwrap(), c.idle()), (b"ok".to_vec(), 0));
}

#[test]
fn a_kept_connection_the_server_closed_is_replaced_once() {
    // The first connection answers once and closes without saying so.
    let s = serve(|c, _, _| (OK, if c == 0 { Then::Close } else { Then::Stay }));
    let c = kept();
    let k = key("a.test", s.port);
    assert_eq!(body(&c, &k, &RequestSpec::get("/one")).unwrap(), b"ok");
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(body(&c, &k, &RequestSpec::get("/two")).unwrap(), b"ok");
    let lines: Vec<String> = s.seen().into_iter().map(|(_, l)| l).collect();
    assert_eq!(lines, ["GET /one HTTP/1.1", "GET /two HTTP/1.1"]);

    // One that breaks off in the middle of an answer is a failure and is not asked
    // again: the server did get the request.
    let s = serve(|_, n, _| {
        if n == 0 {
            (OK, Then::Stay)
        } else {
            (
                b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nha",
                Then::Close,
            )
        }
    });
    let c = kept();
    let k = key("a.test", s.port);
    body(&c, &k, &RequestSpec::get("/")).unwrap();
    let e = body(&c, &k, &RequestSpec::get("/")).unwrap_err();
    assert!(
        matches!(e, FetchError::Protocol(Http1Error::Truncated)),
        "{e:?}"
    );
    assert_eq!(s.connections(), [0, 0]);
}

/// A `POST` a server may see twice is an order placed twice, so it never travels on
/// a connection that might turn out to be dead.
#[test]
fn a_post_always_opens_a_connection() {
    let s = serve(|_, _, _| (OK, Then::Stay));
    let c = kept();
    let k = key("a.test", s.port);
    body(&c, &k, &RequestSpec::get("/")).unwrap();
    let post = RequestSpec {
        method: "POST".to_string(),
        ..RequestSpec::get("/")
    };
    body(&c, &k, &post).unwrap();
    body(&c, &k, &RequestSpec::get("/")).unwrap();
    assert_eq!(s.connections()[..2], [0, 1]);
}

#[test]
fn interim_responses_are_read_past_and_head_has_no_body() {
    let s = serve(|_, _, line| {
        if line.starts_with("HEAD") {
            (
                b"HTTP/1.1 200 OK\r\nContent-Length: 500\r\n\r\n",
                Then::Stay,
            )
        } else {
            (
                b"HTTP/1.1 103 Early Hints\r\nLink: </a.css>\r\n\r\n\
                  HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok",
                Then::Stay,
            )
        }
    });
    let c = kept();
    let k = key("a.test", s.port);
    let head = RequestSpec {
        method: "HEAD".to_string(),
        ..RequestSpec::get("/")
    };
    assert_eq!(body(&c, &k, &head).unwrap(), b"");
    let r = c.request(&k, &RequestSpec::get("/"), None).unwrap();
    assert_eq!((r.head.status, r.body), (200, b"ok".to_vec()));
    assert_eq!(s.connections(), [0, 0]);

    // A server that only ever hints is not followed for ever.
    const HINTS: &[u8] = &{
        let hint = *b"HTTP/1.1 103 E\r\n\r\n";
        let mut all = [0u8; 18 * 20];
        let mut i = 0;
        while i < all.len() {
            all[i] = hint[i % 18];
            i += 1;
        }
        all
    };
    let s = serve(|_, _, _| (HINTS, Then::Stay));
    let e = body(&c, &key("a.test", s.port), &RequestSpec::get("/")).unwrap_err();
    assert!(
        matches!(e, FetchError::Protocol(Http1Error::TooLarge { .. })),
        "{e:?}"
    );
}

#[test]
fn stopping_ends_the_wait_for_a_silent_server() {
    let s = serve(|_, _, _| {
        (
            b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nha",
            Then::Stay,
        )
    });
    let cancel = Cancel::default();
    let spec = RequestSpec {
        cancel: cancel.clone(),
        ..RequestSpec::get("/")
    };
    let started = Instant::now();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        cancel.cancel();
    });
    let c = kept();
    let e = body(&c, &key("a.test", s.port), &spec).unwrap_err();
    assert!(matches!(e, FetchError::Cancelled), "{e:?}");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(c.idle(), 0);
}

/// ADR 115.
#[test]
fn a_page_is_whole_with_its_last_tag_however_long_it_was_said_to_be() {
    let get = |answer: &'static [u8]| {
        let s = serve(move |_, _, _| (answer, Then::Close));
        let c = kept();
        body(&c, &key("a.test", s.port), &RequestSpec::get("/"))
    };
    let whole = |kind: &str, end: &str| -> &'static [u8] {
        let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\n");
        let answer = format!("{head}Content-Length: 99\r\n\r\n<p>words{end}");
        Box::leak(answer.into_bytes().into_boxed_slice())
    };
    let got = get(whole("text/html; charset=utf-8", "</HTML>\r\n"));
    assert_eq!(got.unwrap(), b"<p>words</HTML>\r\n");
    for answer in [
        whole("text/html", "</htm"),
        whole("text/html", ""),
        whole("text/javascript", "</html>"),
    ] {
        assert!(matches!(
            get(answer),
            Err(FetchError::Protocol(Http1Error::Truncated))
        ));
    }
    // One that says two things is read as the standard has it, and nothing after it is.
    let both = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nTransfer-Encoding: chunked\r\n\r\n\
                 2\r\nok\r\n0\r\n\r\n";
    let s = serve(move |_, _, _| (both, Then::Stay));
    let c = kept();
    for _ in 0..2 {
        let got = body(&c, &key("a.test", s.port), &RequestSpec::get("/"));
        assert_eq!(got.unwrap(), b"ok");
    }
    assert_eq!((s.connections(), c.idle()), (vec![0, 1], 0));
}
