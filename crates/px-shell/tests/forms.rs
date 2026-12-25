#![cfg(feature = "testing")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

//! Filling in and sending forms in the window, with the pointer and the keyboard, against
//! a local server.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use px_net::fetch::FetchError;
use px_net::talk::{Here, Line, Wire};
use px_page::Local;
use px_page::forms::Filling;
use px_paint::raster::Canvas;
use px_shell::Shell;
use px_shell::web::Net;
use px_ui::PlatformConfig;
use px_ui::geom::{Rect, Size};
use px_ui::input::{
    AppRequest, Button, CursorShape, Event, Key, KeyEvent, Modifiers, PointerEvent, PointerKind,
    Preedit, ResizeEdge,
};
use px_ui::platform::{PlatformError, PlatformWindow};
use px_ui::saying::Wanted;
use px_ui::theme::Theme;

#[derive(Default)]
struct Mock {
    cursor: Option<CursorShape>,
    clipboard: String,
    asked: bool,
    ime: Vec<bool>,
    caret: Option<Rect>,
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
    fn set_ime_allowed(&mut self, on: bool) {
        self.ime.push(on);
    }
    fn set_ime_cursor_area(&mut self, r: Rect) {
        self.caret = Some(r);
    }
    fn clipboard_write(&mut self, t: &str) {
        self.clipboard = t.to_string();
    }
    fn clipboard_request_read(&mut self) {
        self.asked = true;
    }
    fn window_action(&mut self, _: px_ui::input::WindowAction) {}
    fn request_redraw(&mut self) {}
}

/// The site speaks as openly on an `https` address as on another: what is tried here is what
/// the window makes of the address. A name that begins with `old` is not there at an `https` one.
struct Bare(Here);

impl Wire for Bare {
    fn open(&self, name: Option<&str>, many: bool) -> Result<Box<dyn Line>, FetchError> {
        if name.is_some_and(|n| n.starts_with("old")) {
            let why = std::io::ErrorKind::ConnectionRefused;
            return Err(FetchError::Connect(why.into()));
        }
        self.0.open(None, many)
    }
}

/// Method, path, `Cookie` header and body of each request.
type Seen = Arc<Mutex<Vec<(String, String, String, String)>>>;

const STYLE: &str = "<!doctype html><meta charset=utf-8><style>body { margin: 0; font: 16px/20px 'Noto Sans' } \
     form { margin: 0 } input, select, button, textarea { display: block; position: absolute; \
       left: 10px; box-sizing: border-box; width: 200px; height: 30px; margin: 0 } \
     [type=checkbox], [type=radio] { width: 20px; height: 20px }</style>";

