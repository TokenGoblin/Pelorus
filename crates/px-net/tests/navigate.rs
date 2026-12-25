//! Navigating from a page: what a link or a form of one site takes along to another,
//! and what the site it goes to is told.
#![cfg(feature = "testing")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};

use px_net::browse::{Ask, Document, Frame, LoadError, Post, Source, WebSession};

/// A request: method, host and path, header lines, body.
#[derive(Clone, Debug)]
struct Asked {
    method: String,
    at: String,
    head: String,
    body: String,
}

impl Asked {
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|l| {
            let (n, v) = l.split_once(": ")?;
            n.eq_ignore_ascii_case(name).then_some(v)
        })
    }
}

type Seen = Arc<Mutex<Vec<Asked>>>;

/// Serve `routes` (host and path, to header lines after the status) for as long as the
/// test runs.
fn serve(routes: &'static [(&'static str, &'static str)]) -> (SocketAddr, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let seen: Seen = Arc::default();
    let log = Arc::clone(&seen);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { return };
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            let (head, body) = loop {
                let n = s.read(&mut buf).unwrap_or(0);
                got.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&got).into_owned();
                let Some((head, body)) = text.split_once("\r\n\r\n") else {
                    if n == 0 {
                        break (text, String::new());
                    }
                    continue;
                };
                let long = head
                    .lines()
                    .find_map(|l| l.strip_prefix("Content-Length: "))
                    .map_or(0, |v| v.parse::<usize>().unwrap());
                if body.len() >= long || n == 0 {
                    break (head.to_string(), body.to_string());
                }
            };
            let mut words = head.split(' ');
            let method = words.next().unwrap_or("").to_string();
            let path = words.next().unwrap_or("/").to_string();
            let host = head
                .lines()
                .find_map(|l| l.strip_prefix("Host: "))
                .unwrap_or("")
                .to_string();
            let at = format!("{host}{path}");
            let answer = routes
                .iter()
                .find(|r| r.0 == at)
                .map_or("200 OK\r\n", |r| r.1);
            log.lock().unwrap().push(Asked {
                method,
                at,
                head,
                body,
            });
            let _ = s.write_all(
                format!(
                    "HTTP/1.1 {answer}Content-Type: text/html\r\nContent-Length: 1\r\n\
                     Connection: close\r\n\r\nx"
                )
                .as_bytes(),
            );
        }
    });
    (addr, seen)
}

struct Site {
    session: WebSession,
    addr: SocketAddr,
    seen: Seen,
}

fn site(routes: &'static [(&'static str, &'static str)]) -> Site {
    let (addr, seen) = serve(routes);
    Site {
        session: WebSession::new().unwrap(),
        addr,
        seen,
    }
}

impl Site {
    fn go(&self, ask: &Ask) -> Result<Document, LoadError> {
        let mut l = self.session.loader();
        l.connect_to(self.addr);
        l.navigate_to(ask)
    }

    fn typed(&self, url: &str) -> Document {
        self.go(&Ask::for_url(url)).unwrap()
    }

    fn last(&self) -> Asked {
        self.seen.lock().unwrap().last().unwrap().clone()
    }

    fn all(&self) -> Vec<String> {
        let seen = self.seen.lock().unwrap();
        seen.iter()
            .map(|a| format!("{} {}", a.method, a.at))
            .collect()
    }
}

fn form(from: &Document, url: &str, body: &str) -> Ask {
    Ask {
        frame: None,
        url: url.to_string(),
        post: Some(Arc::new(Post {
            content_type: "application/x-www-form-urlencoded".into(),
            body: body.as_bytes().to_vec(),
        })),
        from: Some(Arc::clone(&from.source)),
        acted: false,
        form: true,
        taker: None,
        anew: false,
        as_it_is: false,
        named: None,
        saves: false,
        refers: None,
    }
}

fn link(from: &Document, url: &str) -> Ask {
    Ask {
        frame: None,
        url: url.to_string(),
        from: Some(Arc::clone(&from.source)),
        acted: false,
        ..Ask::default()
    }
}

