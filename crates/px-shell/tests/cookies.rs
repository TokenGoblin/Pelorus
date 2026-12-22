#![cfg(feature = "testing")]

//! What a site finds of itself in the next window: a local server that signs people in,
//! and one that is reached by its address.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use px_shell::web::Net;

/// The path and the `Cookie` header of every request so far.
type Seen = Arc<Mutex<Vec<(String, String)>>>;

/// Serve `/in` (which sets cookies and sends the visitor on) and anything else (a page),
/// noting the path and `Cookie` header of every request.
fn serve() -> (SocketAddr, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { return };
            let mut buf = vec![0u8; 8192];
            let n = s.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let path = req.split(' ').nth(1).unwrap_or("/").to_string();
            let cookie = req
                .lines()
                .find_map(|l| l.strip_prefix("Cookie: "))
                .unwrap_or("")
                .to_string();
            log.lock().unwrap().push((path.clone(), cookie));
            let answer = if path == "/in" {
                "HTTP/1.1 302 Found\r\nLocation: http://www.site.test/home\r\n\
                 Set-Cookie: sid=1; Domain=site.test; Max-Age=3600\r\n\
                 Set-Cookie: tmp=1; Domain=site.test\r\n\
                 Content-Length: 0\r\nConnection: close\r\n\r\n"
            } else {
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 14\r\n\
                 Set-Cookie: seen=1; Max-Age=3600\r\n\
                 Connection: close\r\n\r\n<title>x</title>"
            };
            let _ = s.write_all(answer.as_bytes());
        }
    });
    (addr, seen)
}

fn window(addr: SocketAddr, profile: Option<&Path>) -> Net {
    let mut net = Net::default();
    net.connect_to = Some(addr);
    match profile {
        Some(p) => net.with_profile(p.to_path_buf()),
        None => net,
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("px-shell-cookies-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn signing_in_on_one_host_lasts_on_the_next_and_in_the_next_window() {
    let (addr, seen) = serve();
    let dir = temp_dir("sign-in");
    let said = |i: usize| seen.lock().unwrap()[i].clone();
    let first = window(addr, Some(&dir));
    assert!(!first.load("http://login.site.test/in").failed);
    assert_eq!(said(0), ("/in".into(), String::new()));
    assert_eq!(said(1), ("/home".into(), "sid=1; tmp=1".into()));

    // A second window at the same time has no profile, and does no harm to it.
    let beside = window(addr, Some(&dir));
    beside.load("http://www.site.test/beside");
    assert_eq!(said(2).1, "");
    drop(beside);
    drop(first);

    let next = window(addr, Some(&dir));
    next.load("http://www.site.test/again");
    let mut kept: Vec<String> = said(3).1.split("; ").map(str::to_string).collect();
    kept.sort_unstable();
    assert_eq!(kept, ["seen=1", "sid=1"], "all but the session's own");
    drop(next);

    let private = window(addr, None);
    private.load("http://www.site.test/private");
    assert_eq!(said(4).1, "");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_machine_on_the_network_opens_by_its_address() {
    let (addr, seen) = serve();
    let net = window(addr, None);
    for (i, host) in ["192.168.1.20", "localhost", "nas", "[fe80::1]"]
        .iter()
        .enumerate()
    {
        assert!(!net.load(&format!("http://{host}:8123/")).failed, "{host}");
        net.load(&format!("http://{host}/"));
        // Its own cookie, on another port too, and none of the others'.
        assert_eq!(seen.lock().unwrap()[2 * i + 1].1, "seen=1", "{host}");
    }
}