/// The pages of the site: a path to its title and the inside of its body.
fn page(path: &str) -> (&'static str, &'static str) {
    match path {
        "/login" => (
            "login",
            "<form action=/in method=post><input name=user style='top:10px'>\
             <input type=password name=pass required style='top:50px'>\
             <label style='position:absolute;top:90px;left:10px'><input type=checkbox name=stay \
               style='position:static;display:inline'> stay</label>\
             <button name=go value=1 style='top:130px'>Sign in</button></form>",
        ),
        "/many" => (
            "many",
            "<style>:checked { opacity: 0.5 }</style><form action=/got>\
             <select name=s style='top:10px'><option value=a>Apple<option value=b>Banana\
               <option value=c disabled>Cherry<option value=d>Damson</select>\
             <input type=radio name=r value=1 checked style='top:50px'>\
             <input type=radio name=r value=2 style='top:50px;left:50px'>\
             <input type=range name=v style='top:90px'>\
             <textarea name=t style='top:130px;height:80px'></textarea>\
             <select name=l size=3 style='top:220px;height:80px'><option>x<option>y<option>z</select>\
             <input type=number name=n value=5 maxlength=1 style='top:310px'>\
             <button style='top:350px'>Go</button><button type=reset style='top:390px'>Undo</button>\
             </form>",
        ),
        "/order" => (
            "order",
            "<form action=/ordered method=post><input name=what style='top:10px'></form>",
        ),
        "/far" => (
            "far",
            "<form action=http://bank.test/ordered method=post>\
             <input name=what style='top:10px'></form>\
             <form action=http://localhost/got><button style='top:50px'>here</button></form>",
        ),
        "/colour" => (
            "colour",
            "<input type=color name=c value=#0b8a5c style='top:10px;left:10px'>",
        ),
        "/dates" => (
            "dates",
            "<style>input{box-sizing:border-box;width:200px;height:30px}</style>\
             <form action=/got>\
             <input type=date name=d value=2026-12-24 max=2027-01-10 required style='top:10px'>\
             <input type=datetime-local name=t min=2026-12-24T14:00 value=2026-12-25T18:30 \
               style='top:50px'>\
             <input type=month name=m value=2026-05 style='top:90px'>\
             <input type=week name=w value=2026-W50 style='top:130px'>\
             <input type=time name=c value=09:59 max=10:00 style='top:170px'>\
             <input type=date name=e readonly value=2026-12-24 style='top:210px'>\
             </form>\
             <script>\
             let said = '';\
             for (const k of ['input', 'change'])\
               addEventListener(k, e => document.title = said += k[0] + e.target.name + ' ');\
             </script>",
        ),
        "/hints" => (
            "hints",
            "<style>input{box-sizing:border-box;width:200px;height:30px}</style>\
             <form action=/hinted><input name=q list=l style='top:10px'>\
             <input type=password name=s list=l style='top:50px'>\
             <button style='top:200px'>Go</button></form>\
             <datalist id=l><option value='mountain bike'><option>road bike\
             <option value=helmet>For the head<option disabled>bike off</datalist>\
             <script>\
             let said = '';\
             for (const k of ['input', 'change'])\
               addEventListener(k, e => document.title = said += k[0] + e.target.name + ' ');\
             addEventListener('input', e => {\
               if (e.target.value == 'wa') l.append(new Option('chain wax'));\
             });\
             </script>",
        ),
        "/adds" => (
            "adds",
            "<form id=f action=/added><input name=a value=1 style='top:10px'>\
             <input type=file name=p style='top:200px'></form>\
             <button onclick='f.submit()' style='top:50px'>Go</button>\
             <script>f.addEventListener('formdata', e => {\
               e.formData.append('b', 'two words');\
               e.formData.delete('p');\
               e.target.submit();\
             })</script>",
        ),
        "/focus" => (
            "focus",
            "<a href=/x>x</a><input name=q autofocus style='top:40px'>",
        ),
        "/grow" => (
            "grow",
            "<style>b{position:absolute;left:400px;width:40px;height:20px}</style>\
             <textarea style='top:10px;height:60px'>some words</textarea>\
             <div style='position:absolute;top:200px;left:10px;width:100px;height:50px;\
               overflow:hidden;resize:horizontal'></div>\
             <textarea style='top:300px;height:60px;resize:none'></textarea>\
             <b style='top:0;cursor:pointer'></b><b style='top:30px;cursor:not-allowed'></b>\
             <b style='top:60px;cursor:none'></b><b style='top:90px;cursor:zoom-in'></b>\
             <a href=/x style='position:absolute;top:120px;left:400px;cursor:default'>there</a>",
        ),
        "/home" => ("home", "welcome"),
        p if p.starts_with("/got") => ("got", "thanks <a href=/home>home</a>"),
        _ => ("other", "other"),
    }
}

fn site() -> (Shell, Mock, Seen, Local) {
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
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let long = head
                        .lines()
                        .find_map(|l| l.strip_prefix("Content-Length: "))
                        .map_or(0, |v| v.parse::<usize>().unwrap());
                    if body.len() >= long {
                        break (head.to_string(), body.to_string());
                    }
                }
                if n == 0 {
                    break (text, String::new());
                }
            };
            let mut words = head.split(' ');
            let method = words.next().unwrap_or("").to_string();
            let path = words.next().unwrap_or("/").to_string();
            let cookie = head
                .lines()
                .find_map(|l| l.strip_prefix("Cookie: "))
                .unwrap_or("")
                .to_string();
            log.lock()
                .unwrap()
                .push((method.clone(), path.clone(), cookie, body));
            let more = if path == "/in" {
                "303 See Other\r\nLocation: /home\r\nSet-Cookie: sid=7\r\n"
            } else {
                "200 OK\r\n"
            };
            let (title, inside) = page(&path);
            let html = format!("{STYLE}<title>{title}</title>{inside}");
            let _ = s.write_all(
                format!(
                    "HTTP/1.1 {more}Content-Type: text/html\r\nContent-Length: {}\r\n\
                     Connection: close\r\n\r\n{html}",
                    html.len()
                )
                .as_bytes(),
            );
        }
    });
    let mut net = Net::over(Arc::new(Bare(Here::default())));
    net.connect_to = Some(addr);
    let pages = Local::default();
    let shell = Shell::new(
        Size::new(900, 600),
        PlatformConfig::desktop(),
        Theme::Light,
        &[],
        net,
        Box::new(pages.clone()),
    );
    (shell, Mock::default(), seen, pages)
}

