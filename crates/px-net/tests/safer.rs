//! A page with an `http` address is asked for over `https` first, and as it is only when it is
//! not there (ADR 105).
#![cfg(feature = "testing")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use px_net::browse::{Ask, LoadError, Loader, Post, WebSession};
use px_net::fetch::FetchError;
use px_net::save::{Answer, Taker};
use px_net::talk::{Here, Line, Wire};

/// The ways that were taken: the name for one over `https`, and `-` for one that is open.
type Ways = Arc<Mutex<Vec<String>>>;

/// Speaks openly either way, and has no `https` for names that begin with `old`.
struct Try(Here, Ways);

impl Wire for Try {
    fn open(&self, name: Option<&str>, many: bool) -> Result<Box<dyn Line>, FetchError> {
        self.1.lock().unwrap().push(name.unwrap_or("-").to_string());
        if name.is_some_and(|n| n.starts_with("old")) {
            return Err(FetchError::Tls("no such name".into()));
        }
        self.0.open(None, many)
    }
}

/// Answers `ok`. `/first` is not there the first time, `/half` breaks off, and `/quiet` says
/// nothing the first time.
fn serve() -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = Arc::clone(&seen);
    std::thread::spawn(move || {
        let mut quiet = Vec::new();
        for s in listener.incoming() {
            let mut s = s.unwrap();
            let mut buf = vec![0u8; 8192];
            let len = s.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..len]).into_owned();
            // What begins a handshake is no path.
            let path = req.split(' ').nth(1).filter(|_| buf[0] != 0x16);
            let path = path.unwrap_or("").to_string();
            let mut log = log.lock().unwrap();
            let first = !log.contains(&path);
            log.push(path.clone());
            let status = match path.as_str() {
                "/first" if first => "404 Not Found",
                "" if first => {
                    quiet.push(s);
                    continue;
                }
                _ => "200 OK",
            };
            let long = if path == "/half" { 99 } else { 2 };
            let _ = write!(
                s,
                "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {long}\r\n\
                 Connection: close\r\n\r\nok"
            );
        }
    });
    (addr, seen)
}

fn link(url: &str) -> Ask {
    Ask::for_url(url)
}

#[test]
fn the_safe_way_is_tried_first_and_no_https_address_is_ever_asked_for_openly() {
    let ways = Ways::default();
    let session = WebSession::over(Arc::new(Try(Here::default(), Arc::clone(&ways)))).unwrap();
    let (addr, seen) = serve();
    let mut loader = session.loader();
    loader.connect_to(addr);
    let mut go = |ask: &Ask| {
        ways.lock().unwrap().clear();
        let came = loader.navigate_to(ask);
        (came.map(|d| d.url), ways.lock().unwrap().join(" "))
    };
    let mut goes = |ask: &Ask, url: &str, by: &str| {
        let (came, ways) = go(ask);
        assert_eq!(
            (came.unwrap().as_str(), ways.as_str()),
            (url, by),
            "{}",
            ask.url
        );
    };

    goes(
        &link("http://new.shop/a?b"),
        "https://new.shop/a?b",
        "new.shop",
    );
    // One that is not there is not asked twice, whatever the page.
    goes(&link("http://old.shop/"), "http://old.shop/", "old.shop -");
    goes(&link("http://old.shop/b"), "http://old.shop/b", "-");
    goes(
        &link("http://older.shop/b"),
        "http://older.shop/b",
        "older.shop -",
    );
    // There, but not this page: the next is asked for the safe way again.
    goes(
        &link("http://new.shop/first"),
        "http://new.shop/first",
        "new.shop -",
    );
    goes(&link("http://new.shop/c"), "https://new.shop/c", "new.shop");

    // As the reader wrote it, and where a certificate is not to be expected.
    let wrote = Ask {
        as_it_is: true,
        ..link("http://new.shop/")
    };
    goes(&wrote, "http://new.shop/", "-");
    for url in [
        "http://new.shop:8080/",
        "http://192.0.2.7/",
        "http://printer/",
        "http://printer.local/",
        "http://site.test/",
    ] {
        goes(&link(url), url, "-");
    }
    // What is sent goes out once.
    let form = Ask {
        post: Some(Arc::new(Post {
            content_type: "text/plain".into(),
            body: b"x".to_vec(),
        })),
        ..link("http://older.shop/form")
    };
    goes(&form, "http://older.shop/form", "-");

    // A host that is known to want it is never asked for openly, whatever happens.
    let known = Ask {
        as_it_is: true,
        ..link("http://old.dev/")
    };
    assert!(session.is_always_safe(&known.url) && !session.is_always_safe(&wrote.url));
    let (came, by) = go(&known);
    assert!(came.is_err());
    assert_eq!(by, "old.dev");

    // An address that is `https` stays that.
    let (came, by) = go(&link("https://old.shop/"));
    assert!(matches!(came, Err(LoadError::Network(FetchError::Tls(_)))));
    assert_eq!(by, "old.shop");
    assert!(!seen.lock().unwrap().is_empty());
}

