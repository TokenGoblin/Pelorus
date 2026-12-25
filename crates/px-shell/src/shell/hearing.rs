//! The window in words, for programs that use it for the reader (ADR 100).
//!
//! The chrome says its own part of it (`px_ui::tell`), and each page that the reader looks at
//! what is in it ([`px_ipc::heard`]). Here they are put together and handed to the window
//! layer, whenever something is another than it was.
//!
//! None of it is made before a program has asked the window for it, and no page is told
//! anything before that either. A page says of itself what it likes: what it says is shown as
//! what is in the page, and what it says to be somewhere else than in the page's own area is
//! said to be out of sight.

use std::collections::{BTreeMap, HashMap};

use px_ipc::heard;
use px_ipc::page::{ToPage, WordText};
use px_ui::geom::Rect;
use px_ui::platform::PlatformWindow;
use px_ui::tell::{Amount, Id, Kind, Marks, PAGE, Part, Thing, Told, Tri, Use, WINDOW};
use px_ui::text::is_unsafe_char;

use super::Shell;
use super::pages::DocId;

/// The most things that are known of one page, and how many bytes of words.
const MOST: usize = 100_000;
const MOST_BYTES: usize = 32 << 20;

/// What a page has said of what is in it.
#[derive(Default)]
struct Heard {
    all: HashMap<u64, heard::Thing>,
    bytes: usize,
    focus: u64,
    /// There is more to come of what it is saying.
    goes_on: bool,
}

/// What is in the window, once somebody wants to hear it.
#[derive(Default)]
pub(super) struct Hearing {
    on: bool,
    /// The pages that say what is in them.
    pages: BTreeMap<DocId, Heard>,
    /// A page has said something.
    news: bool,
    /// What the chrome was, and where its page was, when that was last said.
    chrome: Told,
    places: Vec<(DocId, (i32, i32), String)>,
    focused: Option<DocId>,
}

fn bytes_of(t: &heard::Thing) -> usize {
    let value = t.value.as_ref().map_or(0, |v| v.as_str().len());
    t.name.as_str().len() + t.about.as_str().len() + value
}

fn clean(text: &str) -> String {
    let keeps = |c: &char| matches!(c, '\n' | '\t') || !is_unsafe_char(*c);
    text.chars().filter(keeps).collect()
}

fn kind_of(kind: heard::Kind) -> Kind {
    match kind {
        heard::Kind::Document => Kind::Document,
        heard::Kind::Dialog => Kind::Dialog,
        heard::Kind::Group => Kind::Group,
        heard::Kind::Main => Kind::Part(Part::Main),
        heard::Kind::Navigation => Kind::Part(Part::Navigation),
        heard::Kind::Search => Kind::Part(Part::Search),
        heard::Kind::Form => Kind::Part(Part::Form),
        heard::Kind::Region => Kind::Part(Part::Other),
        heard::Kind::Heading(level) => Kind::Heading(level.clamp(1, 9)),
        heard::Kind::Text => Kind::Text,
        heard::Kind::Picture => Kind::Picture,
        heard::Kind::Link => Kind::Link,
        heard::Kind::Button => Kind::Button,
        heard::Kind::Field => Kind::Field,
        heard::Kind::Check => Kind::Check,
        heard::Kind::Radio => Kind::Radio,
        heard::Kind::Choice => Kind::Choice,
        heard::Kind::List => Kind::List,
        heard::Kind::Item => Kind::Item,
        heard::Kind::Table => Kind::Table,
        heard::Kind::Row => Kind::Row,
        heard::Kind::Cell => Kind::Cell,
        heard::Kind::Head => Kind::Head,
        heard::Kind::Tabs => Kind::Tabs,
        heard::Kind::Tab => Kind::Tab,
        heard::Kind::Bar => Kind::Bar,
        heard::Kind::Menu => Kind::Menu,
        heard::Kind::MenuItem => Kind::MenuItem,
        heard::Kind::Slider => Kind::Slider,
        heard::Kind::Stepper => Kind::Stepper,
        heard::Kind::Progress => Kind::Progress,
        heard::Kind::Tree => Kind::Tree,
        heard::Kind::TreeItem => Kind::TreeItem,
        heard::Kind::Line => Kind::Line,
        heard::Kind::Status => Kind::Status,
    }
}

