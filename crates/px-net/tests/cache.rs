//! What a site's pages have fetched before: when it does for the next one, when the
//! server is asked, and that no other site finds any of it (RFC 9111, invariant 2).
#![cfg(feature = "testing")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};

use px_net::browse::{Ask, CacheMode, LoadError, RedirectMode, Referrer, ScriptFetch, WebSession};
use px_net::cache::{Cache, Found, MAX_ENTRY_BYTES, MAX_SITE_BYTES, Manner};
use px_net::fetch::{FetchError, RequestSpec, Response};
use px_net::http1::{Framing, Header, ResponseHead};
use px_net::partition::{Origin, PartitionKey};
use px_net::place::Place;
use px_net::psl::PublicSuffixList;
use px_net::transport::Cancel;
use px_websec::cors::{CredentialsMode, RequestMode};

#[path = "reader/mod.rs"]
mod reader;

fn key(site: &str, host: &str) -> PartitionKey {
    let psl =
        PublicSuffixList::parse(include_str!("../../../data/public_suffix_list.dat")).unwrap();
    PartitionKey::new(&psl, site, Origin::new("https", host, 443).unwrap()).unwrap()
}

const PLAIN: Manner = Manner {
    shared: false,
    known: true,
};

fn spec(path: &str, headers: &[(&str, &str)]) -> RequestSpec {
    let mut s = RequestSpec::get(path);
    let own = |(n, v): &(&str, &str)| (n.to_string(), v.as_bytes().to_vec());
    s.headers = headers.iter().map(own).collect();
    s
}

fn answer(status: u16, headers: &[(&str, &str)], body: &[u8]) -> Response {
    let own = |(n, v): &(&str, &str)| Header {
        name: n.to_string(),
        value: v.to_string(),
    };
    Response {
        head: ResponseHead {
            status,
            headers: headers.iter().map(own).collect(),
            framing: Framing::Length(body.len() as u64),
            persistent: true,
        },
        body: body.to_vec(),
        taken: false,
        place: Place::Internet,
    }
}

/// What is found by a second request like the first, after `headers` came with the
/// answer to it.
fn after(status: u16, headers: &[(&str, &str)], page: bool) -> String {
    let mut c = Cache::default();
    let (k, s) = (key("a.test", "a.test"), spec("/x", &[]));
    let mode = CacheMode::Default;
    c.put(&k, &s, PLAIN, mode, &answer(status, headers, b"it"));
    word(&c.find(&k, &s, PLAIN, mode, page))
}

fn word(f: &Found) -> String {
    match f {
        Found::Nothing => "nothing".to_string(),
        Found::Good(r) => format!("good {}", r.head.status),
        Found::Ask(q) => {
            let all = q
                .iter()
                .map(|(n, v)| format!("{n}={}", String::from_utf8_lossy(v)));
            format!("ask {}", all.collect::<Vec<_>>().join(" "))
        }
    }
}

#[test]
fn how_long_it_is_good_for() {
    const DATE: (&str, &str) = ("date", "Wed, 21 Oct 2015 07:28:00 GMT");
    const HOUR: (&str, &str) = ("expires", "Wed, 21 Oct 2015 08:28:00 GMT");
    const TAG: (&str, &str) = ("etag", "\"a\"");
    const OLD: (&str, &str) = ("last-modified", "Mon, 21 Sep 2015 07:28:00 GMT");
    let good = "good 200";
    let ask = "ask If-None-Match=\"a\"";
    let since = "ask If-Modified-Since=Mon, 21 Sep 2015 07:28:00 GMT";
    let cases: &[(&[(&str, &str)], &str)] = &[
        (&[], "nothing"),
        (&[("cache-control", "max-age=60")], good),
        (&[("cache-control", "public, MAX-AGE=\"60\"")], good),
        (&[("cache-control", "max-age=0"), TAG], ask),
        (&[("cache-control", "max-age=-1"), TAG], ask),
        (&[("cache-control", "max-age=x"), TAG], ask),
        (&[("cache-control", "max-age=99999999999999999999")], good),
        (&[("cache-control", "no-store, max-age=60"), TAG], "nothing"),
        (&[("cache-control", "no-cache, max-age=60"), TAG], ask),
        (&[("cache-control", "max-age=60"), ("age", "59"), TAG], good),
        (&[("cache-control", "max-age=60"), ("age", "60"), TAG], ask),
        (&[DATE, HOUR], good),
        (&[DATE, ("expires", "0"), TAG], ask),
        (&[HOUR, TAG], ask),
        (&[DATE, HOUR, ("cache-control", "max-age=0"), TAG], ask),
        // Nothing is said, but it has not changed for a month.
        (&[DATE, OLD], good),
        (&[DATE, OLD, ("pragma", "no-cache")], since),
        (&[TAG], ask),
        (&[OLD], since),
        (&[("cache-control", "max-age=60"), ("vary", "*")], "nothing"),
    ];
    for (headers, want) in cases {
        assert_eq!(after(200, headers, false), *want, "{headers:?}");
    }
    // A page is not kept by guess.
    assert!(after(200, &[DATE, OLD], true).starts_with("ask"));
    assert_eq!(after(200, &[("cache-control", "max-age=60")], true), good);
    let hour = [("cache-control", "max-age=3600")];
    for (status, headers, want) in [
        (301, &hour[..], "good 301"),
        (302, &hour, "good 302"),
        (302, &[TAG], "nothing"),
        (404, &hour, "good 404"),
        (206, &hour, "nothing"),
        (500, &hour, "nothing"),
    ] {
        assert_eq!(after(status, headers, false), want, "{status}");
    }
}

