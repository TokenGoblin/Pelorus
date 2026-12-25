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
    onkeydown = e => say('key ' + e.key + ' ' + e.code + ' ' + e.keyCode);\
    onscroll = () => say('scroll'); onload = () => say('ready');\
    onresize = () => say('size ' + innerWidth + ' ' + innerHeight)</script>";
const TWO: &str = "<!doctype html><title>Two</title><body style='background:#1b3fa0'>\
    <script>fetch('/heard?two')</script>";

const MORE: &str = "<!doctype html><title>More</title><body style='background:#7a1b8f'>\
    <script>fetch('/heard?' + location.pathname.slice(1))</script>";

const AGAIN: &str = "<!doctype html><title>Again</title><body style='background:#a03f1b'>\
    <script>fetch('/heard?again')</script>";

const SAYS: &str = "<!doctype html><title>Say</title><meta charset=utf-8>\
    <h1>Good shoes</h1><button id=b>Add</button><p id=p role=status>Nothing yet</p>\
    <label>Name <input id=i></label><label><input type=checkbox id=c>Gift</label>\
    <input type=range id=r aria-label=Price min=0 max=50 value=10 step=5>\
    <input type=password aria-label=Key value=secret>\
    <div style='height:3000px'></div><a href='#' id=a>Far down</a>\
    <script>const say = t => fetch('/heard?' + encodeURIComponent(t));\
    b.onclick = () => { p.textContent = 'In the cart'; say('press') };\
    i.oninput = () => say('text ' + i.value); c.onchange = () => say('gift ' + c.checked);\
    r.onchange = () => say('price ' + r.value); onload = () => say('ready')</script>";

/// What a program does that uses windows for somebody: it goes by what Windows says of the
/// window, and says here what it found.
const HELPER: &str = r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
Add-Type -ReferencedAssemblies UIAutomationClient, UIAutomationTypes, WindowsBase @'
using System.Collections.Generic;
using System.Windows.Automation;
public static class Ear {
    static List<string> all = new List<string>();
    static void Say(string s) { lock (all) all.Add(s); }
    public static string[] All() { lock (all) return all.ToArray(); }
    public static void On(AutomationElement root) {
        Automation.AddAutomationPropertyChangedEventHandler(root, TreeScope.Subtree,
            (s, e) => Say(e.Property.ProgrammaticName + " " + e.NewValue),
            AutomationElement.NameProperty, ValuePattern.ValueProperty,
            TogglePattern.ToggleStateProperty);
        Automation.AddStructureChangedEventHandler(root, TreeScope.Subtree,
            (s, e) => Say("structure"));
        Automation.AddAutomationFocusChangedEventHandler((s, e) => {
            try { Say("focus " + ((AutomationElement)s).Current.Name); } catch { }
        });
    }
}
'@
$Element = [System.Windows.Automation.AutomationElement]
$Type = [System.Windows.Automation.ControlType]
$root = $Element::FromHandle([IntPtr]WINDOW)
function Until($what, $is) {
    for ($i = 0; $i -lt 150; $i++) {
        $got = & $is
        if ($got) { return $got }
        Start-Sleep -Milliseconds 100
    }
    throw "never: $what, but: $([Ear]::All() -join ' / ')"
}
function Find($type, $name) {
    $a = New-Object System.Windows.Automation.PropertyCondition $Element::ControlTypeProperty, $type
    $b = New-Object System.Windows.Automation.PropertyCondition $Element::NameProperty, $name
    $both = New-Object System.Windows.Automation.AndCondition $a, $b
    Until $name { $root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $both) }
}
function Can($e, $what) { $e.GetCurrentPattern($what::Pattern) }

"document $((Find $Type::Document 'Say').Current.IsEnabled)"
"heading $((Find $Type::Text 'Good shoes').Current.IsOffscreen)"
"chrome $((Find $Type::Button 'Reload').Current.Name)"
[Ear]::On($root)

$add = Find $Type::Button 'Add'
$r = $add.Current.BoundingRectangle
"size $($r.Width -gt 20 -and $r.Height -gt 10)"
$at = New-Object System.Windows.Point ($r.X + $r.Width / 2), ($r.Y + $r.Height / 2)
"point $($Element::FromPoint($at).Current.Name)"
(Can $add ([System.Windows.Automation.InvokePattern])).Invoke()
"status $((Find $Type::Text 'In the cart').Current.Name)"

$name = Find $Type::Edit 'Name'
$name.SetFocus()
"focus $(Until 'focus' { if ($name.Current.HasKeyboardFocus) { 'Name' } })"
$value = Can $name ([System.Windows.Automation.ValuePattern])
$value.SetValue('Ann')
"value $(Until 'value' { if ($value.Current.Value -eq 'Ann') { 'Ann' } })"

$gift = Can (Find $Type::CheckBox 'Gift') ([System.Windows.Automation.TogglePattern])
"was $($gift.Current.ToggleState)"
$gift.Toggle()
"is $(Until 'gift' { if ($gift.Current.ToggleState -eq 'On') { 'On' } })"

$price = Can (Find $Type::Slider 'Price') ([System.Windows.Automation.RangeValuePattern])
"most $($price.Current.Maximum)"
$price.SetValue(35)
"price $(Until 'price' { if ($price.Current.Value -eq 35) { 35 } })"

$key = Find $Type::Edit 'Key'
$hidden = (Can $key ([System.Windows.Automation.ValuePattern])).Current.Value
"password $($key.Current.IsPassword) $($hidden -like '*secret*')"

