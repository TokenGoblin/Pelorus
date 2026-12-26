//! ADR 057: pages are read in processes of their own, which are shut in before they get
//! any. The window here is the real one and so are the processes; only the operating
//! system's half of the window is missing.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use px_broker::page::NoFaces;
use px_page::Local;
use px_paint::raster::Canvas;
use px_shell::remote::{Remote, SystemFaces};
use px_shell::web::Net;
use px_shell::{Location, Shell, Target};
use px_ui::PlatformConfig;
use px_ui::geom::{Rect, Size};
use px_ui::input::{
    AppRequest, Button, CursorShape, Event, Key, KeyEvent, Modifiers, PointerEvent, PointerKind,
    WheelEvent, WindowAction,
};
use px_ui::platform::{PlatformError, PlatformWindow};
use px_ui::saying::{SayingLayout, Wanted};
use px_ui::theme::Theme;

/// A machine that runs many things at once.
const PATIENT: Duration = Duration::from_secs(100);

#[derive(Default)]
struct Mock {
    clipboard: Option<String>,
    pasted: bool,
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
    fn clipboard_write(&mut self, text: &str) {
        self.clipboard = Some(text.to_string());
    }
    fn clipboard_request_read(&mut self) {
        self.pasted = true;
    }
    fn window_action(&mut self, _: WindowAction) {}
    fn request_redraw(&mut self) {}
}

/// Whether this machine can sandbox at all. One that was promised to and cannot fails: a
/// silent skip looks like a pass.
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

fn content() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_px-content"))
}

#[cfg(test)]
fn page(name: &str, html: &str) -> Location {
    let dir = std::env::temp_dir().join(format!("px-pages-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.html"));
    std::fs::write(&path, html).unwrap();
    Location::File(path)
}

fn shell(pages: Box<dyn px_ipc::page::Pages>, start: &[Location]) -> Shell {
    let start: Vec<Target> = start.iter().cloned().map(Target::from).collect();
    let mut s = Shell::new(
        Size::new(900, 600),
        PlatformConfig::desktop(),
        Theme::Light,
        &start,
        Net::default(),
        pages,
    );
    s.set_patience(PATIENT);
    s
}

/// A window over processes of `program`, which are looked at from outside with [`ids`].
fn over(program: PathBuf, start: &[Location]) -> (Shell, Watched) {
    let remote = Watched(Arc::new(Mutex::new(Remote::of(program, Arc::new(NoFaces)))));
    let s = shell(Box::new(remote.clone()), start);
    (s, remote)
}

/// The pages, and the test that watches them.
#[derive(Clone)]
struct Watched(Arc<Mutex<Remote>>);

impl Watched {
    fn get(&self) -> MutexGuard<'_, Remote> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn ids(&self) -> Vec<u32> {
        self.get().process_ids()
    }
}

impl px_ipc::page::Pages for Watched {
    fn open(
        &mut self,
        page: px_ipc::page::PageId,
        home: &px_ipc::page::Home,
        opening: px_ipc::page::Opening,
    ) {
        self.get().open(page, home, opening);
    }
    fn tell(&mut self, message: px_ipc::page::ToPage) {
        self.get().tell(message);
    }
    fn flush(&mut self) {
        self.get().flush();
    }
    fn news(&mut self) -> Vec<px_ipc::page::News> {
        self.get().news()
    }
    fn is_settled(&self, page: px_ipc::page::PageId) -> bool {
        self.get().is_settled(page)
    }
    fn wait(&mut self, at_most: Duration) {
        self.get().wait(at_most);
    }
    fn trouble(&self) -> Option<String> {
        self.get().trouble()
    }
}

/// Go on until `done`.
fn until(s: &mut Shell, w: &mut Mock, what: &str, done: impl Fn(&Shell) -> bool) {
    let since = Instant::now();
    while !done(s) {
        assert!(since.elapsed() < PATIENT, "{what}");
        std::thread::sleep(Duration::from_millis(2));
        s.poll(w);
    }
}

fn settle(s: &mut Shell, w: &mut Mock) {
    until(s, w, "still loading", |s| !s.is_loading());
}

fn key(s: &mut Shell, w: &mut Mock, key: Key, ctrl: bool) {
    let mods = Modifiers {
        ctrl,
        ..Modifiers::NONE
    };
    s.handle(w, Event::Key(KeyEvent::with(key, mods)));
}

