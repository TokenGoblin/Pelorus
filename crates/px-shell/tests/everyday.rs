#![cfg(feature = "testing")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

//! What pages take for granted: how elements look before they say anything, sections
//! that fold, and characters the first font does not have.

use px_page::Local;
use px_page::page::{Laid, Resources, layout};
use px_shell::web::Net;
use px_shell::{Shell, Target};
use px_ui::PlatformConfig;
use px_ui::geom::{Rect, Size};
use px_ui::input::{Button, CursorShape, Event, Key, KeyEvent, PointerEvent, PointerKind};
use px_ui::platform::{PlatformError, PlatformWindow};
use px_ui::theme::Theme;

#[derive(Default)]
struct Mock(Option<CursorShape>);

impl PlatformWindow for Mock {
    fn config(&self) -> PlatformConfig {
        PlatformConfig::desktop()
    }
    fn size(&self) -> Size {
        Size::new(900, 600)
    }
    fn present(&mut self, _: &px_paint::raster::Canvas, _: Rect) -> Result<(), PlatformError> {
        Ok(())
    }
    fn set_cursor(&mut self, s: CursorShape) {
        self.0 = Some(s);
    }
    fn set_ime_allowed(&mut self, _: bool) {}
    fn set_ime_cursor_area(&mut self, _: Rect) {}
    fn clipboard_write(&mut self, _: &str) {}
    fn clipboard_request_read(&mut self) {}
    fn window_action(&mut self, _: px_ui::input::WindowAction) {}
    fn request_redraw(&mut self) {}
}

struct Window {
    s: Shell,
    w: Mock,
}

const STYLE: &str = "<!doctype html><meta charset=utf-8><style>body { margin: 0; font: 10px/20px Ahem } \
     summary { list-style: none } p { margin: 0 }</style>";

