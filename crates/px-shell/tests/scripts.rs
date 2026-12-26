#![cfg(feature = "testing")]

//! Pages with scripts in the window, from a local server: the order they run in, what
//! they are told of, what they may do to the window and its history, and what they may
//! not.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use px_page::Local;
use px_paint::raster::Canvas;
use px_shell::Shell;
use px_shell::web::Net;
use px_ui::PlatformConfig;
use px_ui::geom::{Rect, Size};
use px_ui::input::{
    AppRequest, Button, CursorShape, Event, Key, KeyEvent, Modifiers, PointerEvent, PointerKind,
    Stroke, WheelEvent,
};
use px_ui::platform::{PlatformError, PlatformWindow};
use px_ui::saying::Wanted;
use px_ui::shortcuts::TabAct;
use px_ui::theme::Theme;

struct Mock;

thread_local! {
    /// The window would close.
    static CLOSED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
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
    fn set_cursor(&mut self, _: CursorShape) {}
    fn set_ime_allowed(&mut self, _: bool) {}
    fn set_ime_cursor_area(&mut self, _: Rect) {}
    fn clipboard_write(&mut self, _: &str) {}
    fn clipboard_request_read(&mut self) {}
    fn window_action(&mut self, action: px_ui::input::WindowAction) {
        if action == px_ui::input::WindowAction::Close {
            CLOSED.with(|c| c.set(true));
        }
    }
    fn request_redraw(&mut self) {}
}

/// Agree to a `WebSocket`, greet, and say everything back until the page is done or says
/// that it is enough.
fn talk(mut s: std::net::TcpStream, req: &str) {
    let key = req
        .lines()
        .find_map(|l| l.strip_prefix("Sec-WebSocket-Key: "));
    let about = req.contains("Sec-WebSocket-Protocol: chat, news\r\n");
    let answer = format!(
        "HTTP/1.1 101 Go\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n{}Sec-WebSocket-Accept: {}\r\n\r\n",
        if about {
            "Sec-WebSocket-Protocol: news\r\n"
        } else {
            ""
        },
        px_net::sock::accept(key.unwrap_or_default()),
    );
    // A greeting, and whether anybody is there.
    let _ = s.write_all(&[answer.as_bytes(), &[0x81, 2, b'h', b'i', 0x89, 0]].concat());
    let mut head = [0; 6];
    while s.read_exact(&mut head[..2]).is_ok() {
        let more = if head[1] == 0x80 | 126 { 2 } else { 0 };
        let mut long = [0; 2];
        s.read_exact(&mut long[..more]).unwrap();
        s.read_exact(&mut head[2..]).unwrap();
        let len = match more {
            0 => usize::from(head[1] & 0x7f),
            _ => usize::from(u16::from_be_bytes(long)),
        };
        let mut bytes = vec![0; len];
        s.read_exact(&mut bytes).unwrap();
        let mask = head[2..].iter().cycle();
        bytes.iter_mut().zip(mask).for_each(|(b, m)| *b ^= m);
        if bytes == b"enough" {
            let _ = s.write_all(b"\x88\x06\x0f\xa1fine");
            continue;
        }
        if head[0] == 0x8a {
            bytes = b"it is there".to_vec();
            head[..2].copy_from_slice(&[0x81, 11]);
        }
        let mut back = vec![head[0], head[1] & 0x7f];
        back.extend_from_slice(&long[..more]);
        back.extend_from_slice(&bytes);
        let _ = s.write_all(&back);
        if head[0] == 0x88 {
            return;
        }
    }
}

/// Path and `Cookie` header of each request.
type Seen = Arc<Mutex<Vec<(String, String)>>>;

/// A path, more header lines, and the body, which is a script when the path says so.
type Route = (&'static str, &'static str, &'static str);

struct Window {
    s: Shell,
    pages: Local,
    seen: Seen,
}

#[cfg(test)]
fn site(routes: &'static [Route]) -> Window {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let seen: Seen = Arc::default();
    let log = Arc::clone(&seen);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { return };
            let mut buf = vec![0u8; 16 << 10];
            let n = s.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let path = req.split(' ').nth(1).unwrap_or("/").to_string();
            if path == "/slow" {
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_secs(15));
                    drop(s);
                });
                continue;
            }
            let cookie = req.lines().find_map(|l| l.strip_prefix("Cookie: "));
            let cookie = cookie.unwrap_or("").to_string();
            log.lock().unwrap().push((path.clone(), cookie));
            let route = routes.iter().find(|r| r.0 == path);
            let (more, body) = route.map_or(("", "<title>nothing</title>"), |r| (r.1, r.2));
            let kind = if path.ends_with(".js") {
                "text/javascript"
            } else {
                "text/html"
            };
            let kind = if more.contains("Content-Type") {
                String::new()
            } else {
                format!("Content-Type: {kind}\r\n")
            };
            let status = if more.contains("Location:") {
                "302 Found"
            } else {
                "200 OK"
            };
            if path.starts_with("/talk") {
                std::thread::spawn(move || talk(s, &req));
                continue;
            }
            if path.starts_with("/bits") {
                std::thread::spawn(move || {
                    let head = format!("HTTP/1.1 200 OK\r\n{more}Connection: close\r\n\r\n");
                    let _ = s.write_all(head.as_bytes());
                    for bit in body.split('|') {
                        std::thread::sleep(Duration::from_millis(80));
                        if s.write_all(bit.as_bytes()).is_err() {
                            return;
                        }
                    }
                });
                continue;
            }
            let answer = format!(
                "HTTP/1.1 {status}\r\n{kind}{more}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = s.write_all(answer.as_bytes());
        }
    });
    let mut net = Net::default();
    net.connect_to = Some(addr);
    let pages = Local::default();
    let s = Shell::new(
        Size::new(900, 600),
        PlatformConfig::desktop(),
        Theme::Light,
        &[],
        net,
        Box::new(pages.clone()),
    );
    Window { s, pages, seen }
}

#[cfg(test)]
fn open(routes: &'static [Route], path: &str) -> Window {
    let mut w = site(routes);
    w.go(path);
    w
}

#[cfg(test)]
impl Window {
    fn go(&mut self, path: &str) {
        let to = format!("http://site.test{path}");
        self.s.apply(AppRequest::Navigate(to));
        self.settle();
    }

    /// Let everything happen that is going to by itself.
    fn settle(&mut self) {
        let until = Instant::now() + Duration::from_secs(20);
        while let Some(wait) = self.s.poll(&mut Mock) {
            assert!(Instant::now() < until, "it never came to rest");
            std::thread::sleep(wait.min(Duration::from_millis(5)));
        }
        self.s.frame().unwrap();
    }

    fn turn(&mut self, what: AppRequest) {
        self.s.apply(what);
        self.settle();
    }

    /// The pointer is there, and nothing pressed.
    fn point(&mut self, x: i32, y: i32) {
        let v = self.s.view();
        let at = PointerEvent::new(v.x + x, v.y + y, PointerKind::Move);
        self.s.handle(&mut Mock, Event::Pointer(at));
        self.settle();
    }

    fn click(&mut self, x: i32, y: i32) {
        let v = self.s.view();
        for kind in [
            PointerKind::Move,
            PointerKind::Down(Button::Primary),
            PointerKind::Up(Button::Primary),
        ] {
            let at = PointerEvent::new(v.x + x, v.y + y, kind);
            self.s.handle(&mut Mock, Event::Pointer(at));
        }
        self.settle();
    }

    fn write(&mut self, text: &str) {
        for c in text.chars() {
            let key = KeyEvent::new(Key::Char(c));
            self.s.handle(&mut Mock, Event::Key(key));
            self.s.handle(&mut Mock, Event::Text(c.to_string()));
            self.s.handle(&mut Mock, Event::KeyUp(key));
        }
        self.settle();
    }

    fn press_and_let_go(&mut self, key: Key) {
        self.s.handle(&mut Mock, Event::Key(KeyEvent::new(key)));
        self.s.handle(&mut Mock, Event::KeyUp(KeyEvent::new(key)));
        self.settle();
    }

    fn key(&mut self, key: Key) {
        self.s.handle(&mut Mock, Event::Key(KeyEvent::new(key)));
        self.settle();
    }

    fn look<R>(&self, f: impl FnOnce(&px_page::view::View) -> R) -> R {
        self.pages.look(self.s.page().unwrap(), f)
    }

    /// What the page's scripts have written into its title, and nothing that they threw.
    fn title(&self) -> String {
        assert_eq!(self.look(px_page::view::View::thrown), Vec::<String>::new());
        self.s.tab_titles()[self.s.active_tab()].clone()
    }

    fn at(&self) -> String {
        self.s.address_text()
    }

    fn asked(&self) -> Vec<String> {
        let seen = self.seen.lock().unwrap();
        seen.iter().map(|(p, _)| p.clone()).collect()
    }
}

#[test]
fn scripts_run_in_their_order() {
    let mut w = open(
        &[
            (
                "/",
                "",
                "<!doctype html><title></title><script>\
                 function log(x) { document.title += (document.title && ' ') + x }\
                 document.addEventListener('DOMContentLoaded', () => log('ready'));\
                 addEventListener('load', () => log('load:' + document.readyState));\
                 log('first')</script>\
                 <script defer src=/late.js></script><script src=/now.js></script>\
                 <p id=p>text</p><script>log(document.querySelectorAll('p').length)</script>\
                 <script type=module>log('module')</script><p>more",
            ),
            (
                "/now.js",
                "",
                "log(document.getElementById('p') ? 'wrong' : 'now')",
            ),
            (
                "/late.js",
                "",
                "log('late:' + document.querySelectorAll('p').length)",
            ),
        ],
        "/",
    );
    assert_eq!(w.title(), "first now 1 late:2 module ready load:complete");
    // And again.
    w.turn(AppRequest::Reload);
    assert_eq!(w.title(), "first now 1 late:2 module ready load:complete");
}

#[test]
fn a_field_with_a_pattern_is_sent_once_it_is_written_that_way() {
    let mut w = open(
        &[
            (
                "/",
                "",
                "<!doctype html><style>body{margin:0;font:16px/20px 'Noto Sans'}\
                 button,input{position:absolute;left:10px;width:200px;height:30px;\
                 box-sizing:border-box}</style><title></title>\
                 <form action=/sent><input name=zip pattern='[0-9]{5}(-[0-9]{4})?' \
                 title='a ZIP code' style='top:10px'>\
                 <button style='top:90px'>Send</button></form><script>\
                 let [a] = document.forms[0].elements; let was = [a.validity.patternMismatch];\
                 a.value = '8404'; was.push(a.validity.patternMismatch, a.matches(':invalid'),\
                   a.validationMessage); document.title = was;\
                 a.oninvalid = () => document.title = 'no'; a.value = '';</script>",
            ),
            ("/sent?zip=84043", "", "<title>sent</title>"),
        ],
        "/",
    );
    assert_eq!(w.title(), "false,true,true,This page asks for: a ZIP code");
    w.click(20, 20);
    w.write("8404");
    w.key(Key::Enter);
    assert_eq!(w.title(), "no");
    w.click(180, 20);
    w.key(Key::End);
    w.write("3");
    w.key(Key::Enter);
    assert_eq!(w.title(), "sent");
}

/// `field-sizing: content`: a control is as large as what is in it, also while it is written.
#[test]
fn a_field_grows_with_what_is_written_in_it() {
    let mut w = open(
        &[(
            "/",
            "",
            "<!doctype html><style>body{margin:0;font:16px/20px Ahem}\
             textarea,input,select{field-sizing:content;display:block;margin:0;padding:0;\
             border:0;font:inherit;appearance:none}textarea{width:80px}</style><title></title>\
             <textarea></textarea><input placeholder=abc><select><option>x<option>xyz</select>\
             <script>const [t, i, s] = document.querySelectorAll('textarea,input,select');\
             const say = () => document.title = [t.clientHeight, i.clientWidth, s.clientWidth,\
               i.offsetTop];\
             oninput = say; say(); const was = document.title; s.value = 'xyz'; say();\
             document.title = was + '|' + document.title</script>",
        )],
        "/",
    );
    assert_eq!(w.title(), "20,49,16,20|20,49,48,20");
    w.click(10, 10);
    w.write("abcd efgh ij");
    assert_eq!(w.title(), "60,49,48,60");
    w.click(10, 70);
    w.write("x");
    assert_eq!(w.title(), "60,17,48,60");
    w.write("yz1234");
    assert_eq!(w.title(), "60,113,48,60");
}

#[test]
fn a_page_says_in_its_own_way_what_is_wrong_in_a_form() {
    let mut w = open(
        &[
            (
                "/",
                "",
                "<!doctype html><style>body{margin:0;font:16px/20px 'Noto Sans'}\
                 button,input{position:absolute;left:10px;width:200px;height:30px;\
                 box-sizing:border-box}</style><title></title>\
                 <form action=/sent><input name=a required style='top:10px'>\
                 <input name=b type=email value=me style='top:50px'>\
                 <button style='top:90px'>Send</button></form><script>\
                 let [a, b] = document.forms[0].elements;\
                 a.addEventListener('invalid', e => { e.preventDefault();\
                   document.title += 'a:' + a.validity.valueMissing + ';' });\
                 b.oninvalid = () => document.title += 'b:' + b.validity.typeMismatch;\
                 document.forms[0].onsubmit = () => { document.title = 'sending' };\
                 a.oninput = () => document.title = '';\
                 b.oninput = () => b.setCustomValidity(b.value == 'me@x.y' ? 'Not that one.' : '');\
                 </script>",
            ),
            ("/sent?a=1&b=me%40x.yz", "", "<title>sent</title>"),
        ],
        "/",
    );
    w.click(20, 100);
    assert_eq!(w.title(), "a:true;b:true");
    // The one the page left to the browser has the keyboard, and all of it chosen.
    w.write("me@x.y");
    w.click(20, 20);
    w.write("1");
    w.key(Key::Enter);
    assert_eq!(w.title(), "b:false");
    w.write("me@x.yz");
    w.key(Key::Enter);
    assert_eq!(w.title(), "sent");
}

#[test]
fn what_moves_gets_there_and_the_page_is_told() {
    let mut w = open(
        &[(
            "/",
            "",
            "<!doctype html><style>body{margin:0;font:16px/20px 'Noto Sans'}\
             @keyframes in{from{opacity:0}}\
             #a{animation:in 60ms both;height:20px}\
             #b{position:absolute;top:100px;left:0;width:100px;height:20px;\
             transition:left 80ms linear}#b.on{left:200px}</style><title></title>\
             <div id=a>A</div><div id=b>B</div><script>\
             for (let t of ['animationstart', 'animationend', 'transitionrun',\
                            'transitionstart', 'transitionend'])\
               document.addEventListener(t, e => document.title +=\
                 `${t} ${e.animationName ?? e.propertyName} ${e.elapsedTime};`);\
             b.onclick = () => b.className = 'on';\
             b.ontransitionend = () => document.title += b.offsetLeft;\
             </script>",
        )],
        "/",
    );
    assert_eq!(w.title(), "animationstart in 0;animationend in 0.06;");
    w.click(20, 110);
    let all = w.title();
    let told = all.strip_prefix("animationstart in 0;animationend in 0.06;");
    assert_eq!(
        told,
        Some("transitionrun left 0;transitionstart left 0;200transitionend left 0.08;")
    );
}

#[test]
fn a_menu_opens_under_the_pointer_and_stays_while_it_is_in_it() {
    let mut w = open(
        &[(
            "/",
            "",
            "<!doctype html><style>body{margin:0;font:16px/20px 'Noto Sans'}\
             nav{position:absolute;top:10px;left:10px;width:100px;height:20px}\
             nav div{display:none;position:absolute;top:20px;left:0;width:100px;height:60px}\
             nav:hover div{display:block}\
             b{position:absolute;top:200px;left:0;width:40px;height:20px}\
             b:hover{left:300px}</style><title></title>\
             <nav>Bikes<div id=d>Road</div></nav><b id=b>away</b><script>\
             let said = () => document.title =\
               `${d.offsetHeight} ${d.matches(':hover')} ${b.offsetLeft}`;\
             document.onmousemove = said; d.onclick = () => document.title = 'Road';\
             </script>",
        )],
        "/",
    );
    w.point(5, 150);
    assert_eq!(w.title(), "0 false 0");
    w.point(20, 20);
    w.point(21, 60);
    assert_eq!(w.title(), "60 true 0");
    w.click(21, 60);
    assert_eq!(w.title(), "Road");
    w.point(5, 150);
    assert_eq!(w.title(), "0 false 0");
    // One that goes away from under the pointer goes once, and not to and fro for ever.
    w.point(5, 210);
    assert_eq!(w.title(), "0 false 300");
}

#[test]
fn what_took_the_pointer_has_it_until_the_button_is_let_go() {
    let mut w = open(
        &[(
            "/",
            "",
            "<!doctype html><style>body{margin:0}div{position:absolute;top:10px;left:10px;\
             width:300px;height:20px}p{position:absolute;margin:0;left:20px;width:20px;\
             height:20px}</style><title></title>\
             <div id=track><p id=knob></p></div><script>\
             let said = '', over;\
             for (const kind of ['gotpointercapture', 'lostpointercapture', 'pointermove',\
                                 'pointerup', 'pointerout', 'mousemove', 'click'])\
               document.addEventListener(kind, e => {\
                 if (over) said = '';\
                 over = kind == 'click';\
                 said += ` ${kind}:${e.target.id || e.target.tagName}@${e.clientX}`;\
                 document.title = said });\
             const tried = f => { try { f(); return 'ok' } catch (e) { return e.name } };\
             knob.onpointerdown = e => {\
               knob.setPointerCapture(e.pointerId);\
               said = [knob.hasPointerCapture(1), track.hasPointerCapture(1),\
                 tried(() => knob.setPointerCapture(7)),\
                 tried(() => document.createElement('p').setPointerCapture(1))].join() };\
             </script>",
        )],
        "/",
    );
    let mut go = |all: &[(i32, i32, PointerKind)]| {
        let v = w.s.view();
        for (x, y, kind) in all {
            let at = PointerEvent::new(v.x + x, v.y + y, *kind);
            w.s.handle(&mut Mock, Event::Pointer(at));
        }
        w.settle();
        w.title()
    };
    let (down, up) = (
        PointerKind::Down(Button::Primary),
        PointerKind::Up(Button::Primary),
    );
    go(&[(35, 20, PointerKind::Move)]);
    let said = go(&[
        (35, 20, down),
        (90, 20, PointerKind::Move),
        // Beside everything, and out of the page.
        (120, 200, PointerKind::Move),
        (-30, 200, PointerKind::Move),
        (150, 20, up),
    ]);
    assert_eq!(
        said,
        "true,false,NotFoundError,InvalidStateError gotpointercapture:knob@90 \
         pointermove:knob@90 mousemove:knob@90 pointermove:knob@120 mousemove:knob@120 \
         pointermove:knob@-30 mousemove:knob@-30 pointerup:knob@150 \
         lostpointercapture:knob@150 click:knob@150"
    );
    // It is over what it is over again.
    let said = go(&[(200, 20, PointerKind::Move)]);
    assert_eq!(
        said,
        "pointerout:knob@200 pointermove:track@200 mousemove:track@200"
    );
    // Without having asked, what is pressed in the page is still moved in it. It is no
    // click when it is let go beside it.
    let said = go(&[
        (200, 100, PointerKind::Move),
        (200, 100, down),
        (-40, 100, PointerKind::Move),
        (-40, 100, up),
    ]);
    assert!(
        said.ends_with(" pointermove:HTML@-40 mousemove:HTML@-40 pointerup:HTML@-40"),
        "{said}"
    );
}