fn marks_of(is: heard::Marks) -> Marks {
    use heard::Marks as M;
    [
        (M::PRESSED, Marks::PRESSED),
        (M::STOP, Marks::STOP),
        (M::OFF, Marks::OFF),
        (M::FIXED, Marks::FIXED),
        (M::SECRET, Marks::SECRET),
        (M::NEEDED, Marks::NEEDED),
        (M::WRONG, Marks::WRONG),
        (M::LIVE, Marks::LIVE),
        (M::URGENT, Marks::URGENT),
    ]
    .into_iter()
    .fold(Marks::default(), |all, (theirs, ours)| {
        all.when(is.has(theirs), ours)
    })
}

/// What is said of a thing in a page whose top left is at `corner` of the frame, and of which
/// as much is seen as is in `view`.
fn thing_of(doc: DocId, t: &heard::Thing, parent: Id, corner: (i32, i32), view: Rect) -> Thing {
    let place = t.place.map_or(Rect::default(), |[x, y, w, h]| {
        let (left, top) = (corner.0.saturating_add(x), corner.1.saturating_add(y));
        let (right, bottom) = (left.saturating_add(w), top.saturating_add(h));
        let (x, y) = (left.max(view.x), top.max(view.y));
        let (right, bottom) = (right.min(view.right()), bottom.min(view.bottom()));
        if right <= x || bottom <= y {
            Rect::default()
        } else {
            Rect::new(x, y, right - x, bottom - y)
        }
    });
    Thing {
        id: Id {
            whose: doc.0,
            key: t.key,
        },
        parent,
        kind: kind_of(t.kind),
        name: clean(t.name.as_str()),
        about: clean(t.about.as_str()),
        value: t.value.as_ref().map(|v| clean(v.as_str())),
        place,
        check: t.check.map(|c| match c {
            heard::Tri::Off => Tri::Off,
            heard::Tri::On => Tri::On,
            heard::Tri::Partly => Tri::Partly,
        }),
        open: t.open,
        chosen: t.chosen,
        amount: t.amount.map(|a| Amount {
            now: a.now,
            least: a.least,
            most: a.most,
        }),
        caret: t.caret.zip(t.value.as_ref()).map(|(at, v)| {
            let long = v.as_str().chars().count();
            at.map(|n| usize::try_from(n).unwrap_or(long).min(long))
        }),
        is: marks_of(t.is),
    }
}

impl Heard {
    fn put(&mut self, t: heard::Thing) {
        let more = bytes_of(&t);
        if t.key == 0 || self.bytes.saturating_add(more) > MOST_BYTES {
            return;
        }
        if self.all.len() >= MOST && !self.all.contains_key(&t.key) {
            return;
        }
        let old = self.all.insert(t.key, t);
        let less = old.as_ref().map_or(0, bytes_of);
        self.bytes = self.bytes.saturating_add(more).saturating_sub(less);
    }

    fn drop(&mut self, key: u64) {
        let old = self.all.remove(&key);
        let less = old.as_ref().map_or(0, bytes_of);
        self.bytes = self.bytes.saturating_sub(less);
    }

    /// Everything that is in the document, what something is in before it.
    fn in_order(&self) -> Vec<&heard::Thing> {
        let mut inner: HashMap<u64, Vec<&heard::Thing>> = HashMap::new();
        for t in self.all.values() {
            inner.entry(t.parent).or_default().push(t);
        }
        for all in inner.values_mut() {
            all.sort_unstable_by_key(|t| std::cmp::Reverse((t.at, t.key)));
        }
        // There is one document, and what goes round in a circle is not in it.
        let mut rest: Vec<&heard::Thing> = inner.remove(&0).unwrap_or_default();
        rest.drain(..rest.len().saturating_sub(1));
        let mut out = Vec::with_capacity(self.all.len());
        while let Some(t) = rest.pop() {
            out.push(t);
            rest.extend(inner.remove(&t.key).unwrap_or_default());
        }
        out
    }
}

