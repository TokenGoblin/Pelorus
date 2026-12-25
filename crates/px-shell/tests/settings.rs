#![cfg(feature = "testing")]

//! The settings panel in the window: what a switch says, that it starts out on the
//! private side, and that only the reader moves it (ADR 055).

use std::path::{Path, PathBuf};

use px_page::Local;
use px_paint::raster::Canvas;
use px_shell::Shell;
use px_shell::web::Net;
use px_ui::PlatformConfig;
use px_ui::geom::{Rect, Size};
use px_ui::input::{
    Button, CursorShape, Event, Key, KeyEvent, Modifiers, PointerEvent, PointerKind,
};
use px_ui::platform::{PlatformError, PlatformWindow};
use px_ui::settings::{Setting, SettingRow};
use px_ui::theme::Theme;

#[derive(Default)]
struct Mock {
    cursor: Option<CursorShape>,
    clipboard: String,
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
    fn clipboard_write(&mut self, t: &str) {
        self.clipboard = t.to_string();
    }
    fn clipboard_request_read(&mut self) {}
    fn window_action(&mut self, _: px_ui::input::WindowAction) {}
    fn request_redraw(&mut self) {}
}

fn window(profile: Option<&Path>) -> (Shell, Mock) {
    let net = match profile {
        Some(p) => Net::default().with_profile(p.to_path_buf()),
        None => Net::default(),
    };
    let s = Shell::new(
        Size::new(900, 600),
        PlatformConfig::desktop(),
        Theme::Light,
        &[],
        net,
        Box::new(Local::default()),
    );
    (s, Mock::default())
}

fn key(s: &mut Shell, w: &mut Mock, key: Key, ctrl: bool) {
    let mods = Modifiers {
        ctrl,
        ..Modifiers::NONE
    };
    s.handle(w, Event::Key(KeyEvent::with(key, mods)));
    s.frame();
}

fn row(s: &Shell) -> SettingRow {
    s.chrome().settings().rows()[0].clone()
}

/// Everything the panel says about why something is not as asked.
fn trouble(s: &Shell) -> Vec<String> {
    let rows = s.chrome().settings().rows();
    rows.iter().filter_map(|r| r.trouble.clone()).collect()
}

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("px-settings-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn remembering_sites_is_off_until_the_reader_turns_it_on() {
    let dir = temp_dir("switch");
    let (mut s, mut w) = window(Some(&dir));
    key(&mut s, &mut w, Key::Char(','), true);
    let rows = s.chrome().settings().rows();
    // How the window looks is not told to anybody.
    let open = [Setting::BlockTrackers, Setting::Light];
    let private = |r: &SettingRow| r.on == open.contains(&r.setting);
    assert!(rows.iter().all(private), "each on its private side");
    let off = row(&s);
    assert!(!off.on && off.enabled && off.trouble.is_none());
    // Looking at it writes nothing, and it says what it costs before it is touched.
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    assert!(off.about.contains("not encrypted"));
    let before = s.frame().unwrap();
    key(&mut s, &mut w, Key::Enter, false);
    assert!(row(&s).on);
    assert_eq!(row(&s).about, off.about, "the same words either way");
    assert!(before.pixels != s.frame().unwrap().pixels);
    key(&mut s, &mut w, Key::Escape, false);
    assert!(!s.chrome().settings().is_open());

    // A second window can look and not change.
    let (mut other, mut v) = window(Some(&dir));
    key(&mut other, &mut v, Key::Char(','), true);
    assert!(!row(&other).enabled);
    assert_eq!(trouble(&other), [px_brand::ui::SETTINGS_ELSEWHERE]);
    drop(other);
    drop(s);

    // By the pointer, in the next one.
    let (mut s, mut w) = window(Some(&dir));
    key(&mut s, &mut w, Key::Char(','), true);
    assert!(row(&s).on);
    let at = s.chrome().settings().layout().unwrap().rows[0]
        .switch
        .center();
    for kind in [
        PointerKind::Move,
        PointerKind::Down(Button::Primary),
        PointerKind::Up(Button::Primary),
    ] {
        s.handle(&mut w, Event::Pointer(PointerEvent::new(at.x, at.y, kind)));
    }
    assert!(!row(&s).on);
    drop(s);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_window_that_keeps_nothing_says_so() {
    let (mut s, mut w) = window(None);
    key(&mut s, &mut w, Key::Char(','), true);
    assert!(!row(&s).on && !row(&s).enabled);
    assert_eq!(trouble(&s), [px_brand::ui::SETTINGS_PRIVATE]);
}

/// The window is as light as the reader wants it, and so are our own pages, which are open or
/// not. A site is told nothing of it.
#[test]
fn the_window_is_light_or_dark() {
    let dir = temp_dir("light");
    let (mut s, mut w) = window(Some(&dir));
    s.apply(px_ui::input::AppRequest::NewTab);
    let until_dark = |s: &mut Shell, w: &mut Mock, dark: bool| {
        let since = std::time::Instant::now();
        loop {
            s.poll(w);
            let cv = s.frame().unwrap();
            let v = s.view();
            let is = |x: i32, y: i32| cv.pixel(x as u32, y as u32).unwrap()[0] < 100;
            // The bar above the page, and the page of the new tab.
            if is(400, 8) == dark && is(v.x + 20, v.y + v.h - 40) == dark {
                return;
            }
            assert!(since.elapsed().as_secs() < 20, "dark: {dark}");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    let set = |s: &mut Shell, on| {
        s.apply(px_ui::input::AppRequest::Set {
            setting: Setting::Light,
            on,
        });
    };
    until_dark(&mut s, &mut w, false);
    set(&mut s, true);
    set(&mut s, false);
    until_dark(&mut s, &mut w, true);
    set(&mut s, true);
    until_dark(&mut s, &mut w, false);
    s.close();
    drop(s);
    let text = std::fs::read_to_string(dir.join(px_brand::CONFIG_DIR).join("settings")).unwrap();
    assert_eq!(text, "light-window = on\n");
    std::fs::remove_dir_all(&dir).unwrap();
}