#[test]
fn a_page_answers_for_what_the_reader_does() {
    let mut w = open(
        &[
            (
                "/",
                "",
                "<!doctype html><style>body{margin:0;font:16px/20px 'Noto Sans'}\
                 .shut{display:none}a,button,input{position:absolute;left:10px;\
                 width:200px;height:30px;box-sizing:border-box}</style><title></title>\
                 <button style='top:10px' onclick=\"menu.classList.toggle('shut')\">Menu</button>\
                 <ul id=menu class=shut><li>one</ul>\
                 <a style='top:50px' href=/away>stay</a>\
                 <input id=q style='top:90px'>\
                 <form action=/sent><input name=f style='top:130px'>\
                 <button style='top:170px'>Send</button></form>\
                 <a style='top:210px' href=\"javascript:document.title='ran'\">run</a>\
                 <script>\
                 document.querySelector('a').onclick = e => { e.preventDefault(); document.title = 'stayed' };\
                 q.oninput = () => document.title = q.value.toUpperCase();\
                 q.onkeydown = e => { if (e.key == 'x') e.preventDefault() };\
                 q.onkeyup = e => { if (e.key == 'z') document.title = 'up' };\
                 document.forms[0].onsubmit = e => {\
                   if (!e.target.elements.f.value) { e.preventDefault(); document.title = 'fill it in' } };\
                 </script>",
            ),
            ("/sent?f=ok", "", "<title>sent</title>"),
        ],
        "/",
    );
    w.click(20, 20);
    assert!(w.look(|v| v.markup().contains("<ul id=\"menu\" class=\"\">")));
    w.click(20, 60);
    assert_eq!(w.title(), "stayed");
    assert_eq!(w.at(), "site.test");
    w.click(20, 100);
    w.write("axb");
    assert_eq!(w.title(), "AB", "the page kept the x to itself");
    w.write("z");
    assert_eq!(w.title(), "up");
    w.click(20, 220);
    assert_eq!(w.title(), "ran");
    w.click(20, 180);
    assert_eq!(w.title(), "fill it in");
    w.click(20, 140);
    w.write("ok");
    w.key(Key::Enter);
    assert_eq!(w.title(), "sent");
    assert_eq!(w.asked(), ["/", "/sent?f=ok"]);
}

/// A page that makes places of its own.
const PLACES: &str = "<!doctype html><title>zero</title><style>body{margin:0}\
     button,a{position:absolute;left:0;width:200px;height:30px}</style>\
     <button style='top:0' onclick=\"n++; history.pushState({n}, '', '/n/' + n); show()\">on</button>\
     <a style='top:40px' href=#part>part</a><a style='top:80px' href=/other>other</a>\
     <script>var n = 0, how = '';\
     function show() { document.title = (history.state ? history.state.n : 'zero') + how }\
     onpopstate = e => { how += ' back'; show() };\
     onhashchange = e => { how += ' #' + location.hash.slice(1); show() }</script>";

#[test]
fn a_page_makes_places_in_the_history_and_is_told_of_them() {
    let mut w = open(
        &[("/", "", PLACES), ("/other", "", "<title>other</title>")],
        "/",
    );
    w.click(10, 10);
    w.click(10, 10);
    assert_eq!((w.at().as_str(), w.s.history_len()), ("site.test/n/2", 4));
    assert_eq!(w.title(), "2");
    w.turn(AppRequest::Back);
    assert_eq!(
        (w.at().as_str(), w.title().as_str()),
        ("site.test/n/1", "1 back")
    );
    // A link is relative to where the page is now, and its fragment is told of.
    w.click(10, 50);
    assert_eq!(w.at(), "site.test/n/1#part");
    assert_eq!(w.title(), "zero back back #part");
    w.click(10, 90);
    assert_eq!(
        (w.at().as_str(), w.title().as_str()),
        ("site.test/other", "other")
    );
    // It was put aside as it was.
    w.turn(AppRequest::Back);
    assert_eq!(w.title(), "zero back back #part");
    w.turn(AppRequest::Back);
    assert_eq!(w.at(), "site.test/n/1");
    assert_eq!(w.title(), "1 back back #part back #");
    assert_eq!(w.asked(), ["/", "/other"], "nothing was loaded twice");
}

/// A shop's page writes the filters that it has chosen into its address while it is still read,
/// and takes the last one back.
#[test]
fn what_a_page_makes_before_it_is_shown_is_in_the_history_as_well() {
    const PAGE: &str = "<title>x</title><script>const said = [];\
        onpopstate = e => { said.push(e.state + location.search); document.title = said.join(' ') };\
        history.pushState(1, '', '?a'); history.pushState(2, '', '?b');\
        history.replaceState(3, '', '?c'); history.pushState(4, '', '?d'); history.back();\
        setTimeout(() => fetch('/more').then(r => r.text()).then(t => { said.push(t);\
          document.title = said.join(' ') }), 20)</script>";
    let mut w = open(
        &[
            ("/start", "", "<title>start</title>"),
            ("/list", "", PAGE),
            ("/more", "", "more"),
        ],
        "/start",
    );
    w.go("/list");
    assert_eq!((w.title().as_str(), w.s.history_len()), ("3?c more", 6));
    assert_eq!(w.at(), "site.test/list?c");
    w.turn(AppRequest::Back);
    assert_eq!(w.title(), "start", "the reader made none of them");
}

/// "See reviews" goes there and then up a little, for the header that covers the top.
#[test]
fn a_part_of_the_page_is_in_sight_as_soon_as_it_is_gone_to() {
    let mut w = open(
        &[(
            "/",
            "",
            "<title>x</title><body style='margin:0'><a id=a href=#two>x</a>\
             <div style='height:900px'></div><p id=one style='margin:0'>1</p>\
             <div style='height:900px'></div><p id=two style='margin:0'>2</p>\
             <div style='height:900px'></div><script>onload = () => { const said = [];\
             const say = () => said.push(Math.round(scrollY), location.hash,\
               document.querySelector(':target').id);\
             location.hash = 'one'; say(); a.click(); say(); scrollBy(0, -80);\
             setTimeout(() => { say(); document.title = said.join() }, 50) }</script>",
        )],
        "/",
    );
    w.s.frame();
    let said = w.title();
    let at: Vec<&str> = said.split(',').collect();
    let (one, two): (i32, i32) = (at[0].parse().unwrap(), at[3].parse().unwrap());
    assert!(one >= 900 && two > one + 900, "{said}");
    let rest = format!("{one},#one,one,{two},#two,two,{},#two,two", two - 80);
    assert_eq!(said, rest);
}

/// Also while the page is still being read, and parts are named as text or as it is written in
/// an address, by an id or by an old-fashioned name.
#[test]
fn a_script_goes_to_a_part_while_the_page_is_read() {
    let mut w = open(
        &[(
            "/",
            "",
            "<title>x</title><body style='margin:0'><a id=a href='#Gr%C3%B6%C3%9Fe'>x</a>\
             <div style='height:900px'></div><p id=Gr&ouml;&szlig;e style='margin:0'>1</p>\
             <div style='height:900px'></div><a name=old><b id=b>2</b></a><p id='&#xFFFD;x'>3</p>\
             <div style='height:900px'></div><script>const said = [];\
             const say = e => said.push(Math.abs(e.getBoundingClientRect().top) < 25,\
               document.querySelector(':target') == e);\
             a.click(); say(document.querySelector('p')); location.hash = 'old';\
             say(document.getElementsByName('old')[0]); location.hash = '%FFx';\
             say(document.querySelectorAll('p')[1]); location.hash = 'top'; said.push(scrollY);\
             document.title = said.join()</script><div style='height:900px'></div>",
        )],
        "/",
    );
    w.s.frame();
    assert_eq!(w.title(), "true,true,true,true,true,true,0");
}

/// "Skip to content" is for those who go by the keyboard, and goes past the menu for them. Who
/// presses some words goes on from those.
#[test]
fn tab_goes_on_from_the_part_that_was_gone_to_or_pressed() {
    let mut w = open(
        &[(
            "/",
            "",
            "<title>x</title><body style='margin:0'><style>a, p { display: block; margin: 0;\
             height: 20px } #main { height: 40px }</style><a id=skip href=#main>skip</a><a id=menu href=/m>menu</a>\
             <p id=main><a id=first href=/f>first</a><a id=second href=/s>second</a></p>\
             <p id=words>words</p><a id=last href=/l>last</a><p id=box tabindex=-1>box</p>\
             <script>onfocus = 0; addEventListener('focusin', e => document.title = e.target.id)\
             </script>",
        )],
        "/",
    );
    w.click(5, 10);
    w.key(Key::Tab);
    assert_eq!(w.title(), "first", "and not the menu");
    w.click(5, 90);
    w.key(Key::Tab);
    assert_eq!(w.title(), "last");
}

/// A dialog has a place of its own in the history, and goes back when it is closed, each time.
#[test]
fn a_page_that_makes_a_place_when_it_is_told_of_one_hears_of_the_next() {
    const PAGE: &str = "<title>x</title><script>let n = 0; onpopstate = () => {\
        document.title = ++n; if (n < 3) { history.pushState(n, ''); history.back() } };\
        onload = () => { history.pushState(0, ''); history.back() }</script>";
    let w = open(&[("/", "", PAGE)], "/");
    assert_eq!(w.title(), "3");
}

#[test]
fn a_page_cannot_keep_the_reader_from_going_back() {
    let mut w = open(
        &[
            ("/start", "", "<title>start</title>"),
            (
                "/trap",
                "",
                "<title>trap</title><script>history.pushState(1, '', '/trap/2');\
                 onpopstate = () => history.pushState(1, '', '/trap/2')</script>",
            ),
            (
                "/go",
                "",
                "<title>go</title><script>location = '/on'</script>",
            ),
            (
                "/on",
                "",
                "<title>on</title><script>onload = () => setTimeout(() => location = '/end', 5)</script>",
            ),
            ("/end", "", "<title>end</title>"),
        ],
        "/start",
    );
    w.go("/trap");
    assert_eq!(w.at(), "site.test/trap/2");
    w.turn(AppRequest::Back);
    assert_eq!(w.title(), "start");
    // Being sent on is one step, however many it was.
    w.go("/go");
    assert_eq!((w.title().as_str(), w.s.history_len()), ("end", 3));
    w.turn(AppRequest::Back);
    assert_eq!(w.title(), "start");
}

#[test]
fn a_page_is_never_at_an_address_of_another_site() {
    let mut w = open(
        &[(
            "/",
            "",
            "<title>x</title><script>let said = [];\
             for (const a of ['http://bank.test/', 'http://site.test:81/', '//me@site.test/']) {\
               try { history.replaceState(0, '', a); said.push('yes') }\
               catch (e) { said.push(e.name) } }\
             document.title = said.join(' ')</script>",
        )],
        "/",
    );
    assert_eq!(w.title(), "SecurityError SecurityError SecurityError");
    assert_eq!(w.at(), "site.test");
    // Whatever its process says, too.
    let page = w.s.page().unwrap();
    for to in ["http://bank.test/", "https://site.test/", "about:welcome"] {
        w.pages.pretend(px_ipc::page::FromPage::Moved {
            page,
            address: px_ipc::page::UrlText::new(to.to_string()).unwrap(),
            replace: false,
            mark: 0,
        });
        w.settle();
        assert_eq!((w.at().as_str(), w.s.history_len()), ("site.test", 2));
    }
}

#[test]
fn cookies_are_as_a_script_may_have_them() {
    let w = open(
        &[
            (
                "/",
                "Set-Cookie: sid=secret; HttpOnly\r\nSet-Cookie: a=1\r\n",
                "<title></title><script>const was = document.cookie;\
                 document.cookie = 'b=2; path=/'; document.cookie = 'sid=stolen';\
                 document.cookie = 'c=3; domain=bank.test';\
                 document.title = was + ' | ' + document.cookie;\
                 if (!was.includes('b=2')) location = '/next'</script>",
            ),
            (
                "/next",
                "Set-Cookie: a=; Max-Age=0\r\n",
                "<title></title><script>document.title = document.cookie</script>",
            ),
        ],
        "/",
    );
    assert_eq!(w.title(), "b=2");
    let seen = w.seen.lock().unwrap().clone();
    let mut sent: Vec<&str> = seen[1].1.split("; ").collect();
    sent.sort_unstable();
    assert_eq!(sent, ["a=1", "b=2", "sid=secret"]);
}

#[test]
fn a_sites_policy_holds_for_its_scripts() {
    let w = open(
        &[
            (
                "/",
                "Content-Security-Policy: script-src 'self' 'nonce-ok'; report-uri /tell\r\n",
                "<title>none</title><body><script>document.title = 'inline'</script>\
                 <script nonce=ok>document.title += ' nonce'; try { eval('1') } catch (e) {\
                 document.title += ' ' + e.name }</script>\
                 <script src=/own.js></script><script src=http://other.test/their.js></script>\
                 <p onclick=\"document.title += ' handler'\">text</p><script nonce=ok>\
                 document.querySelector('p').click();\
                 let s = document.createElement('script'); s.text = 'document.title += \" made\"';\
                 document.body.append(s)</script>",
            ),
            ("/own.js", "", "document.title += ' own'"),
            ("/their.js", "", "document.title += ' theirs'"),
        ],
        "/",
    );
    assert_eq!(w.title(), "none nonce EvalError own");
    assert_eq!(w.asked(), ["/", "/own.js"]);
    // What is no script is not run, and with `nosniff` nothing that does not say it is. One of
    // another site that is only called data is.
    let w = open(
        &[
            (
                "/",
                "",
                "<title>x</title><script src=/a.js></script><script src=/b.js></script>\
                 <script src=http://other.test/c.js></script><script src=http://other.test/d.js></script>",
            ),
            (
                "/a.js",
                "Content-Type: image/png\r\n",
                "document.title += ' a'",
            ),
            (
                "/b.js",
                "Content-Type: text/plain\r\nX-Content-Type-Options: nosniff\r\n",
                "document.title += ' b'",
            ),
            (
                "/c.js",
                "Content-Type: application/json\r\n",
                "document.title += ' c'",
            ),
            ("/d.js", "", "document.title += ' d'"),
        ],
        "/",
    );
    assert_eq!(w.title(), "x c d");
}

#[test]
fn what_moves_is_drawn_until_it_stops_and_only_while_it_is_seen() {
    let mut w = open(
        &[(
            "/",
            "",
            "<title>0</title><style>body{margin:0}div{width:50px;height:50px;background:#f00}</style>\
             <div></div><script>let d = document.querySelector('div'), n = 0;\
             requestAnimationFrame(function on() { d.style.marginLeft = (n += 10) + 'px';\
               if (n < 100) requestAnimationFrame(on); else document.title = 'there' })</script>",
        )],
        "/",
    );
    assert_eq!(w.title(), "there");
    let frame = w.s.frame().unwrap();
    let v = w.s.view();
    let at = |x: i32| {
        let i = ((v.y + 10) as usize * frame.width as usize + (v.x + x) as usize) * 4;
        frame.pixels[i..i + 3].to_vec()
    };
    assert_eq!((at(90), at(110)), (vec![255, 255, 255], vec![255, 0, 0]));
    assert!(
        w.s.poll(&mut Mock).is_none(),
        "a still page leaves the computer alone"
    );
}

#[test]
fn pictures_and_styles_that_a_script_adds_are_fetched() {
    let w = open(
        &[
            (
                "/dir/",
                "",
                "<!doctype html><title></title><body><script>\
                 const log = x => document.title += ' ' + x;\
                 const i = new Image(); i.onload = () => log(i.naturalWidth); i.onerror = () => log('no');\
                 i.src = 'p.svg'; document.body.append(i);\
                 const j = new Image(); j.onerror = () => log('none'); j.src = 'missing.png';\
                 const l = document.createElement('link'); l.rel = 'stylesheet'; l.href = '../s.css';\
                 l.onload = () => log(getComputedStyle(document.body).color); document.head.append(l);\
                 const s = document.createElement('script'); s.src = 's.js'; document.head.append(s);\
                 </script>",
            ),
            (
                "/dir/p.svg",
                "Content-Type: image/svg+xml\r\n",
                "<svg xmlns='http://www.w3.org/2000/svg' width='7' height='7'/>",
            ),
            (
                "/s.css",
                "Content-Type: text/css\r\n",
                "body{color:rgb(1,2,3)}",
            ),
            ("/dir/s.js", "", "log('script')"),
        ],
        "/dir/",
    );
    let title = w.title();
    let mut said: Vec<&str> = title.split(" ").collect();
    said.sort_unstable();
    assert_eq!(said, ["2,", "3)", "7", "none", "rgb(1,", "script"]);
    assert_eq!(w.s.picture_count(), 1);
}

#[test]
fn a_page_shows_what_it_has_from_other_sites() {
    let w = open(
        &[
            (
                "/",
                "",
                "<title>x</title><link rel=stylesheet href=http://cdn.test/a.css>\
                 <img src=http://cdn.test/p.svg><img src=http://cdn.test/none.svg>\
                 <script src=http://cdn.test/s.js></script>\
                 <script>document.title += ' ' + getComputedStyle(document.body).color</script>",
            ),
            (
                "/a.css",
                "Content-Type: text/css\r\n",
                "body{color:rgb(1,2,3)}",
            ),
            (
                "/p.svg",
                "Content-Type: image/svg+xml\r\n",
                "<svg xmlns='http://www.w3.org/2000/svg' width='7' height='7'/>",
            ),
            ("/s.js", "", "document.title += ' ran'"),
        ],
        "/",
    );
    assert_eq!(w.title(), "x ran rgb(1, 2, 3)");
    assert_eq!(w.s.picture_count(), 1);
}

#[test]
fn a_page_fetches_what_it_shows() {
    let w = open(
        &[
            (
                "/",
                "Set-Cookie: a=1\r\n",
                "<!doctype html><title></title><ul id=list></ul><script>\
                 const log = x => document.title += ' ' + x;\
                 onload = () => log('load');\
                 (async () => {\
                   const r = await fetch('/api/items', { headers: { 'X-Own': '1' } });\
                   for (const i of (await r.json()).items) {\
                     const li = document.createElement('li'); li.textContent = i; list.append(li) }\
                   log(r.status + r.headers.get('X-More')); log(document.cookie);\
                   log((await fetch('/none')).ok);\
                   await fetch('http://other.test/shut').catch(e => log(e.name));\
                   log(await (await fetch('http://other.test/open')).text());\
                   log(await (await fetch('data:text/plain;base64,aGk=')).text());\
                   const x = new XMLHttpRequest; x.open('POST', '/save');\
                   x.onload = () => log(x.responseText); x.send(new URLSearchParams({ q: 'a b' }));\
                 })()</script>",
            ),
            (
                "/api/items",
                "Content-Type: application/json\r\nX-More: 7\r\nSet-Cookie: b=2; Path=/\r\n",
                "{\"items\":[\"one\",\"two\"]}",
            ),
            ("/shut", "", "secret"),
            ("/open", "Access-Control-Allow-Origin: *\r\n", "shared"),
            ("/save", "", "saved"),
        ],
        "/",
    );
    assert_eq!(
        w.title(),
        "load 2007 a=1; b=2 true TypeError shared hi saved"
    );
    assert!(w.look(|v| v.markup().contains("<li>one</li><li>two</li>")));
    let seen = w.seen.lock().unwrap();
    let to = |path: &str| seen.iter().find(|r| r.0 == path).map(|r| r.1.clone());
    assert_eq!(to("/api/items").as_deref(), Some("a=1"));
    assert_eq!(to("/open").as_deref(), Some(""));
}

