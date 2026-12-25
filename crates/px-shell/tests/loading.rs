#![cfg(feature = "testing")]

//! Loading in the background: web pages from a local server whose answers can
//! be held back.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use px_page::Local;
use px_paint::raster::Canvas;
use px_shell::web::Net;
use px_shell::{Shell, Target};
use px_ui::PlatformConfig;
use px_ui::geom::{Rect, Size};
use px_ui::input::{AppRequest, Button, CursorShape, Event, PointerEvent, PointerKind};
use px_ui::platform::{PlatformError, PlatformWindow};
use px_ui::theme::Theme;

#[derive(Default)]
struct Mock {
    redraws: usize,
    cursor: Option<CursorShape>,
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
    fn clipboard_write(&mut self, _: &str) {}
    fn clipboard_request_read(&mut self) {}
    fn window_action(&mut self, _: px_ui::input::WindowAction) {}
    fn request_redraw(&mut self) {
        self.redraws += 1;
    }
}

fn click(s: &mut Shell, w: &mut Mock, x: i32, y: i32) {
    for kind in [
        PointerKind::Move,
        PointerKind::Down(Button::Primary),
        PointerKind::Up(Button::Primary),
    ] {
        s.handle(w, Event::Pointer(PointerEvent::new(x, y, kind)));
    }
}

/// Let everything that is loading arrive.
fn settle(s: &mut Shell, w: &mut Mock) {
    let until = std::time::Instant::now() + Duration::from_secs(20);
    while let Some(wait) = s.poll(w) {
        assert!(std::time::Instant::now() < until, "a load never ended");
        std::thread::sleep(wait);
    }
    s.frame();
}

/// Paths that are not answered until they are let go.
#[derive(Default)]
struct Gate {
    held: Mutex<Vec<&'static str>>,
    asked: Mutex<Vec<String>>,
    change: Condvar,
}

impl Gate {
    fn hold(&self, path: &'static str) {
        self.held.lock().unwrap().push(path);
    }
    fn release(&self, path: &str) {
        self.held.lock().unwrap().retain(|p| *p != path);
        self.change.notify_all();
    }
    fn wait(&self, path: &str) {
        let held = self.held.lock().unwrap();
        let still = |h: &mut Vec<&str>| h.contains(&path);
        let limit = Duration::from_secs(20);
        drop(self.change.wait_timeout_while(held, limit, still).unwrap());
    }
}

fn page(path: &str) -> (&'static str, &'static [u8]) {
    match path {
        "/a" => (
            "text/html",
            b"<title>A</title><body style='margin:0'><p style='margin:0'>\
              <a href='/b#end'>to b to b to b to b</a></p><img src=/dot.png>",
        ),
        "/b" => (
            "text/html",
            b"<title>B</title><div style='height:3000px'></div><p id=end>end</p>\
              <div style='height:3000px'></div>",
        ),
        "/c" => ("text/html", b"<title>C</title><p>c"),
        "/later.js" => ("text/javascript", b"document.title += ' later'"),
        "/dot.png" | "/far.png" => (
            "image/svg+xml",
            b"<svg xmlns='http://www.w3.org/2000/svg' \
              width='40' height='40'><rect width='40' height='40' fill='red'/></svg>",
        ),
        _ => ("text/html", b"<title>nothing here</title>"),
    }
}

/// A page that comes in three parts, each of which waits for the gate of its number.
fn parts() -> [String; 3] {
    let far = "far ".repeat(400);
    [
        format!(
            "<!doctype html><title>First</title><script>let n = 0; \
             addEventListener('DOMContentLoaded', () => document.title += ' whole ' + ++n); \
             </script><script defer src=/later.js></script><!-- {far} --><body>\
             <p id=p>One</p><img src=/far.png><script>document.title += ' ran'</script><p>caf\u{e9}"
        ),
        "s are open</p><script>document.title = p.nextElementSibling.tagName + ' ' + \
         document.readyState + ' ' + document.body.lastElementChild.previousElementSibling \
         .textContent; onload = () => document.title += ' loaded'</script><p"
            .to_owned(),
        " title=last>End</p>".to_owned(),
    ]
}

