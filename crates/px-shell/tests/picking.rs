#![cfg(feature = "testing")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

//! Picking files for a page: what the panel lists, what a page is told, and what goes to
//! its site.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use px_page::Local;
use px_paint::raster::Canvas;
use px_shell::Shell;
use px_shell::web::Net;
use px_ui::PlatformConfig;
use px_ui::geom::{Point, Rect, Size};
use px_ui::input::{Brought, Button, CursorShape, Event, Key, KeyEvent, PointerEvent, PointerKind};
use px_ui::platform::{PlatformError, PlatformWindow};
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
    fn window_action(&mut self, _: px_ui::input::WindowAction) {}
    fn request_redraw(&mut self) {}
    fn takes_files(&mut self, takes: bool) {
        TAKES.with(|t| t.set(takes));
    }
}

thread_local! {
    /// What the window last said to the program that files are brought from.
    static TAKES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A folder with these files in it, which goes when it is dropped.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str, large: usize) -> Folder {
        let at = std::env::temp_dir().join(format!("px-pick-{name}-{}", std::process::id()));
        fs::create_dir_all(at.join("inner")).unwrap();
        fs::write(at.join("large.png"), vec![7; large]).unwrap();
        fs::write(at.join("notes.txt"), "a note").unwrap();
        fs::write(
            at.join("small \"1\".jpg").with_file_name("small.jpg"),
            "xyz",
        )
        .unwrap();
        fs::write(at.join("inner").join("deep.jpg"), "deep").unwrap();
        Folder(at)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

type Seen = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

struct Window {
    s: Shell,
    seen: Seen,
}

/// A window on this page, whose site takes whatever is sent to it.
fn open(page: &'static str, from: &Folder) -> Window {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let seen: Seen = Arc::default();
    let log = Arc::clone(&seen);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { return };
            let mut all = Vec::new();
            let mut part = vec![0; 1 << 16];
            let (head, body) = loop {
                let n = s.read(&mut part).unwrap_or(0);
                all.extend_from_slice(&part[..n]);
                let end = all.windows(4).position(|w| w == b"\r\n\r\n");
                if let Some(end) = end {
                    let head = String::from_utf8_lossy(&all[..end]).to_lowercase();
                    let len = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length: "))
                        .map_or(0, |l| l.parse::<usize>().unwrap());
                    if all.len() - end - 4 >= len {
                        break (head, all[end + 4..].to_vec());
                    }
                }
                if n == 0 {
                    break (String::new(), Vec::new());
                }
            };
            if head.starts_with("post") {
                log.lock().unwrap().push((head, body));
            }
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
                page.len()
            );
        }
    });
    let mut s = Shell::new(
        Size::new(900, 600),
        PlatformConfig::desktop(),
        Theme::Light,
        &[px_shell::nav::Target::web(&url)],
        Net::default(),
        Box::new(Local::default()),
    );
    s.pick_files_from(&from.0);
    let mut w = Window { s, seen };
    w.settle();
    w
}

impl Window {
    fn settle(&mut self) {
        let until = Instant::now() + Duration::from_secs(20);
        while let Some(wait) = self.s.poll(&mut Mock) {
            assert!(Instant::now() < until, "it never came to rest");
            std::thread::sleep(wait.min(Duration::from_millis(5)));
        }
        self.s.frame().unwrap();
    }

    fn press(&mut self, at: Point) {
        for kind in [
            PointerKind::Move,
            PointerKind::Down(Button::Primary),
            PointerKind::Up(Button::Primary),
        ] {
            let e = Event::Pointer(PointerEvent::new(at.x, at.y, kind));
            self.s.handle(&mut Mock, e);
        }
        self.settle();
    }

    fn click(&mut self, x: i32, y: i32) {
        let v = self.s.view();
        self.press(Point {
            x: v.x + x,
            y: v.y + y,
        });
    }

    /// Bring these from another program to a place in the page.
    fn bring(&mut self, x: i32, y: i32, files: &[PathBuf], let_go: bool) {
        let v = self.s.view();
        let at = Point {
            x: v.x + x,
            y: v.y + y,
        };
        let what = if let_go {
            Brought::LetGo(at, files.to_vec())
        } else {
            Brought::Over(at, files.to_vec())
        };
        self.s.handle(&mut Mock, Event::Files(what));
        if let_go {
            self.settle();
        }
    }

