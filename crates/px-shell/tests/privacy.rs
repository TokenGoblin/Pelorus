#![cfg(feature = "testing")]

//! What phase 19 is held to, asked of the whole browser: nothing that a stranger leaves on
//! one site is there on another, a page is told nothing that tells one reader from the next,
//! and nobody is asked for anything before the reader goes somewhere.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use px_page::Local;
use px_paint::raster::Canvas;
use px_shell::web::Net;
use px_shell::{Shell, Target};
use px_ui::PlatformConfig;
use px_ui::geom::{Rect, Size};
use px_ui::input::{AppRequest, CursorShape, WindowAction};
use px_ui::platform::{PlatformError, PlatformWindow};
use px_ui::theme::Theme;

/// Each request, as it came: the address, and all that was said with it.
type Log = Arc<Mutex<Vec<(String, String)>>>;

fn serve(answer: fn(&str, usize) -> (String, String)) -> (SocketAddr, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let log = Log::default();
    let seen = Arc::clone(&log);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { return };
            let log = Arc::clone(&seen);
            std::thread::spawn(move || {
                let mut buf = vec![0u8; 16384];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let host = req.lines().find_map(|l| l.strip_prefix("Host: "));
                let path = req.split(' ').nth(1).unwrap_or("/");
                let at = format!("{}{path}", host.unwrap_or("").trim());
                let before = {
                    let mut log = log.lock().unwrap();
                    log.push((at.clone(), req));
                    log.iter().filter(|l| l.0 == at).count()
                };
                let (head, body) = answer(&at, before);
                let _ = write!(
                    s,
                    "HTTP/1.1 {head}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            });
        }
    });
    (addr, log)
}

struct Screen(Size);

