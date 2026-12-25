//! ADR 088: many requests at once over one connection, against a server that speaks HTTP/2,
//! read in the process that reads for the window.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use px_broker::net::NetProcess;
use px_ipc::gpu::Bounded;
use px_ipc::net::ToNet;
use px_ipc::page::Raw;
use px_net::fetch::{FetchError, RequestSpec, Response};
use px_net::hpack::{Decoder, Encoder};
use px_net::partition::{Origin, PartitionKey};
use px_net::psl::PublicSuffixList;
use px_net::transport::Connections;
use px_shell::reader::Reader;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};

mod reader;
use reader::{can_sandbox, program};

const PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
/// How long the largest answer is.
const LARGE: usize = 5_000_000;

fn file(name: &str) -> Vec<u8> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/net/tls");
    std::fs::read(dir.join(name)).unwrap()
}

/// What the server does that not every server does.
#[derive(Clone, Copy, PartialEq)]
enum Odd {
    Nothing,
    /// It speaks HTTP/1.1 alone.
    Old,
    /// It takes one request on each connection and says so afterwards.
    OneEach,
    /// It hangs up when it is asked something the second time, and says nothing.
    HangsUp,
}

struct Server {
    port: u16,
    /// How many connections it had.
    had: Arc<AtomicUsize>,
}

fn serve(odd: Odd) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let had = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&had);
    let key = PrivateKeyDer::try_from(file("server.key.der")).unwrap();
    let cert = CertificateDer::from(file("server.der"));
    let config = ServerConfig::builder().with_no_client_auth();
    let mut config = config.with_single_cert(vec![cert], key).unwrap();
    config.alpn_protocols = match odd {
        Odd::Old => vec![b"http/1.1".to_vec()],
        _ => vec![b"h2".to_vec(), b"http/1.1".to_vec()],
    };
    let config = Arc::new(config);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            count.fetch_add(1, Ordering::SeqCst);
            let (stream, config) = (stream.unwrap(), Arc::clone(&config));
            std::thread::spawn(move || {
                let tls = ServerConnection::new(config).unwrap();
                let mut line = Line {
                    tls: StreamOwned::new(tls, stream),
                    odd,
                    decoder: Decoder::default(),
                    encoder: Encoder::default(),
                    open: BTreeMap::new(),
                    together: Vec::new(),
                    room: 65_535,
                    asked: 0,
                };
                // It is over when the other side is.
                let _ = line.run();
            });
        }
    });
    Server { port, had }
}

/// One connection.
struct Line {
    tls: StreamOwned<ServerConnection, TcpStream>,
    odd: Odd,
    decoder: Decoder,
    encoder: Encoder,
    /// What is still to be sent on each, and how much may be.
    open: BTreeMap<u32, (usize, i64)>,
    together: Vec<u32>,
    room: i64,
    asked: usize,
}

impl Line {
    fn frame(&mut self, kind: u8, flags: u8, id: u32, payload: &[u8]) -> std::io::Result<()> {
        let mut out = (payload.len() as u32).to_be_bytes()[1..].to_vec();
        out.extend([kind, flags]);
        out.extend(id.to_be_bytes());
        out.extend(payload);
        self.tls.write_all(&out)?;
        self.tls.flush()
    }

    fn head(&mut self, id: u32, len: usize) -> std::io::Result<()> {
        let len = len.to_string();
        let fields = [
            (":status", "200"),
            ("content-type", "text/plain"),
            ("content-length", len.as_str()),
        ];
        let block = self.encoder.write(fields.into_iter());
        self.frame(1, 4, id, &block)
    }

    fn say(&mut self, id: u32, text: &str) -> std::io::Result<()> {
        self.head(id, text.len())?;
        self.frame(0, 1, id, text.as_bytes())
    }

    /// As much of the large ones as the other side takes.
    fn go_on(&mut self) -> std::io::Result<()> {
        loop {
            let mut next = None;
            for (id, (left, room)) in &mut self.open {
                let now = (*room).min(self.room).min(16_384).min(*left as i64);
                if now > 0 {
                    *left -= now as usize;
                    *room -= now;
                    self.room -= now;
                    next = Some((*id, now as usize, *left == 0));
                    break;
                }
            }
            let Some((id, now, last)) = next else {
                return Ok(());
            };
            self.frame(0, u8::from(last), id, &vec![b'x'; now])?;
            if last {
                self.open.remove(&id);
            }
        }
    }

