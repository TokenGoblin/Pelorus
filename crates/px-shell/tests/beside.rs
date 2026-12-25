#![cfg(feature = "testing")]

//! Two windows of one browser (ADR 121): what they have together, what one hears of the
//! other, and what is left when one of them is closed.

use std::cell::RefCell;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use px_page::Local;
use px_paint::raster::Canvas;
use px_shell::shell::{Opening, Shared, What};
use px_shell::web::Net;
use px_shell::{Shell, Target};
use px_ui::PlatformConfig;
use px_ui::geom::{Rect, Size};
use px_ui::input::{
    AppRequest, Button, CursorShape, Event, Modifiers, PointerEvent, PointerKind, WindowAction,
};
use px_ui::platform::{PlatformError, PlatformWindow};
use px_ui::settings::Setting;
use px_ui::theme::Theme;

struct Mock;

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
    fn set_cursor(&mut self, _: CursorShape) {}
    fn set_ime_allowed(&mut self, _: bool) {}
    fn set_ime_cursor_area(&mut self, _: Rect) {}
    fn clipboard_write(&mut self, _: &str) {}
    fn clipboard_request_read(&mut self) {}
    fn window_action(&mut self, _: WindowAction) {}
    fn request_redraw(&mut self) {}
}

/// Every path is this page, whose title is the path and what its scripts hear.
const PAGE: &str = "<!doctype html><style>body { margin: 0; font: 20px/40px Ahem }</style>\
    <a href=/linked>link</a><script>\
    const say = t => { document.title += ' ' + t };\
    document.title = location.pathname;\
    onstorage = e => say(e.key + '=' + e.newValue);\
    const all = new BroadcastChannel('all');\
    all.onmessage = e => say('heard ' + e.data);\
    const open = indexedDB.open('things', 1);\
    open.onupgradeneeded = () => open.result.createObjectStore('s');\
    const put = v => { open.result.transaction('s', 'readwrite').objectStore('s').put(v, 1) };\
    const get = () => { open.result.transaction('s').objectStore('s').get(1).onsuccess =\
        e => say('has ' + e.target.result) };\
    const own = () => navigator.locks.request('one', () => new Promise(done => {\
        say('own'); window.done = done }));\
    onhashchange = () => { eval(decodeURIComponent(location.hash.slice(1))) };\
    </script>";

/// The server, and the paths and cookies that it was asked for with.
fn serve() -> (SocketAddr, Arc<std::sync::Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let seen: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let log = Arc::clone(&seen);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { return };
            let mut buf = [0u8; 8192];
            let n = s.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let path = req.split(' ').nth(1).unwrap_or("/").to_owned();
            let of = |name: &str| {
                let line = req.lines().find_map(|l| l.strip_prefix(name));
                line.unwrap_or("none").to_owned()
            };
            let (cookie, from) = (of("Cookie: "), of("Referer: "));
            log.lock().unwrap().push(format!("{path} {cookie} {from}"));
            let more = match path.as_str() {
                "/signin" => "Set-Cookie: who=me; SameSite=Lax\r\n",
                _ => "",
            };
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n{more}Content-Length: {}\r\n\
                 Connection: close\r\n\r\n",
                PAGE.len()
            );
            let _ = s.write_all((head + PAGE).as_bytes());
        }
    });
    (addr, seen)
}

type Opened = Rc<RefCell<Vec<Opening>>>;

struct Window {
    s: Shell,
    opened: Opened,
}

