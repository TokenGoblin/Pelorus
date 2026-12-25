#![cfg(feature = "testing")]

//! A server that asks for a name and a password by itself (ADR 109).

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use px_page::Local;
use px_paint::raster::Canvas;
use px_shell::web::Net;
use px_shell::{Shell, Target};
use px_ui::PlatformConfig;
use px_ui::geom::{Rect, Size};
use px_ui::input::{AppRequest, CursorShape, Event, Key, KeyEvent, Modifiers};
use px_ui::platform::{PlatformError, PlatformWindow};
use px_ui::saying::Wanted;
use px_ui::theme::Theme;

#[derive(Default)]
struct Mock {
    redraws: usize,
    cursor: Option<CursorShape>,
    copied: Vec<String>,
}

impl PlatformWindow for Mock {
    fn config(&self) -> PlatformConfig {
        PlatformConfig::desktop()
    }
    fn size(&self) -> Size {
        Size::new(900, 600)
    }
    fn present(&mut self, _: &Canvas, _: Rect) -> Result<(), PlatformError> {
        Ok(())
    }
    fn set_cursor(&mut self, s: CursorShape) {
        self.cursor = Some(s);
    }
    fn set_ime_allowed(&mut self, _: bool) {}
    fn set_ime_cursor_area(&mut self, _: Rect) {}
    fn clipboard_write(&mut self, t: &str) {
        self.copied.push(t.to_owned());
    }
    fn clipboard_request_read(&mut self) {}
    fn window_action(&mut self, _: px_ui::input::WindowAction) {}
    fn request_redraw(&mut self) {
        self.redraws += 1;
    }
}

/// Poll until `done`, without waiting for every load to end.
fn until(s: &mut Shell, w: &mut Mock, done: impl Fn(&Shell) -> bool) {
    let limit = Instant::now() + Duration::from_secs(20);
    while !done(s) {
        assert!(Instant::now() < limit, "it never happened");
        s.poll(w);
        s.frame();
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// What was asked for: the host, the path, and what it said of who asks.
type Seen = Arc<Mutex<Vec<(String, String, String)>>>;

/// What is to be told for `/cam`, and for `/still` once it has made up something new.
const CAM: &str = "5622fa17ee5475de5d388b43837b0251";
const STILL: &str = "4ac59ad5515fa250a6792278312d5146";

/// Lets in who says `me` and `open: sesame`, but to `/other`, which wants to be asked otherwise.
fn serve() -> (SocketAddr, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Seen::default();
    let log = Arc::clone(&seen);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { return };
            let mut buf = [0u8; 8192];
            let n = s.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let path = req.split(' ').nth(1).unwrap_or("/").to_owned();
            let said = |name: &str| {
                let mut lines = req.lines();
                let line = lines.find_map(|l| l.strip_prefix(name));
                line.unwrap_or("").trim().to_owned()
            };
            let who = said("Authorization:");
            log.lock()
                .unwrap()
                .push((said("Host:"), path.clone(), who.clone()));
            // `me:open: sesame`
            let (status, body) = match (path.as_str(), who.as_str()) {
                ("/other", _) => ("401 No\r\nWWW-Authenticate: Negotiate", ""),
                ("/cam", w) if w.contains(CAM) => ("200 OK", "<title>Cam</title><img src=/still>"),
                ("/cam", _) => (
                    "401 No\r\nWWW-Authenticate: Basic realm=\"cam\"\r\n\
                     WWW-Authenticate: Digest realm=\"cam\", nonce=\"one\"",
                    "",
                ),
                ("/still", w) if w.contains(STILL) => ("200 OK", ""),
                ("/still", _) => (
                    "401 No\r\nWWW-Authenticate: Digest realm=\"cam\", nonce=\"two\", stale=true",
                    "",
                ),
                (_, "Basic bWU6b3Blbjogc2VzYW1l") => (
                    "200 OK",
                    "<title>In</title><img src=/pic><img src=http://other.test/far>",
                ),
                _ => (
                    "401 No\r\nWWW-Authenticate: Basic realm=\"Type your bank password\"",
                    "<title>Out</title>Go away",
                ),
            };
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n",
                body.len()
            );
            let _ = s.write_all((head + body).as_bytes());
        }
    });
    (addr, seen)
}

struct Window {
    s: Shell,
    w: Mock,
    seen: Seen,
}

fn window(url: &str) -> Window {
    let (addr, seen) = serve();
    let mut net = Net::default();
    net.connect_to = Some(addr);
    let s = Shell::new(
        Size::new(900, 600),
        PlatformConfig::desktop(),
        Theme::Light,
        &[Target::web(url)],
        net,
        Box::new(Local::default()),
    );
    let mut w = Window {
        s,
        w: Mock::default(),
        seen,
    };
    w.settle();
    w
}

impl Window {
    fn settle(&mut self) {
        until(&mut self.s, &mut self.w, |s| !s.is_loading());
        self.s.frame();
    }

