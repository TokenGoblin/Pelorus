//! The question whether a program that uses the browser may do something (ADR 078).
//!
//! It is the window's own, over the page, and says who asks, about which site, and what
//! a yes gives away. The two answers look alike and "no" comes first. Nothing is taken
//! for an answer that the reader may have meant for something else: the panel does not
//! take the keyboard when it appears, and for a moment no press either.

use std::time::{Duration, Instant};

use crate::geom::{Point, Rect};
use crate::input::{AppRequest, Effect, Key, KeyEvent};
use crate::layout::TEXT_CHROME;
use crate::text::{self, AU_PER_PX, TextShaper};

const W: i32 = 420;
const MARGIN: i32 = 14;
const PAD: i32 = 16;
const LINE: i32 = 20;
const SMALL_LINE: i32 = 18;
const BUTTON_H: i32 = 32;
/// The most lines of what a program wants to run.
const MOST_QUOTED: usize = 8;
/// The size of what is said about a yes, and of what is quoted.
pub const TEXT_ABOUT: i32 = 12;
/// How long it has to be there before a press counts.
const SETTLE: Duration = Duration::from_millis(600);

/// What it says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Question {
    /// Who asks for what.
    pub ask: String,
    /// The site that it is about.
    pub site: String,
    /// What a yes gives away, and for how long.
    pub about: String,
    /// What the program wants to run, as it came.
    pub quote: String,
    pub no: String,
    pub yes: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AskingPart {
    No,
    Yes,
    /// The panel around them.
    Panel,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AskingLayout {
    pub panel: Rect,
    pub ask: Vec<(Rect, String)>,
    pub site: Rect,
    pub quote: Rect,
    pub quoted: Vec<(Rect, String)>,
    pub about: Vec<(Rect, String)>,
    pub no: Rect,
    pub yes: Rect,
}

#[derive(Clone, Debug)]
struct Shown {
    question: Question,
    ask: Vec<String>,
    quoted: Vec<String>,
    about: Vec<String>,
    since: Instant,
}

#[derive(Clone, Debug, Default)]
pub struct Asking {
    shown: Option<Shown>,
    focus: Option<AskingPart>,
    hover: Option<AskingPart>,
}

fn width(page: Rect) -> i32 {
    W.min(page.w - 2 * MARGIN).max(0)
}

/// `text` by the line as it came, with long lines cut in pieces that fit.
fn quoted(shaper: &dyn TextShaper, text: &str, room: i32) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text.lines().filter(|l| !l.trim().is_empty());
    for line in rest.by_ref().take(MOST_QUOTED + 1) {
        let mut line = line.trim_end().replace('\t', "  ");
        while !line.is_empty() && out.len() <= MOST_QUOTED {
            let fits = shaper.shape(&line, TEXT_ABOUT).width <= room * AU_PER_PX;
            if fits {
                out.push(std::mem::take(&mut line));
                break;
            }
            let mut end = 0;
            for (i, c) in line.char_indices() {
                let next = i + c.len_utf8();
                let head = line.get(..next).unwrap_or_default();
                if end > 0 && shaper.shape(head, TEXT_ABOUT).width > room * AU_PER_PX {
                    break;
                }
                end = next;
            }
            let tail = line.split_off(end);
            out.push(std::mem::replace(&mut line, tail));
        }
    }
    if out.len() > MOST_QUOTED {
        out.truncate(MOST_QUOTED);
        if let Some(last) = out.last_mut() {
            *last = px_brand::ui::ELLIPSIS.to_string();
        }
    }
    out
}

