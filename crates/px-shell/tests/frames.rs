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
    AppRequest, Button, CursorShape, Event, Key, KeyEvent, PointerEvent, PointerKind, WheelEvent,
    WindowAction,
};
use px_ui::platform::{PlatformError, PlatformWindow};

mod common;

type Log = Arc<Mutex<Vec<String>>>;

/// Sites that answer with what is written here: the address, more headers, and the body.
fn serve(all: &[(&str, &str, &str)]) -> (SocketAddr, Log) {
    serve_and_note(all, |at, _| at.to_owned())
}

/// The same, with something else noted of each request than its address.
fn serve_and_note(all: &[(&str, &str, &str)], note: fn(&str, &str) -> String) -> (SocketAddr, Log) {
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
                log.lock().unwrap().push(note(&at, &req));
                let (head, body) = match all.get(&at) {
                    Some((h, b)) => (format!("200 OK{h}"), b.as_str()),
                    None => ("404 Not Found".to_string(), "<p>nothing"),
                };
                let kind = match head.contains("Content-Type") {
                    true => "",
                    false => "Content-Type: text/html\r\n",
                };
                let _ = write!(
                    s,
                    "HTTP/1.1 {head}\r\n{kind}Content-Length: {}\r\n\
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
        while still < 60 {
            assert!(
                std::time::Instant::now() < until,
                "it never ended: {:?}",
                self.shell.tab_titles()
            );
            // One that only waits for its time is as good as still, if it goes on so.
            let next = self.shell.poll(&mut self.hand);
            still = match next.and_then(|_| self.shell.poll(&mut self.hand)) {
                _ if self.shell.is_loading() => 0,
                None => still + 20,
                Some(d) if d >= Duration::from_millis(100) => still + 1,
                Some(_) => 0,
            };
            std::thread::sleep(Duration::from_millis(2));
        }
        self.shell.frame();
    }

    /// Go on until the tabs are called this. A page of its own that waits for a moment may take
    /// many on a computer that has much to do.
    fn settle_to(&mut self, titles: &[&str]) {
        for _ in 0..1000 {
            self.settle();
            if self.shell.tab_titles() == titles {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(self.shell.tab_titles(), titles);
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
    assert_eq!(r.shell.history_len(), 2);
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
    assert_eq!(r.shell.history_len(), 4);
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
fn a_page_that_is_held_still_stays_where_it_is() {
    let tall = "<div style='height:3000px'></div>";
    let frame =
        |rest: &str| format!("<iframe {rest} width=300 height=200 style='display:block'></iframe>");
    let own = page(&format!(
        "{}{}{tall}<script>onkeydown = () => document.body.style.overflow = 'hidden'</script>",
        frame("scrolling=no src=//b.test/"),
        frame("scrolling=no srcdoc='<div style=height:900px></div>'"),
    ));
    let (addr, _) = serve(&[("a.test/", "", &own), ("b.test/", "", &page(tall))]);
    let mut r = Reader::at(addr, "http://a.test/");
    // What is in those frames does not move, so the page does.
    r.wheel(10, 10, 30);
    assert_eq!(r.shell.scroll(), 30);
    r.wheel(10, 250, 30);
    assert_eq!(r.shell.scroll(), 60);
    // As when it opens something in front of itself.
    r.click(350, 100);
    let key = |r: &mut Reader, key| {
        let key = Event::Key(KeyEvent::new(key));
        r.shell.handle(&mut r.hand, key);
        r.settle();
    };
    key(&mut r, Key::Char('a'));
    r.wheel(350, 100, 30);
    assert_eq!(r.shell.scroll(), 60);
    // No page keeps the reader from the rest of it.
    key(&mut r, Key::Down);
    assert!(r.shell.scroll() > 60);
    key(&mut r, Key::Home);
    assert_eq!(r.shell.scroll(), 0);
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

/// A page that writes down where the keyboard goes, and where it is then.
fn told_of_keys(rest: &str) -> String {
    let script = "<script>const where = () => \
         (document.activeElement.id || 'none') + (document.hasFocus() ? '' : ' away');
        const say = e => console.log(e.type + ' ' + (e.target.id || 'window') + ', ' + where());
        for (const k of ['focus', 'blur']) addEventListener(k, say, true);
        console.log('begins, ' + where());</script>";
    page(&format!("{rest}{script}"))
}

#[test]
fn tab_goes_into_a_frame_and_out_of_it() {
    let field = |id: &str| format!("<input id={id} style='display:block;width:200px;height:20px'>");
    let own = told_of_keys(&format!(
        "{}<iframe id=empty width=50 height=10></iframe>\
         <iframe id=f src=//b.test/ width=300 height=100></iframe>{}",
        field("before"),
        field("after"),
    ));
    let inner = told_of_keys(&format!("{}{}", field("card"), field("code")));
    let (addr, _) = serve(&[("a.test/", "", &own), ("b.test/", "", &inner)]);
    let mut r = Reader::at(addr, "http://a.test/");
    let top = r.shell.page().unwrap();
    let inside = r.shell.framed_pages()[0];
    let said = |r: &Reader, page| {
        let lines = r.pages.look(page, |v| v.console());
        let lines = lines
            .iter()
            .map(|l| l.trim_start_matches("log: ").to_owned());
        lines.collect::<Vec<_>>()
    };
    let place = |r: &Reader, page| {
        let last = said(r, page).pop().unwrap();
        last.split_once(", ").unwrap().1.to_owned()
    };
    let places = |r: &Reader| [place(r, top), place(r, inside)].join("/");
    assert_eq!(places(&r), "none/none away");
    let tab = |r: &mut Reader, back: bool| {
        let mut k = KeyEvent::new(Key::Tab);
        k.mods.shift = back;
        r.shell.handle(&mut r.hand, Event::Key(k));
        r.settle();
    };
    // Past the frame with nothing in it, and each field of the other is a stop.
    for (back, want) in [
        (false, "before/none away"),
        (false, "f/card"),
        (false, "f/code"),
        (false, "after/none away"),
        (true, "f/code"),
        (true, "f/card"),
        (true, "before/none away"),
        (false, "f/card"),
    ] {
        tab(&mut r, back);
        assert_eq!(places(&r), want);
    }
    // What is typed goes to the field in the frame.
    r.shell.handle(&mut r.hand, Event::Text("4242".into()));
    r.settle();
    let typed = r.pages.look(inside, |v| {
        v.filling().unwrap().field().map(|c| c.value.clone())
    });
    assert_eq!(typed.as_deref(), Some("4242"));
    // A page is told when the reader goes into its frame, as payment forms need to be.
    let had = [top, inside].map(|p| said(&r, p).len());
    r.click(10, 10);
    r.click(10, 40);
    let since = |r: &Reader, page, had: usize| said(r, page).split_off(had);
    assert_eq!(
        since(&r, top, had[0]),
        [
            "focus window, f",
            "blur f, before",
            "focus before, before",
            "blur before, f",
            "focus f, f",
            "blur window, f",
        ]
    );
    assert_eq!(
        since(&r, inside, had[1]),
        [
            "blur card, card away",
            "blur window, card away",
            "focus window, card",
            "focus card, card",
        ]
    );
    // Nobody pressed it: it goes nowhere.
    r.pages.pretend(px_ipc::page::FromPage::Tabbed {
        page: inside,
        to: None,
        back: false,
    });
    r.settle();
    assert_eq!(places(&r), "f/card");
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
fn an_object_has_a_page_or_a_picture_in_it_or_what_is_between_its_tags() {
    let svg = |color: &str| {
        format!(
            "<svg xmlns='http://www.w3.org/2000/svg' width='40' height='20'>\
             <rect width='40' height='20' fill='{color}'/></svg>"
        )
    };
    let outer = "<style>body { margin: 0 } object, embed { display: block }</style>\
         <object data=//b.test/in type=text/html width=100 height=50>\
           <embed src=//b.test/never></object>\
         <object data=/red.svg></object><embed src=/blue.svg?x=1.pdf>\
         <object data=/map.pdf><div style='height:20px;background:lime'>Get it</div></object>\
         <object data=/lost.png><div style='height:20px;background:red'>None</div></object>\
         <embed src=/movie.swf><object><div style='height:20px;background:blue'></div></object>";
    let (red, blue) = (svg("red"), svg("blue"));
    let answers = [
        ("a.test/", "", outer),
        ("a.test/red.svg", "\r\nContent-Type: image/svg+xml", &*red),
        (
            "a.test/blue.svg?x=1.pdf",
            "\r\nContent-Type: image/svg+xml",
            &*blue,
        ),
        ("b.test/in", "", "<body style='background:lime'>"),
        (
            "c.test/",
            "\r\nContent-Security-Policy: object-src 'none'",
            outer,
        ),
        ("c.test/red.svg", "\r\nContent-Type: image/svg+xml", &*red),
        (
            "c.test/blue.svg?x=1.pdf",
            "\r\nContent-Type: image/svg+xml",
            &*blue,
        ),
    ];
    let (addr, log) = serve(&answers);
    let mut r = Reader::at(addr, "http://a.test/");
    assert_eq!(r.shell.frame_count(), 1);
    assert_eq!((r.colour(99, 49), r.colour(101, 49)), (LIME, WHITE));
    assert_eq!((r.colour(39, 51), r.colour(41, 51)), (RED, WHITE));
    assert_eq!((r.colour(39, 71), r.colour(41, 71)), (BLUE, WHITE));
    assert_eq!([95, 115, 135].map(|y| r.colour(300, y)), [LIME, RED, BLUE]);
    let asked = log.lock().unwrap().clone();
    let of = |s: &str| asked.iter().any(|l| l.contains(s));
    assert!(
        !of("never") && !of("pdf\"") && !of("map") && !of("swf"),
        "{asked:?}"
    );
    // A site can do without all of it.
    let mut r = Reader::at(addr, "http://c.test/");
    assert!(r.framed().is_empty());
    assert!(!log.lock().unwrap().iter().any(|l| l.contains("c.test/red")));
    let _ = r.colour(1, 1);
}

#[test]
fn a_file_in_a_frame_can_be_saved_from_there() {
    let kind = "\r\nContent-Type: application/pdf";
    let (addr, _) = serve(&[
        (
            "a.test/",
            "",
            "<embed src=/size%20chart.pdf width=600 height=400>",
        ),
        ("a.test/size%20chart.pdf", kind, "%PDF-1.4 and so on"),
    ]);
    let dir = std::env::temp_dir().join(format!("px-frame-file-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut net = Net::default().with_downloads(Some(dir.clone()));
    net.connect_to = Some(addr);
    let (shell, pages) = common::window(net, &[Target::web("http://a.test/")]);
    let hand = Hand::default();
    let mut r = Reader { shell, pages, hand };
    r.settle();
    let all = r.framed();
    assert!(
        all[0].contains("size chart.pdf") && all[0].contains("Save this file"),
        "{all:?}"
    );
    for key in [Key::Tab, Key::Enter] {
        r.shell.handle(&mut r.hand, Event::Key(KeyEvent::new(key)));
        r.settle();
    }
    let saved = std::fs::read_to_string(dir.join("size chart.pdf"));
    assert_eq!(saved.unwrap(), "%PDF-1.4 and so on");
    assert_eq!(r.address(), "http://a.test/", "the page stays");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn going_back_goes_back_in_a_frame() {
    let link = |to: &str| page(&format!("<title>{to}</title><a href={to}>go on</a>"));
    let outer = page(
        "<iframe src=//b.test/1 width=300 height=100></iframe>\
         <iframe src=//b.test/alone width=300 height=100></iframe>\
         <button onclick=\"document.querySelector('iframe').remove()\">x</button>",
    );
    let back = page("<a href='' onclick='history.back(); return false'>go back</a>");
    let (addr, log) = serve(&[
        ("a.test/", "", &outer),
        ("a.test/before", "", "<p>before"),
        ("b.test/1", "", &link("/2")),
        ("b.test/2", "", &link("/3")),
        ("b.test/3", "", &back),
        (
            "b.test/alone",
            "",
            "<script>setTimeout(() => location = '/alone2', 20)</script>",
        ),
        ("b.test/alone2", "", "<p>as if nothing was"),
    ]);
    let mut r = Reader::at(addr, "http://a.test/before");
    let go = |r: &mut Reader, what: AppRequest| {
        r.shell.apply(what);
        r.settle();
    };
    go(&mut r, AppRequest::Navigate("http://a.test/".into()));
    let first = |r: &Reader| {
        let all = r.framed();
        let of = |s: &str| all.iter().any(|p| p.contains(s));
        ["/2</title", "/3</title", "go back"].map(of)
    };
    assert_eq!(
        (first(&r), r.shell.history_len()),
        ([true, false, false], 2)
    );
    r.click(10, 10);
    assert_eq!(
        (first(&r), r.shell.history_len()),
        ([false, true, false], 3)
    );
    r.click(10, 10);
    assert_eq!(
        (first(&r), r.shell.history_len()),
        ([false, false, true], 4)
    );
    assert_eq!(r.address(), "http://a.test/");
    // By the window, and by the page in the frame.
    go(&mut r, AppRequest::Back);
    go(&mut r, AppRequest::Back);
    assert_eq!(first(&r), [true, false, false]);
    go(&mut r, AppRequest::Forward);
    go(&mut r, AppRequest::Forward);
    assert_eq!(first(&r), [false, false, true]);
    r.click(10, 10);
    assert_eq!(first(&r), [false, true, false]);
    // One step further is another page, and what was in the frame is there afterwards.
    go(&mut r, AppRequest::Back);
    go(&mut r, AppRequest::Back);
    assert_eq!(r.address(), "http://a.test/before");
    go(&mut r, AppRequest::Forward);
    assert_eq!(
        (r.address().as_str(), first(&r)),
        ("http://a.test/", [true, false, false])
    );
    assert_eq!(
        log.lock()
            .unwrap()
            .iter()
            .filter(|l| *l == "a.test/")
            .count(),
        1
    );
    // A frame that is gone leaves no places behind.
    r.click(10, 10);
    r.click(10, 210);
    assert_eq!((first(&r), r.shell.history_len()), ([false; 3], 2));
    go(&mut r, AppRequest::Back);
    assert_eq!(r.address(), "http://a.test/before");
}

/// The find bar goes through the page and what is in its frames, and what is around a frame
/// scrolls to what is found in it.
#[test]
fn the_find_bar_looks_in_frames_too() {
    use px_ui::input::AppRequest;
    let inner = page(
        "<p>none</p><div style='height:2000px'></div>\
         <p style='background:#0f0'>one key</p><p>two key</p>\
         <iframe src=//c.test/ height=100></iframe>",
    );
    let (addr, _) = serve(&[
        (
            "a.test/",
            "",
            &page(
                "<p>a key<p>and a key<div style='height:3000px'></div>\
                 <iframe src=//b.test/ width=300 height=400></iframe>\
                 <div style='height:3000px'></div>",
            ),
        ),
        ("b.test/", "", &inner),
        (
            "c.test/",
            "",
            &page("<p style='background:red'>a last KEY, and a lock"),
        ),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    let found = |r: &Reader| {
        let c = r.shell.finding().unwrap().count().unwrap();
        (c.at, c.of)
    };
    let ask = |r: &mut Reader, what: AppRequest| {
        r.shell.apply(what);
        r.settle();
    };
    let on = AppRequest::FindStep { back: false };
    let back = AppRequest::FindStep { back: true };
    let sees = |r: &mut Reader, what: [u8; 3]| (0..500).any(|y| r.colour(250, y) == what);
    ask(&mut r, AppRequest::Find("key".into()));
    assert_eq!((found(&r), r.shell.scroll()), ((1, 5), 0));
    ask(&mut r, on.clone());
    assert_eq!((found(&r), r.shell.scroll()), ((2, 5), 0));
    // Into the frame, which is far down, and what is found is far down in it.
    ask(&mut r, on.clone());
    assert_eq!(found(&r), (3, 5));
    assert!((2600..3400).contains(&r.shell.scroll()));
    assert!(sees(&mut r, LIME));
    ask(&mut r, on.clone());
    assert_eq!(found(&r), (4, 5));
    // And in the one that is in it.
    ask(&mut r, on.clone());
    assert_eq!(found(&r), (5, 5));
    assert!(sees(&mut r, RED));
    // Round the end and back.
    ask(&mut r, on.clone());
    assert_eq!((found(&r), r.shell.scroll()), ((1, 5), 0));
    ask(&mut r, back.clone());
    assert_eq!(found(&r), (5, 5));
    ask(&mut r, back.clone());
    assert_eq!(found(&r), (4, 5));
    // Typed on, it stays in the page where it is, and goes to another if there is none.
    ask(&mut r, AppRequest::Find("two key".into()));
    assert_eq!(found(&r), (1, 1));
    ask(&mut r, AppRequest::Find("lock".into()));
    assert_eq!(found(&r), (1, 1));
    ask(&mut r, on);
    assert_eq!(found(&r), (1, 1));
    ask(&mut r, AppRequest::Find("nowhere".into()));
    assert_eq!(found(&r), (0, 0));
    ask(&mut r, AppRequest::FindClosed);
    assert!(r.shell.finding().is_none());

    // A page does not move what is around it unless the reader looks for something in it.
    r.shell.set_scroll(0);
    let inner = r.shell.framed_pages()[0];
    r.pages.pretend(px_ipc::page::FromPage::Shows {
        page: inner,
        top: 200,
        high: 20,
    });
    r.settle();
    assert_eq!(r.shell.scroll(), 0);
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
        "1,true,true,[object Document],true,true,\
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
                 document.title = open('/more', 'w', 'width=9') === open('', 'w') }</script>x",
            ),
        ),
        ("a.test/more", "", "<title>more</title>"),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    r.click(100, 50);
    assert_eq!(r.shell.tab_titles(), ["true", "more"]);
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

impl Reader {
    /// What every tab is called, and which one is seen.
    fn tabs(&self) -> (Vec<String>, String) {
        (self.shell.tab_titles(), self.address())
    }
}

/// A shop has the reader sign in, or pay, in a window of another site, which says when that
/// is done (ADR 087).
#[test]
fn a_window_that_a_page_opened_tells_it_when_it_is_done() {
    let shop = "<title>shop</title><a id=go>pay</a><a id=late>later</a><script>\
        let w, said = []; const note = x => { said.push(x); document.title = said.join(' ') };\
        const early = window.open('//b.test/pay'); note(String(early));\
        go.onclick = () => { w = window.open('', 'till', 'width=400,height=500');\
          note([w.closed, w === window.open('', 'till'), w.opener, w.top === w]);\
          w.location = '//b.test/pay' };\
        addEventListener('message', e => { note(e.data + (e.source === w) + e.origin.slice(7));\
          if (e.data == 'bye') { const i = setInterval(() => \
            { if (w.closed) { clearInterval(i); note('closed') } }, 5) }\
          if (e.data == 'hello') e.source.postMessage('amount', 'http://b.test') });</script>";
    let pay = "<title>till</title><a href=/done>pay now</a><script>\
        const own = opener; opener.postMessage('nobody', 'http://c.test');\
        opener.postMessage('hello', 'http://a.test');\
        addEventListener('message', e => document.title = [name, e.data, e.source === opener, \
          opener.closed, parent === window]);\
        try { opener.document } catch (e) { document.body.append(e.name) }\
        opener.location = 'http://b.test/trick'</script>";
    let done = "<title>done</title><a id=end>back to the shop</a><script>\
        opener.postMessage('done', '*'); end.onclick = () => { opener.postMessage('bye', '*'); close() }</script>";
    let (addr, log) = serve(&[
        ("a.test/", "", &page(shop)),
        ("b.test/pay", "", &page(pay)),
        ("b.test/done", "", &page(done)),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    // Nobody has pressed anything yet.
    assert_eq!(r.tabs(), (vec!["null".into()], "http://a.test/".into()));
    r.click(5, 5);
    let first = "null false,true,[object Window],true";
    let till = "till,amount,true,false,true";
    let shop = format!("{first} hellotrueb.test");
    assert_eq!(r.tabs().0, [shop.clone(), till.into()]);
    assert_eq!(r.address(), "http://b.test/pay");
    // Another page in the same window is still the one that the shop opened.
    r.click(5, 5);
    let shop = format!("{shop} donetrueb.test");
    assert_eq!(r.tabs().0, [shop.clone(), "done".into()]);
    // It closes itself, and the reader is back.
    r.click(5, 5);
    let end = (
        vec![format!("{shop} byetrueb.test closed")],
        "http://a.test/".to_string(),
    );
    assert_eq!(r.tabs(), end);
    assert!(!log.lock().unwrap().iter().any(|a| a.contains("trick")));
}

#[test]
fn pages_that_want_to_be_apart_are_and_a_tab_of_the_readers_is_not_a_pages_to_close() {
    let opens = "<title>one</title><a id=a>a</a><a id=b>b</a><a id=c>c</a><script>\
        let w; const at = (n, f) => n.onclick = f;\
        at(a, () => w = open('//b.test/apart'));\
        at(b, () => document.title = String(open('//b.test/plain', '', 'noopener')) + w.closed);\
        at(c, () => { close(); w = open('//b.test/plain'); w.close(); \
          setTimeout(() => document.title = 'still ' + w.closed, 20) });</script>";
    let says = "<script>document.title = String(opener)</script>";
    let (addr, _) = serve(&[
        ("a.test/", "", &page(opens)),
        (
            "b.test/apart",
            "\r\nCross-Origin-Opener-Policy: same-origin",
            says,
        ),
        ("b.test/plain", "", says),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    let back = |r: &mut Reader| {
        let first = r.shell.tab_ids()[0];
        r.shell.apply(px_ui::input::AppRequest::ActivateTab(first));
        r.settle();
    };
    r.click(5, 5);
    assert_eq!(r.tabs().0, ["one", "null"]);
    back(&mut r);
    r.click(5, 25);
    assert_eq!(r.tabs().0, ["nulltrue", "null", "null"]);
    back(&mut r);
    r.click(5, 45);
    r.settle_to(&["still true", "null", "null"]);
    // The page that opened one goes, and the other hears of it.
    let ids = r.shell.tab_ids();
    r.shell.apply(px_ui::input::AppRequest::CloseTab(ids[1]));
    assert_eq!(r.address(), "http://a.test/");
}

#[test]
fn a_form_goes_to_the_window_that_was_opened_for_it() {
    let shop = "<title>shop</title><a id=go>pay</a><form method=post action=//b.test/pay \
        target=till><input type=hidden name=sum value=5></form>\
        <a href=//b.test/other target=till>other</a><script>go.onclick = () => {\
        window.open('', 'till'); document.forms[0].submit() }</script>";
    let says = "<script>document.title = name + location.pathname + !!opener</script>";
    let (addr, _) = serve(&[
        ("a.test/", "", &page(shop)),
        ("b.test/pay", "", says),
        ("b.test/other", "", says),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    r.click(5, 5);
    assert_eq!(r.tabs().0, ["shop", "till/paytrue"]);
    let first = r.shell.tab_ids()[0];
    r.shell.apply(px_ui::input::AppRequest::ActivateTab(first));
    r.settle();
    r.click(5, 25);
    assert_eq!(r.tabs().0, ["shop", "till/othertrue"]);
    assert_eq!(r.address(), "http://b.test/other");
}

/// The size guide opens in a window of its own, and the next one in the same.
#[test]
fn a_link_with_the_name_of_a_window_goes_to_that_once_it_is_there() {
    let links = "<title>shop</title><a href=//b.test/shoes target=guide>1</a>\
        <a href=//b.test/coats target=guide>2</a><a href=/more>3</a>\
        <a id=by>4</a><script>by.onclick = () => window.open('//b.test/hats', 'guide')</script>";
    let links = page(links);
    let says = "<script>document.title = location.pathname</script>";
    let (addr, _) = serve(&[
        ("a.test/", "", &links),
        ("a.test/more", "", &links),
        ("b.test/shoes", "", says),
        ("b.test/coats", "", says),
        ("b.test/hats", "", says),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    let first = |r: &mut Reader| {
        let first = r.shell.tab_ids()[0];
        r.shell.apply(px_ui::input::AppRequest::ActivateTab(first));
        r.settle();
    };
    for (row, seen) in [
        (0, "/shoes"),
        (1, "/coats"),
        (2, ""),
        (0, "/shoes"),
        (3, "/hats"),
    ] {
        r.click(5, row * 20 + 5);
        if row == 2 {
            assert_eq!(r.address(), "http://a.test/more");
            continue;
        }
        assert_eq!(r.tabs().0, ["shop", seen]);
        assert_eq!(r.address(), format!("http://b.test{seen}"));
        first(&mut r);
    }
}

/// How a bank asks for a code within a shop: the shop makes a frame, sends a form there that it
/// has just made as well, and takes the form away in the next line.
#[test]
fn a_form_that_is_gone_at_once_goes_to_a_frame_that_was_just_made() {
    let shop = page(
        "<title>shop</title><iframe name=asks style='width:200px;height:200px'></iframe>\
         <script>\
         const send = (to, what) => { const f = document.createElement('form');\
           f.action = '//b.test/' + what; f.target = to; const i = document.createElement('input');\
           i.type = 'hidden'; i.name = 'q'; i.value = 'first'; f.append(i); document.body.append(f);\
           f.submit(); i.value = 'later'; f.remove() };\
         const h = document.createElement('iframe'); h.name = 'quiet'; h.style.display = 'none';\
         document.body.append(h); send('quiet', 'who');\
         onmessage = e => { if (e.data == 'who') send('asks', 'code'); else document.title = e.data }\
         </script>",
    );
    let (addr, log) = serve(&[
        ("a.test/", "", &shop),
        (
            "a.test/back?code=5",
            "",
            "<script>parent.postMessage('paid', '*')</script>",
        ),
        (
            "b.test/who?q=first",
            "",
            "<script>parent.postMessage('who', '*')</script>",
        ),
        (
            "b.test/code?q=first",
            "",
            "<body style='margin:0;background:lime'><form action=//a.test/back>\
                 <button name=code value=5 style='display:block;border:0;width:50px;height:50px'>\
                 </button></form>",
        ),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    assert_eq!(r.colour(100, 100), LIME);
    r.click(10, 10);
    assert_eq!(r.tabs().0, ["paid"]);
    let asked = [
        "a.test/",
        "b.test/who?q=first",
        "b.test/code?q=first",
        "a.test/back?code=5",
    ];
    assert_eq!(*log.lock().unwrap(), asked);
}

/// Ways to pay open a window with nothing in it, write "please wait" there and send it on once
/// they know where to.
#[test]
fn a_page_fills_the_window_that_it_has_opened_and_sends_it_on() {
    let shop = "<title>shop</title><a id=go>pay</a><a id=paper style='position:absolute;top:100px'>\
        bill</a><script>const at = w => { try { return w.location.href } catch (e) { return e.name } };\
        go.onclick = () => {\
          const w = window.open('', 'till', 'width=400,height=500');\
          w.document.write('<title>wait</title><body style=\"margin:0;background:lime\"><p id=p>wait');\
          w.document.close();\
          const p = w.document.getElementById('p');\
          p.textContent = [p.textContent, w.opener === window, w.closed, at(w), w.name,\
            w.document.defaultView.opener === window, w.document.URL].join();\
          w.document.title += '/' + p.textContent;\
          setTimeout(() => { w.location = '//b.test/pay';\
            const t = setInterval(() => { if (at(w) == 'SecurityError') { clearInterval(t);\
              document.title = 'away ' + w.closed } }, 5) }, 50) };\
        paper.onclick = () => { const w = window.open(); w.document.title = 'bill';\
          w.document.body.innerHTML = '<a href=/thanks style=\"position:absolute;top:0;left:0\">on</a>\
            <button style=\"position:absolute;top:50px;left:0\" onclick=\"opener.heard(document.title)\">b';\
          w.heard = 1 };\
        window.heard = t => document.title = 'heard ' + t</script>";
    let (addr, _) = serve(&[
        ("a.test/", "", &page(shop)),
        ("a.test/thanks", "", "<title>thanks</title>"),
        (
            "b.test/pay",
            "",
            "<script>document.title = name + !!opener</script>",
        ),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    r.click(5, 5);
    let first = r.shell.tab_ids()[0];
    r.shell.apply(px_ui::input::AppRequest::ActivateTab(first));
    r.settle();
    assert_eq!(r.tabs().0, ["away false", "tilltrue"]);
    // One that stays: it is the reader's to use, and its script the page's to hear.
    r.click(5, 105);
    assert_eq!(r.tabs().0, ["away false", "bill", "tilltrue"]);
    r.click(5, 55);
    assert_eq!(r.tabs().0, ["heard bill", "bill", "tilltrue"]);
    r.click(5, 5);
    assert_eq!(r.tabs().0, ["heard bill", "thanks", "tilltrue"]);
    assert_eq!(r.address(), "http://a.test/thanks");
}

/// "Sign in with": another site sends the reader back to a page of the shop's own, in the window
/// that the shop opened for it. That page calls the shop's, or the shop's has looked where it is
/// all the time.
#[test]
fn a_page_of_the_same_site_in_an_opened_window_is_reached_and_reaches_back() {
    let shop = "<title>shop</title><a id=calls>in</a><a id=looks style='position:absolute;top:100px'>\
        in</a><a id=again style='position:absolute;top:150px'>in</a><b id=n></b><script>\
        const said = []; const note = x => { said.push(x); document.title = said.join(' ') };\
        window.signedIn = (who, w) => { note(who + (w.opener.document === document)); return 'thanks' };\
        calls.onclick = () => window.open('//b.test/in?calls', 'in');\
        looks.onclick = () => { const w = window.open('//b.test/in?looks'); let no = 0;\
          const t = setInterval(() => { try { const l = w.location;\
            if (l.pathname != '/looks') return; clearInterval(t);\
            note([l.hash, l.href, String(l), l.origin, no > 0, w.document.body.id, w.token].join());\
            w.close(); note(w.closed) } catch (e) { no++ } }, 5) };\
        again.onclick = () => window.open('/again');</script>";
    let on = "<title>in</title><script>setTimeout(() => location = '//a.test/' + location.search.slice(1) + '#t=1', 40)\
        </script>";
    let (addr, log) = serve(&[
        ("a.test/", "", &page(shop)),
        ("b.test/in?calls", "", on),
        ("b.test/in?looks", "", on),
        (
            "a.test/calls",
            "",
            "<title>x</title><script>document.title = opener.signedIn(location.hash, window) + \
             opener.document.title + opener.location.pathname</script>",
        ),
        (
            "a.test/looks",
            "",
            "<body id=here><script>token = 5</script>",
        ),
        (
            "a.test/again",
            "",
            "<script>opener.location.reload(); close()</script>",
        ),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    let to_first = |r: &mut Reader| {
        let first = r.shell.tab_ids()[0];
        r.shell.apply(px_ui::input::AppRequest::ActivateTab(first));
        r.settle();
    };
    r.click(5, 5);
    r.settle_to(&["#t=1true", "thanks#t=1true/"]);
    to_first(&mut r);
    r.click(5, 105);
    for _ in 0..200 {
        if r.tabs().0[0].ends_with("true") && r.tabs().0.len() == 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
        r.settle();
    }
    let at = "http://a.test/looks#t=1";
    let looked = format!("#t=1,{at},{at},http://a.test,true,here,5 true");
    assert_eq!(
        r.tabs().0,
        [format!("#t=1true {looked}"), "thanks#t=1true/".into()]
    );
    r.click(5, 155);
    assert_eq!(r.tabs().0, ["shop", "thanks#t=1true/"]);
    let asked = log
        .lock()
        .unwrap()
        .iter()
        .filter(|a| *a == "a.test/")
        .count();
    assert_eq!(asked, 2);
}

/// A shop opens the receipt in a window of its own, hands it what it needs in the next line, and
/// prints it when it is there. One of another site has nothing of that, and one that is not to
/// know who opened it is not told.
#[test]
fn what_a_page_puts_on_the_window_that_it_opens_is_there_for_the_page_that_comes() {
    let shop = page(
        "<title>shop</title><a id=same>in</a><a id=other style='position:absolute;top:100px'>in</a>\
         <a id=apart style='position:absolute;top:150px'>in</a><script>'use strict';\
         const said = []; const note = x => { said.push(x); document.title = said.join(' ') };\
         const open = at => { const w = window.open(at); w.order = { number: 12 };\
           note([w.closed, w.document.body.childNodes.length, w.location.href].join());\
           w.addEventListener('load', e => note('heard ' + (e.target === w.document)));\
           w.onload = () => note('on ' + w.document.title); return w };\
         same.onclick = () => open('/receipt');\
         other.onclick = () => { const w = open('//b.test/'); const t = setInterval(() => {\
           try { w.document.title } catch (e) { note(e.name); clearInterval(t) } }, 5) };\
         let n = 0;\
         apart.onclick = () => { const w = open(n++ ? '/receipt' : '//b.test/');\
           w.opener = null; note(String(w.opener)) };\
         </script>",
    );
    let there = "<title>x</title><script>document.title =\
        [typeof order == 'object' && order.number, typeof onload, !!opener].join()</script>";
    let (addr, _log) = serve(&[
        ("a.test/", "", &shop),
        ("a.test/receipt", "", there),
        ("b.test/", "", there),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    let first = |r: &mut Reader| {
        let first = r.shell.tab_ids()[0];
        r.shell.apply(px_ui::input::AppRequest::ActivateTab(first));
        r.settle();
    };
    let empty = "false,0,about:blank";
    r.click(5, 5);
    let same = format!("{empty} heard true on 12,function,true");
    r.settle_to(&[&same, "12,function,true"]);
    first(&mut r);
    r.click(5, 105);
    let other = format!("{same} {empty} SecurityError");
    r.settle_to(&[&other, "false,object,true", "12,function,true"]);
    first(&mut r);
    r.click(5, 155);
    let all = format!("{other} {empty} null");
    let more = ["false,object,true", "12,function,true"];
    r.settle_to(&[&all, "false,object,false", more[0], more[1]]);
    first(&mut r);
    r.click(5, 155);
    let all = format!("{all} {empty} null heard true on 12,function,false");
    let there = ["12,function,false", "false,object,false"];
    r.settle_to(&[&all, there[0], there[1], more[0], more[1]]);
}

/// "Continue shopping" goes back where there is something to go back to. How far the reader has
/// come, or how much they looked at elsewhere, no page is told.
#[test]
fn a_page_knows_whether_there_is_a_way_back_and_not_how_long_it_is() {
    let go = |to: &str| {
        page(&format!(
            "<a href='//{to}'>on</a><a id=push style='position:absolute;top:100px'>push</a><script>\
             const say = () => document.title = history.length; say(); onpageshow = say;\
             push.onclick = () => {{ history.pushState(1, ''); say() }}</script>"
        ))
    };
    let pages: Vec<String> = ["a.test/2", "b.test/1", "b.test/2", "a.test/3", "a.test/4"]
        .map(go)
        .into();
    let (addr, _log) = serve(&[
        ("a.test/1", "", &pages[0]),
        ("a.test/2", "", &pages[1]),
        ("b.test/1", "", &pages[2]),
        ("b.test/2", "", &pages[3]),
        ("a.test/3", "", &pages[4]),
    ]);
    let mut r = Reader::at(addr, "http://a.test/1");
    let mut seen = vec![r.tabs().0.remove(0)];
    for _ in 0..4 {
        r.click(5, 5);
        seen.push(r.tabs().0.remove(0));
    }
    // The second of the first site, then two of another one, and the first again.
    assert_eq!(seen, ["1", "2", "2", "3", "4"]);
    r.shell.apply(px_ui::input::AppRequest::Back);
    r.settle();
    assert_eq!(r.tabs().0[0], "4", "one is before the two, and one after");
    r.click(5, 105);
    assert_eq!(r.tabs().0[0], "4", "the one after them is gone");
    r.click(5, 105);
    assert_eq!(r.tabs().0[0], "5");
}

/// The fields for a card are each a frame of whoever takes the payment. They find each other in
/// the shop's page, which is not theirs. A stranger there sees none of them.
#[test]
fn frames_of_one_site_find_each_other_in_a_page_of_another() {
    let shop = page(
        "<title>shop</title><iframe name=number src=//pay.test/number></iframe>\
         <iframe name=other src=//d.test/other></iframe><iframe name=code src=//pay.test/code></iframe>\
         <script>const all = []; onmessage = e => { all.push(e.data);\
         document.title = all.sort().join(' ') }</script>",
    );
    let look = "const f = parent.frames; const seen = [f.length, !!f[0], !!f[1], !!f[2], !!f.number,\
        'code' in f, !!f.nothing].join()";
    let number = format!(
        "<script>window.kept = 7; onmessage = e => {{ {look};\
           e.source.postMessage('heard', '*'); onmessage = null;\
           top.postMessage('number ' + [seen, f[0] === window, f.code === e.source, e.data, f.code.kept], '*') }}\
         </script>"
    );
    // It tells everybody, as those do that do not know who is who, until somebody has heard: the
    // page in a frame may still be on its way.
    let code = "<script>window.kept = 8; onmessage = () => clearInterval(t);\
        const t = setInterval(() => { for (let i = 0, w; w = parent.frames[i]; i++) if (w !== window)\
          w.postMessage('to ' + w.kept, '*') }, 5)</script>";
    let other = format!(
        "<script>setTimeout(() => {{ {look}; top.postMessage('other ' + seen, '*') }}, 60)</script>"
    );
    let (addr, _) = serve(&[
        ("a.test/", "", &shop),
        ("pay.test/number", "", &number),
        ("pay.test/code", "", code),
        ("d.test/other", "", &other),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    r.settle_to(
        &["number 2,true,true,false,true,true,false,true,true,to 7,8 \
          other 1,true,false,false,false,false,false"],
    );
}

#[test]
fn a_page_behind_another_is_still_heard() {
    let shop = "<title>shop</title><a id=go>in</a><script>go.onclick = () => {\
        let w = window.open('');\
        setTimeout(() => { w.location = '//b.test/in' }, 50) }</script>";
    let (addr, _) = serve(&[
        ("a.test/", "", &page(shop)),
        ("b.test/in", "", "<title>in</title>"),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    r.click(5, 5);
    assert_eq!(r.tabs().0, ["shop", "in"]);
}

/// A support chat: an empty frame that the page around it fills (ADR 093).
#[test]
fn a_page_fills_a_frame_of_its_own_and_hears_of_what_is_pressed_there() {
    let outer = page(
        "<iframe id=f style='width:200px;height:100px'></iframe><b id=n>0</b><script>\
         const d = f.contentDocument, s = d.createElement('style'), b = document.createElement('button');\
         s.textContent = 'body { margin: 0; background: #00f } button { display: block; border: 0; \
           width: 50px; height: 40px; background: #f00 } button.on { background: #0f0 }';\
         d.head.append(s); d.body.append(b);\
         b.onclick = () => { n.textContent++; b.className = 'on'; f.style.height = '300px';\
           document.title = [n.textContent, b.offsetWidth, b.getBoundingClientRect().top, d.activeElement === d.body,\
             d.defaultView.innerWidth, b.ownerDocument === d, getComputedStyle(b).height] };\
         document.body.style.background = 'white';\
         d.defaultView.setTimeout(() => d.body.append(d.createElement('i')), 5);\
         </script>",
    );
    let (addr, _) = serve(&[("a.test/", "", &outer)]);
    let mut r = Reader::at(addr, "http://a.test/");
    assert_eq!(r.shell.frame_count(), 1);
    assert_eq!((r.colour(10, 10), r.colour(80, 10)), (RED, BLUE));
    assert_eq!(r.colour(210, 10), WHITE);
    let inner = r.shell.framed_pages()[0];
    let markup = |r: &Reader| r.pages.look(inner, |v| v.markup());
    assert!(
        markup(&r).ends_with("<button></button><i></i></body></html>"),
        "{}",
        markup(&r)
    );
    r.click(10, 10);
    r.click(10, 10);
    assert_eq!((r.colour(10, 10), r.colour(10, 250)), (LIME, BLUE));
    assert_eq!(r.shell.tab_titles(), ["2,50,0,false,200,true,40px"]);
}

/// The window hears of an empty frame when there is something in it, and where it is then.
#[test]
fn a_frame_that_was_drawn_empty_shows_what_is_written_into_it_later() {
    let outer = page(
        "<script>const go = () => { f.onload = null; setTimeout(() => {\
           const d = f.contentDocument, at_once = [f.contentWindow.innerWidth, f.contentWindow.innerHeight]; d.open(); d.write('<body style=\"background:#f00\">'); d.close();\
           setTimeout(() => document.title = [at_once, f.contentWindow.innerWidth], 20) }, 50) }</script>\
         <iframe id=f style='width:200px;height:100px' src='' onload='go()'></iframe>",
    );
    let (addr, _) = serve(&[("a.test/", "", &outer)]);
    let mut r = Reader::at(addr, "http://a.test/");
    r.settle_to(&["200,100,200"]);
    assert_eq!(r.colour(10, 10), RED);
}

/// An editor of the older kind, whose page is written into its frame.
#[test]
fn a_page_is_written_into_a_frame_and_runs_there() {
    let outer = page(
        "<iframe id=f style='width:200px;height:100px'></iframe><script>\
         var said = []; const w = f.contentWindow, d = w.document;\
         onmessage = e => { said.push(e.data, e.source === w, e.origin === origin); document.title = said };\
         f.onload = () => { said.push('load', w.late); document.title = said };\
         d.open(); d.write('<!doctype html><link rel=stylesheet href=/s.css><body><p id=p>x</p>\
           <scr' + 'ipt>var a = parent.said.push(\"in\"); parent.postMessage(p.id, \"*\")</scr' + 'ipt>\
           <scr' + 'ipt src=/late.js></scr' + 'ipt>'); d.close();\
         said.push(w.a, d.getElementById('p').textContent, w.location.href)</script>",
    );
    let (addr, log) = serve(&[
        ("a.test/", "", &outer),
        (
            "a.test/s.css",
            "\r\nContent-Type: text/css",
            "body { margin: 0; background: #0f0 }",
        ),
        (
            "a.test/late.js",
            "",
            "var late = 'late'; parent.postMessage([localStorage.a = 1, parent.f.contentWindow === window], '*')",
        ),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    assert_eq!(r.colour(10, 90), LIME);
    let mut asked = log.lock().unwrap().clone();
    asked.sort();
    assert_eq!(asked, ["a.test/", "a.test/late.js", "a.test/s.css"]);
    // What the script says and that the frame has loaded may come in either order.
    let title = r.shell.tab_titles().remove(0);
    let rest = title.strip_prefix("in,1,x,about:blank,p,true,true,");
    let orders = ["load,late,1,true,true,true", "1,true,true,true,load,late"];
    assert!(rest.is_some_and(|r| orders.contains(&r)), "{title}");
}

#[test]
fn a_page_and_one_of_its_origin_in_a_frame_have_all_of_each_other() {
    let outer = page(
        "<script>var mine = { n: 1 }; function tell(...a) { document.title += '|' + a }</script>\
         <iframe id=f src=/in style='width:200px;height:50px'></iframe><p id=x></p>\
         <script>f.onload = () => tell('load', f.contentDocument.title, f.contentWindow.own(2),\
           f.contentDocument.querySelector('#q') instanceof f.contentWindow.Element)</script>\
         <iframe src=/deep style='height:50px'></iframe>",
    );
    let (addr, _) = serve(&[
        ("a.test/", "", &outer),
        (
            "a.test/in",
            "",
            &page(
                "<title>in</title><b id=q></b><script>parent.mine.n++; parent.tell('first', parent.mine.n, \
                 frameElement.id, parent === top, parent.document.getElementById('x').tagName); \
                 function own(n) { parent.x.textContent = n; return n * 2 }\
                 frameElement.style.height = '80px'; document.body.style.background = 'red'</script>",
            ),
        ),
        ("a.test/deep", "", "<iframe src=//a.test/deepest></iframe>"),
        (
            "a.test/deepest",
            "",
            "<script>top.tell('deep', parent.parent === top, parent.document.URL)</script>",
        ),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    let title = r.shell.tab_titles()[0].clone();
    let mut parts: Vec<&str> = title.split('|').skip(1).collect();
    parts.sort_unstable();
    assert_eq!(
        parts,
        [
            "deep,true,http://a.test/deep",
            "first,2,f,true,P",
            "load,in,4,true"
        ]
    );
    assert_eq!(r.colour(10, 70), RED);
}

/// Programs that record a visit take members from a frame that they make for it and remove at
/// once, so as to have them as the browser made them, and use them on the page from then on.
#[test]
fn what_was_taken_from_a_frame_that_is_gone_works_on_the_page() {
    let outer = page(
        "<p id=x></p><script>let f = document.createElement('iframe'); document.body.append(f);\
         let w = f.contentWindow, get = (c, n) => Object.getOwnPropertyDescriptor(w[c].prototype, n).get;\
         let root = get('Element', 'shadowRoot'), kids = get('Node', 'childNodes'), Seen = w.MutationObserver;\
         f.remove(); setTimeout(() => {\
         new Seen(all => document.title = [root.call(x), kids.call(x).length, all.length]).observe(x, { childList: true });\
         x.append('a', 'b') }, 50)</script>",
    );
    let (addr, _) = serve(&[("a.test/", "", &outer)]);
    let mut r = Reader::at(addr, "http://a.test/");
    for _ in 0..100 {
        if r.shell.tab_titles()[0] == ",2,1" {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
        r.settle();
    }
    panic!("{:?}", r.shell.tab_titles());
}

/// What is of another origin, or of nobody's, stays shut, whatever it is and whoever asks.
#[test]
fn a_frame_of_another_origin_stays_shut() {
    let look = "function look(w) { let s = []; for (const f of [() => w.document, () => w.mine, \
         () => w.location.href, () => w.frameElement, () => w.localStorage, () => w.eval('1')]) \
         try { s.push((typeof f())[0]) } catch (e) { s.push(e.name[0]) } return s }";
    let outer = format!(
        "<script>{look} var mine = 5</script><iframe id=f src=//b.test/></iframe>\
         <iframe id=g src=/boxed sandbox=allow-scripts></iframe>\
         <iframe id=h sandbox=allow-scripts></iframe><iframe id=i></iframe><script>\
         onload = () => {{ document.title = [f, g, h].map(f => [f.contentDocument, look(f.contentWindow)]).join('|'); \
           i.contentDocument.body.append('mine'); i.src = '//b.test/then'; \
           i.onload = () => document.title += '|' + [i.contentDocument, look(i.contentWindow)] }}</script>"
    );
    let inner = format!(
        "<script>{look} onload = () => parent.postMessage(look(parent) + '' + frameElement, '*')</script>"
    );
    let outer = outer + "<script>onmessage = e => document.title += '|' + e.data</script>";
    let (addr, _) = serve(&[
        ("a.test/", "", &outer),
        ("b.test/", "", &inner),
        ("a.test/boxed", "", &inner),
        ("b.test/then", "", "<p>then"),
    ]);
    let r = Reader::at(addr, "http://a.test/");
    let title = r.shell.tab_titles()[0].clone();
    let shut = "S,u,S,u,u,T";
    assert!(!title.is_empty());
    for part in title.split('|') {
        let part = part.trim_start_matches(',').trim_end_matches("null");
        assert_eq!(part, shut, "{title}");
    }
}

/// Scripts keep the window of a frame that they have just made, and look into it before and
/// after its page has come.
#[test]
fn the_window_of_a_frame_is_that_of_whatever_comes() {
    let outer = page(
        "<p id=x></p><script>const said = []; const say = (...a) => { said.push(a.join()); document.title = said.join('|') };\
         const put = (o) => { const f = Object.assign(document.createElement('iframe'), o); x.append(f); return f };\
         const look = (w) => { try { return w.document.body.textContent + w.location.pathname + (w.mine || '') } catch (e) { return e.name } };\
         for (const o of [{ src: '/in' }, { srcdoc: '<b>doc</b><script>var mine = 3</scr' + 'ipt>' }, { srcdoc: 'still' }, { src: '//b.test/' }]) {\
           const f = put(o), w = f.contentWindow;\
           w.document.body.textContent = 'early';\
           const before = w.document.body.textContent;\
           f.onload = () => say(o.src || 'srcdoc', before, look(w), w === f.contentWindow, !!f.contentDocument) }\
         onmessage = e => say('message', e.data, [...x.children].findIndex(f => f.contentWindow === e.source))</script>",
    );
    let (addr, _) = serve(&[
        ("a.test/", "", &outer),
        (
            "a.test/in",
            "",
            &page("in<script>var mine = 7; parent.postMessage('hi', '*')</script>"),
        ),
        ("b.test/", "", &page("b<script>var mine = 8</script>")),
    ]);
    let r = Reader::at(addr, "http://a.test/");
    let title = r.shell.tab_titles()[0].clone();
    let mut parts: Vec<&str> = title.split('|').collect();
    parts.sort_unstable();
    assert_eq!(
        parts,
        [
            "//b.test/,early,SecurityError,true,false",
            "/in,early,invar mine = 7; parent.postMessage('hi', '*')/in7,true,true",
            "message,hi,0",
            "srcdoc,early,docvar mine = 3srcdoc3,true,true",
            "srcdoc,early,stillsrcdoc,true,true",
        ]
    );
}

/// Shops take hold of the window of the frame that the payment goes into while that is empty,
/// and send it on after that.
#[test]
fn the_window_of_an_empty_frame_is_that_of_what_is_put_into_it() {
    let outer = page(
        "<p id=x></p><script>const said = []; const say = (...a) => { said.push(a.join()); document.title = said.sort().join('|') };\
         for (const src of ['/in', '//b.test/']) {\
           const f = document.createElement('iframe'); x.append(f); const w = f.contentWindow;\
           w.addEventListener('ping', e => { w.heard = e.currentTarget === w }); w.dispatchEvent(new w.Event('ping'));\
           const before = [w.heard, f.contentDocument.defaultView === w, w.getComputedStyle(w.document.body).display];\
           f.onload = () => { say(src, before, w === f.contentWindow, w.closed); w.postMessage(src, '*') }; f.src = src }\
         onmessage = e => say('message', e.data)</script>",
    );
    let echo =
        page("<script>onmessage = e => parent.postMessage(['got', e.data] + '', '*')</script>");
    let (addr, _) = serve(&[
        ("a.test/", "", &outer),
        ("a.test/in", "", &echo),
        ("b.test/", "", &echo),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    r.settle_to(&[
        "//b.test/,true,true,block,true,false|/in,true,true,block,true,false|\
                   message,got,//b.test/|message,got,/in",
    ]);
}

/// What is in a frame is gone with it, and begins anew where it is put in again, as in a dialog.
#[test]
fn a_frame_that_is_moved_begins_anew() {
    let outer = page(
        "<iframe id=a></iframe><iframe id=b src=/in></iframe><iframe id=c src=/in></iframe>\
         <iframe id=d sandbox=allow-scripts src=/in></iframe><div id=t></div><script>const said = [];\
         const say = (...a) => { said.push(a.join()); document.title = said.sort().join('|') };\
         onmessage = e => say('ran', e.data); a.contentDocument.body.append('kept');\
         onload = () => { for (const f of [a, b, c]) f.onload = () => { say(f.id, f.contentDocument.body.textContent.slice(0, 2)); f.onload = null };\
           const w = b.contentWindow; t.append(a, b); c.removeAttribute('src'); say('now', b.contentDocument.body.textContent, w === b.contentWindow) }</script>",
    );
    let inner = page(
        "in<script>let c; try { c = document.cookie } catch (e) { c = e.name } parent.postMessage(origin + c, '*')</script>",
    );
    let (addr, _) = serve(&[("a.test/", "", &outer), ("a.test/in", "", &inner)]);
    let mut r = Reader::at(addr, "http://a.test/");
    r.settle_to(&[
        "a,|b,in|c,|now,,false|ran,http://a.test|ran,http://a.test|ran,http://a.test|\
                   ran,nullSecurityError",
    ]);
}

/// Said once more where it is to go, a frame goes there again, as when a payment is begun anew.
#[test]
fn a_frame_that_is_told_again_begins_anew() {
    let outer = page(
        "<iframe id=a src=/in></iframe><iframe id=b srcdoc='<script>parent.ran(3)</script>'></iframe><script>\
         const said = []; function ran(n) { said.push(n); document.title = said.sort().join() }\
         let n = 0; a.onload = () => { if (++n < 3) a.src = '/in'; else if (n < 4) a.setAttribute('width', 9) };\
         b.onload = () => { b.onload = null; b.srcdoc = b.srcdoc }</script>",
    );
    let inner = page(
        "<script>parent.ran(location.search ? 2 : 1); if (!location.search) location.replace('?x')</script>",
    );
    let (addr, log) = serve(&[
        ("a.test/", "", &outer),
        ("a.test/in", "", &inner),
        ("a.test/in?x", "", &page("<script>parent.ran(2)</script>")),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    r.settle_to(&["1,1,1,2,2,2,3,3"]);
    let log = log.lock().unwrap();
    assert_eq!(log.iter().filter(|l| *l == "a.test/in").count(), 3);
}

/// A button beside an editor that is in a frame: what is typed goes on into the editor, and a
/// page of another origin does not get hold of it.
#[test]
fn what_is_typed_goes_where_pages_of_one_origin_agree_on() {
    let outer = page(
        "<script>const keys = []; const hear = (w, name) => w.addEventListener('keydown', e => {\
           keys.push(name + e.key); document.title = keys.join() })</script>\
         <iframe id=f style='width:200px;height:40px'></iframe>\
         <a onmousedown='event.preventDefault()'>stays</a><a onclick='f.contentDocument.body.focus()'>goes</a>\
         <a>takes</a><iframe id=g src=//b.test/ style='height:40px'></iframe><a onclick='g.focus()'>gives</a><script>\
         f.contentDocument.body.contentEditable = 'true'; hear(window, 'o'); hear(f.contentWindow, 'f');\
         onmessage = e => { keys.push(e.data); document.title = keys.join() }</script>",
    );
    let (addr, _) = serve(&[
        ("a.test/", "", &outer),
        (
            "b.test/",
            "",
            "<input id=i autofocus><script>let n = 0; const t = setInterval(() => { if (++n > 20) clearInterval(t); window.focus(); i.focus() }, 1);\
             onkeydown = e => top.postMessage('g' + e.key, '*')</script>",
        ),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    let say = |r: &mut Reader, y: i32, c: char| {
        r.click(10, y);
        std::thread::sleep(Duration::from_millis(10));
        r.settle();
        r.shell
            .handle(&mut r.hand, Event::Key(KeyEvent::new(Key::Char(c))));
        r.settle();
    };
    say(&mut r, 20, '1');
    // It keeps the keyboard out of the page around the editor.
    say(&mut r, 50, '2');
    // That one takes it, and gives it away again.
    say(&mut r, 90, '3');
    say(&mut r, 70, '4');
    // One of another origin has it once it is given it, and not before.
    say(&mut r, 90, '5');
    say(&mut r, 150, '6');
    assert_eq!(r.shell.tab_titles(), ["f1,f2,o3,f4,o5,g6"]);
}

/// As in the pages of older switches, cameras and projectors.
#[test]
fn a_frameset_shares_the_window_out_among_pages() {
    let set = "<title>Device</title><frameset rows='50,*' border=0><frame src=/top scrolling=no>\
               <frameset cols='100,*'><frame src=/menu name=menu><frame src=/state name=main>\
               </frameset><noframes><body>No frames</body></noframes></frameset>";
    let menu = "<body style='margin:0;background:#00f'><a href=/setup target=main \
                style='display:block;height:100px'>Setup</a><a href=# \
                onclick='parent.main.document.body.style.background = \"#ff0\"; return false' \
                style='display:block;height:100px'>Yellow</a><a href=# \
                onclick='top.frames[2].location = \"/state\"' \
                style='display:block;height:100px'>State</a>";
    let (addr, _) = serve(&[
        ("a.test/", "", set),
        ("a.test/top", "", "<body bgcolor=red>"),
        ("a.test/menu", "", menu),
        ("a.test/state", "", "<body bgcolor=lime>"),
        ("a.test/setup", "", "<p>words"),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    let v = r.shell.view();
    assert_eq!(r.colour(1, 1), [255, 0, 0]);
    assert_eq!(r.colour(v.w - 20, 49), [255, 0, 0]);
    assert_eq!(r.colour(99, 51), [0, 0, 255]);
    assert_eq!(r.colour(101, 51), [0, 255, 0]);
    assert_eq!(r.colour(v.w - 20, v.h - 20), [0, 255, 0]);
    r.click(50, 100);
    assert_eq!(r.address(), "http://a.test/");
    assert_eq!(r.colour(300, 300), [255; 3]);
    r.click(50, 200);
    assert_eq!(r.colour(300, 300), [255, 255, 0]);
    r.click(50, 300);
    assert_eq!(r.colour(300, 300), [0, 255, 0]);
}

#[test]
fn a_stranger_in_a_frame_does_not_move_the_one_beside_it() {
    let page = "<style>body { margin: 0 } iframe { border: 0; width: 200px; height: 200px }</style>\
                <iframe src=//b.test/ad></iframe><iframe src=/pay name=pay></iframe>";
    let (addr, _) = serve(&[
        ("a.test/", "", page),
        ("a.test/pay", "", "<body bgcolor=lime>"),
        (
            "b.test/ad",
            "",
            "<body style='margin:0'><a href=/false target=pay \
             style='display:block;height:200px;background:red'>x",
        ),
        ("b.test/false", "", "<body bgcolor=blue>"),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    assert_eq!(r.colour(300, 100), [0, 255, 0]);
    r.click(100, 100);
    // It is a window of its own, as if there were none of that name.
    assert_eq!(r.shell.tab_titles().len(), 2);
    assert_eq!(r.address(), "http://b.test/false");
    let first = r.shell.tab_ids()[0];
    r.shell.apply(px_ui::input::AppRequest::ActivateTab(first));
    r.settle();
    assert_eq!(r.colour(300, 100), [0, 255, 0]);
}

/// Shops and sign-in pages lead on this way where a script might not run, and so do the
/// addresses that search results go by.
#[test]
fn a_page_can_lead_on_by_itself() {
    let framed = page("<iframe src=/in></iframe>");
    let scripted = page(
        "<noscript><meta http-equiv=refresh content='0;url=/none'></noscript><p>here\
         <script>document.title = 1</script>",
    );
    let (addr, log) = serve(&[
        (
            "a.test/",
            "",
            "<meta http-equiv=Refresh content=\"0; URL='/two?a=1&amp;b=2'\"><p>one",
        ),
        ("a.test/two?a=1&b=2", "\r\nRefresh: 0;url=/three", ""),
        // The first that can be made sense of counts, and a script is no place to go.
        (
            "a.test/three",
            "",
            "<meta http-equiv=refresh content='soon'>\
             <meta http-equiv=refresh content='0;url=javascript:void(0)'>\
             <meta http-equiv=refresh content='0;url=/no'><p>three",
        ),
        ("a.test/framed", "", &framed),
        (
            "a.test/in",
            "",
            "<meta http-equiv=refresh content='0;in2'><p>first",
        ),
        ("a.test/in2", "", "<p>second"),
        ("a.test/scripted", "", &scripted),
        // Not before its time.
        (
            "a.test/later",
            "",
            "<meta http-equiv=refresh content='3600;url=/no'><p>later",
        ),
    ]);
    let r = Reader::at(addr, "http://a.test/");
    assert_eq!(r.address(), "http://a.test/three");
    let mut r = Reader::at(addr, "http://a.test/framed");
    r.settle();
    assert_eq!(r.address(), "http://a.test/framed");
    assert!(r.framed()[0].contains("second"), "{:?}", r.framed());
    for stays in ["scripted", "later"] {
        let at = format!("http://a.test/{stays}");
        assert_eq!(Reader::at(addr, &at).address(), at);
    }
    let log = log.lock().unwrap();
    assert!(!log.iter().any(|l| l.contains("/no")), "{log:?}");
}

#[test]
fn an_empty_page_in_a_frame_is_a_page_of_its_site() {
    let outer = page(
        "<iframe src=/empty onload=\"let d = this.contentDocument;\
         d.body.append('mine'); document.title = d.body.textContent + d.URL\"></iframe>",
    );
    let (addr, _) = serve(&[("a.test/", "", &outer), ("a.test/empty", "", "")]);
    let r = Reader::at(addr, "http://a.test/");
    assert_eq!(r.shell.active_title(), "minehttp://a.test/empty");
}

/// How much of the page's address goes along is for the page to say, and "nothing" above all.
#[test]
fn a_page_can_keep_to_itself_where_a_request_comes_from() {
    let note = |at: &str, req: &str| {
        let said = req.lines().find_map(|l| l.strip_prefix("Referer: "));
        format!("{at} {}", said.unwrap_or("-"))
    };
    let links = page(
        "<a rel='nofollow NoReferrer' href=//b.test/1>1</a>\
         <a referrerpolicy=origin href=/2>2</a><a href=//b.test/3>3</a>\
         <a onclick=\"open('//b.test/4', '_blank', 'noreferrer')\">4</a>\
         <form action=//b.test/5 rel=noreferrer><button style='display:block;margin:0;\
         height:20px'>5</button></form>\
         <img referrerpolicy=no-referrer src=//b.test/quiet.png><img src=//b.test/i.png>\
         <script referrerpolicy=no-referrer src=//b.test/quiet.js></script>\
         <link rel=stylesheet referrerpolicy=no-referrer href=//b.test/quiet.css>\
         <script>let i = new Image; i.referrerPolicy = 'no-referrer';\
         i.src = '//b.test/made.png'</script>",
    );
    let quiet = page(
        "<meta name=Referrer content=never><a href=//b.test/3>3</a><a href=/2>2</a>\
         <img src=//b.test/i.png><iframe src=//b.test/f></iframe>",
    );
    let sites = [
        ("a.test/", "", links.as_str()),
        ("a.test/quiet", "", quiet.as_str()),
        (
            "a.test/list",
            "",
            "<script>history.pushState(1, '', '?size=9'); setTimeout(() => { fetch('/more');\
             new Image().src = '//b.test/i.png' }, 30)</script>",
        ),
    ];
    let (addr, log) = serve_and_note(&sites, note);
    let heard = |log: &Log| {
        let mut all = std::mem::take(&mut *log.lock().unwrap());
        all.sort();
        all.join("\n")
    };
    let _ = Reader::at(addr, "http://a.test/");
    assert_eq!(
        heard(&log),
        "a.test/ -\nb.test/i.png http://a.test/\nb.test/made.png -\nb.test/quiet.css -\n\
         b.test/quiet.js -\nb.test/quiet.png -"
    );
    for (row, said) in [
        (0, "b.test/1 -"),
        (1, "a.test/2 http://a.test/"),
        (2, "b.test/3 http://a.test/"),
        (3, "b.test/4 -"),
        (4, "b.test/5? -"),
    ] {
        let mut r = Reader::at(addr, "http://a.test/");
        heard(&log);
        r.click(5, row * 20 + 10);
        assert_eq!(heard(&log), said);
    }
    let _ = Reader::at(addr, "http://a.test/quiet");
    assert_eq!(heard(&log), "a.test/quiet -\nb.test/f -\nb.test/i.png -");
    // A shop that shows another list without loading a page is where it says it is.
    let _ = Reader::at(addr, "http://a.test/list");
    assert_eq!(
        heard(&log),
        "a.test/list -\na.test/more http://a.test/list?size=9\nb.test/i.png http://a.test/"
    );
    for (row, said) in [(0, "b.test/3 -"), (1, "a.test/2 -")] {
        let mut r = Reader::at(addr, "http://a.test/quiet");
        heard(&log);
        r.click(5, row * 20 + 10);
        assert_eq!(heard(&log), said);
    }
}

#[test]
fn a_picture_may_have_links_in_it() {
    let picture = "<svg xmlns='http://www.w3.org/2000/svg' width='100' height='60'/>";
    let outer = page(&format!(
        "<div style='height:20px'></div><img usemap=#shop style='padding:10px;\
         display:block' src=\"data:image/svg+xml,{}\"><map name=shop>\
         <area alt=Road shape=rect coords=0,0,50,60 href=/road>\
         <area alt=Trail shape=circle coords=75,30,20 href=/trail onclick='document.title=\
         event.target.alt+event.offsetX'></map>",
        picture.replace('#', "%23").replace('"', "'")
    ));
    let (addr, _) = serve(&[
        ("a.test/", "", &outer),
        ("a.test/road", "", "<p>road"),
        ("a.test/trail", "", "<p>trail"),
    ]);
    let mut r = Reader::at(addr, "http://a.test/");
    for (x, y, hand) in [
        (5, 60, false),
        (15, 60, true),
        (62, 60, false),
        (90, 60, true),
    ] {
        r.pointer(x, y, PointerKind::Move);
        r.settle();
        let is = r.hand.cursor == Some(CursorShape::Pointer);
        assert_eq!(is, hand, "{x} {:?}", r.hand.cursor);
    }
    r.click(90, 60);
    assert_eq!(r.address(), "http://a.test/trail");
    let mut r = Reader::at(addr, "http://a.test/");
    r.click(200, 200);
    for key in [Key::Tab, Key::Enter] {
        let key = Event::Key(KeyEvent::new(key));
        r.shell.handle(&mut r.hand, key);
        r.settle();
    }
    assert_eq!(r.address(), "http://a.test/road");
}

/// Shops have their photos on a server of their own, and what lets the reader design
/// something reads them from there.
#[test]
fn a_picture_that_is_shared_may_be_read_by_scripts() {
    let svg = "<svg xmlns='http://www.w3.org/2000/svg' width='20' height='20'>\
               <rect width='20' height='20' fill='#00f'/></svg>";
    let kind = "\r\nContent-Type: image/svg+xml";
    let shared = format!("{kind}\r\nAccess-Control-Allow-Origin: *");
    let outer = page(
        "<img src=//b.test/shared.svg><img id=own src=//b.test/own.svg crossorigin>\
         <script>let said = [];\
         function read(i) { let c = document.createElement('canvas').getContext('2d');\
         c.drawImage(i, 0, 0);\
         try { return c.getImageData(5, 5, 1, 1).data.join() } catch (e) { return e.name } }\
         function say(what) { said.push(what); if (said.length == 3)\
         document.title = said.sort().join(' ') }\
         own.onerror = () => say('refused'); own.onload = () => say('no');\
         onload = () => { say(read(document.images[0]));\
         let i = new Image; i.crossOrigin = 'anonymous'; i.src = '//b.test/shared.svg';\
         i.onload = () => say(read(i)); }</script>",
    );
    let (addr, log) = serve_and_note(
        &[
            ("a.test/", "", &outer),
            ("b.test/shared.svg", &shared, svg),
            ("b.test/own.svg", kind, svg),
        ],
        |at, req| format!("{at} {}", req.contains("Origin: ")),
    );
    let r = Reader::at(addr, "http://a.test/");
    assert_eq!(
        r.shell.active_title(),
        "0,0,255,255 SecurityError refused",
        "{:?}",
        log.lock().unwrap()
    );
}
