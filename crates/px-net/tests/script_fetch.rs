//! What a script of a page gets of what it asks for, against a local server: its own
//! site's answers, those another site shares, and nothing of any other.
#![cfg(feature = "testing")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use px_net::browse::{
    Ask, CacheMode, Fetched, LoadError, Loader, Post, RedirectMode, Referrer, ScriptFetch, Seen,
    WebSession,
};
use px_net::fetch::FetchError;
use px_net::live::{Begun, Live};
use px_net::transport::Cancel;
use px_websec::cors::{CredentialsMode, Header, RequestMode, Tainting};

#[path = "reader/mod.rs"]
mod reader;

type Log = Arc<Mutex<Vec<String>>>;

/// Answers by path, for as many connections as come. `/slow` never says anything.
fn serve(routes: &'static [(&str, &str, &str)]) -> (SocketAddr, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Log::default();
    let log = seen.clone();
    std::thread::spawn(move || {
        for s in listener.incoming() {
            let Ok(mut s) = s else { return };
            let log = log.clone();
            std::thread::spawn(move || {
                let mut buf = vec![0u8; 16 << 10];
                let len = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..len]).into_owned();
                let path = req.split(' ').nth(1).unwrap_or("/").to_string();
                let options = req.starts_with("OPTIONS");
                log.lock().unwrap().push(req);
                if path == "/slow" {
                    std::thread::sleep(Duration::from_secs(20));
                    return;
                }
                let route = routes.iter().find(|r| r.0 == path);
                let (head, body) = route.map_or(("404 Not Found\r\n", ""), |r| (r.1, r.2));
                let (head, body) = if options {
                    ("204 No Content\r\n", "")
                } else {
                    (head, body)
                };
                let allows = if options && path == "/asks-first" {
                    "Access-Control-Allow-Origin: http://site.test\r\n\
                     Access-Control-Allow-Methods: PUT\r\nAccess-Control-Allow-Headers: x-own\r\n"
                } else {
                    ""
                };
                // News has no length.
                let length = if path.ends_with("news") {
                    String::new()
                } else {
                    format!("Content-Length: {}\r\n", body.len())
                };
                let answer =
                    format!("HTTP/1.1 {head}{allows}{length}Connection: close\r\n\r\n{body}",);
                let _ = s.write_all(answer.as_bytes());
            });
        }
    });
    (addr, seen)
}

const ROUTES: &[(&str, &str, &str)] = &[
    (
        "/",
        "200 OK\r\nContent-Type: text/html\r\nSet-Cookie: a=1\r\n",
        "<p>page",
    ),
    (
        "/strict",
        "200 OK\r\nContent-Type: text/html\r\nContent-Security-Policy: connect-src 'self'\r\n",
        "<p>page",
    ),
    (
        "/boxed",
        "200 OK\r\nContent-Type: text/html\r\nContent-Security-Policy: sandbox allow-scripts\r\n",
        "<p>page",
    ),
    (
        "/data",
        "200 OK\r\nX-Own: 1\r\nSet-Cookie: b=2; HttpOnly\r\n",
        "mine",
    ),
    ("/shut", "200 OK\r\nX-Own: 1\r\n", "secret"),
    (
        "/open",
        "200 OK\r\nX-Own: 1\r\nContent-Type: a/b\r\nAccess-Control-Allow-Origin: *\r\n",
        "shared",
    ),
    (
        "/asks-first",
        "200 OK\r\nAccess-Control-Allow-Origin: http://site.test\r\n",
        "done",
    ),
    (
        "/news",
        "200 OK\r\nContent-Type: text/event-stream\r\nX-Own: 1\r\nSet-Cookie: n=1\r\n",
        "data: 1\n\n",
    ),
    (
        "/shared-news",
        "200 OK\r\nContent-Type: text/event-stream\r\nX-Own: 1\r\nAccess-Control-Allow-Origin: *\r\n",
        "data: 2\n\n",
    ),
    ("/moved", "302 Found\r\nLocation: /data\r\n", ""),
];

fn ask(url: &str) -> ScriptFetch<'_> {
    ScriptFetch {
        method: "GET",
        url,
        headers: Vec::new(),
        body: &[],
        mode: RequestMode::Cors,
        credentials: CredentialsMode::SameOrigin,
        redirect: RedirectMode::Follow,
        referrer: Referrer::Document,
        referrer_policy: None,
        live: None,
        integrity: "",
        watched: false,
        cache: CacheMode::Default,
    }
}

fn get(loader: &Loader<'_>, ask: &ScriptFetch<'_>) -> Result<Fetched, LoadError> {
    loader.fetch(ask, &Cancel::default())
}

