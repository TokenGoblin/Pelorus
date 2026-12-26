#![cfg(feature = "testing")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

//! Selecting, copying, finding and zooming, with the pointer and the keyboard.

use std::path::PathBuf;

use px_page::Local;
use px_paint::raster::Canvas;
use px_shell::web::Net;
use px_shell::{Shell, Target};
use px_ui::PlatformConfig;
use px_ui::geom::{Point, Rect, Size};
use px_ui::input::{
    AppRequest, Button, CursorShape, Event, Key, KeyEvent, Modifiers, PointerEvent, PointerKind,
    WheelEvent,
};
use px_ui::platform::{PlatformError, PlatformWindow};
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

struct Window {
    s: Shell,
    w: Mock,
}

const STYLE: &str = "<!doctype html><meta charset=utf-8><style>body { margin: 0; font: 10px/20px Ahem } \
     a { color: blue } p { margin: 0 0 20px } input { position: absolute; top: 300px }</style>";

/// A page written to a file of its own and opened.
fn open(name: &str, body: &str) -> Window {
    let dir = std::env::temp_dir().join(format!("px-reading-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path: PathBuf = dir.join(format!("{name}.html"));
    std::fs::write(&path, format!("{STYLE}<title>{name}</title>{body}")).unwrap();
    let at = Target::from_address(path.to_str().unwrap()).unwrap();
    let mut s = Shell::new(
        Size::new(900, 600),
        PlatformConfig::desktop(),
        Theme::Light,
        &[at],
        Net::default(),
        Box::new(Local::default()),
    );
    s.frame().unwrap();
    Window {
        s,
        w: Mock::default(),
    }
}

impl Window {
    fn pointer(&mut self, x: i32, y: i32, kind: PointerKind, shift: bool) {
        let v = self.s.view();
        let mut p = PointerEvent::new(v.x + x, v.y + y, kind);
        p.mods.shift = shift;
        self.s.handle(&mut self.w, Event::Pointer(p));
    }

    fn down(&mut self, x: i32, y: i32) {
        self.pointer(x, y, PointerKind::Move, false);
        self.pointer(x, y, PointerKind::Down(Button::Primary), false);
    }

    fn up(&mut self, x: i32, y: i32) {
        self.pointer(x, y, PointerKind::Up(Button::Primary), false);
        self.s.frame().unwrap();
    }

    fn drag(&mut self, from: (i32, i32), to: (i32, i32)) {
        self.down(from.0, from.1);
        self.pointer(to.0, to.1, PointerKind::Move, false);
        self.up(to.0, to.1);
    }

    fn click(&mut self, x: i32, y: i32) {
        self.down(x, y);
        self.up(x, y);
    }

    fn key(&mut self, key: Key, ctrl: bool, shift: bool) {
        let mods = Modifiers {
            ctrl,
            shift,
            ..Modifiers::NONE
        };
        self.s
            .handle(&mut self.w, Event::Key(KeyEvent::with(key, mods)));
        self.s.frame().unwrap();
    }

    fn write(&mut self, text: &str) {
        for c in text.chars() {
            self.s.handle(&mut self.w, Event::Text(c.to_string()));
        }
        self.s.frame().unwrap();
    }

    fn chosen(&self) -> String {
        self.s.selected_text().unwrap_or_default().to_string()
    }

    /// Which place the find bar shows, and of how many.
    fn found(&self) -> (usize, usize) {
        let c = self.s.finding().unwrap().count().unwrap();
        (c.at, c.of)
    }
}

const TWO: &str = "<p>one two <a href=x.html>three</a> four</p><p>five six</p>";

#[test]
fn text_is_selected_by_letter_word_and_paragraph_and_copied() {
    let mut p = open("select", TWO);
    // Ten px a letter: from before "two" on the first line to after "five" on the third.
    p.drag((41, 10), (39, 50));
    assert_eq!(p.w.cursor, Some(CursorShape::Text));
    assert_eq!(p.chosen(), "two three four\n\nfive");
    p.key(Key::Char('c'), true, false);
    assert_eq!(p.w.clipboard, "two three four\n\nfive");
    p.click(300, 200);
    assert_eq!(p.chosen(), "");
    p.click(55, 10);
    p.click(55, 10);
    assert_eq!(p.chosen(), "two");
    p.click(55, 10);
    assert_eq!(p.chosen(), "one two three four");
    // By the word, on from a word.
    p.click(300, 200);
    p.click(300, 230);
    p.click(55, 10);
    p.down(55, 10);
    p.pointer(5, 11, PointerKind::Move, false);
    p.up(5, 11);
    assert_eq!(p.chosen(), "one two");
    p.pointer(65, 50, PointerKind::Down(Button::Primary), true);
    p.up(65, 50);
    assert_eq!(p.chosen(), "two three four\n\nfive six");
    p.key(Key::Char('a'), true, false);
    assert_eq!(p.chosen(), "one two three four\n\nfive six");
    p.key(Key::Escape, false, false);
    assert_eq!(p.chosen(), "");
}

/// Shift with a key that moves a caret takes the end of the selection along. Nothing moves
/// before there was a press.
#[test]
fn the_keys_go_on_with_a_selection() {
    let mut w = open(
        "keys",
        "<p>one two three</p><p>four five six</p><p style='margin-top: 2000px'>seven</p>",
    );
    w.key(Key::Right, false, true);
    assert_eq!(w.chosen(), "");
    w.click(41, 10);
    for _ in 0..3 {
        w.key(Key::Right, false, true);
    }
    assert_eq!(w.chosen(), "two");
    w.key(Key::Left, false, true);
    assert_eq!(w.chosen(), "tw");
    w.key(Key::Right, true, true);
    assert_eq!(w.chosen(), "two");
    w.key(Key::End, false, true);
    assert_eq!(w.chosen(), "two three");
    // Back over where it began.
    w.key(Key::Home, false, true);
    assert_eq!(w.chosen(), "one ");
    // Down keeps to how far from the left it is, also by way of a shorter line.
    w.key(Key::Down, false, true);
    assert_eq!(w.chosen(), "two three\n\n");
    w.key(Key::Up, false, true);
    assert_eq!(w.chosen(), "one ");

    // A word that is pressed twice goes on by letters.
    w.click(400, 200);
    w.click(51, 50);
    w.click(51, 50);
    assert_eq!(w.chosen(), "five");
    w.key(Key::Left, false, true);
    assert_eq!(w.chosen(), "fiv");
    // To the end, which comes into sight.
    let before = w.s.scroll();
    w.key(Key::End, true, true);
    assert_eq!(w.chosen(), "five six\n\nseven");
    assert!(w.s.scroll() > before);
}

#[test]
fn a_link_is_followed_when_pressed_and_not_when_dragged_over() {
    let mut p = open("link", TWO);
    std::fs::write(
        std::env::temp_dir().join(format!("px-reading-{}/x.html", std::process::id())),
        "<title>there</title>",
    )
    .unwrap();
    p.drag((86, 10), (126, 10));
    assert_eq!((p.chosen().as_str(), p.s.history_len()), ("hree", 1));
    p.click(85, 10);
    assert_eq!(p.s.tab_titles(), ["there"]);
}

/// As in a page of bookmarks that was saved.
#[test]
fn a_file_of_this_computer_leads_to_the_web_when_a_link_is_pressed() {
    let body = "<p><a href='http://127.0.0.1:9/x#y'>three</a></p>\
                <script>location = 'http://127.0.0.1:9/z'</script>";
    let mut p = open("out", body);
    p.s.poll(&mut p.w);
    assert_eq!(p.s.tab_titles(), ["out"]);
    p.click(15, 10);
    while p.s.is_loading() {
        p.s.poll(&mut p.w);
    }
    assert_eq!(p.s.address_text(), "127.0.0.1:9/x#y");
}

#[test]
fn a_selection_is_shown_and_stays_when_the_page_is_laid_out_again() {
    let mut p = open("again", TWO);
    let before = p.s.frame().unwrap();
    p.drag((14, 10), (30, 10));
    let after = p.s.frame().unwrap();
    assert!(before.pixels != after.pixels);
    p.s.handle(&mut p.w, Event::Resize(Size::new(600, 500)));
    p.s.frame().unwrap();
    assert_eq!(p.chosen(), "ne");
}

#[test]
fn holding_the_pointer_below_the_page_scrolls_on() {
    let mut p = open("long", &"<p>word</p>".repeat(100));
    p.down(6, 10);
    let v = p.s.view();
    p.pointer(20, v.h + 60, PointerKind::Move, false);
    let first = p.chosen().len();
    // It goes on a step every 15 ms, however often it is asked.
    for _ in 0..5 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(p.s.poll(&mut p.w).is_some());
    }
    assert!(p.s.scroll() >= 100, "{}", p.s.scroll());
    assert!(p.chosen().len() > first);
    p.up(20, v.h + 60);
    assert!(p.s.poll(&mut p.w).is_none());
}

#[test]
fn a_word_is_found_shown_and_stepped_through() {
    let body = format!(
        "<p>Needle one</p>{}<p>a nee<b>dle</b> here</p><p>NEEDLE</p>",
        "<p>hay</p>".repeat(60)
    );
    let mut p = open("find", &body);
    let plain = p.s.frame().unwrap();
    p.key(Key::Char('f'), true, false);
    p.write("needle");
    assert_eq!(p.found(), (1, 3));
    assert!(plain.pixels != p.s.frame().unwrap().pixels);
    p.key(Key::Enter, false, false);
    assert_eq!(p.found(), (2, 3));
    let there = p.s.scroll();
    assert!(there > 1500, "{there}");
    p.key(Key::F(3), false, false);
    p.key(Key::F(3), false, false);
    assert_eq!((p.found(), p.s.scroll()), ((1, 3), 0), "round the end");
    p.key(Key::Enter, false, true);
    assert_eq!(p.found(), (3, 3));
    // More letters stay with the place while it still fits.
    p.key(Key::Char('a'), true, false);
    p.write("hay");
    assert_eq!(p.found().1, 60);
    p.write("stack");
    assert_eq!(p.found(), (0, 0));
    p.key(Key::Char('a'), true, false);
    p.write("needle h");
    assert_eq!(p.found(), (1, 1));
    // Closing leaves what was shown selected, and the keys to the page.
    p.key(Key::Escape, false, false);
    assert!(p.s.finding().is_none());
    assert_eq!(p.chosen(), "needle h");
    p.key(Key::Home, false, false);
    assert_eq!(p.s.scroll(), 0);
    // What is selected is what is looked for next.
    p.key(Key::Char('f'), true, false);
    assert_eq!(p.s.finding().unwrap().what, "needle h");
}

#[test]
fn the_find_bar_takes_the_pointer_over_the_page() {
    let mut p = open("bar", &"<p>word <a href=x.html>word</a></p>".repeat(40));
    p.key(Key::Char('f'), true, false);
    p.write("word");
    let v = p.s.view();
    // Its buttons, from the right: close, next, previous.
    let button = |n: i32| (v.w - 14 - 9 - 28 * n + 14, 14 + 23);
    let (x, y) = button(2);
    p.click(x, y);
    assert_eq!(p.found(), (2, 80));
    let (x, y) = button(3);
    p.click(x, y);
    p.click(x, y);
    assert_eq!(p.found(), (80, 80));
    assert_eq!(p.chosen(), "", "nothing under it was pressed");
    p.click(100, 300);
    p.write("x");
    assert_eq!(
        p.s.finding().unwrap().what,
        "word",
        "the page has the keyboard"
    );
    let (x, y) = button(1);
    p.click(x, y);
    assert!(p.s.finding().is_none());
}

#[test]
fn a_page_is_made_larger_and_keeps_its_place() {
    let mut p = open(
        "zoom",
        &format!("{}<img>", "<p>one two three</p>".repeat(80)),
    );
    p.s.set_scroll(800);
    p.key(Key::Char('+'), true, true);
    assert_eq!((p.s.zoom(), p.s.words()), (110, Some("110%")));
    assert_eq!(p.s.scroll(), 880);
    p.key(Key::Char('='), true, false);
    p.key(Key::Char('='), true, false);
    assert_eq!((p.s.zoom(), p.s.scroll()), (150, 1200));
    // A letter is 15 px wide now.
    p.s.set_scroll(0);
    p.drag((20, 15), (45, 15));
    assert_eq!(p.chosen(), "ne");
    p.key(Key::Char('0'), true, false);
    assert_eq!(p.s.zoom(), 100);
    let v = p.s.view();
    let mut wheel = WheelEvent::new(v.x + 5, v.y + 5, 0, 40);
    wheel.mods.ctrl = true;
    p.s.handle(&mut p.w, Event::Wheel(wheel));
    assert_eq!((p.s.zoom(), p.s.scroll()), (90, 0));
    for _ in 0..20 {
        p.key(Key::Char('-'), true, false);
    }
    assert_eq!(p.s.zoom(), 30);
}

#[test]
fn the_menu_opens_runs_and_closes() {
    let mut p = open("menu", TWO);
    let button = Point { x: 900 - 39, y: 66 };
    let press = |p: &mut Window, at: Point| {
        for kind in [
            PointerKind::Move,
            PointerKind::Down(Button::Primary),
            PointerKind::Up(Button::Primary),
        ] {
            p.s.handle(
                &mut p.w,
                Event::Pointer(PointerEvent::new(at.x, at.y, kind)),
            );
        }
        p.s.frame().unwrap()
    };
    let before = p.s.frame().unwrap();
    assert!(before.pixels != press(&mut p, button).pixels);
    // Beside it closes it and does nothing else.
    press(&mut p, Point { x: 85, y: 102 });
    assert_eq!(p.s.tab_titles(), ["menu"]);
    // By the keyboard: the last thing but three that can be taken is the size.
    press(&mut p, button);
    for _ in 0..4 {
        p.key(Key::Up, false, false);
    }
    p.key(Key::Right, false, false);
    assert_eq!(p.s.zoom(), 110);
    p.key(Key::Left, false, false);
    for _ in 0..7 {
        p.key(Key::Down, false, false);
    }
    p.key(Key::Enter, false, false);
    p.write("two");
    assert_eq!(p.found(), (1, 1));
    press(&mut p, button);
    p.key(Key::Down, false, false);
    p.key(Key::Enter, false, false);
    assert_eq!(p.s.tab_titles().len(), 2);
    p.s.apply(AppRequest::Back);
}

#[test]
fn a_press_in_a_field_is_about_the_field() {
    let mut p = open("field", "<p>one two</p><input value=held>");
    p.drag((14, 10), (30, 10));
    assert_eq!(p.chosen(), "ne");
    p.click(12, 312);
    assert_eq!(p.chosen(), "");
    p.key(Key::Char('a'), true, false);
    p.key(Key::Char('c'), true, false);
    assert_eq!(p.w.clipboard, "held");
}

impl Window {
    fn press(&mut self, x: i32, y: i32, button: Button, mods: Modifiers) {
        let v = self.s.view();
        for kind in [
            PointerKind::Move,
            PointerKind::Down(button),
            PointerKind::Up(button),
        ] {
            let mut p = PointerEvent::new(v.x + x, v.y + y, kind);
            p.mods = mods;
            self.s.handle(&mut self.w, Event::Pointer(p));
        }
        self.s.frame().unwrap();
    }

    /// Take the `n`th thing from the menu that is open.
    fn take(&mut self, n: usize) {
        for _ in 0..n {
            self.key(Key::Down, false, false);
        }
        self.key(Key::Enter, false, false);
    }
}

const PLAIN: Modifiers = Modifiers::NONE;

#[test]
fn links_open_in_tabs_behind_this_one_in_the_order_they_are_pressed() {
    for name in ["first", "second", "third"] {
        open(name, "");
    }
    let body = "<p><a href=first.html>aaaa</a> <a href=second.html target=_blank>bbbb</a> \
                <a href=third.html>cccc</a> <a href='javascript:void 0'>dddd</a></p>";
    let mut p = open("list", body);
    let ctrl = Modifiers::only(px_ui::input::PrimaryModifier::Ctrl);
    p.press(15, 10, Button::Middle, PLAIN);
    p.press(65, 10, Button::Primary, ctrl);
    p.press(115, 10, Button::Middle, PLAIN);
    // One that goes nowhere, and what is no link.
    p.press(165, 10, Button::Middle, PLAIN);
    p.press(300, 100, Button::Middle, PLAIN);
    assert_eq!(p.s.tab_titles(), ["list", "first", "second", "third"]);
    assert_eq!(p.s.active_title(), "list");
    // With Shift it is the one that is seen.
    let front = Modifiers {
        shift: true,
        ..ctrl
    };
    p.press(15, 10, Button::Primary, front);
    assert_eq!(p.s.active_title(), "first");
    assert_eq!(p.s.tab_titles().len(), 5);
}

#[test]
fn a_menu_says_what_can_be_done_with_what_is_pressed() {
    open("first", "");
    let mut p = open(
        "here",
        "<p><a href=first.html>aaaa</a> bbbb</p><input value=held>",
    );
    p.press(15, 10, Button::Secondary, PLAIN);
    p.take(3);
    assert!(p.w.clipboard.ends_with("/first.html"), "{}", p.w.clipboard);
    p.press(15, 10, Button::Secondary, PLAIN);
    p.take(1);
    assert_eq!(p.s.tab_titles(), ["here", "first"]);
    // What is selected, which the press leaves alone.
    p.drag((52, 10), (72, 10));
    p.press(60, 10, Button::Secondary, PLAIN);
    p.take(1);
    assert_eq!(p.w.clipboard, "bb");
    // A field, which has the keyboard then: all of it, and then out of it.
    p.press(12, 312, Button::Secondary, PLAIN);
    p.take(2);
    p.press(12, 312, Button::Secondary, PLAIN);
    p.take(1);
    assert_eq!(p.w.clipboard, "held");
    p.write("new");
    p.key(Key::Char('a'), true, false);
    p.key(Key::Char('c'), true, false);
    assert_eq!(p.w.clipboard, "new");
    // Nothing in particular is the page: all of its text.
    p.press(400, 200, Button::Secondary, PLAIN);
    p.take(2);
    assert_eq!(p.chosen(), "aaaa bbbb");
}

/// Where a link goes is shown before the reader goes there, as the window would go: what a page
/// writes on it, or does as it is pressed, is another matter.
#[test]
fn where_a_link_leads_is_seen_before() {
    let mut p = open(
        "leads",
        "<p><a href='https://bank.example.else.test/a/../b'>bank.example</a></p>\
         <p><a href='javascript:void 0'>aaaa</a> <a>bbbb</a></p>\
         <p><a href=first.html>cccc</a></p>",
    );
    let said = |p: &Window| {
        let shown = p.s.chrome().leads();
        shown.map(|s| {
            s.segments
                .iter()
                .map(|s| s.text.as_str())
                .collect::<String>()
        })
    };
    assert_eq!(said(&p), None);
    p.pointer(20, 10, PointerKind::Move, false);
    assert_eq!(said(&p).as_deref(), Some("bank.example.else.test/b"));
    let own = &p.s.chrome().leads().expect("it").segments[1];
    assert_eq!(own.text, "else.test");
    // One that leads nowhere, and one that is none.
    for y in 0..80 {
        p.pointer(20, y, PointerKind::Move, false);
        let said = said(&p).unwrap_or_default();
        assert!(!said.contains("javascript"), "{said}");
    }
    p.pointer(300, 200, PointerKind::Move, false);
    assert_eq!(said(&p), None);
    // The keyboard comes to one.
    p.key(Key::Tab, false, false);
    assert_eq!(said(&p).as_deref(), Some("bank.example.else.test/b"));
    p.key(Key::Tab, false, false);
    assert_eq!(said(&p), None);
    p.key(Key::Tab, false, false);
    assert!(said(&p).is_some_and(|s| s.ends_with("/first.html")));
    // Another page has none of it.
    p.s.apply(px_ui::input::AppRequest::NewTab);
    p.s.frame().unwrap();
    assert_eq!(said(&p), None);
}

/// The key for a menu, and Shift with F10, have the menu of what has the keyboard, below it.
#[test]
fn a_menu_can_be_had_from_the_keyboard() {
    open("first", "");
    let mut p = open(
        "keyed",
        "<p><a href=first.html>aaaa</a> bbbb</p><input value=held>\
         <button oncontextmenu='event.preventDefault(); document.title = \"own\"'>b</button>",
    );
    // Nothing has it but the page.
    p.key(Key::Menu, false, false);
    p.take(2);
    assert!(p.chosen().starts_with("aaaa bbbb"));
    p.key(Key::Escape, false, false);
    // The link.
    p.key(Key::Tab, false, false);
    p.key(Key::F(10), false, true);
    p.take(3);
    assert!(p.w.clipboard.ends_with("/first.html"), "{}", p.w.clipboard);
    // The field, whose text is selected by the key that came there.
    p.key(Key::Tab, false, false);
    p.key(Key::Menu, false, false);
    let menu = p.s.chrome().menu().expect("a menu").panel();
    let field = p.s.view().y + 312;
    assert!((menu.y - field).abs() < 20, "{menu:?} {field}");
    p.take(2);
    assert_eq!(p.w.clipboard, "held");
    // A page may see to it itself, and F10 alone is the page's.
    p.key(Key::Tab, false, false);
    p.key(Key::Menu, false, false);
    assert_eq!(p.s.active_title(), "own");
    assert!(p.s.chrome().menu().is_none());
    p.key(Key::F(10), false, false);
    assert!(p.s.chrome().menu().is_none());
    // The address field has its own.
    p.key(Key::Char('l'), true, false);
    p.key(Key::Menu, false, false);
    assert!(p.s.chrome().menu().is_some());
}

#[test]
fn a_page_may_see_to_the_press_itself_but_not_with_shift() {
    open("first", "");
    let mut p = open(
        "own",
        "<p><a href=first.html>aaaa</a></p><script>let l=[];\
         for(const t of ['mousedown','mouseup','auxclick','contextmenu','click'])\
         addEventListener(t,e=>{l.push(t+e.button+e.buttons);document.title=l.join(' ');\
         if(e.type=='contextmenu'||e.type=='auxclick'&&e.button==1)e.preventDefault()})</script>",
    );
    p.press(15, 10, Button::Secondary, PLAIN);
    p.take(1);
    let said = "mousedown22 mouseup20 auxclick20 contextmenu20";
    assert_eq!(p.s.tab_titles(), [said]);
    p.press(15, 10, Button::Middle, PLAIN);
    let said = format!("{said} mousedown14 mouseup10 auxclick10");
    assert_eq!(p.s.tab_titles(), [said]);
    let shift = Modifiers {
        shift: true,
        ..PLAIN
    };
    p.press(15, 10, Button::Secondary, shift);
    p.take(1);
    assert_eq!(p.s.tab_titles().len(), 2);
}

#[test]
fn a_page_hears_of_keys_that_are_held_with_others() {
    use px_ui::input::Stroke;
    let mut p = open(
        "held",
        "<p>aaaa bbbb</p><script>let l=[];for(const t of ['keydown','keypress','keyup'])\
         addEventListener(t,e=>{l.push([t,e.key,e.code,e.keyCode,e.location,e.shiftKey]);\
         document.title=l.join(' ')})</script>",
    );
    p.drag((5, 10), (45, 10));
    let shift = Modifiers {
        shift: true,
        ..PLAIN
    };
    let stroke = |place| Stroke {
        place,
        ..Stroke::default()
    };
    let down = KeyEvent::with(Key::Shift, shift).by(stroke(54));
    p.s.handle(&mut p.w, Event::Key(down));
    let up = KeyEvent::with(Key::Shift, PLAIN).by(stroke(54));
    p.s.handle(&mut p.w, Event::KeyUp(up));
    let down = KeyEvent::with(Key::Control, PLAIN).by(stroke(29));
    p.s.handle(&mut p.w, Event::Key(down));
    let said = "keydown,Shift,ShiftRight,16,2,true keyup,Shift,ShiftRight,16,2,false \
                keydown,Control,ControlLeft,17,1,false";
    assert_eq!(p.s.tab_titles(), [said]);
    // Nothing else comes of it.
    assert_eq!(p.chosen(), "aaaa");
}

#[test]
fn a_page_that_goes_on_by_itself_goes_on_with_what_was_pressed() {
    let mut p = open(
        "drift",
        "<style>body{margin:0} div{height:100px;overflow:auto;background:#eee} \
         p{margin:0;height:900px}</style><p>one<div id=a><p>two</div><p>three\
         <script>addEventListener('wheel',()=>document.title='wheel');\
         document.querySelector('div').onscroll=()=>document.title='box';\
         addEventListener('mousedown',e=>{if(e.clientY<50)e.preventDefault()})</script>",
    );
    p.s.set_drifts(true);
    let goes = |p: &mut Window, to: (i32, i32)| {
        let before = p.s.scroll();
        p.pointer(to.0, to.1, PointerKind::Move, false);
        for _ in 0..10 {
            std::thread::sleep(std::time::Duration::from_millis(16));
            p.s.poll(&mut p.w);
        }
        p.click(to.0, to.1);
        p.s.poll(&mut p.w);
        p.s.scroll() - before
    };
    // The page keeps the button to itself there.
    p.press(200, 20, Button::Middle, PLAIN);
    assert_eq!(goes(&mut p, (200, 400)), 0);
    p.press(200, 200, Button::Middle, PLAIN);
    assert!(goes(&mut p, (200, 400)) > 50);
    // What is in a box goes on, and the page around it does not.
    p.s.set_scroll(700);
    p.press(200, 250, Button::Middle, PLAIN);
    assert_eq!(goes(&mut p, (200, 400)), 0);
    assert_eq!(p.s.tab_titles(), ["box"]);
}

#[test]
fn what_a_page_does_not_let_be_selected_is_left_out_and_begins_nothing() {
    let mut p = open(
        "apart",
        "<style>.no { user-select: none } .yes { user-select: text }</style>\
         <p>one <b class=no>two</b> four</p>\
         <p class=no>five <b>six</b> <i class=yes>seven</i></p><p>eight</p>",
    );
    p.key(Key::Char('a'), true, false);
    assert_eq!(p.chosen(), "one  four\n\nseven\n\neight");
    p.key(Key::Char('c'), true, false);
    assert_eq!(p.w.clipboard, p.chosen());
    // A drag that begins there leaves what is selected as it is.
    p.drag((55, 10), (130, 10));
    assert_eq!(p.chosen(), "one  four\n\nseven\n\neight");
    p.drag((5, 50), (45, 50));
    assert_eq!(p.chosen(), "one  four\n\nseven\n\neight");
    // One that goes over it takes what is on either side.
    p.drag((5, 10), (91, 10));
    assert_eq!(p.chosen(), "one  f");
    p.drag((101, 50), (300, 90));
    assert_eq!(p.chosen(), "even\n\neight");
    // It is found all the same.
    p.key(Key::Char('f'), true, false);
    p.write("six");
    assert_eq!(p.found(), (1, 1));
}