#[test]
fn a_page_that_is_put_aside_hears_of_it_when_the_reader_is_back() {
    let mut w = open(
        &[
            (
                "/",
                "",
                "<!doctype html><title>x</title><style>a,button{position:absolute;left:0;\
                 width:200px;height:30px}body{margin:0}</style>\
                 <a style='top:0' href=/other>other</a><script>\
                 document.querySelector('a').addEventListener('click', () => {\
                   fetch('/data').then(r => r.text()).then(t => { document.title = t }) })\
                 </script>",
            ),
            ("/data", "", "here"),
            ("/other", "", "<title>other</title>"),
        ],
        "/",
    );
    w.click(10, 10);
    assert_eq!(w.title(), "other");
    w.turn(AppRequest::Back);
    assert!(["here", "x"].contains(&w.title().as_str()), "{}", w.title());
}

#[test]
fn a_page_lets_go_of_what_it_no_longer_waits_for() {
    // More of them than are fetched at a time, and none is ever answered.
    let mut w = site(&[
        (
            "/",
            "",
            "<!doctype html><title></title><script>\
         const c = new AbortController; let gone = 0;\
         for (let i = 0; i < 12; i++) fetch('http://slow.test/slow', { signal: c.signal })\
           .catch(e => { if (e.name == 'AbortError') gone++ });\
         setTimeout(() => { c.abort(); fetch('/data').then(r => r.text())\
           .then(t => document.title = gone + t) }, 100)</script>",
        ),
        ("/data", "", " here"),
    ]);
    let begun = Instant::now();
    w.go("/");
    assert_eq!(w.title(), "12 here");
    assert!(begun.elapsed() < Duration::from_secs(10));
}

/// Shows what is kept, and keeps what the address says.
const KEEPS: &str = "<!doctype html><title></title><body><script>\
     const show = why => document.title = [why, localStorage.a, sessionStorage.a].join();\
     const a = new URLSearchParams(location.search).get('a');\
     if (a) localStorage.a = sessionStorage.a = a;\
     onstorage = e => show(e.key + ':' + e.oldValue + '>' + e.newValue + '@' + e.url);\
     show('new')</script><a href=/two style='position:absolute;left:0;top:0;width:99px;\
     height:30px'>two</a><p onclick='show(1)' style='position:absolute;left:0;top:40px;\
     width:99px;height:30px'>";

#[test]
fn pages_of_a_site_tell_each_other() {
    const PAGE: &str = "<body style='height:100px'><script>\
        var log = [], a = new BroadcastChannel('cart'), b = new BroadcastChannel('cart');\
        var show = function (x) { log.push(x); document.title = log.join(' ') };\
        a.onmessage = function (e) { show('a' + e.data.n + e.origin.slice(-9)) };\
        b.addEventListener('message', function (e) { show('b' + e.data.n) });\
        new BroadcastChannel('other').onmessage = function () { show('wrong') };\
        onclick = function () { a.postMessage({ n: 1 }); b.close(); b.close();\
          try { b.postMessage(1) } catch (e) { show(e.name) }\
          a.postMessage({ n: 2 }) };\
        show(a.name)</script>";
    let mut w = open(&[("/", "", PAGE), ("/2", "", PAGE)], "/");
    w.turn(AppRequest::NewTab);
    w.turn(AppRequest::Navigate("http://other.test/".into()));
    w.turn(AppRequest::NewTab);
    w.go("/2");
    w.click(10, 10);
    assert_eq!(
        w.s.tab_titles(),
        [
            "cart a1site.test b1 a2site.test b2",
            "cart",
            "cart InvalidStateError"
        ]
    );
}

#[test]
fn pages_of_a_site_take_turns() {
    const PAGE: &str = "<body style='height:100px'><script>\
        var log = [], done, L = navigator.locks;\
        var show = function (x) { log.push(x); document.title = log.join(' ') };\
        L.request('key', function (l) { show(l.name + '/' + l.mode);\
            return new Promise(function (r) { done = r }) })\
          .then(show, function (e) { show(e.name) });\
        L.request('key', { ifAvailable: true }, function (l) { return 'now:' + l }).then(show);\
        onclick = function () { if (done) done('done');\
          L.query().then(function (q) {\
            show(q.held.length + '+' + q.pending.length) }) }</script>";
    const TAKES: &str = "<script>navigator.locks.request('key', { steal: true }, function (l) {\
        document.title = 'took'; return new Promise(function () {}) })</script>";
    const ASKS: &str = "<script>var log = [], L = navigator.locks, f = function () {};\
        var show = function (x) { log.push(x); document.title = log.join(' ') };\
        var no = function (e) { show(e.name) }, c = new AbortController;\
        L.request('-a', f).catch(no); L.request('a').catch(no);\
        L.request('a', { mode: 'any' }, f).catch(no);\
        L.request('a', { steal: true, ifAvailable: true }, f).catch(no);\
        L.request('a', function () { throw new RangeError }).catch(no);\
        L.request('b', { signal: AbortSignal.abort(7) }, f).catch(show);\
        L.request('b', function () { return new Promise(f) });\
        L.request('b', { signal: c.signal }, f).catch(show);\
        setTimeout(function () { c.abort('off') }, 1);\
        L.request('s', { mode: 'shared' }, function (l) { return \
          L.request('s', { mode: 'shared' }, function (m) { return l.mode + m.mode }) })\
          .then(show)</script>";
    let mut w = open(
        &[
            ("/", "", PAGE),
            ("/2", "", PAGE),
            ("/takes", "", TAKES),
            ("/asks", "", ASKS),
        ],
        "/",
    );
    w.turn(AppRequest::NewTab);
    w.turn(AppRequest::Navigate("http://other.test/".into()));
    w.turn(AppRequest::NewTab);
    w.go("/2");
    assert_eq!(
        w.s.tab_titles(),
        [
            "key/exclusive now:null",
            "key/exclusive now:null",
            "now:null"
        ],
        "another site has another key"
    );
    // The first tab lets go of it, and the last one has it.
    w.turn(AppRequest::ActivateTab(w.s.tab_ids()[0]));
    w.click(10, 10);
    let titles = w.s.tab_titles();
    assert_eq!(titles[0], "key/exclusive now:null done 1+1");
    assert_eq!(titles[2], "now:null key/exclusive");
    // It is taken from it by another page, which then goes.
    w.go("/takes");
    assert_eq!(w.title(), "took");
    assert_eq!(w.s.tab_titles()[2], "now:null key/exclusive AbortError");
    w.turn(AppRequest::NewTab);
    w.go("/");
    assert_eq!(w.title(), "now:null");
    w.turn(AppRequest::CloseTab(w.s.tab_ids()[0]));
    assert_eq!(w.title(), "now:null key/exclusive");
    // One that has a lock is not put aside, where nobody could have it from it.
    w.go("/2");
    assert_eq!(w.title(), "now:null key/exclusive");
    w.go("/asks");
    let mut got: Vec<_> = w.title().split(' ').map(str::to_owned).collect();
    got.sort_unstable();
    assert_eq!(
        got,
        [
            "7",
            "NotSupportedError",
            "NotSupportedError",
            "RangeError",
            "TypeError",
            "TypeError",
            "off",
            "sharedshared"
        ]
    );
}

#[test]
fn a_page_learns_where_text_is_and_whether_what_it_keeps_is_all_it_has() {
    const PAGE: &str = "<body style='margin:0;font:20px/30px monospace'>\
        <p style='margin:0' id=p>ab<b>cd</b></p><iframe src=/in></iframe>\
        <iframe src='http://other.test/in'></iframe><script>var log = [];\
        var show = function (x) { log.push(x); log.sort(); document.title = log.join(' ') };\
        onmessage = function (e) { show(e.data) };\
        document.hasStorageAccess().then(function (x) { show('own:' + x) });\
        onclick = function (e) {\
          var c = document.caretPositionFromPoint(e.clientX, e.clientY);\
          var r = document.caretRangeFromPoint(e.clientX, e.clientY);\
          var none = document.caretPositionFromPoint(-1, 5);\
          document.title = [c.offsetNode.data, c.offset, r.startContainer == c.offsetNode,\
            r.startOffset, r.collapsed, c.getClientRect().left > 20, none].join();\
          r.setStart(p.firstChild, 1); var all = [r.getClientRects().length];\
          r.setEnd(p, 1); var w = r.getBoundingClientRect(); all.push(w.width == w.x);\
          r.selectNodeContents(p); all.push(r.getBoundingClientRect().width == 4 * w.width);\
          all.push(r.getClientRects().length); document.title += all.join() }</script>";
    const IN: &str = "<script>var tell = function (x) { parent.postMessage(x, '*') };\
        document.hasStorageAccess().then(function (x) { tell('in:' + x) });\
        document.requestStorageAccess().then(function () { tell('ok') },\
          function (e) { tell(e.name) })</script>";
    let mut w = open(&[("/", "", PAGE), ("/in", "", IN)], "/");
    w.settle();
    assert_eq!(w.title(), "NotAllowedError in:false in:true ok own:true");
    // Letters are 20 wide in what tests are written with.
    w.click(65, 10);
    assert_eq!(w.title(), "cd,1,true,1,true,true,2,true,true,2");
}

#[test]
fn a_page_takes_a_text_apart() {
    const PAGE: &str = "<script>\
        const words = new Intl.Segmenter('en', { granularity: 'word' });\
        const parts = words.segment('Hi, you\u{1f468}\u{200d}\u{1f680}!');\
        const all = [...parts], b = all[3];\
        const one = new Intl.Segmenter().segment('e\u{301}x');\
        let bad = ''; try { new Intl.Segmenter('en', { granularity: 'x' }) }\
        catch (e) { bad = e.name }\
        document.title = [all.filter(p => p.isWordLike).map(p => p.segment).join('/'),\
          b.index, b.input.length, parts.containing(5).segment, parts.containing(8).index,\
          parts.containing(99), parts.containing(-1), [...one].length, one.containing(1).index,\
          'isWordLike' in one.containing(0), words.resolvedOptions().granularity,\
          Intl.Segmenter.supportedLocalesOf('en').length, bad].join()</script>";
    let w = open(&[("/", "", PAGE)], "/");
    assert_eq!(w.title(), "Hi/you,4,13,you,7,,,2,0,false,word,1,RangeError");
}

#[test]
fn a_site_keeps_things_until_the_window_closes() {
    let mut w = open(
        &[
            ("/", "", KEEPS),
            ("/?a=1", "", KEEPS),
            ("/?a=2", "", KEEPS),
            ("/two", "", KEEPS),
            (
                "/boxed",
                "Content-Security-Policy: sandbox allow-scripts\r\n",
                "<title></title><script>try { localStorage } catch (e) { document.title = e.name }\
                 </script>",
            ),
        ],
        "/?a=1",
    );
    assert_eq!(w.title(), "new,1,1");
    w.click(10, 10);
    assert_eq!(w.title(), "new,1,1", "another page of the site");
    // Another tab has the site's and not the tab's, and what it does is told.
    w.turn(AppRequest::NewTab);
    w.go("/");
    assert_eq!(w.title(), "new,1,");
    w.go("/?a=2");
    assert_eq!(w.title(), "new,2,2");
    assert_eq!(
        w.s.tab_titles(),
        ["a:1>2@http://site.test/?a=2,2,1", "new,2,2"]
    );
    // Another site and another scheme or port are others, and one in a sandbox is nobody.
    w.turn(AppRequest::Navigate("http://other.test/".into()));
    w.settle();
    assert_eq!(w.title(), "new,,");
    w.go("/boxed");
    assert_eq!(w.title(), "SecurityError");
    // Whatever its process says.
    w.pages.pretend(px_ipc::page::FromPage::Keep {
        page: w.s.page().unwrap(),
        store: px_ipc::page::Store::Site,
        change: px_ipc::page::Keep::Clear,
    });
    w.settle();
    assert_eq!(w.s.kept_places(), 3);
    let tab = w.s.tab_ids()[1];
    w.turn(AppRequest::CloseTab(tab));
    assert_eq!(w.s.kept_places(), 2);
    // A page that was put aside has heard of it all, though it was not told.
    w.turn(AppRequest::Back);
    assert_eq!(w.title(), "new,1,1");
    w.click(10, 60);
    assert_eq!(w.title(), "1,2,1");
}

#[test]
fn an_element_has_all_there_is_for_the_page_and_the_bars_are_the_readers() {
    const PAGE: &str = "<!doctype html><title></title><body style='margin:0'><button \
        style='position:absolute;left:0;top:0;width:99px;height:30px'>x</button>\
        <p id=p style='margin:50px;width:70px;height:40px'><script>\
        const show = () => { const r = p.getBoundingClientRect(), e = document.fullscreenElement;\
          document.title = [r.x, r.y, r.width, r.height, innerWidth, innerHeight,\
            p.matches(':fullscreen'), e && e.id].join() };\
        document.onfullscreenchange = show; onresize = show; show();\
        document.querySelector('button').onclick = () => p.requestFullscreen().then(() =>\
          document.body.dataset.a = 1);\
        p.onclick = () => document.exitFullscreen()</script>";
    let mut w = open(&[("/", "", PAGE)], "/");
    let v = w.s.view();
    let small = format!("50,50,70,40,{},{}", v.w, v.h);
    let large = |v: px_ui::geom::Rect| format!("0,0,{0},{1},{0},{1},true,p", v.w, v.h);
    assert_eq!(w.title(), format!("{small},false,"));
    w.click(10, 10);
    assert_eq!(w.title(), large(v));
    w.key(Key::Escape);
    assert_eq!(w.title(), format!("{small},false,"));
    w.click(10, 10);
    // The reader sends the bars away, and gets them back at the top.
    w.key(Key::F(11));
    let all = w.s.view();
    assert!(all.y == 0 && all.h > v.h);
    assert_eq!(w.title(), large(all));
    let up = Event::Pointer(PointerEvent::new(300, 0, PointerKind::Move));
    w.s.handle(&mut Mock, up);
    w.settle();
    assert_eq!((w.s.view().y, w.s.view().h), (v.y, all.h));
    assert_eq!(w.title(), large(all), "the page is as large as it was");
    w.key(Key::F(11));
    w.click(10, 10);
    assert_eq!(w.title(), format!("{small},false,"), "a press on it");
}

/// Puts what the address says in a database, and shows all that is in it. A press looks again.
const SHELVES: &str = "<!doctype html><title></title><body style='height:300px'><script>\
     const log = [], say = x => { log.push(x); document.title = log.join(' ') };\
     const a = new URLSearchParams(location.search).get('a');\
     const look = db => { const r = db.transaction('s').objectStore('s').getAll();\
       r.onsuccess = () => say('[' + r.result.map(v => v.n) + ']') };\
     try { const r = indexedDB.open('cart', 1);\
       r.onupgradeneeded = () => { say('made'); r.result.createObjectStore('s', { autoIncrement: true }) };\
       r.onerror = () => say(r.error.name);\
       r.onsuccess = () => { const db = r.result; onclick = () => look(db);\
         db.onversionchange = () => { say('changed'); onclick = null };\
         if (!a) return look(db);\
         const t = db.transaction('s', 'readwrite'); t.oncomplete = () => look(db);\
         t.objectStore('s').add({ n: a, long: 'x'.repeat(+a > 9 ? 900000 : 1) }) } }\
     catch (e) { say(e.name) }</script>";

#[test]
fn a_sites_databases_are_there_until_the_window_closes() {
    const SANDBOX: &str = "Content-Security-Policy: sandbox allow-scripts\r\n";
    const OTHER: &str = "<title></title><script>const r = indexedDB.open('cart', 2);\
        r.onupgradeneeded = e => document.title = e.oldVersion + '>' + e.newVersion</script>";
    let mut w = open(
        &[
            ("/", "", SHELVES),
            ("/?a=1", "", SHELVES),
            ("/?a=2", "", SHELVES),
            ("/?a=10", "", SHELVES),
            ("/?a=11", "", SHELVES),
            ("/boxed", SANDBOX, SHELVES),
            ("/anew", "", OTHER),
        ],
        "/?a=1",
    );
    assert_eq!(w.title(), "made [1]");
    // Another tab has it too, and what is done there is told.
    w.turn(AppRequest::NewTab);
    w.go("/?a=2");
    assert_eq!(w.title(), "[1,2]");
    w.turn(AppRequest::ActivateTab(w.s.tab_ids()[0]));
    w.click(10, 10);
    assert_eq!(w.title(), "made [1] [1,2]");
    // More than one message holds.
    w.go("/?a=10");
    w.go("/?a=11");
    assert_eq!(w.title(), "[1,2,10,11]");
    w.turn(AppRequest::ActivateTab(w.s.tab_ids()[1]));
    w.click(10, 10);
    assert_eq!(w.title(), "[1,2] [1,2,10,11]");
    // Another site has its own, and one in a sandbox has none.
    w.turn(AppRequest::NewTab);
    w.turn(AppRequest::Navigate("http://other.test/".into()));
    w.settle();
    assert_eq!(w.title(), "made []");
    assert_eq!(w.s.shelves(), 2);
    w.go("/boxed");
    assert_eq!(w.title(), "SecurityError");
    // Whatever its process says.
    let name = px_ipc::page::ShortText::new("cart".into()).unwrap();
    let page = w.s.page().unwrap();
    let steps = px_websec::shelf::in_pieces([px_websec::shelf::Step::Gone], 99).remove(0);
    let steps = px_ipc::page::Raw::new(steps).unwrap();
    let shelf = name.clone();
    w.pages
        .pretend(px_ipc::page::FromPage::Shelf { page, name: shelf });
    w.pages.pretend(px_ipc::page::FromPage::Shelve {
        page,
        name,
        steps,
        last: true,
    });
    w.settle();
    assert_eq!(w.s.shelves(), 2);
    // One that makes it anew takes it from the others.
    w.go("/anew");
    assert_eq!(w.title(), "1>2");
    assert_eq!(w.s.tab_titles()[1], "[1,2] [1,2,10,11] changed");
}

#[test]
fn modules_run_when_all_is_there_and_in_their_order() {
    const JS: &str = "Content-Type: text/javascript\r\n";
    const SHARED: &str = "Content-Type: text/javascript\r\nAccess-Control-Allow-Origin: *\r\n";
    let w = open(
        &[
            (
                "/",
                "",
                "<!doctype html><title></title><script>const log = x => document.title += ' ' + x;\
                 const told = e => log(e.type + ':' + (e.target.id || 'window'));\
                 onload = told; document.addEventListener('DOMContentLoaded', () => log('read'))</script>\
                 <script type=importmap>{ \"imports\": { \"lib\": \"/lib.js\" } }</script>\
                 <script type=module id=a src=/a.js onload=told(event)></script>\
                 <script nomodule>log('old')</script>\
                 <script type=module id=b onload=told(event)>import v from 'lib'; log('b' + v);\
                 const later = await import('/later.js'); log(later.default)</script>\
                 <script type=module id=c src=/plain.js onerror=told(event)></script>\
                 <script type=module id=d src=http://cdn.test/shut.js onerror=told(event)></script>\
                 <script type=module id=e src=http://cdn.test/moved.js></script>\
                 <script>log('classic')</script><p>",
            ),
            (
                "/a.js",
                JS,
                "import v from '/lib.js'; import data from './d.json' with { type: 'json' }; log('a' + v + data.n)",
            ),
            ("/lib.js", JS, "log('lib'); export default 1"),
            ("/later.js", JS, "import './lib.js'; export default 'later'"),
            ("/d.json", "Content-Type: application/json\r\n", "{\"n\":7}"),
            ("/plain.js", "Content-Type: text/plain\r\n", "log('no')"),
            ("/shut.js", JS, "log('no')"),
            (
                "/moved.js",
                "Location: /v2/m.js\r\nAccess-Control-Allow-Origin: *\r\n",
                "",
            ),
            ("/v2/m.js", SHARED, "import './n.js'; log(import.meta.url)"),
            ("/v2/n.js", SHARED, "log('n')"),
        ],
        "/",
    );
    // What a module asks for as it runs is waited for by nothing: it can come before the
    // window is told that all is loaded, and after.
    let title = w.title();
    assert_eq!(title.matches(" later").count(), 1, "{title}");
    assert_eq!(
        title.replace(" later", ""),
        "classic lib a17 load:a b1 error:c error:d n http://cdn.test/v2/m.js read load:window"
    );
}