/// Answer with [`parts`], or with the first two and an end that nobody announced.
fn in_parts(s: &mut impl Write, gate: &Gate, whole: bool) {
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n\
                Transfer-Encoding: chunked\r\n\r\n";
    let _ = s.write_all(head.as_bytes());
    let gates = ["/part1", "/part2", "/part3"];
    for (part, name) in parts().iter().zip(gates) {
        gate.wait(name);
        // The last sign of the first part comes with the next.
        let _ = s.write_all(format!("{:x}\r\n{part}\r\n", part.len()).as_bytes());
        if !whole && name == "/part2" {
            return;
        }
    }
    let _ = s.write_all(b"0\r\n\r\n");
}

fn site(gate: &Arc<Gate>) -> (Shell, Mock) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let gate = Arc::clone(gate);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { return };
            let gate = Arc::clone(&gate);
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                while let Ok(n @ 1..) = s.read(&mut buf) {
                    let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                    let path = req.split(' ').nth(1).unwrap_or("/").to_string();
                    gate.asked.lock().unwrap().push(path.clone());
                    gate.wait(&path);
                    if let "/parts" | "/cut" = path.as_str() {
                        in_parts(&mut s, &gate, path == "/parts");
                        if path == "/cut" {
                            return;
                        }
                        continue;
                    }
                    let (kind, body) = page(&path);
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\n\
                         Content-Length: {}\r\n\r\n",
                        body.len()
                    );
                    let _ = s.write_all(&[head.as_bytes(), body].concat());
                }
            });
        }
    });
    let mut net = Net::default();
    net.connect_to = Some(addr);
    let mut s = Shell::new(
        Size::new(900, 600),
        PlatformConfig::desktop(),
        Theme::Light,
        &[Target::web("http://site.test/a")],
        net,
        Box::new(Local::default()),
    );
    s.frame();
    (s, Mock::default())
}

fn go(s: &mut Shell, url: &str) {
    s.apply(AppRequest::Navigate(url.into()));
    s.frame();
}