fn open(name: &str, fragment: &str, body: &str) -> Window {
    let dir = std::env::temp_dir().join(format!("px-everyday-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("page.html");
    std::fs::write(&path, format!("{STYLE}{body}")).unwrap();
    // As a file is written in an address: `file:///C:/…` on Windows.
    let path = path.display().to_string().replace('\\', "/");
    let slash = if path.starts_with('/') { "" } else { "/" };
    let at = Target::from_address(&format!("file://{slash}{path}{fragment}")).unwrap();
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
    fn pointer(&mut self, x: i32, y: i32, kind: PointerKind) {
        let v = self.s.view();
        let p = PointerEvent::new(v.x + x, v.y + y, kind);
        self.s.handle(&mut self.w, Event::Pointer(p));
        self.s.frame().unwrap();
    }

    fn click(&mut self, x: i32, y: i32) {
        self.pointer(x, y, PointerKind::Move);
        self.pointer(x, y, PointerKind::Down(Button::Primary));
        self.pointer(x, y, PointerKind::Up(Button::Primary));
    }

    fn key(&mut self, key: Key) {
        self.s.handle(&mut self.w, Event::Key(KeyEvent::new(key)));
        self.s.frame().unwrap();
    }

    /// The text of the page as it stands.
    fn says(&mut self) -> String {
        let all = px_ui::input::Modifiers {
            ctrl: true,
            ..px_ui::input::Modifiers::NONE
        };
        self.s
            .handle(&mut self.w, Event::Key(KeyEvent::with(Key::Char('a'), all)));
        let text = self.s.selected_text().unwrap_or_default();
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }
}

fn laid(body: &str) -> Laid {
    layout(&format!("{STYLE}{body}"), &Resources::default(), 800, 600).unwrap()
}

#[test]
fn a_section_opens_and_closes_with_the_pointer_and_the_keyboard() {
    // Ten px a letter, twenty a line.
    let mut w = open(
        "fold",
        "",
        "<details><summary>More <a href=x>link</a></summary>inside</details>after",
    );
    assert_eq!(w.says(), "More link after");
    w.click(15, 10);
    assert_ne!(w.w.0, Some(CursorShape::Text), "nothing to select there");
    assert_eq!(w.says(), "More link inside after");
    w.click(15, 10);
    assert_eq!(w.says(), "More link after");
    // It has the keyboard now.
    w.key(Key::Enter);
    assert_eq!(w.says(), "More link inside after");
    w.key(Key::Char(' '));
    assert_eq!(w.says(), "More link after");
    // Pressed on it and let go elsewhere is no press.
    w.pointer(15, 10, PointerKind::Down(Button::Primary));
    w.pointer(400, 300, PointerKind::Up(Button::Primary));
    assert_eq!(w.says(), "More link after");
}

#[test]
fn one_of_a_name_is_open_at_a_time_and_one_without_words_gets_some() {
    let mut w = open(
        "names",
        "",
        "<details name=n open>first<summary>One</summary></details>\
         <details name=n><summary>Two</summary>second</details><details>third</details>",
    );
    let words = px_brand::ui::DETAILS;
    assert_eq!(w.says(), format!("One first Two {words}"));
    w.click(5, 50);
    assert_eq!(w.says(), format!("One Two second {words}"));
    w.click(5, 70);
    assert_eq!(w.says(), format!("One Two second {words} third"));
}

#[test]
fn an_address_that_names_something_folded_away_opens_it() {
    let folded = "<div style='height:2000px'></div><details><summary>A</summary>\
        <details><summary>B</summary><p id=deep>here</p></details></details>\
        <div style='height:2000px'></div>";
    let mut w = open("deep", "#deep", folded);
    assert!(w.s.scroll() >= 2000, "{}", w.s.scroll());
    assert_eq!(w.says(), "A B here");
}

#[test]
fn a_closed_section_is_closed_whatever_the_page_makes_of_its_boxes() {
    let page = laid(
        "<style>details * { display: block !important }</style>\
         <details><summary>A</summary>text<div>B</div></details>",
    );
    assert_eq!(page.text().text().trim(), "A");
}

#[test]
fn elements_look_the_way_the_standard_says_before_a_page_does() {
    // Looked for every five px. Where the words start says how far in they are set, and how far down.
    let at = |body: &str, word: &str| {
        let page = laid(body);
        let from = page.text().text().find(word).unwrap();
        let p = (0..400)
            .flat_map(|y| (0..800).step_by(5).map(move |x| (x, y)))
            .find(|p| {
                page.is_on_text(*p, &Default::default(), (800, 600))
                    && page.text_at(*p, &Default::default(), (800, 600)) == Some(from)
            });
        p.unwrap()
    };
    assert_eq!(at("<blockquote>quote</blockquote>", "quote").0, 40);
    assert_eq!(at("<dl><dt>t<dd>means</dl>", "means").0, 40);
    // Lists within lists have no space around them.
    let nested = "<ul><li>a<ul><li>nested</ul></ul>";
    assert_eq!(at(nested, "nested"), (80, at(nested, "a").1 + 20));
    // What is preformatted keeps what it is indented by.
    assert_eq!(at("<pre>a\n  b</pre>", "b").0, 20);
    // What is centred is centred in every sense.
    assert_eq!(
        at("<center><table><tr><td>mid</table></center>", "mid").0,
        385
    );
    assert_eq!(
        at("<div align=right><table><tr><td>end</table></div>", "end").0,
        770
    );
}

#[test]
fn text_of_elements_nobody_sees_is_not_there() {
    let page = laid(
        "<noframes>old</noframes><iframe>raw</iframe><dialog>shut</dialog>\
         <rp>(</rp><p hidden>gone</p><q>said</q>",
    );
    assert_eq!(page.text().text().trim(), "\u{201c}said\u{201d}");
}

/// A page with a header that stays says how much room to leave over what an address names.
#[test]
fn what_an_address_names_is_not_under_the_header() {
    let body = "<style>html { scroll-padding-top: 40px } #b { scroll-margin: 2em 0 0 }</style>\
                <div style='height: 1000px'></div><p id=a>a</p><p id=b>b</p>\
                <div style='height: 3000px'></div>";
    assert_eq!(open("header-a", "#a", body).s.scroll(), 960);
    assert_eq!(open("header-b", "#b", body).s.scroll(), 1020 - 40 - 20);
}