#[test]
fn a_request_finds_only_what_answers_it() {
    let hour = ("cache-control", "max-age=3600");
    let mode = CacheMode::Default;
    let mut c = Cache::default();
    let home = key("a.test", "cdn.test");
    let s = spec("/x", &[("Accept", "a")]);
    c.put(&home, &s, PLAIN, mode, &answer(200, &[hour], b"it"));
    let mut find = |k: &PartitionKey, s: &RequestSpec, m| word(&c.find(k, s, m, mode, false));
    assert_eq!(find(&home, &s, PLAIN), "good 200");
    // Another page of the site, but no page of another site, whoever answers.
    assert_eq!(find(&key("www.a.test", "cdn.test"), &s, PLAIN), "good 200");
    assert_eq!(find(&key("b.test", "cdn.test"), &s, PLAIN), "nothing");
    assert_eq!(find(&key("a.test", "a.test"), &s, PLAIN), "nothing");
    assert_eq!(find(&home, &spec("/y", &[]), PLAIN), "nothing");
    // Made for another site to see, or without saying who asks: another answer.
    for (shared, known) in [(true, true), (false, false), (true, false)] {
        assert_eq!(find(&home, &s, Manner { shared, known }), "nothing");
    }
    for h in [
        "Range",
        "Authorization",
        "If-None-Match",
        "Cache-Control",
        "Pragma",
    ] {
        assert_eq!(find(&home, &spec("/x", &[(h, "1")]), PLAIN), "nothing");
    }
    let near = Response {
        place: Place::Network,
        ..answer(200, &[hour], b"it")
    };
    c.put(&home, &s, PLAIN, mode, &near);
    let far = RequestSpec {
        nearest: Place::Internet,
        ..s.clone()
    };
    assert_eq!(word(&c.find(&home, &s, PLAIN, mode, false)), "good 200");
    assert_eq!(word(&c.find(&home, &far, PLAIN, mode, false)), "nothing");
}

#[test]
fn what_it_varies_by() {
    let headers = [("cache-control", "max-age=60"), ("vary", "Accept, Origin")];
    let mode = CacheMode::Default;
    let mut c = Cache::default();
    let k = key("a.test", "a.test");
    let one = spec("/x", &[("accept", "a")]);
    let two = spec("/x", &[("Accept", "b")]);
    c.put(&k, &one, PLAIN, mode, &answer(200, &headers, b"one"));
    assert_eq!(word(&c.find(&k, &two, PLAIN, mode, false)), "nothing");
    c.put(&k, &two, PLAIN, mode, &answer(200, &headers, b"two"));
    for (s, want) in [(&one, b"one"), (&two, b"two")] {
        let Found::Good(r) = c.find(&k, s, PLAIN, mode, false) else {
            panic!("it is gone")
        };
        assert_eq!(r.body, want);
    }
    // A new answer takes the place of the old one, and of no other.
    c.put(&k, &one, PLAIN, mode, &answer(200, &headers, b"new"));
    assert_eq!(c.len(), 2);
    c.changed(&k, &one);
    assert!(c.is_empty());
    assert_eq!(c.bytes(), 0);
}