/// Poll until `done`, without waiting for every load to end.
fn until(s: &mut Shell, w: &mut Mock, done: impl Fn(&Shell) -> bool) {
    let limit = Instant::now() + Duration::from_secs(20);
    while !done(s) {
        assert!(
            Instant::now() < limit,
            "it never happened: {:?}",
            s.tab_titles()
        );
        s.poll(w);
        s.frame();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn title(s: &Shell) -> String {
    s.tab_titles()
        .get(s.active_tab())
        .cloned()
        .unwrap_or_default()
}

#[test]
fn the_old_page_stays_until_the_new_one_is_here() {
    let gate = Arc::default();
    let (mut s, mut w) = site(&gate);
    // A new tab has nothing to show and says where it is going.
    assert_eq!(s.address_text(), "site.test/a");
    assert_eq!(title(&s), "site.test");
    settle(&mut s, &mut w);
    assert_eq!(title(&s), "A");
    assert!(w.redraws > 0);

    // By link: the page that is there keeps its own address.
    gate.hold("/b");
    let v = s.view();
    click(&mut s, &mut w, v.x + 10, v.y + 8);
    assert!(s.poll(&mut w).is_some(), "asked to be called again");
    assert_eq!(
        (title(&s), s.address_text()),
        ("A".into(), "site.test/a".into())
    );
    // The window answers meanwhile.
    s.handle(&mut w, Event::Resize(Size::new(700, 500)));
    assert!(s.frame().is_some());
    gate.release("/b");
    settle(&mut s, &mut w);
    assert_eq!(title(&s), "B");
    assert_eq!(s.address_text(), "site.test/b#end");
    assert!(s.scroll() > 2000, "at the fragment: {}", s.scroll());
    assert!(s.poll(&mut w).is_none(), "nothing left to wait for");

    // By address: what was typed is what is shown.
    gate.hold("/c");
    go(&mut s, "http://site.test/c");
    assert_eq!(
        (title(&s), s.address_text()),
        ("B".into(), "site.test/c".into())
    );
    gate.release("/c");
    settle(&mut s, &mut w);
    assert_eq!(title(&s), "C");
    // Back and back again before the first arrives: two pages, once.
    s.apply(AppRequest::Back);
    s.apply(AppRequest::Back);
    settle(&mut s, &mut w);
    assert_eq!(title(&s), "A");
    s.apply(AppRequest::Forward);
    settle(&mut s, &mut w);
    assert_eq!(title(&s), "B");
    assert!(s.scroll() > 2000, "where it was left: {}", s.scroll());
}

#[test]
fn a_page_is_shown_before_its_pictures() {
    let gate = Arc::<Gate>::default();
    gate.hold("/dot.png");
    let (mut s, mut w) = site(&gate);
    until(&mut s, &mut w, |s| title(s) == "A");
    let pictures = |s: &Shell| s.picture_count();
    assert_eq!(pictures(&s), 0);
    assert!(s.is_loading());
    gate.release("/dot.png");
    settle(&mut s, &mut w);
    assert_eq!((title(&s).as_str(), pictures(&s)), ("A", 1));
    assert_eq!(s.history_len(), 1);
}

#[test]
fn a_page_is_shown_while_it_comes() {
    let gate = Arc::<Gate>::default();
    let (mut s, mut w) = site(&gate);
    settle(&mut s, &mut w);
    for g in ["/part2", "/part3"] {
        gate.hold(g);
    }
    go(&mut s, "http://site.test/parts");
    // What is there of it runs, and what that needs is fetched.
    until(&mut s, &mut w, |s| {
        let asked = gate.asked.lock().unwrap();
        title(s) == "First ran" && asked.iter().any(|a| a == "/far.png")
    });
    assert!(s.is_loading());
    assert_eq!(s.address_text(), "site.test/parts");
    gate.release("/part2");
    let so_far = "IMG loading caf\u{e9}s are open";
    until(&mut s, &mut w, |s| title(s) == so_far);
    gate.release("/part3");
    settle(&mut s, &mut w);
    assert_eq!(title(&s), format!("{so_far} later whole 1 loaded"));
    assert_eq!(s.history_len(), 2);

    // What there is of one whose connection breaks is what there is.
    go(&mut s, "http://site.test/cut");
    settle(&mut s, &mut w);
    assert_eq!(title(&s), format!("{so_far} later whole 1 loaded"));
    assert!(!s.is_loading());

    // The reader can make do with it too.
    gate.hold("/part2");
    go(&mut s, "http://site.test/parts");
    until(&mut s, &mut w, |s| title(s) == "First ran");
    s.apply(AppRequest::Stop);
    settle(&mut s, &mut w);
    assert_eq!(s.address_text(), "site.test/parts");
    assert!(title(&s).starts_with("First ran"), "{}", title(&s));
    gate.release("/part2");
    settle(&mut s, &mut w);
    assert!(title(&s).starts_with("First ran"), "{}", title(&s));
}

#[test]
fn stopping_leaves_everything_as_it_was() {
    let gate = Arc::<Gate>::default();
    let (mut s, mut w) = site(&gate);
    settle(&mut s, &mut w);
    gate.hold("/b");
    go(&mut s, "http://site.test/b");
    s.apply(AppRequest::Stop);
    s.frame();
    assert!(s.poll(&mut w).is_none());
    assert_eq!(
        (title(&s), s.address_text()),
        ("A".into(), "site.test/a".into())
    );
    assert_eq!(s.history_len(), 1);
    // A newer page is not overtaken by an older one.
    go(&mut s, "http://site.test/b");
    go(&mut s, "http://site.test/c");
    gate.release("/b");
    settle(&mut s, &mut w);
    std::thread::sleep(Duration::from_millis(100));
    settle(&mut s, &mut w);
    assert_eq!(title(&s), "C");
    // A tab that never had a page says that it was stopped.
    gate.hold("/slow");
    s.open_tab(Target::web("http://site.test/slow"));
    s.apply(AppRequest::Stop);
    s.frame();
    assert_eq!(title(&s), "This could not be opened");
    // Closing a tab lets go of what it was loading.
    s.apply(AppRequest::Reload);
    let id = s.tab_ids()[1];
    s.apply(AppRequest::CloseTab(id));
    assert!(s.poll(&mut w).is_none());
}