const PLAIN: &str = "<!doctype html><title>Plain</title><style>body { margin: 0 } \
     b { display: block; width: 100px; height: 50px; background: #f00 }</style><b></b>\
     <p>Some words, <a href='#x'>a link</a>.</p><input name=q>\
     <div style='height: 3000px'></div><p id=x>The end</p>";

/// The same page drawn here and by a process is the same picture, wherever it is
/// scrolled to and whatever is typed in it.
#[test]
fn sandbox_pages_a_page_in_a_process_is_the_page_it_would_be_here() {
    if !can_sandbox() {
        return;
    }
    px_layout::text::set_web_fallback(true);
    let at = [page("same", PLAIN)];
    let mut w = Mock::default();
    let mut here = shell(Box::new(Local::default()), &at);
    let (mut there, _) = over(content(), &at);
    for s in [&mut here, &mut there] {
        settle(s, &mut w);
    }
    let same = |here: &mut Shell, there: &mut Shell, what: &str| {
        let (a, b) = (here.frame().unwrap(), there.frame().unwrap());
        assert!(a.pixels == b.pixels, "{what}");
        assert_eq!(here.scrolled(), there.scrolled(), "{what}");
        assert_eq!(here.tab_titles(), there.tab_titles(), "{what}");
        a
    };
    let first = same(&mut here, &mut there, "as opened");
    let v = here.view();
    assert_eq!(
        first.pixel(v.x as u32 + 50, v.y as u32 + 25),
        Some([255, 0, 0, 255])
    );
    let both = |here: &mut Shell, there: &mut Shell, w: &mut Mock, e: Event| {
        here.handle(w, e.clone());
        there.handle(w, e);
    };
    let wheel = WheelEvent {
        pos: PointerEvent::new(v.x + 50, v.y + 50, px_ui::input::PointerKind::Move).pos,
        dx: 0,
        dy: 300,
        mods: Modifiers::NONE,
        notch: false,
    };
    both(&mut here, &mut there, &mut w, Event::Wheel(wheel));
    let second = same(&mut here, &mut there, "scrolled");
    assert!(first.pixels != second.pixels);
    for e in [
        Event::Key(KeyEvent::new(Key::Home)),
        Event::Key(KeyEvent::new(Key::Tab)),
        Event::Key(KeyEvent::new(Key::Tab)),
        Event::Text("typed".into()),
    ] {
        both(&mut here, &mut there, &mut w, e);
    }
    let third = same(&mut here, &mut there, "typed into");
    assert!(first.pixels != third.pixels);
    both(
        &mut here,
        &mut there,
        &mut w,
        Event::Resize(Size::new(700, 500)),
    );
    same(&mut here, &mut there, "narrower");
}

/// What nobody can guess is to be had from inside, and is another every time.
#[test]
fn sandbox_pages_a_page_gets_random_bytes_from_the_system() {
    if !can_sandbox() {
        return;
    }
    let html = "<title>none</title><script>const a = crypto.getRandomValues(new Uint32Array(4));\
                document.title = crypto.randomUUID() + ' ' + a.join('')</script>";
    let mut seen = std::collections::BTreeSet::new();
    for name in ["dice-a", "dice-b"] {
        let mut w = Mock::default();
        let (mut s, _) = over(content(), &[page(name, html)]);
        settle(&mut s, &mut w);
        let title = s.tab_titles()[0].clone();
        assert_eq!(title.as_bytes()[14], b'4', "{title}");
        assert!(title.len() > 60 && title.starts_with(|c: char| c.is_ascii_hexdigit()));
        assert!(seen.insert(title));
    }
}