#[test]
fn it_has_only_so_much_room() {
    let headers = [("cache-control", "max-age=60")];
    let mode = CacheMode::Default;
    let mut c = Cache::default();
    let k = key("a.test", "a.test");
    let body = vec![0; MAX_ENTRY_BYTES];
    c.put(
        &k,
        &spec("/x", &[]),
        PLAIN,
        mode,
        &answer(200, &headers, &body),
    );
    assert!(c.is_empty(), "it is too large");
    let body = &body[..4 << 20];
    let other = key("b.test", "b.test");
    c.put(
        &other,
        &spec("/o", &[]),
        PLAIN,
        mode,
        &answer(200, &headers, b"o"),
    );
    for n in 0..40 {
        let s = spec(&format!("/{n}"), &[]);
        c.put(&k, &s, PLAIN, mode, &answer(200, &headers, body));
        // What is used stays.
        let first = c.find(&k, &spec("/0", &[]), PLAIN, mode, false);
        assert_eq!(word(&first), "good 200", "{n}");
    }
    assert!(c.bytes() <= MAX_SITE_BYTES + 4096, "{}", c.bytes());
    let mut there = |k: &PartitionKey, p: &str| {
        word(&c.find(k, &spec(p, &[]), PLAIN, mode, false)) == "good 200"
    };
    assert!(there(&k, "/39") && !there(&k, "/1"));
    assert!(there(&other, "/o"), "one site does not push out another");
    // Many full sites are too much together, and the one away longest goes.
    for site in ["c.test", "d.test", "e.test"] {
        for n in 0..15 {
            let s = spec(&format!("/{n}"), &[]);
            let k = key(site, site);
            c.put(&k, &s, PLAIN, mode, &answer(200, &headers, body));
        }
    }
    assert!(c.bytes() <= px_net::cache::MAX_BYTES);
    assert_eq!(
        word(&c.find(&k, &spec("/39", &[]), PLAIN, mode, false)),
        "nothing"
    );
    c.clear();
    assert_eq!((c.len(), c.bytes()), (0, 0));
}

type Log = Arc<Mutex<Vec<String>>>;

/// A server that keeps its things, and counts who asks. `/kept` is good for an hour,
/// `/asks` has to be asked about, `/page` is a page that says nothing.
fn serve() -> (SocketAddr, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Log::default();
    let log = seen.clone();
    std::thread::spawn(move || {
        for s in listener.incoming() {
            let Ok(mut s) = s else { return };
            let mut buf = vec![0u8; 16 << 10];
            let len = s.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..len]).to_lowercase();
            let mut words = req.split(' ');
            let line = (words.next(), words.next().unwrap_or("/").to_string());
            let asks = req.contains("if-none-match: \"1\"");
            let cookie = if req.contains("b=2") { "+cookie" } else { "" };
            let how = if asks { "?" } else { "" };
            let said = format!("{} {}{how}{cookie}", line.0.unwrap_or(""), line.1);
            log.lock().unwrap().push(said);
            let (status, headers, body) = match line.1.as_str() {
                "/kept" => (
                    "200 OK",
                    "Cache-Control: max-age=3600\r\nSet-Cookie: k=1\r\n\
                     Access-Control-Allow-Origin: *\r\n",
                    "kept",
                ),
                "/asks" if asks => ("304 Not Modified", "Set-Cookie: b=2\r\nX-New: 2\r\n", ""),
                "/asks" => ("200 OK", "ETag: \"1\"\r\nX-New: 1\r\nX-Old: 1\r\n", "asks"),
                "/moved" => (
                    "301 Moved Permanently",
                    "Cache-Control: max-age=3600\r\nLocation: /kept\r\n",
                    "",
                ),
                _ => ("200 OK", "Content-Type: text/html\r\n", "<p>page"),
            };
            let answer = format!(
                "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = s.write_all(answer.as_bytes());
        }
    });
    (addr, seen)
}

fn ask(url: &str, cache: CacheMode) -> ScriptFetch<'_> {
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
        cache,
    }
}

