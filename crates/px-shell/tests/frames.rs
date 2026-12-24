#![cfg(feature = "testing")]

//! Pages in the frames of other pages, in the window (ADR 065).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use px_page::Local;
use px_paint::raster::Canvas;
use px_shell::web::Net;
use px_shell::{Location, Shell, Target};
use px_ui::PlatformConfig;
use px_ui::geom::{Rect, Size};
use px_ui::input::{
    Button, CursorShape, Event, Key, KeyEvent, PointerEvent, PointerKind, WheelEvent, WindowAction,
};
use px_ui::platform::{PlatformError, PlatformWindow};

mod common;

type Log = Arc<Mutex<Vec<String>>>;

/// Sites that answer with what is written here: the address, more headers, and the body.
fn serve(all: &[(&str, &str, &str)]) -> (SocketAddr, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let all: HashMap<String, (String, String)> = all
        .iter()
        .map(|(at, head, body)| ((*at).into(), ((*head).into(), (*body).into())))
        .collect();
    let all = Arc::new(all);
    let log = Log::default();
    let seen = Arc::clone(&log);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { return };
            let (all, log) = (Arc::clone(&all), Arc::clone(&log));
            std::thread::spawn(move || {
                let mut buf = vec![0u8; 16384];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let host = req.lines().find_map(|l| l.strip_prefix("Host: "));
                let path = req.split(' ').nth(1).unwrap_or("/");
                let at = format!("{}{path}", host.unwrap_or("").trim());
                log.lock().unwrap().push(at.clone());
                let (head, body) = match all.get(&at) {
                    Some((h, b)) => (format!("200 OK{h}"), b.as_str()),
                    None => ("404 Not Found".to_string(), "<p>nothing"),
                };
                let _ = write!(
                    s,
                    "HTTP/1.1 {head}\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\
                     Connection: close\r\n\r\n{body}",
                    body.len()
                );
            });
        }
    });
    (addr, seen)
}

#[derive(Default)]
struct Hand {
    cursor: Option<CursorShape>,
    copied: Option<String>,
}

impl PlatformWindow for Hand {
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
        self.copied = Some(t.to_string());
    }
    fn clipboard_request_read(&mut self) {}
    fn window_action(&mut self, _: WindowAction) {}
    fn request_redraw(&mut self) {}
}

struct Reader {
    shell: Shell,
    pages: Local,
    hand: Hand,
}

impl Reader {
    fn at(addr: SocketAddr, url: &str) -> Reader {
        let mut net = Net::default();
        net.connect_to = Some(addr);
        let (shell, pages) = common::window(net, &[Target::web(url)]);
        let mut r = Reader {
            shell,
            pages,
            hand: Hand::default(),
        };
        r.settle();
        r
    }

    /// Go on until nothing is on its way.
    fn settle(&mut self) {
        let until = std::time::Instant::now() + Duration::from_secs(30);
        self.shell.frame();
        let mut still = 0;
        while still < 3 {
            assert!(std::time::Instant::now() < until, "it never ended");
            let busy = self.shell.poll(&mut self.hand).is_some_and(|_| {
                self.shell.is_loading() || self.shell.poll(&mut self.hand).is_some()
            });
            still = if busy { 0 } else { still + 1 };
            std::thread::sleep(Duration::from_millis(2));
        }
        self.shell.frame();
    }

    /// The colour at a point of the page area.
    fn colour(&mut self, x: i32, y: i32) -> [u8; 3] {
        let v = self.shell.view();
        let c = self.shell.frame().unwrap();
        let p = c.pixel((v.x + x) as u32, (v.y + y) as u32).unwrap();
        [p[0], p[1], p[2]]
    }

    fn pointer(&mut self, x: i32, y: i32, kind: PointerKind) {
        let v = self.shell.view();
        let e = PointerEvent::new(v.x + x, v.y + y, kind);
        self.shell.handle(&mut self.hand, Event::Pointer(e));
    }

    fn click(&mut self, x: i32, y: i32) {
        for kind in [
            PointerKind::Move,
            PointerKind::Down(Button::Primary),
            PointerKind::Up(Button::Primary),
        ] {
            self.pointer(x, y, kind);
        }
        self.settle();
    }