#[test]
fn a_sites_policy_holds_for_its_modules() {
    const JS: &str = "Content-Type: text/javascript\r\nAccess-Control-Allow-Origin: *\r\n";
    let w = open(
        &[
            (
                "/",
                "Content-Security-Policy: script-src 'nonce-n' 'strict-dynamic'\r\n",
                "<!doctype html><title></title><script nonce=n>const log = x => document.title += ' ' + x</script>\
                 <script type=module>log('no')</script><script type=module src=/b.js></script>\
                 <script type=module nonce=n>import '/a.js'; log('yes');\
                 await import('http://cdn.test/a.js?2')</script>",
            ),
            ("/a.js", JS, "log('a')"),
            ("/a.js?2", JS, "log('there')"),
            ("/b.js", JS, "log('no')"),
        ],
        "/",
    );
    assert_eq!(w.title(), "a yes there");
}

/// What a page hears of a key is what it types, where it is, whether it is only held down, and
/// the number that old pages know it by.
#[test]
fn a_key_is_called_by_what_it_types_and_where_it_is() {
    const PAGE: &str = "<title></title><script>onkeydown = e => document.title = [e.key, e.code, e.keyCode, e.repeat, e.location].join(' ');\
             onkeypress = e => document.title += ' ' + e.charCode</script>";
    let mut w = open(&[("/", "", PAGE)], "/");
    w.click(400, 300);
    let mut says = |key: Key, shift: bool, types: Option<char>, place: u8| {
        let mods = Modifiers {
            shift,
            ..Modifiers::default()
        };
        let stroke = Stroke {
            types,
            place,
            repeats: place == 30,
        };
        w.s.handle(&mut Mock, Event::Key(KeyEvent::with(key, mods).by(stroke)));
        w.settle();
        w.title()
    };
    let c = Key::Char;
    assert_eq!(says(c('/'), true, Some('?'), 53), "? Slash 191 false 0 63");
    assert_eq!(says(c('2'), true, Some('@'), 3), "@ Digit2 50 false 0 64");
    assert_eq!(says(c('a'), true, Some('A'), 30), "A KeyA 65 true 0 65");
    // Of other keyboards: a German z and ß, and a Russian letter.
    assert_eq!(says(c('z'), false, Some('z'), 21), "z KeyY 90 false 0 122");
    assert_eq!(
        says(c('ß'), false, Some('ß'), 12),
        "ß Minus 189 false 0 223"
    );
    assert_eq!(says(c('й'), false, Some('й'), 16), "й KeyQ 81 false 0 1081");
    assert_eq!(
        says(c('7'), false, Some('7'), 71),
        "7 Numpad7 103 false 3 55"
    );
    assert_eq!(
        says(Key::Enter, false, None, 96),
        "Enter NumpadEnter 13 false 3 13"
    );
    // One of whom nobody says more.
    assert_eq!(says(c('a'), true, None, 0), "A KeyA 65 false 0 65");
}

#[test]
fn a_page_is_told_what_comes_into_view() {
    const PAGE: &str = "<title></title><style>body{margin:0}#gap{height:2000px}#a{height:100px;width:200px}\
             #b{overflow:auto;height:50px;width:100px}#c{height:40px;width:20px}#d{height:200px}</style>\
             <div id=b><div id=d></div><div id=c></div></div>\
             <div id=gap></div><div id=a></div>\
             <script>onkeydown = e => { document.title = ''; steps[e.key]() }; let say = e => document.title += e.target.id + e.isIntersecting + e.intersectionRatio + ';';\
             let o = new IntersectionObserver(l => l.forEach(say), {threshold: [0, .5, 1]});\
             o.observe(a); o.observe(c);\
             let inner = new IntersectionObserver((l, me) => { let e = l[0]; document.title += 'in' + e.isIntersecting + e.rootBounds.height + (me === inner) + ';' }, {root: b, rootMargin: '0px 0px 160px 0px'});\
             inner.observe(c);\
             let steps = {1: () => b.scrollTop = 170, 2: () => b.scrollTop = 1000, 3: () => a.scrollIntoView(),\
               4: () => c.style.display = 'none', 5: () => { o.disconnect(); c.style.display = ''; scrollTo(0, 0) }}</script>";
    let mut w = open(&[("/", "", PAGE)], "/");
    assert_eq!(w.title(), "afalse0;cfalse0;intrue210true;");
    w.click(400, 300);
    w.write("1");
    assert_eq!(w.title(), "ctrue0.5;");
    w.write("2");
    assert_eq!(w.title(), "ctrue1;");
    w.write("3");
    assert_eq!(w.title(), "atrue1;cfalse0;");
    w.write("4");
    assert_eq!(w.title(), "infalse0true;", "it has no box now");
    w.write("5");
    assert_eq!(w.title(), "intrue210true;");
}

#[test]
fn a_page_is_told_when_a_box_is_another_size() {
    const PAGE: &str = "<title></title><style>body{margin:0}#a{width:50%;padding:5px 10px;border:1px solid;height:30px}#i{border:1px solid}</style>\
             <div id=a><span id=i>t</span></div><div id=n style='display:none'></div>\
             <script>onkeydown = e => { document.title = ''; steps[e.key]() }; let r = new ResizeObserver((l, me) => { for (let e of l) { let b = e.borderBoxSize[0], c = e.contentRect;\
               document.title += [e.target.id, c.x, c.y, c.height, e.contentBoxSize[0].inlineSize === c.width, b.blockSize, b.inlineSize - c.width, me === r].join() + ';' } });\
             r.observe(a); r.observe(i); r.observe(n);\
             let loop, steps = {1: () => a.style.height = '44px', 2: () => a.style.color = 'red', 3: () => n.style.cssText = 'width:7px;height:8px',\
               4: () => { r.disconnect(); a.style.height = '1px'; loop = new ResizeObserver(l => { document.title += 'again;'; a.style.height = a.clientHeight + 5 + 'px' }); onerror = m => document.title += m.slice(0, 19); setTimeout(() => loop.disconnect(), 400); loop.observe(a) }}</script>";
    let mut w = open(&[("/", "", PAGE)], "/");
    assert_eq!(
        w.title(),
        "a,10,5,30,true,42,22,true;i,0,0,0,true,0,0,true;n,0,0,0,true,0,0,true;"
    );
    w.click(400, 300);
    w.write("1");
    assert_eq!(w.title(), "a,10,5,44,true,56,22,true;");
    w.write("2");
    assert_eq!(w.title(), "site.test", "nothing");
    w.write("3");
    assert_eq!(w.title(), "n,0,0,8,true,8,0,true;");
    // One that changes what it watches is told of it with the next picture, not for ever
    // with this one.
    w.write("4");
    let said = w.title();
    assert!(
        said.starts_with("again;ResizeObserver loopagain;"),
        "{said}"
    );
}

#[test]
fn an_error_says_where_it_is_and_nothing_of_another_sites_files() {
    let w = open(
        &[
            (
                "/",
                "",
                "<!doctype html>\n<script>var log = [], where = u => u && new URL(u).host + new URL(u).pathname;\
                 onerror = (m, u, l, c, e) => { log.push([m.slice(9, 23), where(u), l, c, typeof e.stack].join()) }\
                 </script>\n<script>\n  nowhere();</script>\
                 <script src=/own.js></script><script type=module>throw new Error('module')</script><script src=/broken.js></script>\
                 <script>onerror = (m, u, l, c, e) => { log.push(e ? m.slice(-6) : [m, u, l, c, e].join()) }</script>\
                 <script src=http://other.test/their-names.js></script><script src=http://other.test/their-later.js></script>\
                 <script src='http://other.test/their-broken.js'></script>\
                 <script>try { later() } catch (e) { log.push(e.stack.split('\\n')[0]) }\
                 onunhandledrejection = () => log.push('refused'); onload = () => { document.title = log.join('|') }</script>",
            ),
            (
                "/own.js",
                "Content-Type: text/javascript\r\n",
                "var a = 1;\n a.b.c;",
            ),
            (
                "/broken.js",
                "Content-Type: text/javascript\r\n",
                "\n\n for (;",
            ),
            (
                "/their-names.js",
                "Content-Type: text/javascript\r\n",
                "Alice",
            ),
            (
                "/their-later.js",
                "Content-Type: text/javascript\r\n",
                "function later() { throw new Error('mine') }",
            ),
            (
                "/their-broken.js",
                "Content-Type: text/javascript\r\n",
                "a b",
            ),
        ],
        "/",
    );
    assert_eq!(
        w.s.tab_titles()[0],
        "ReferenceError,site.test/,4,3,string|TypeError: can,site.test/own.js,2,6,string|\
         SyntaxError: a,site.test/broken.js,0,0,string|Script error.,,0,0,|Script error.,,0,0,|\
         Error: mine|module"
    );
}

#[test]
fn a_section_tells_when_it_is_opened_and_closed() {
    let mut w = open(
        &[(
            "/",
            "",
            "<!doctype html><title></title><style>body{margin:0;font:16px/20px 'Noto Sans'}</style>\
             <details id=a name=g open><summary>A</summary>one</details><details id=b name=g><summary>B</summary>two</details>\
             <script>let free = document.createElement('details');\
             for (let d of [a, b, free]) d.ontoggle = e => document.title += [d.id, e.oldState, e.newState, e instanceof ToggleEvent] + ';';\
             b.open = true; document.title = a.open + ';'; free.open = true; free.open = false; b.setAttribute('open', '')</script>",
        )],
        "/",
    );
    assert_eq!(
        w.title(),
        "false;b,closed,open,true;a,open,closed,true;,closed,closed,true;"
    );
    // The reader opens the first, and the other closes.
    w.click(40, 10);
    assert!(w.title().contains(";a,closed,open,true;"), "{}", w.title());
}

#[test]
fn a_box_is_in_view_once_as_much_of_it_is_as_was_asked_for() {
    const PAGE: &str = "<!doctype html><title></title><style>body{margin:0}#t{height:100px}</style>\
        <div style='height:calc(100vh - 20px)'></div><div id=t></div><div style='height:200vh'></div>\
        <div id=n style='display:none'></div>\
        <script>let s = {}; let see = name => l => s[name] = (s[name] ?? '') + l.map(e =>\
              +e.isIntersecting + ',' + Math.round(e.intersectionRatio * 100) + ',' + (e.rootBounds.width > 0)) + ';';\
          let watch = (name, what, o) => { let i = new IntersectionObserver(see(name), o); i.observe(what); return i };\
          let half = watch('half', t, {threshold: .5}); watch('any', t); watch('none', n);\
          let far = watch('far', t, {rootMargin: '1in 0pt', scrollMargin: '10mm'});\
          document.title = [far.rootMargin, far.scrollMargin, half.thresholds === half.thresholds,\
            Object.isFrozen(half.thresholds), navigator.languages === navigator.languages];\
          onkeydown = e => { if (e.key == 's') scrollTo(0, 40); else document.title = Object.values(s).join(' ') }</script>";
    let mut w = open(&[("/", "", PAGE)], "/");
    assert_eq!(
        w.title(),
        "96px 0px 96px 0px,37px 37px 37px 37px,true,true,true"
    );
    w.click(400, 300);
    w.write("t");
    assert_eq!(w.title(), "0,20,true; 1,20,true; 0,0,false; 1,100,true;");
    w.write("s");
    w.write("t");
    assert_eq!(
        w.title(),
        "0,20,true;1,60,true; 1,20,true; 0,0,false; 1,100,true;"
    );
}

#[test]
fn a_component_works_from_the_inside() {
    let mut w = open(
        &[
            (
                "/",
                "",
                "<!doctype html><title></title><style>body{margin:0;font:16px/20px 'Noto Sans'}\
                 a,button,input,b{display:block;width:200px;height:30px;box-sizing:border-box;margin:0}</style>\
                 <script>\
                 class Box extends HTMLElement {\
                   constructor() { super(); let r = this.attachShadow({mode: 'open', delegatesFocus: true});\
                     r.innerHTML = '<style>:host{display:block;height:120px} button,input,a{display:block;width:200px;height:30px;box-sizing:border-box;margin:0}</style>\
                       <button>Go</button><input><a href=/inside>in</a><slot></slot>';\
                     r.querySelector('button').onclick = () => this.dispatchEvent(new CustomEvent('go', {bubbles: true, detail: r.querySelector('input').value}));\
                     r.addEventListener('focusin', e => this.told = e.target.localName + ' in ' + r.activeElement?.localName) } }\
                 customElements.define('search-box', Box)</script>\
                 <search-box id=s><a href=/light id=l>light</a></search-box><b onclick='s.focus()'>to it</b>\
                 <script>\
                 var said = [];\
                 document.addEventListener('go', e => document.title = 'went for ' + e.detail);\
                 document.addEventListener('click', e => said.push(e.target.id + ':' + e.composedPath()[0].localName));\
                 document.addEventListener('focusin', e => document.title = [e.target.id, document.activeElement.id, s.told]);\
                 document.addEventListener('input', e => document.title = said + ' ' + e.target.id);\
                 </script>",
            ),
            ("/inside", "", "<title>inside</title>"),
            ("/light", "", "<title>light</title>"),
        ],
        "/",
    );
    w.click(20, 45);
    assert_eq!(w.title(), "s,s,input in input");
    w.write("cat");
    assert_eq!(w.title(), "s:input s");
    w.click(20, 15);
    assert_eq!(w.title(), "went for cat");
    // Tab goes in and out of it as it is seen.
    w.key(Key::Tab);
    assert_eq!(w.title(), "went for cat", "that is its own affair");
    w.write("s");
    assert_eq!(w.title(), "s:input,s:button s");
    w.key(Key::Tab);
    w.key(Key::Tab);
    assert_eq!(w.title(), "l,l,a in undefined");
    w.key(Key::Enter);
    assert_eq!(w.title(), "light");
    w.turn(AppRequest::Back);
    w.click(20, 75);
    assert_eq!(w.title(), "inside");
    w.turn(AppRequest::Back);
    w.click(20, 135);
    assert_eq!(
        w.title(),
        "s,s,button in button",
        "it passes the keyboard on"
    );
}

/// A page that says what `js` comes to, with a stylesheet of its own and one from elsewhere.
#[cfg(test)]
fn styled(js: &str) -> String {
    let page = format!(
        "<!doctype html><title></title><link rel=stylesheet href=/away.css title=main>\
         <link rel=stylesheet href=/gone.css><style id=s media=screen>\
         p, .a {{ color: rgb(1, 2, 3); top: 0 }} @media (min-width: 1px) {{ p {{ left: 1px }} }}</style>\
         <p id=p class=a>text</p><div id=h></div><script>\
         let color = e => getComputedStyle(e).color;\
         addEventListener('load', () => {{ let out; try {{ out = (() => {{ {js} }})() }} catch (e) {{ out = e.name + ' ' + e.message }}\
         document.title = [].concat(out).join('|') }})</script>"
    );
    let routes: &'static [Route] = Box::leak(Box::new([
        ("/", "", &*Box::leak(page.into_boxed_str())),
        (
            "/away.css",
            "Content-Type: text/css\r\n",
            "b { width: 5px }",
        ),
    ]));
    open(routes, "/").title()
}

#[test]
fn a_page_reads_its_stylesheets() {
    assert_eq!(
        styled(
            "let [a, b] = document.styleSheets, r = s.sheet.cssRules; \
             return [document.styleSheets.length, a.href, a.title, a.cssRules[0].cssText, a.ownerNode.localName, b === s.sheet, b.href, b.media.mediaText, b.type]"
        ),
        "2|http://site.test/away.css|main|b { width: 5px; }|link|true||screen|text/css"
    );
    assert_eq!(
        styled(
            "let r = s.sheet.cssRules, [a, m] = r; \
             return [r.length, a.selectorText, a.style.color, a.style.length, a.style[1], a.type, a instanceof CSSStyleRule, a.parentStyleSheet === s.sheet, \
               m.conditionText, m.media[0], m.cssRules[0].parentRule === m, m.cssText.replace(/\\s+/g, ' '), r[0] === a, r[2], a.style === a.style]"
        ),
        "2|p, .a|rgb(1, 2, 3)|2|top|1|true|true|(min-width: 1px)|(min-width: 1px)|true|@media (min-width: 1px) { p { left: 1px; } }|true||true"
    );
}

#[test]
fn a_page_changes_its_stylesheets() {
    assert_eq!(
        styled(
            "let e = s, out = [color(p)], t = s.sheet; t.insertRule('.a { color: rgb(9, 9, 9) }', t.cssRules.length); out.push(color(p), t.cssRules.length); \
             t.cssRules[2].style.color = 'rgb(8, 8, 8)'; out.push(color(p)); t.cssRules[2].selectorText = 'i'; out.push(color(p)); \
             t.cssRules[1].insertRule('.a { color: rgb(7, 7, 7) }'); out.push(color(p)); \
             t.deleteRule(1); out.push(color(p), t.cssRules.length); t.disabled = true; out.push(color(p)); t.disabled = false; \
             t.media.mediaText = 'print'; out.push(color(p), s.media); t.media.mediaText = ''; out.push(color(p)); \
             s.textContent = 'p { color: rgb(6, 6, 6) }'; out.push(color(p), s.sheet === t, s.sheet.cssRules.length, t.ownerNode); \
             e.remove(); out.push(color(p), e.sheet); return out"
        ),
        "rgb(1, 2, 3)|rgb(9, 9, 9)|3|rgb(8, 8, 8)|rgb(1, 2, 3)|rgb(7, 7, 7)|rgb(1, 2, 3)|2|rgb(0, 0, 0)|\
         rgb(0, 0, 0)|screen|rgb(1, 2, 3)|rgb(6, 6, 6)|false|1||rgb(0, 0, 0)|"
    );
    let fails = |js: &str| styled(js).split(' ').next().unwrap().to_owned();
    assert_eq!(fails("s.sheet.insertRule('nonsense')"), "SyntaxError");
    assert_eq!(fails("s.sheet.insertRule('a {} b {}')"), "SyntaxError");
    assert_eq!(fails("s.sheet.insertRule('a {}', 3)"), "IndexSizeError");
    assert_eq!(
        fails("s.sheet.insertRule('@import \"x\"', 2)"),
        "HierarchyRequestError"
    );
    assert_eq!(fails("s.sheet.deleteRule(2)"), "IndexSizeError");
}

