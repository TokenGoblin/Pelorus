//! ADR 064: what servers write is read in a process that has nothing but the pipe it is
//! given it through.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use px_broker::net::NetProcess;
use px_ipc::gpu::Bounded;
use px_ipc::net::ToNet;
use px_ipc::page::Raw;
use px_net::apart;
use px_net::fetch::{FetchError, RequestSpec, Response};
use px_net::partition::{Origin, PartitionKey};
use px_net::psl::PublicSuffixList;
use px_net::transport::Connections;
use px_shell::reader::{Computer, Reader};
use px_shell::web::Net;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};

mod reader;
use reader::{can_sandbox, program};

const PAGE: &[u8] = b"<!doctype html><title>Read</title>elsewhere";

/// A server that says `PAGE` to every request, over TLS or not, and how many connections
/// it had.
fn serve(tls: bool) -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let had = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&had);
    let config = tls.then(|| {
        let key = PrivateKeyDer::try_from(file("server.key.der")).unwrap();
        let cert = CertificateDer::from(file("server.der"));
        let config = ServerConfig::builder().with_no_client_auth();
        Arc::new(config.with_single_cert(vec![cert], key).unwrap())
    });
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            count.fetch_add(1, Ordering::SeqCst);
            let (stream, config) = (stream.unwrap(), config.clone());
            std::thread::spawn(move || match config {
                Some(c) => answer(StreamOwned::new(ServerConnection::new(c).unwrap(), stream)),
                None => answer(stream),
            });
        }
    });
    (port, had)
}

fn answer(mut s: impl Read + Write) {
    let mut got = Vec::new();
    let mut buffer = [0u8; 1024];
    while let Ok(n) = s.read(&mut buffer) {
        if n == 0 {
            return;
        }
        got.extend_from_slice(&buffer[..n]);
        // The start of a TLS handshake, which it does not speak.
        if got[0] == 0x16 {
            return;
        }
        if got.ends_with(b"\r\n\r\n") {
            got.clear();
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\r\n",
                PAGE.len()
            );
            if s.write_all(&[head.as_bytes(), PAGE].concat()).is_err() || s.flush().is_err() {
                return;
            }
        }
    }
}

fn file(name: &str) -> Vec<u8> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/net/tls");
    std::fs::read(dir.join(name)).unwrap()
}

/// One that trusts the authority of the tests and nobody else.
fn trusting() -> Reader {
    let roots = || {
        vec![ToNet::Roots {
            ders: Bounded::truncated(vec![Raw::new(file("ca.der")).unwrap()]),
            built_in: false,
            last: true,
        }]
    };
    NetProcess::new(program(), Box::new(roots)).into()
}

fn get(c: &Connections, scheme: &str, host: &str, port: u16) -> Result<Response, FetchError> {
    let psl = PublicSuffixList::parse("test\n").unwrap();
    let origin = Origin::new(scheme, host, port).unwrap();
    let key = PartitionKey::new(&psl, "a.test", origin).unwrap();
    c.request(&key, &RequestSpec::get("/"), None)
}

#[test]
fn sandbox_reader_it_reads_tls_and_refuses_whoever_is_not_who_they_say() {
    if !can_sandbox() {
        return;
    }
    let (port, had) = serve(true);
    let c = Connections::over(Arc::new(trusting()));
    for _ in 0..3 {
        assert_eq!(get(&c, "https", "localhost", port).unwrap().body, PAGE);
    }
    // One connection, kept and used again.
    assert_eq!((had.load(Ordering::SeqCst), c.idle()), (1, 1));

    // An authority that this computer does not know. The certificates are its own here.
    let c = Connections::over(Arc::new(Reader::of(program())));
    let e = get(&c, "https", "localhost", port).unwrap_err();
    assert!(matches!(e, FetchError::Tls(_)), "{e:?}");
    // One that does not speak TLS is not spoken to without.
    let (plain, _) = serve(false);
    let c = Connections::over(Arc::new(trusting()));
    let e = get(&c, "https", "localhost", plain).unwrap_err();
    assert!(!matches!(e, FetchError::Connect(_)), "{e:?}");
}