    /// Go on until this is so.
    fn until(&mut self, what: impl Fn(&Window) -> bool) {
        let until = Instant::now() + Duration::from_secs(20);
        while !what(self) {
            assert!(Instant::now() < until, "it never is: {}", self.title());
            self.s.poll(&mut Mock);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn key(&mut self, key: Key) {
        self.s.handle(&mut Mock, Event::Key(KeyEvent::new(key)));
        self.settle();
    }

    /// The names in the panel; nothing when it is not there.
    fn listed(&self) -> Option<Vec<String>> {
        let p = self.s.chrome().picker();
        let names = p.view().list.iter().map(|f| f.name.clone()).collect();
        p.is_open().then_some(names)
    }

    fn pick(&mut self, name: &str) {
        let chrome = self.s.chrome();
        let i = self.listed().unwrap().iter().position(|n| n == name);
        let l = chrome.picker().layout(chrome.page_rect());
        let row = l.rows.iter().find(|r| Some(r.index) == i).unwrap().row;
        self.press(Point {
            x: row.x + 40,
            y: row.y + 10,
        });
    }

    fn choose(&mut self) {
        let chrome = self.s.chrome();
        let at = chrome.picker().layout(chrome.page_rect()).pick;
        self.press(Point {
            x: at.x + 10,
            y: at.y + 10,
        });
    }

    fn title(&self) -> String {
        self.s.tab_titles()[self.s.active_tab()].clone()
    }
}

const STYLE: &str = "<!doctype html><style>body{margin:0}body *{display:block;width:240px;height:30px;margin:0;box-sizing:border-box}script,style{display:none}</style>";

fn page(rest: &str) -> &'static str {
    Box::leak(format!("{STYLE}{rest}").into_boxed_str())
}

/// Without a script a form sends what was picked for it, however large.
#[test]
fn a_form_sends_the_files_that_were_picked_for_it() {
    let folder = Folder::new("form", 5 << 20);
    let html = "<form method=post enctype=multipart/form-data action=/to><input type=file name=f multiple required>\
                <input type=file name=g><button>go</button></form>";
    let mut w = open(page(html), &folder);
    w.click(20, 75);
    assert!(w.seen.lock().unwrap().is_empty(), "one is needed");
    w.click(20, 15);
    let all = ["inner", "large.png", "notes.txt", "small.jpg"];
    assert_eq!(w.listed().unwrap(), all);
    assert!(w.s.chrome().picker().view().title.starts_with("127.0.0.1 "));
    w.pick("large.png");
    w.pick("small.jpg");
    w.choose();
    assert_eq!(w.listed(), None);
    w.click(20, 75);
    let seen = w.seen.lock().unwrap();
    let (head, body) = &seen[0];
    let boundary = head.split_once("boundary=").unwrap().1;
    let boundary = boundary.lines().next().unwrap();
    let part = |name: &str, called: &str, kind: &str| {
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{called}\"\r\nContent-Type: {kind}\r\n\r\n"
        )
        .into_bytes()
    };
    let expected = [
        part("f", "large.png", "image/png"),
        vec![7; 5 << 20],
        b"\r\n".to_vec(),
        part("f", "small.jpg", "image/jpeg"),
        b"xyz\r\n".to_vec(),
        part("g", "", "application/octet-stream"),
        format!("\r\n--{boundary}--\r\n").into_bytes(),
    ]
    .concat();
    assert_eq!(body.len(), expected.len());
    assert!(*body == expected);
}

/// A script gets the files, by their names and with what is in them, from a field that is
/// in the page or not.
#[test]
fn a_script_is_told_of_what_was_picked_and_no_more() {
    let folder = Folder::new("script", 5 << 20);
    let html = "<input type=file id=a accept='.jpg'><b id=b>other</b><b id=c>by itself</b><script>\
        var said = [];\
        async function tell(e) { let f = e.target.files, l = [e.type, e.target.value, f.length, f === e.target.files, f[0] === f.item(0)];\
          for (const x of f) l.push(x.name, x.type, x.size, x.lastModified > 1e12, (await x.slice(0, 4).text()), x instanceof File);\
          document.title = l.join() }\
        a.onchange = tell; a.oncancel = e => { document.title = 'cancel ' + a.files.length };\
        b.onclick = () => { let i = document.createElement('input'); i.type = 'file'; i.multiple = true;\
          i.onchange = async e => { let d = new FormData; for (const x of i.files) d.append('p', x);\
            let r = await fetch('/up', {method: 'POST', body: d}); document.title = 'sent ' + r.status; } ; i.click() };\
        c.onclick = () => setTimeout(() => {\
          let d = new DataTransfer; d.items.add(new File(['made'], 'own.txt', {type: 'text/plain'}));\
          a.files = d.files; document.title = [a.files.length, a.files[0].name, d.types, d.items[0].kind, a.value, a.checkValidity()];\
          a.value = ''; document.title += '|' + a.files.length + a.value;\
          try { a.value = 'x' } catch (e) { document.title += e.name } }, 10)\
        </script>";
    let mut w = open(page(html), &folder);
    w.click(20, 15);
    assert_eq!(w.listed().unwrap(), ["inner", "small.jpg"]);
    // Nothing of that is the page's to know.
    assert!(w.title().starts_with("127.0.0.1"));
    w.key(Key::Escape);
    assert_eq!((w.listed(), w.title().as_str()), (None, "cancel 0"));
    w.click(20, 15);
    w.pick("inner");
    assert_eq!(w.listed().unwrap(), ["deep.jpg"]);
    w.pick("deep.jpg");
    w.choose();
    assert_eq!(
        w.title(),
        "change,C:\\fakepath\\deep.jpg,1,true,true,deep.jpg,image/jpeg,4,true,deep,true"
    );
    w.click(20, 45);
    // Where the last ones were.
    assert_eq!(w.listed().unwrap(), ["deep.jpg"]);
    w.key(Key::Backspace);
    w.pick("large.png");
    w.choose();
    assert_eq!(w.title(), "sent 200");
    assert!(w.seen.lock().unwrap()[0].1.len() > 5 << 20);
    w.click(20, 75);
    assert_eq!(
        w.title(),
        "1,own.txt,Files,file,C:\\fakepath\\own.txt,true|0InvalidStateError"
    );
}

