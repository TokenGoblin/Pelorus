#![cfg(feature = "testing")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! What a program hears that reads the window to the reader, and what comes of its using
//! something for them (ADR 100).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use px_page::Local;
use px_paint::raster::Canvas;
use px_shell::web::Net;
use px_shell::{Location, Shell, Target};
use px_ui::PlatformConfig;
use px_ui::geom::{Rect, Size};
use px_ui::input::{CursorShape, Event, Key, KeyEvent, Modifiers, WindowAction};
use px_ui::platform::{PlatformError, PlatformWindow};
use px_ui::tell::{Id, Kind, Marks, PAGE, Thing, Told, Tri, Use, WINDOW};
use px_ui::theme::Theme;

#[derive(Default)]
struct Ear {
    told: Option<Told>,
    times: usize,
}

impl PlatformWindow for Ear {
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
    fn tell(&mut self, told: Told) {
        self.told = Some(told);
        self.times += 1;
    }
}

struct Browser {
    s: Shell,
    ear: Ear,
}

fn open(html: &str) -> Browser {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let n = COUNT.fetch_add(1, Ordering::Relaxed);
    let file = format!("px-hearing-{}-{n}.html", std::process::id());
    let file = std::env::temp_dir().join(file);
    std::fs::write(&file, html).unwrap();
    let start = [Target::from(Location::File(file.clone()))];
    let s = Shell::new(
        Size::new(900, 600),
        PlatformConfig::desktop(),
        Theme::Light,
        &start,
        Net::default(),
        Box::new(Local::default()),
    );
    let mut b = Browser {
        s,
        ear: Ear::default(),
    };
    b.until(|b| !b.s.is_loading());
    let _ = std::fs::remove_file(file);
    b
}

