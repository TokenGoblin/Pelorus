#![cfg(all(windows, feature = "testing"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

//! The whole browser on Windows, as the reader has it: the program is started, its window is
//! looked at on the screen, and the mouse and the keyboard are used as hands would. What a
//! page heard of that is told to a server here.
//!
//! It wants a desktop of its own and the other programs beside `px-shell`, so it is run by
//! itself (`.github/workflows/window.yml`) and says so and stops where they are not there.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use px_display::win32::testing::{Seen, button, move_to, pointer, press, wheel, write};

const PAGE: &str = "<!doctype html><title>One</title><meta charset=utf-8>\
    <style>body{margin:0;background:#0a7d3c;height:4000px}\
    button,input{position:absolute;left:100px;width:200px;height:40px}</style>\
    <button id=b style='top:100px'>Press</button><input id=i style='top:200px'>\
    <script>const say = t => fetch('/heard?' + encodeURIComponent(t));\
    b.onclick = () => say('press'); i.oninput = () => say('text ' + i.value);\
    onscroll = () => say('scroll'); onload = () => say('ready');\
    onresize = () => say('size ' + innerWidth + ' ' + innerHeight)</script>";
const TWO: &str = "<!doctype html><title>Two</title><body style='background:#1b3fa0'>\
    <script>fetch('/heard?two')</script>";

struct Run {
    child: Child,
    heard: Arc<Mutex<Vec<String>>>,
    shots: PathBuf,
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Wait until this is so.
fn until<T>(what: &str, seconds: u64, mut is: impl FnMut() -> Option<T>) -> T {
    let since = Instant::now();
    loop {
        if let Some(t) = is() {
            return t;
        }
        assert!(since.elapsed() < Duration::from_secs(seconds), "{what}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn rest() {
    std::thread::sleep(Duration::from_millis(60));
}

impl Run {
    /// The page hears this.
    fn hears(&self, what: &str) {
        let has = |all: &[String]| all.iter().any(|h| h == what);
        let since = Instant::now();
        while !has(&self.heard.lock().unwrap()) {
            let all = self.heard.lock().unwrap().clone();
            assert!(
                since.elapsed() < Duration::from_secs(20),
                "the page did not hear '{what}' but {all:?}"
            );
            rest();
        }
    }

    /// Keep what is on the screen, for whoever looks into it.
    fn keep(&self, window: Seen, name: &str) {
        if let Some((w, h, pixels)) = window.picture() {
            let mut out = format!("P6 {w} {h} 255\n").into_bytes();
            out.extend(pixels.iter().flatten());
            let _ = std::fs::write(self.shots.join(format!("{name}.ppm")), out);
            if name.starts_with(['2', '5', '6']) {
                let t = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
                let mut line = String::new();
                for y in (0..h - 1).step_by(2) {
                    for x in (0..w - 1).step_by(2) {
                        let at = |dx: usize, dy: usize, c: usize| u32::from(pixels[(y + dy) * w + x + dx][c]);
                        let v = |c: usize| (at(0, 0, c) + at(1, 0, c) + at(0, 1, c) + at(1, 1, c)) / 4;
                        let n = v(0) << 16 | v(1) << 8 | v(2);
                        for k in [18, 12, 6, 0] { line.push(t[(n >> k & 63) as usize] as char); }
                    }
                    println!("SHOT {name} {} {} {line}", w / 2, y / 2);
                    line.clear();
                }
            }
        }
    }
}

fn server() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    let heard = Arc::new(Mutex::new(Vec::new()));
    let to = Arc::clone(&heard);
    std::thread::spawn(move || {
        for s in listener.incoming() {
            let (Ok(mut s), to) = (s, Arc::clone(&to)) else {
                continue;
            };
            std::thread::spawn(move || {
                let mut all = Vec::new();
                let mut some = [0u8; 4096];
                while !all.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut some) {
                        Ok(n) if n > 0 => all.extend_from_slice(&some[..n]),
                        _ => return,
                    }
                }
                let text = String::from_utf8_lossy(&all).into_owned();
                let path = text.split(' ').nth(1).unwrap_or("/").to_owned();
                let body = match path.split_once('?') {
                    Some(("/heard", what)) => {
                        to.lock().unwrap().push(plain(what));
                        ""
                    }
                    _ if path == "/two" => TWO,
                    _ if path == "/" => PAGE,
                    _ => "",
                };
                let head = "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n";
                let long = body.len();
                let _ = write!(
                    s,
                    "{head}Content-Length: {long}\r\nConnection: close\r\n\r\n{body}"
                );
            });
        }
    });
    (at, heard)
}