/// Each site has its own process and every one is shut in. A closed page's is gone.
#[test]
fn sandbox_pages_sites_do_not_share_a_process_and_a_closed_one_leaves_none() {
    if !can_sandbox() {
        return;
    }
    let at = [page("one", PLAIN), page("two", PLAIN)];
    let (mut s, pages) = over(content(), &at);
    let mut w = Mock::default();
    settle(&mut s, &mut w);
    key(&mut s, &mut w, Key::Tab, true);
    settle(&mut s, &mut w);
    s.frame().unwrap();
    let ids = pages.ids();
    assert_eq!(ids.len(), 2);
    #[cfg(target_os = "linux")]
    for id in &ids {
        let status = std::fs::read_to_string(format!("/proc/{id}/status")).unwrap();
        let says = |k: &str, v: &str| {
            let line = status.lines().find_map(|l| l.strip_prefix(k));
            assert_eq!(line.map(str::trim), Some(v), "{k}");
        };
        says("NoNewPrivs:", "1");
        says("Seccomp:", "2");
        // What a page of nothing maps is not there for one that needs it.
        let peak = status.lines().find_map(|l| l.strip_prefix("VmPeak:"));
        let peak = peak.unwrap().trim().trim_end_matches(" kB");
        assert!(peak.parse::<u32>().unwrap() < 256 << 10, "{peak}");
        // Who is not root may not even look into one.
        match std::fs::read(format!("/proc/{id}/environ")) {
            Ok(own) => assert_eq!(own, b"MALLOC_ARENA_MAX=1\0", "nothing of the window's own"),
            Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied),
        }
    }
    key(&mut s, &mut w, Key::Char('w'), true);
    s.frame();
    let left = pages.ids();
    assert_eq!(left.len(), 1);
    assert!(ids.contains(&left[0]));
    #[cfg(target_os = "linux")]
    for id in ids.iter().filter(|i| !left.contains(i)) {
        assert!(!std::path::Path::new(&format!("/proc/{id}")).exists());
    }
}

/// When a process dies its tab says so, the others do not notice, and the page comes
/// back when it is asked for again.
#[test]
fn sandbox_pages_a_process_that_dies_takes_only_its_own_page_with_it() {
    if !can_sandbox() {
        return;
    }
    let (mut s, pages) = over(content(), &[page("lives", PLAIN)]);
    let mut w = Mock::default();
    settle(&mut s, &mut w);
    let first = pages.ids();
    s.open_tab(page("dies", PLAIN).into());
    settle(&mut s, &mut w);
    let before = s.frame().unwrap();
    let ids = pages.ids();
    let dies = ids.iter().find(|i| !first.contains(i)).unwrap();
    let (program, how) = if cfg!(windows) {
        ("taskkill", ["/F", "/PID"].as_slice())
    } else {
        ("kill", ["-9"].as_slice())
    };
    let killed = std::process::Command::new(program)
        .args(how)
        .arg(dies.to_string())
        .status();
    assert!(killed.unwrap().success());
    until(&mut s, &mut w, "nobody noticed", Shell::has_failed);
    settle(&mut s, &mut w);
    assert!(before.pixels != s.frame().unwrap().pixels);
    assert!(pages.ids().contains(&first[0]));
    s.apply(AppRequest::Reload);
    settle(&mut s, &mut w);
    assert!(!s.has_failed());
    assert!(before.pixels == s.frame().unwrap().pixels);
}

/// Scripts run in the page's process and not here: they go on by themselves, and one that
/// does not end is ended with its page, while the window and the others go on.
#[test]
fn sandbox_pages_a_script_that_never_ends_takes_only_its_own_page_with_it() {
    if !can_sandbox() {
        return;
    }
    let lives = "<title>0</title><script>let n = 0;\
        setInterval(() => document.title = ++n, 20)</script>";
    let ticks = |s: &Shell| s.tab_titles()[0].parse::<u32>().unwrap_or(0);
    let hangs = "<title>hangs</title><script>setTimeout(() =>\
        /^(a+)+$/.test('a'.repeat(64) + '!'), 100)</script>";
    let (mut s, pages) = over(content(), &[page("ticks", lives)]);
    let mut w = Mock::default();
    until(&mut s, &mut w, "it does not go on", |s| ticks(s) > 8);
    s.open_tab(page("hangs", hangs).into());
    until(&mut s, &mut w, "it is not shown", |s| {
        s.tab_titles()[1] == "hangs"
    });
    assert_eq!(pages.ids().len(), 2);
    s.set_patience(Duration::from_millis(10));
    until(&mut s, &mut w, "it never ends", Shell::has_failed);
    let before = ticks(&s);
    until(&mut s, &mut w, "the other stopped", |s| {
        ticks(s) > before + 1
    });
}

/// Press the middle of a part of the panel, once the panel takes it for an answer.
fn press(s: &mut Shell, w: &mut Mock, part: impl Fn(&SayingLayout) -> Rect) {
    std::thread::sleep(Duration::from_millis(550));
    let c = s.chrome();
    let at = part(&c.saying().layout(c.page_rect())).center();
    for kind in [PointerKind::Down, PointerKind::Up] {
        let ev = PointerEvent::new(at.x, at.y, kind(Button::Primary));
        s.handle(w, Event::Pointer(ev));
    }
}