impl Asking {
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.shown.is_some()
    }

    #[must_use]
    pub fn is_focused(&self) -> bool {
        self.focus.is_some()
    }

    #[must_use]
    pub fn focus(&self) -> Option<AskingPart> {
        self.focus
    }

    #[must_use]
    pub fn hover(&self) -> Option<AskingPart> {
        self.hover
    }

    #[must_use]
    pub fn question(&self) -> Option<&Question> {
        self.shown.as_ref().map(|s| &s.question)
    }

    /// Ask this, or nothing any more. A question that is there already stays as it is.
    pub fn set(&mut self, question: Option<Question>, page: Rect, shaper: &dyn TextShaper) {
        if self.question() == question.as_ref() {
            return;
        }
        *self = Asking::default();
        let room = width(page) - 2 * PAD;
        self.shown = question.map(|question| Shown {
            ask: text::wrap(shaper, &question.ask, TEXT_CHROME, room),
            quoted: quoted(shaper, &question.quote, room - 20),
            about: text::wrap(shaper, &question.about, TEXT_ABOUT, room),
            since: Instant::now(),
            question,
        });
    }

    /// Give it the keyboard.
    pub fn take_focus(&mut self) {
        if self.is_open() {
            self.focus = Some(AskingPart::No);
        }
    }

    pub fn blur(&mut self) {
        self.focus = None;
    }

    #[must_use]
    pub fn layout(&self, page: Rect) -> AskingLayout {
        let Some(shown) = &self.shown else {
            return AskingLayout::default();
        };
        let w = width(page);
        let left = page.right() - MARGIN - w;
        let top = page.y + MARGIN;
        let (x, room) = (left + PAD, (w - 2 * PAD).max(0));
        let mut y = top + 12;
        let lines = |of: &[String], y: &mut i32, x: i32, room: i32, high: i32| {
            of.iter()
                .map(|line| {
                    let r = Rect::new(x, *y, room, high);
                    *y += high;
                    (r, line.clone())
                })
                .collect::<Vec<_>>()
        };
        let ask = lines(&shown.ask, &mut y, x, room, LINE);
        y += 4;
        let mut site = Rect::default();
        if !shown.question.site.is_empty() {
            site = Rect::new(x, y, room, 24);
            y += 30;
        }
        let mut quote = Rect::default();
        let mut code = Vec::new();
        if !shown.quoted.is_empty() {
            let from = y;
            y += 6;
            code = lines(&shown.quoted, &mut y, x + 10, room - 20, SMALL_LINE);
            y += 6;
            quote = Rect::new(x, from, room, y - from);
            y += 10;
        }
        let about = lines(&shown.about, &mut y, x, room, SMALL_LINE);
        y += 12;
        let half = (room - 10) / 2;
        let no = Rect::new(x, y, half, BUTTON_H);
        let yes = Rect::new(x + room - half, y, half, BUTTON_H);
        y += BUTTON_H + PAD;
        AskingLayout {
            panel: Rect::new(left, top, w, y - top),
            ask,
            site,
            quote,
            quoted: code,
            about,
            no,
            yes,
        }
    }

    #[must_use]
    pub fn hit(&self, p: Point, page: Rect) -> Option<AskingPart> {
        if !self.is_open() {
            return None;
        }
        let l = self.layout(page);
        if l.no.contains(p) {
            Some(AskingPart::No)
        } else if l.yes.contains(p) {
            Some(AskingPart::Yes)
        } else {
            l.panel.contains(p).then_some(AskingPart::Panel)
        }
    }

    pub fn set_hover(&mut self, part: Option<AskingPart>) {
        self.hover = part;
    }

    pub fn press(&mut self, part: AskingPart) -> Vec<Effect> {
        let settled = self
            .shown
            .as_ref()
            .is_some_and(|s| s.since.elapsed() >= SETTLE);
        if part == AskingPart::Panel || !settled {
            return Vec::new();
        }
        *self = Asking::default();
        vec![Effect::App(AppRequest::Answer(part == AskingPart::Yes))]
    }

    /// A key while it has the keyboard. Escape leaves the question where it is: an answer
    /// is given with a button.
    pub fn key(&mut self, ev: KeyEvent) -> Vec<Effect> {
        match ev.key {
            Key::Escape => self.focus = None,
            Key::Enter | Key::Char(' ') => {
                return self.focus.map(|p| self.press(p)).unwrap_or_default();
            }
            Key::Tab | Key::Left | Key::Right | Key::Up | Key::Down => {
                self.focus = Some(if self.focus == Some(AskingPart::No) {
                    AskingPart::Yes
                } else {
                    AskingPart::No
                });
            }
            _ => {}
        }
        Vec::new()
    }

    /// As if it had been there for long enough.
    #[cfg(test)]
    pub fn settle(&mut self) {
        if let Some(s) = &mut self.shown {
            s.since = s.since.checked_sub(SETTLE).unwrap_or(s.since);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::testing::Mono;

    const PAGE: Rect = Rect {
        x: 0,
        y: 92,
        w: 900,
        h: 500,
    };

    fn asked(quote: &str) -> Asking {
        let mut a = Asking::default();
        let q = Question {
            ask: "A program that calls itself \u{201c}helper\u{201d} wants to read this page."
                .into(),
            site: "shop.example".into(),
            about: "It gets all of the text. ".repeat(6),
            quote: quote.into(),
            no: "No".into(),
            yes: "Yes".into(),
        };
        a.set(Some(q), PAGE, &Mono);
        a
    }

    fn said(e: &[Effect]) -> Option<bool> {
        match e {
            [Effect::App(AppRequest::Answer(yes))] => Some(*yes),
            [] => None,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_press_that_was_on_its_way_is_no_answer() {
        let mut a = asked("");
        let l = a.layout(PAGE);
        let part = a.hit(l.yes.center(), PAGE).expect("a button");
        assert_eq!(part, AskingPart::Yes);
        assert_eq!(said(&a.press(part)), None);
        assert!(a.is_open());
        a.settle();
        assert_eq!(said(&a.press(part)), Some(true));
        assert!(!a.is_open());
        let mut a = asked("");
        a.settle();
        assert_eq!(a.hit(l.no.center(), PAGE), Some(AskingPart::No));
        assert_eq!(said(&a.press(AskingPart::No)), Some(false));
    }

    #[test]
    fn it_takes_no_keys_until_it_is_given_the_keyboard() {
        let mut a = asked("");
        a.settle();
        assert!(!a.is_focused());
        a.take_focus();
        assert_eq!(a.focus(), Some(AskingPart::No), "no is what comes first");
        a.key(KeyEvent::new(Key::Escape));
        assert!(!a.is_focused() && a.is_open());
        a.take_focus();
        a.key(KeyEvent::new(Key::Tab));
        assert_eq!(said(&a.key(KeyEvent::new(Key::Enter))), Some(true));
    }

    #[test]
    fn the_answers_are_alike_and_all_is_inside_the_panel() {
        let code = format!(
            "let a = 1;\n\n\tb({})\n{}",
            "x".repeat(200),
            "c();\n".repeat(20)
        );
        let a = asked(&code);
        let l = a.layout(PAGE);
        assert_eq!((l.no.w, l.no.h, l.no.y), (l.yes.w, l.yes.h, l.yes.y));
        assert!(l.no.x < l.yes.x);
        assert_eq!(l.quoted.len(), MOST_QUOTED);
        assert_eq!(l.quoted[0].1, "let a = 1;");
        assert_eq!(l.quoted[MOST_QUOTED - 1].1, px_brand::ui::ELLIPSIS);
        for (r, _) in l.ask.iter().chain(&l.quoted).chain(&l.about) {
            assert!(l.panel.contains(r.center()));
        }
        assert!(l.quote.bottom() <= l.about[0].0.y);
        assert!(l.yes.bottom() < l.panel.bottom() && l.yes.right() < l.panel.right());
        assert!(asked("").layout(PAGE).quote.is_empty());
    }
}