#[test]
fn a_page_makes_stylesheets_and_shares_them() {
    assert_eq!(
        styled(
            "let a = new CSSStyleSheet, b = new CSSStyleSheet({media: 'screen'}), out = []; \
             a.replaceSync('.a { color: rgb(5, 5, 5) } .in { color: rgb(4, 4, 4) }'); document.adoptedStyleSheets = [a]; out.push(color(p)); \
             b.insertRule('.a { color: rgb(3, 3, 3) }'); document.adoptedStyleSheets.push(b); out.push(color(p), document.adoptedStyleSheets.length); \
             b.cssRules[0].style.color = 'rgb(2, 2, 2)'; out.push(color(p)); \
             let r = h.attachShadow({mode: 'open'}); r.innerHTML = '<i class=in></i>'; r.adoptedStyleSheets = document.adoptedStyleSheets; \
             out.push(color(r.firstChild), r.adoptedStyleSheets[0] === a, r.styleSheets.length); \
             document.adoptedStyleSheets = document.adoptedStyleSheets.filter(x => x !== b); out.push(color(p)); \
             document.adoptedStyleSheets.length = 0; out.push(color(p), color(r.firstChild)); \
             a.replaceSync('.in { color: red }'); out.push(color(r.firstChild)); \
             for (let bad of [s.sheet, {}]) try { document.adoptedStyleSheets.push(bad) } catch (e) { out.push(e.name) } \
             out.push(document.adoptedStyleSheets.length); try { s.sheet.replaceSync('') } catch (e) { out.push(e.name) } return out"
        ),
        "rgb(5, 5, 5)|rgb(3, 3, 3)|2|rgb(2, 2, 2)|rgb(4, 4, 4)|true|0|rgb(5, 5, 5)|rgb(1, 2, 3)|rgb(4, 4, 4)|\
         rgb(255, 0, 0)|NotAllowedError|TypeError|0|NotAllowedError"
    );
}

#[test]
fn keyframes_and_fonts_are_rules_too() {
    assert_eq!(
        styled(
            "let t = new CSSStyleSheet; t.replaceSync('@keyframes k { from { top: 0 } to { top: 1px } } @font-face { font-family: F; src: url(f.woff) } @layer a { b { top: 0 } } c { &:hover { top: 0 } }'); \
             let [k, f, l, c] = t.cssRules; k.appendRule('50% { top: 5px }'); k.deleteRule('from'); k.name = 'n'; k.findRule('to').style.top = '2px'; \
             c.insertRule('d { left: 0 }'); \
             return [k.length, k[0].keyText, k.cssText.replace(/\\s+/g, ' '), f.style.fontFamily, f.style.getPropertyValue('src'), l.name, c.cssRules[1].selectorText, c.cssText.replace(/\\s+/g, ' ')]"
        ),
        "2|100%|@keyframes n { 100% { top: 2px; } 50% { top: 5px; } }|F|url(\"f.woff\")|a|&:hover|c { & d { left: 0px; } &:hover { top: 0px; } }"
    );
}

#[test]
fn a_picture_that_can_wait_comes_when_it_is_nearly_in_sight() {
    const PIC: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='7' height='7'/>";
    const KIND: &str = "Content-Type: image/svg+xml\r\n";
    const ROUTES: &[Route] = &[
        (
            "/",
            "",
            "<!doctype html><title></title><body style='margin: 0'>\
             <img loading=lazy src=near.svg><img src=far-but-now.svg style='top: 2900px; \
             position: absolute'><div id=d style='height: 3000px'></div><script>\
             const log = x => document.title += ' ' + x; onload = () => log('load');\
             const i = new Image(); i.loading = 'lazy'; i.src = 'far.svg'; i.width = 7;\
             i.onload = () => log('far ' + i.naturalWidth); document.body.append(i);\
             const j = new Image(); j.loading = 'lazy'; j.src = 'never.svg';\
             </script>",
        ),
        (
            "/still",
            "Content-Security-Policy: sandbox\r\n",
            "<!doctype html><title>still</title><div style='height: 3000px'></div>\
             <img loading=lazy src=far.svg>",
        ),
        ("/near.svg", KIND, PIC),
        ("/far.svg", KIND, PIC),
        ("/far-but-now.svg", KIND, PIC),
    ];
    let mut w = open(ROUTES, "/");
    let mut asked = w.asked();
    asked.sort_unstable();
    assert_eq!(asked, ["/", "/far-but-now.svg", "/near.svg"]);
    assert_eq!(w.title(), "load");
    w.key(Key::End);
    assert_eq!((w.title(), w.asked().len()), ("load far 7".to_string(), 4));
    assert_eq!(w.asked().last().map(String::as_str), Some("/far.svg"));
    // A page without scripts does not let its server know how far it has been read.
    let w = open(ROUTES, "/still");
    assert_eq!(w.asked(), ["/still", "/far.svg"]);
}

macro_rules! over {
    ($body:literal) => {
        concat!(
            "<!doctype html><title></title><style>* {margin: 0} body {font: 16px/20px 'Noto Sans'}\
             button {position: absolute; left: 0; width: 100px; height: 30px} \
             dialog, [popover] {inset: auto; left: 200px; top: 200px; width: 200px; height: 100px; \
             padding: 0; border: 0}</style>",
            $body
        )
    };
}

#[test]
fn a_dialog_is_over_the_page_until_it_is_answered() {
    let mut w = open(
        &[(
            "/",
            "",
            over!(
                "<button id=a style='top: 0'>under</button>\
             <button id=b style='top: 40px'>show</button>\
             <dialog id=d><form method=dialog><button value=yes style='top: 0'>Yes</button></form>\
             <button id=no style='top: 40px'>No</button></dialog><script>\
             const log = x => document.title += ' ' + x;\
             a.onclick = () => log('a'); b.onclick = () => d.showModal();\
             no.onclick = () => d.close('no');\
             d.oncancel = e => log(e.type); d.onclose = () => log(d.returnValue + d.open);\
             </script>"
            ),
        )],
        "/",
    );
    w.click(10, 10);
    w.click(10, 50);
    assert_eq!(w.title(), "a");
    // What is under it is not to be had, by the pointer or the keyboard.
    w.click(10, 10);
    for _ in 0..3 {
        w.key(Key::Tab);
    }
    w.key(Key::Enter);
    assert_eq!(w.title(), "a yesfalse");
    w.click(10, 10);
    w.click(10, 50);
    w.click(210, 250);
    assert_eq!(w.title(), "a yesfalse a nofalse");
    w.click(10, 50);
    w.key(Key::Escape);
    assert_eq!(w.title(), "a yesfalse a nofalse cancel nofalse");
    w.click(10, 10);
    assert_eq!(w.title(), "a yesfalse a nofalse cancel nofalse a");
}

#[test]
fn a_dialog_closes_for_a_press_beside_it_if_it_says_so() {
    let mut w = open(
        &[(
            "/",
            "",
            over!(
                "<button command=show-modal commandfor=d>show</button>\
                 <dialog id=d closedby=any>text</dialog><script>\
                 d.onclose = () => document.title += 'closed';\
                 d.addEventListener('command', e => document.title = e.command + e.source.tagName);\
                 </script>"
            ),
        )],
        "/",
    );
    w.click(10, 10);
    assert_eq!(w.title(), "show-modalBUTTON");
    w.click(300, 280);
    assert_eq!(w.title(), "show-modalBUTTON");
    w.click(100, 280);
    assert_eq!(w.title(), "show-modalBUTTONclosed");
}

#[test]
fn a_popover_goes_when_something_else_is_pressed() {
    let mut w = open(
        &[(
            "/",
            "",
            over!(
                "<button popovertarget=p>menu</button>\
                 <div id=p popover><b>in</b></div><p id=q popover=manual>q</p><script>\
                 const log = x => document.title += ' ' + x;\
                 p.ontoggle = e => log(e.newState + (e.source ? 1 : 0));\
                 p.onbeforetoggle = e => log(e.type + p.matches(':popover-open'));\
                 window.keep = e => e.preventDefault();\
                 </script>"
            ),
        )],
        "/",
    );
    w.click(10, 10);
    let shown = "beforetogglefalse open1";
    assert_eq!(w.title(), shown);
    // In it is not beside it.
    w.click(210, 210);
    assert_eq!(w.title(), shown);
    // Its own button puts it away, and does not show it again.
    w.click(10, 10);
    let away = "beforetogglefalse open1 beforetoggletrue closed1";
    assert_eq!(w.title(), away);
    w.click(10, 10);
    w.click(10, 400);
    let twice = format!("{away} {shown} beforetoggletrue closed0");
    assert_eq!(w.title(), twice);
    w.click(10, 10);
    w.key(Key::Escape);
    assert_eq!(
        w.title(),
        format!("{twice} {shown} beforetoggletrue closed0")
    );
}

#[test]
fn a_dialog_needs_no_script_of_the_pages() {
    let page = over!("<button command=show-modal commandfor=d>show</button><dialog id=d>text");
    let routes: &[Route] = Box::leak(Box::new([("/", "", page)]));
    let mut w = open(routes, "/");
    let is_open = |w: &Window| w.look(|v| v.markup().contains(" open=\"\""));
    assert!(!is_open(&w));
    w.click(10, 10);
    assert!(is_open(&w));
    w.key(Key::Escape);
    assert!(!is_open(&w));
}

#[test]
fn a_turned_box_is_clicked_where_it_is_seen() {
    let mut w = open(
        &[(
            "/",
            "",
            over!(
                "<button id=a style='top: 100px; left: 100px; transform: rotate(90deg)'>a</button>\
                 <button id=b style='top: 200px; scale: 2; transform-origin: 0 0'>b</button>\
                 <div id=c style='position: absolute; left: 300px; width: 50px; height: 50px; \
                 transform: scale(0)'></div><script>\
                 const log = x => document.title += ' ' + x;\
                 a.onclick = b.onclick = c.onclick = e => log(e.target.id);\
                 const r = e => { const {x, y, width, height} = e.getBoundingClientRect(); \
                   return [x, y, width, height, e.offsetWidth].map(Math.round).join() };\
                 log(r(a)); log(r(b)); log(r(c));</script>"
            ),
        )],
        "/",
    );
    let at = "135,65,30,100,100 0,200,200,60,100 325,25,0,0,50";
    assert_eq!(w.title(), at);
    // Where the first was, and where it is.
    w.click(105, 115);
    w.click(150, 70);
    w.click(150, 250);
    w.click(320, 20);
    assert_eq!(w.title(), format!("{at} a b"));
}

/// CSSOM, "resolved value": what is a part of something is told as what that comes to, and what
/// is before and after an element has a style of its own.
#[test]
fn a_computed_style_says_what_is_used() {
    let w = open(
        &[(
            "/",
            "",
            over!(
                "<style>#o { width: 400px; padding: 0 5%; position: relative; height: 100px }\
                 #a { width: 100px; margin: 0 auto; padding-left: 10% }\
                 #b { position: absolute; top: 25%; width: 50px; right: 10px; margin-right: 5px }\
                 #a::before { content: 'tablet'; color: rgb(1, 2, 3); display: block; width: 50% }\
                 #c { margin-left: 7px; color: rgb(4, 5, 6) }</style>\
                 <div id=o><div id=a>x</div><div id=b></div><div id=c></div></div><script>\
                 const s = getComputedStyle, all = [], say = (e, ...n) => n.map(n => all.push(e[n]));\
                 say(s(a), 'marginLeft', 'marginRight', 'paddingLeft', 'width');\
                 say(s(b), 'top', 'left', 'right', 'bottom', 'marginLeft');\
                 say(s(c), 'marginLeft', 'marginRight', 'top');\
                 say(s(a, '::before'), 'content', 'color', 'width'); say(s(c, ':before'), 'content', 'color', 'display');\
                 say(s(c), 'content');\
                 const feed = new DOMParser().parseFromString('<rss><item><Title>A</Title></item></rss>', 'text/xml');\
                 all.push(feed.querySelector('item > Title').textContent, feed.querySelectorAll('title').length);\
                 document.title += ' ' + all.join('|');</script>"
            ),
        )],
        "/",
    );
    assert_eq!(
        w.title(),
        "130px|130px|40px|100px|25px|425px|10px|75px|0px|7px|0px|auto|\
         \"tablet\"|rgb(1, 2, 3)|50px|none|rgb(4, 5, 6)|inline|normal|A|0"
    );
}

/// Sliders read how far they have moved, and count the columns of a grid.
#[test]
fn a_computed_style_says_what_moves_and_tracks_come_to() {
    let w = open(
        &[(
            "/",
            "",
            over!(
                "<style>#o { width: 400px; position: relative; height: 100px }\
                 #a { position: absolute; left: 25%; width: 50%; height: 40px; \
                 transform: translate(-50%, 10px) }\
                 #b { transform: rotate(90deg); width: 100px; height: 20px }\
                 #c { transform: translate3d(0, 0, 5px); transform-origin: left top }\
                 #d { position: relative; left: 10%; bottom: 3px }\
                 #e { position: fixed; left: 7px; bottom: 25%; width: 10px; height: 10px }\
                 #f { display: grid; width: 210px; gap: 10px; grid-auto-rows: 30px; \
                 grid-template-columns: repeat(auto-fill, minmax(60px, 1fr)) }\
                 #g { display: none; transform: scale(2) translate(3px) }</style>\
                 <div id=o><div id=a><i id=i>x</i></div><div id=b></div><div id=c></div><div id=d></div></div>\
                 <div id=e></div><div id=f><b></b><b></b><b></b><b></b></div><div id=g></div><script>\
                 const s = getComputedStyle, all = [], say = (e, ...n) => n.map(n => all.push(e[n]));\
                 say(s(a), 'transform', 'left', 'top', 'transformOrigin');\
                 say(a, 'offsetLeft', 'offsetTop'); all.push(i.offsetParent.id, a.getBoundingClientRect().x);\
                 say(s(b), 'webkitTransform'); say(s(c), 'transform', 'transformOrigin');\
                 say(s(d), 'left', 'right', 'top', 'transform');\
                 all.push(parseFloat(s(e).top) + parseFloat(s(e).bottom) + 10 == innerHeight);\
                 say(s(f), 'gridTemplateColumns', 'gridTemplateRows'); say(s(g), 'transform');\
                 say(s(o), 'gridTemplateColumns'); document.title += ' ' + all.join('|');</script>"
            ),
        )],
        "/",
    );
    assert_eq!(
        w.title(),
        "matrix(1, 0, 0, 1, -100, 10)|100px|0px|100px 20px|100|0|a|0|\
         matrix(0, 1, -1, 0, 0, 0)|matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 5, 1)|0px 0px|\
         40px|-40px|-3px|none|true|63.3333px 63.3333px 63.3333px|30px 30px|\
         matrix(2, 0, 0, 2, 6, 0)|none"
    );
}

/// So is what is in a text that runs down the page.
#[test]
fn a_text_that_runs_down_is_clicked_where_it_is_seen() {
    let mut w = open(
        &[(
            "/",
            "",
            over!(
                "<div id=v style='position: absolute; left: 100px; top: 50px; font-size: 20px; \
                 line-height: 30px; writing-mode: vertical-rl'><a id=x>MMMM</a><a id=y>MMMM</a></div>\
                 <script>const log = x => document.title += ' ' + x;\
                 v.onclick = e => log(e.target.id);\
                 const [a, b, c] = [v, x, y].map(e => e.getBoundingClientRect());\
                 log([a.x, a.y, a.width, v.offsetWidth].join());\
                 const near = (p, q) => Math.abs(p - q) < .1;\
                 log([near(b.y, a.y), near(c.y, b.bottom), near(c.bottom, a.bottom), b.height > 50].join());\
                 log(b.width < b.height && b.x >= a.x && b.right <= a.right);\
                 </script>"
            ),
        )],
        "/",
    );
    let at = "100,50,30,30 true,true,true,true true";
    assert_eq!(w.title(), at);
    // Where its letters would be if it were read across, and where they are.
    w.click(150, 60);
    w.click(115, 70);
    w.click(115, 140);
    assert_eq!(w.title(), format!("{at} x y"));
}

#[test]
fn what_a_script_plays_is_seen() {
    let mut w = open(
        &[(
            "/",
            "",
            over!(
                "<div id=a style='width: 100px; opacity: .5; transform: translate(10px); \
                 transition: width 9s'></div><script>\
                 const log = x => document.title += ' ' + x; const s = getComputedStyle(a);\
                 const at = (frames, o, t) => { const p = a.animate(frames, {duration: 100, ...o});\
                   p.pause(); p.currentTime = t; return p };\
                 let p = at({width: ['200px', '300px']}, {}, 50); log(s.width); p.cancel(); log(s.width);\
                 p = at({width: '200px'}, {}, 50); log(s.width);\
                 let q = at([{opacity: 0, easing: 'steps(2, start)'}, {opacity: 1}], {}, 60);\
                 log(s.opacity + s.width); q.cancel(); p.cancel();\
                 p = at({transform: ['none', 'translate(20px, 40px)']}, {easing: 'steps(1, start)'}, 1);\
                 log(a.getBoundingClientRect().y); p.cancel();\
                 p = at({marginLeft: ['1em', '2em']}, {composite: 'add', fill: 'forwards'}, 100);\
                 log(s.marginLeft); p.commitStyles(); p.cancel(); log(a.style.marginLeft);\
                 a.animate({opacity: [0, 1]}, 30).finished.then(() => log('end' + s.opacity));</script>"
            ),
        )],
        "/",
    );
    w.settle();
    assert_eq!(w.title(), "250px 100px 150px 1150px 40 32px 32px end0.5");
}

/// A picture is as wide as a height makes it that is said far above it. Another height there
/// makes another width of all that is as wide as what is in it.
#[test]
fn a_height_far_above_is_heard_of() {
    let mut w = open(
        &[(
            "/",
            "",
            "<title>x</title><style>.f { float: left } .t { height: 100% }\
             canvas { height: 100%; display: block }</style>\
             <div id=a style='display: inline-flex; height: 50px'><div>\
             <canvas width=10 height=10></canvas></div></div>\
             <div id=b class=f style='height: 50px'><div class=t>\
             <canvas width=10 height=10></canvas></div></div>\
             <div id=c class=f><div class=t><canvas width=10 height=10></canvas></div></div>\
             <script>\
             const all = [a, b, c], said = [], wide = () => all.map(x => x.offsetWidth);\
             said.push(...wide()); all.forEach(x => x.style.height = '80px');\
             said.push(...wide()); a.style.height = '';\
             said.push(...wide()); document.title = said.join()</script>",
        )],
        "/",
    );
    w.settle();
    assert_eq!(w.title(), "50,50,10,80,80,80,10,80,80");
}

/// Tiles that a script fades in one after the other are each where they are, though they are
/// alike. That what moved is gone is told soon, also when nothing else moves.
#[test]
fn things_alike_move_each_on_their_own() {
    let mut w = open(
        &[(
            "/",
            "",
            "<title>x</title><style>i { opacity: 1 } #b { transition: margin 9s linear }</style>\
             <p><i></i><i></i><i></i></p><p id=b>b</p><script>\
             const all = [...document.querySelectorAll('i')], said = [];\
             all.forEach((e, n) => { const a = e.animate({ opacity: [0, 1] }, { duration: 100, fill: 'both' });\
               a.pause(); a.currentTime = 25 * n });\
             said.push(...all.map(e => getComputedStyle(e).opacity));\
             b.offsetTop; b.style.marginLeft = '9px';\
             b.ontransitionrun = () => b.hidden = true;\
             b.ontransitioncancel = () => document.title = said.join()</script>",
        )],
        "/",
    );
    w.settle();
    assert_eq!(w.title(), "0,0.25,0.5");
}

