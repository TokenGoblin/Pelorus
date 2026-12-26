#![cfg(feature = "testing")]

//! Bookmarks and history: what the window remembers, what it offers while an address is
//! typed, and what is on the disk afterwards.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use px_page::Local;
use px_paint::raster::Canvas;
use px_shell::shell::What;
use px_shell::web::Net;
use px_shell::{Shell, Target};
use px_ui::PlatformConfig;
use px_ui::downloads::DownloadState;
use px_ui::geom::{Rect, Size};
use px_ui::input::{
    AppRequest, Button, CursorShape, Event, Key, KeyEvent, Modifiers, PointerEvent, PointerKind,
};
use px_ui::picker::PickerAct;
use px_ui::places::{FootAct, Head, Past, PlacesTab};
use px_ui::platform::{PlatformError, PlatformWindow};
use px_ui::settings::Setting;
use px_ui::theme::Theme;

mod common;

#[derive(Default)]
struct Mock {
    redraws: usize,
    cursor: Option<CursorShape>,
    front: usize,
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
    fn window_action(&mut self, act: px_ui::input::WindowAction) {
        self.front += usize::from(act == px_ui::input::WindowAction::Front);
    }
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
    listen(|_| {})
}

/// The same, and `heard` is told of each path that is asked for.
fn listen(heard: impl Fn(&str) + Send + 'static) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { return };
            let mut buf = [0u8; 4096];
            let n = s.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let path = req.split(' ').nth(1).unwrap_or("/");
            heard(path);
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
    common::close(w.s, &dir);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);

    let mut w = window(addr, Some(&dir));
    let set = |on| AppRequest::Set {
        setting: Setting::KeepHistory,
        on,
    };
    w.s.apply(set(true));
    w.go("/kept");
    w.s.close();
    common::close(w.s, &dir);
    let mut w = window(addr, Some(&dir));
    w.key(Key::Char('h'), true);
    assert_eq!(w.list(), ["Page one", "Page kept"]);
    let file = dir.join(px_brand::CONFIG_DIR).join("history");
    assert!(file.exists());
    w.s.apply(AppRequest::ForgetHistory(Past::All));
    assert!(w.list().is_empty());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "");
    w.go("/more");
    w.s.apply(set(false));
    assert!(!file.exists());
    w.s.apply(AppRequest::OpenPlaces(PlacesTab::History));
    assert!(w.list().is_empty(), "off empties the list too");
    w.s.close();
    assert!(!file.exists());
    common::close(w.s, &dir);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_bookmark_is_kept_and_offered_while_an_address_is_typed() {
    let (addr, dir) = (serve(), temp_dir("bookmarks"));
    let mut w = window(addr, Some(&dir));
    w.key(Key::Char('d'), true);
    assert_eq!(w.list(), ["Page one"], "it is shown where it went");
    w.s.close();
    common::close(w.s, &dir);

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
    // It goes by the name that the reader gives it, in a folder too.
    w.key(Key::Char('d'), true);
    assert_eq!(w.list(), ["Page other", "Page one"]);
    w.s.handle(&mut w.w, Event::Key(KeyEvent::new(Key::F(2))));
    w.write("Another");
    w.key(Key::Tab, false);
    w.write("Read later");
    w.key(Key::Enter, false);
    assert_eq!(w.list(), ["Page one", "Another"]);
    let heads = w.s.chrome().places().view().heads.clone();
    assert_eq!(heads, [(1, Head::Folder("Read later".into()))]);
    let kept = std::fs::read_to_string(dir.join(px_brand::CONFIG_DIR).join("bookmarks")).unwrap();
    assert!(kept.contains("/other\tAnother\tRead later\n"), "{kept}");
    w.key(Key::Escape, false);
    w.key(Key::Char('d'), true);
    assert_eq!(w.list(), ["Page one"]);
    // The same key takes a bookmark away.
    w.go("/one");
    w.key(Key::Char('d'), true);
    assert!(w.list().is_empty());
    common::close(w.s, &dir);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn bookmarks_come_from_a_file_of_another_browser_and_go_to_one() {
    let (addr, dir, files) = (serve(), temp_dir("bring"), temp_dir("bring-files"));
    let page = "<!DOCTYPE NETSCAPE-Bookmark-file-1><DL><p>\n\
                <DT><H3>Shops</H3><DL><p>\n\
                <DT><A HREF=\"https://a.test/?x=1&amp;y=2\" ADD_DATE=\"1\">A &amp; B</A>\n\
                <DT><A HREF=\"http://site.test/one\">Mine already</A>\n\
                <DT><A HREF=\"javascript:void(0)\">A program</A>\n</DL></DL>";
    std::fs::write(files.join("old.html"), page).unwrap();
    std::fs::write(files.join("other.htm"), "<p>Nothing here").unwrap();
    std::fs::write(files.join("photo.png"), "").unwrap();
    let mut net = Net::default()
        .with_profile(dir.clone())
        .with_downloads(Some(files.clone()));
    net.connect_to = Some(addr);
    let mut w = window(addr, Some(&dir));
    w.s = Shell::new(
        Size::new(900, 600),
        PlatformConfig::desktop(),
        Theme::Light,
        &[Target::web("http://site.test/one")],
        net,
        Box::new(Local::default()),
    );
    w.settle();
    w.key(Key::Char('d'), true);
    let open = |s: &Shell| s.chrome().picker().is_open();
    let bring = |w: &mut Window, which: usize| {
        w.s.apply(AppRequest::ImportBookmarks);
        until(&mut w.s, &mut w.w, open);
        assert!(!w.s.chrome().places().is_open());
        let view = w.s.chrome().picker().view();
        assert_eq!(view.title, px_brand::ui::PICK_BOOKMARKS);
        assert_eq!(view.about, px_brand::ui::PICK_BOOKMARKS_ABOUT);
        let names: Vec<_> = view.list.iter().map(|i| i.name.clone()).collect();
        assert_eq!(names, ["old.html", "other.htm"]);
        w.s.apply(AppRequest::Files(PickerAct::Pick(vec![which])));
        until(&mut w.s, &mut w.w, |s| !open(s));
        w.s.chrome().places().view().clone()
    };
    let foot = |w: &Window| w.s.chrome().places().view().foot.clone();

    let view = bring(&mut w, 0);
    assert_eq!(w.list(), ["Page one", "A & B"], "what was here is on top");
    assert_eq!(view.about, px_brand::ui::brought(1, 1, 1));
    assert_eq!(foot(&w), [FootAct::Undo, FootAct::Export]);
    w.s.apply(AppRequest::UndoImport);
    assert_eq!(w.list(), ["Page one"]);
    assert_eq!(foot(&w), [FootAct::Import, FootAct::Export]);
    // It is of use once more, and what comes stays after something else is done.
    let _ = bring(&mut w, 0);
    let view = bring(&mut w, 1);
    assert_eq!(view.about, px_brand::ui::NOT_BOOKMARKS);
    assert_eq!(foot(&w), [FootAct::Undo, FootAct::Export]);
    w.s.apply(AppRequest::ForgetPlace {
        tab: PlacesTab::Bookmarks,
        url: "http://site.test/one".into(),
    });
    assert_eq!(foot(&w), [FootAct::Import, FootAct::Export]);
    let kept = std::fs::read_to_string(dir.join(px_brand::CONFIG_DIR).join("bookmarks")).unwrap();
    assert_eq!(kept, "https://a.test/?x=1&y=2\tA & B\tShops\n");

    // Another browser gets them as a page.
    w.s.apply(AppRequest::ExportBookmarks);
    until(&mut w.s, &mut w.w, |s| {
        s.downloads().first().map(|d| d.state) == Some(DownloadState::Saved)
    });
    let out = std::fs::read_to_string(files.join(px_brand::ui::BOOKMARKS_FILE)).unwrap();
    assert!(out.contains("<A HREF=\"https://a.test/?x=1&amp;y=2\">A &amp; B</A>"));

    // Who thinks better of it is back at the list.
    w.s.apply(AppRequest::ImportBookmarks);
    until(&mut w.s, &mut w.w, open);
    w.key(Key::Escape, false);
    assert!(!open(&w.s) && w.s.chrome().places().is_open());
    w.s.close();
    common::close(w.s, &dir);
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::remove_dir_all(&files).unwrap();
}

/// The browser started again opens in this window what it was started with (ADR 110).
#[test]
fn what_other_programs_open_comes_in_tabs_of_this_window() {
    use px_broker::links::{Links, pass_on};
    let place = format!("px-shell-places-{}", std::process::id());
    let mut w = window(serve(), None);
    let here = place.clone();
    w.s.hear_links(move || Links::open(&here, std::sync::Arc::new(|| {})).ok());
    w.s.lead();
    let given = [
        "http://site.test/two",
        "javascript:alert(1)",
        "http://site.test/three",
    ];
    assert!(pass_on(&place, &given.map(String::from)));
    let all = ["Page one", "Page two", "Page three"];
    until(&mut w.s, &mut w.w, |s| s.tab_titles() == all);
    w.settle();
    assert_eq!(w.s.address_text(), "site.test/three");
    assert_eq!(w.w.front, 1);
    // With nothing to open it is a new tab where no window can be opened.
    assert!(pass_on(&place, &[]));
    until(&mut w.s, &mut w.w, |s| s.tab_titles().len() == 4);
    assert_eq!(w.w.front, 2);
}

/// The tabs are there again, if that is wanted, and only the one in front asks for its page
/// (ADR 111).
#[test]
fn the_tabs_of_the_last_time_come_back_when_that_is_turned_on() {
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = std::sync::Arc::clone(&asked);
    let addr = listen(move |p| log.lock().unwrap().push(p.to_owned()));
    let dir = temp_dir("again");
    let set = |on| AppRequest::Set {
        setting: Setting::KeepTabs,
        on,
    };
    let file = dir.join(px_brand::CONFIG_DIR).join("tabs");
    let open = |w: &mut Window, path: &str| {
        w.s.open_tab(Target::web(&format!("http://site.test{path}")));
        w.settle();
    };

    // Off, as it is at first, nothing is written.
    let mut w = window(addr, Some(&dir));
    open(&mut w, "/two");
    w.s.close();
    common::close(w.s, &dir);
    assert!(!file.exists());

    let mut w = window(addr, Some(&dir));
    w.s.bring_tabs_back(true);
    assert_eq!(w.s.tab_titles(), ["Page one"]);
    w.s.apply(set(true));
    open(&mut w, "/two#here");
    open(&mut w, "/three");
    w.s.apply(AppRequest::NewTab);
    w.key(Key::Char('2'), true);
    w.s.close();
    common::close(w.s, &dir);
    assert!(file.exists());

    // Started by itself: what was there, and not the page of a new window.
    asked.lock().unwrap().clear();
    let mut w = window(addr, Some(&dir));
    asked.lock().unwrap().clear();
    w.s.bring_tabs_back(false);
    w.settle();
    let all = ["Page one", "Page two", "Page three"];
    assert_eq!(w.s.tab_titles(), all);
    until(&mut w.s, &mut w.w, |_| !asked.lock().unwrap().is_empty());
    w.settle();
    assert_eq!(w.s.address_text(), "site.test/two#here");
    assert_eq!(*asked.lock().unwrap(), ["/two"]);
    // The next loads once it is looked at.
    w.key(Key::Char('3'), true);
    until(&mut w.s, &mut w.w, |_| asked.lock().unwrap().len() == 2);
    w.settle();
    assert_eq!(*asked.lock().unwrap(), ["/two", "/three"]);
    assert_eq!(w.s.tab_titles(), all);
    w.s.close();
    common::close(w.s, &dir);

    // Started with an address: that is in front, after the others.
    let mut w = window(addr, Some(&dir));
    asked.lock().unwrap().clear();
    w.s.bring_tabs_back(true);
    w.settle();
    let more = ["Page one", "Page two", "Page three", "Page one"];
    assert_eq!(w.s.tab_titles(), more);
    assert_eq!(w.s.address_text(), "site.test/one");
    assert!(asked.lock().unwrap().is_empty());
    // Off deletes it at once, and it is not written again.
    w.s.apply(set(false));
    assert!(!file.exists());
    w.s.close();
    assert!(!file.exists());
    common::close(w.s, &dir);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_menu_has_a_page_that_says_what_is_kept() {
    let mut w = window(serve(), None);
    w.s.apply(px_ui::input::AppRequest::Privacy);
    w.settle();
    assert_eq!(w.s.tab_titles(), ["Page one", "Privacy"]);
    assert_eq!(w.s.address_text(), "privacy");
}

/// Where nothing is open an address is written at once, and one of ours says what the window
/// keeps (ADR 112).
#[test]
fn a_new_tab_waits_for_an_address() {
    let mut w = window(serve(), None);
    assert_eq!(w.s.address_text(), "site.test/one");
    w.key(Key::Char('t'), true);
    w.settle();
    assert_eq!(w.s.tab_titles(), ["Page one", "New tab"]);
    assert!(w.s.chrome().address().is_editing());
    assert_eq!(w.s.address_text(), "");
    // Left for another tab it is forgotten, and there again.
    w.write("half");
    w.key(Key::PageUp, true);
    assert!(!w.s.chrome().address().is_editing());
    w.key(Key::PageDown, true);
    assert_eq!(w.s.chrome().address().text(), "");
    // A press on the page, which has nothing to press, does no harm.
    w.key(Key::Escape, false);
    w.key(Key::Escape, false);
    assert!(!w.s.chrome().address().is_editing());
    let v = w.s.view();
    let at = PointerEvent::new(v.x + 50, v.y + 50, PointerKind::Down(Button::Primary));
    w.s.handle(&mut w.w, Event::Pointer(at));
    w.write("http://site.test/two");
    w.key(Key::Enter, false);
    w.settle();
    assert_eq!(w.s.tab_titles(), ["Page one", "Page two"]);
    assert!(!w.s.chrome().address().is_editing());

    // Another window that keeps nothing is for whoever has the browser to open.
    let asked = std::rc::Rc::new(std::cell::Cell::new(0));
    let counts = asked.clone();
    w.s.open_windows(move |opening| {
        assert!(matches!(opening.what, What::Private));
        counts.set(counts.get() + 1);
        true
    });
    w.s.handle(
        &mut w.w,
        Event::Key(KeyEvent::with(
            Key::Char('n'),
            Modifiers {
                ctrl: true,
                shift: true,
                ..Modifiers::NONE
            },
        )),
    );
    assert_eq!(asked.get(), 1);
}

/// Words are sent to nobody until the reader says who is to be asked, and to that one without
/// a question if they want it so (ADR 113).
#[test]
fn words_go_to_who_the_reader_picks() {
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = std::sync::Arc::clone(&asked);
    let addr = listen(move |p| log.lock().unwrap().push(p.to_owned()));
    let dir = temp_dir("search");
    let mut w = window(addr, Some(&dir));
    let search = |w: &mut Window, words: &str| {
        w.key(Key::Char('l'), true);
        w.write(words);
        w.key(Key::Enter, false);
        w.settle();
    };
    // The second of them.
    let pick = |w: &mut Window| {
        let v = w.s.view();
        for kind in [
            PointerKind::Down(Button::Primary),
            PointerKind::Up(Button::Primary),
        ] {
            let at = PointerEvent::new(v.x + v.w / 2 - 240, v.y + 324, kind);
            w.s.handle(&mut w.w, Event::Pointer(at));
        }
        w.settle();
    };
    let set = |w: &mut Window, on| {
        w.s.apply(AppRequest::Set {
            setting: Setting::SameSearch,
            on,
        });
        w.key(Key::Escape, false);
    };
    asked.lock().unwrap().clear();
    search(&mut w, "disc brakes");
    assert_eq!(w.s.tab_titles(), ["Search the web"]);
    assert_eq!(w.s.address_text(), "disc brakes");
    w.s.apply(AppRequest::Back);
    w.settle();
    assert_eq!(w.s.address_text(), "site.test/one");
    w.s.apply(AppRequest::Forward);
    w.settle();
    assert!(asked.lock().unwrap().is_empty());
    pick(&mut w);
    let brave = "search.brave.com/search?q=";
    assert_eq!(w.s.address_text(), format!("{brave}disc+brakes"));
    // Asked again, as nothing else was said.
    search(&mut w, "saddles");
    assert_eq!(w.s.tab_titles(), ["Search the web"]);

    set(&mut w, true);
    search(&mut w, "saddles");
    assert_eq!(w.s.tab_titles(), ["Search the web"]);
    pick(&mut w);
    search(&mut w, "bells");
    assert_eq!(w.s.address_text(), format!("{brave}bells"));
    w.s.close();
    common::close(w.s, &dir);
    let mut w = window(addr, Some(&dir));
    search(&mut w, "locks");
    assert_eq!(w.s.address_text(), format!("{brave}locks"));
    set(&mut w, false);
    search(&mut w, "pumps");
    assert_eq!(w.s.tab_titles(), ["Search the web"]);
    w.s.close();
    let text = std::fs::read_to_string(dir.join(px_brand::CONFIG_DIR).join("settings"));
    assert!(!text.unwrap_or_default().contains("brave"));
    let _ = std::fs::remove_dir_all(&dir);
}
