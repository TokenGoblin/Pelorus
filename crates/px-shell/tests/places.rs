#![cfg(feature = "testing")]

//! Bookmarks and history: what the window remembers, what it offers while an address is
//! typed, and what is on the disk afterwards.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use px_page::Local;
use px_paint::raster::Canvas;
use px_shell::web::Net;
use px_shell::{Shell, Target};
use px_ui::PlatformConfig;
use px_ui::geom::{Rect, Size};
use px_ui::input::{
    AppRequest, Button, CursorShape, Event, Key, KeyEvent, Modifiers, PointerEvent, PointerKind,
};
use px_ui::places::PlacesTab;
use px_ui::platform::{PlatformError, PlatformWindow};
use px_ui::settings::Setting;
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

/// Every path is a page called after it, but for `/gone`.
fn serve() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { return };
            let mut buf = [0u8; 4096];
            let n = s.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let path = req.split(' ').nth(1).unwrap_or("/");
            if path == "/gone" {
                continue;
            }
            let body = format!("<title>Page {}</title>", path.trim_start_matches('/'));
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n",
                body.len()
            );
            let _ = s.write_all((head + &body).as_bytes());
        }
    });
    addr
}

struct Window {
    s: Shell,
    w: Mock,
}

fn window(addr: SocketAddr, profile: Option<&Path>) -> Window {
    let mut net = match profile {
        Some(p) => Net::default().with_profile(p.to_path_buf()),
        None => Net::default(),
    };
    net.connect_to = Some(addr);
    let s = Shell::new(
        Size::new(900, 600),
        PlatformConfig::desktop(),
        Theme::Light,
        &[Target::web("http://site.test/one")],
        net,
        Box::new(Local::default()),
    );
    let mut w = Window {
        s,
        w: Mock::default(),
    };
    w.settle();
    w
}

impl Window {
    fn settle(&mut self) {
        until(&mut self.s, &mut self.w, |s| !s.is_loading());
        self.s.frame();
    }

    fn go(&mut self, path: &str) {
        let url = format!("http://site.test{path}");
        self.s.apply(AppRequest::Navigate(url));
        self.settle();
    }

    fn key(&mut self, key: Key, ctrl: bool) {
        let mods = Modifiers {
            ctrl,
            ..Modifiers::NONE
        };
        self.s
            .handle(&mut self.w, Event::Key(KeyEvent::with(key, mods)));
        self.s.frame();
    }

    fn write(&mut self, text: &str) {
        self.s.handle(&mut self.w, Event::Text(text.into()));
        self.s.frame();
    }

    fn list(&self) -> Vec<String> {
        let list = &self.s.chrome().places().view().list;
        list.iter().map(|p| p.title.clone()).collect()
    }

    fn offers(&self) -> Vec<String> {
        let list = self.s.chrome().offers().list();
        list.iter().map(|p| p.title.clone()).collect()
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("px-places-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn history_is_the_windows_own_until_it_is_turned_on() {
    let (addr, dir) = (serve(), temp_dir("history"));
    let mut w = window(addr, Some(&dir));
    w.go("/two");
    w.go("/gone");
    w.s.apply(AppRequest::Back);
    w.settle();
    w.key(Key::Char('h'), true);
    // Not what failed, and going back is no new visit.
    assert_eq!(w.list(), ["Page two", "Page one"]);
    let about = &w.s.chrome().places().view().about;
    assert_eq!(about, px_brand::ui::HISTORY_PASSING);
    // Delete takes one out; Enter goes to the other.
    w.key(Key::Delete, false);
    assert_eq!(w.list(), ["Page one"]);
    w.key(Key::Enter, false);
    w.settle();
    assert_eq!(w.s.address_text(), "site.test/one");
    w.s.close();
    drop(w);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);

    let mut w = window(addr, Some(&dir));
    let set = |on| AppRequest::Set {
        setting: Setting::KeepHistory,
        on,
    };
    w.s.apply(set(true));
    w.go("/kept");
    w.s.close();
    drop(w);
    let mut w = window(addr, Some(&dir));
    w.key(Key::Char('h'), true);
    assert_eq!(w.list(), ["Page one", "Page kept"]);
    let file = dir.join(px_brand::CONFIG_DIR).join("history");
    assert!(file.exists());
    w.s.apply(AppRequest::ForgetHistory);
    assert!(w.list().is_empty());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "");
    w.go("/more");
    w.s.apply(set(false));
    assert!(!file.exists());
    w.s.apply(AppRequest::OpenPlaces(PlacesTab::History));
    assert!(w.list().is_empty(), "off empties the list too");
    w.s.close();
    assert!(!file.exists());
    drop(w);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_bookmark_is_kept_and_offered_while_an_address_is_typed() {
    let (addr, dir) = (serve(), temp_dir("bookmarks"));
    let mut w = window(addr, Some(&dir));
    w.key(Key::Char('d'), true);
    assert_eq!(w.list(), ["Page one"], "it is shown where it went");
    w.s.close();
    drop(w);

    let mut w = window(addr, Some(&dir));
    w.go("/other");
    w.key(Key::Char('l'), true);
    assert!(w.offers().is_empty(), "nothing before anything is typed");
    w.write("page");
    assert_eq!(w.offers(), ["Page one", "Page other"]);
    w.write(" oth");
    assert_eq!(w.offers(), ["Page other"]);
    // The arrow goes to it, and typing on is typing on.
    w.key(Key::Down, false);
    w.write("e");
    assert_eq!(w.s.chrome().offers().at(), None);
    w.key(Key::Escape, false);
    assert!(w.offers().is_empty());
    w.write("one");
    w.key(Key::Down, false);
    w.key(Key::Enter, false);
    w.settle();
    assert_eq!(w.s.address_text(), "site.test/one");
    assert!(w.offers().is_empty());
    // By the pointer.
    w.key(Key::Char('l'), true);
    w.write("other");
    let field = w.s.chrome().layout().field;
    let at = w.s.chrome().offers().layout(field).1[0].center();
    for kind in [
        PointerKind::Move,
        PointerKind::Down(Button::Primary),
        PointerKind::Up(Button::Primary),
    ] {
        w.s.handle(
            &mut w.w,
            Event::Pointer(PointerEvent::new(at.x, at.y, kind)),
        );
    }
    w.settle();
    assert_eq!(w.s.address_text(), "site.test/other");
    // The same key takes a bookmark away.
    w.go("/one");
    w.key(Key::Char('d'), true);
    assert!(w.list().is_empty());
    drop(w);
    std::fs::remove_dir_all(&dir).unwrap();
}
