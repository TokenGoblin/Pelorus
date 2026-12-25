#![cfg(feature = "testing")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

//! Screens that draw everything larger: the page is drawn in the pixels there are, and is
//! told nothing else.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use px_page::Local;
use px_paint::raster::Canvas;
use px_shell::web::Net;
use px_shell::{Shell, Target};
use px_ui::PlatformConfig;
use px_ui::geom::{Rect, Scale, Size};
use px_ui::input::{
    Button, CursorShape, Event, PointerEvent, PointerKind, WheelEvent, WindowAction,
};
use px_ui::platform::{PlatformError, PlatformWindow};
use px_ui::theme::Theme;

struct Mock(Scale);

impl PlatformWindow for Mock {
    fn config(&self) -> PlatformConfig {
        PlatformConfig::desktop()
    }
    fn size(&self) -> Size {
        Size::new(900, 600)
    }
    fn scale(&self) -> Scale {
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

struct Window {
    s: Shell,
    w: Mock,
}

const PAGE: &str = "<!doctype html><title></title><style>body { margin: 0; height: 3000px }\
     #a { position: absolute; left: 100px; top: 40px; width: 20px; height: 10px;\
          background: #f00 }</style><div id=a></div><p id=c style='\
     display: grid; grid-template-columns: 10px 1fr; width: 30px; height: 10px; margin: 0;\
     position: absolute; left: 4px; transform: translate(50%, 6px)'></p><script>\
     let say = (...all) => document.title = all.join(' ');\
     say(innerWidth, innerHeight, devicePixelRatio, screen.width, a.getBoundingClientRect().x);\
     const g = getComputedStyle(c);\
     say(document.title, g.transform, g.gridTemplateColumns, g.transformOrigin, c.offsetLeft, g.left);\
     onclick = e => say(e.target.id, e.clientX, e.clientY);\
     onscroll = () => say(scrollY);\
     </script><select id=b style='position: absolute; left: 200px; top: 40px; height: 20px'\
     onchange='say(value)'><option>0<option>1<option>2<option>3<option>4</select>";

fn open(dpi: u32) -> Window {
    // One of its own each time: tests run side by side.
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("px-scale-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("page.html");
    std::fs::write(&path, PAGE).unwrap();
    // As a file is written in an address: `file:///C:/…` on Windows.
    let path = path.display().to_string().replace('\\', "/");
    let slash = if path.starts_with('/') { "" } else { "/" };
    let at = Target::from_address(&format!("file://{slash}{path}")).unwrap();
    let w = Mock(Scale::from_dpi(dpi));
    let mut s = Shell::new(
        w.size(),
        w.config(),
        Theme::Light,
        &[at],
        Net::default(),
        Box::new(Local::default()),
    );
    s.fit(&w);
    let mut all = Window { s, w };
    all.settle();
    all
}

impl Window {
    fn settle(&mut self) -> Canvas {
        let until = Instant::now() + Duration::from_secs(20);
        while let Some(wait) = self.s.poll(&mut self.w) {
            assert!(Instant::now() < until, "it never came to rest");
            std::thread::sleep(wait.min(Duration::from_millis(5)));
        }
        self.s.frame().unwrap()
    }

    fn title(&self) -> String {
        self.s.tab_titles()[self.s.active_tab()].clone()
    }

    fn does(&mut self, all: &[Event]) {
        for e in all {
            self.s.handle(&mut self.w, e.clone());
        }
        self.settle();
    }
}

#[test]
fn a_page_is_drawn_in_the_pixels_of_the_screen_and_told_nothing_of_it() {
    let said = open(96).title();
    let width = open(96).s.view().w;
    assert!(said.starts_with(&format!("{width} ")), "{said}");
    let moved = "matrix(1, 0, 0, 1, 15, 6) 10px 20px 15px 5px 4 4px";
    assert!(said.ends_with(moved), "{said}");
    for dpi in [120, 144, 168, 192, 288] {
        let mut w = open(dpi);
        let k = w.w.scale();
        assert_eq!(w.title(), said, "{dpi}");
        let canvas = w.settle();
        assert_eq!(
            (canvas.width, canvas.height),
            ((900 * k) as u32, (600 * k) as u32)
        );
        // Its edges are as sharp as they are at one to one.
        let v = w.s.view();
        let is_red = |x: i32, y: i32| {
            let p = canvas.pixel((v.x + x) as u32, (v.y + y) as u32).unwrap();
            assert!(
                p[1] == p[2] && [0, 255].contains(&p[1]),
                "{dpi}: {p:?} at {x} {y}"
            );
            p[1] == 0
        };
        let (x, y) = (100 * k, 40 * k);
        assert!(
            is_red(x, y) && is_red(x + 20 * k - 1, y + 10 * k - 1),
            "{dpi}"
        );
        assert!(!is_red(x - 1, y) && !is_red(x + 20 * k, y), "{dpi}");
        assert!(!is_red(x, y - 1) && !is_red(x, y + 10 * k), "{dpi}");
    }
}

#[test]
fn what_the_pointer_does_is_done_where_it_is_seen() {
    for dpi in [96, 120, 144, 192] {
        let mut w = open(dpi);
        // The pointer is said in logical pixels, and the view is in those of the screen.
        let (v, k) = (w.s.view(), w.w.scale());
        let (x, y) = (k.back(v.x) + 110, k.back(v.y) + 44);
        let press = [
            PointerKind::Move,
            PointerKind::Down(Button::Primary),
            PointerKind::Up(Button::Primary),
        ];
        w.does(&press.map(|kind| Event::Pointer(PointerEvent::new(x, y, kind))));
        assert_eq!(w.title(), "a 110 44", "{dpi}");
        w.does(&[Event::Wheel(WheelEvent::new(x, y, 0, 96))]);
        assert_eq!(w.title(), "96", "{dpi}");
    }
}

#[test]
fn what_is_drawn_for_a_page_is_as_large_as_the_page() {
    for dpi in [96, 120, 144, 192] {
        let mut w = open(dpi);
        let (v, k) = (w.s.view(), w.w.scale());
        let (left, top) = (k.back(v.x), k.back(v.y));
        let mut press = |x: i32, y: i32| {
            let all = [
                PointerKind::Move,
                PointerKind::Down(Button::Primary),
                PointerKind::Up(Button::Primary),
            ];
            w.does(&all.map(|kind| Event::Pointer(PointerEvent::new(left + x, top + y, kind))));
            w.title()
        };
        // The fourth row of the menu, each 26 high, under a gap and what is above them.
        press(210, 50);
        assert_eq!(press(210, 60 + 3 + 6 + 3 * 26 + 13), "3", "{dpi}");
        // At the end of the scrollbar, which is at the right.
        let (right, low) = (900 - left - 12, 600 - top);
        let hold = [
            (10, PointerKind::Move),
            (10, PointerKind::Down(Button::Primary)),
            (low, PointerKind::Move),
            (low, PointerKind::Up(Button::Primary)),
        ];
        w.does(&hold.map(|(y, kind)| Event::Pointer(PointerEvent::new(right, top + y, kind))));
        let far: i32 = w.title().parse().unwrap();
        assert!(
            (far - (3000 - low)).abs() < 30,
            "{dpi}: {far} of {}",
            3000 - low
        );
    }
}