const CANVASES: &[Route] = &[
    (
        "/",
        "",
        "<!doctype html><title></title><body style='margin: 0'>\
         <canvas id=c width=200 height=100 style='display: block'></canvas>\
         <script>\
         let x = c.getContext('2d'); x.fillStyle = '#ff0000'; x.fillRect(10, 10, 50, 50);\
         x.globalCompositeOperation = 'destination-over'; x.fillStyle = '#0000ff';\
         x.fillRect(0, 0, 100, 100);\
         let at = (x0, y0) => [...x.getImageData(x0, y0, 1, 1).data].join();\
         let png = c.toDataURL();\
         let i = new Image(); i.onload = () => {\
             let y = document.createElement('canvas').getContext('2d'); y.drawImage(i, 0, 0);\
             document.title = [at(20, 20), at(5, 5), at(150, 5), i.width,\
                 [...y.getImageData(20, 20, 1, 1).data].join()].join(' ')\
         }; i.src = png;\
         onclick = () => { x.globalCompositeOperation = 'copy'; x.fillStyle = '#00ff00';\
             x.fillRect(0, 0, 200, 100) }</script>",
    ),
    (
        "/spy",
        "",
        "<!doctype html><title></title><script>\
         let out = {};\
         function look(name, src) {\
             let i = new Image();\
             i.onerror = () => { out[name] = 'none'; tell() };\
             i.onload = () => {\
                 let x = document.createElement('canvas').getContext('2d');\
                 x.drawImage(i, 0, 0);\
                 try { out[name] = x.getImageData(1, 1, 1, 1).data[1] }\
                 catch (e) { out[name] = e.name }\
                 tell()\
             };\
             i.src = src\
         }\
         let tell = () => document.title = ['own', 'away', 'led'].map(n => out[n]).join(' ');\
         look('own', '/p.svg'); look('away', 'http://other.test/p.svg'); look('led', '/led')\
         </script>",
    ),
    (
        "/p.svg",
        "Content-Type: image/svg+xml\r\n",
        "<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'>\
         <rect width='9' height='9' fill='#00ff00'/></svg>",
    ),
    ("/led", "Location: http://other.test/p.svg\r\n", ""),
];

#[test]
fn a_canvas_shows_what_is_drawn_on_it() {
    let mut w = open(CANVASES, "/");
    assert_eq!(w.title(), "255,0,0,255 0,0,255,255 0,0,0,0 200 255,0,0,255");
    let v = w.s.view();
    let seen = |w: &mut Window, x: i32, y: i32| {
        let shot = w.s.frame().unwrap();
        shot.pixel((v.x + x) as u32, (v.y + y) as u32).unwrap()
    };
    assert_eq!(seen(&mut w, 20, 20), [255, 0, 0, 255]);
    assert_eq!(seen(&mut w, 80, 80), [0, 0, 255, 255]);
    assert_eq!(seen(&mut w, 150, 50), [255, 255, 255, 255]);
    let laid = w.look(px_page::view::View::times_laid_out);
    w.click(20, 20);
    assert_eq!(seen(&mut w, 20, 20), [0, 255, 0, 255]);
    assert_eq!(seen(&mut w, 150, 50), [0, 255, 0, 255]);
    // Drawing on it is not a reason to lay the page out again.
    assert_eq!(w.look(px_page::view::View::times_laid_out), laid);
}

/// A script that asks how something looks after each of its changes does not have the page
/// laid out each time.
#[test]
fn asking_for_a_colour_is_not_a_reason_to_lay_a_page_out() {
    const PAGE: &[Route] = &[(
        "/",
        "",
        "<style>.on { color: red }</style><p id=p>a</p><script>onclick = () => { let red = 0;\
         for (let i = 0; i < 50; i++) { p.classList.toggle('on');\
         red += getComputedStyle(p).color == 'rgb(255, 0, 0)' && p.innerText == 'a' }\
         document.title = red }</script>",
    )];
    let mut w = open(PAGE, "/");
    let laid = w.look(px_page::view::View::times_laid_out);
    w.click(20, 20);
    assert_eq!(w.title(), "25");
    let more = w.look(px_page::view::View::times_laid_out) - laid;
    assert!(more < 5, "{more}");
}

/// Another site's picture can be shown, also where this one's address leads to it, and what
/// is in it is not for the page.
#[test]
fn a_canvas_does_not_give_away_another_sites_pictures() {
    let w = open(CANVASES, "/spy");
    assert_eq!(w.title(), "255 SecurityError SecurityError");
}

/// They have a box before there is anything in them, and what is written in them for other
/// browsers does not show.
#[test]
fn canvases_and_videos_have_boxes() {
    let w = open(
        &[(
            "/",
            "",
            "<!doctype html><title></title><style>body { margin: 0; width: 400px }</style>\
             <canvas width=80 height=40></canvas><canvas width=80 height=40 style='width: 120px'>\
             </canvas><canvas style='height: 30px'></canvas><canvas width=0 height=0></canvas>\
             <video width=160 height=90>words</video><video style='width: 100%'>words</video>\
             <div style='width: 200px'><canvas width=400 height=100 style='max-width: 100%'>\
             </canvas></div><script>\
             let size = e => { let b = e.getBoundingClientRect(); return b.width + 'x' + b.height };\
             document.title = [...document.querySelectorAll('canvas, video')].map(size).join(' ')\
             </script>",
        )],
        "/",
    );
    assert_eq!(w.title(), "80x40 120x60 60x30 0x0 160x90 400x200 200x50");
}

/// Maps, charts and icons ask their shapes how large they are, and where.
#[test]
fn shapes_say_how_large_they_are() {
    let w = open(
        &[(
            "/",
            "",
            "<!doctype html><title></title><style>body { margin: 0 }</style>\
             <svg id=s width=200 height=100 viewBox='0 0 100 100' style='margin: 10px; \
             display: block; border: 1px solid'><g id=g transform='translate(5 5)'>\
             <rect id=r x=1 y=2 width=30 height=40 /><circle id=c cx=50 cy=50 r=10 \
             transform='scale(.5)' /></g><path id=p d='M0 0L30 0L30 40' />\
             <path id=q d='M0 0C0 40 40 40 40 0' /><defs id=d><rect width=900 height=900 /></defs>\
             <text id=t x=10 y=50>words</text></svg><script>\
             let b = e => { let b = e.getBBox(); return [b.x, b.y, b.width, b.height].join() };\
             let out = [r, c, g, p, q, d].map(b); let words = t.getBBox();\
             out.push(words.width > 10 && words.x == 10 && words.y < 50);\
             out.push(p.getTotalLength(), p.getPointAtLength(40).y);\
             let m = r.getScreenCTM(); out.push([m.a, m.e, m.f].join());\
             let at = s.createSVGPoint(); at.x = 66; at.y = 16; at = at.matrixTransform(m.inverse());\
             out.push([at.x, at.y].join(), r.getCTM().e, s.getScreenCTM().e);\
             out.push('createSVGRect' in s, r.ownerSVGElement == s, s.ownerSVGElement === null);\
             out.push(r instanceof SVGGraphicsElement, r.constructor.name);\
             document.title = out.join(' ')</script>",
        )],
        "/",
    );
    assert_eq!(
        w.title(),
        "1,2,30,40 40,40,20,20 1,2,30,40 0,0,30,40 0,0,40,30 0,0,0,0 true 70 10 1,66,16 0,0 55 61 \
         true true true true SVGRectElement"
    );
}

/// A picture on a line has an inside, which the magnifiers of shops go by; text has none.
#[test]
fn pictures_on_a_line_say_how_large_they_are_inside() {
    let w = open(
        &[(
            "/",
            "",
            "<!doctype html><title></title><img id=i width=40 height=30 style='padding: 5px; \
             border: 2px solid'><canvas id=c width=20 height=10></canvas>\
             <svg id=v width=9 height=8></svg><span id=s style='padding: 3px'>words</span><script>\
             document.title = [i, c, v, s].map(e => [e.clientWidth, e.clientHeight, e.clientLeft,\
             e.offsetWidth, e.scrollWidth].join()).join(' ')</script>",
        )],
        "/",
    );
    let title = w.title();
    let title = title.rsplit_once(' ').unwrap().0;
    assert_eq!(title, "50,40,2,54,50 20,10,0,20,20 9,8,0,,9");
}

/// What a script brings into sight comes to stand where it says, with the room that the
/// page asks for under a header that stays.
#[test]
fn what_is_brought_into_sight_stands_where_it_should() {
    let w = open(
        &[(
            "/",
            "",
            "<!doctype html><title></title><style>body { margin: 0 } html { scroll-padding: 50px 0 0 }\
             #a { height: 100px; margin: 2000px 0; scroll-margin-block: 1em 0; font-size: 20px }\
             #r { width: 300px; overflow: auto; white-space: nowrap; height: 60px }\
             #r i { display: inline-block; width: 100px; height: 40px }</style>\
             <div id=a></div><div id=r><i></i><i></i><i></i><i></i><i id=n></i><i></i><i></i></div>\
             <div style='height: 3000px'></div><script>\
             let out = [], top = () => Math.round(a.getBoundingClientRect().top);\
             a.scrollIntoView(); out.push(top());\
             a.scrollIntoView(false); out.push(innerHeight - top());\
             a.scrollIntoView({ block: 'center' }); out.push(innerHeight - 2 * top());\
             let y = scrollY; a.scrollIntoView({ block: 'nearest' }); out.push(scrollY == y);\
             n.scrollIntoView({ block: 'nearest', inline: 'center' }); out.push(r.scrollLeft);\
             n.scrollIntoView({ inline: 'start' }); out.push(r.scrollLeft);\
             n.scrollIntoView({ inline: 'end' }); out.push(r.scrollLeft);\
             document.title = out.join(' ')</script>",
        )],
        "/",
    );
    // Half of what is over the middle: 50 px of padding and 20 px of margin.
    assert_eq!(w.title(), "70 100 30 true 300 400 200");
}

/// A row of cards that a page moves by about one card comes to rest at one.
#[test]
fn a_row_of_cards_stops_at_a_card() {
    let w = open(
        &[(
            "/",
            "",
            "<!doctype html><title></title><style>body { margin: 0 }\
             .r { display: flex; width: 300px; overflow: auto; gap: 10px }\
             .r b { flex: none; width: 140px; height: 40px; scroll-snap-align: start }\
             #a { scroll-snap-type: x mandatory; scroll-padding-left: 20px }\
             #b { scroll-snap-type: x } #c b { scroll-snap-align: center }\
             #c { scroll-snap-type: both mandatory }</style>\
             <div class=r id=a><b></b><b></b><b></b><b></b><b></b></div>\
             <div class=r id=b><b></b><b></b><b></b><b></b><b></b></div>\
             <div class=r id=c><b></b><b></b><b></b><b></b><b></b></div>\
             <div class=r id=d><b></b><b></b><b></b><b></b><b></b></div><script>\
             let out = [], go = (e, x) => { e.scrollTo({ left: x, behavior: 'instant' });\
             out.push(e.scrollLeft) };\
             go(a, 100); a.scrollBy(170, 0); out.push(a.scrollLeft); go(a, 9999);\
             go(b, 130); go(b, 70); go(c, 200); go(d, 100);\
             document.title = out.join(' ')</script>",
        )],
        "/",
    );
    assert_eq!(w.title(), "130 280 440 150 0 220 100");
}

/// cssom-view-1, section 6: a row that is read from the right begins there, at 0, and goes
/// on to the left, below 0, for a page's arrows too.
#[test]
fn a_row_read_from_the_right_is_scrolled_to_the_left() {
    let w = open(
        &[(
            "/",
            "",
            "<!doctype html><title></title><style>body { margin: 0; direction: rtl }\
             .r { display: flex; width: 300px; overflow: auto; gap: 10px }\
             .r b { flex: none; width: 140px; height: 40px }\
             #a { scroll-snap-type: x mandatory; scroll-padding-right: 20px }\
             #a b { scroll-snap-align: start }</style>\
             <div class=r id=a><b></b><b></b><b></b><b></b><b></b></div>\
             <div class=r id=d><b></b><b></b><b></b><b></b><b></b></div><script>\
             let out = [], go = (e, x) => { e.scrollTo({ left: x, behavior: 'instant' });\
             out.push(e.scrollLeft) }, x = () => out.push(d.children[1].getBoundingClientRect().x);\
             x(); go(d, -100); x(); go(d, 50); d.scrollBy(-9999, 0); out.push(d.scrollLeft);\
             go(a, -100); go(a, -9999); out.push(a.scrollWidth);\
             document.title = out.join(' ')</script>",
        )],
        "/",
    );
    // The window is 900 wide: the row is from 600 to 900, its second box from 610.
    assert_eq!(w.title(), "610 -100 710 0 -440 -130 -440 740");
}

/// A box to tick that a page makes a switch of: its knob is what a click lands on, and it is
/// the box that the script hears of.
#[test]
fn the_knob_of_a_switch_ticks_it() {
    let mut w = open(
        &[(
            "/",
            "",
            "<!doctype html><title></title><style>body { margin: 0 }\
             input { appearance: none; margin: 0; width: 40px; height: 20px; position: relative }\
             input::before { content: ''; position: absolute; left: 0; width: 20px; height: 20px }\
             input:checked::before { left: 20px }</style><input type=checkbox id=i><script>\
             i.onchange = e => document.title = [e.target.id, i.checked,\
             getComputedStyle(i, '::before').left].join()</script>",
        )],
        "/",
    );
    w.click(10, 10);
    assert_eq!(w.title(), "i,true,20px");
    w.click(30, 10);
    assert_eq!(w.title(), "i,false,0px");
}

/// A field that a script made is part of a form like any other.
#[test]
fn a_field_of_a_script_goes_with_its_form() {
    let mut w = open(
        &[
            (
                "/",
                "",
                "<!doctype html><title></title><style>body { margin: 0 }\
                 x-size { display: block; width: 100px; height: 40px }\
                 x-size:state(big) { width: 200px } x-size:invalid { height: 50px }\
                 button { display: block; width: 100px; height: 40px }</style>\
                 <form action=/sent><x-size name=size></x-size><button>Go</button></form>\
                 <script>\
                 customElements.define('x-size', class extends HTMLElement {\
                 static formAssociated = true;\
                 constructor() { super(); this.i = this.attachInternals();\
                 this.i.setValidity({ valueMissing: true }, 'Pick a size.');\
                 this.onclick = () => { this.i.setFormValue('XL'); this.i.setValidity({});\
                 this.i.states.add('big'); this.say() } }\
                 say() { document.title = this.offsetWidth + 'x' + this.offsetHeight +\
                 (this.matches(':state(big):valid') ? ' big' : '') } });\
                 let e = document.querySelector('x-size'), f = e.parentNode;\
                 let all = () => [...new FormData(f)].join('|'), out = [all()];\
                 e.i.setFormValue('v'); out.push(all());\
                 let d = new FormData; d.append('x', 1); d.append('y', 2);\
                 e.i.setFormValue(d); out.push(all());\
                 e.setAttribute('disabled', ''); out.push(all()); e.removeAttribute('disabled');\
                 if (out.join() != ',size,v,x,1|y,2,') throw out; e.say();\
                 e.addEventListener('invalid', () => { document.title += ' told' })</script>",
            ),
            ("/sent?size=XL", "", "<title>sent</title>"),
        ],
        "/",
    );
    assert_eq!(w.title(), "100x50");
    w.click(10, 60);
    assert_eq!(w.title(), "100x50 told");
    w.click(10, 10);
    assert_eq!(w.title(), "200x40 big");
    w.click(10, 60);
    assert_eq!(w.title(), "sent");
}

/// What a script has in its hands gets an address, for as long as it wants.
#[test]
fn what_a_script_has_can_have_an_address() {
    let mut w = open(
        &[(
            "/",
            "Content-Security-Policy: font-src 'self'\r\n",
            "<!doctype html><title></title><img id=i><link id=l rel=stylesheet>\
             <p id=p>text</p><script type=module>\
             let out = [], put = (kind, text) => URL.createObjectURL(new Blob([text], { type: kind }));\
             let svg = '<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"30\" height=\"20\"/>';\
             let a = put('image/svg+xml', svg);\
             out.push(/^blob:http:\\/\\/site.test\\/[-0-9a-f]{36}$/.test(a), new URL(a).origin);\
             i.src = a; await i.decode(); out.push(i.naturalWidth);\
             let c = document.createElement('canvas'); c.width = 7;\
             let b = URL.createObjectURL(await new Promise(r => c.toBlob(r)));\
             i.src = b; await i.decode(); out.push(i.naturalWidth);\
             URL.revokeObjectURL(b);\
             out.push(await (await fetch(a)).text() == svg);\
             URL.revokeObjectURL(a); out.push(await fetch(a).catch(e => e.name));\
             i.src = '/none.png'; let d = i.decode();\
             out.push(await d.catch(e => e.name + i.complete + i.naturalWidth));\
             out.push((await import(put('text/javascript', 'export let x = 5'))).x);\
             l.onload = () => { out.push(getComputedStyle(p).color); document.title = out.join(' ') };\
             l.href = put('text/css', 'p { color: rgb(1, 2, 3) }')</script>",
        )],
        "/",
    );
    w.settle();
    assert_eq!(
        w.title(),
        "true http://site.test 30 7 true TypeError EncodingErrortrue0 5 rgb(1, 2, 3)"
    );
}

/// A site that wants no such addresses gets none.
#[test]
fn a_policy_goes_for_addresses_that_a_script_made() {
    let w = open(
        &[(
            "/",
            "Content-Security-Policy: img-src data: 'self'\r\n",
            "<!doctype html><title></title><img id=i><script>\
             i.onload = () => document.title = 'shown'; i.onerror = () => document.title = 'none';\
             i.src = URL.createObjectURL(new Blob(\
             ['<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"30\" height=\"20\"/>'],\
             { type: 'image/svg+xml' }))</script>",
        )],
        "/",
    );
    assert_eq!(w.title(), "none");
}

#[test]
fn a_page_spreads_a_code_that_is_pasted() {
    const PAGE: &str = "<title></title><input maxlength=1><input maxlength=1><input maxlength=1><input id=p style='position:absolute;left:0;top:100px'>\
             <script>const all = [...document.querySelectorAll('[maxlength]')]; let kept;\
             all.forEach(i => i.onpaste = e => { e.preventDefault(); kept = e.clipboardData;\
               const t = kept.getData('text'); [...t].forEach((c, i) => all[i].value = c);\
               kept.setData('text', 'other');\
               document.title = [e.type, e.isTrusted, e instanceof ClipboardEvent, kept.types, kept.items.length, kept.items[0].kind, kept.items[0].type, kept.files.length, kept.getData('Text'), ...all.map(i => i.value)].join();\
               kept.items[0].getAsString(s => document.title += ';' + s) });\
             p.onpaste = e => document.title = [kept.getData('text') === '', kept.types.length];\
             p.oninput = e => document.title += ';' + p.value;\
             onkeydown = e => { if (e.key == 'z') { const d = new DataTransfer(); d.setData('text', 'a'); d.setData('text/html', '<b>'); d.clearData('text'); const v = document.createElement('video');\
               let w; try { v.buffered.end(0) } catch (e) { w = e.name }\
               document.title = [d.types, d.getData('text/html'), new ClipboardEvent('copy', {clipboardData: d}).clipboardData === d, v.error, v.buffered.length, w, p.files, document.anchors.length] } }\
             </script>";
    let mut w = open(&[("/", "", PAGE)], "/");
    let paste = |w: &mut Window, text: &str| {
        let mut key = KeyEvent::new(Key::Char('v'));
        key.mods.ctrl = true;
        w.s.handle(&mut Mock, Event::Key(key));
        w.settle();
        w.s.handle(&mut Mock, Event::Clipboard(text.to_owned()));
        w.settle();
    };
    w.click(20, 15);
    paste(&mut w, "493");
    assert_eq!(
        w.title(),
        "paste,true,true,text/plain,1,string,text/plain,0,493,4,9,3;493"
    );
    w.click(20, 110);
    paste(&mut w, "bike");
    assert_eq!(w.title(), "true,0;bike");
    w.write("z");
    assert_eq!(w.title(), "text/html,<b>,true,,0,IndexSizeError,,0;bikez");
}