impl Browser {
    fn until(&mut self, is: impl Fn(&Browser) -> bool) {
        let since = Instant::now();
        while !is(self) {
            assert!(
                since.elapsed() < Duration::from_secs(20),
                "{:#?}",
                self.ear.told
            );
            self.s.frame();
            self.s.poll(&mut self.ear);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn listen(&mut self) {
        self.s.handle(&mut self.ear, Event::Listened);
        self.until(|b| b.all().iter().any(|t| t.kind == Kind::Document));
    }

    fn all(&self) -> &[Thing] {
        self.ear.told.as_ref().map_or(&[], |t| &t.all)
    }

    fn find(&self, kind: Kind, name: &str) -> Option<&Thing> {
        self.all().iter().find(|t| t.kind == kind && t.name == name)
    }

    fn named(&self, kind: Kind, name: &str) -> Thing {
        let found = self.find(kind, name).cloned();
        found.unwrap_or_else(|| panic!("no {kind:?} '{name}' in {:#?}", self.all()))
    }

    fn focus(&self) -> Option<Id> {
        self.ear.told.as_ref()?.focus
    }

    fn has(&mut self, id: Id, how: Use) {
        self.s.handle(&mut self.ear, Event::Used(id, how));
    }
}

const PAGE_OF_ALL: &str = "<title>A shop</title><h1>Good shoes</h1>\
    <p>They are <b>red</b>.</p>\
    <button onclick=\"said.textContent = 'In the cart'\">Add</button>\
    <p id=said role=status>Nothing yet</p>\
    <label>Name <input id=name oninput=\"echo.textContent = this.value\"></label>\
    <p id=echo>-</p>\
    <input type=password aria-label=Key value=secret>\
    <label><input type=checkbox>Gift</label>\
    <input type=range aria-label=Price min=0 max=50 value=10 step=5 onchange='far.textContent = this.value'><i id=far></i>\
    <button disabled>Pay</button>\
    <select aria-label=Size onchange='echo.textContent = this.value'><option>S\
    <option selected>M<option>L<option disabled>XL</select>\
    <div style='height: 3000px'></div><a href='#top'>Up</a>";

#[test]
fn nothing_is_said_before_somebody_asks_and_then_all_of_it() {
    let mut b = open(PAGE_OF_ALL);
    assert_eq!(b.ear.times, 0);
    b.listen();
    let told = b.ear.told.clone().unwrap();
    let mut seen = vec![Id::default()];
    for t in &told.all {
        assert!(seen.contains(&t.parent), "{t:?} is in nothing said before");
        assert!(!seen.contains(&t.id), "{t:?} is there twice");
        seen.push(t.id);
    }
    assert_eq!(told.all.first().map(|t| t.id), Some(WINDOW));
    let document = b.named(Kind::Document, "A shop");
    assert_eq!(document.parent, PAGE);
    let title = b.named(Kind::Heading(1), "Good shoes");
    assert_eq!(title.parent, document.id);
    let view = b.s.view();
    assert!(title.place.y >= view.y && title.place.w > 0, "{title:?}");
    b.named(Kind::Text, "red");
    let add = b.named(Kind::Button, "Add");
    assert!(add.is.has(Marks::PRESSED.with(Marks::STOP)));
    assert!(b.named(Kind::Button, "Pay").is.has(Marks::OFF));
    assert!(b.named(Kind::Status, "").is.has(Marks::LIVE));
    let key = b.named(Kind::Field, "Key");
    assert!(key.is.has(Marks::SECRET));
    assert!(!format!("{told:?}").contains("secret"));
    assert_eq!(b.named(Kind::Check, "Gift").check, Some(Tri::Off));
    let price = b.named(Kind::Slider, "Price").amount.unwrap();
    assert_eq!((price.now, price.least, price.most), (10_000, 0, 50_000));
    // It is there, and out of sight.
    assert!(b.named(Kind::Link, "Up").place.is_empty());
    // The chrome is in it as well.
    b.named(Kind::Button, "Back");
}

#[test]
fn what_is_used_does_what_the_reader_would_have_it_do() {
    let mut b = open(PAGE_OF_ALL);
    b.listen();
    b.has(b.named(Kind::Button, "Add").id, Use::Press);
    b.until(|b| b.find(Kind::Text, "In the cart").is_some());

    let name = b.named(Kind::Field, "Name").id;
    b.has(name, Use::Fill("Ann".into()));
    b.until(|b| b.find(Kind::Text, "Ann").is_some());
    b.until(|b| b.focus() == Some(name));
    assert_eq!(b.named(Kind::Field, "Name").value.as_deref(), Some("Ann"));
    // Where they are in it, letter by letter.
    assert_eq!(b.named(Kind::Field, "Name").caret, Some([3, 3]));
    for shift in [false, true] {
        let mods = Modifiers {
            shift,
            ..Modifiers::default()
        };
        let key = KeyEvent::with(Key::Left, mods);
        b.s.handle(&mut b.ear, Event::Key(key));
    }
    b.until(|b| b.named(Kind::Field, "Name").caret == Some([2, 1]));
    b.has(name, Use::Fill(String::new()));
    b.until(|b| b.named(Kind::Field, "Name").value.as_deref() == Some(""));

    b.has(b.named(Kind::Check, "Gift").id, Use::Press);
    b.until(|b| b.named(Kind::Check, "Gift").check == Some(Tri::On));

    b.has(b.named(Kind::Slider, "Price").id, Use::Amount(34_000));
    b.until(|b| b.named(Kind::Slider, "Price").amount.unwrap().now == 35_000);
    b.until(|b| b.find(Kind::Text, "35").is_some());

    let size = b.named(Kind::Choice, "Size");
    assert_eq!((size.value.as_deref(), size.open), (Some("M"), Some(false)));
    assert_eq!(b.named(Kind::Item, "M").chosen, Some(true));
    assert!(b.named(Kind::Item, "XL").is.has(Marks::OFF));
    b.has(size.id, Use::Press);
    b.until(|b| b.named(Kind::Choice, "Size").open == Some(true));
    b.has(b.named(Kind::Item, "L").id, Use::Press);
    b.until(|b| b.find(Kind::Text, "L").is_some());
    let size = b.named(Kind::Choice, "Size");
    assert_eq!((size.value.as_deref(), size.open), (Some("L"), Some(false)));
    assert_eq!(b.named(Kind::Item, "M").chosen, Some(false));

    b.has(b.named(Kind::Link, "Up").id, Use::Show);
    b.until(|b| !b.named(Kind::Link, "Up").place.is_empty());
}

#[test]
fn the_chromes_own_is_left_for_what_is_in_the_page() {
    let mut b = open(PAGE_OF_ALL);
    b.listen();
    let mods = Modifiers::only(PlatformConfig::desktop().primary);
    let key = KeyEvent::with(Key::Char('l'), mods);
    b.s.handle(&mut b.ear, Event::Key(key));
    let address = b.all().iter().find(|t| t.kind == Kind::Field).cloned();
    let address = address.unwrap();
    assert_eq!(address.id.whose, 0);
    assert_eq!(b.focus(), Some(address.id));
    let long = address.value.unwrap().chars().count();
    assert_eq!(address.caret, Some([0, long]));
    let name = b.named(Kind::Field, "Name").id;
    b.has(name, Use::Focus);
    b.until(|b| b.focus() == Some(name));
    // What is not there does nothing.
    b.has(Id { whose: 77, key: 1 }, Use::Press);
    b.has(Id { whose: 1, key: 1 }, Use::Press);
}

#[test]
fn only_what_is_another_is_said_again() {
    let mut b = open("<title>One</title><p>Words</p>");
    b.listen();
    for _ in 0..200 {
        b.s.poll(&mut b.ear);
        std::thread::sleep(Duration::from_millis(2));
    }
    let times = b.ear.times;
    for _ in 0..200 {
        b.s.poll(&mut b.ear);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(b.ear.times, times);
}