    fn run(&mut self) -> std::io::Result<()> {
        let mut hello = [0; 24];
        self.tls.read_exact(&mut hello)?;
        if hello != PREFACE {
            // One that hangs up without a word to TLS, as many do.
            for (path, kind) in [("/page", "text/html"), ("/script", "text/javascript")] {
                if hello[4..].starts_with(path.as_bytes()) {
                    let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\n\r\nwords");
                    self.tls.write_all(head.as_bytes())?;
                    return self.tls.flush();
                }
            }
            // HTTP/1.1, of which it knows one word.
            self.tls.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nold",
            )?;
            self.tls.conn.send_close_notify();
            return self.tls.flush();
        }
        self.frame(4, 0, 0, &[])?;
        let mut paths = BTreeMap::new();
        let mut uploads: BTreeMap<u32, usize> = BTreeMap::new();
        let mut initial = 65_535;
        loop {
            let mut head = [0; 9];
            self.tls.read_exact(&mut head)?;
            let len = u32::from_be_bytes([0, head[0], head[1], head[2]]) as usize;
            let (kind, flags) = (head[3], head[4]);
            let id = u32::from_be_bytes([head[5], head[6], head[7], head[8]]);
            let mut payload = vec![0; len];
            self.tls.read_exact(&mut payload)?;
            let whole = match kind {
                0 => {
                    *uploads.entry(id).or_default() += len;
                    for id in [0, id] {
                        self.frame(8, 0, id, &(len.max(1) as u32).to_be_bytes())?;
                    }
                    flags & 1 != 0
                }
                1 => {
                    let fields = self.decoder.read(&payload, 1 << 16).unwrap();
                    let path = fields.into_iter().find(|(n, _)| n == ":path").unwrap().1;
                    paths.insert(id, path);
                    flags & 1 != 0
                }
                4 if flags & 1 == 0 => {
                    for s in payload.chunks(6).filter(|s| s[..2] == [0, 4]) {
                        initial = i64::from(u32::from_be_bytes([s[2], s[3], s[4], s[5]]));
                    }
                    self.frame(4, 1, 0, &[])?;
                    false
                }
                8 => {
                    let more = i64::from(u32::from_be_bytes(payload[..4].try_into().unwrap()));
                    if id == 0 {
                        self.room += more;
                    } else if let Some((_, room)) = self.open.get_mut(&id) {
                        *room += more;
                    }
                    self.go_on()?;
                    false
                }
                _ => false,
            };
            if !whole {
                continue;
            }
            self.asked += 1;
            if self.odd == Odd::HangsUp && self.asked > 1 {
                return self.tls.sock.shutdown(Shutdown::Both);
            }
            match paths[&id].as_str() {
                "/large" => {
                    self.head(id, LARGE)?;
                    self.open.insert(id, (LARGE, initial));
                    self.go_on()?;
                }
                // Nobody has an answer until all have asked.
                "/together" => {
                    self.together.push(id);
                    if self.together.len() == 10 {
                        for id in std::mem::take(&mut self.together) {
                            self.say(id, "all of us")?;
                        }
                    }
                }
                "/never" => {}
                _ => {
                    let got = uploads.remove(&id).unwrap_or(0);
                    self.say(id, &format!("{got} bytes"))?;
                }
            }
            if self.odd == Odd::OneEach {
                self.frame(7, 0, 0, &[id.to_be_bytes(), [0; 4]].concat())?;
            }
        }
    }
}

/// One that trusts the authority of the tests and nobody else.
fn connections() -> Arc<Connections> {
    let roots = || {
        vec![ToNet::Roots {
            ders: Bounded::truncated(vec![Raw::new(file("ca.der")).unwrap()]),
            built_in: false,
            last: true,
        }]
    };
    let reader: Reader = NetProcess::new(program(), Box::new(roots)).into();
    Arc::new(Connections::over(Arc::new(reader)))
}

fn key(top: &str, port: u16) -> PartitionKey {
    let psl = PublicSuffixList::parse("test\n").unwrap();
    let origin = Origin::new("https", "localhost", port).unwrap();
    PartitionKey::new(&psl, top, origin).unwrap()
}