/// `%20` and the like, read.
fn plain(text: &str) -> String {
    let mut out = Vec::new();
    let mut rest = text.bytes();
    while let Some(b) = rest.next() {
        let two: Vec<u8> = if b == b'%' {
            rest.by_ref().take(2).collect()
        } else {
            Vec::new()
        };
        let hex = std::str::from_utf8(&two).ok();
        let read = hex.and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(read.unwrap_or(b));
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[test]
fn the_window_opens_and_is_used_as_the_reader_uses_it() {
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_px-shell"));
    let beside = exe.parent().unwrap();
    for other in ["px-content.exe", "px-net.exe"] {
        if !beside.join(other).is_file() {
            eprintln!("SKIPPED: {other} is not beside the browser");
            return;
        }
    }
    let shots = beside.join("window-shots");
    std::fs::create_dir_all(&shots).unwrap();
    let profile = std::env::temp_dir().join(format!("px-window-{}", std::process::id()));
    let (site, heard) = server();
    let child = Command::new(&exe)
        .args(["--light", "--size", "900x600", "--exit-after-ms", "300000"])
        .arg("--profile")
        .arg(&profile)
        .arg(&site)
        .spawn()
        .unwrap();
    let mut run = Run {
        child,
        heard,
        shots,
    };
    let id = run.child.id();
    let window = until("no window came", 60, || Seen::of(id));
    run.hears("ready");
    // The colour of the page is on the screen.
    let green = |w: Seen| {
        let (wide, _, pixels) = w.picture()?;
        (pixels.get(wide * 400 + 500) == Some(&[0x0a, 0x7d, 0x3c])).then_some(())
    };
    let since = Instant::now();
    while green(window).is_none() && since.elapsed() < Duration::from_secs(20) {
        rest();
    }
    run.keep(window, "1-open");
    assert!(green(window).is_some(), "the page is not on the screen");
    let (left, top, wide, high) = window.place();
    assert_eq!((wide, high), (900, 600));
    assert!(left > 0 && top > 0, "it opens in the middle: {left} {top}");
    // Its corners are round: what is behind it is seen there, and the bar beside it.
    let (_, _, pixels) = window.picture().unwrap();
    assert_ne!(pixels[0], pixels[wide as usize * 20 + 20]);

    // Where the page is in the window: under the tabs and the toolbar.
    let page = (0..high as usize)
        .find(|y| pixels[wide as usize * y + 500] == [0x0a, 0x7d, 0x3c])
        .unwrap() as i32;
    window.come_forward();
    let click = |x: i32, y: i32| {
        window.point(x, y);
        rest();
        assert!(button(true));
        rest();
        assert!(button(false));
        rest();
    };
    click(200, page + 120);
    run.hears("press");
    click(200, page + 220);
    assert!(write("h\u{e9}llo \u{1f6b2}"));
    run.hears("text h\u{e9}llo \u{1f6b2}");
    window.point(600, page + 300);
    rest();
    assert!(wheel(2));
    run.hears("scroll");
    run.keep(window, "2-used");

    // By the bar it is moved.
    let hold = |from: (i32, i32), by: (i32, i32)| {
        window.point(from.0, from.1);
        rest();
        let at = pointer();
        assert!(button(true));
        for i in 1..=6 {
            rest();
            move_to(at.0 + by.0 * i / 6, at.1 + by.1 * i / 6);
        }
        rest();
        assert!(button(false));
        rest();
    };
    hold((600, 18), (-40, 30));
    let moved = window.place();
    run.keep(window, "3-moved");
    assert_eq!(moved, (left - 40, top + 30, wide, high));
    std::thread::sleep(Duration::from_millis(700));
    // By an edge it is made larger, and the page with it.
    hold((wide - 2, 300), (60, 0));
    assert_eq!(window.place(), (left - 40, top + 30, wide + 60, high));
    let size = format!("size {} {}", 960, high - page);
    run.keep(window, "4-wider");
    run.hears(&size);

    // Twice on the bar, and it is as large as it can be, but not over the task bar.
    window.point(600, 18);
    for _ in 0..2 {
        assert!(button(true) && button(false));
        rest();
    }
    until("it did not grow", 5, || window.is_maximised().then_some(()));
    std::thread::sleep(Duration::from_millis(500));
    run.keep(window, "5-large");
    let (x, y, w, h) = window.place();
    assert!(x == 0 && y == 0 && w > 960 && h > 600, "{x} {y} {w} {h}");
    std::thread::sleep(Duration::from_millis(700));
    window.point(600, 18);
    for _ in 0..2 {
        assert!(button(true) && button(false));
        rest();
    }
    until("it did not shrink", 5, || {
        (!window.is_maximised()).then_some(())
    });
    assert_eq!(window.place(), (left - 40, top + 30, wide + 60, high));

    // An address is typed, and the page there comes.
    let (ctrl, enter) = (0x11, 0x0d);
    assert!(press(&[ctrl], u16::from(b'L')));
    rest();
    assert!(write(&format!("{site}/two")));
    rest();
    assert!(press(&[], enter));
    run.hears("two");
    std::thread::sleep(Duration::from_millis(500));
    run.keep(window, "6-two");

    window.close();
    let done = until("it did not end", 20, || run.child.try_wait().unwrap());
    assert!(done.success(), "{done:?}");
    let _ = std::fs::remove_dir_all(&profile);
}