$far = Find $Type::Hyperlink 'Far down'
"far $($far.Current.IsOffscreen)"
(Can $far ([System.Windows.Automation.ScrollItemPattern])).ScrollIntoView()
"near $(Until 'near' { if (-not $far.Current.IsOffscreen) { 'yes' } })"

foreach ($want in 'focus Name', 'ValuePatternIdentifiers.ValueProperty Ann',
    'structure',
    'TogglePatternIdentifiers.ToggleStateProperty (On|1)') {
    $got = Until $want { if ([Ear]::All() -match "^$want$") { 'yes' } }
    "told $got"
}
[System.Windows.Automation.Automation]::RemoveAllEventHandlers()
"done"
"#;

/// Only one has the desktop.
static DESKTOP: Mutex<()> = Mutex::new(());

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
                    _ if path == "/again" => AGAIN,
                    _ if path == "/beside" || path == "/last" => MORE,
                    _ if path == "/says" => SAYS,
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

/// Start the browser on a page of the server here, if the programs beside it are there.
fn start(path: &str, name: &str) -> Option<(Run, String, PathBuf)> {
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_px-shell"));
    let beside = exe.parent().unwrap();
    for other in ["px-content.exe", "px-net.exe"] {
        if !beside.join(other).is_file() {
            eprintln!("SKIPPED: {other} is not beside the browser");
            return None;
        }
    }
    let shots = beside.join("window-shots");
    std::fs::create_dir_all(&shots).unwrap();
    let profile = std::env::temp_dir().join(format!("px-{name}-{}", std::process::id()));
    let (site, heard) = server();
    let child = Command::new(&exe)
        .args(["--light", "--size", "900x600", "--exit-after-ms", "300000"])
        .arg("--profile")
        .arg(&profile)
        .arg(format!("{site}{path}"))
        .spawn()
        .unwrap();
    let run = Run {
        child,
        heard,
        shots,
    };
    Some((run, site, profile))
}

#[test]
fn a_program_that_reads_the_window_to_somebody_hears_and_uses_it() {
    let _alone = DESKTOP.lock();
    let Some((run, _, profile)) = start("/says", "says") else {
        return;
    };
    let id = run.child.id();
    let window = until("no window came", 60, || Seen::of(id));
    run.hears("ready");
    window.come_forward();
    let script = HELPER.replace("WINDOW", &window.handle().to_string());
    let out = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .output()
        .unwrap();
    run.keep(window, "7-says");
    let said = String::from_utf8_lossy(&out.stdout).replace('\r', "");
    let wrong = String::from_utf8_lossy(&out.stderr);
    let want = "document True\nheading False\nchrome Reload\nsize True\npoint Add\n\
        status In the cart\nfocus Name\nvalue Ann\nwas Off\nis On\nmost 50\nprice 35\n\
        password True False\nfar True\nnear yes\ntold yes\ntold yes\ntold yes\ntold yes\n\
        done\n";
    assert_eq!(said, want, "{wrong}");
    for heard in ["press", "text Ann", "gift true", "price 35"] {
        run.hears(heard);
    }
    drop(run);
    let _ = std::fs::remove_dir_all(&profile);
}

#[test]
fn the_window_opens_and_is_used_as_the_reader_uses_it() {
    let _alone = DESKTOP.lock();
    let Some((mut run, site, profile)) = start("", "window") else {
        return;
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
    assert!(window.has_icon());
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
    // A key is called by what it types, and by where it is.
    assert!(press(&[0x10], u16::from(b'2')));
    run.hears("key @ Digit2 50");
    run.hears("text h\u{e9}llo \u{1f6b2}@");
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

    // Started again, it opens in this window what it was started with, and the window is there
    // again though it was put away (ADR 110).
    window.put_away();
    until("it was not put away", 5, || window.is_away().then_some(()));
    let mut again = Command::new(env!("CARGO_BIN_EXE_px-shell"))
        .arg("--profile")
        .arg(&profile)
        .arg(format!("{site}/again"))
        .spawn()
        .unwrap();
    let done = until("the second did not end", 20, || again.try_wait().unwrap());
    assert!(done.success(), "{done:?}");
    until("it stayed away", 10, || (!window.is_away()).then_some(()));
    run.hears("again");
    run.keep(window, "7-again");

    // Another window, which is ready for an address and comes in front (ADR 121).
    window.come_forward();
    rest();
    assert!(press(&[ctrl], u16::from(b'N')));
    let other = until("no other window came", 20, || {
        Seen::of(id).filter(|w| w.handle() != window.handle())
    });
    std::thread::sleep(Duration::from_millis(1000));
    assert!(write(&format!("{site}/beside")));
    rest();
    assert!(press(&[], enter));
    run.hears("beside");
    run.keep(other, "8-other");
    // The first is closed, and the browser is there until the last is. What is opened now comes
    // in that one.
    window.close();
    until("it stayed", 20, || {
        (window.place() == (0, 0, 0, 0)).then_some(())
    });
    let start = || {
        let mut more = Command::new(env!("CARGO_BIN_EXE_px-shell"))
            .arg("--profile")
            .arg(&profile)
            .arg(format!("{site}/last"))
            .spawn()
            .unwrap();
        until("the third did not end", 20, || more.try_wait().unwrap())
    };
    assert!(start().success());
    run.hears("last");
    assert!(run.child.try_wait().unwrap().is_none());
    run.keep(other, "9-last");

    other.close();
    let done = until("it did not end", 20, || run.child.try_wait().unwrap());
    assert!(done.success(), "{done:?}");
    let _ = std::fs::remove_dir_all(&profile);
}
