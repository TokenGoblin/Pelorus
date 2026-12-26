//! What the tests of the window share: a page as it is once all of it is here.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use px_page::Local;
use px_page::page::Resources;
use px_paint::raster::Canvas;
use px_shell::web::Net;
use px_shell::{Location, Shell, Target};
use px_ui::PlatformConfig;
use px_ui::geom::{Rect, Size};
use px_ui::input::{Button, CursorShape, Event, PointerEvent, PointerKind, WindowAction};
use px_ui::platform::{PlatformError, PlatformWindow};
use px_ui::theme::Theme;

pub struct Page {
    pub source: String,
    pub res: Resources,
    pub failed: bool,
}

/// The operating system's half of a window, where nobody looks at it.
struct Nothing;

impl PlatformWindow for Nothing {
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
    fn window_action(&mut self, _: WindowAction) {}
    fn request_redraw(&mut self) {}
}

/// A window with one tab, over pages in this process.
pub fn window(net: Net, start: &[Target]) -> (Shell, Local) {
    let pages = Local::default();
    let s = Shell::new(
        Size::new(900, 600),
        PlatformConfig::desktop(),
        Theme::Light,
        start,
        net,
        Box::new(pages.clone()),
    );
    (s, pages)
}

/// Press the page there, as a reader does.
pub fn press(s: &mut Shell, x: i32, y: i32) {
    let v = s.view();
    let kinds = [
        PointerKind::Move,
        PointerKind::Down(Button::Primary),
        PointerKind::Up(Button::Primary),
    ];
    for kind in kinds {
        let at = PointerEvent::new(v.x + x, v.y + y, kind);
        s.handle(&mut Nothing, Event::Pointer(at));
    }
}

/// Look once at what is new.
pub fn poll(s: &mut Shell) {
    s.poll(&mut Nothing);
}

/// Go on until everything of the page is here.
pub fn settle(s: &mut Shell) {
    let since = Instant::now();
    s.frame();
    while s.is_loading() {
        assert!(since.elapsed() < Duration::from_secs(30), "still loading");
        std::thread::sleep(Duration::from_millis(1));
        s.poll(&mut Nothing);
    }
}

fn load(net: Net, at: Target) -> Page {
    let (mut s, pages) = window(net, &[at]);
    settle(&mut s);
    let (source, res) = pages.look(s.page().unwrap(), |v| {
        let (source, res) = v.loaded();
        (source.to_string(), res.clone())
    });
    Page {
        source,
        res,
        failed: s.has_failed(),
    }
}

/// A page from a file.
pub fn file(path: PathBuf) -> Page {
    load(Net::default(), Location::File(path).into())
}

/// A page from the web.
pub fn web(net: Net, url: &str) -> Page {
    load(net, Target::web(url))
}

/// Close a window, and wait until its profile is nobody's: a load that nobody wants any more has
/// it until it is done.
pub fn close(s: Shell, profile: &Path) {
    drop(s);
    let end = Instant::now() + Duration::from_secs(20);
    while let Err(px_store::profile::ProfileError::InUse) =
        px_store::profile::Profile::open(profile)
    {
        assert!(Instant::now() < end, "somebody keeps the profile");
        std::thread::sleep(Duration::from_millis(5));
    }
}