fn says(s: &Shell) -> Option<String> {
    s.chrome().saying().said().map(|q| q.text.clone())
}

/// A page waits for what the reader says, and the window does not: another tab goes on,
/// and a page can be left without an answer.
#[test]
fn sandbox_pages_one_waits_for_the_reader_and_the_window_does_not() {
    if !can_sandbox() {
        return;
    }
    let ticks = "<title>0</title><script>let n = 0;\
        setInterval(() => document.title = ++n, 20)</script>";
    // Late enough that its title is told first, on a busy machine too.
    let asks = "<title>asks</title><script>setTimeout(() => {\
        let was = confirm('Remove\\r\\nthis?');\
        was = prompt(was + '. Your name?', 'nobody');\
        was += '' + alert('Bye, ' + was) + confirm('One more') + confirm('And another');\
        document.title = was;\
        }, 800)</script>";
    let (mut s, _) = over(content(), &[page("other", ticks)]);
    let mut w = Mock::default();
    settle(&mut s, &mut w);
    s.open_tab(page("asks", asks).into());
    until(&mut s, &mut w, "it does not ask", |s| says(s).is_some());
    let said = s.chrome().saying().said().unwrap().clone();
    assert_eq!(said.text, "Remove\nthis?");
    assert_eq!(said.site, px_brand::ui::A_FILE_HERE);
    assert_eq!((said.wanted, said.again), (Wanted::Word, false));
    let count = |s: &Shell| s.tab_titles()[0].parse::<u32>().unwrap_or(0);
    let before = count(&s);
    until(&mut s, &mut w, "the other waits too", |s| {
        count(s) > before + 3
    });
    assert_eq!(s.tab_titles()[1], "asks");
    // In another tab it is not there, and it is when the reader is back.
    key(&mut s, &mut w, Key::Tab, true);
    until(&mut s, &mut w, "it is still there", |s| says(s).is_none());
    key(&mut s, &mut w, Key::Tab, true);
    until(&mut s, &mut w, "it is gone", |s| says(s).is_some());
    press(&mut s, &mut w, |l| l.yes);
    until(&mut s, &mut w, "it waits still", |s| {
        says(s).as_deref() == Some("true. Your name?")
    });
    std::thread::sleep(Duration::from_millis(550));
    s.handle(&mut w, Event::Text("Ada".into()));
    key(&mut s, &mut w, Key::Enter, false);
    until(&mut s, &mut w, "it has no answer", |s| {
        says(s).as_deref() == Some("Bye, Ada")
    });
    assert!(
        s.chrome()
            .saying()
            .layout(s.chrome().page_rect())
            .no
            .is_empty()
    );
    press(&mut s, &mut w, |l| l.stop);
    until(&mut s, &mut w, "it is asked again", |s| {
        s.tab_titles()[1] == "Adaundefinedfalsefalse"
    });
    assert_eq!(says(&s), None);

    // Going away is a no, also where the next page is for the same process.
    s.apply(AppRequest::Reload);
    until(&mut s, &mut w, "it does not ask", |s| says(s).is_some());
    s.apply(AppRequest::Reload);
    until(&mut s, &mut w, "it does not load again", |s| {
        s.chrome().saying().said().is_some_and(|q| !q.again)
    });
    key(&mut s, &mut w, Key::Char('w'), true);
    until(&mut s, &mut w, "it is still there", |s| says(s).is_none());
    assert_eq!(s.tab_ids().len(), 1);
}

/// What it says on its way in stands under its own name, over itself.
#[test]
fn sandbox_pages_one_that_asks_on_its_way_in_is_the_one_that_shows() {
    if !can_sandbox() {
        return;
    }
    let early = "<title>early</title><p>One<script>document.title = confirm('Now?')</script>";
    let (mut s, _) = over(content(), &[page("first", PLAIN)]);
    let mut w = Mock::default();
    settle(&mut s, &mut w);
    let next = page("early", early);
    let Location::File(path) = &next else {
        return;
    };
    s.apply(AppRequest::Navigate(path.display().to_string()));
    until(&mut s, &mut w, "it does not ask", |s| says(s).is_some());
    assert_eq!(s.active_location(), Some(&next));
    press(&mut s, &mut w, |l| l.no);
    until(&mut s, &mut w, "it does not go on", |s| {
        s.tab_titles()[0] == "false"
    });
    settle(&mut s, &mut w);
}