/// Run `f` on a loader that has the page at `page`.
fn with(page: &str, f: impl FnOnce(&Loader<'_>, &dyn Fn() -> Vec<String>)) {
    let (addr, seen) = serve(ROUTES);
    let session = WebSession::over(reader::wire(module_path!())).unwrap();
    let mut loader = session.loader();
    loader.connect_to(addr);
    loader.navigate(&format!("http://site.test{page}")).unwrap();
    let asked = || std::mem::take(&mut *seen.lock().unwrap());
    asked();
    f(&loader, &asked);
}

fn names(f: &Fetched) -> Vec<String> {
    f.headers.iter().map(|h| h.name.to_lowercase()).collect()
}

#[test]
fn a_page_reads_its_own_site_and_not_its_cookies() {
    with("/", |l, asked| {
        let got = get(l, &ask("http://site.test/data")).unwrap();
        assert_eq!((got.seen, got.status), (Seen::Own, 200));
        assert_eq!(got.body, b"mine");
        assert!(!got.redirected);
        let names = names(&got);
        assert!(names.contains(&"x-own".to_string()));
        assert!(!names.contains(&"set-cookie".to_string()), "{names:?}");
        let req = asked().remove(0);
        assert!(req.contains("\r\nCookie: a=1\r\n"), "{req}");
        assert!(req.contains("\r\nReferer: http://site.test/\r\n"), "{req}");
        assert!(req.contains("\r\nAccept: */*\r\n"), "{req}");
        assert!(!req.contains("Origin:"), "{req}");

        let quiet = ScriptFetch {
            credentials: CredentialsMode::Omit,
            referrer: Referrer::Nobody,
            method: "POST",
            body: b"x=1",
            ..ask("http://site.test/data")
        };
        get(l, &quiet).unwrap();
        let req = asked().remove(0);
        assert!(
            !req.contains("Cookie:") && !req.contains("Referer:"),
            "{req}"
        );
        assert!(req.ends_with("\r\n\r\nx=1"), "{req}");

        // Another address of its own it may name, and no other site's.
        for (said, sent) in [("site.test/x", "site.test/x"), ("bank.test/", "site.test/")] {
            let from = ScriptFetch {
                referrer: Referrer::Address(format!("http://{said}")),
                ..ask("http://site.test/data")
            };
            get(l, &from).unwrap();
            let req = asked().remove(0);
            assert!(
                req.contains(&format!("\r\nReferer: http://{sent}\r\n")),
                "{req}"
            );
        }
    });
}

#[test]
fn another_site_decides_what_is_seen_of_it() {
    with("/", |l, asked| {
        let e = get(l, &ask("http://other.test/shut")).unwrap_err();
        assert!(matches!(e, LoadError::Blocked { .. }), "{e:?}");
        let req = asked().remove(0);
        assert!(req.contains("\r\nOrigin: http://site.test\r\n"), "{req}");
        assert!(!req.contains("Cookie:"), "{req}");

        let got = get(l, &ask("http://other.test/open")).unwrap();
        assert_eq!(
            (got.seen, got.body.as_slice()),
            (Seen::Shared, &b"shared"[..])
        );
        let names = names(&got);
        assert!(names.contains(&"content-type".to_string()));
        assert!(!names.contains(&"x-own".to_string()), "{names:?}");

        // Sent without a word of agreement: that it went is all there is to know.
        let blind = ScriptFetch {
            mode: RequestMode::NoCors,
            ..ask("http://other.test/shut")
        };
        let got = get(l, &blind).unwrap();
        assert_eq!((got.seen, got.status), (Seen::Nothing, 0));
        assert!(got.body.is_empty() && got.headers.is_empty() && got.url.is_empty());

        let own = ScriptFetch {
            mode: RequestMode::SameOrigin,
            ..ask("http://other.test/open")
        };
        assert!(get(l, &own).is_err());
    });
}

#[test]
fn what_is_out_of_the_ordinary_is_asked_about_first() {
    with("/", |l, asked| {
        let put = |url| ScriptFetch {
            method: "PUT",
            headers: vec![Header::new("X-Own", "1")],
            ..ask(url)
        };
        assert!(get(l, &put("http://other.test/open")).is_err());
        let all = asked();
        assert_eq!(all.len(), 1);
        assert!(all[0].starts_with("OPTIONS /open"), "{}", all[0]);

        let got = get(l, &put("http://other.test/asks-first")).unwrap();
        assert_eq!(got.body, b"done");
        let all = asked();
        assert!(all[0].starts_with("OPTIONS /asks-first"));
        assert!(all[1].starts_with("PUT /asks-first") && all[1].contains("X-Own: 1"));

        // And so is one that could tell how the sending goes.
        let watched = ScriptFetch {
            method: "POST",
            body: b"x",
            watched: true,
            ..ask("http://other.test/open")
        };
        assert!(get(l, &watched).is_err());
        assert!(asked()[0].starts_with("OPTIONS"));
    });
}

#[test]
fn a_script_cannot_say_what_the_browser_says() {
    with("/", |l, asked| {
        for (name, value) in [
            ("Cookie", "a=2"),
            ("Origin", "http://bank.test"),
            ("Host", "x"),
        ] {
            let odd = ScriptFetch {
                headers: vec![Header::new(name, value)],
                ..ask("http://site.test/data")
            };
            assert!(get(l, &odd).is_err(), "{name}");
        }
        let trace = ScriptFetch {
            method: "TRACE",
            ..ask("http://site.test/data")
        };
        assert!(get(l, &trace).is_err());
        // Neither may a process that no script of the standard's would.
        let loud = ScriptFetch {
            mode: RequestMode::NoCors,
            headers: vec![Header::new("X-Own", "1")],
            ..ask("http://other.test/shut")
        };
        assert!(get(l, &loud).is_err());
        let put = ScriptFetch {
            mode: RequestMode::NoCors,
            method: "PUT",
            ..ask("http://other.test/shut")
        };
        assert!(get(l, &put).is_err());
        let anywhere = ScriptFetch {
            mode: RequestMode::Navigate,
            ..ask("http://other.test/shut")
        };
        assert!(get(l, &anywhere).is_err());
        assert!(get(l, &ask("file:///etc/passwd")).is_err());
        assert_eq!(asked(), Vec::<String>::new());
    });
}

#[test]
fn redirects_are_followed_refused_or_left() {
    with("/", |l, asked| {
        let got = get(l, &ask("http://site.test/moved")).unwrap();
        assert!(got.redirected);
        assert_eq!(
            (got.url.as_str(), got.body.as_slice()),
            ("http://site.test/data", &b"mine"[..])
        );
        asked();
        let mut a = ask("http://site.test/moved");
        a.redirect = RedirectMode::Error;
        assert!(get(l, &a).is_err());
        a.redirect = RedirectMode::Manual;
        let got = get(l, &a).unwrap();
        assert_eq!((got.seen, got.status), (Seen::Elsewhere, 0));
        assert_eq!(got.url, "http://site.test/moved");
        assert!(got.headers.is_empty());
        assert_eq!(asked().len(), 2);
    });
}

#[test]
fn the_pages_policy_holds() {
    with("/strict", |l, asked| {
        assert!(get(l, &ask("http://site.test/data")).is_ok());
        asked();
        assert!(get(l, &ask("http://other.test/open")).is_err());
        assert_eq!(asked(), Vec::<String>::new());
        let sum = ScriptFetch {
            integrity: "sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
            ..ask("http://site.test/data")
        };
        assert!(get(l, &sum).is_err());
    });
    // One in a sandbox is a stranger at home too.
    with("/boxed", |l, asked| {
        assert!(get(l, &ask("http://site.test/data")).is_err());
        let req = asked().remove(0);
        assert!(req.contains("\r\nOrigin: null\r\n"), "{req}");
        assert!(!req.contains("Cookie:"), "{req}");
    });
}

#[test]
fn one_can_be_given_up_and_the_others_go_on() {
    with("/", |l, _| {
        let cancel = Cancel::default().within();
        let stop = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            stop.cancel();
        });
        let since = Instant::now();
        assert!(l.fetch(&ask("http://site.test/slow"), &cancel).is_err());
        assert!(since.elapsed() < Duration::from_secs(5));
        assert!(get(l, &ask("http://site.test/data")).is_ok());
    });
    let whole = Cancel::default();
    let part = whole.within();
    part.cancel();
    assert!(part.is_cancelled() && !whole.is_cancelled());
    let other = whole.within().within();
    whole.cancel();
    assert!(other.is_cancelled());
}

