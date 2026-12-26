//! ADR 065: a page in a frame of another origin is in a process of its own. The window and
//! the processes are the real ones, and so are the sites, which are ports of this computer:
//! each is an origin.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use px_broker::page::NoFaces;
use px_ipc::page::{Home, News, Opening, PageId, Pages, ToPage};
use px_paint::raster::Canvas;
use px_shell::remote::Remote;
use px_shell::web::Net;
use px_shell::{Shell, Target};
use px_ui::PlatformConfig;
use px_ui::geom::{Rect, Size};
use px_ui::input::{Button, CursorShape, Event, PointerEvent, PointerKind, WindowAction};
use px_ui::platform::{PlatformError, PlatformWindow};
use px_ui::theme::Theme;

/// A machine that runs many things at once.
const PATIENT: Duration = Duration::from_secs(100);

struct Nobody;

impl PlatformWindow for Nobody {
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

/// The pages, and the test that watches them.
#[derive(Clone)]
struct Watched(Arc<Mutex<Remote>>);

impl Watched {
    fn get(&self) -> MutexGuard<'_, Remote> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Pages for Watched {
    fn open(&mut self, page: PageId, home: &Home, opening: Opening) {
        self.get().open(page, home, opening);
    }
    fn tell(&mut self, message: ToPage) {
        self.get().tell(message);
    }
    fn flush(&mut self) {
        self.get().flush();
    }
    fn news(&mut self) -> Vec<News> {
        self.get().news()
    }
    fn is_settled(&self, page: PageId) -> bool {
        self.get().is_settled(page)
    }
    fn wait(&mut self, at_most: Duration) {
        self.get().wait(at_most);
    }
    fn trouble(&self) -> Option<String> {
        self.get().trouble()
    }
}

/// See `tests/pages.rs`.
fn can_sandbox() -> bool {
    if px_sandbox::detect().clears_floor() {
        return true;
    }
    assert!(
        std::env::var_os("PX_REQUIRE_SANDBOX").is_none(),
        "this machine does not clear the sandbox floor"
    );
    false
}

/// A site that answers everything with what `page` says of its own address and the path.
fn site(page: impl Fn(&str) -> String + Send + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { return };
            let mut buf = vec![0u8; 8192];
            let n = s.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let body = page(req.split(' ').nth(1).unwrap_or("/"));
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    at
}

fn open(url: &str) -> (Shell, Watched) {
    let program = PathBuf::from(env!("CARGO_BIN_EXE_px-content"));
    let pages = Watched(Arc::new(Mutex::new(Remote::of(program, Arc::new(NoFaces)))));
    let mut s = Shell::new(
        Size::new(900, 600),
        PlatformConfig::desktop(),
        Theme::Light,
        &[Target::web(url)],
        Net::default(),
        Box::new(pages.clone()),
    );
    s.set_patience(PATIENT);
    (s, pages)
}

fn until(s: &mut Shell, what: &str, done: impl Fn(&Shell) -> bool) {
    let since = Instant::now();
    while !done(s) {
        assert!(
            since.elapsed() < PATIENT,
            "{what}: {:?} with {} frames",
            s.tab_titles(),
            s.frame_count()
        );
        std::thread::sleep(Duration::from_millis(2));
        s.poll(&mut Nobody);
    }
}

fn colour(s: &mut Shell, x: i32, y: i32) -> [u8; 3] {
    let v = s.view();
    let c = s.frame().unwrap();
    let p = c.pixel((v.x + x) as u32, (v.y + y) as u32).unwrap();
    [p[0], p[1], p[2]]
}

const FRAME: &str = "width=100 height=100 style='border:0;display:block'";

/// Those of one origin share a process, and one in a sandbox has its own. They know of each
/// other what they say, and all are in one picture.
#[test]
fn sandbox_framed_each_origin_has_its_process_and_they_are_one_page() {
    if !can_sandbox() {
        return;
    }
    let other = site(|path| {
        format!(
            "<!doctype html><body style='background:{}'>\
             <script>parent.postMessage(origin === 'null' ? 'nobody' : 'somebody', '*')</script>",
            if path == "/red" { "red" } else { "blue" }
        )
    });
    let to = other.clone();
    let own = site(move |path| match path {
        "/" => format!(
            "<!doctype html><style>body {{ margin: 0 }}</style><script>var s = []; \
             onmessage = e => {{ s.push(e.data); s.sort(); document.title = s }}</script>\
             <iframe {FRAME} src={to}/red></iframe><iframe {FRAME} src=/own></iframe>\
             <iframe {FRAME} src={to}/blue></iframe>\
             <iframe {FRAME} sandbox=allow-scripts src={to}/red></iframe>"
        ),
        _ => "<!doctype html><body style='background:lime'>".into(),
    });
    let (mut s, pages) = open(&format!("{own}/"));
    until(&mut s, "they speak", |s| {
        s.tab_titles() == ["nobody,somebody,somebody"] && !s.is_loading()
    });
    let seen = [50, 150, 250, 350].map(|y| colour(&mut s, 50, y));
    let (red, lime, blue) = ([255, 0, 0], [0, 255, 0], [0, 0, 255]);
    assert_eq!(seen, [red, lime, blue, red]);
    assert_eq!(s.frame_count(), 4);
    assert_eq!(pages.get().process_ids().len(), 3);
    s.apply(px_ui::input::AppRequest::NewTab);
    let first = s.tab_ids()[0];
    s.apply(px_ui::input::AppRequest::CloseTab(first));
    s.frame();
    assert_eq!(pages.get().process_ids().len(), 1, "they go with the page");
}

/// One that never ends takes nothing with it but itself.
#[test]
fn sandbox_framed_a_page_outlives_what_is_in_its_frame() {
    if !can_sandbox() {
        return;
    }
    let other = site(|_| {
        "<!doctype html><script>onmessage = () => { for (;;) JSON.stringify([1, 2, 3]); };\
         parent.postMessage(1, '*')</script>"
            .into()
    });
    let own = site(move |_| {
        format!(
            "<!doctype html><style>body {{ margin: 0; background: lime }}</style><script>\
             onmessage = e => {{ document.title = 'told'; e.source.postMessage(1, '*'); \
             setTimeout(() => {{ document.title = 'goes on' }}, 50) }}</script>\
             <iframe {FRAME} src={other}></iframe>"
        )
    });
    let (mut s, pages) = open(&own);
    s.set_patience(Duration::from_millis(100));
    until(&mut s, "it goes on", |s| s.tab_titles() == ["goes on"]);
    let hung = pages.get().process_ids();
    assert_eq!(hung.len(), 2);
    until(&mut s, "it is ended", |_| {
        let now = pages.get().process_ids();
        now.first() == hung.first() && now.get(1) != hung.get(1)
    });
    assert_eq!(s.words(), None);
    s.set_patience(PATIENT);
    assert_eq!(colour(&mut s, 200, 200), [0, 255, 0]);
    assert_eq!(s.frame_count(), 1, "it says what became of the other");
}

/// A page in a frame has the reader asked something only where it is of the site that the
/// reader sees at the top; one of another site has a no, and does not wait.
#[test]
fn sandbox_framed_only_the_site_that_shows_asks_the_reader() {
    if !can_sandbox() {
        return;
    }
    let asks = |who: &str| {
        format!("<script>parent.postMessage('{who} ' + confirm('{who}?'), '*')</script>")
    };
    let other = site(move |_| asks("theirs"));
    let top = site(move |path| match path {
        "/own" => asks("own"),
        "/boxed" => asks("boxed"),
        _ => format!(
            "<script>let all = []; addEventListener('message', e => {{\
             all.push(e.data); document.title = all.sort().join() }})</script>\
             <iframe src='{other}'></iframe><iframe src='/own'></iframe>\
             <iframe src='/boxed' sandbox='allow-scripts allow-same-origin'></iframe>"
        ),
    });
    let (mut s, _) = open(&top);
    until(&mut s, "nobody asks", |s| s.chrome().saying().is_open());
    let said = s.chrome().saying().said().unwrap().clone();
    assert_eq!((said.text.as_str(), said.again), ("own?", false));
    assert_eq!(said.site, top);
    std::thread::sleep(Duration::from_millis(550));
    let l = s.chrome().saying().layout(s.chrome().page_rect());
    let at = l.yes.center();
    let press = PointerEvent::new(at.x, at.y, PointerKind::Down(Button::Primary));
    s.handle(&mut Nobody, Event::Pointer(press));
    until(&mut s, "they do not go on", |s| {
        s.tab_titles()[0] == "boxed false,own true,theirs false"
    });
}

/// The empty window that a page opens is in the process of that page, which writes into it, and
/// what comes there later from another site is not.
#[test]
fn sandbox_framed_an_opened_window_is_its_pages_until_it_goes_elsewhere() {
    if !can_sandbox() {
        return;
    }
    let bank = site(move |_| "<script>document.title = 'bank ' + !!opener</script>".into());
    let shop = site(move |_| {
        format!(
            "<!doctype html><title>shop</title><body style='margin:0'>\
             <a style='display:block;height:50px' onclick='go()'>pay</a>\
             <a style='display:block;height:50px' onclick=\"w.location = '{bank}'\">on</a>\
             <script>let w; const go = () => {{ w = window.open('', 'till');\
               w.document.write('<title>wait</title><body style=\"margin:0;background:lime\">');\
               w.document.close() }}</script>"
        )
    });
    let (mut s, pages) = open(&shop);
    until(&mut s, "the shop", |s| s.tab_titles() == ["shop"]);
    click(&mut s, 10, 10);
    until(&mut s, "its window", |s| s.tab_titles() == ["shop", "wait"]);
    assert_eq!(colour(&mut s, 100, 100), [0, 255, 0]);
    assert_eq!(pages.get().process_ids().len(), 1);
    let first = s.tab_ids()[0];
    s.apply(px_ui::input::AppRequest::ActivateTab(first));
    click(&mut s, 10, 60);
    until(&mut s, "the bank", |s| {
        s.tab_titles() == ["shop", "bank true"]
    });
    assert_eq!(pages.get().process_ids().len(), 2);
}

fn click(s: &mut Shell, x: i32, y: i32) {
    let v = s.view();
    for kind in [
        PointerKind::Move,
        PointerKind::Down(Button::Primary),
        PointerKind::Up(Button::Primary),
    ] {
        let at = PointerEvent::new(v.x + x, v.y + y, kind);
        s.handle(&mut Nobody, Event::Pointer(at));
    }
}

/// Scripts look for how far up a domain they may set a cookie by whether it is there then,
/// and one that is not kept is not.
#[test]
fn sandbox_framed_a_script_reads_the_cookies_that_there_are() {
    if !can_sandbox() {
        return;
    }
    let own = site(|_| {
        "<!doctype html><script>document.cookie = 'a=1';\
         document.cookie = 'b=2; domain=com'; document.cookie = '__Host-c=3';\
         const was = document.cookie; document.cookie = 'a=; max-age=0';\
         document.cookie = 'd=4'; document.title = was + '|' + document.cookie</script>"
            .into()
    });
    let (mut s, _) = open(&own);
    until(&mut s, "it is told", |s| s.tab_titles() == ["a=1|d=4"]);
}

/// A script may have its answer before it goes on (ADR 136). The window goes on meanwhile,
/// and so does a page of another site; one that is stopped goes on without.
#[test]
fn sandbox_framed_a_script_waits_for_the_network_and_the_window_does_not() {
    if !can_sandbox() {
        return;
    }
    let (go, may_go) = std::sync::mpsc::channel::<()>();
    let may_go = Mutex::new(may_go);
    let own = site(move |path| match path {
        "/" => "<!doctype html><title>first</title><script>setTimeout(() => {\
                document.cookie = 'a=1'; const said = [];\
                const ask = at => {\
                  const x = new XMLHttpRequest(); x.open('GET', at, false);\
                  x.onreadystatechange = () => said.push(x.readyState);\
                  x.onload = () => said.push('load'); x.onloadend = () => said.push('end');\
                  try { x.send(); return x.status + x.responseText }\
                  catch (e) { return e.name + x.readyState + x.status }\
                };\
                const was = [ask('/slow'), ask('data:,b'), ask('http://127.0.0.1:1/')];\
                document.title = was + ' ' + said\
                }, 300)</script>"
            .into(),
        "/slow" => {
            let _ = may_go.lock().unwrap().recv();
            "a".into()
        }
        _ => String::new(),
    });
    let ticks = site(|_| {
        "<!doctype html><title>0</title><script>let n = 0;\
         setInterval(() => document.title = ++n, 20)</script>"
            .into()
    });
    let (mut s, _) = open(&ticks);
    s.open_tab(Target::web(&own));
    until(&mut s, "it is there", |s| s.tab_titles()[1] == "first");
    let count = |s: &Shell| s.tab_titles()[0].parse::<u32>().unwrap_or(0);
    let before = count(&s);
    until(&mut s, "the other waits too", |s| count(s) > before + 3);
    assert_eq!(s.tab_titles()[1], "first");
    go.send(()).unwrap();
    until(&mut s, "it has its answer", |s| {
        s.tab_titles()[1] == "200a,200b,NetworkError40 4,load,end,4,load,end"
    });

    // Stopping it is a no to what it waits for.
    s.apply(px_ui::input::AppRequest::Reload);
    until(&mut s, "it loads again", |s| s.tab_titles()[1] == "first");
    let before = count(&s);
    until(&mut s, "the other waits too", |s| count(s) > before + 3);
    s.apply(px_ui::input::AppRequest::Stop);
    until(&mut s, "it goes without", |s| {
        s.tab_titles()[1] == "NetworkError40,200b,NetworkError40 4,load,end"
    });
}