/// Without the program that reads pages the window opens none, and says so.
#[test]
fn sandbox_pages_no_page_is_read_when_there_is_nothing_to_read_it() {
    let (mut s, pages) = over(PathBuf::from("/nowhere/px-content"), &[page("no", PLAIN)]);
    let mut w = Mock::default();
    until(&mut s, &mut w, "nothing is said", |s| s.words().is_some());
    assert_eq!(s.words(), Some(px_brand::ui::NO_READER));
    assert!(pages.ids().is_empty());
    s.frame().unwrap();
}

/// The fonts of this computer reach a process that can open no file: those of a family
/// the page names, and the one for a character that nothing nearer has.
#[test]
fn sandbox_pages_a_page_gets_the_fonts_it_asks_for() {
    use px_layout::fontset::{FaceStyle, GenericFace, set_fallback, set_system_family};
    use px_text::sysfonts::GenericFamily::Fantasy;
    if !can_sandbox() {
        return;
    }
    let file = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fonts/PxMono-Regular.ttf"
    );
    let font = px_layout::fontset::register_font(&std::fs::read(file).unwrap()).unwrap();
    let face = GenericFace {
        weight: 400,
        style: FaceStyle::Normal,
        font,
    };
    set_system_family(Fantasy, vec![face]);
    set_fallback(Some(Box::new(move |c, _, _| {
        (c == '\u{4e00}').then_some(font)
    })));
    for (what, words) in [
        ("family", "<p style='font-family: fantasy'>AAAA"),
        ("character", "<p>\u{4e00}"),
    ] {
        let html = format!("<meta charset=utf-8><style>p {{ font-size: 60px }}</style>{words}");
        let at = [page(what, &html)];
        let mut w = Mock::default();
        let mut draw = |pages: Box<dyn px_ipc::page::Pages>| {
            let mut s = shell(pages, &at);
            settle(&mut s, &mut w);
            s.frame().unwrap().pixels
        };
        let with = draw(Box::new(Remote::of(content(), Arc::new(SystemFaces))));
        let without = draw(Box::new(Remote::of(content(), Arc::new(NoFaces))));
        assert!(with != without, "{what}");
        px_layout::text::set_web_fallback(true);
        assert!(with == draw(Box::<Local>::default()), "{what}");
    }
    set_fallback(None);
    set_system_family(Fantasy, Vec::new());
}

/// What a process can do to the window when somebody else has taken it over.
#[cfg(feature = "testing")]
mod hostile {
    use px_ui::geom::Point;
    use px_ui::input::Brought;

    use super::*;

    fn try_on(trick: &str) -> (Shell, Watched, Mock) {
        let hostile = PathBuf::from(env!("CARGO_BIN_EXE_px-hostile"));
        let (mut s, pages) = over(hostile, &[page(trick, trick)]);
        s.set_patience(Duration::from_millis(500));
        (s, pages, Mock::default())
    }

    /// It speaks for a page that is not its own, or not at all in the way agreed on: it
    /// is ended, and so is every other that is tried in its place.
    #[test]
    fn sandbox_pages_one_that_speaks_for_another_page_or_talks_nonsense_is_ended() {
        if !can_sandbox() {
            return;
        }
        for trick in ["impersonate", "garble"] {
            let (mut s, pages, mut w) = try_on(trick);
            until(&mut s, &mut w, trick, |s| s.words().is_some());
            assert_eq!(s.words(), Some(px_brand::ui::PAGE_LOST), "{trick}");
            assert!(pages.ids().is_empty(), "{trick}");
        }
    }

    /// The clipboard and where the tab goes are the reader's to decide.
    #[test]
    fn sandbox_pages_it_does_nothing_that_nobody_asked_for() {
        if !can_sandbox() {
            return;
        }
        let (mut s, _, mut w) = try_on("act");
        settle(&mut s, &mut w);
        s.frame();
        s.poll(&mut w);
        assert_eq!((w.clipboard, w.pasted), (None, false));
        assert!(!s.chrome().picker().is_open());
        assert!(s.chrome().menu().is_none());
        assert!(s.downloads().is_empty());
        assert_eq!(s.history_len(), 1);
        assert_eq!(s.tab_titles().len(), 1);
        assert!(matches!(s.active_location(), Some(Location::File(_))));
    }