impl Shell {
    /// A program wants to hear what is in the window.
    pub(super) fn is_listened_to(&mut self) {
        self.hearing.on = true;
    }

    /// What a page says of what is in it.
    pub(super) fn heard_of(
        &mut self,
        doc: DocId,
        begins: bool,
        things: Vec<heard::Thing>,
        gone: &[u64],
        (focus, last): (u64, bool),
    ) {
        // One that was not asked is not listened to.
        let Some(h) = self.hearing.pages.get_mut(&doc) else {
            return;
        };
        if begins {
            *h = Heard::default();
        }
        for key in gone {
            h.drop(*key);
        }
        for t in things {
            h.put(t);
        }
        (h.focus, h.goes_on) = (focus, !last);
        self.hearing.news = true;
    }

    /// Say what is in the window, if somebody wants to hear it and it is another than before.
    pub(super) fn tell_what_there_is(&mut self, window: &mut dyn PlatformWindow) {
        if !self.hearing.on {
            return;
        }
        // The pages that the reader has before them, and what is in their frames.
        let top = self.active_doc_id();
        let mut shown = top.map(|d| self.tree_of(d)).unwrap_or_default();
        shown.retain(|d| self.docs.contains_key(d));
        let before: Vec<DocId> = self.hearing.pages.keys().copied().collect();
        for doc in before.into_iter().filter(|d| !shown.contains(d)) {
            self.hearing.pages.remove(&doc);
            if self.docs.contains_key(&doc) {
                let page = doc.page();
                self.pages.tell(ToPage::Listen { page, on: false });
            }
        }
        for doc in &shown {
            if !self.hearing.pages.contains_key(doc) {
                self.hearing.pages.insert(*doc, Heard::default());
                let page = doc.page();
                self.pages.tell(ToPage::Listen { page, on: true });
            }
        }

        let title = top.and_then(|d| self.docs.get(&d)).map(|d| d.title.clone());
        let title = title.unwrap_or_default();
        let chrome = self.chrome.tell(&title);
        let view = self.view();
        let place = |d: &DocId| {
            let corner = self.corner_of(*d);
            let at = (
                view.x.saturating_add(corner.0),
                view.y.saturating_add(corner.1),
            );
            let title = self.docs.get(d).map(|d| d.title.clone());
            (*d, at, title.unwrap_or_default())
        };
        let places: Vec<_> = shown.iter().map(place).collect();
        let focused = self.focused_id();
        let h = &mut self.hearing;
        if h.pages.values().any(|p| p.goes_on) {
            return;
        }
        let same = chrome == h.chrome && places == h.places && focused == h.focused;
        if same && !h.news {
            return;
        }
        h.news = false;

        let mut told = chrome.clone();
        // The document of a page that is in another is in the document of that.
        let mut around = PAGE;
        for (doc, corner, title) in &places {
            let Some(p) = h.pages.get(doc) else { continue };
            for t in p.in_order() {
                let is_document = t.parent == 0;
                let parent = if is_document {
                    around
                } else {
                    Id {
                        whose: doc.0,
                        key: t.parent,
                    }
                };
                let mut thing = thing_of(*doc, t, parent, *corner, view);
                if is_document {
                    thing.kind = Kind::Document;
                    if !title.is_empty() {
                        thing.name.clone_from(title);
                    }
                    if around == PAGE {
                        around = thing.id;
                    }
                    if told.focus.is_none() && focused == Some(*doc) {
                        told.focus = Some(thing.id);
                    }
                }
                told.all.push(thing);
            }
            let focus = Id {
                whose: doc.0,
                key: p.focus,
            };
            if chrome.focus.is_none() && focused == Some(*doc) && p.all.contains_key(&p.focus) {
                told.focus = Some(focus);
            }
        }
        // There is always something that has it.
        told.focus = told.focus.or(Some(WINDOW));
        (h.chrome, h.places, h.focused) = (chrome, places, focused);
        window.tell(told);
    }