impl PlatformWindow for Screen {
    fn config(&self) -> PlatformConfig {
        PlatformConfig::desktop()
    }
    fn size(&self) -> Size {
        self.0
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

struct Reader {
    shell: Shell,
    screen: Screen,
}

impl Reader {
    fn new(addr: SocketAddr, start: &[&str], size: Size, theme: Theme) -> Reader {
        let mut net = Net::default();
        net.connect_to = Some(addr);
        let start: Vec<_> = start.iter().map(|u| Target::web(*u)).collect();
        let pages = Box::new(Local::default());
        let shell = Shell::new(size, PlatformConfig::desktop(), theme, &start, net, pages);
        let screen = Screen(size);
        let mut r = Reader { shell, screen };
        r.settle();
        r
    }

    fn at(addr: SocketAddr, start: &[&str]) -> Reader {
        Reader::new(addr, start, Size::new(900, 600), Theme::Light)
    }

    fn settle(&mut self) {
        let until = Instant::now() + Duration::from_secs(30);
        self.shell.frame();
        let mut still = 0;
        while still < 60 {
            assert!(Instant::now() < until, "it never ended");
            let next = self.shell.poll(&mut self.screen);
            still = match next {
                _ if self.shell.is_loading() => 0,
                None => still + 3,
                Some(d) if d >= Duration::from_millis(100) => still + 1,
                Some(_) => 0,
            };
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn go(&mut self, to: &str) {
        self.shell.apply(AppRequest::Navigate(to.into()));
        self.settle();
    }
}

/// Everything that a page can leave with a browser, tried by a stranger that both sites have
/// in a frame. It says what it finds, and then leaves its mark everywhere.
const STRANGER: &str = "<!doctype html><script>
const found = [], has = (name, is) => { if (is) found.push(name) };
const asked = r => new Promise((yes, no) => { r.onsuccess = () => yes(r.result); r.onerror = no });
const text = at => fetch(at).then(r => r.text());
(async () => {
  has('cookie', document.cookie.includes('mark'));
  document.cookie = 'mark=1; max-age=9999';
  has('localStorage', localStorage.mark); localStorage.mark = 1;
  has('sessionStorage', sessionStorage.mark); sessionStorage.mark = 1;
  has('name', name.includes('mark')); name = 'mark';
  const open = indexedDB.open('mark');
  open.onupgradeneeded = () => { open.result.createObjectStore('s') };
  const db = await asked(open), all = db.transaction('s', 'readwrite').objectStore('s');
  has('indexedDB', await asked(all.count())); await asked(all.put(1, 1)); db.close();
  has('kept', await text('/kept') === '1' && localStorage.been);
  await text('/tagged');
  localStorage.been = 1;
  if (self.caches) { const c = await caches.open('m');
    has('caches', await c.match('/m')); await c.put('/m', new Response('1')) }
  has('opener', self.opener); has('referrer', document.referrer.includes('secret'));
  await fetch('/found?' + found.join());
})().catch(e => fetch('/found?' + e));
</script>";

const HTML: &str = "200 OK\r\nContent-Type: text/html\r\n";

fn two_sites(at: &str, before: usize) -> (String, String) {
    let (head, body) = match at {
        "a.test/secret" | "c.test/secret" => (HTML, "<iframe src=//stranger.test/></iframe>"),
        "stranger.test/" => (HTML, STRANGER),
        "stranger.test/kept" => {
            let head = "200 OK\r\nCache-Control: max-age=9999\r\n";
            return (head.into(), before.to_string());
        }
        "stranger.test/tagged" => {
            let head = "200 OK\r\nETag: \"mark\"\r\nCache-Control: no-cache\r\n";
            (head, "1")
        }
        _ => ("404 Not Found\r\n", ""),
    };
    (head.into(), body.into())
}

/// What was said at an address, each time.
fn said(log: &Log, at: &str) -> Vec<String> {
    let log = log.lock().unwrap();
    let all = log.iter().filter_map(|l| l.0.strip_prefix(at));
    all.map(str::to_owned).collect()
}

#[test]
fn nothing_a_stranger_leaves_on_one_site_is_there_on_another() {
    let (addr, log) = serve(two_sites);
    let mut r = Reader::at(addr, &["http://a.test/secret"]);
    r.go("http://c.test/secret");
    // Back where it was, it finds it all: it is looked for in the right way.
    r.go("http://a.test/secret");
    let all = "cookie,localStorage,sessionStorage,indexedDB,kept";
    assert_eq!(said(&log, "stranger.test/found?"), ["", "", all]);
    let log = log.lock().unwrap();
    let tagged = log.iter().filter(|l| l.0.ends_with("/tagged"));
    let told: Vec<_> = tagged.map(|l| l.1.contains("If-None-Match")).collect();
    assert_eq!(told, [false, false, true]);
    // Nor is it told more of where it is than which site.
    assert!(
        !log.iter()
            .any(|l| l.1.contains("/secret\r\n") && l.0.starts_with("stranger"))
    );
}

/// The same stranger on two sites that are open at once: one calls, the other listens.
const CALLER: &str = "<!doctype html><script>
const heard = [], say = () => fetch('/heard?' + heard.join());
const all = new BroadcastChannel('all');
all.onmessage = e => heard.push('channel ' + e.data);
addEventListener('storage', e => heard.push('storage'));
navigator.locks.request('one', { ifAvailable: true }, l => {
  heard.push(l ? 'free' : 'taken'); return new Promise(() => {}) });
setTimeout(() => { all.postMessage('mark'); localStorage.mark = Math.random() }, 200);
setTimeout(say, 500);
</script>";

fn two_at_once(at: &str, _: usize) -> (String, String) {
    let frame = "<iframe src=//stranger.test/></iframe>";
    let (head, body) = match at {
        "a.test/" | "c.test/" => (HTML, frame),
        "b.test/" => (
            HTML,
            "<iframe src=//stranger.test/></iframe><iframe src=//stranger.test/?2>",
        ),
        _ if at.starts_with("stranger.test/heard") => ("204 No Content\r\n", ""),
        _ => (HTML, CALLER),
    };
    (head.into(), body.into())
}

#[test]
fn a_stranger_on_two_open_sites_does_not_hear_itself() {
    let (addr, log) = serve(two_at_once);
    let _r = Reader::at(addr, &["http://a.test/", "http://c.test/"]);
    assert_eq!(said(&log, "stranger.test/heard?"), ["free", "free"]);
    // Twice on one site it does, so it is listened for in the right way.
    let (addr, log) = serve(two_at_once);
    let _r = Reader::at(addr, &["http://b.test/"]);
    let heard = said(&log, "stranger.test/heard?").join(";");
    for what in ["taken", "channel", "storage"] {
        assert!(heard.contains(what), "{what}: {heard}");
    }
}

/// What scripts that tell readers apart ask of a browser.
const ASKS: &str = "<!doctype html><body><script>
const n = navigator, s = screen, all = {};
const put = (k, f) => { try { all[k] = String(f()) } catch (e) { all[k] = e.name } };
for (const k of ['userAgent', 'appVersion', 'platform', 'vendor', 'language', 'languages',
  'hardwareConcurrency', 'deviceMemory', 'maxTouchPoints', 'cookieEnabled', 'doNotTrack',
  'webdriver', 'pdfViewerEnabled', 'onLine', 'connection', 'oscpu', 'buildID', 'productSub',
  'getBattery', 'getGamepads', 'mediaDevices', 'userAgentData', 'keyboard', 'gpu', 'usb',
  'bluetooth', 'storage', 'globalPrivacyControl']) put('navigator.' + k, () => n[k]);
put('plugins', () => n.plugins.length); put('mimeTypes', () => n.mimeTypes.length);
for (const k in s) put('screen.' + k, () => s[k]);
for (const k of ['devicePixelRatio', 'screenX', 'screenY', 'outerWidth', 'outerHeight',
  'innerWidth', 'innerHeight', 'history']) put(k, () => k === 'history' ? history.length : window[k]);
put('zone', () => Intl.DateTimeFormat().resolvedOptions().timeZone);
put('locale', () => Intl.DateTimeFormat().resolvedOptions().locale);
put('offset', () => new Date(2026, 6, 1).getTimezoneOffset());
put('date', () => new Date(0).toString());
for (const q of ['(prefers-color-scheme: dark)', '(prefers-reduced-motion: reduce)',
  '(prefers-contrast: more)', '(forced-colors: active)', '(inverted-colors: inverted)',
  '(pointer: fine)', '(hover: hover)', '(any-pointer: coarse)', '(color-gamut: p3)',
  '(dynamic-range: high)', '(monochrome)', '(min-resolution: 1.01dppx)',
  '(prefers-reduced-transparency: reduce)', '(prefers-reduced-data: reduce)',
  '(display-mode: browser)', '(update: fast)', '(scripting: enabled)'])
  put(q, () => matchMedia(q).matches);
const span = document.createElement('span');
span.textContent = 'mmmmmmmmmmlli'; span.style.fontSize = '72px'; document.body.append(span);
const wide = f => { span.style.fontFamily = f; return span.getBoundingClientRect().width };
const usual = wide('monospace');
for (const f of ['Arial', 'Segoe UI', 'DejaVu Sans', 'Liberation Sans', 'Noto Sans', 'Ubuntu',
  'Calibri', 'Cantarell', 'Comic Sans MS', 'Times New Roman'])
  put('font ' + f, () => wide('\"' + f + '\", monospace') !== usual);
span.style.fontFamily = '';
const bar = document.createElement('div'); bar.style.cssText = 'overflow: scroll; width: 99px';
document.body.append(bar); put('bar', () => bar.offsetWidth - bar.clientWidth);
span.style.color = 'Highlight'; put('system colour', () => getComputedStyle(span).color);
const c = document.createElement('canvas'), d = c.getContext('2d');
d.fillText('How are you?', 9, 9); put('canvas', () => c.toDataURL().length > 99);
put('webgl', () => c.cloneNode().getContext('webgl'));
put('audio', () => typeof AudioContext); put('speech', () => typeof speechSynthesis);
put('rtc', () => typeof RTCPeerConnection);
put('clock', () => { const t = new Set(); for (let i = 0; i < 9999; i++) t.add(performance.now() * 10 % 1);
  return t.size });
put('memory', () => performance.memory);
fetch('/told', { method: 'POST', body: Object.entries(all).map(e => e.join(': ')).join('\\n') });
</script>";

fn asks(at: &str, _: usize) -> (String, String) {
    let body = if at.ends_with('/') { ASKS } else { "" };
    (HTML.into(), body.into())
}

fn told(size: Size, theme: Theme) -> String {
    let (addr, log) = serve(asks);
    let _r = Reader::new(addr, &["http://a.test/"], size, theme);
    let log = log.lock().unwrap();
    let told = log.iter().find(|l| l.0 == "a.test/told");
    let told = told.and_then(|l| l.1.split_once("\r\n\r\n"));
    told.map(|t| t.1.to_owned()).unwrap_or_default()
}

/// What every reader's browser says, but for how large the page is shown.
const TOLD: &str = "\
navigator.userAgent: Mozilla/5.0
navigator.appVersion: 5.0
navigator.platform: 
navigator.vendor: 
navigator.language: en-US
navigator.languages: en-US
navigator.hardwareConcurrency: 4
navigator.deviceMemory: undefined
navigator.maxTouchPoints: 0
navigator.cookieEnabled: true
navigator.doNotTrack: undefined
navigator.webdriver: false
navigator.pdfViewerEnabled: false
navigator.onLine: true
navigator.connection: undefined
navigator.oscpu: undefined
navigator.buildID: undefined
navigator.productSub: 20030107
navigator.getBattery: undefined
navigator.getGamepads: undefined
navigator.mediaDevices: undefined
navigator.userAgentData: undefined
navigator.keyboard: undefined
navigator.gpu: undefined
navigator.usb: undefined
navigator.bluetooth: undefined
navigator.storage: [object StorageManager]
navigator.globalPrivacyControl: undefined
plugins: 0
mimeTypes: 0
screen.availWidth: WIDE
screen.availHeight: TALL
screen.width: WIDE
screen.height: TALL
screen.colorDepth: 24
screen.pixelDepth: 24
screen.orientation: [object ScreenOrientation]
devicePixelRatio: 1
screenX: 0
screenY: 0
outerWidth: WIDE
outerHeight: TALL
innerWidth: WIDE
innerHeight: TALL
history: 1
zone: UTC
locale: en-US
offset: 0
date: Thu Jan 01 1970 00:00:00 GMT+0000 (Coordinated Universal Time)
(prefers-color-scheme: dark): false
(prefers-reduced-motion: reduce): false
(prefers-contrast: more): false
(forced-colors: active): false
(inverted-colors: inverted): false
(pointer: fine): true
(hover: hover): true
(any-pointer: coarse): false
(color-gamut: p3): false
(dynamic-range: high): false
(monochrome): false
(min-resolution: 1.01dppx): false
(prefers-reduced-transparency: reduce): false
(prefers-reduced-data: reduce): false
(display-mode: browser): true
(update: fast): true
(scripting: enabled): true
font Arial: false
font Segoe UI: false
font DejaVu Sans: false
font Liberation Sans: false
font Noto Sans: true
font Ubuntu: false
font Calibri: false
font Cantarell: false
font Comic Sans MS: false
font Times New Roman: false
bar: 0
system colour: rgb(0, 65, 198)
canvas: true
webgl: null
audio: undefined
speech: undefined
rtc: undefined
clock: 1
memory: undefined";

#[test]
fn a_page_is_told_nothing_that_tells_readers_apart() {
    let sized = |w: i32, h: i32| {
        let lines = TOLD.lines().map(|l| match l.split_once(": ") {
            Some((k, "WIDE")) => format!("{k}: {w}"),
            Some((k, "TALL")) => format!("{k}: {h}"),
            _ => l.to_owned(),
        });
        lines.collect::<Vec<_>>().join("\n")
    };
    let of = told(Size::new(900, 600), Theme::Light);
    assert_eq!(of, sized(900, 508), "{of}");
    let of = told(Size::new(1300, 800), Theme::Dark);
    assert_eq!(of, sized(1300, 708), "{of}");
}

#[test]
fn nobody_is_asked_before_the_reader_goes_somewhere() {
    let (addr, log) = serve(two_sites);
    let _r = Reader::at(addr, &[]);
    assert!(log.lock().unwrap().is_empty());
}