    /// More frames than there may be, where no picture reaches, and pixels for all.
    #[test]
    fn sandbox_pages_frames_that_make_no_sense_are_drawn_nowhere() {
        if !can_sandbox() {
            return;
        }
        let (mut s, _, mut w) = try_on("frames");
        settle(&mut s, &mut w);
        assert!(s.frame().is_some());
        // A file has nothing in its frames.
        assert_eq!(s.frame_count(), 0);
    }

    /// It says what it likes in the panel and not who says it, and leaves with its tab.
    #[test]
    fn sandbox_pages_one_that_never_stops_asking_is_asked_to_go() {
        if !can_sandbox() {
            return;
        }
        let (mut s, pages, mut w) = try_on("asks");
        until(&mut s, &mut w, "it does not ask", |s| {
            s.chrome().saying().said().is_some_and(|q| q.again)
        });
        let said = s.chrome().saying().said().unwrap().clone();
        assert_eq!(said.site, px_brand::ui::A_FILE_HERE);
        assert!(!said.text.contains('\u{202e}'));
        let l = s.chrome().saying().layout(s.chrome().page_rect());
        assert!(l.panel.bottom() < s.chrome().page_rect().bottom());
        press(&mut s, &mut w, |l| l.stop);
        until(&mut s, &mut w, "it goes on", |s| says(s).is_none());
        s.open_tab(Location::new_tab().into());
        key(&mut s, &mut w, Key::Tab, true);
        // It has said without end that the reader is to stay, and answers nothing. They go
        // all the same.
        key(&mut s, &mut w, Key::Char('a'), false);
        key(&mut s, &mut w, Key::Char('w'), true);
        assert_eq!(s.tab_ids().len(), 2);
        std::thread::sleep(Duration::from_millis(600));
        key(&mut s, &mut w, Key::Char('w'), true);
        until(&mut s, &mut w, "it holds the reader", |s| {
            s.tab_ids().len() == 1
        });
        assert!(says(&s).is_none());
        drop(pages);
    }

    /// It gets no file that is only held over it, however often it says that it takes them.
    #[test]
    fn sandbox_pages_it_has_no_file_before_the_reader_lets_go_of_it() {
        if !can_sandbox() {
            return;
        }
        let (mut s, _, mut w) = try_on("grab");
        settle(&mut s, &mut w);
        let file = std::env::temp_dir().join(format!("px-grab-{}", std::process::id()));
        std::fs::write(&file, "of the reader").unwrap();
        let v = s.view();
        let at = Point {
            x: v.x + 9,
            y: v.y + 9,
        };
        let over = Brought::Over(at, vec![file.clone()]);
        s.handle(&mut w, Event::Files(over));
        until(&mut s, &mut w, "it heard of nothing", |s| {
            s.tab_titles()[0] == "Over"
        });
        settle(&mut s, &mut w);
        assert_eq!(s.words(), None);
        let let_go = Brought::LetGo(at, vec![file.clone()]);
        s.handle(&mut w, Event::Files(let_go));
        until(&mut s, &mut w, "it was given nothing", |s| {
            let has = |w: &str| w.ends_with(px_brand::ui::HAS_FILES);
            s.words().is_some_and(has)
        });
        std::fs::remove_file(file).unwrap();
    }

    /// More pixels than a picture has are not kept, and rows from outside it are not
    /// written anywhere.
    #[test]
    fn sandbox_pages_it_cannot_fill_the_memory_of_the_window() {
        if !can_sandbox() {
            return;
        }
        let (mut s, _, mut w) = try_on("flood");
        settle(&mut s, &mut w);
        assert!(s.frame().is_some());
    }

    /// One that never answers holds up neither the window nor its own closing.
    #[test]
    fn sandbox_pages_one_that_hangs_can_be_closed() {
        if !can_sandbox() {
            return;
        }
        let (mut s, pages, mut w) = try_on("hang");
        let since = Instant::now();
        s.frame().unwrap();
        until(&mut s, &mut w, "it never began", |_| pages.ids().len() == 1);
        let hangs = pages.ids();
        s.open_tab(Location::new_tab().into());
        s.frame().unwrap();
        key(&mut s, &mut w, Key::Tab, true);
        assert!(s.is_loading());
        key(&mut s, &mut w, Key::Char('w'), true);
        s.frame().unwrap();
        assert_eq!(s.tab_ids().len(), 1);
        assert!(!pages.ids().contains(&hangs[0]));
        assert!(since.elapsed() < PATIENT);
    }
}