    fn wheel(&mut self, x: i32, y: i32, dy: i32) {
        let v = self.shell.view();
        let e = WheelEvent::new(v.x + x, v.y + y, 0, dy);
        self.shell.handle(&mut self.hand, Event::Wheel(e));
        self.shell.frame();
    }

    fn address(&self) -> String {
        match self.shell.active_location() {
            Some(Location::Web(u)) => u.clone(),
            _ => String::new(),
        }
    }

    /// The markup of the pages in the frames.
    fn framed(&self) -> Vec<String> {
        let all = self.shell.framed_pages().into_iter();
        all.map(|p| self.pages.look(p, |v| v.loaded().0.to_string()))
            .collect()
    }
}

const RED: [u8; 3] = [255, 0, 0];
const LIME: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];
const WHITE: [u8; 3] = [255, 255, 255];

const STYLE: &str = "<!doctype html><style>body { margin: 0 } iframe { border: 0; \
     display: block } a { display: block; height: 20px }</style>";

fn page(rest: &str) -> String {
    format!("{STYLE}{rest}")
}

#[test]
fn a_page_shows_what_is_in_its_frames_and_what_is_over_them() {
    let outer = page(
        "<iframe src=//b.test/in style='width:200px;height:100px'></iframe>\
         <div style='position:absolute;left:50px;top:50px;width:20px;height:20px;\
         background:#0f0'></div><iframe src=//b.test/clear style='width:100px;height:50px;\
         background:#00f'></iframe><iframe style='width:100px;height:50px;opacity:0.5' \
         src=//b.test/in></iframe><div style='height:2000px'></div>",
    );
    let (addr, _) = serve(&[
        ("a.test/", "", &outer),
        ("b.test/in", "", &page("<body style='background:red'>")),
        (
            "b.test/clear",
            "",
            &page("<div style='width:20px;height:50px;background:#0f0'>"),
        ),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    assert_eq!(r.shell.frame_count(), 3);
    assert_eq!(r.colour(10, 10), RED);
    assert_eq!(r.colour(199, 99), RED);
    assert_eq!(r.colour(201, 10), WHITE);
    assert_eq!(r.colour(55, 55), LIME, "over it");
    // Where a page draws nothing, what is behind its frame shows.
    assert_eq!((r.colour(10, 110), r.colour(50, 110)), (LIME, BLUE));
    let [red, green, blue] = r.colour(10, 160);
    assert!(red == 255 && (126..=129).contains(&green) && green == blue);
    // They go with the page.
    r.shell.set_scroll(80);
    assert_eq!((r.colour(10, 10), r.colour(10, 30)), (RED, LIME));
}

#[test]
fn a_link_in_a_frame_changes_the_frame_and_one_for_the_page_the_page() {
    let inner = page(
        "<a href=/two>two</a><a href=//a.test/other target=_top>top</a>\
         <a href=//c.test/new target=_blank>new</a>",
    );
    let (addr, _) = serve(&[
        (
            "a.test/",
            "",
            &page(
                "<a href=//b.test/three target=side>three</a>\
                 <iframe name=side src=//b.test/one width=300 height=200></iframe>",
            ),
        ),
        ("a.test/other", "", "<title>Other</title>"),
        ("b.test/one", "", &inner),
        ("b.test/two", "", &page("<body style='background:red'>")),
        ("b.test/three", "", &inner),
        ("c.test/new", "", "<title>New</title>"),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    r.pointer(5, 25, PointerKind::Move);
    assert_eq!(r.hand.cursor, Some(CursorShape::Pointer));
    r.pointer(5, 150, PointerKind::Move);
    assert_eq!(r.hand.cursor, Some(CursorShape::Default));
    r.click(5, 25);
    assert_eq!(r.colour(5, 150), RED);
    assert_eq!(r.address(), "http://a.test/");
    assert_eq!(r.shell.history_len(), 1);
    // A link beside the frame that names it.
    r.click(5, 5);
    assert_eq!(r.colour(5, 150), WHITE);
    assert_eq!(r.address(), "http://a.test/");
    r.click(5, 65);
    assert_eq!(r.shell.tab_titles().len(), 2);
    assert_eq!(r.address(), "http://c.test/new");
    let first = r.shell.tab_ids()[0];
    r.shell.apply(px_ui::input::AppRequest::ActivateTab(first));
    r.settle();
    r.click(5, 45);
    assert_eq!(r.address(), "http://a.test/other");
    assert_eq!(r.shell.history_len(), 2);
}

#[test]
fn the_wheel_goes_on_where_a_frame_ends() {
    let (addr, _) = serve(&[
        (
            "a.test/",
            "",
            &page(
                "<iframe src=//b.test/ width=300 height=200></iframe>\
                 <div style='height:3000px'></div>",
            ),
        ),
        (
            "b.test/",
            "",
            &page(
                "<div style='height:300px;background:red'></div>\
                 <div style='height:100px;background:#0f0'></div>",
            ),
        ),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    r.wheel(10, 10, 150);
    assert_eq!((r.shell.scroll(), r.colour(10, 160)), (0, LIME));
    // As far as it goes, and then the page.
    r.wheel(10, 10, 100);
    assert_eq!(r.shell.scroll(), 0);
    r.wheel(10, 10, 30);
    assert_eq!(r.shell.scroll(), 30);
    // Nobody turned it: nothing moves.
    let inner = r.shell.framed_pages()[0];
    r.pages.pretend(px_ipc::page::FromPage::Unscrolled {
        page: inner,
        by: (0, 500),
    });
    r.settle();
    assert_eq!(r.shell.scroll(), 30);
}

#[test]
fn what_is_typed_goes_where_the_reader_pressed() {
    let field = "<input style='display:block;margin:0;width:200px;height:20px'>";
    let (addr, _) = serve(&[
        (
            "a.test/",
            "",
            &page(&format!(
                "{field}<iframe src=//b.test/ width=300 height=100></iframe>"
            )),
        ),
        ("b.test/", "", &page(field)),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    r.click(10, 30);
    r.shell.handle(&mut r.hand, Event::Text("inside".into()));
    for key in ['a', 'c'] {
        let mut k = KeyEvent::new(Key::Char(key));
        k.mods.ctrl = true;
        r.shell.handle(&mut r.hand, Event::Key(k));
    }
    assert_eq!(r.hand.copied.as_deref(), Some("inside"));
    r.click(10, 10);
    r.shell.handle(&mut r.hand, Event::Text("out".into()));
    for key in ['a', 'c'] {
        let mut k = KeyEvent::new(Key::Char(key));
        k.mods.ctrl = true;
        r.shell.handle(&mut r.hand, Event::Key(k));
    }
    assert_eq!(r.hand.copied.as_deref(), Some("out"));
}

#[test]
fn frames_in_frames_end_somewhere() {
    let (addr, log) = serve(&[
        (
            "a.test/",
            "",
            "<iframe src=//b.test/></iframe><iframe src='/#x'></iframe>",
        ),
        ("b.test/", "", "<iframe src=//a.test/></iframe><p>b"),
        // One that is another each time.
        ("c.test/", "", "<iframe src=/1></iframe>"),
        ("c.test/1", "", "<iframe src=/2></iframe>"),
        ("c.test/2", "", "<iframe src=/3></iframe>"),
        ("c.test/3", "", "<iframe src=/4></iframe>"),
        ("c.test/4", "", "<iframe src=/5></iframe>"),
        ("c.test/5", "", "<iframe src=/6></iframe>"),
        ("c.test/6", "", "<iframe src=/7></iframe>"),
        ("c.test/7", "", "<iframe src=/8></iframe>"),
        ("c.test/8", "", "<iframe src=/9></iframe>"),
    ]);
    let r = Reader::at(addr, "http://a.test/");
    assert_eq!(r.shell.frame_count(), 1);
    assert_eq!(*log.lock().unwrap(), ["a.test/", "b.test/"]);
    drop(r);
    let r = Reader::at(addr, "http://c.test/");
    assert_eq!(r.shell.frame_count(), 8);
    assert!(!log.lock().unwrap().contains(&"c.test/9".to_string()));
}

#[test]
fn what_may_not_be_in_a_frame_is_not() {
    let (addr, log) = serve(&[
        (
            "a.test/",
            "",
            "<iframe src=//b.test/></iframe><iframe src=//px.ads.linkedin.com/x></iframe>\
             <iframe src=javascript:1></iframe><iframe src=file:///etc/hosts></iframe>",
        ),
        ("b.test/", "\r\nX-Frame-Options: DENY", "<p>secret"),
    ]);
    let r = Reader::at(addr, "http://a.test/");
    let all = r.framed();
    assert_eq!(all.len(), 1, "{all:?}");
    assert!(!all[0].contains("secret") && all[0].contains("could not be opened"));
    assert_eq!(r.shell.tracker_count(), 1);
    assert!(!log.lock().unwrap().iter().any(|l| l.contains("linkedin")));
}

#[test]
fn a_page_is_whole_when_its_frames_are() {
    let (addr, _) = serve(&[
        (
            "a.test/",
            "",
            "<script>var s = []; onload = () => { s.push('page'); document.title = s }; \
             </script><iframe onload='s.push(1)' src=//b.test/></iframe>\
             <iframe onload='s.push(2)'></iframe>\
             <iframe onload='s.push(3)' srcdoc='<p>x'></iframe>",
        ),
        ("b.test/", "", "<p>b"),
    ]);
    let r = Reader::at(addr, "http://a.test/");
    let titles = r.shell.tab_titles();
    assert!(titles[0].ends_with(",page"), "{titles:?}");
    for n in ["1", "2", "3"] {
        assert!(titles[0].contains(n), "{titles:?}");
    }
}

#[test]
fn a_page_written_in_another_is_of_its_origin() {
    let (addr, log) = serve(&[
        (
            "a.test/x/",
            "",
            "<iframe srcdoc='<title>w</title><img src=i.png><script>\
             localStorage.a = location + document.baseURI</script>'></iframe>\
             <iframe sandbox=allow-scripts srcdoc='<img src=j.png><script>\
             try { localStorage.b = 1 } catch (e) { new Image().src = e.name }</script>'>\
             </iframe><iframe sandbox srcdoc='<script>new Image().src = 1</script>'></iframe>",
        ),
        (
            "a.test/y",
            "",
            "<script>document.title = localStorage.a + '/' + localStorage.b</script>",
        ),
    ]);
    let mut r = Reader::at(addr, "http://a.test/x/");
    let mut asked = log.lock().unwrap().clone();
    asked.sort();
    assert_eq!(
        asked,
        [
            "a.test/x/",
            "a.test/x/SecurityError",
            "a.test/x/i.png",
            "a.test/x/j.png"
        ]
    );
    r.shell
        .apply(px_ui::input::AppRequest::Navigate("http://a.test/y".into()));
    r.settle();
    assert_eq!(
        r.shell.tab_titles(),
        ["about:srcdochttp://a.test/x//undefined"]
    );
}

#[test]
fn a_frame_far_down_waits_until_it_is_nearly_seen_if_it_says_so() {
    let (addr, log) = serve(&[
        (
            "a.test/",
            "",
            "<div style='height:5000px'></div><iframe loading=lazy src=//b.test/></iframe>",
        ),
        ("b.test/", "", "<p>b"),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    assert_eq!(*log.lock().unwrap(), ["a.test/"]);
    r.shell.set_scroll(4000);
    r.settle();
    assert_eq!(*log.lock().unwrap(), ["a.test/", "b.test/"]);
}

/// What a page that listens writes into its title.
const LISTEN: &str = "var s = []; onmessage = e => { s.push(e.origin + ':' + \
     JSON.stringify(e.data)); document.title = s; heard?.(e) }; var heard;";

#[test]
fn pages_tell_each_other_what_they_mean_to() {
    let outer = format!(
        "<script>{LISTEN} heard = e => {{ \
           if (e.source === f.contentWindow && e.data.hello) \
             e.source.postMessage({{ back: [1, , new Date(5)], me: e.data }}, e.origin) }}; \
         </script><iframe id=f name=inner src=//b.test/></iframe>\
         <script>f.contentWindow.postMessage('early', 'http://other.test');\
         s.push(frames.length, window[0] === f.contentWindow, inner === window[0], \
           f.contentDocument, parent === window, top === self)</script>"
    );
    let inner = format!(
        "<script>{LISTEN} heard = e => parent.postMessage({{ got: e.data.back.length, \
           hole: 1 in e.data.back, date: e.data.back[2].getTime(), \
           same: e.source === parent && parent === top && top !== window, name }}, '*'); \
         for (const f of [() => parent.document, () => parent.location.href, \
             () => parent.postMessage(() => 1, '*'), () => parent.postMessage(1, 'x')]) \
           try {{ f(); s.push('no') }} catch (e) {{ s.push(e.name) }} \
         parent.postMessage({{ hello: s }}, 'http://a.test'); \
         parent.postMessage('not for you', 'http://c.test'); \
         </script>"
    );
    let (addr, _) = serve(&[("a.test/", "", &outer), ("b.test/", "", &inner)]);
    let r = Reader::at(addr, "http://a.test/");
    let titles = r.shell.tab_titles();
    assert_eq!(
        titles[0],
        "1,true,true,,true,true,\
         http://b.test:{\"hello\":[\"SecurityError\",\"SecurityError\",\"DataCloneError\",\
         \"SyntaxError\"]},\
         http://b.test:{\"got\":3,\"hole\":false,\"date\":5,\"same\":true,\"name\":\"inner\"}"
    );
}

#[test]
fn a_frame_moves_the_page_only_when_the_reader_does_something_in_it() {
    let (addr, _) = serve(&[
        (
            "a.test/",
            "",
            &page("<iframe src=//b.test/ width=300 height=100></iframe>"),
        ),
        (
            "b.test/",
            "",
            &page(
                "<script>top.location = 'http://b.test/ad'; open('http://b.test/pop');\
                 onclick = () => { top.location = '/chosen' }</script>x",
            ),
        ),
        ("b.test/chosen", "", "<title>chosen</title>"),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    assert_eq!(r.address(), "http://a.test/");
    assert_eq!(r.shell.tab_titles().len(), 1);
    r.click(100, 50);
    assert_eq!(r.address(), "http://b.test/chosen");
}

#[test]
fn a_window_that_a_script_opens_is_a_tab_when_the_reader_asked_for_it() {
    let (addr, _) = serve(&[
        (
            "a.test/",
            "",
            &page(
                "<script>open('/pop'); onclick = () => { \
                 document.title = String(open('/more', 'w', 'width=9')) }</script>x",
            ),
        ),
        ("a.test/more", "", "<title>more</title>"),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    r.click(100, 50);
    assert_eq!(r.shell.tab_titles(), ["null", "more"]);
    assert_eq!(r.address(), "http://a.test/more");
}

#[test]
fn the_databases_of_another_site_in_a_frame_are_kept_apart() {
    let keep = "<script>const r = indexedDB.open('n');\
         r.onupgradeneeded = () => r.result.createObjectStore('s');\
         r.onsuccess = () => { const s = r.result.transaction('s', 'readwrite').objectStore('s');\
           s.count().onsuccess = e => { const n = e.target.result + 1; s.put(1, n);\
             parent.postMessage(n, '*') } }</script>";
    let outer = format!("<script>{LISTEN}</script><iframe src=//b.test/></iframe>");
    let (addr, _) = serve(&[
        ("a.test/", "", &outer),
        ("c.test/", "", &outer),
        ("b.test/", "", keep),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    let mut said = r.shell.tab_titles();
    for to in ["http://c.test/", "http://a.test/"] {
        r.shell.apply(px_ui::input::AppRequest::Navigate(to.into()));
        r.settle();
        said.extend(r.shell.tab_titles());
    }
    let n = |n: u32| format!("http://b.test:{n}");
    assert_eq!(said, [n(1), n(1), n(2)]);
}

#[test]
fn what_another_site_keeps_in_a_frame_is_kept_apart() {
    let keep = "<script>localStorage.n = (localStorage.n || 0) * 1 + 1; \
         parent.postMessage(localStorage.n, '*')</script>";
    let outer = format!("<script>{LISTEN}</script><iframe src=//b.test/></iframe>");
    let (addr, _) = serve(&[
        ("a.test/", "", &outer),
        ("c.test/", "", &outer),
        ("b.test/", "", keep),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    let mut said = r.shell.tab_titles();
    for to in ["http://c.test/", "http://a.test/"] {
        r.shell.apply(px_ui::input::AppRequest::Navigate(to.into()));
        r.settle();
        said.extend(r.shell.tab_titles());
    }
    let n = |n: u32| format!("http://b.test:\"{n}\"");
    assert_eq!(said, [n(1), n(1), n(2)]);
}
