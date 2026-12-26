#![cfg(feature = "testing")]

//! What follows the reader is not loaded, unless the reader says otherwise (ADR 058).

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use px_shell::web::Net;
use px_shell::{Location, Shell, Target};
use px_ui::input::AppRequest;
use px_ui::settings::Setting;

mod common;

/// The host, path and `Referer` of every request so far.
type Seen = Arc<Mutex<Vec<(String, String, String)>>>;

const PAGE: &str = "<!doctype html><link rel=stylesheet href=//cdn.other.test/s.css>\
     <img src=/own.png><img src=//sb.scorecardresearch.com/p.gif?u=1><img src=/on.png>\
     <a href=//www.next.test/?id=1&amp;fbclid=x>next</a>";

fn serve() -> (SocketAddr, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Seen::default();
    let log = Arc::clone(&seen);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { return };
            let mut buf = vec![0u8; 8192];
            let n = s.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let line = |name: &str| {
                let l = req.lines().find_map(|l| l.strip_prefix(name));
                l.unwrap_or("").to_string()
            };
            let path = req.split(' ').nth(1).unwrap_or("/").to_string();
            let is = (line("Host: "), path.clone(), line("Referer: "));
            log.lock().unwrap().push(is);
            let head = match path.as_str() {
                // One of the site's own addresses that leads to a tracker.
                "/on.png" => "302 Found\r\nLocation: http://px.ads.linkedin.com/c.gif",
                "/by" => "302 Found\r\nLocation: http://exit.sc/?url=http://www.next.test/?b=2",
                "/out" => "302 Found\r\nLocation: http://www.next.test/?gclid=1&a=2",
                _ => "200 OK\r\nContent-Type: text/html\r\nReferrer-Policy: unsafe-url",
            };
            let body = match path.as_str() {
                "/p" => PAGE,
                "/counted" => COUNTED,
                _ => "<p>x",
            };
            let _ = write!(
                s,
                "HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (addr, seen)
}

fn open(addr: SocketAddr, profile: Option<&Path>, url: &str) -> Shell {
    let mut net = match profile {
        Some(p) => Net::default().with_profile(p.to_path_buf()),
        None => Net::default(),
    };
    net.connect_to = Some(addr);
    let (mut s, _) = common::window(net, &[Target::web(url)]);
    common::settle(&mut s);
    s
}

/// The hosts that were asked since the last time, in order of name.
fn hosts(seen: &Seen) -> Vec<String> {
    let mut all: Vec<String> = seen.lock().unwrap().drain(..).map(|r| r.0).collect();
    all.sort();
    all
}

const OWN: [&str; 4] = [
    "cdn.other.test",
    "www.site.test",
    "www.site.test",
    "www.site.test",
];
const ALL: [&str; 6] = [
    "cdn.other.test",
    "px.ads.linkedin.com",
    "sb.scorecardresearch.com",
    "www.site.test",
    "www.site.test",
    "www.site.test",
];

#[test]
fn trackers_are_not_asked_until_the_reader_lets_one_site_have_them() {
    let (addr, seen) = serve();
    let mut s = open(addr, None, "http://www.site.test/p");
    let told: Vec<_> = seen.lock().unwrap().clone();
    let sheet = told.iter().find(|r| r.0 == "cdn.other.test").unwrap();
    assert_eq!(sheet.2, "http://www.site.test/", "and no more than that");
    assert_eq!(hosts(&seen), OWN);
    assert_eq!(s.tracker_count(), 2);
    s.apply(AppRequest::ToggleTrackers);
    common::settle(&mut s);
    assert_eq!(
        (hosts(&seen), s.tracker_count()),
        (ALL.map(String::from).to_vec(), 0)
    );
    // The next site is another matter.
    s.apply(AppRequest::Navigate("http://www.site2.test/p".into()));
    common::settle(&mut s);
    assert_eq!(hosts(&seen).len(), OWN.len());
    s.apply(AppRequest::Navigate("http://site.test/p".into()));
    common::settle(&mut s);
    assert_eq!(hosts(&seen).len(), ALL.len());
    s.apply(AppRequest::ToggleTrackers);
    common::settle(&mut s);
    assert_eq!(hosts(&seen).len(), OWN.len());
}

/// A page as Google has sites write it: what a link does is done once the click is counted, and
/// the page is hidden until what counts is here.
const COUNTED: &str = "<!doctype html><title>waits</title>\
    <script>var log = [], dataLayer = [{ start: 1 }]; dataLayer.hide = { end: () => log.push('seen') };
    function gtag() { dataLayer.push(arguments) }
    gtag('event', 'early', { event_callback: () => log.push('early') });
    window.ga = function () { (ga.q = ga.q || []).push(arguments) };
    ga('create', 'UA-1-1'); ga('send', 'pageview', { hitCallback: () => log.push('queued') });
    const say = () => { document.title = log.join() };</script>
    <script src=https://www.googletagmanager.com/gtm.js?id=GTM-1></script>
    <script src=https://www.google-analytics.com/analytics.js></script>
    <script src=https://tags.tiqcdn.com/utag/shop/main/prod/utag.js></script>
    <script>utag.link({ a: 1 }, () => log.push('link'))</script>
    <script>dataLayer.push({ event: 'click', eventCallback() { log.push('click') } });
    gtag('event', 'buy', { event_callback() { log.push('buy') } });
    gtag('get', 'G-1', 'client_id', id => log.push(String(id)));
    dataLayer.push(function () { log.push(typeof this.get) });
    ga(t => log.push(typeof t.get('clientId')));
    ga('send', 'event', { hitCallback() { log.push('hit') } });
    setTimeout(say, 100)</script>";

#[test]
fn a_page_does_not_wait_for_what_was_not_asked_for() {
    let (addr, seen) = serve();
    let mut s = open(addr, None, "http://www.site.test/counted");
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while s.active_title() == "waits" && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(5));
        common::settle(&mut s);
    }
    // Two of them let the page be seen, each when it is there.
    let title = s.active_title();
    let (seen_by, log): (Vec<&str>, Vec<&str>) = title.split(',').partition(|w| *w == "seen");
    assert_eq!(seen_by.len(), 2, "{title}");
    assert_eq!(
        log.join(","),
        "early,queued,link,click,buy,undefined,function,undefined,hit"
    );
    assert_eq!(s.tracker_count(), 3);
    assert_eq!(hosts(&seen), ["www.site.test"]);
}