#[test]
fn a_form_is_posted_and_its_answer_fetched() {
    let s = site(&[
        (
            "shop.test/account/login",
            "303 See Other\r\nSet-Cookie: sid=1\r\nLocation: home?new=1#top\r\n",
        ),
        (
            "shop.test/",
            "200 OK\r\nCache-Control: private, No-Store\r\n",
        ),
    ]);
    let page = s.typed("http://shop.test/");
    assert!(page.no_store);
    let end = s
        .go(&form(&page, "http://shop.test/account/login", "u=me&p=x"))
        .unwrap();
    assert_eq!(end.url, "http://shop.test/account/home?new=1");
    assert!(!end.no_store);
    assert_eq!(
        s.all(),
        [
            "GET shop.test/",
            "POST shop.test/account/login",
            "GET shop.test/account/home?new=1"
        ]
    );
    let sent = s.seen.lock().unwrap()[1].clone();
    assert_eq!(sent.body, "u=me&p=x");
    assert_eq!(
        sent.header("content-type"),
        Some("application/x-www-form-urlencoded")
    );
    assert_eq!(sent.header("origin"), Some("http://shop.test"));
    assert_eq!(sent.header("referer"), Some("http://shop.test/"));
    let then = s.last();
    assert_eq!(
        (then.header("cookie"), then.body.as_str()),
        (Some("sid=1"), "")
    );
    assert_eq!(
        (then.header("content-type"), then.header("origin")),
        (None, None)
    );
}

#[test]
fn same_site_decides_what_another_site_can_use() {
    let s = site(&[(
        "bank.test/in",
        "200 OK\r\nSet-Cookie: s=1; SameSite=Strict\r\nSet-Cookie: l=1; SameSite=Lax\r\n\
         Set-Cookie: d=1\r\n",
    )]);
    s.typed("http://bank.test/in");
    let evil = s.typed("http://evil.test/page?q=1");
    // A form from elsewhere brings nothing that says who the visitor is.
    s.go(&form(&evil, "http://bank.test/pay", "to=evil"))
        .unwrap();
    assert_eq!(s.last().header("cookie"), None);
    assert_eq!(s.last().header("origin"), Some("http://evil.test"));
    assert_eq!(s.last().header("referer"), Some("http://evil.test/"));
    // A link from elsewhere finds the visitor signed in, but not what is strict.
    s.go(&link(&evil, "http://bank.test/")).unwrap();
    assert_eq!(s.last().header("cookie"), Some("l=1; d=1"));
    // The bank's own pages, and the visitor's own word, get it all.
    let bank = s.typed("http://bank.test/");
    assert_eq!(s.last().header("cookie"), Some("s=1; l=1; d=1"));
    s.go(&form(&bank, "http://www.bank.test/pay", "")).unwrap();
    s.go(&form(&bank, "http://bank.test/pay", "")).unwrap();
    assert_eq!(s.last().header("cookie"), Some("s=1; l=1; d=1"));
}

#[test]
fn each_site_on_the_way_keeps_its_own_cookies() {
    let s = site(&[
        (
            "id.test/go",
            "302 Found\r\nSet-Cookie: id=1\r\nLocation: http://app.test/back?t=1\r\n",
        ),
        (
            "app.test/back?t=1",
            "302 Found\r\nSet-Cookie: app=1\r\nLocation: /home\r\n",
        ),
    ]);
    let end = s.typed("http://id.test/go");
    assert_eq!(end.url, "http://app.test/home");
    assert_eq!(s.last().header("cookie"), Some("app=1"));
    // Signed in at the other site, and it is so when visited by itself.
    s.typed("http://app.test/later");
    assert_eq!(s.last().header("cookie"), Some("app=1"));
    s.typed("http://id.test/later");
    assert_eq!(s.last().header("cookie"), Some("id=1"));
}