/// A computer that has not shown all that it trusts is asked, and what it says then holds from
/// the next connection on. What the server showed is asked about and never believed.
#[test]
fn sandbox_reader_a_computer_that_trusts_more_than_it_showed_is_asked() {
    if !can_sandbox() {
        return;
    }
    static ASKED: AtomicUsize = AtomicUsize::new(0);
    static IN_VAIN: AtomicUsize = AtomicUsize::new(0);
    let ask = |chain: &[Vec<u8>]| {
        assert_eq!(chain, [file("server.der")]);
        ASKED.fetch_add(1, Ordering::SeqCst);
    };
    let trusted = || {
        let mut all = apart::trusted();
        if ASKED.load(Ordering::SeqCst) > 0 {
            all.ders.push(file("ca.der"));
        }
        all
    };
    let (port, had) = serve(true);
    let computer = Computer { trusted, ask };
    let reader = Arc::new(Reader::on(program(), computer));
    let c = Connections::over(Arc::clone(&reader) as Arc<_>);
    assert_eq!(get(&c, "https", "localhost", port).unwrap().body, PAGE);
    assert_eq!(ASKED.load(Ordering::SeqCst), 1);
    assert_eq!(had.load(Ordering::SeqCst), 2);
    // Another site, with the same process, which knows now.
    let c = Connections::over(Arc::clone(&reader) as Arc<_>);
    assert_eq!(get(&c, "https", "localhost", port).unwrap().body, PAGE);
    assert_eq!(ASKED.load(Ordering::SeqCst), 1);
    assert_eq!(had.load(Ordering::SeqCst), 3);

    // One that does not know it either, and is asked once.
    let ask = |_: &[Vec<u8>]| {
        IN_VAIN.fetch_add(1, Ordering::SeqCst);
    };
    let trusted = apart::trusted;
    let (port, had) = serve(true);
    let c = Connections::over(Arc::new(Reader::on(program(), Computer { trusted, ask })));
    for _ in 0..2 {
        let e = get(&c, "https", "localhost", port).unwrap_err();
        assert!(e.to_string().ends_with("UnknownIssuer"), "{e}");
    }
    assert_eq!(IN_VAIN.load(Ordering::SeqCst), 1);
    assert_eq!(had.load(Ordering::SeqCst), 2);
}

#[test]
fn sandbox_reader_a_page_comes_through_it() {
    if !can_sandbox() {
        return;
    }
    let (port, _) = serve(false);
    let reader = Arc::new(Reader::of(program()));
    let net = Net::over(Arc::clone(&reader) as Arc<_>);
    let url = format!("http://localhost:{port}/");
    let page = net.load(&url).unwrap();
    assert!(!page.failed);
    assert_eq!(page.body, PAGE);

    // It ends with a page's work half done, and the next page has another.
    let first = reader.process_id().unwrap();
    end(first);
    let page = net.load(&url).unwrap();
    assert!(!page.failed);
    assert_ne!(reader.process_id(), Some(first));
}

/// End a process from outside, as a crash would.
fn end(id: u32) {
    let done = if cfg!(windows) {
        std::process::Command::new("taskkill")
            .args(["/F", "/PID", &id.to_string()])
            .output()
    } else {
        std::process::Command::new("kill")
            .args(["-9", &id.to_string()])
            .output()
    };
    assert!(done.unwrap().status.success());
}

#[test]
#[cfg(target_os = "linux")]
fn sandbox_reader_it_has_a_pipe_each_way_and_nothing_else() {
    if !can_sandbox() {
        return;
    }
    let (port, _) = serve(true);
    let reader = Arc::new(trusting());
    let c = Connections::over(Arc::clone(&reader) as Arc<_>);
    get(&c, "https", "localhost", port).unwrap();
    let id = reader.process_id().unwrap();
    let status = std::fs::read_to_string(format!("/proc/{id}/status")).unwrap();
    let says = |name: &str| {
        let line = status.lines().find(|l| l.starts_with(name)).unwrap();
        line[name.len()..].trim().to_string()
    };
    assert_eq!(
        (says("Seccomp:"), says("NoNewPrivs:")),
        ("2".into(), "1".into())
    );
    assert_eq!(says("Threads:"), "1");
    // With a connection open, so if it had one it would be here.
    assert_eq!(c.idle(), 1);
    let all = open_in(id);
    assert!(all.is_empty() || all.len() >= 2, "{all:?}");
    for (fd, what) in all {
        // Its standard error is the window's.
        assert!(what.starts_with("pipe:") || fd == "2", "{what} is open");
    }
}

/// What a process has open: each number, and what it stands for. Only an administrator may
/// look into one that reads for others (ADR 129), so where the test is none it asks to be, and
/// where it may not be there is nothing to be told.
#[cfg(target_os = "linux")]
fn open_in(id: u32) -> Vec<(String, String)> {
    let at = format!("/proc/{id}/fd");
    match std::fs::read_dir(&at) {
        Ok(all) => {
            let one = |fd: std::io::Result<std::fs::DirEntry>| {
                let fd = fd.unwrap();
                let what = std::fs::read_link(fd.path()).unwrap();
                let name = fd.file_name().to_string_lossy().into_owned();
                (name, what.to_string_lossy().into_owned())
            };
            all.map(one).collect()
        }
        Err(e) => {
            assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied);
            let asked = std::process::Command::new("sudo")
                .args(["-n", "find", &at, "-type", "l", "-printf", "%f %l\n"])
                .output();
            let Some(out) = asked.ok().filter(|o| o.status.success()) else {
                println!("nobody here may look into it");
                return Vec::new();
            };
            let text = String::from_utf8(out.stdout).unwrap();
            let pair = |l: &str| l.split_once(' ').map(|(a, b)| (a.into(), b.into()));
            text.lines().filter_map(pair).collect()
        }
    }
}

#[test]
fn sandbox_reader_nothing_is_read_here_when_it_cannot_be_read_there() {
    let (port, _) = serve(false);
    let gone = Reader::of(program().with_file_name("no-such-program"));
    let c = Connections::over(Arc::new(gone));
    match get(&c, "http", "localhost", port) {
        Err(FetchError::Reader(why)) => assert_eq!(why, px_brand::ui::NO_READER),
        other => panic!("{other:?}"),
    }
}