    fn key(&mut self, k: Key, ctrl: bool) {
        let mods = Modifiers {
            ctrl,
            ..Modifiers::default()
        };
        self.s
            .handle(&mut self.w, Event::Key(KeyEvent::with(k, mods)));
        self.settle();
    }

    /// Type this over what is there and press Enter.
    fn say(&mut self, text: &str) {
        self.s.handle(&mut self.w, Event::Text(text.to_owned()));
        std::thread::sleep(Duration::from_millis(520));
        self.key(Key::Enter, false);
    }

    /// What is wanted, and the words that go with it.
    fn asked(&self) -> Option<(Wanted, String)> {
        let said = self.s.chrome().saying().said()?;
        assert_eq!(said.site, "http://site.test");
        Some((said.wanted.clone(), said.text.clone()))
    }

    /// Who the last question to this path said it was from.
    fn who(&self, path: &str) -> Option<String> {
        let seen = self.seen.lock().unwrap();
        let last = seen.iter().rev().find(|(_, p, _)| p == path);
        last.map(|(_, _, who)| who.clone())
    }
}

#[test]
fn a_server_that_asks_who_it_is_is_told_by_the_reader() {
    let plain = px_brand::ui::TOLD_PLAIN;
    let mut p = window("http://site.test/one");
    // The words are ours: what the server calls itself is not repeated.
    assert_eq!(p.asked(), Some((Wanted::Name, plain.into())));
    assert_eq!(p.s.tab_titles().remove(0), "Out");
    p.say("me");
    assert_eq!(p.asked(), Some((Wanted::Password, plain.into())));
    assert_eq!(p.who("/one").as_deref(), Some(""));

    // It is not seen, and not to be had.
    p.s.handle(&mut p.w, Event::Text("wrong".into()));
    let seen = p.s.chrome().saying().seen().unwrap();
    assert_eq!(seen.text(), "\u{2022}".repeat(5));
    p.key(Key::Char('a'), true);
    p.key(Key::Char('c'), true);
    p.key(Key::Char('x'), true);
    assert!(p.w.copied.is_empty());
    assert_eq!(p.s.chrome().saying().edit().unwrap().text(), "wrong");
    std::thread::sleep(Duration::from_millis(520));
    p.key(Key::Enter, false);
    assert_eq!(p.who("/one").as_deref(), Some("Basic bWU6d3Jvbmc="));
    let (wanted, text) = p.asked().unwrap();
    assert_eq!(wanted, Wanted::Name);
    assert!(text.starts_with(px_brand::ui::NOT_LET_IN), "{text}");

    p.say("me");
    p.say("open: sesame");
    assert_eq!(
        (p.asked(), p.s.tab_titles().remove(0)),
        (None, "In".to_string())
    );
    let known = p.who("/one").unwrap();
    // What the page needs of the same server has it too, and nobody else.
    assert_eq!(p.who("/pic"), Some(known.clone()));
    assert_eq!(p.who("/far").as_deref(), Some(""));
    p.s.apply(AppRequest::Navigate("http://site.test/two".into()));
    p.settle();
    assert_eq!((p.asked(), p.who("/two")), (None, Some(known)));
}

#[test]
fn who_does_not_say_sees_what_the_server_has_for_them() {
    let mut p = window("http://site.test/one");
    std::thread::sleep(Duration::from_millis(520));
    p.key(Key::Escape, false);
    assert_eq!(
        (p.asked(), p.s.tab_titles().remove(0)),
        (None, "Out".to_string())
    );
    // It is asked again when they ask again.
    p.s.apply(AppRequest::Reload);
    p.settle();
    assert!(p.asked().is_some());
    // One that wants it another way is not told in this one.
    p.s.apply(AppRequest::Navigate("http://site.test/other".into()));
    p.settle();
    assert_eq!(p.asked(), None);
}

/// As cameras do (ADR 114).
#[test]
fn a_server_that_does_not_want_the_password_as_it_is_is_told_so() {
    let hidden = px_brand::ui::TOLD_HIDDEN;
    let mut p = window("http://site.test/cam");
    assert_eq!(p.asked(), Some((Wanted::Name, hidden.into())));
    p.say("me");
    assert_eq!(p.asked(), Some((Wanted::Password, hidden.into())));
    p.say("wrong");
    let (_, text) = p.asked().unwrap();
    assert_eq!(text, format!("{}\n{hidden}", px_brand::ui::NOT_LET_IN));
    p.say("me");
    p.say("open: sesame");
    assert_eq!(
        (p.asked(), p.s.tab_titles().remove(0)),
        (None, "Cam".to_string())
    );
    // It wanted something new for the picture, and was told without anybody being asked.
    let seen = Arc::clone(&p.seen);
    until(&mut p.s, &mut p.w, |_| {
        let seen = seen.lock().unwrap();
        seen.iter()
            .any(|(_, p, w)| p == "/still" && w.contains(STILL))
    });
    let seen = seen.lock().unwrap();
    assert_eq!(seen.iter().filter(|(_, p, _)| p == "/still").count(), 2);
    assert!(seen.iter().all(|(_, _, w)| !w.starts_with("Basic")));
}