#[test]
fn a_page_can_say_where_its_forms_may_go() {
    let s = site(&[
        (
            "a.test/",
            "200 OK\r\nContent-Security-Policy: form-action 'self'\r\n",
        ),
        ("a.test/on", "307 On\r\nLocation: http://b.test/take\r\n"),
        (
            "a.test/shut",
            "200 OK\r\nContent-Security-Policy: sandbox\r\n",
        ),
        ("a.test/quiet", "200 OK\r\nReferrer-Policy: no-referrer\r\n"),
    ]);
    let page = s.typed("http://a.test/");
    let refused = |r: Result<Document, LoadError>| matches!(r, Err(LoadError::Blocked { .. }));
    assert!(refused(s.go(&form(&page, "http://b.test/take", "x"))));
    assert!(s.go(&form(&page, "http://a.test/take", "x")).is_ok());
    // Nor by way of a redirect that would take the body along.
    assert!(refused(s.go(&form(&page, "http://a.test/on", "x"))));
    assert!(s.go(&link(&page, "http://b.test/")).is_ok(), "a link may");
    let shut = s.typed("http://a.test/shut");
    assert!(refused(s.go(&form(&shut, "http://a.test/take", "x"))));
    assert!(!s.all().iter().any(|a| a.contains("b.test/take")));
    // A page that wants no referrer sent gets no origin sent either.
    let quiet = s.typed("http://a.test/quiet");
    s.go(&form(&quiet, "http://b.test/other", "x")).unwrap();
    assert_eq!(s.last().header("origin"), Some("null"));
    assert_eq!(s.last().header("referer"), None);
}

// -- frames --------------------------------------------------------------------

fn frame_in(of: &Arc<Source>, sandbox: Option<&str>) -> Frame {
    Frame {
        of: Arc::clone(of),
        sandbox: sandbox.map(str::to_string),
        referrer_policy: None,
    }
}

/// `url` in a frame of `of`.
fn framed(of: &Arc<Source>, url: &str) -> Ask {
    Ask {
        url: url.to_string(),
        from: Some(Arc::clone(of)),
        acted: false,
        frame: Some(frame_in(of, None)),
        ..Ask::default()
    }
}

#[test]
fn a_frame_has_cookies_of_its_own_in_each_page() {
    let s = site(&[("ads.test/", "200 OK\r\nSet-Cookie: id=1\r\n")]);
    let of = |source: &Arc<Source>| {
        let mut l = s.session.loader();
        l.stand_in(source);
        l.script_cookies()
    };
    let (one, two) = (s.typed("http://one.test/"), s.typed("http://two.test/"));
    let first = s.go(&framed(&one.source, "http://ads.test/")).unwrap();
    assert_eq!(s.last().header("Referer"), Some("http://one.test/"));
    assert_eq!(of(&first.source), "id=1");
    let other = s.go(&framed(&two.source, "http://ads.test/x")).unwrap();
    assert_eq!(
        of(&other.source),
        "",
        "it is not what it is in the other page"
    );
    let own = s.typed("http://ads.test/x");
    assert_eq!(s.last().header("Cookie"), None);
    assert_eq!(of(&own.source), "", "nor in a page of its own");
}

#[test]
fn a_page_in_a_frame_of_another_site_does_not_act_for_the_reader() {
    let s = site(&[(
        "bank.test/",
        "200 OK\r\nSet-Cookie: strict=1; SameSite=Strict\r\nSet-Cookie: all=1\r\n",
    )]);
    let bank = s.typed("http://bank.test/");
    // Its own frame is.
    s.go(&framed(&bank.source, "http://bank.test/pay")).unwrap();
    assert!(s.last().header("Cookie").unwrap().contains("strict=1"));
    // One of somebody else's in it is not, nor is what that has in it or asks for.
    let evil = s.go(&framed(&bank.source, "http://evil.test/")).unwrap();
    s.go(&framed(&evil.source, "http://bank.test/pay")).unwrap();
    assert!(!s.last().header("Cookie").unwrap_or("").contains("strict"));
    let sent = Ask {
        from: Some(Arc::clone(&evil.source)),
        acted: false,
        ..framed(&bank.source, "http://bank.test/pay")
    };
    s.go(&sent).unwrap();
    assert!(!s.last().header("Cookie").unwrap_or("").contains("strict"));
    let mut l = s.session.loader();
    l.connect_to(s.addr);
    l.stand_in(&evil.source);
    let _ = l.stylesheet("http://bank.test/pay");
    assert_eq!(s.last().at, "bank.test/pay");
    assert!(!s.last().header("Cookie").unwrap_or("").contains("strict"));
}