/// Leads whoever asks over `https` to an address that is open, and has a page for who asks openly.
fn leads(ways: Ways) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for s in listener.incoming() {
            let mut s = s.unwrap();
            let mut buf = vec![0u8; 8192];
            let len = s.read(&mut buf).unwrap_or(0);
            if len == 0 {
                continue;
            }
            let req = String::from_utf8_lossy(&buf[..len]).into_owned();
            let path = req.split(' ').nth(1).unwrap_or("").to_string();
            let open = ways.lock().unwrap().last().unwrap() == "-";
            ways.lock()
                .unwrap()
                .push(req.split(' ').next().unwrap().to_string());
            let to = match (path.as_str(), open) {
                ("/round", true) => Some((302, "https://new.shop/round")),
                (_, true) => None,
                ("/kept", _) => Some((307, "http://old.shop/there")),
                ("/round", _) => Some((302, "http://new.shop/round")),
                ("/itself", _) => Some((301, "http://new.shop/itself")),
                _ => Some((302, "http://old.shop/there")),
            };
            let head = match to {
                Some((status, to)) => format!("{status} Elsewhere\r\nLocation: {to}"),
                None => "200 OK".into(),
            };
            let _ = write!(
                s,
                "HTTP/1.1 {head}\r\nContent-Type: text/html\r\nContent-Length: 2\r\n\
                 Connection: close\r\n\r\nok"
            );
        }
    });
    addr
}

/// An `https` site that leads to an open one is taken at its word, like a link (ADR 108), but
/// what somebody entered does not go along.
#[test]
fn a_site_may_lead_to_an_open_one_and_takes_nothing_there() {
    let ways = Ways::default();
    let session = WebSession::over(Arc::new(Try(Here::default(), Arc::clone(&ways)))).unwrap();
    let mut loader = session.loader();
    loader.connect_to(leads(Arc::clone(&ways)));
    let post = || {
        Some(Arc::new(Post {
            content_type: "text/plain".into(),
            body: b"x".to_vec(),
        }))
    };
    let mut go = |path: &str, post: Option<Arc<Post>>| {
        ways.lock().unwrap().clear();
        let ask = Ask {
            post,
            ..link(&format!("https://new.shop{path}"))
        };
        let came = loader.navigate_to(&ask);
        (came, ways.lock().unwrap().join(" "))
    };
    // Where it leads to is tried the safe way first, as any address that is open.
    let (came, by) = go("/led", None);
    assert_eq!(came.unwrap().url, "http://old.shop/there");
    assert_eq!(by, "new.shop GET old.shop - GET");
    // One that leads to itself is not asked for ever.
    let (came, by) = go("/itself#here", None);
    assert_eq!(came.unwrap().url, "http://new.shop/itself");
    assert_eq!(by, "new.shop GET new.shop GET - GET");
    let (came, by) = go("/round", None);
    assert!(matches!(came, Err(LoadError::LeadsToPlain(Some(_)))));
    assert!(by.split(' ').count() < 40, "{by}");

    // The answer to a form may be there. What was in it may not go there.
    let (came, by) = go("/form", post());
    assert_eq!(came.unwrap().url, "http://old.shop/there");
    assert_eq!(by, "new.shop POST - GET");
    let (came, by) = go("/kept", post());
    assert!(matches!(came, Err(LoadError::LeadsToPlain(None))));
    assert_eq!(by, "new.shop POST");
}

struct Takes;
impl Taker for Takes {
    fn take(&self, _: &Answer<'_>) -> Option<Box<dyn Write + Send>> {
        Some(Box::new(std::io::sink()))
    }
}

/// A file that breaks off was there: it is not begun again openly.
#[test]
fn what_has_begun_to_be_saved_is_not_asked_for_again() {
    let ways = Ways::default();
    let session = WebSession::over(Arc::new(Try(Here::default(), Arc::clone(&ways)))).unwrap();
    let mut loader = session.loader();
    loader.connect_to(serve().0);
    let ask = Ask {
        taker: Some(Arc::new(Takes)),
        ..link("http://new.shop/half")
    };
    assert!(loader.navigate_to(&ask).is_err());
    assert_eq!(*ways.lock().unwrap(), ["new.shop"]);
}

/// With the real handshake: a server that says nothing is waited for a moment, one that
/// answers with something else is left at once.
#[test]
fn a_server_that_knows_no_https_costs_a_moment_once() {
    let session = WebSession::new().unwrap();
    let mut loader: Loader<'_> = session.loader();
    loader.connect_to(serve().0);
    let mut took = |url: &str| {
        let began = Instant::now();
        let doc = loader.navigate(url).unwrap();
        assert_eq!((doc.url.as_str(), doc.body.as_slice()), (url, &b"ok"[..]));
        began.elapsed()
    };
    let quiet = took("http://quiet.shop/");
    assert!(quiet > Duration::from_secs(2) && quiet < Duration::from_secs(9));
    assert!(took("http://quiet.shop/") < Duration::from_secs(2));
    assert!(took("http://loud.shop/") < Duration::from_secs(2));
}