#[test]
fn a_page_reads_an_answer_while_it_comes() {
    const LINES: &str = "Content-Type: application/x-ndjson\r\n";
    let w = open(
        &[
            (
                "/",
                "",
                "<script>\
                 var log = [], reader, stop = new AbortController();\
                 var show = function (x) { log.push(x); document.title = log.join(' ') };\
                 (async function () {\
                   var r = await fetch('/bits');\
                   show(r.status + r.headers.get('content-type').slice(-6));\
                   reader = r.body.pipeThrough(new TextDecoderStream()).getReader();\
                   for (;;) { var x = await reader.read(); if (x.done) break; show(x.value) }\
                   show(await (await fetch('/bits')).text());\
                   var two = await fetch('/bits'), too = two.clone();\
                   show((await two.text() === await too.text()) + '');\
                   var cut = await fetch('/bits2', { signal: stop.signal });\
                   reader = cut.body.getReader(); await reader.read();\
                   setTimeout(function () { stop.abort() }, 10);\
                   try { await reader.read(); show('more') } catch (e) { show(e.name) }\
                   var x = new XMLHttpRequest(); x.open('GET', '/bits');\
                   x.onload = function () { show(x.responseText + '!') }; x.send()\
                 })()</script>",
            ),
            ("/bits", LINES, "a|b|c"),
            // Nothing says for how long it is good, so nobody waits for it either.
            (
                "/bits2",
                "Content-Type: text/plain\r\n",
                "a|b|c|d|e|f|g|h|i|j|k|l|m|n|o|p",
            ),
        ],
        "/",
    );
    assert_eq!(w.title(), "200ndjson a b c abc true AbortError abc!");
}

#[test]
fn a_page_hears_what_a_server_has_to_say() {
    let w = open(
        &[
            (
                "/",
                "",
                "<script>\
                 var log = [], times = 0, e = new EventSource('/bits?a#b', { withCredentials: true });\
                 var show = function (x) { log.push(x); document.title = log.join(' ') };\
                 show(e.readyState + e.url.slice(-7) + e.withCredentials);\
                 e.onopen = function () { show('open' + e.readyState) };\
                 e.onmessage = function (m) { show(m.data + m.lastEventId + m.origin.slice(-9)) };\
                 e.addEventListener('price', function (m) { show(m.type + m.data) });\
                 e.onerror = function () { show('over' + e.readyState);\
                   if (++times == 2) { e.close(); show(e.readyState) } };\
                 var no = new EventSource('/page');\
                 no.onerror = function () { window.shut = no.readyState }\
                 </script>",
            ),
            (
                "/bits?a",
                "Content-Type: text/event-stream; charset=utf-8\r\n",
                "retry: 30\n\nda|ta: x\nid: 4\n\nevent: pri|ce\ndata: 5\n\n|data: lost",
            ),
            ("/page", "", "<p>no"),
        ],
        "/",
    );
    let once = "open1 x4site.test price5 over0";
    let all = format!("0/bits?atrue {once} {} 2", once);
    assert_eq!(w.title(), all);
    // The two are asked for at once, so either may be there first.
    let mut asked = w.asked();
    asked.sort_unstable();
    assert_eq!(asked, ["/", "/bits?a", "/bits?a", "/page"]);
}

#[test]
fn a_page_talks_with_its_server() {
    let mut w = open(
        &[(
            "/",
            "",
            "<script>\
             var log = [], w = new WebSocket('/talk', ['chat', 'news']);\
             var show = function (x) { log.push(x); document.title = log.join(' ') };\
             var over = function (e) { show('over' + e.code + e.reason + e.wasClean) };\
             show(w.readyState + w.url.slice(-14) + w.binaryType);\
             try { w.send('x') } catch (e) { show(e.name) }\
             try { new WebSocket('/talk#a') } catch (e) { show(e.name) }\
             try { new WebSocket('/talk', ['a', 'a']) } catch (e) { show(e.name) }\
             w.onopen = function () { show('open' + w.readyState + w.protocol) };\
             w.onmessage = async function (m) {\
               var d = m.data;\
               if (d instanceof Blob) d = 'blob' + d.size;\
               if (d instanceof ArrayBuffer) d = 'bytes' + new Uint8Array(d).join('');\
               show(d);\
               if (d == 'it is there') {\
                 w.send(new Uint8Array(300)); show(w.bufferedAmount);\
                 setTimeout(function () { show(w.bufferedAmount) }, 0) }\
               if (d == 'blob300') { w.binaryType = 'arraybuffer'; w.send(new Blob(['12'])) }\
               if (d == 'bytes4950') w.send('\u{e9}');\
               if (d == '\u{e9}') { w.close(3001, 'done'); show(w.readyState) }\
             };\
             w.onclose = function (e) { over(e); show(w.readyState);\
               var x = new WebSocket(location.href.replace('http', 'ws') + 'talk');\
               x.onmessage = function () { x.send('enough') };\
               x.onclose = function (e) { over(e);\
                 var no = new WebSocket('/no'); no.onerror = function () { show('no') };\
                 no.onclose = function (e) { over(e);\
                   var y = new WebSocket('/talk'); y.onclose = over; y.close();\
                   show(y.readyState) } } }\
             </script>",
        )],
        "/",
    );
    w.settle();
    assert_eq!(
        w.title(),
        "0site.test/talkblob InvalidStateError SyntaxError SyntaxError open1news hi it is there \
         300 0 blob300 bytes4950 \u{e9} 2 over3001donetrue 3 over4001finetrue no over1006false 2 \
         over1006false"
    );
}

/// A worker does its work beside the page: with a script of its own, with others that it
/// takes in, with one that the page wrote, and as a module.
#[test]
fn a_page_has_work_done_beside_it() {
    let mut w = open(
        &[
            (
                "/",
                "",
                "<script>\
                 var log = [], show = function (x) { log.push(x); document.title = log.join(' ') };\
                 var a = new Worker('/w.js', { name: 'adds' });\
                 a.onmessage = function (e) { show(e.data.said || e.data);\
                   if (e.data == 'last') { a.terminate(); a.postMessage(9); two() } };\
                 a.postMessage([1, 2, 3]); a.postMessage(new Uint8Array([4, 5]));\
                 function two() {\
                   var u = URL.createObjectURL(new Blob([\"importScripts('http://site.test/lib.js');\
                     onmessage = e => { postMessage(twice(e.data)); close() }\"]));\
                   var b = new Worker(u); URL.revokeObjectURL(u); b.postMessage(21);\
                   b.addEventListener('message', function (e) { show(e.data); three() }) }\
                 function three() {\
                   var c = new Worker('/m.js', { type: 'module' });\
                   c.onmessage = function (e) { show(e.data); four() } }\
                 function four() {\
                   var d = new Worker('/bad.js');\
                   d.onerror = function (e) { show(e.message);\
                     var no = new Worker('/none');\
                     no.onerror = function (e) { show(e.constructor.name);\
                       try { new Worker('http://other.test/w.js') } catch (e) { show(e.name) } } } }\
                 </script>",
            ),
            (
                "/w.js",
                "Content-Type: text/javascript\r\n",
                "importScripts('/lib.js', 'more.js');\
                 let kinds = [typeof window, typeof document, typeof HTMLElement, \
                   typeof localStorage, typeof fetch, typeof setTimeout, name, more, \
                   self instanceof WorkerGlobalScope, String(self), location.pathname];\
                 postMessage({ said: kinds.join() });\
                 let n = 0;\
                 self.onmessage = e => { let sum = 0; for (let x of e.data) sum += x;\
                   postMessage(e.data.constructor.name + twice(sum)); if (++n == 2) postMessage('last') }",
            ),
            (
                "/lib.js",
                "Content-Type: text/javascript\r\n",
                "function twice(n) { return n * 2 }",
            ),
            (
                "/more.js",
                "Content-Type: text/javascript\r\n",
                "var more = twice(4)",
            ),
            (
                "/m.js",
                "Content-Type: text/javascript\r\n",
                "import { b } from './dep.js'; \
                 let r = await fetch('/data'); postMessage(b + await r.text() + typeof importScripts)",
            ),
            (
                "/dep.js",
                "Content-Type: text/javascript\r\n",
                "export let b = 'dep'",
            ),
            ("/data", "Content-Type: text/plain\r\n", "data"),
            (
                "/bad.js",
                "Content-Type: text/javascript\r\n",
                "setTimeout(() => { throw new TypeError('oh') }, 1)",
            ),
        ],
        "/",
    );
    w.settle();
    assert_eq!(
        w.title(),
        "undefined,undefined,undefined,undefined,function,function,adds,8,true,\
         [object DedicatedWorkerGlobalScope],/w.js Array12 Uint8Array18 last 42 depdatafunction \
         Uncaught TypeError: oh Event SecurityError"
    );
}

/// Sites make photos smaller before they send them, most of them beside the page. A photo is
/// larger than what fits in one message between two processes.
#[test]
fn a_photo_is_made_smaller_beside_the_page() {
    let mut w = open(
        &[
            (
                "/",
                "",
                "<script>const c = document.createElement('canvas'); c.width = 900; c.height = 700;\
                 const x = c.getContext('2d'), d = x.createImageData(900, 700);\
                 for (let i = 0; i < 90; i++) {\
                   x.fillStyle = `rgb(${i * 7 % 255} ${i * 31 % 255} ${i * 2})`;\
                   x.fillRect(i * 10, i * 5, 300, 200) }\
                 const w = new Worker('/w.js');\
                 w.onerror = e => document.title = e.message;\
                 c.toBlob(async photo => {\
                   const bits = await createImageBitmap(photo, { resizeWidth: 10 });\
                   w.onmessage = e => { const [small, back, much] = e.data;\
                     document.title = [small.type, small.size < photo.size,\
                       bits.width, back.width, back.height, back.data.length, much.length].join() };\
                   w.postMessage({ photo, bits, d }, [bits]) })</script>",
            ),
            (
                "/w.js",
                "Content-Type: text/javascript\r\n",
                "onmessage = async e => { const { photo, bits, d } = e.data;\
                   const all = await createImageBitmap(photo);\
                   const o = new OffscreenCanvas(120, 90), x = o.getContext('2d');\
                   x.drawImage(all, 0, 0, 120, 90); x.drawImage(bits, 0, 0);\
                   const small = await o.convertToBlob({ type: 'image/jpeg', quality: .7 });\
                   postMessage([small, x.getImageData(0, 0, all.width / 100, bits.height), \
                     new Uint8Array(3e6 + d.width)]) }",
            ),
        ],
        "/",
    );
    w.settle();
    assert_eq!(w.title(), "image/jpeg,true,0,9,8,288,3000900");
}

/// A pop-up that a script gives the keyboard keeps it while the page changes around it, Tab
/// goes on from there, and a press gives it to whatever is around that can have it.
#[test]
fn what_tab_does_not_stop_at_can_have_the_keyboard() {
    let mut w = open(
        &[(
            "/",
            "",
            "<!doctype html><style>body{margin:0;font-size:0} body *{display:block;width:200px;height:30px;box-sizing:border-box;margin:0} section{height:auto!important}</style>\
             <button id=a>a</button><b id=go>go</b>\
             <section id=pop tabindex=-1><i id=i><u id=u>text</u></i><button id=c>c</button><a href=#c id=l>x</a></section><button id=d>d</button>\
             <script>var said = [], n = 0;\
             for (const t of ['focusin', 'focusout']) document.addEventListener(t, e => said.push(t.slice(5) + ' ' + e.target.id));\
             go.onclick = () => { pop.focus(); document.body.append(document.createElement('input')); requestAnimationFrame(() => setTimeout(tell)) };\
             tell = () => document.title = said.splice(0) + '|' + document.activeElement.id;\
             onkeyup = tell; onclick = e => e.target.id == 'go' || tell();\
             u.onpointerdown = e => { said.push('down'); n++ || e.preventDefault() };\
             for (const t of ['mousedown', 'mouseup', 'pointerup']) u.addEventListener(t, () => said.push(t))\
             </script>",
        )],
        "/",
    );
    w.click(20, 45);
    assert_eq!(w.title(), "in pop|pop");
    w.press_and_let_go(Key::Tab);
    assert_eq!(w.title(), "out pop,in c|c");
    // The mouse is not heard of where the pointer was taken, but it is as it was otherwise.
    w.click(20, 75);
    assert_eq!(w.title(), "down,out c,in pop,pointerup|pop");
    w.click(20, 75);
    assert_eq!(w.title(), "down,mousedown,pointerup,mouseup|pop");
    w.press_and_let_go(Key::Tab);
    assert_eq!(w.title(), "out pop,in c|c");
    w.click(20, 135);
    assert_eq!(w.title(), "out c,in l|l", "a link too");
    w.click(20, 300);
    // It had led to the button.
    assert_eq!(w.title(), "out l,in c,out c|");
}

/// A drawer that is put away with `inert` is there to be looked at only, and what the
/// address names looks as the page wants it to.
#[test]
fn what_is_put_away_is_not_reached_and_what_the_address_names_is_shown() {
    const PAGE: Route = (
        "/",
        "",
        "<!doctype html><style>body { margin: 0; font: 10px/20px Ahem } button { height: 20px; display: block } \
         section { display: none } section:target { display: block; height: 40px }</style>\
         <div id=away inert><button id=in onclick='said(\"in\")'>in</button></div>\
         <button id=out onclick='said(\"out\")'>out</button>\
         <a id=l href='#two'>two</a><section id=one>1</section><section id=two>2</section>\
         <script>var all = []; function said(x) { all.push(x); document.title = all.join() }\
         const f = id => { const e = document.getElementById(id); e.focus(); \
           said(document.activeElement.id || 'none'); };\
         f('in'); f('out'); document.getElementById('out').blur();\
         const high = id => document.getElementById(id).offsetHeight;\
         const all2 = () => said([high('one'), high('two')].join('/'));\
         addEventListener('hashchange', () => requestAnimationFrame(all2));</script>",
    );
    let mut p = open(&[PAGE], "/");
    p.settle();
    assert_eq!(
        p.title(),
        "none,out",
        "a script cannot give it the keyboard"
    );
    p.click(5, 10);
    assert_eq!(p.title(), "none,out", "nor can it be pressed");
    p.click(5, 30);
    assert_eq!(p.title(), "none,out,out");
    p.click(5, 50);
    p.settle();
    assert_eq!(p.title(), "none,out,out,0/40");
}

#[test]
fn a_text_in_the_page_is_edited_by_keys_and_the_pointer() {
    let mut w = open(
        &[(
            "/",
            "",
            "<!doctype html><style>body{margin:0;font:20px/20px 'Noto Sans'}\
             div{width:150px}p{margin:0}</style><title></title>\
             <div id=x contenteditable><p>one two</p><p>three four five six seven</p></div>\
             <button>no</button><script>\
             let told = '';\
             const s = getSelection(), say = () => document.title =\
               `${x.innerHTML.replaceAll('<p>', '/').replaceAll('</p>', '').replaceAll('\\u00a0', '_')\
                 .replaceAll('&nbsp;', '_')} ${s}|${s.anchorOffset},${s.focusOffset} ${told}`;\
             document.addEventListener('selectionchange', say); x.addEventListener('input', say);\
             x.onfocus = () => { told += 'f'; say() }; x.onblur = () => { told += 'b'; say() };\
             </script>",
        )],
        "/",
    );
    let mods = |ctrl: bool, shift: bool| Modifiers {
        ctrl,
        shift,
        ..Modifiers::NONE
    };
    let press = |w: &mut Window, k: Key, m: Modifiers| {
        w.s.handle(&mut Mock, Event::Key(KeyEvent::with(k, m)));
        w.settle();
        w.title()
    };
    let mut all = Vec::new();
    let keys = |w: &mut Window, all: &mut Vec<String>, keys: &[(Key, bool, bool)]| {
        for (key, ctrl, shift) in keys {
            all.push(press(w, *key, mods(*ctrl, *shift)));
        }
    };
    let plain = |k: Key| (k, false, false);
    w.click(41, 10);
    all.push(w.title());
    w.write("X ");
    all.push(w.title());
    keys(
        &mut w,
        &mut all,
        &[
            plain(Key::Backspace),
            plain(Key::Backspace),
            // Down, and down the line that is broken in two.
            plain(Key::Down),
            plain(Key::Down),
            plain(Key::Home),
            plain(Key::Up),
            // The space at the end of a line stays behind.
            (Key::End, false, true),
            plain(Key::Right),
            (Key::Left, true, false),
            (Key::Left, true, true),
            // Two paragraphs are one, and two again.
            plain(Key::Home),
            plain(Key::Backspace),
            (Key::Char('z'), true, false),
            (Key::End, true, false),
            plain(Key::Enter),
        ],
    );
    w.write("8");
    all.push(w.title());
    // Twice is a word, and what is typed is there in its place.
    w.click(60, 10);
    w.click(60, 10);
    all.push(w.title());
    w.write("2");
    all.push(w.title());
    // Beside it nobody writes.
    w.click(10, 115);
    w.write("no");
    all.push(w.title());
    let want = [
        "/one two/three four five six seven |4,4 f",
        "/one X two/three four five six seven |6,6 f",
        "/one Xtwo/three four five six seven |5,5 f",
        "/one two/three four five six seven |4,4 f",
        "/one two/three four five six seven |4,4 f",
        "/one two/three four five six seven |21,21 f",
        "/one two/three four five six seven |16,16 f",
        "/one two/three four five six seven |0,0 f",
        "/one two/three four five six seven three four five|0,15 f",
        "/one two/three four five six seven |15,15 f",
        "/one two/three four five six seven |11,11 f",
        "/one two/three four five six seven four |11,6 f",
        "/one two/three four five six seven |0,0 f",
        "/one twothree four five six seven |7,7 f",
        "/one two/three four five six seven |0,0 f",
        "/one two/three four five six seven |25,25 f",
        "/one two/three four five six seven/<br> |0,0 f",
        "/one two/three four five six seven/8 |1,1 f",
        "/one two/three four five six seven/8 two|4,7 f",
        "/one 2/three four five six seven/8 |5,5 f",
        "/one 2/three four five six seven/8 |5,5 fb",
    ];
    assert_eq!(all, want);
}

/// What a page puts off to its next frame is done before the next key, however fast they come.
#[test]
fn a_frame_comes_between_two_keys() {
    let mut w = open(
        &[(
            "/",
            "",
            "<!doctype html><title></title><input id=i autofocus><script>\
             let told = '';\
             i.onkeydown = (e) => { told += e.key; document.title = told;\
               requestAnimationFrame(() => document.title = told += '.') }</script>",
        )],
        "/",
    );
    w.settle();
    for c in ['a', 'b', 'c'] {
        let key = KeyEvent::with(Key::Char(c), Modifiers::NONE);
        w.s.handle(&mut Mock, Event::Key(key));
    }
    w.settle();
    assert_eq!(w.title(), "a.b.c.");
}