/// A page from the internet does not get to a server on the reader's own computer, by
/// address, by name or by being sent there; one from the computer does.
#[test]
fn a_page_reaches_nothing_nearer_than_where_it_came_from() {
    let (addr, seen) = serve(ROUTES);
    let session = WebSession::over(reader::wire(module_path!())).unwrap();
    let port = addr.port();
    let near = format!("http://127.0.0.1:{port}/open");
    // Read from the internet, as far as anybody can tell.
    let mut loader = session.loader();
    loader.connect_to(addr);
    let page = loader.navigate("http://site.test/").unwrap();
    // From here on with real connections.
    loader.connect_to(None);
    let refused = |r: Result<Fetched, LoadError>| {
        assert!(
            matches!(&r, Err(LoadError::Network(FetchError::TooNear))),
            "{r:?}"
        );
    };
    let before = seen.lock().unwrap().len();
    refused(loader.fetch(&ask(&near), &Cancel::default()));
    refused(loader.fetch(
        &ask(&format!("http://localhost:{port}/open")),
        &Cancel::default(),
    ));
    refused(loader.fetch(
        &ScriptFetch {
            mode: RequestMode::NoCors,
            ..ask(&near)
        },
        &Cancel::default(),
    ));
    assert!(loader.image(&near).is_err());
    // A form tells it something, and a link does not.
    let sent = loader.navigate_to(&Ask {
        post: Some(Arc::new(Post {
            content_type: "text/plain".into(),
            body: b"dns=6.6.6.6".to_vec(),
        })),
        form: true,
        from: Some(page.source.clone()),
        ..Ask::for_url(&near)
    });
    assert!(matches!(sent, Err(LoadError::Network(FetchError::TooNear))));
    assert_eq!(seen.lock().unwrap().len(), before, "nothing was sent");
    let mut by_link = session.loader();
    let there = by_link
        .navigate_to(&Ask {
            from: Some(page.source.clone()),
            ..Ask::for_url(&near)
        })
        .unwrap();
    assert_eq!(there.status, 200);
    // What is there may ask itself, and others that are there.
    let got = by_link.fetch(&ask(&near), &Cancel::default()).unwrap();
    assert_eq!(got.seen, Seen::Own);
    let other = by_link
        .fetch(
            &ask(&format!("http://localhost:{port}/open")),
            &Cancel::default(),
        )
        .unwrap();
    assert_eq!(other.seen, Seen::Shared);
}