    /// Have something in a page used, for the reader: a program that they use the window with
    /// says so.
    pub(super) fn use_in_page(&mut self, id: Id, how: Use) {
        let doc = DocId(id.whose);
        let there = self.hearing.pages.get(&doc);
        if there.is_none_or(|p| !p.all.contains_key(&id.key)) || !self.is_in_active(doc) {
            return;
        }
        if how != Use::Show {
            self.focus_on(doc);
            self.grant(doc, super::pages::Grants::acted);
            if let Some(d) = self.docs.get_mut(&doc) {
                d.touched = true;
            }
        }
        let how = match how {
            Use::Press => heard::Use::Press,
            Use::Focus => heard::Use::Focus,
            Use::Show => heard::Use::Show,
            Use::Fill(words) => heard::Use::Fill(WordText::truncated(words)),
            Use::Amount(to) => heard::Use::Amount(to),
        };
        self.pages.tell(ToPage::Use {
            page: doc.page(),
            key: id.key,
            how,
        });
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use px_ipc::page::ShortText;

    fn thing(key: u64, parent: u64, at: u32) -> heard::Thing {
        heard::Thing {
            key,
            parent,
            at,
            kind: heard::Kind::Text,
            name: WordText::truncated(format!("\u{202E}{key}")),
            about: ShortText::truncated(String::new()),
            value: None,
            place: Some([i32::MIN, 10, i32::MAX, i32::MAX]),
            check: None,
            open: None,
            chosen: None,
            amount: None,
            caret: Some([u32::MAX, 0]),
            is: heard::Marks(u32::MAX),
        }
    }

    #[test]
    fn what_goes_round_in_a_circle_is_nowhere() {
        let mut h = Heard::default();
        for t in [
            thing(1, 0, 0),
            thing(2, 1, 1),
            thing(3, 1, 0),
            // In each other, in itself, and in nothing that is there.
            thing(4, 5, 0),
            thing(5, 4, 0),
            thing(6, 6, 0),
            thing(7, 77, 0),
            // Another document, and one without a key.
            thing(8, 0, 1),
            thing(0, 1, 0),
        ] {
            h.put(t);
        }
        let keys: Vec<u64> = h.in_order().iter().map(|t| t.key).collect();
        assert_eq!(keys, [1, 3, 2]);
        h.put(thing(3, 2, 0));
        h.drop(99);
        let keys: Vec<u64> = h.in_order().iter().map(|t| t.key).collect();
        assert_eq!(keys, [1, 2, 3]);
        for key in 0..9 {
            h.drop(key);
        }
        assert_eq!((h.bytes, h.all.len()), (0, 0));
    }

    #[test]
    fn a_page_says_nothing_of_what_is_outside_of_it() {
        let view = Rect::new(0, 100, 800, 500);
        let around = Id { whose: 7, key: 1 };
        let place = |p| {
            let mut t = thing(1, 0, 0);
            t.place = p;
            thing_of(DocId(7), &t, around, (0, 100), view).place
        };
        assert_eq!(place(Some([10, 10, 20, 20])), Rect::new(10, 110, 20, 20));
        assert_eq!(place(Some([-10, -30, 20, 40])), Rect::new(0, 100, 10, 10));
        assert_eq!(place(Some([10, -90, 20, 20])), Rect::default());
        let all = Some([i32::MIN / 2, i32::MIN / 2, i32::MAX, i32::MAX]);
        assert!(view.contains(px_ui::geom::Point {
            x: place(all).x,
            y: place(all).y
        }));
        for odd in [
            [i32::MIN, 10, i32::MAX, i32::MAX],
            [i32::MAX, i32::MAX, i32::MAX, i32::MAX],
            [5, 5, -5, i32::MIN],
        ] {
            assert_eq!(place(Some(odd)), Rect::default(), "{odd:?}");
        }
        assert_eq!(place(None), Rect::default());
        let t = thing_of(DocId(7), &thing(9, 1, 0), around, (0, 0), view);
        assert_eq!((t.name.as_str(), t.id), ("9", Id { whose: 7, key: 9 }));
    }
}
