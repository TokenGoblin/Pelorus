#![cfg(feature = "testing")]

//! What a site finds of itself in the next window: a local server that signs people in,
//! and one that is reached by its address.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use px_shell::Target;
use px_shell::web::Net;
use px_ui::input::AppRequest;
use px_ui::settings::Setting;

mod common;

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
    first.set_remember_sites(true).unwrap();
    assert!(!first.load("http://login.site.test/in").unwrap().failed);
    assert_eq!(said(0), ("/in".into(), String::new()));
    assert_eq!(said(1), ("/home".into(), "sid=1; tmp=1".into()));

    first.used("http://www.site.test/home");
    first.finish();

    // A second window at the same time has no profile, and does no harm to it.
    let beside = window(addr, Some(&dir));
    let _ = beside.load("http://www.site.test/beside");
    assert_eq!(beside.settings(), Err(px_brand::ui::SETTINGS_ELSEWHERE));
    assert!(beside.set_remember_sites(true).is_err());
    assert_eq!(said(2).1, "");
    drop(beside);
    drop(first);

    let next = window(addr, Some(&dir));
    let _ = next.load("http://www.site.test/again");
    let mut kept: Vec<String> = said(3).1.split("; ").map(str::to_string).collect();
    kept.sort_unstable();
    assert_eq!(kept, ["seen=1", "sid=1"], "all but the session's own");
    drop(next);

    let private = window(addr, None);
    let _ = private.load("http://www.site.test/private");
    assert_eq!(said(4).1, "");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn until_it_is_turned_on_nothing_outlives_the_window_and_nothing_is_written() {
    let (addr, seen) = serve();
    let dir = temp_dir("off");
    let last = || seen.lock().unwrap().last().unwrap().1.clone();
    let net = window(addr, Some(&dir));
    assert!(!net.settings().unwrap().remember_sites);
    // Signing in on one of a site's hosts holds on the next while the window is open, and
    // nobody else hears of it.
    let _ = net.load("http://login.site.test/in");
    assert_eq!(last(), "sid=1; tmp=1");
    let _ = net.load("http://www.site.test/again");
    assert_eq!(last(), "sid=1; tmp=1; seen=1");
    let _ = net.load("http://www.other.test/");
    assert_eq!(last(), "");
    net.finish();
    drop(net);
    let net = window(addr, Some(&dir));
    let _ = net.load("http://www.site.test/forgotten");
    assert_eq!(last(), "", "with the window it is all gone");
    let _ = net.load("http://login.site.test/in");
    net.finish();
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);

    // On: what is here is remembered too.
    net.set_remember_sites(true).unwrap();
    let _ = net.load("http://www.site.test/shared");
    assert_eq!(last(), "seen=1; sid=1; tmp=1");
    drop(net);
    let net = window(addr, Some(&dir));
    let _ = net.load("http://www.site.test/kept");
    assert_eq!(last(), "sid=1; seen=1");

    // Off: forgotten at once, here and on the disk.
    net.set_remember_sites(false).unwrap();
    let _ = net.load("http://www.site.test/forgotten");
    assert_eq!(last(), "");
    net.finish();
    let mut left: Vec<_> = std::fs::read_dir(dir.join(px_brand::CONFIG_DIR))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    left.retain(|n| n != "lock");
    assert!(left.is_empty(), "{left:?}");
    drop(net);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// What only sends the reader on, or is only looked at, is as if they had never been there. What
/// they do something on is remembered, and stays so without it.
#[test]
fn only_sites_that_the_reader_does_something_on_are_remembered() {
    let (addr, seen) = serve();
    let dir = temp_dir("bounce");
    let last = || seen.lock().unwrap().last().unwrap().1.clone();
    let window = |url: &str| common::window(window(addr, Some(&dir)), &[Target::web(url)]);
    // By way of one that counts who comes along, to a page.
    let (mut s, _) = window("http://count.test/in");
    let remember = Setting::RememberSites;
    s.apply(AppRequest::Set {
        setting: remember,
        on: true,
    });
    s.apply(AppRequest::Reload);
    common::settle(&mut s);
    assert_eq!(last(), "seen=1");
    common::press(&mut s, 9, 9);
    s.apply(AppRequest::Navigate("http://looked.test/".into()));
    common::settle(&mut s);
    s.close();
    common::close(s, &dir);
    for (url, kept) in [
        ("http://www.count.test/", ""),
        ("http://looked.test/", ""),
        ("http://www.site.test/", "seen=1"),
        // Nothing was done on it this time.
        ("http://www.site.test/", "seen=1"),
    ] {
        let (mut s, _) = window(url);
        common::settle(&mut s);
        assert_eq!(last(), kept, "{url}");
        s.close();
        common::close(s, &dir);
    }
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
        assert!(
            !net.load(&format!("http://{host}:8123/")).unwrap().failed,
            "{host}"
        );
        let _ = net.load(&format!("http://{host}/"));
        let _ = net.load(&format!("http://{host}/"));
        // Its own cookie, on every port (RFC 6265bis 8.5), and none of the others'.
        let said = |n: usize| seen.lock().unwrap()[3 * i + n].1.clone();
        assert_eq!(said(0), "", "{host}");
        assert_eq!(
            (said(1), said(2)),
            ("seen=1".into(), "seen=1".into()),
            "{host}"
        );
    }
}