struct Window {
    s: Shell,
    w: Mock,
    seen: Seen,
    pages: Local,
}

fn open(path: &str) -> Window {
    let (s, w, seen, pages) = site();
    let mut me = Window { s, w, seen, pages };
    me.go(path);
    me
}

impl Window {
    fn go(&mut self, path: &str) {
        self.s
            .apply(AppRequest::Navigate(format!("http://site.test{path}")));
        self.settle();
    }

    fn settle(&mut self) {
        let until = std::time::Instant::now() + Duration::from_secs(20);
        while let Some(wait) = self.s.poll(&mut self.w) {
            assert!(std::time::Instant::now() < until, "a load never ended");
            std::thread::sleep(wait);
        }
        self.s.frame().unwrap();
    }

    fn pointer(&mut self, x: i32, y: i32, kind: PointerKind) {
        let v = self.s.view();
        self.s.handle(
            &mut self.w,
            Event::Pointer(PointerEvent::new(v.x + x, v.y + y, kind)),
        );
    }

    /// Press and let go at a point of the page.
    fn click(&mut self, x: i32, y: i32) {
        self.pointer(x, y, PointerKind::Move);
        self.pointer(x, y, PointerKind::Down(Button::Primary));
        self.pointer(x, y, PointerKind::Up(Button::Primary));
        self.s.frame().unwrap();
    }

    fn write(&mut self, text: &str) {
        for c in text.chars() {
            self.s
                .handle(&mut self.w, Event::Key(KeyEvent::new(Key::Char(c))));
            self.s.handle(&mut self.w, Event::Text(c.to_string()));
        }
    }

    fn key(&mut self, key: Key, how: &str) {
        let mods = Modifiers {
            ctrl: how.contains('c'),
            shift: how.contains('s'),
            alt: how.contains('a'),
            ..Modifiers::default()
        };
        self.s
            .handle(&mut self.w, Event::Key(KeyEvent::with(key, mods)));
    }

    /// What has been filled in on the page.
    fn filling<R>(&self, f: impl FnOnce(&Filling) -> R) -> R {
        let page = self.s.page().unwrap();
        self.pages.look(page, |v| f(v.filling().unwrap()))
    }

    fn value(&self, name: &str) -> String {
        let forms = self.filling(|f| f.forms().clone());
        forms
            .controls()
            .iter()
            .filter(|c| c.name == name)
            .find_map(|c| {
                Some(match c.chosen() {
                    Some(i) => c.choices[i].label.clone(),
                    None if matches!(c.kind, px_dom::form::Kind::Radio) => {
                        c.checked.then(|| c.value.clone())?
                    }
                    None => c.value.clone(),
                })
            })
            .unwrap_or_default()
    }

    fn title(&self) -> String {
        self.s.tab_titles()[self.s.active_tab()].clone()
    }

    fn last(&self) -> (String, String, String, String) {
        self.seen.lock().unwrap().last().unwrap().clone()
    }