#[test]
fn a_site_need_not_say_it_twice() {
    use CacheMode as M;
    let (addr, seen) = serve();
    let session = WebSession::over(reader::wire(module_path!())).unwrap();
    let asked = || std::mem::take(&mut *seen.lock().unwrap());
    let on = |page: &str, url: &str, how: CacheMode| {
        let mut loader = session.loader();
        loader.connect_to(addr);
        loader.navigate(page).unwrap();
        asked();
        let got = loader.fetch(&ask(url, how), &Cancel::default());
        let body = got.map(|g| {
            let new = g.headers.iter().filter(|h| h.name == "x-new");
            let new = new.map(|h| String::from_utf8_lossy(&h.value).into_owned());
            let new = new.collect::<String>();
            format!("{}{new}", String::from_utf8_lossy(&g.body))
        });
        (body, asked())
    };
    let here = "http://site.test/";
    let kept = "http://site.test/kept";
    let ok = |s: &str, all: &[&str]| -> (Option<String>, Vec<String>) {
        (
            Some(s.to_string()),
            all.iter().map(|a| a.to_string()).collect(),
        )
    };
    let shown = |(b, l): (Result<String, LoadError>, Vec<String>)| (b.ok(), l);
    let not_here = on(here, kept, M::OnlyIfCached);
    assert!(matches!(
        not_here.0,
        Err(LoadError::Network(FetchError::NotHere))
    ));
    assert!(not_here.1.is_empty());
    assert_eq!(
        shown(on(here, kept, M::Default)),
        ok("kept", &["get /kept"])
    );
    assert_eq!(shown(on(here, kept, M::Default)), ok("kept", &[]));
    assert_eq!(shown(on(here, kept, M::OnlyIfCached)), ok("kept", &[]));
    assert_eq!(
        shown(on(here, kept, M::NoStore)),
        ok("kept", &["get /kept"])
    );
    assert_eq!(shown(on(here, kept, M::Reload)), ok("kept", &["get /kept"]));
    // By a redirect that is kept too.
    let moved = "http://site.test/moved";
    assert_eq!(
        shown(on(here, moved, M::Default)),
        ok("kept", &["get /moved"])
    );
    assert_eq!(shown(on(here, moved, M::Default)), ok("kept", &[]));
    // Another site asks for itself, and so does another way of asking.
    assert_eq!(
        shown(on("http://other.test/", kept, M::Default)),
        ok("kept", &["get /kept"])
    );
    // It is still what it was, but for what the server says now, a cookie included.
    let asks = "http://site.test/asks";
    assert_eq!(
        shown(on(here, asks, M::Default)),
        ok("asks1", &["get /asks"])
    );
    assert_eq!(
        shown(on(here, asks, M::Default)),
        ok("asks2", &["get /asks?"])
    );
    assert_eq!(
        shown(on(here, asks, M::Default)),
        ok("asks2", &["get /asks?+cookie"])
    );
    assert_eq!(shown(on(here, asks, M::ForceCache)), ok("asks2", &[]));
    assert!(session.state().cached().0 > 0);
    // Forgetting the cookies forgets this, for a server knows a reader by it as well.
    session.set_keep(None);
    assert_eq!(session.state().cached(), (0, 0));
    assert_eq!(
        shown(on(here, asks, M::Default)),
        ok("asks1", &["get /asks"])
    );
}

#[test]
fn a_page_that_is_loaded_again_is_asked_for() {
    let (addr, seen) = serve();
    let session = WebSession::over(reader::wire(module_path!())).unwrap();
    let go = |path: &str, anew: bool| {
        let mut loader = session.loader();
        loader.connect_to(addr);
        let ask = Ask {
            anew,
            ..Ask::for_url(&format!("http://site.test{path}"))
        };
        loader.navigate_to(&ask).unwrap();
        std::mem::take(&mut *seen.lock().unwrap())
    };
    assert_eq!(go("/kept", false), ["get /kept"]);
    assert!(go("/kept", false).is_empty());
    // It has no tag to ask by, so it comes whole.
    assert_eq!(go("/kept", true), ["get /kept"]);
    assert!(go("/kept", false).is_empty());
    assert_eq!(go("/page", false), ["get /page"]);
    assert_eq!(go("/page", false), ["get /page"]);
    assert_eq!(go("/asks", false), ["get /asks"]);
    assert_eq!(go("/asks", true), ["get /asks?"]);
}