#[test]
fn a_link_to_another_site_loses_its_mark_and_one_within_does_not() {
    let (addr, _) = serve();
    let at = |s: &Shell| match s.active_location() {
        Some(Location::Web(u)) => u.clone(),
        _ => String::new(),
    };
    let mut s = open(addr, None, "http://www.site.test/p?utm_source=mail&b=1");
    assert_eq!(at(&s), "http://www.site.test/p?b=1");
    // By way of an address that sends on.
    s.apply(AppRequest::Navigate("http://www.site.test/out".into()));
    common::settle(&mut s);
    assert_eq!(at(&s), "http://www.next.test/?a=2");
}

#[test]
fn a_link_that_goes_by_way_of_who_counts_it_goes_straight_there() {
    let (addr, seen) = serve();
    let at = |s: &Shell| match s.active_location() {
        Some(Location::Web(u)) => u.clone(),
        _ => String::new(),
    };
    let by = "http://exit.sc/?url=http%3A%2F%2Fwww.next.test%2F%3Fa%3D1%26gclid%3D2";
    let mut s = open(addr, None, by);
    assert_eq!(at(&s), "http://www.next.test/?a=1");
    assert_eq!(hosts(&seen), ["www.next.test"]);
    // Also where another address leads to it.
    s.apply(AppRequest::Navigate("http://www.site.test/by".into()));
    common::settle(&mut s);
    assert_eq!(at(&s), "http://www.next.test/?b=2");
    assert_eq!(hosts(&seen), ["www.next.test", "www.site.test"]);
    // Not from a site that may have what it wants, nor to one.
    s.apply(AppRequest::Navigate("http://www.site.test/".into()));
    common::settle(&mut s);
    s.apply(AppRequest::ToggleTrackers);
    common::settle(&mut s);
    hosts(&seen);
    s.apply(AppRequest::Navigate("http://www.site.test/by".into()));
    common::settle(&mut s);
    assert_eq!(hosts(&seen), ["exit.sc", "www.site.test"]);
    assert_eq!(at(&s), "http://exit.sc/?url=http://www.next.test/?b=2");
}

#[test]
fn the_switch_is_on_until_it_is_turned_off_and_stays_where_it_is_put() {
    let dir: PathBuf = std::env::temp_dir().join(format!("px-trackers-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (addr, seen) = serve();
    let set = |s: &mut Shell, on| {
        let setting = Setting::BlockTrackers;
        s.apply(AppRequest::Set { setting, on });
    };
    let mut s = open(addr, Some(&dir), "http://www.site.test/p");
    assert_eq!(hosts(&seen), OWN);
    set(&mut s, false);
    s.apply(AppRequest::Reload);
    common::settle(&mut s);
    assert_eq!(hosts(&seen), ALL);
    common::close(s, &dir);
    let mut s = open(addr, Some(&dir), "http://www.site.test/p");
    assert_eq!(hosts(&seen), ALL);
    set(&mut s, true);
    s.apply(AppRequest::Reload);
    common::settle(&mut s);
    assert_eq!(hosts(&seen), OWN);
    std::fs::remove_dir_all(&dir).unwrap();
}