/// Who began, and what they said.
#[derive(Default)]
struct Told(Arc<Mutex<(Vec<Begun>, Vec<u8>)>>);

struct Ear(Arc<Mutex<(Vec<Begun>, Vec<u8>)>>);

impl Live for Told {
    fn begins(&self, begun: Begun) -> Box<dyn Write + Send> {
        self.0.lock().unwrap().0.push(begun);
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

#[test]
fn what_goes_on_is_told_of_only_to_who_may_know() {
    with("/", |l, asked| {
        let hear = |url: &str, mode, integrity| {
            let told = Told::default();
            let all = Arc::clone(&told.0);
            let live: Arc<dyn Live> = Arc::new(told);
            let news = ScriptFetch {
                live: Some(live),
                headers: vec![Header::new("accept", "text/event-stream")],
                mode,
                integrity,
                ..ask(url)
            };
            let got = get(l, &news);
            let (begun, said) = std::mem::take(&mut *all.lock().unwrap());
            (got, begun, said)
        };
        let names = |b: &Begun| -> Vec<String> {
            b.headers.iter().map(|h| h.name.to_lowercase()).collect()
        };

        let (got, begun, said) = hear("http://site.test/news", RequestMode::Cors, "");
        assert!(got.unwrap().went);
        assert_eq!((begun.len(), said.as_slice()), (1, &b"data: 1\n\n"[..]));
        assert_eq!((begun[0].status, begun[0].tainting), (200, Tainting::Basic));
        assert_eq!(names(&begun[0]), ["content-type", "x-own", "connection"]);
        let req = asked().remove(0);
        // It may be packed, for it is unpacked as it comes.
        assert!(
            req.contains("\r\nAccept-Encoding: gzip, deflate, br\r\n"),
            "{req}"
        );
        get(l, &ask("http://site.test/data")).unwrap();
        assert!(asked().remove(0).contains("n=1"), "its cookie is kept");

        let (got, begun, said) = hear("http://other.test/shared-news", RequestMode::Cors, "");
        assert!(got.unwrap().went);
        assert_eq!(said, b"data: 2\n\n");
        assert_eq!(begun[0].tainting, Tainting::Cors);
        assert_eq!(names(&begun[0]), ["content-type"]);

        // Another site that does not say that it may be read.
        let (got, begun, said) = hear("http://other.test/news", RequestMode::Cors, "");
        assert!(got.is_err() && begun.is_empty() && said.is_empty());
        let (got, begun, said) = hear("http://other.test/news", RequestMode::NoCors, "");
        let got = got.unwrap();
        assert!(!got.went && got.body.is_empty() && begun.is_empty() && said.is_empty());

        // What is to be checked is checked whole.
        let wrong = "sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
        let (got, begun, said) = hear("http://site.test/news", RequestMode::Cors, wrong);
        assert!(got.is_err() && begun.is_empty() && said.is_empty());
    });
}