    fn asked(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
}

#[test]
fn signing_in_with_the_pointer_and_the_keyboard() {
    let mut p = open("/login");
    p.click(20, 25);
    assert_eq!(p.w.cursor, Some(CursorShape::Text));
    assert_eq!(p.w.ime.last(), Some(&true));
    let first = p.w.caret.unwrap();
    p.write("me too");
    assert!(p.w.caret.unwrap().x > first.x + 20, "the caret moves along");
    assert_eq!((p.value("user"), p.s.scroll()), ("me too".into(), 0));
    p.key(Key::Tab, "");
    // Sending it now says what is missing, and sends nothing.
    p.key(Key::Enter, "");
    p.s.frame().unwrap();
    let note = p.filling(|f| f.note().unwrap().text.clone());
    assert_eq!((note.as_str(), p.asked()), ("Fill this in.", 1));
    p.write("s3cret");
    let last = p.w.ime.last();
    assert_eq!(last, Some(&false), "no input method hears a password");
    assert!(p.filling(|f| f.note().is_none()));
    // The words of a label tick its box.
    p.click(45, 100);
    p.click(60, 145);
    p.settle();
    assert_eq!(p.title(), "home");
    let sent = p.seen.lock().unwrap()[1].clone();
    assert_eq!((sent.0.as_str(), sent.1.as_str()), ("POST", "/in"));
    assert_eq!(sent.3, "user=me+too&pass=s3cret&stay=on&go=1");
    let then = p.last();
    assert_eq!(
        (then.0.as_str(), then.1.as_str(), then.2.as_str()),
        ("GET", "/home", "sid=7")
    );
    // Back is the form as it was left, without asking the site.
    let asked = p.asked();
    p.s.apply(AppRequest::Back);
    p.settle();
    assert_eq!(
        (p.title(), p.value("user")),
        ("login".into(), "me too".into())
    );
    assert_eq!(p.asked(), asked);
}

#[test]
fn a_password_does_not_leave_by_the_clipboard() {
    let mut p = open("/login");
    p.click(20, 25);
    p.write("me");
    p.key(Key::Char('a'), "c");
    p.key(Key::Char('c'), "c");
    assert_eq!(p.w.clipboard, "me");
    p.click(20, 65);
    p.write("secret");
    p.key(Key::Char('a'), "c");
    p.key(Key::Char('c'), "c");
    p.key(Key::Char('x'), "c");
    assert_eq!(p.w.clipboard, "me");
    assert_eq!(p.value("pass"), "secret");
    p.key(Key::Char('v'), "c");
    assert!(p.w.asked);
    p.s.handle(&mut p.w, Event::Clipboard("pasted\r\n".into()));
    assert_eq!(p.value("pass"), "pasted");
}

#[test]
fn text_is_selected_edited_and_composed() {
    let mut p = open("/login");
    p.click(20, 25);
    p.write("one two");
    // Over the whole of it with the pointer, and typed over.
    p.pointer(12, 25, PointerKind::Down(Button::Primary));
    p.pointer(190, 25, PointerKind::Move);
    p.pointer(190, 25, PointerKind::Up(Button::Primary));
    p.write("x");
    assert_eq!(p.value("user"), "x");
    p.key(Key::Char('z'), "c");
    assert_eq!(p.value("user"), "one two");
    p.key(Key::Home, "");
    p.key(Key::Delete, "c");
    assert_eq!(p.value("user"), "two");
    p.s.handle(
        &mut p.w,
        Event::Preedit(Some(Preedit { text: "ni".into() })),
    );
    p.s.frame().unwrap();
    assert_eq!(p.value("user"), "two", "not until it is done");
    p.s.handle(&mut p.w, Event::Preedit(None));
    p.s.handle(&mut p.w, Event::Text("\u{4f60}".into()));
    assert_eq!(p.value("user"), "\u{4f60}two");
    // Escape gives the keys back to the page, and the address bar takes them.
    p.key(Key::Escape, "");
    p.write("zz");
    assert_eq!(p.value("user"), "\u{4f60}two");
    assert_eq!(p.w.ime.last(), Some(&false));
}

#[test]
fn a_menu_opens_and_closes_and_is_chosen_from() {
    let mut p = open("/many");
    let menu = |p: &Window| p.filling(Filling::has_menu);
    p.click(50, 25);
    assert!(menu(&p));
    // Rows start under the control: 3 px on, 6 of padding, 26 each.
    p.click(50, 40 + 3 + 6 + 26 + 13);
    assert!(!menu(&p));
    assert_eq!(p.value("s"), "Banana");
    p.key(Key::Down, "");
    assert_eq!(p.value("s"), "Damson", "past the one that is disabled");
    p.key(Key::Char(' '), "");
    assert!(menu(&p));
    p.key(Key::Up, "");
    p.key(Key::Escape, "");
    assert_eq!((menu(&p), p.value("s").as_str()), (false, "Damson"));
    p.write("ap");
    assert_eq!(p.value("s"), "Apple");
    p.key(Key::Down, "a");
    p.click(600, 400);
    assert!(!menu(&p), "a press beside it closes it");
    p.click(50, 25);
    // One on the chrome too.
    p.pointer(300, -20, PointerKind::Down(Button::Primary));
    assert!(!menu(&p));
}

#[test]
fn a_page_has_its_say_in_what_a_form_sends() {
    // By script, and by the reader.
    for by_key in [false, true] {
        let mut p = open("/adds");
        let before = p.asked();
        if by_key {
            p.click(50, 20);
            p.key(Key::Enter, "");
        } else {
            p.click(20, 60);
        }
        p.settle();
        assert_eq!(p.asked(), before + 1, "once, though it says so again");
        assert_eq!(p.last().1, "/added?a=1&b=two+words");
    }
}

/// The middle of a day in the calendar of a field whose top is at `top`: a row and a
/// column of its grid.
fn day(top: i32, row: i32, column: i32) -> (i32, i32) {
    let grid = top + 30 + 3 + 8 + 32 + 22;
    (10 + 8 + column * 34 + 17, grid + row * 30 + 15)
}

#[test]
fn a_date_is_picked_from_a_calendar_or_typed() {
    let mut p = open("/dates");
    let open = |p: &Window| p.filling(Filling::has_menu);
    p.click(50, 25);
    assert!(open(&p));
    // December 2026 begins on a Tuesday, and its weeks here on a Sunday.
    let (x, y) = day(10, 2, 1);
    p.click(x, y);
    assert_eq!((open(&p), p.value("d").as_str()), (false, "2026-12-14"));

    // The month after, by its arrow. It is there up to the tenth only.
    p.click(50, 25);
    p.click(10 + 8 + 34 * 7 - 17, 40 + 3 + 8 + 16);
    let (x, y) = day(10, 2, 1);
    p.click(x, y);
    assert!(open(&p), "the eleventh is not to be had");
    let (x, y) = day(10, 1, 6);
    p.click(x, y);
    assert_eq!((open(&p), p.value("d").as_str()), (false, "2027-01-09"));

    // With the keyboard.
    p.key(Key::Down, "a");
    p.key(Key::Up, "");
    p.key(Key::Left, "");
    p.key(Key::PageUp, "");
    p.key(Key::Enter, "");
    assert_eq!((open(&p), p.value("d").as_str()), (false, "2026-12-01"));
    p.key(Key::Up, "");
    assert_eq!(p.value("d"), "2026-12-02", "a day on, with it closed");
    p.key(Key::F(4), "");
    p.key(Key::Escape, "");
    assert_eq!((open(&p), p.value("d").as_str()), (false, "2026-12-02"));

    // Typing closes it and goes into the field.
    p.key(Key::Char('a'), "c");
    p.key(Key::Down, "a");
    assert!(open(&p));
    p.write("2026-12-31");
    assert_eq!((open(&p), p.value("d").as_str()), (false, "2026-12-31"));

    // One press beside it is enough for whatever is there.
    p.click(50, 25);
    p.click(50, 25);
    assert!(!open(&p), "a press on its own field closes it");
    p.click(50, 25);
    p.click(400, 500);
    assert!(!open(&p));
}

#[test]
fn a_colour_is_picked_from_a_sheet_or_typed() {
    let mut p = open("/colour");
    let open = |p: &Window| p.filling(Filling::has_menu);
    p.click(20, 20);
    assert!(open(&p));
    // The fifth row of twelve has the hues as they are, and red is first.
    let top = 10 + 27 + 3 + 8 + 32;
    p.click(10 + 8 + 5 + 9, top + 4 * 25 + 12);
    assert_eq!((open(&p), p.value("c").as_str()), (false, "#ff0000"));

    // With the keyboard: the next hue, a shade darker.
    p.key(Key::Down, "");
    p.key(Key::Right, "");
    p.key(Key::Down, "");
    p.key(Key::Enter, "");
    assert_eq!((open(&p), p.value("c").as_str()), (false, "#c16100"));

    // Digits take the place of those that are there, and the sheet stays to show them.
    p.key(Key::Char(' '), "");
    p.write("x12aBcd77");
    assert!(open(&p));
    p.key(Key::Enter, "");
    assert_eq!((open(&p), p.value("c").as_str()), (false, "#12abcd"));
}

#[test]
fn a_time_a_month_and_a_week_are_picked_too() {
    let mut p = open("/dates");
    let open = |p: &Window| p.filling(Filling::has_menu);
    p.click(50, 65);
    let (x, y) = day(50, 3, 4);
    p.click(x, y);
    assert_eq!(p.value("t"), "2026-12-24T18:30", "at the time it had");
    p.write("09:15");
    assert_eq!(
        p.value("t"),
        "2026-12-24T09:15",
        "which is ready to be typed over"
    );

    // From the title to the year, from March to its days.
    p.click(50, 65);
    p.click(100, 80 + 3 + 8 + 16);
    p.click(250, 80 + 3 + 8 + 16);
    let (w, h) = (34 * 7 / 3, (22 + 30 * 6) / 4);
    p.click(10 + 8 + w * 2 + 20, 80 + 3 + 8 + 32 + h / 2);
    let (x, y) = day(50, 1, 0);
    p.click(x, y);
    assert_eq!(p.value("t"), "2027-03-07T09:15");

    p.click(50, 105);
    p.click(10 + 8 + 20, 120 + 3 + 8 + 32 + h * 3 + h / 2);
    assert_eq!(p.value("m"), "2026-10");

    // Any day of a week, which begins on a Monday.
    p.click(50, 145);
    let (x, y) = day(130, 3, 6);
    p.click(x, y);
    assert_eq!(p.value("w"), "2026-W52");
    // What need not be there can be taken out again.
    p.click(50, 145);
    p.click(100, 160 + 3 + 8 + 32 + 22 + 180 + 16);
    assert_eq!((open(&p), p.value("w").as_str()), (false, ""));

    p.click(50, 185);
    assert!(!open(&p), "a time is typed");
    p.key(Key::Up, "");
    p.key(Key::Up, "");
    assert_eq!(
        p.value("c"),
        "10:00",
        "or stepped up to the most there may be"
    );
    p.click(50, 225);
    assert!(!open(&p), "it is there to be read");

    p.settle();
    assert!(p.title().contains("it ct"), "{}", p.title());
}

#[test]
fn every_kind_of_control_is_filled_in_and_sent() {
    let mut p = open("/many");
    p.click(60, 60);
    assert_eq!(p.value("r"), "2");
    p.key(Key::Left, "");
    assert_eq!(p.value("r"), "1");
    p.click(203, 105);
    assert_eq!(p.value("v"), "100");
    p.key(Key::Home, "");
    p.key(Key::Right, "");
    assert_eq!(p.value("v"), "1");
    p.click(20, 150);
    p.write("ab");
    p.key(Key::Enter, "");
    p.write("cde");
    p.key(Key::Up, "");
    p.write("X");
    p.key(Key::Down, "");
    p.key(Key::Home, "");
    p.write("Y");
    assert_eq!(p.value("t"), "abX\nYcde");
    p.click(50, 260);
    assert_eq!(p.value("l"), "z");
    p.click(20, 325);
    p.key(Key::Up, "");
    p.write("7a");
    assert_eq!(p.value("n"), "67", "letters are not numbers");
    let asked = p.asked();
    p.click(50, 405);
    assert_eq!(
        (p.value("n"), p.value("t"), p.value("v")),
        ("5".into(), String::new(), "50".into()),
        "undone"
    );
    p.click(50, 365);
    p.settle();
    assert_eq!(p.asked(), asked + 1);
    assert_eq!(p.last().1, "/got?s=a&r=1&v=50&t=&n=5");
    assert_eq!(p.title(), "got");
}

/// How many times a form was sent.
fn posts(p: &Window) -> usize {
    let seen = p.seen.lock().unwrap();
    seen.iter().filter(|r| r.0 == "POST").count()
}

fn reload(p: &mut Window) {
    p.s.apply(AppRequest::Reload);
    p.settle();
}

#[test]
fn the_answer_to_a_form_is_not_asked_for_again_by_itself() {
    let mut p = open("/order");
    p.click(20, 25);
    p.write("tea");
    p.key(Key::Enter, "");
    // Again, before the first has been answered.
    p.key(Key::Enter, "");
    p.settle();
    assert_eq!((p.title().as_str(), posts(&p)), ("other", 1));
    assert_eq!(p.last().3, "what=tea");
    reload(&mut p);
    let words = p.s.words().map(str::to_string);
    assert!(words.is_some_and(|w| w.contains("send the form again")));
    assert_eq!(posts(&p), 1);
    reload(&mut p);
    assert_eq!(posts(&p), 2, "asked twice, it is sent again");
    // Away and back is the page as it was.
    p.go("/home");
    p.s.apply(AppRequest::Back);
    p.settle();
    assert_eq!((p.title().as_str(), posts(&p)), ("other", 2));
    // Too long ago to have been kept, there is only something to say.
    for i in 0..7 {
        p.go(&format!("/got{i}"));
    }
    for _ in 0..7 {
        p.s.apply(AppRequest::Back);
        p.settle();
    }
    assert_eq!(posts(&p), 2);
    let title = p.title();
    assert_ne!(title, "other");
    reload(&mut p);
    assert_eq!((p.title().as_str(), posts(&p)), ("other", 3));
}

#[test]
fn a_form_that_leads_on_to_a_page_is_done_with() {
    let mut p = open("/login");
    p.click(20, 65);
    p.write("pw");
    p.key(Key::Enter, "");
    p.settle();
    assert_eq!((p.title().as_str(), posts(&p)), ("home", 1));
    let asked = p.asked();
    reload(&mut p);
    assert_eq!((p.asked(), posts(&p)), (asked + 1, 1));
}

#[test]
fn a_page_can_start_with_the_keyboard_in_a_field() {
    let mut p = open("/focus");
    p.write("hello");
    assert_eq!(p.value("q"), "hello");
    // Tab goes on past the last, and round to the link before it.
    p.key(Key::Tab, "s");
    p.key(Key::Enter, "");
    p.settle();
    assert_eq!(p.last().1, "/x");
    p.key(Key::Char('l'), "c");
    p.write("site");
    assert_eq!(p.title(), "other");
}

/// The pointer looks as the page says, but it is always there (ADR 055), and a field is made
/// larger by its corner.
#[test]
fn the_pointer_says_what_is_under_it_and_a_field_grows_by_its_corner() {
    let mut p = open("/grow");
    let at = |p: &mut Window, x, y| {
        p.pointer(x, y, PointerKind::Move);
        p.s.frame().unwrap();
        p.w.cursor.unwrap()
    };
    for (y, want) in [
        (5, CursorShape::Pointer),
        (35, CursorShape::Forbidden),
        (65, CursorShape::Default),
        (95, CursorShape::Pointer),
        (128, CursorShape::Default),
    ] {
        assert_eq!(at(&mut p, 410, y), want, "{y}");
    }
    let both = CursorShape::Resize(ResizeEdge::SouthEast);
    assert_eq!(at(&mut p, 100, 30), CursorShape::Text);
    assert_eq!(at(&mut p, 205, 65), both);
    p.pointer(205, 65, PointerKind::Down(Button::Primary));
    assert_eq!(at(&mut p, 255, 95), both);
    p.pointer(255, 95, PointerKind::Up(Button::Primary));
    // It is 250 by 90 now, and its corner is there.
    assert_eq!(at(&mut p, 205, 65), CursorShape::Text);
    assert_eq!(at(&mut p, 257, 97), both);
    assert_ne!(at(&mut p, 265, 97), both);
    // Wider and no higher.
    let across = CursorShape::Resize(ResizeEdge::East);
    assert_eq!(at(&mut p, 105, 245), across);
    p.pointer(105, 245, PointerKind::Down(Button::Primary));
    at(&mut p, 155, 295);
    p.pointer(155, 295, PointerKind::Up(Button::Primary));
    assert_eq!(at(&mut p, 155, 245), across);
    assert_eq!(at(&mut p, 155, 290), CursorShape::Default);
    // Not one that the page says is as large as it is.
    assert_ne!(at(&mut p, 205, 355), both);
}

#[test]
fn a_field_shows_what_its_page_suggests_for_what_is_typed() {
    let mut p = open("/hints");
    let open = |p: &Window| p.filling(Filling::has_menu);
    // A row of what is suggested under the field at the top.
    let row = |i: i32| (60, 40 + 3 + 6 + i * 26 + 13);
    p.click(50, 25);
    assert!(open(&p));
    p.write("bIk");
    assert!(open(&p), "typing goes on, and it with it");
    let (x, y) = row(1);
    p.click(x, y);
    assert_eq!((open(&p), p.value("q").as_str()), (false, "road bike"));

    // None is marked until an arrow says so: Enter alone sends what is typed.
    p.key(Key::Char('a'), "c");
    p.write("hel");
    p.key(Key::Down, "");
    p.key(Key::Enter, "");
    assert_eq!((open(&p), p.value("q").as_str()), (false, "helmet"));
    assert_eq!(p.asked(), 1, "it is only taken");

    // What none goes with shows none, and what it says of one counts too.
    p.key(Key::Char('a'), "c");
    p.write("zz");
    assert!(!open(&p));
    p.key(Key::Char('a'), "c");
    p.write("for the head");
    assert!(open(&p));
    p.key(Key::Escape, "");
    assert_eq!((open(&p), p.value("q").as_str()), (false, "for the head"));

    // The page may have to look for them first.
    p.key(Key::Char('a'), "c");
    p.write("wa");
    p.settle();
    assert!(open(&p));
    let (x, y) = row(0);
    p.click(x, y);
    assert_eq!((open(&p), p.value("q").as_str()), (false, "chain wax"));

    // Nothing is suggested for a password, and a press beside it is enough.
    p.key(Key::Char('a'), "c");
    p.write("h");
    p.click(400, 500);
    assert!(!open(&p));
    p.click(50, 25);
    p.click(50, 25);
    assert!(!open(&p), "a press on its own field closes it");
    p.click(90, 25);
    assert!(open(&p));
    p.click(500, 65);
    assert!(!open(&p));
    p.click(50, 65);
    assert!(!open(&p));

    p.click(50, 25);
    p.key(Key::Char('a'), "c");
    p.write("hel");
    p.key(Key::Enter, "");
    p.settle();
    assert_eq!(p.last().1, "/hinted?q=hel&s=");
}

/// What a page that came encrypted would send as plain text waits for the reader, who is told
/// where it would go. Doing nothing sends nothing (ADR 104).
#[test]
fn a_form_is_not_sent_unencrypted_without_asking() {
    let mut p = open("/login");
    let asked = |p: &Window| {
        let said = p.s.chrome().saying().said()?;
        assert_eq!(said.wanted, Wanted::Plain);
        assert!(said.text.contains(" bank.test "), "{}", said.text);
        Some(said.site.clone())
    };
    let note = |p: &Window| p.s.chrome().address().display().note.clone();
    let fill = |p: &mut Window, text: &str| {
        p.click(50, 25);
        p.write(text);
        p.key(Key::Enter, "");
        p.settle();
    };
    assert_eq!(note(&p), "Not encrypted");
    let go = |p: &mut Window, url: &str| {
        p.s.apply(AppRequest::Navigate(url.into()));
        p.settle();
    };
    go(&mut p, "https://site.test/far");
    assert_eq!((note(&p), p.title()), (String::new(), "far".into()));

    // No is the way out, and what was written is still there.
    fill(&mut p, "secret");
    assert_eq!(asked(&p).as_deref(), Some("site.test"));
    assert_eq!(p.last().1, "/far");
    std::thread::sleep(Duration::from_millis(520));
    p.key(Key::Escape, "");
    p.settle();
    assert_eq!((asked(&p), p.last().1.as_str()), (None, "/far"));
    assert_eq!(
        (p.value("what").as_str(), p.title()),
        ("secret", "far".into())
    );

    // It is asked of each, and gone with its page.
    fill(&mut p, "");
    assert!(asked(&p).is_some());
    go(&mut p, "https://site.test/far");
    assert_eq!(asked(&p), None);

    // This computer is not on the way anywhere.
    p.click(50, 65);
    p.settle();
    assert_eq!((asked(&p), p.last().1.as_str()), (None, "/got?"));

    go(&mut p, "https://site.test/far");
    fill(&mut p, "secret");
    std::thread::sleep(Duration::from_millis(520));
    p.key(Key::Tab, "");
    p.key(Key::Enter, "");
    p.settle();
    assert_eq!(asked(&p), None);
    let (how, path, _, body) = p.last();
    assert_eq!(
        (how.as_str(), path.as_str(), body.as_str()),
        ("POST", "/ordered", "what=secret")
    );
    assert_eq!(note(&p), "Not encrypted");

    // From a page that says it is not encrypted, nothing more is said.
    p.go("/far");
    fill(&mut p, "x");
    assert_eq!((asked(&p), p.last().3.as_str()), (None, "what=x"));
}

/// A site that is not there over `https` may be there without. The page that says so has a link,
/// and what that costs: nobody is taken there by themselves (ADR 105).
#[test]
fn a_site_that_only_speaks_openly_is_a_link_away() {
    let mut p = open("/login");
    let go = |p: &mut Window, url: &str| {
        p.s.apply(AppRequest::Navigate(url.into()));
        p.settle();
    };
    let shown = |p: &Window| p.s.chrome().address().display().clone();
    go(&mut p, "old.shop/many?a=b");
    // The line was cut before anything was asked for.
    let asked = |p: &Window| p.seen.lock().unwrap().iter().any(|s| s.1.contains("many"));
    assert!(!asked(&p));
    assert_eq!(
        (shown(&p).note.as_str(), p.title().as_str()),
        ("", "This page did not load")
    );
    p.key(Key::Tab, "");
    p.key(Key::Enter, "");
    p.settle();
    assert_eq!(p.last().1, "/many?a=b");
    assert_eq!(shown(&p).note, "Not encrypted");
    assert_eq!(shown(&p).edit_text, "http://old.shop/many?a=b");
}