fn browser(addr: SocketAddr, profile: Option<&Path>) -> Arc<Shared> {
    let limit = Instant::now() + Duration::from_secs(20);
    loop {
        let mut net = Net::default();
        if let Some(p) = profile {
            net = net.with_profile(p.to_path_buf());
        }
        net.connect_to = Some(addr);
        // One browser has a profile at a time, and a thread of the last one may still be at
        // its end.
        if profile.is_none() || net.settings().is_ok() {
            return Shared::new(net);
        }
        assert!(Instant::now() < limit, "the profile is never free");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn window(shared: &Arc<Shared>, start: &[Target]) -> Window {
    let mut s = Shell::beside(
        shared,
        (Size::new(900, 600), PlatformConfig::desktop()),
        Theme::Dark,
        start,
        Box::new(Local::default()),
    );
    let opened = Opened::default();
    let log = Rc::clone(&opened);
    s.open_windows(move |o| {
        log.borrow_mut().push(o);
        true
    });
    Window { s, opened }
}

fn at(path: &str) -> [Target; 1] {
    [Target::web(&format!("http://site.test{path}"))]
}

/// Look at all of them in turn until this is so.
fn until(all: &mut [&mut Window], done: impl Fn(&[&mut Window]) -> bool) {
    let limit = Instant::now() + Duration::from_secs(20);
    while !done(all) {
        let titles: Vec<_> = all.iter().map(|w| w.s.tab_titles()).collect();
        assert!(Instant::now() < limit, "it never happened: {titles:?}");
        for w in all.iter_mut() {
            w.s.poll(&mut Mock);
            w.s.frame();
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

impl Window {
    fn settle(&mut self) {
        until(&mut [self], |w| !w[0].s.is_loading());
    }

    /// Have a script run in the page.
    fn run(&mut self, script: &str) {
        let url = self.s.address_text();
        let url = url.split('#').next().unwrap().to_owned();
        self.s
            .apply(AppRequest::Navigate(format!("http://{url}#{script}")));
        self.settle();
    }

    fn title(&self) -> String {
        self.s.active_title()
    }

    fn click(&mut self, x: i32, y: i32, shift: bool) {
        let v = self.s.view();
        for kind in [
            PointerKind::Move,
            PointerKind::Down(Button::Primary),
            PointerKind::Up(Button::Primary),
        ] {
            let mut p = PointerEvent::new(v.x + x, v.y + y, kind);
            p.mods = Modifiers {
                shift,
                ..Modifiers::NONE
            };
            self.s.handle(&mut Mock, Event::Pointer(p));
        }
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("px-beside-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Who signs in to a site in one window is signed in in the other, and the pages of a site
/// hear of each other as two tabs of a window do.
#[test]
fn pages_of_a_site_have_the_same_in_two_windows() {
    let (addr, seen) = serve();
    let shared = browser(addr, None);
    let mut a = window(&shared, &at("/signin"));
    a.settle();
    let mut b = window(&shared, &at("/b"));
    b.settle();
    assert!(seen.lock().unwrap().contains(&"/b who=me none".to_string()));

    a.run("localStorage.x = 'one'");
    until(&mut [&mut a, &mut b], |w| w[1].title() == "/b x=one");
    b.run("all.postMessage(localStorage.x)");
    until(&mut [&mut a, &mut b], |w| {
        w[0].title() == "/signin heard one"
    });
    // A database that both have open.
    a.run("put(7)");
    a.run("get()");
    until(&mut [&mut a, &mut b], |w| w[0].title().ends_with(" has 7"));
    // What it did is on its way to the other.
    let limit = Instant::now() + Duration::from_secs(20);
    while !b.title().ends_with("has 7") {
        assert!(Instant::now() < limit);
        a.s.poll(&mut Mock);
        b.run("document.title = ''; get()");
        b.run("");
        b.s.poll(&mut Mock);
    }

    // What one has the other waits for, until the window that has it is gone.
    a.run("own()");
    until(&mut [&mut a, &mut b], |w| w[0].title().ends_with(" own"));
    b.run("own()");
    for _ in 0..20 {
        a.s.poll(&mut Mock);
        b.s.poll(&mut Mock);
    }
    assert!(!b.title().ends_with(" own"));
    a.s.close();
    drop(a);
    until(&mut [&mut b], |w| w[0].title().ends_with(" own"));
    // The site has what it had.
    b.run("say(localStorage.x)");
    until(&mut [&mut b], |w| w[0].title().ends_with(" own one"));
}

/// A link opened in a window of its own goes along as one that is opened in a tab does.
#[test]
fn a_link_is_opened_in_another_window() {
    let (addr, seen) = serve();
    let shared = browser(addr, None);
    let mut a = window(&shared, &at("/a"));
    a.settle();
    a.click(10, 20, true);
    until(&mut [&mut a], |w| !w[0].opened.borrow().is_empty());
    assert_eq!(a.title(), "/a", "it stays where it is");
    let opening = a.opened.borrow_mut().remove(0);
    assert!(matches!(opening.what, What::Link(_)));
    assert_eq!(opening.size, Size::new(900, 600));
    let mut b = window(&shared, &[]);
    b.s.begin_with(opening.what);
    until(&mut [&mut b], |w| w[0].title() == "/linked");
    let seen = seen.lock().unwrap();
    assert_eq!(seen.last().unwrap(), "/linked none http://site.test/a");
}

/// What the reader changes in one window is so in the other: a switch, a bookmark, how large a
/// site is.
#[test]
fn the_reader_has_one_browser() {
    let (addr, _) = serve();
    let dir = temp_dir("one");
    let shared = browser(addr, Some(&dir));
    let (mut a, mut b) = (window(&shared, &at("/a")), window(&shared, &at("/b")));
    a.settle();
    b.settle();
    b.s.apply(AppRequest::OpenSettings);
    let light = |w: &Window| {
        let rows = w.s.chrome().settings().rows();
        rows.iter()
            .find(|r| r.setting == Setting::Light)
            .unwrap()
            .on
    };
    assert!(!light(&b));
    a.s.apply(AppRequest::Set {
        setting: Setting::Light,
        on: true,
    });
    until(&mut [&mut a, &mut b], |w| light(w[1]));

    a.s.apply(AppRequest::Zoom(px_ui::input::ZoomStep::In));
    assert_eq!((a.s.zoom(), b.s.zoom()), (110, 110));
    a.s.apply(AppRequest::ToggleBookmark);
    b.s.apply(AppRequest::OpenPlaces(px_ui::places::PlacesTab::Bookmarks));
    let list = &b.s.chrome().places().view().list;
    assert_eq!(list[0].url, "http://site.test/a");
    drop((a, b));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The tabs of both windows are there the next time, each in a window. Those of a window that
/// is closed while there is another are closed.
#[test]
fn the_tabs_of_both_windows_come_back() {
    let (addr, _) = serve();
    let dir = temp_dir("tabs");
    let file = dir.join(px_brand::CONFIG_DIR).join("tabs");
    {
        let shared = browser(addr, Some(&dir));
        let mut a = window(&shared, &at("/a"));
        a.settle();
        a.s.apply(AppRequest::Set {
            setting: Setting::KeepTabs,
            on: true,
        });
        let mut b = window(&shared, &[]);
        b.s.begin_with(What::Nothing);
        b.s.apply(AppRequest::Navigate("http://site.test/b".into()));
        b.settle();
        let limit = Instant::now() + Duration::from_secs(30);
        let both = |t: String| t.contains("/a") && t.contains("/b");
        while !std::fs::read_to_string(&file).is_ok_and(both) {
            assert!(Instant::now() < limit);
            until(&mut [&mut a, &mut b], |_| true);
            a.s.poll(&mut Mock);
            b.s.poll(&mut Mock);
            std::thread::sleep(Duration::from_millis(20));
        }
        // As if the computer had stopped here: neither is closed.
    }
    let shared = browser(addr, Some(&dir));
    let mut a = window(&shared, &[]);
    a.s.bring_tabs_back(false);
    a.settle();
    assert_eq!(a.s.tab_titles(), ["/a"]);
    let other = a.opened.borrow_mut().remove(0);
    let mut b = window(&shared, &[]);
    b.s.begin_with(other.what);
    b.settle();
    assert_eq!(b.s.tab_titles(), ["/b"]);
    a.s.close();
    drop(a);
    let left = std::fs::read_to_string(&file).unwrap();
    assert!(left.contains("/b") && !left.contains("/a"), "{left}");
    b.s.close();
    drop(b);
    let left = std::fs::read_to_string(&file).unwrap();
    assert!(left.contains("/b"), "{left}");
    drop(shared);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// What another program opens comes where the reader was last, also after the window is closed
/// that heard it at first.
#[test]
fn what_other_programs_open_comes_where_the_reader_is() {
    use px_broker::links::{Links, pass_on};
    let (addr, _) = serve();
    let shared = browser(addr, None);
    let place = format!("px-shell-beside-{}", std::process::id());
    let open = || {
        let here = place.clone();
        move || Links::open(&here, Arc::new(|| {})).ok()
    };
    let (mut a, mut b) = (window(&shared, &at("/a")), window(&shared, &at("/b")));
    a.s.hear_links(open());
    b.s.hear_links(open());
    a.s.lead();
    a.settle();
    b.settle();
    let pass = |path: &str| assert!(pass_on(&place, &[format!("http://site.test{path}")]));
    a.s.handle(&mut Mock, Event::WindowFocus(true));
    pass("/one");
    until(&mut [&mut a, &mut b], |w| w[0].title() == "/one");
    b.s.handle(&mut Mock, Event::WindowFocus(true));
    pass("/two");
    until(&mut [&mut a, &mut b], |w| w[1].title() == "/two");
    // The browser started again without an address is another window.
    assert!(pass_on(&place, &[]));
    until(&mut [&mut a, &mut b], |w| w[1].opened.borrow().len() == 1);
    a.s.close();
    drop(a);
    b.s.poll(&mut Mock);
    pass("/three");
    until(&mut [&mut b], |w| w[0].title() == "/three");
}