/// A page that has something of the reader's to lose has them asked before they go, once they
/// have done something in it, and they go when they say so (ADR 090).
#[test]
fn the_reader_is_asked_before_they_leave_what_they_wrote() {
    let mut w = open(
        &[
            ("/", "", "<title>first</title>"),
            (
                "/form",
                "",
                "<!doctype html><title>form</title><style>body{margin:0}input{height:40px}</style>\
                 <input id=i><script>let told = '', minds = true;\
                 addEventListener('beforeunload', (e) => {\
                   document.title = told += 'x'; alert('no'); location = '/trap';\
                   if (minds) e.preventDefault() });\
                 i.oninput = () => { if (i.value == 'go') location = '/' };\
                 i.onkeyup = (e) => { if (e.key == 'q') onbeforeunload = null, minds = false }\
                 </script>",
            ),
            (
                "/old",
                "",
                "<title>old</title><input id=i autofocus><script>\
                 onbeforeunload = () => 'Do not go!'</script>",
            ),
            ("/trap", "", "<title>trap</title>"),
        ],
        "/",
    );
    let asks = |w: &Window| w.s.chrome().saying().said().map(|s| s.wanted.clone());
    let answer = |w: &mut Window, yes: bool| {
        assert_eq!(asks(w), Some(Wanted::Leave));
        std::thread::sleep(Duration::from_millis(520));
        if yes {
            w.key(Key::Tab);
            w.key(Key::Enter);
        } else {
            w.key(Key::Escape);
        }
        assert_eq!(asks(w), None);
    };
    // Nothing was done in it.
    w.go("/form");
    w.turn(AppRequest::Back);
    assert_eq!((asks(&w), w.title()), (None, "first".into()));
    w.turn(AppRequest::Forward);
    w.click(20, 20);
    w.write("a");
    for (what, title) in [
        (AppRequest::Back, "x"),
        (AppRequest::Reload, "xx"),
        (AppRequest::Navigate("http://site.test/old".into()), "xxx"),
        (AppRequest::CloseTab(w.s.tab_ids()[0]), "xxxx"),
    ] {
        w.turn(what);
        answer(&mut w, false);
        assert_eq!(w.title(), title);
    }
    // Going again is a yes, but not at the same moment.
    w.turn(AppRequest::Back);
    w.turn(AppRequest::Back);
    assert_eq!(asks(&w), Some(Wanted::Leave));
    std::thread::sleep(Duration::from_millis(520));
    w.turn(AppRequest::Back);
    assert_eq!((asks(&w), w.title()), (None, "first".into()));
    // What a page does by itself asks too, and a page may not mind after all.
    w.turn(AppRequest::Forward);
    w.key(Key::Backspace);
    w.write("go");
    answer(&mut w, true);
    assert_eq!(w.title(), "first");
    w.turn(AppRequest::Back);
    w.click(20, 20);
    w.write("q");
    w.turn(AppRequest::Reload);
    assert_eq!((asks(&w), w.title()), (None, "form".into()));

    // One that minds is not closed with the others.
    w.go("/old");
    w.write("a");
    for _ in 0..2 {
        w.turn(AppRequest::NewTab);
    }
    let last = w.s.tab_ids()[2];
    let act = TabAct::CloseOthers;
    w.turn(AppRequest::Tab { tab: last, act });
    assert_eq!((w.s.tab_ids().len(), w.title()), (2, "old".into()));
    answer(&mut w, false);
    w.turn(AppRequest::CloseTab(last));
    assert_eq!((w.s.tab_ids().len(), w.title()), (1, "old".into()));

    // The older way, in a tab behind, when the window closes.
    w.turn(AppRequest::NewTab);
    assert!(!w.s.closing(&mut Mock));
    w.settle();
    assert_eq!(w.title(), "old");
    answer(&mut w, false);
    assert!(!w.s.closing(&mut Mock));
    w.settle();
    assert!(!CLOSED.with(std::cell::Cell::get));
    answer(&mut w, true);
    assert!(CLOSED.with(std::cell::Cell::get));
    assert!(w.s.closing(&mut Mock));
}

/// What is scrolled smoothly is on its way for a while, and the reader can stop it.
#[test]
fn a_smooth_scroll_takes_its_time() {
    let mut w = open(
        &[(
            "/",
            "",
            "<!doctype html><title></title><style>body { margin: 0; height: 3000px }\
             html, #b { scroll-behavior: smooth } div { width: 100px; height: 50px; overflow: auto }\
             i { display: block; height: 900px } a { display: block; height: 50px }\
             #c { position: absolute; top: 1000px; margin: 0 }</style>\
             <div id=a><i></i></div><div id=b><i></i></div><a href='#c'>c</a>\
             <p id=c>c</p><script>\
             const all = new Map, ends = [];\
             const say = () => document.title = ends.join(' ');\
             for (const e of [a, b, document]) { \
               const at = () => e.scrollTop ?? scrollY; all.set(e, []);\
               e.onscroll = () => all.get(e).push(at());\
               e.onscrollend = () => { const l = all.get(e), up = l.every((v, i) => !i || v >= l[i - 1]);\
                 ends.push(`${e.id || 'page'}${at()}${l.length > 1 ? 'slowly' : ''}${up ? '' : '?'}`);\
                 all.set(e, []); say() } }\
             a.scrollTop = 40; ends.push(a.scrollTop); b.scrollTop = 300; ends.push(b.scrollTop);\
             a.onclick = () => a.scrollTo({ top: a.scrollTop > 400 ? 0 : 800, behavior: 'smooth' });\
             </script>",
        )],
        "/",
    );
    assert_eq!(w.title(), "40 0 a40 b300slowly");
    w.click(20, 110);
    assert!(w.title().ends_with(" page1000slowly"), "{}", w.title());
    w.key(Key::Home);
    w.click(20, 20);
    assert!(w.title().ends_with(" a800slowly"), "{}", w.title());
    // On its way back the reader turns the wheel.
    let v = w.s.view();
    for kind in [
        PointerKind::Down(Button::Primary),
        PointerKind::Up(Button::Primary),
    ] {
        let at = PointerEvent::new(v.x + 20, v.y + 20, kind);
        w.s.handle(&mut Mock, Event::Pointer(at));
    }
    w.s.handle(
        &mut Mock,
        Event::Wheel(WheelEvent::new(v.x + 20, v.y + 20, 0, 20)),
    );
    w.settle();
    let title = w.title();
    let last = title.rsplit(" a").next().unwrap();
    let last = last.split(|c: char| !c.is_ascii_digit()).next().unwrap();
    // How far it had got by then is the machine's; that it stopped there is what counts.
    assert!(last.parse::<i32>().is_ok_and(|n| n > 0), "{title}");
}

/// What a page says can be dragged is, and the page is told of each step (HTML, "Drag and
/// drop").
#[test]
fn a_card_is_dragged_to_another_list() {
    let mut w = open(
        &[(
            "/",
            "",
            "<!doctype html><title></title><style>body { margin: 0 }\
             div, p { width: 100px; height: 100px; margin: 0; background: #ddd }\
             b { display: block; height: 40px; background: #06c }\
             input { width: 100px; height: 40px }</style>\
             <div id=one><b id=card draggable=true>card</b></div><div id=two></div><p id=no></p>\
             <input id=i><script>\
             const told = [], say = () => document.title = told.join(' ').replaceAll('text/plain', 't');\
             const names = 'dragstart drag dragenter dragover dragleave drop dragend \
               pointerdown pointermove pointercancel pointerup mousemove mouseup click selectstart input';\
             for (const n of names.split(' ').filter(Boolean)) addEventListener(n, (e) => {\
               if (n == 'pointerdown') told.length = 0;\
               const t = e.dataTransfer, last = told.at(-1);\
               const now = (e.inputType ?? n) + (e.target.id ? '.' + e.target.id : '')\
                 + (t && n != 'drag' ? `:${t.types}:${t.getData('text')}:${t.dropEffect}` : '');\
               if (n != 'pointermove' && n != 'mousemove' && last != now && n != 'drag') told.push(now);\
               say() }, true);\
             card.ondragstart = (e) => { e.dataTransfer.setData('text/plain', 'it');\
               e.dataTransfer.effectAllowed = 'move' };\
             two.ondragover = (e) => { e.preventDefault(); e.dataTransfer.dropEffect = 'move' };\
             two.ondrop = (e) => { e.preventDefault(); two.append(card) };\
             no.ondragover = (e) => { e.preventDefault(); e.dataTransfer.dropEffect = 'copy' };\
             </script>",
        )],
        "/",
    );
    let v = w.s.view();
    let drag = |w: &mut Window, all: &[(i32, i32)], ends: bool| {
        w.s.handle(
            &mut Mock,
            Event::Pointer(PointerEvent::new(v.x + 1, v.y + 390, PointerKind::Move)),
        );
        let last = all.len() - 1;
        for (i, (x, y)) in all.iter().enumerate() {
            let mut kinds = vec![PointerKind::Move];
            if i == 0 {
                kinds.push(PointerKind::Down(Button::Primary));
            } else if i == last && ends {
                kinds.push(PointerKind::Up(Button::Primary));
            }
            for kind in kinds {
                let e = PointerEvent::new(v.x + x, v.y + y, kind);
                w.s.handle(&mut Mock, Event::Pointer(e));
            }
        }
        if ends {
            w.settle();
        }
    };
    // Not far enough is a press.
    drag(&mut w, &[(20, 20), (22, 20)], true);
    assert_eq!(
        w.title(),
        "pointerdown.card pointerup.card mouseup.card click.card"
    );
    let start = "pointerdown.card dragstart.card:::none pointercancel.card \
         dragenter.one:t::move dragover.one:t::move";
    // What says `copy` cannot have what may only be moved.
    drag(&mut w, &[(20, 20), (20, 60), (20, 250)], true);
    let next = "dragenter.no:t::move dragleave.one:t::move \
         dragover.no:t::move dragleave.no:t::none \
         dragend.card:t::none";
    assert_eq!(w.title(), format!("{start} {next}"));
    // Escape gives it back.
    drag(&mut w, &[(20, 20), (20, 60), (20, 150)], false);
    w.s.handle(&mut Mock, Event::Key(KeyEvent::new(Key::Escape)));
    let up = PointerEvent::new(v.x + 20, v.y + 150, PointerKind::Up(Button::Primary));
    w.s.handle(&mut Mock, Event::Pointer(up));
    w.settle();
    let next = "dragenter.two:t::move dragleave.one:t::move \
         dragover.two:t::move";
    let back = "dragleave.two:t::none dragend.card:t::none pointerup.two mouseup.two";
    assert_eq!(w.title(), format!("{start} {next} {back}"));
    drag(&mut w, &[(20, 20), (20, 60), (20, 150)], true);
    let put = "drop.two:t:it:move dragend.card:t::move";
    assert_eq!(w.title(), format!("{start} {next} {put}"));
    // It is there now, and a field takes the words of it without being told to.
    drag(&mut w, &[(20, 120), (20, 180), (20, 320)], true);
    let put = "drop.i:t:it:move insertFromDrop.i:t:it:none dragend.card:t::move";
    assert!(w.title().ends_with(put), "{}", w.title());
}

/// A menu that a script has show nothing shows nothing, until its options are others.
#[test]
fn a_menu_can_show_none_of_its_options() {
    let mut w = open(
        &[(
            "/",
            "",
            "<!doctype html><title></title><form id=f><select id=s name=s><option>a<option>b\
             </select></form><p id=p></p><script>\
             const told = [], say = () => told.push(s.selectedIndex + '/' + s.value + '/' +\
               s.selectedOptions.length + '/' + new URLSearchParams(new FormData(f)));\
             onload = () => {\
             say(); s.selectedIndex = -1; say(); p.textContent = 'x'; p.offsetTop; say();\
             s.value = 'b'; say(); s.value = 'zz'; say(); s.add(new Option('c')); say();\
             s.value = null; say(); f.reset(); say();\
             document.title = told.join(' ') }</script>",
        )],
        "/",
    );
    w.settle();
    assert_eq!(
        w.title(),
        "0/a/1/s=a -1//0/ -1//0/ 1/b/1/s=b -1//0/ 0/a/1/s=a -1//0/ 0/a/1/s=a"
    );
}

/// A page moves the ends of what is chosen itself, by letters, words and lines as they are
/// laid out: some editors delete that way.
#[test]
fn a_page_moves_what_is_chosen_by_letters_words_and_lines() {
    let mut w = open(
        &[(
            "/",
            "",
            "<!doctype html><style>body{margin:0;font:20px/20px 'Noto Sans'}\
             div{width:150px}p{margin:0}</style><title></title>\
             <div id=x contenteditable><p>one two</p><p>three four five six seven</p></div>\
             <p>out</p><script>\
             const s = getSelection(), told = [], [a, b] = x.children;\
             const go = (n, i, ...by) => { s.collapse(n.firstChild, i);\
               for (const m of by) s.modify(...m.split(' '));\
               told.push(`${s}|${s.focusOffset}`) };\
             onload = () => {\
             go(a, 3, 'extend backward character', 'extend left character');\
             go(a, 0, 'extend forward word');\
             go(b, 0, 'extend backward character');\
             go(a, 2, 'move forward line', 'extend forward lineboundary');\
             go(b, 8, 'extend backward lineboundary');\
             go(b, 0, 'move forward line', 'move backward character', 'extend forward word');\
             go(b, 2, 'extend forward documentboundary');\
             go(a, 1, 'extend sideways character', 'grow forward character', 'extend forward mile');\
             document.title = told.join(' ') }</script>",
        )],
        "/",
    );
    w.settle();
    assert_eq!(
        w.title(),
        "ne|1 one|3 |7 ee four five|15 three fo|0 six|19 ree four five six seven|25 |1"
    );
}

#[test]
fn an_empty_text_has_a_line_and_the_page_hears_before_a_field_changes() {
    let mut w = open(
        &[(
            "/",
            "",
            "<!doctype html><style>body{margin:0;font:20px/20px 'Noto Sans'}\
             div{width:240px}input{display:block;height:30px;width:200px}\
             #x:empty::before{content:'Say something'}</style><title></title>\
             <div id=y contenteditable></div><div id=x contenteditable></div><input id=f><script>\
             document.title = `${y.offsetHeight} ${x.offsetHeight}`;\
             let said = [];\
             for (const kind of ['beforeinput', 'input']) document.addEventListener(kind, e => {\
               said.push(`${kind[0]}:${e.target.id}:${e.inputType}:${e.data}`);\
               if (e.data == '7') e.preventDefault();\
               document.title = `${said.join(' ')} ${y.innerHTML},${x.innerHTML},${f.value}` })\
             </script>",
        )],
        "/",
    );
    assert_eq!(w.title(), "20 20");
    w.click(5, 10);
    w.write("a");
    assert_eq!(w.title(), "b:y:insertText:a i:y:insertText:a a,,");
    w.click(5, 30);
    w.write("b");
    w.click(5, 55);
    w.write("67");
    w.key(Key::Backspace);
    assert_eq!(
        w.title(),
        "b:y:insertText:a i:y:insertText:a b:x:insertText:b i:x:insertText:b \
         b:f:insertText:6 i:f:insertText:6 b:f:insertText:7 \
         b:f:deleteContentBackward:null i:f:deleteContentBackward:null a,b,"
    );
}

/// What the parser puts into a page is told to those who watch it, before the next script runs:
/// shops change offers this way before anybody has seen them.
#[test]
fn a_page_watches_itself_come_in() {
    let w = open(
        &[(
            "/",
            "",
            "<!doctype html><script>const seen = []; new MutationObserver((all) => { \
             for (const r of all) for (const n of r.addedNodes) { seen.push(n.nodeName); \
               if (n.id == 'price') n.textContent = '$5' } }) \
             .observe(document, { childList: true, subtree: true })</script><p id=price>$9</p>\
             <script>seen.push(price.textContent)</script><table>in front<tr><td>x</table>\
             <script>seen.push('state ' + document.readyState)</script><i></i><script>\
             addEventListener('DOMContentLoaded', () => document.title = seen.join(' '))</script><b></b>",
        )],
        "/",
    );
    assert_eq!(
        w.title(),
        "BODY P #text SCRIPT #text #text $5 TABLE #text TBODY TR TD #text SCRIPT #text state loading \
         I SCRIPT #text B"
    );
}

/// Below the last line of a page that is edited as a whole is still the text.
#[test]
fn a_press_below_the_text_of_a_whole_page_goes_to_its_end() {
    let mut w = open(
        &[(
            "/",
            "",
            "<!doctype html><title></title><style>body{margin:0}</style><body contenteditable>\
             <p>one</p><p>two</p><script>\
             document.addEventListener('mousedown', e => { if (e.target.tagName === 'HTML') document.body.focus() });\
             document.body.oninput = () => document.title = document.body.innerText.replace(/\\s+/g, ' ')</script>",
        )],
        "/",
    );
    w.click(200, 300);
    w.write("!");
    assert!(w.title().contains("one two!"), "{}", w.title());
}

/// A script ticks a box and writes in a field, and then puts them into the page, as React
/// does.
#[test]
fn what_a_control_holds_comes_into_the_page_with_it() {
    let w = open(
        &[(
            "/",
            "",
            "<!doctype html><title></title><style>i { color: rgb(1, 1, 1) }\
             :checked ~ i { color: rgb(2, 2, 2) } :placeholder-shown ~ i { color: rgb(3, 3, 3) }\
             </style><body><script>document.body.getBoundingClientRect(); const all = [];\
             const put = html => { const d = document.createElement('div');\
             d.innerHTML = html + '<i>x</i>'; const c = d.firstChild; return [d, c]; };\
             const color = d => all.push(getComputedStyle(d.lastChild).color.slice(4, 5));\
             let [d, c] = put('<input type=checkbox name=n>'); c.checked = true;\
             document.body.append(d); color(d);\
             const e = d.cloneNode(true); d.after(e); color(e);\
             [d, c] = put('<input placeholder=p>'); document.body.append(d); color(d); d.remove();\
             c.value = 'v'; document.body.append(d); color(d);\
             document.title = all.join()</script>",
        )],
        "/",
    );
    assert_eq!(w.title(), "2,2,3,1");
}

/// How much there is in a field, and how far it is scrolled: a field that grows with its
/// text goes by that.
#[test]
fn a_page_can_tell_how_much_text_is_in_a_field() {
    let mut w = open(
        &[(
            "/",
            "",
            "<!doctype html><title></title><style>body{margin:0}\
             textarea{height:40px;font:16px/20px sans-serif;border:0;padding:5px;box-sizing:border-box}\
             </style><textarea id=a>1\n2\n3\n4</textarea><textarea id=b>1</textarea>\
             <input id=c style='width:50px' value='longer than there is room for it'>\
             <select id=d multiple size=2><option>1<option>2<option>3<option>4</select><script>\
             const grow = () => { a.style.height = ''; a.style.height = a.scrollHeight + 'px';\
             document.title = a.offsetHeight }; a.oninput = grow;\
             const o = [a.scrollHeight, b.scrollHeight, c.scrollWidth > 100, d.scrollHeight > 50];\
             a.scrollTop = 999; c.scrollLeft = 20; d.scrollTop = 5; b.scrollTop = 9;\
             document.title = o.concat(a.scrollTop, c.scrollLeft, d.scrollTop, b.scrollTop).join()\
             </script>",
        )],
        "/",
    );
    assert_eq!(w.title(), "90,40,true,true,50,20,5,0");
    w.click(20, 20);
    w.key(Key::Enter);
    assert_eq!(w.title(), "110");
}

/// Signing in by way of somebody else hands over what it has behind a `#`, and what is put in a
/// frame is often told there what it is to be.
#[test]
fn what_is_behind_the_hash_goes_along_to_where_a_page_ends() {
    let mut p = open(
        &[
            ("/", "", "<title>x</title>"),
            ("/enter", "Location: /done#token=1\r\n", ""),
            ("/old", "Location: /done\r\n", ""),
            (
                "/done",
                "",
                "<script>document.title = location.hash + innerHeight * 0</script>",
            ),
            (
                "/around",
                "",
                "<iframe src='/old#key=2'></iframe><iframe src=/enter></iframe><script>\
             onload = () => document.title = Array.from(frames, f => f.document.title)</script>",
            ),
        ],
        "/",
    );
    p.go("/enter");
    assert_eq!(
        (p.title(), p.at()),
        ("#token=10".into(), "site.test/done#token=1".into())
    );
    p.go("/old#here");
    assert_eq!(
        (p.title(), p.at()),
        ("#here0".into(), "site.test/done#here".into())
    );
    p.go("/around");
    assert_eq!(p.title(), "#key=20,#token=10");
}