#[test]
fn a_site_says_whose_pages_it_may_be_in() {
    let s = site(&[
        ("a.test/deny", "200 OK\r\nX-Frame-Options: DENY\r\n"),
        ("a.test/same", "200 OK\r\nX-Frame-Options: SAMEORIGIN\r\n"),
        (
            "a.test/b-only",
            "200 OK\r\nContent-Security-Policy: frame-ancestors http://b.test\r\n",
        ),
        ("a.test/any", "200 OK\r\n"),
    ]);
    let (a, b) = (s.typed("http://a.test/"), s.typed("http://b.test/"));
    let may =
        |of: &Arc<Source>, path: &str| s.go(&framed(of, &format!("http://a.test/{path}"))).is_ok();
    assert_eq!(
        ["deny", "same", "b-only", "any"].map(|p| (may(&a.source, p), may(&b.source, p))),
        [(false, false), (true, false), (false, true), (true, true)]
    );
    // Everyone around it counts, not only the nearest.
    let inner = s.go(&framed(&b.source, "http://a.test/any")).unwrap();
    assert!(!may(&inner.source, "same"));
    // And a page of its own is not in anything.
    assert!(s.go(&Ask::for_url("http://a.test/deny")).is_ok());
}

#[test]
fn a_page_says_what_may_be_in_its_frames_whoever_sends_them() {
    let s = site(&[(
        "page.test/",
        "200 OK\r\nContent-Security-Policy: frame-src 'self' http://good.test\r\n",
    )]);
    let page = s.typed("http://page.test/");
    assert!(s.go(&framed(&page.source, "http://page.test/x")).is_ok());
    assert!(s.go(&framed(&page.source, "http://bad.test/")).is_err());
    let good = s.go(&framed(&page.source, "http://good.test/")).unwrap();
    let on = |url: &str| Ask {
        from: Some(Arc::clone(&good.source)),
        acted: false,
        ..framed(&page.source, url)
    };
    assert!(s.go(&on("http://good.test/2")).is_ok());
    assert!(s.go(&on("http://bad.test/")).is_err());
}

#[test]
fn a_sandbox_takes_away_what_it_does_not_give_back() {
    let s = site(&[]);
    let page = s.typed("http://a.test/");
    let boxed = |of: &Arc<Source>, sandbox| Ask {
        frame: Some(frame_in(of, sandbox)),
        ..framed(of, "http://a.test/in")
    };
    let free = s.go(&boxed(&page.source, None)).unwrap();
    assert_eq!(free.source.origin().as_deref(), Some("http://a.test"));
    assert!(
        free.source.may_move_the_page(false),
        "it is of the same origin"
    );

    let shut = s.go(&boxed(&page.source, Some("allow-scripts"))).unwrap();
    assert_eq!(shut.source.origin(), None);
    assert!(!shut.source.may_move_the_page(true) && !shut.source.may_open());
    assert!(s.go(&form(&shut, "http://a.test/send", "x=1")).is_err());
    let mut l = s.session.loader();
    l.stand_in(&shut.source);
    assert_eq!(l.policy().as_deref(), Some("sandbox allow-scripts"));
    assert_eq!(l.script_cookies(), "");

    // What it is in holds for what is in it.
    let inner = s.go(&boxed(&shut.source, None)).unwrap();
    assert_eq!(inner.source.origin(), None);
    let words = "allow-same-origin allow-forms allow-popups allow-top-navigation";
    let some = s.go(&boxed(&page.source, Some(words))).unwrap();
    assert_eq!(some.source.origin().as_deref(), Some("http://a.test"));
    assert!(s.go(&form(&some, "http://a.test/send", "x=1")).is_ok());
    assert!(some.source.may_open());
}

#[test]
fn what_is_written_in_a_frame_is_the_pages_own_and_has_its_rules() {
    let s = site(&[(
        "a.test/",
        "200 OK\r\nSet-Cookie: c=1\r\nContent-Security-Policy: style-src 'none'\r\n",
    )]);
    let page = s.typed("http://a.test/");
    let own = frame_in(&page.source, None).written();
    assert_eq!(own.origin().as_deref(), Some("http://a.test"));
    let mut l = s.session.loader();
    l.connect_to(s.addr);
    l.stand_in(&own);
    assert_eq!(l.script_cookies(), "c=1");
    assert!(l.stylesheet("x.css").is_err());
    let boxed = frame_in(&page.source, Some("")).written();
    assert_eq!(boxed.origin(), None);
    assert_eq!(frame_in(&own, None).depth(), 2);
}
