//! What is said without being asked: that something is another than it was.

use std::collections::HashSet;

use px_ui::tell::{Id, Kind, Marks, Tri, WINDOW};

use super::answers::{path_of, put_object, words_of};
use super::text;
use crate::bus::wire::{Message, Writer};
use crate::tree::{News, Tree};

const OBJECT: &str = "org.a11y.atspi.Event.Object";
/// The most that is said of a part whose changes are worth saying.
const MOST_SAID: usize = 2000;

/// What goes with it.
enum With<'a> {
    Nothing,
    Words(&'a str),
    Real(f64),
    /// Something in the window, and our name.
    Thing(&'a str, Id),
}

fn event(id: Id, of: &str, name: &str, detail: &str, n: [i32; 2], with: &With<'_>) -> Message {
    let put = |w: &mut Writer| {
        w.str(detail);
        w.i32(n[0]);
        w.i32(n[1]);
        match with {
            With::Nothing => w.variant("i", |w| w.i32(0)),
            With::Words(words) => w.variant("s", |w| w.str(words)),
            With::Real(n) => w.variant("d", |w| w.f64(*n)),
            With::Thing(me, id) => w.variant("(so)", |w| put_object(w, me, &path_of(*id))),
        }
        w.array(8, |_| {});
    };
    Message::signal(&path_of(id), of, name).with("siiva{sv}", put)
}

fn state(id: Id, name: &str, is: bool) -> Message {
    let n = [i32::from(is), 0];
    event(id, OBJECT, "StateChanged", name, n, &With::Nothing)
}

/// The window is used now, or no longer.
pub fn active(is: bool) -> Vec<Message> {
    let name = if is { "Activate" } else { "Deactivate" };
    let of = "org.a11y.atspi.Event.Window";
    vec![
        event(WINDOW, of, name, "", [0, 0], &With::Nothing),
        state(WINDOW, "active", is),
    ]
}

/// The words of something and of all that is in it.
fn all_words(tree: &Tree, id: Id) -> String {
    let mut out = String::new();
    for id in tree.under(id) {
        let Some(t) = tree.thing(id) else { continue };
        if t.is.has(Marks::SECRET) || t.name.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&t.name);
        if out.len() > MOST_SAID {
            break;
        }
    }
    out
}

/// Everything that is another in `now` than it was in `old`, by our name on the bus.
pub fn between(old: &Tree, now: &Tree, me: &str) -> Vec<Message> {
    let mut out = Vec::new();
    for news in now.since(old) {
        one(&mut out, old, now, me, news);
    }
    // A page that has come, for those who begin to read it then.
    for id in now.of_kind(Kind::Document) {
        if old.thing(id).is_none() {
            let of = "org.a11y.atspi.Event.Document";
            out.push(event(id, of, "LoadComplete", "", [0, 0], &With::Nothing));
        }
    }
    out
}

fn one(out: &mut Vec<Message>, old: &Tree, now: &Tree, me: &str, news: News) {
    let mut say = |id, name: &str, detail: &str, n: [i32; 2], with: &With<'_>| {
        out.push(event(id, OBJECT, name, detail, n, with));
    };
    let number = |n: usize| i32::try_from(n).unwrap_or(i32::MAX);
    match news {
        News::Focus(id) => {
            if let Some(was) = old.focus() {
                out.push(state(was, "focused", false));
            }
            out.push(state(id, "focused", true));
        }
        News::Inner(id) => {
            let (was, is) = (old.inner(id), now.inner(id));
            let name = "ChildrenChanged";
            let (left, came) = (
                HashSet::<&Id>::from_iter(&is),
                HashSet::<&Id>::from_iter(&was),
            );
            for (n, one) in was.iter().enumerate().rev() {
                if !left.contains(one) {
                    say(id, name, "remove", [number(n), 0], &With::Thing(me, *one));
                }
            }
            for (n, one) in is.iter().enumerate() {
                if !came.contains(one) {
                    say(id, name, "add", [number(n), 0], &With::Thing(me, *one));
                }
            }
        }
        News::Name(id, was, is) => {
            let with = With::Words(&is);
            say(id, "PropertyChange", "accessible-name", [0, 0], &with);
            // What is only words is read as such.
            if now
                .thing(id)
                .is_some_and(|t| words_of(t) == Some(is.as_str()))
            {
                words(&mut say, id, &was, &is);
            }
        }
        News::Value(id, was, is) => {
            let with = With::Words(&is);
            say(id, "PropertyChange", "accessible-value", [0, 0], &with);
            words(&mut say, id, &was, &is);
        }
        News::Check(id, was, is) => {
            out.push(state(id, "checked", is == Tri::On));
            if (was == Tri::Partly) != (is == Tri::Partly) {
                out.push(state(id, "indeterminate", is == Tri::Partly));
            }
        }
        News::Open(id, _, is) => out.push(state(id, "expanded", is)),
        News::Chosen(id, _, is) => {
            if is && let Some(t) = now.thing(id) {
                say(t.parent, "SelectionChanged", "", [0, 0], &With::Nothing);
            }
            out.push(state(id, "selected", is));
        }
        News::Amount(id, _, is) => {
            let with = With::Real(super::answers::whole(is.now));
            say(id, "PropertyChange", "accessible-value", [0, 0], &with);
        }
        News::Caret(id, [from, to]) => {
            let at = [number(to), 0];
            say(id, "TextCaretMoved", "", at, &With::Nothing);
            // Said of one that was chosen as well, which is not known from here.
            if from != to
                || old
                    .thing(id)
                    .and_then(|t| t.caret)
                    .is_some_and(|[a, b]| a != b)
            {
                say(id, "TextSelectionChanged", "", [0, 0], &With::Nothing);
            }
        }
        News::Live(id) => {
            let words = all_words(now, id);
            if !words.is_empty() {
                let urgent = now.thing(id).is_some_and(|t| t.is.has(Marks::URGENT));
                let how = if urgent { 2 } else { 1 };
                say(id, "Announcement", "", [how, 0], &With::Words(&words));
            }
        }
    }
}

type Saying<'a> = dyn FnMut(Id, &str, &str, [i32; 2], &With<'_>) + 'a;

/// Text that is another than it was: what went, and what came.
fn words(say: &mut Saying<'_>, id: Id, was: &str, is: &str) {
    let (at, went, came) = text::change(was, is);
    for (detail, words) in [("delete", went), ("insert", came)] {
        if !words.is_empty() {
            let n = [at, text::long(words)];
            say(id, "TextChanged", detail, n, &With::Words(words));
        }
    }
}
