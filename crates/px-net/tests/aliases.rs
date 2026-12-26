//! A host of a site that is only another name for a company that follows people is not asked for
//! anything (ADR 133).
#![cfg(feature = "testing")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};

use px_net::browse::{LoadError, WebSession};

/// Answers everything with a small picture, or with a page at `/`. Returns the hosts asked for.
fn serve() -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = Arc::clone(&seen);
    std::thread::spawn(move || {
        for s in listener.incoming() {
            let mut s = s.unwrap();
            let mut buf = vec![0u8; 8192];
            let len = s.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..len]).to_ascii_lowercase();
            let host = req.split("\r\nhost: ").nth(1).unwrap_or("");
            let host = host.split("\r\n").next().unwrap_or("").to_string();
            log.lock().unwrap().push(host);
            let head = if req.starts_with("get / ") {
                "Set-Cookie: who=me; Domain=shop.example\r\nContent-Type: text/html"
            } else {
                "Content-Type: image/gif"
            };
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\n{head}\r\nContent-Length: 6\r\nConnection: close\r\n\r\nGIF89a"
            );
        }
    });
    (addr, seen)
}

fn names(host: &str) -> Vec<String> {
    let all: &[&str] = match host {
        "metrics.shop.example" => &["shop.example.sc.omtrdc.net", "edge.cdn.example"],
        "img.shop.example" => &["shop.example.edge.cdn.example"],
        "odd.shop.example" => &["no name at all"],
        _ => &[],
    };
    all.iter().map(|n| (*n).to_string()).collect()
}

#[test]
fn a_tracker_under_a_name_of_the_sites_own_is_not_asked() {
    let (addr, seen) = serve();
    let session = WebSession::new().unwrap();
    let mut loader = session.loader();
    loader.connect_to(addr);
    loader.tell_names(names);
    loader.navigate("http://www.shop.example/").unwrap();
    let got = |host: &str| match loader.image(&format!("http://{host}/a.gif")) {
        Err(LoadError::Tracker) => "kept away",
        Ok(_) => "loaded",
        Err(e) => panic!("{host}: {e:?}"),
    };
    assert_eq!(got("metrics.shop.example"), "kept away");
    assert_eq!(got("odd.shop.example"), "kept away");
    for fine in ["img.shop.example", "a.shop.example", "www.shop.example"] {
        assert_eq!(got(fine), "loaded", "{fine}");
    }
    let seen = seen.lock().unwrap();
    assert_eq!(
        *seen,
        [
            "www.shop.example",
            "img.shop.example",
            "a.shop.example",
            "www.shop.example"
        ]
    );
}

/// The reader may let a site have everything, and going there oneself is never stopped.
#[test]
fn what_the_reader_lets_through_is_let_through() {
    let (addr, _) = serve();
    let session = WebSession::new().unwrap();
    let mut loader = session.loader();
    loader.connect_to(addr);
    loader.tell_names(names);
    loader.navigate("http://metrics.shop.example/").unwrap();
    session.set_blocking(false);
    let mut loader = session.loader();
    loader.connect_to(addr);
    loader.tell_names(names);
    loader.navigate("http://www.shop.example/").unwrap();
    loader
        .image("http://metrics.shop.example/a.gif")
        .expect("nothing is kept away");
}
