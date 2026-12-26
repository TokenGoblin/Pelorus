#![cfg(feature = "testing")]

//! Files: what is saved and not shown, how it is told, and what is left on the disk.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use px_page::Local;
use px_paint::raster::Canvas;
use px_shell::web::Net;
use px_shell::{Shell, Target};
use px_ui::PlatformConfig;
use px_ui::downloads::DownloadState;
use px_ui::geom::{Rect, Size};
use px_ui::input::{
    AppRequest, Button, CursorShape, Event, Key, KeyEvent, Modifiers, PointerEvent, PointerKind,
};
use px_ui::platform::{PlatformError, PlatformWindow};
use px_ui::saying::Wanted;
use px_ui::theme::Theme;

#[derive(Default)]
struct Mock {
    redraws: usize,
    closes: usize,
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
    fn window_action(&mut self, a: px_ui::input::WindowAction) {
        self.closes += usize::from(a == px_ui::input::WindowAction::Close);
    }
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

/// Paths that are not answered until they are let go.
#[derive(Default)]
struct Gate {
    held: Mutex<Vec<&'static str>>,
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

/// What each path answers with: header lines, and the body in two halves. The second
/// waits for `PATH-end`.
fn answer(path: &str) -> (&'static str, &'static [u8], &'static [u8]) {
    match path {
        "/a" => (
            "200 OK\r\nContent-Type: text/html",
            b"<title>A</title><body style='margin:0'><p style='margin:0'>\
              <a href='/file.zip'>a file a file</a>",
            b"",
        ),
        "/made" => (
            "200 OK\r\nContent-Type: text/html",
            b"<title>made</title><body style='margin:0'>\
              <div id=go style='height:40px'>Download the invoice</div>\
              <a style='display:block;height:40px' download=list.json href='/data'>list</a>\
              <a style='display:block;height:40px' download='../run.exe' \
                 href='data:text/plain,hi%20you'>run</a><script>\
              const save = n => { const a = document.createElement('a');\
                a.href = URL.createObjectURL(new Blob(['id,', 'sum\\n'], {type: 'text/csv'}));\
                a.download = n; a.click(); URL.revokeObjectURL(a.href); };\
              save('nobody pressed.csv');\
              document.getElementById('go').onclick = () => { save('bill.csv'); save('more.csv') };\
              </script>",
            b"",
        ),
        // Three sheets for as long as it is printed.
        "/label" => (
            "200 OK\r\nContent-Type: text/html",
            b"<title>Return label</title><style>@page { size: 4in 6in; margin: 0 }\
              @media screen { .sheet { display: none } } .sheet { break-after: page }</style>\
              <body style='margin:0'><div id=go style='height:40px'>Print the label</div><script>\
              const heard = []; onbeforeprint = onafterprint = e => heard.push(e.type);\
              document.getElementById('go').onclick = () => { const was = document.body.innerHTML;\
                document.body.innerHTML = '<p class=sheet>1</p>'.repeat(3) + '<p>4</p>'; print();\
                document.body.innerHTML = was; document.title = heard.join(' '); };\
              </script>",
            b"",
        ),
        "/eager" => (
            "200 OK\r\nContent-Type: text/html",
            b"<title>eager</title><body style='margin:0'><p>I print myself<script>\
              onload = () => { print(); print() }</script>",
            b"",
        ),
        // As scripts do that print a part of a page: in a frame that nobody sees.
        "/part" => (
            "200 OK\r\nContent-Type: text/html",
            b"<title>part</title><body style='margin:0'>\
              <div id=go style='height:40px'>Print the bill</div>\
              <iframe src='//other.test/eager' style='height:40px'></iframe><script>\
              document.getElementById('go').onclick = () => {\
                const f = document.createElement('iframe'); f.style.display = 'none';\
                f.srcdoc = '<title>The bill</title><p>$12'; document.body.append(f);\
                f.onload = () => f.contentWindow.print() };</script>",
            b"",
        ),
        "/menu" => (
            "200 OK\r\nContent-Type: text/html",
            b"<title>menu</title><body style='margin:0'>\
              <a style='display:block;height:40px' download href='//other.test/data'>data</a>\
              <a style='display:block' href='/a'><img src=/none \
                srcset='//other.test/dot.svg 40w' sizes=40px></a>",
            b"",
        ),
        "/file.zip" => (
            "200 OK\r\nContent-Type: application/zip",
            b"first",
            b"other",
        ),
        "/get" => (
            "200 OK\r\nContent-Type: text/html\r\n\
             Content-Disposition: attachment; filename=\"../../Set\u{202e}up.exe\"",
            b"MZ",
            b"",
        ),
        "/cut.bin" => (
            "200 OK\r\nContent-Type: application/octet-stream",
            b"half",
            b"",
        ),
        "/none" => ("204 No Content", b"", b""),
        "/dot.svg" => (
            "200 OK\r\nContent-Type: image/svg+xml",
            b"<svg xmlns='http://www.w3.org/2000/svg' width='40' height='30'>",
            b"<rect width='40' height='30' fill='red'/></svg>",
        ),
        _ => (
            "200 OK\r\nContent-Type: application/json",
            b"{\"a\":1}",
            b"",
        ),
    }
}

struct Site {
    s: Shell,
    w: Mock,
    gate: Arc<Gate>,
    folder: PathBuf,
}

impl Drop for Site {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

fn site(name: &str) -> Site {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let gate = Arc::<Gate>::default();
    let hold = Arc::clone(&gate);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { return };
            let gate = Arc::clone(&hold);
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let path = req.split(' ').nth(1).unwrap_or("/").to_string();
                let (head, one, two) = answer(&path);
                // The half that never comes is not counted by who sends it.
                let length = if path == "/cut.bin" {
                    99
                } else {
                    one.len() + two.len()
                };
                let head = format!("HTTP/1.1 {head}\r\nContent-Length: {length}\r\n\r\n");
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(one);
                gate.wait(&format!("{path}-end"));
                let _ = s.write_all(two);
            });
        }
    });
    let folder = std::env::temp_dir().join(format!("px-saved-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    let mut net = Net::default().with_downloads(Some(folder.clone()));
    net.connect_to = Some(addr);
    let s = Shell::new(
        Size::new(900, 600),
        PlatformConfig::desktop(),
        Theme::Light,
        &[Target::web("http://site.test/a")],
        net,
        Box::new(Local::default()),
    );
    let mut site = Site {
        s,
        w: Mock::default(),
        gate,
        folder,
    };
    site.until(|s| !s.is_loading());
    site
}

impl Site {
    fn until(&mut self, done: impl Fn(&Shell) -> bool) {
        until(&mut self.s, &mut self.w, done);
    }

    fn go(&mut self, path: &str) {
        let url = format!("http://site.test{path}");
        self.s.apply(AppRequest::Navigate(url));
    }

    /// The names in the folder.
    fn names(&self) -> Vec<String> {
        let Ok(dir) = std::fs::read_dir(&self.folder) else {
            return Vec::new();
        };
        let mut v: Vec<String> = dir
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }

    fn key(&mut self, key: Key, ctrl: bool) {
        let mods = Modifiers {
            ctrl,
            ..Modifiers::NONE
        };
        self.s
            .handle(&mut self.w, Event::Key(KeyEvent::with(key, mods)));
    }

    /// Each row's name, words and state.
    fn rows(&self) -> Vec<(String, String, DownloadState)> {
        self.s
            .downloads()
            .iter()
            .map(|r| (r.name.clone(), r.words.clone(), r.state))
            .collect()
    }
}

fn state(s: &Shell) -> Option<DownloadState> {
    s.downloads().first().map(|r| r.state)
}

fn title(s: &Shell) -> String {
    s.tab_titles().first().cloned().unwrap_or_default()
}

#[test]
fn a_saved_file_is_handed_to_the_system_when_the_reader_says_so() {
    use px_broker::outside::Way;
    let mut t = site("outside");
    let file = t.folder.join("file.zip");
    let row = |t: &Site| t.s.downloads()[0].clone();
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = std::rc::Rc::clone(&seen);
    t.s.open_saved_files(move |path, way| {
        std::fs::metadata(path)?;
        log.borrow_mut().push((path.to_path_buf(), way));
        Ok(())
    });
    t.go("/file.zip");
    t.until(|s| state(s) == Some(DownloadState::Saved));
    // It came up by itself, and takes no keys before the reader has asked for it.
    t.key(Key::Char('j'), true);
    t.key(Key::Char('j'), true);
    assert_eq!(row(&t).outside, Some(true));
    // The keyboard is on "Open", and "Show in folder" comes after it.
    t.key(Key::Enter, false);
    t.key(Key::Down, false);
    t.key(Key::Enter, false);
    let both = [(file.clone(), Way::Open), (file.clone(), Way::Folder)];
    assert_eq!(*seen.borrow(), both);
    std::fs::remove_file(&file).unwrap();
    t.key(Key::Enter, false);
    assert_eq!(row(&t).state, DownloadState::Failed);
    assert_eq!(row(&t).words, px_brand::ui::FILE_GONE);
    std::fs::remove_dir_all(&t.folder).unwrap();
}

#[test]
fn a_link_to_a_file_saves_it_and_the_page_stays() {
    let mut t = site("link");
    t.gate.hold("/file.zip-end");
    let v = t.s.view();
    click(&mut t.s, &mut t.w, v.x + 10, v.y + 8);
    t.until(|s| state(s) == Some(DownloadState::Running(Some(500))));
    // The tab waits for nothing, and is where it was.
    assert!(!t.s.is_loading());
    assert_eq!((title(&t.s).as_str(), t.s.history_len()), ("A", 1));
    assert_eq!(t.rows()[0].1, "5 bytes of 10 bytes");
    assert_eq!(t.names(), ["file.zip.part"]);
    // Going on elsewhere does not stop it.
    t.go("/data");
    t.until(|s| title(s) == "data");
    t.gate.release("/file.zip-end");
    t.until(|s| state(s) == Some(DownloadState::Saved));
    assert_eq!(
        std::fs::read(t.folder.join("file.zip")).unwrap(),
        b"firstother"
    );
    let folder = t.folder.file_name().unwrap().to_string_lossy().into_owned();
    assert_eq!(t.rows()[0].1, format!("Saved in {folder}"));
    // Once more is another file, which says so.
    t.go("/file.zip");
    t.until(|s| s.downloads().len() == 2 && state(s) == Some(DownloadState::Saved));
    assert_eq!(t.rows()[0].0, "file (1).zip");
    assert_eq!(t.names(), ["file (1).zip", "file.zip"]);
}

/// What a page made itself, and what it could have shown (ADR 081).
#[test]
fn a_page_saves_a_file_that_it_made_once_for_each_press() {
    let mut t = site("made");
    t.go("/made");
    t.until(|s| title(s) == "made" && !s.is_loading());
    let v = t.s.view();
    click(&mut t.s, &mut t.w, v.x + 10, v.y + 8);
    t.until(|s| state(s) == Some(DownloadState::Saved));
    t.until(|s| !s.is_loading());
    assert_eq!(t.names(), ["bill.csv"]);
    let bill = std::fs::read(t.folder.join("bill.csv")).unwrap();
    assert_eq!(bill, b"id,sum\n");
    // This one the window would show.
    click(&mut t.s, &mut t.w, v.x + 5, v.y + 48);
    t.until(|s| s.downloads().len() == 2 && state(s) == Some(DownloadState::Saved));
    assert_eq!(t.names(), ["bill.csv", "list.json"]);
    // What could be run is asked about, wherever it is from.
    click(&mut t.s, &mut t.w, v.x + 5, v.y + 88);
    t.until(|s| state(s) == Some(DownloadState::Asking));
    assert_eq!(t.rows()[0].0, "run.exe");
    assert_eq!((title(&t.s).as_str(), t.s.history_len()), ("made", 2));
}

#[test]
fn a_program_is_kept_only_when_the_reader_says_so() {
    let mut t = site("program");
    for (press, names) in [(1, vec![]), (2, vec!["Setup.exe"])] {
        t.go("/get");
        t.until(|s| state(s) == Some(DownloadState::Asking));
        assert_eq!(t.names(), ["Setup.exe.part"]);
        assert_eq!(t.rows()[0].1, px_brand::ui::CAN_RUN);
        // By keyboard: it begins on the answer that does no harm.
        if t.s.downloads().len() == 1 {
            t.key(Key::Char('j'), true);
            t.key(Key::Char('j'), true);
        }
        for _ in 1..press {
            t.key(Key::Down, false);
        }
        t.key(Key::Enter, false);
        assert_eq!(t.names(), names);
        t.key(Key::Char('j'), true);
    }
    assert_eq!(state(&t.s), Some(DownloadState::Saved));
}

#[test]
fn what_is_not_whole_is_not_there() {
    let mut t = site("cut");
    t.go("/cut.bin");
    t.until(|s| state(s) == Some(DownloadState::Failed));
    assert_eq!(t.rows()[0].1, px_brand::ui::SAVE_CUT_OFF);
    assert!(t.names().is_empty());
    // Nor what the reader stops, nor what the window closes on.
    t.gate.hold("/file.zip-end");
    t.go("/file.zip");
    t.until(|s| s.downloads().len() == 2);
    let id = t.s.downloads()[0].id;
    t.s.apply(AppRequest::Download {
        id,
        act: px_ui::downloads::DownloadAct::Stop,
    });
    t.until(|s| state(s) == Some(DownloadState::Failed));
    assert_eq!(t.rows()[0].1, px_brand::ui::SAVE_STOPPED);
    t.go("/file.zip");
    t.until(|s| s.downloads().len() == 3);
    assert_eq!(t.names(), ["file.zip.part"]);
    t.s.close();
    assert!(t.names().is_empty());
}

/// A window that is still saving something asks before it goes, and says what is lost.
#[test]
fn closing_the_window_asks_while_a_file_is_not_saved_yet() {
    let mut t = site("closing");
    assert!(t.s.closing(&mut t.w));
    t.gate.hold("/file.zip-end");
    t.go("/file.zip");
    t.until(|s| s.downloads().len() == 1);
    let asks = |t: &Site| t.s.chrome().saying().said().cloned();
    assert!(!t.s.closing(&mut t.w));
    let said = asks(&t).expect("a question");
    assert_eq!(
        (said.site.as_str(), said.wanted),
        ("file.zip", Wanted::Close)
    );
    // At the same moment it is no answer, and no is one.
    assert!(!t.s.closing(&mut t.w));
    std::thread::sleep(Duration::from_millis(520));
    t.key(Key::Escape, false);
    assert_eq!(asks(&t), None);
    // Closing again while it is there is a yes.
    assert!(!t.s.closing(&mut t.w));
    std::thread::sleep(Duration::from_millis(520));
    assert!(t.s.closing(&mut t.w));
    t.key(Key::Escape, false);
    // So is saying so, and then the window is closed by itself.
    assert!(!t.s.closing(&mut t.w));
    std::thread::sleep(Duration::from_millis(520));
    t.key(Key::Tab, false);
    t.key(Key::Enter, false);
    assert_eq!((asks(&t), t.w.closes), (None, 1));
    assert!(t.s.closing(&mut t.w));
    // Once all of it is there nobody has to be asked.
    let mut t = site("closed");
    t.gate.hold("/file.zip-end");
    t.go("/file.zip");
    t.until(|s| s.downloads().len() == 1);
    assert!(!t.s.closing(&mut t.w));
    t.gate.release("/file.zip-end");
    t.until(|s| state(s) == Some(DownloadState::Saved));
    assert!(t.s.closing(&mut t.w));
    t.s.frame();
    assert_eq!(asks(&t), None);
}

#[test]
fn a_folder_that_cannot_be_used_is_said() {
    let mut t = site("folder");
    // A file where the folder is to be.
    std::fs::write(&t.folder, b"").unwrap();
    t.go("/file.zip");
    t.until(|s| state(s) == Some(DownloadState::Failed));
    assert_eq!(t.rows()[0].1, px_brand::ui::SAVE_FAILED);
    std::fs::remove_file(&t.folder).unwrap();
}

#[test]
fn pictures_and_text_are_shown_and_nothing_changes_nothing() {
    let mut t = site("shown");
    t.go("/none");
    t.until(|s| !s.is_loading());
    assert_eq!((title(&t.s).as_str(), t.s.history_len()), ("A", 1));
    t.go("/data");
    t.until(|s| title(s) == "data");
    t.go("/dot.svg");
    t.until(|s| title(s) == "dot.svg (40 \u{d7} 30)");
    assert_eq!(t.s.picture_count(), 1);
    assert!(t.s.downloads().is_empty() && t.names().is_empty());
}

/// The menu saves what a link goes to and what a picture is, though they are of another
/// site, which a link of the page itself could not have (`download`).
#[test]
fn what_is_pressed_is_saved_from_the_menu() {
    let mut t = site("menu");
    t.go("/menu");
    t.until(|s| title(s) == "menu" && !s.is_loading());
    let v = t.s.view();
    let press = |t: &mut Site, y: i32, n: usize| {
        for kind in [PointerKind::Move, PointerKind::Down(Button::Secondary)] {
            let at = PointerEvent::new(v.x + 5, v.y + y, kind);
            t.s.handle(&mut t.w, Event::Pointer(at));
        }
        for _ in 0..n {
            t.key(Key::Down, false);
        }
        t.key(Key::Enter, false);
    };
    click(&mut t.s, &mut t.w, v.x + 5, v.y + 8);
    t.until(|s| title(s) == "data" && !s.is_loading());
    assert!(t.names().is_empty());
    t.go("/menu");
    t.until(|s| title(s) == "menu" && !s.is_loading());
    press(&mut t, 8, 4);
    t.until(|s| state(s) == Some(DownloadState::Saved));
    assert_eq!(t.names(), ["data.json"]);
    // The picture is what is shown of it, and is in a link.
    press(&mut t, 50, 7);
    t.until(|s| s.downloads().len() == 2 && state(s) == Some(DownloadState::Saved));
    assert_eq!(t.names(), ["data.json", "dot.svg"]);
    assert_eq!((title(&t.s).as_str(), t.s.tab_titles().len()), ("menu", 1));
}

/// The file of this name, as text.
fn pdf(t: &Site, name: &str) -> String {
    let file = std::fs::read(t.folder.join(name)).unwrap();
    assert!(file.starts_with(b"%PDF-") && file.ends_with(b"%%EOF\n"));
    String::from_utf8_lossy(&file).into_owned()
}

#[test]
fn a_page_that_is_pressed_has_itself_put_on_paper() {
    let mut t = site("label");
    t.go("/label");
    t.until(|s| title(s) == "Return label" && !s.is_loading());
    let v = t.s.view();
    click(&mut t.s, &mut t.w, v.x + 10, v.y + 8);
    t.until(|s| state(s) == Some(DownloadState::Saved));
    assert_eq!(t.names(), ["Return label.pdf"]);
    let file = pdf(&t, "Return label.pdf");
    // On the paper that it asks for, and as it was when it asked.
    assert!(file.contains("/Count 4 "), "{file}");
    assert_eq!(file.matches("/MediaBox [0 0 288 432]").count(), 4);
    t.until(|s| title(s) == "beforeprint afterprint");
}

#[test]
fn nobody_gets_a_file_for_what_nobody_pressed() {
    let mut t = site("eager");
    t.go("/eager");
    t.until(|s| s.words() == Some(px_brand::ui::WANTS_PDF));
    assert!(t.s.downloads().is_empty());
    t.key(Key::Char('p'), true);
    t.until(|s| state(s) == Some(DownloadState::Saved));
    assert_eq!(t.names(), ["eager.pdf"]);
    assert!(pdf(&t, "eager.pdf").contains("/MediaBox [0 0 612 792]"));
}

#[test]
fn a_frame_of_the_page_can_be_put_on_paper_and_no_other() {
    let mut t = site("part");
    t.go("/part");
    t.until(|s| title(s) == "part" && !s.is_loading());
    assert_eq!((t.s.downloads().len(), t.s.words()), (0, None));
    let v = t.s.view();
    click(&mut t.s, &mut t.w, v.x + 10, v.y + 8);
    t.until(|s| state(s) == Some(DownloadState::Saved));
    assert_eq!(t.names(), ["The bill.pdf"]);
    // What the reader presses in one is for that one.
    click(&mut t.s, &mut t.w, v.x + 10, v.y + 55);
    t.until(|s| !s.is_loading());
    assert_eq!(t.names(), ["The bill.pdf"]);
}