fn ask(c: &Connections, port: u16, spec: &RequestSpec) -> Result<Response, FetchError> {
    c.request(&key("a.test", port), spec, None)
}

fn get(c: &Connections, port: u16, path: &str) -> Vec<u8> {
    ask(c, port, &RequestSpec::get(path)).unwrap().body
}

fn post(len: usize) -> RequestSpec {
    let mut spec = RequestSpec::get("/upload");
    spec.method = "POST".to_string();
    spec.body = vec![7; len];
    spec
}

#[test]
fn sandbox_reader_many_go_over_one_connection_at_once() {
    if !can_sandbox() {
        return;
    }
    let server = serve(Odd::Nothing);
    let c = connections();
    std::thread::scope(|s| {
        for path in ["/together"; 10].into_iter().chain(["/large"; 3]) {
            let c = &c;
            s.spawn(move || match path {
                "/large" => assert_eq!(get(c, server.port, path).len(), LARGE),
                _ => assert_eq!(get(c, server.port, path), b"all of us"),
            });
        }
        let c = &c;
        s.spawn(move || {
            let body = ask(c, server.port, &post(300_000)).unwrap().body;
            assert_eq!(body, b"300000 bytes");
        });
    });
    assert_eq!((server.had.load(Ordering::SeqCst), c.shared()), (1, 1));
    assert_eq!(c.idle(), 0);
    assert!(c.takes_many(&key("a.test", server.port)));

    // Another site has a connection of its own to the same server, and does not hear that
    // there was one.
    let theirs = key("b.test", server.port);
    assert!(!c.takes_many(&theirs));
    c.request(&theirs, &RequestSpec::get("/"), None).unwrap();
    assert_eq!((server.had.load(Ordering::SeqCst), c.shared()), (2, 2));
    c.forget(&theirs);
    assert_eq!(c.shared(), 1);
}

#[test]
fn sandbox_reader_one_that_is_given_up_leaves_the_others_alone() {
    if !can_sandbox() {
        return;
    }
    let server = serve(Odd::Nothing);
    let c = connections();
    assert_eq!(get(&c, server.port, "/"), b"0 bytes");
    let spec = RequestSpec::get("/never");
    let cancel = spec.cancel.clone();
    std::thread::scope(|s| {
        let gone = s.spawn(|| ask(&c, server.port, &spec));
        std::thread::sleep(Duration::from_millis(100));
        cancel.cancel();
        assert!(matches!(gone.join().unwrap(), Err(FetchError::Cancelled)));
    });
    assert_eq!(get(&c, server.port, "/large").len(), LARGE);
    assert_eq!(server.had.load(Ordering::SeqCst), 1);
}

#[test]
fn sandbox_reader_one_that_takes_one_at_a_time_is_spoken_to_so() {
    if !can_sandbox() {
        return;
    }
    let server = serve(Odd::Old);
    let c = connections();
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| assert_eq!(get(&c, server.port, "/"), b"old"));
        }
    });
    // The connection that found it out was used for the first of them.
    assert_eq!((server.had.load(Ordering::SeqCst), c.shared()), (4, 0));
    // ADR 115: what is looked at may end so, and what runs may not.
    assert_eq!(get(&c, server.port, "/page"), b"words");
    assert!(ask(&c, server.port, &RequestSpec::get("/script")).is_err());
}

#[test]
fn sandbox_reader_a_connection_that_is_going_or_gone_is_not_the_end() {
    if !can_sandbox() {
        return;
    }
    let server = serve(Odd::OneEach);
    let c = connections();
    for _ in 0..3 {
        assert_eq!(ask(&c, server.port, &post(3)).unwrap().body, b"3 bytes");
    }
    assert!(server.had.load(Ordering::SeqCst) >= 3);

    // It was dead, and nobody knew. What a server may see twice is asked again.
    let server = serve(Odd::HangsUp);
    for _ in 0..3 {
        assert_eq!(get(&c, server.port, "/"), b"0 bytes");
    }
    assert_eq!(server.had.load(Ordering::SeqCst), 3);
    // What it may not is not.
    let e = ask(&c, server.port, &post(3)).unwrap_err();
    assert!(!matches!(e, FetchError::Untouched), "{e:?}");
    assert_eq!(server.had.load(Ordering::SeqCst), 3);
}