/// The panel comes only after the reader has done something, and goes with the page.
#[test]
fn a_page_cannot_ask_by_itself() {
    let folder = Folder::new("alone", 1);
    let html = "<input type=file id=a><script>a.click(); a.showPicker(); setTimeout(() => a.click(), 20)</script>";
    let mut w = open(page(html), &folder);
    std::thread::sleep(Duration::from_millis(60));
    w.settle();
    assert_eq!(w.listed(), None);
    w.click(20, 15);
    assert!(w.listed().is_some());
    w.s.apply(px_ui::input::AppRequest::NewTab);
    w.settle();
    assert_eq!(w.listed(), None);
}

/// Files that the reader drags here from another program (ADR 091): a page hears how many there
/// are and of what kind while they are over it, and has them once they are let go of where it
/// takes them.
#[test]
fn files_are_brought_from_another_program() {
    let folder = Folder::new("bring", 3 << 20);
    let mut w = open(
        page(
            "<title></title><div id=box></div><p id=no></p><input type=file id=one>\
             <input type=file multiple id=many><script>\
             const told = [], say = () => document.title =\
               told.join(' ').replaceAll('Files:fileimage/png,fileimage/jpeg', 'F');\
             const names = (t) => [...t.files].map((f) => f.name + f.size);\
             for (const n of ['dragenter', 'dragover', 'dragleave', 'drop']) \
               addEventListener(n, (e) => { const t = e.dataTransfer;\
                 const now = `${n}.${e.target.id}:${t.types}:${[...t.items].map((i) => i.kind + i.type)}`\
                   + `:${names(t)}:${t.dropEffect}`;\
                 if (told.at(-1) != now) told.push(now); say() });\
             box.ondragover = (e) => e.preventDefault();\
             box.ondrop = async (e) => { e.preventDefault(); const [f] = e.dataTransfer.files;\
               const text = await e.dataTransfer.files[1].text(); told.push(text); say() };\
             for (const i of [one, many]) i.onchange = () => { told.length = 0;\
               told.push(i.id, names(i)); say() };\
             no.onclick = () => { told.length = 0; say() }</script>",
        ),
        &folder,
    );
    let all = ["large.png", "small.jpg"].map(|n| folder.0.join(n));
    w.bring(20, 10, &all, false);
    w.until(|_| TAKES.with(std::cell::Cell::get));
    let over = "F::copy";
    w.until(|w| w.title() == format!("dragenter.box:{over} dragover.box:{over}"));
    // Where it does not take them it has nothing of them, and the reader is told.
    w.bring(20, 40, &all, false);
    w.until(|_| !TAKES.with(std::cell::Cell::get));
    w.bring(20, 40, &all, true);
    assert!(w.title().contains("dragleave.no:F::"), "{}", w.title());
    assert!(!w.title().contains("large"), "{}", w.title());
    assert_eq!(w.s.words(), Some(px_brand::ui::NOT_FOR_FILES));
    w.click(20, 40);
    w.bring(20, 10, &all, true);
    let names = "large.png3145728,small.jpg3";
    let title = w.title();
    let put = format!("xyz drop.box:F:{names}:copy");
    assert!(title.ends_with(&put), "{title}");
    let words = w.s.words().unwrap();
    assert!(words.ends_with(px_brand::ui::HAS_FILES), "{words}");
    // Fields for files take them by themselves, one for one file only one.
    w.bring(20, 70, &all[1..], true);
    assert_eq!(w.title(), "one small.jpg3");
    w.bring(20, 100, &all, true);
    assert_eq!(w.title(), format!("many {names}"));
    w.click(20, 40);
    w.bring(20, 70, &all, true);
    assert!(!w.title().contains("one large"), "{}", w.title());
    // A folder is not a file.
    w.bring(20, 10, &[folder.0.join("inner")], true);
    assert_eq!(w.s.words(), Some(px_brand::ui::FILE_UNREADABLE));
}
