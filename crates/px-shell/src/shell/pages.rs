//! What the window knows of the pages it shows, and what it does when one says something.
//!
//! A page's process has read what a site sent, so nothing it says is taken for more than
//! a request. It may have a link followed or something copied only when the reader has
//! just done something in that page that can mean it ([`Grants`]); where it goes by itself
//! is in `going`. What it draws goes into its own area and nowhere else.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use px_ipc::page::{
    Base, Chunk, Cursor, FrameNo, FromPage, LongText, Look, MAX_CHUNK_BYTES, MAX_SENT_BYTES, Need,
    NeedId, News, PageId, Raw, Scrolled, SendAs, ShortText, ToPage, UrlText, Whom,
};
use px_net::browse::{Post, Source};
use px_net::transport::Cancel;
use px_paint::raster::Canvas;
use px_ui::geom::{Point, Rect};
use px_ui::input::{CursorShape, ResizeEdge};
use px_ui::platform::PlatformWindow;
use px_ui::tabs::TabId;
use px_ui::text::sanitize;
use px_websec::referrer::ReferrerPolicy;

use super::doors::Door;
use super::frames::{Nest, Next, Piece, put_rows};
use super::keeping::Keeper;
use super::saying::{Sayings, Waiting};
use super::shared::{Link, What};
use super::{Goal, KEPT, KEPT_IN_ALL, Shell, Trip};
use crate::arrive::{Arrived, beside};
use crate::loads::Step;
use crate::nav::{Location, Target};

/// How long the window hears pages out before it sees to everything else.
const TURN: Duration = Duration::from_millis(300);

/// The number of a page. It is never used twice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct DocId(pub u64);

impl DocId {
    pub(super) fn page(self) -> PageId {
        PageId(self.0)
    }
}

/// Something only a window can do.
pub(super) enum Errand {
    Redraw,
    Cursor(CursorShape),
    Copy(String),
    Paste,
    /// Whether text is typed, in a panel.
    Ime(bool),
    Window(px_ui::input::WindowAction),
    /// Whether files that are held over the window would be taken.
    Takes(bool),
}

/// Where a link goes that is not to take the place of its page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Side {
    /// In a tab behind this one.
    Behind,
    /// In a tab that comes to the front.
    Front,
    /// In a window of its own.
    Window,
}

/// What the reader's last act in a page lets that page ask for, once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Grants {
    /// Go somewhere else.
    pub go: bool,
    /// Put text on the clipboard.
    pub copy: bool,
    /// Have what is on it.
    pub paste: bool,
    /// Have the reader pick files for it.
    pub choose: bool,
    /// Have a file that it made saved.
    pub save: bool,
    /// Have itself put on paper, which is a file as well.
    pub print: bool,
    /// What it follows does not go in its own tab, but here.
    pub beside: Option<Side>,
    /// Have a menu at this point of the window.
    pub menu: Option<Point>,
    /// Have one where the page says that the keyboard is.
    pub menu_there: bool,
    /// Go on by itself from this point of the window (ADR 125).
    pub drift: Option<Point>,
}

impl Grants {
    /// The reader has pressed on something in it.
    pub(super) fn acted(&mut self) {
        self.go = true;
        self.choose = true;
        self.save = true;
        self.print = true;
    }
}

/// What a page sends that did not fit in one message.
#[derive(Default)]
pub(super) struct Sends {
    before: Vec<u8>,
    /// It said more than anybody may, so nothing of it is sent.
    too_much: bool,
}

impl Sends {
    fn more(&mut self, bytes: &[u8]) {
        self.too_much |= self.before.len().saturating_add(bytes.len()) > MAX_SENT_BYTES;
        if self.too_much {
            self.before = Vec::new();
        } else {
            self.before.extend_from_slice(bytes);
        }
    }

    /// All of it, with its end.
    fn whole(&mut self, end: &[u8]) -> Option<Vec<u8>> {
        self.more(end);
        let all = std::mem::take(self);
        (!all.too_much).then_some(all.before)
    }
}

/// What is known of a page.
pub(super) struct Doc {
    pub title: String,
    /// The page it is in, and by which frame, if it is in one.
    pub(super) inside: Option<(DocId, FrameNo)>,
    /// Which process it is in, but for the tab.
    pub(super) site: String,
    /// The tab that its process is of: another than its own for a page that is in one with
    /// whoever opened its window.
    pub(super) group: u64,
    /// Where it is, if it is in a frame: the history of the tab knows only the page at the
    /// top.
    pub(super) at: Option<Target>,
    /// Its frames, and those that show, the lowest first.
    pub(super) frames: BTreeMap<FrameNo, Nest>,
    pub(super) order: Vec<FrameNo>,
    /// What it has said of them that is for its next picture.
    pub(super) next: Next,
    /// The pages that have sent it a message and that it could reach in no other way.
    pub(super) known: Vec<DocId>,
    /// What it was told of the pages beside it, by how far around it the one is that they are in.
    pub(super) beside: BTreeMap<u8, Vec<px_ipc::page::Beside>>,
    /// The tabs that its scripts opened, by the numbers they gave them.
    pub opened: BTreeMap<u32, TabId>,
    /// How many bytes of messages it has been given and may not have read.
    pub(super) unread: usize,
    /// How far the reader has turned the wheel over it, as far as it has not said what
    /// came of that.
    pub(super) turned: (i32, i32),
    /// Where it was last told that the keyboard is.
    pub(super) keys: Option<px_ipc::page::Keys>,
    /// The tab it was opened in.
    pub(super) tab: TabId,
    /// By what its scripts keep things, once it has been given what they have.
    pub(super) keeper: Option<Keeper>,
    /// What its links and forms go out with, if it is from the web.
    pub from: Option<Arc<Source>>,
    /// What its links are relative to, when that is not its address.
    pub base: Option<String>,
    /// The load that fetches what it needs.
    pub(super) load: Option<u64>,
    /// The file it is.
    file: Option<PathBuf>,
    /// It is one of ours.
    pub(super) own: bool,
    /// It can be put aside and shown again as it is: all of it is here, and its site did
    /// not ask for it to be forgotten.
    keeps: bool,
    may_keep: bool,
    /// Where it ended up, for its address, and whether that is still a form's answer.
    pub(super) ended: Option<(String, bool)>,
    pub(super) failed: bool,
    /// Trackers that were not fetched for it.
    pub(super) trackers: u32,
    pub pictures: u32,
    /// It may have something to say when nothing was done to it.
    pub(super) astir: bool,
    /// How it was last told to be drawn.
    look: Option<Look>,
    /// The most bytes that a picture of it has been told to have.
    largest: usize,
    /// Rows for the next picture of it, and how many bytes they are.
    rows: (Vec<Piece>, usize),
    pub canvas: Option<Canvas>,
    cursor: Cursor,
    /// Where the link leads that the reader has their pointer on.
    leads: Option<Target>,
    pub typing: Option<(i32, i32, i32)>,
    pub selected: (bool, Option<String>),
    pub grants: Grants,
    /// It would be put on paper, and the reader does not know yet.
    pub wants_paper: bool,
    /// It is being put on paper, and what it says next about that counts.
    pub prints: bool,
    /// What it says to the reader, while it waits for them.
    pub(super) waiting: Option<Waiting>,
    /// Its server asks who the reader is.
    pub(super) door: Option<Door>,
    /// The name that it says a window has.
    pub(super) calls: ShortText,
    /// How much of its address goes along with what it asks for next, where it says.
    pub(super) refers: Option<ReferrerPolicy>,
    pub(super) sayings: Sayings,
    /// It wants to be heard before the reader leaves it, and they have done something in it
    /// that it was not asked about since.
    pub(super) holds: bool,
    pub(super) touched: bool,
    /// The reader pasted, and the clipboard has been asked.
    pub awaits_paste: bool,
    /// The first pieces of what it sends next.
    sends: Sends,
}

impl Shell {
    // -- looking them up ----------------------------------------------------------

    /// The page that the active tab shows.
    pub(super) fn active_doc_id(&self) -> Option<DocId> {
        self.tabs.get(self.active)?.doc
    }

    pub(super) fn active_doc(&self) -> Option<&Doc> {
        self.docs.get(&self.active_doc_id()?)
    }

    /// What a load says that is for the page it brought. Anything else is handed back.
    pub(super) fn hear_of_page(&mut self, load: u64, step: Step) -> Option<Step> {
        let found = self.docs.iter_mut().find(|(_, d)| d.load == Some(load));
        match (step, found) {
            (Step::Base(url), Some((_, d))) => d.base = Some(url),
            (Step::Body(bytes, last), Some((id, _))) => {
                let id = *id;
                self.send_body(id, &bytes, last);
            }
            (Step::Tracker, Some((id, _))) => {
                let id = *id;
                self.count_tracker(id);
            }
            (Step::Got { need, head, bytes }, Some((id, _))) => {
                let id = *id;
                if let Some(head) = head {
                    let page = id.page();
                    self.pages.tell(ToPage::Head { page, need, head });
                }
                self.give(id, need, bytes);
            }
            (Step::Goes { need, head, bytes }, Some((id, _))) => {
                let page = id.page();
                if let Some(head) = head {
                    self.pages.tell(ToPage::Head { page, need, head });
                }
                for (bytes, _) in pieces(&bytes).into_iter().filter(|_| !bytes.is_empty()) {
                    self.pages.tell(ToPage::Part {
                        page,
                        need,
                        bytes,
                        last: false,
                    });
                }
            }
            (Step::Cookies(all), Some((id, _))) => self.pages.tell(ToPage::Cookies {
                page: id.page(),
                cookies: LongText::truncated(all),
            }),
            // It is gone.
            (
                Step::Base(_)
                | Step::Body(..)
                | Step::Got { .. }
                | Step::Goes { .. }
                | Step::Cookies(_),
                None,
            ) => {}
            (other, _) => return Some(other),
        }
        None
    }

    pub(super) fn is_settled(&self, doc: DocId) -> bool {
        self.pages.is_settled(doc.page())
    }

    /// Whether what is on its way would change what the active tab shows of its page.
    pub(super) fn is_behind(&self) -> bool {
        let Some(t) = self.tabs.get(self.active) else {
            return false;
        };
        let ours = t.loading.as_ref().is_some_and(|l| l.id.is_none());
        match t.doc.and_then(|d| Some((d, self.docs.get(&d)?))) {
            None => ours,
            Some((id, d)) => {
                let wants = d.look.map(|l| (u32::from(l.size.0), u32::from(l.size.1)));
                let has = d.canvas.as_ref().map(|c| (c.width, c.height));
                wants != has || !self.is_settled(id) || ours || self.has_frames_behind(id)
            }
        }
    }

    // -- telling them -------------------------------------------------------------

    /// Put a page at a place.
    pub(super) fn place(&mut self, doc: DocId, at: Option<Scrolled>, fragment: Option<String>) {
        let fragment = fragment.and_then(|f| UrlText::new(f).ok());
        self.pages.tell(ToPage::Place {
            page: doc.page(),
            scrolled: at,
            fragment,
        });
    }

    /// Have a page make do with what it has.
    pub(super) fn stop_page(&mut self, doc: DocId) {
        if let Some(d) = self.docs.get_mut(&doc) {
            // Not all of it is here.
            d.may_keep = false;
            d.load = None;
            self.pages.tell(ToPage::Stop { page: doc.page() });
        }
        self.stop_frames(doc);
    }

    pub(super) fn drop_doc(&mut self, doc: DocId) {
        if let Some(d) = self.docs.remove(&doc) {
            self.pages.tell(ToPage::Close { page: doc.page() });
            if let Some(load) = d.load {
                self.loads.end(load);
            }
            self.drop_frames(d.frames);
            self.is_gone_from_site(doc);
            self.opener_is_gone(doc);
            if let Some((around, _)) = d.inside {
                self.tell_beside(around);
            }
        }
        self.held.take_if(|d| *d == doc);
        self.pointed.take_if(|d| *d == doc);
    }

    /// Give a page what it asked for, or say that it cannot have it.
    pub(super) fn give(&mut self, doc: DocId, need: NeedId, bytes: Option<Vec<u8>>) {
        let page = doc.page();
        match bytes {
            None => self.pages.tell(ToPage::Missing { page, need }),
            Some(bytes) => {
                for (bytes, last) in pieces(&bytes) {
                    self.pages.tell(ToPage::Part {
                        page,
                        need,
                        bytes,
                        last,
                    });
                }
            }
        }
    }

    /// Tell every page how it is to be drawn now: those of the active tab at the size of
    /// the page area, and the others not at all.
    pub(super) fn tell_looks(&mut self) {
        let typed = self.is_active();
        let zooms: Vec<(DocId, Look)> = self
            .tabs
            .get(self.active)
            .map(|t| {
                let coming = t.loading.as_ref().and_then(|l| {
                    let at = match &l.goal {
                        Goal::Go { entry, .. } => Some(&entry.at.loc),
                        Goal::Return { to } => t.history.get(*to).map(|e| &e.at.loc),
                        Goal::Aside | Goal::Finish => t.loc(),
                    };
                    Some((l.doc?, at, false))
                });
                let shown = t.doc.map(|d| (d, t.loc(), typed));
                let look = |(d, at, active)| (d, self.look_at(at, active));
                // What is shown and still loading is both, and is what is shown.
                coming.into_iter().chain(shown).map(look).collect()
            })
            .unwrap_or_default();
        // Those that programs look at, as large as if the reader did.
        let used: Vec<TabId> = self.programs.looks_at().collect();
        let theirs = self.tabs.iter().filter(|t| used.contains(&t.id));
        let theirs = theirs.filter_map(|t| Some((t.doc?, self.look_at(t.loc(), false))));
        let mut looks: BTreeMap<DocId, Look> = theirs.collect();
        looks.extend(zooms);
        let focused = self.focused_id();
        let tops: Vec<(DocId, Look)> = looks.iter().map(|(d, l)| (*d, *l)).collect();
        for (top, look) in tops {
            for (doc, size) in self.sizes_in(top) {
                looks.insert(doc, Look { size, ..look });
            }
        }
        for (id, d) in &mut self.docs {
            let look = looks.get(id).map(|l| Look {
                active: l.active && focused == Some(*id),
                ..*l
            });
            if look != d.look {
                d.look = look;
                d.largest = d.largest.max(look.map_or(0, |l| area(l.size)));
                if look.is_none() {
                    // Whole again when it is next looked at.
                    d.canvas = None;
                    d.rows = Default::default();
                }
                self.pages.tell(ToPage::Show {
                    page: id.page(),
                    look,
                });
            }
        }
    }

    /// Tell a page that nobody looks at how large it will be when somebody does.
    fn tell_size(&mut self, id: DocId) {
        if self.docs.get(&id).is_none_or(|d| d.look.is_some()) {
            return;
        }
        let at = self.docs.get(&id).and_then(|d| d.at.as_ref());
        let look = self.look_at(at.map(|t| &t.loc), false);
        for look in [Some(look), None] {
            let page = id.page();
            self.pages.tell(ToPage::Show { page, look });
        }
    }

    /// How a page at this address is shown in the whole page area.
    fn look_at(&self, at: Option<&Location>, active: bool) -> Look {
        let v = self.view();
        let edge = |n: i32| u16::try_from(n.clamp(1, i32::from(px_ipc::page::MAX_EDGE)));
        // To a page the scale of the screen is no more than zoom.
        let zoom = i32::try_from(self.zoom_of(at)).unwrap_or(100);
        Look {
            size: (edge(v.w).unwrap_or(1), edge(v.h).unwrap_or(1)),
            zoom: u16::try_from(zoom * self.chrome.scale()).unwrap_or(100),
            active,
        }
    }

    // -- a page that arrives ------------------------------------------------------

    /// A page has come for a tab: hand it to a process, and wait until it can be shown.
    pub(super) fn arrive(&mut self, tab: usize, page: Arrived) {
        let opened = self.still_opened(tab, page.from.as_deref());
        let near = opened.as_ref().and_then(|_| self.near_in(tab, &page));
        let near = page.near.or(near);
        if near.is_none() {
            self.tell_left(tab);
        }
        let opened = opened.filter(|_| !self.is_told_nothing(tab));
        let id = self.new_doc_id();
        let Some(t) = self.tabs.get_mut(tab) else {
            return;
        };
        let group = near.map_or(t.id.0, |n| n.group);
        let home = page.home(group);
        let of = t.id;
        let Some(loading) = &mut t.loading else {
            return;
        };
        loading.doc = Some(id);
        let load = loading.id.filter(|_| !page.failed);
        if let Some(l) = loading.id.filter(|_| page.failed) {
            // One of ours in its place, which needs nothing.
            self.loads.end(l);
            loading.id = None;
        }
        let (at, fragment) = match &mut loading.goal {
            Goal::Go { entry, .. } => {
                if page.fragment.is_some() {
                    entry.at.fragment.clone_from(&page.fragment);
                }
                (None, entry.at.fragment.clone())
            }
            Goal::Return { to } => {
                let e = t.history.get(*to);
                // A tab that has shown nothing yet begins where its address says.
                let new = e.filter(|e| !e.seen && t.doc.is_none());
                let fragment = new.and_then(|e| e.at.fragment.clone());
                (e.map(|e| e.scroll.clone()), fragment)
            }
            Goal::Aside | Goal::Finish => (None, None),
        };
        let (mut opening, mut body) = (page.opening.clone(), page.body.clone());
        if page.site.is_empty()
            && let Ok(own) = std::str::from_utf8(&body)
        {
            let dark = self.theme == px_ui::theme::Theme::Dark;
            body = px_pages::in_window(own, dark, self.net.is_private()).into_bytes();
        }
        opening.opened = opened;
        let (asks, more) = (page.asks, page.more);
        let mut doc = Doc::new(of, page, load);
        doc.group = group;
        // One that is put aside would still be what the other finds there.
        doc.may_keep &= near.is_none();
        self.docs.insert(id, doc);
        if let Some(asks) = asks {
            self.asks_who(id, asks);
        }
        if let Some(n) = near {
            self.pages.tell(ToPage::Near {
                page: n.by,
                opens: id.page(),
                number: n.number,
            });
        }
        self.pages.open(id.page(), &home, opening);
        self.tell_places(tab, id);
        // Its scripts ask how large the window is as soon as they run.
        self.tell_looks();
        self.tell_size(id);
        self.place(id, at, fragment);
        self.send_body(id, &body, !more);
    }

    /// Give a page more of its body, and say whether that is the end of it.
    pub(super) fn send_body(&mut self, doc: DocId, body: &[u8], ends: bool) {
        for (bytes, last) in pieces(body) {
            let page = doc.page();
            let last = last && ends;
            self.pages.tell(ToPage::Body { page, bytes, last });
        }
    }

    /// A page can be shown: put it where it belongs.
    pub(super) fn commit(&mut self, doc: DocId) {
        if self.commit_in(doc) {
            return;
        }
        let waits = |t: &super::TabState| {
            let l = t.loading.as_ref();
            l.is_some_and(|l| l.doc == Some(doc) && !matches!(l.goal, Goal::Finish))
        };
        let Some(tab) = self.tabs.iter().position(waits) else {
            return;
        };
        let (Some(t), Some(d)) = (self.tabs.get_mut(tab), self.docs.get_mut(&doc)) else {
            return;
        };
        let Some(loading) = &mut t.loading else {
            return;
        };
        let more = std::mem::take(&mut loading.more);
        match std::mem::replace(&mut loading.goal, Goal::Finish) {
            Goal::Go { entry, replace, .. } => {
                let entry = super::Entry { doc, ..*entry };
                t.put(entry, replace);
            }
            Goal::Return { to } => {
                t.pos = to.min(t.history.len().saturating_sub(1));
                // Every entry for this document has the new page of it.
                let old = t.history.get(t.pos).map(|e| e.doc);
                for e in t.history.iter_mut().filter(|e| Some(e.doc) == old) {
                    e.doc = doc;
                }
            }
            Goal::Aside | Goal::Finish => {}
        }
        // A page that ended elsewhere (a redirect) makes every entry for it say where, so
        // the address shown is the one that answered.
        if let Some((url, posted)) = d.ended.take() {
            let end = Target::web(&url).loc;
            for e in t.history.iter_mut().filter(|e| e.doc == doc) {
                e.at.loc = end.clone();
                e.post = e.post.take().filter(|_| posted);
            }
        }
        if !d.failed
            && let Some(e) = t.history.get_mut(t.pos).filter(|e| e.doc == doc)
            && !std::mem::replace(&mut e.seen, true)
            && let Location::Web(url) = &e.at.loc
            && !t.apart
        {
            self.shared.library().visit(&self.net, url, &d.title);
        }
        for mut entry in more {
            // It was the page that went on from there, and not the reader.
            let alone = std::mem::take(&mut entry.passed);
            if let Some(here) = t.history.get_mut(t.pos) {
                here.passed |= alone;
            }
            t.put(entry, false);
        }
        self.swap_doc(tab, doc);
    }

    /// All of a page is here. Its load goes on for what its scripts may still ask for.
    fn complete(&mut self, doc: DocId, pictures: u32) {
        if let Some(d) = self.docs.get_mut(&doc) {
            d.pictures = pictures;
            d.keeps = d.may_keep;
        }
        self.complete_in(doc);
        for t in &mut self.tabs {
            t.loading.take_if(|l| l.doc == Some(doc));
        }
    }

    /// Show `doc` in a tab, putting aside what was there if the history can come back to
    /// it.
    pub(super) fn swap_doc(&mut self, tab: usize, doc: DocId) {
        let before = self.tabs.get(tab).and_then(|t| t.doc);
        let has_locks = before.is_some_and(|d| self.has_locks(d));
        if let Some(t) = self.tabs.get(tab).filter(|t| t.doc != Some(doc)) {
            self.forget_leaving(t.id);
        }
        let Some(t) = self.tabs.get_mut(tab) else {
            return;
        };
        let old = t.doc.replace(doc).filter(|d| *d != doc);
        // Who is to wake, and who to sleep.
        let mut change = Vec::new();
        if t.kept.contains(&doc) {
            t.kept.retain(|d| *d != doc);
            change.push((doc, false));
        }
        let mut gone = Vec::new();
        if let Some(old) = old {
            if !has_locks && self.docs.get(&old).is_some_and(|d| d.keeps) {
                t.kept.push(old);
                change.push((old, true));
            } else {
                gone.push(old);
            }
        }
        let history = &t.history;
        t.kept.retain(|d| {
            let wanted = history.iter().any(|e| e.doc == *d);
            if !wanted {
                gone.push(*d);
            }
            wanted
        });
        let over = t.kept.len().saturating_sub(KEPT);
        gone.extend(t.kept.drain(..over));
        // Each may be a process, so there is a limit for all tabs together.
        while self.tabs.iter().map(|t| t.kept.len()).sum::<usize>() > KEPT_IN_ALL {
            let first = |t: &super::TabState| t.kept.first().copied();
            let Some(oldest) = self.tabs.iter().filter_map(first).min() else {
                break;
            };
            for t in &mut self.tabs {
                t.kept.retain(|d| *d != oldest);
            }
            gone.push(oldest);
        }
        for (doc, asleep) in change {
            for d in self.tree_of(doc) {
                let page = d.page();
                self.pages.tell(ToPage::Sleep { page, asleep });
            }
        }
        for doc in gone {
            self.drop_doc(doc);
        }
    }

    /// The process that held a page is gone.
    fn lost(&mut self, doc: DocId) {
        let Some(d) = self.docs.remove(&doc) else {
            return;
        };
        self.held.take_if(|d| *d == doc);
        self.pointed.take_if(|d| *d == doc);
        if let Some(load) = d.load {
            self.loads.end(load);
        }
        self.drop_frames(d.frames);
        self.is_gone_from_site(doc);
        if let Some((page, frame)) = d.inside {
            self.lost_in(page, frame, doc, d.own);
            return;
        }
        for t in &mut self.tabs {
            t.kept.retain(|k| *k != doc);
        }
        let holds = |t: &super::TabState| {
            t.doc == Some(doc) || t.loading.as_ref().is_some_and(|l| l.doc == Some(doc))
        };
        let Some(tab) = self.tabs.iter().position(holds) else {
            return;
        };
        let Some(t) = self.tabs.get_mut(tab) else {
            return;
        };
        let loading = t.loading.take_if(|l| l.doc == Some(doc));
        if t.doc == Some(doc) {
            t.doc = None;
        }
        let here = t.pos;
        if d.own {
            // Not even a page that says so can be shown.
            let why = self.pages.trouble();
            self.words = Some(why.unwrap_or_else(|| px_brand::ui::PAGE_LOST.to_string()));
            return;
        }
        let goal = match loading.map(|l| l.goal) {
            None | Some(Goal::Finish) => Goal::Return { to: here },
            Some(goal) => goal,
        };
        let name = match &goal {
            Goal::Go { entry, .. } => entry.at.loc.fallback_title(),
            _ => self
                .tabs
                .get(tab)
                .map(|t| self.title_of(t))
                .unwrap_or_default(),
        };
        let page = Arrived::failed(&px_pages::error_page(&name, px_brand::ui::PAGE_LOST));
        self.load(tab, goal, None, Some(page));
    }

    // -- what they say ------------------------------------------------------------

    /// Tell the pages what is new, and do what they say. Returns whether any said
    /// anything.
    pub(super) fn turn(&mut self) -> bool {
        let mut any = false;
        // A page that never stops talking has the rest heard the next time.
        let since = Instant::now();
        for _ in 0..64 {
            self.tell_looks();
            self.tell_what_is_sought();
            self.pages.flush();
            let news = self.pages.news();
            if news.is_empty() {
                break;
            }
            any = true;
            for n in news {
                match n {
                    News::Said(m) => self.hear(m),
                    News::Gone(page) => self.lost(DocId(page.0)),
                }
            }
            if since.elapsed() > TURN {
                break;
            }
        }
        if any {
            self.sync();
        }
        any
    }

    fn hear(&mut self, said: FromPage) {
        let Some(id) = said.page().map(|p| DocId(p.0)) else {
            return;
        };
        let is_active = self.is_in_active(id);
        let is_attended = self.is_attended(id);
        let is_pointed = self.pointed == Some(id);
        let Some(d) = self.docs.get_mut(&id) else {
            // It has been closed.
            return;
        };
        // What it says of the next thing alone is of this.
        let refers = d.refers.take();
        match said {
            FromPage::Needs {
                id: need,
                need: what,
                ..
            } => match what {
                Need::Kept => self.give_kept(id, need),
                what => self.fetch(id, need, what, refers),
            },
            FromPage::Say {
                need,
                word,
                last,
                bytes,
                ..
            } => {
                if let Some(load) = d.load {
                    self.loads.say(load, need, (word, last, bytes.into_vec()));
                }
            }
            FromPage::Forget { need, .. } => {
                if let Some(load) = d.load {
                    self.loads.forget(load, need);
                }
            }
            FromPage::Title { title, .. } => d.title = sanitize(title.as_str()),
            FromPage::Ready { .. } => self.commit(id),
            FromPage::Whole { pictures, .. } => self.complete(id, pictures),
            FromPage::Rows { y, pixels, .. } => {
                // More than a few pictures' worth means that no picture is coming.
                let most = d.look.map_or(0, |l| area(l.size).saturating_mul(3));
                d.rows.1 = d.rows.1.saturating_add(pixels.as_slice().len());
                if d.rows.1 <= most {
                    d.rows.0.push(Piece::Rows(y, pixels.into_vec()));
                }
            }
            FromPage::Slid { y, rows, by, .. } => {
                // Moving them is as much work as if they had come, and one is something.
                let (most, row) = d.look.map_or((0, 0), |l| {
                    (area(l.size).saturating_mul(3), usize::from(l.size.0) * 4)
                });
                let work = row.saturating_mul(usize::from(rows)).max(1 << 10);
                d.rows.1 = d.rows.1.saturating_add(work);
                if d.rows.1 <= most {
                    d.rows.0.push(Piece::Moved(y, rows, by));
                }
            }
            FromPage::Drawn { size, .. } => d.draw(size),
            FromPage::At { scrolled, .. } => {
                for t in &mut self.tabs {
                    let coming = t.loading.as_mut().filter(|l| l.doc == Some(id));
                    let entry = match coming.map(|l| &mut l.goal) {
                        // It is where it belongs before it can be shown.
                        Some(Goal::Go { entry, .. }) => Some(&mut **entry),
                        Some(Goal::Return { to }) => t.history.get_mut(*to),
                        _ => t.history.get_mut(t.pos).filter(|e| e.doc == id),
                    };
                    if let Some(e) = entry {
                        e.scroll = scrolled.clone();
                    }
                }
            }
            FromPage::Cursor { cursor, .. } => {
                d.cursor = cursor;
                if is_active && is_pointed {
                    self.point(cursor);
                }
            }
            FromPage::Leads { to, .. } => {
                let to = to.and_then(|to| self.pressed_target(id, to.as_str()));
                if let Some(d) = self.docs.get_mut(&id) {
                    d.leads = to;
                }
                self.say_where();
            }
            FromPage::Typing { caret, .. } => d.typing = caret,
            FromPage::Selected { any, text, .. } => {
                d.selected = (any, text.map(|t| t.into_string()));
            }
            FromPage::Found { found, .. } => self.has_found(id, found),
            FromPage::Shows { top, high, .. } => self.shows(id, (top, high)),
            FromPage::Copy { text, .. } => {
                if std::mem::take(&mut d.grants.copy) {
                    self.errands.push(Errand::Copy(text.into_string()));
                }
            }
            FromPage::Paste { .. } => {
                if std::mem::take(&mut d.grants.paste) {
                    d.awaits_paste = true;
                    self.errands.push(Errand::Paste);
                }
            }
            FromPage::Asks {
                number,
                wants,
                text,
                given,
                ..
            } => self.says(id, wants, number, [text, given]),
            FromPage::Choose { many, accept, .. } => {
                if std::mem::take(&mut d.grants.choose) && is_active {
                    self.choose(id, many, accept.as_str());
                }
            }
            FromPage::Sends { bytes, .. } => {
                d.sends.more(bytes.as_slice());
            }
            FromPage::Calls { name, .. } => {
                d.calls = name;
                d.refers = refers;
            }
            FromPage::Refers { policy, all, .. } => {
                let policy = ReferrerPolicy::from_token(policy.as_str());
                if !all {
                    d.refers = policy;
                } else if let (Some(from), Some(policy)) = (&d.from, policy) {
                    from.refer(policy);
                }
            }
            FromPage::Follow {
                href, into, save, ..
            } => {
                if std::mem::take(&mut d.grants.go) && is_attended {
                    let beside = d.grants.beside.take();
                    self.follow(id, into, href.as_str(), save, (beside, refers));
                }
            }
            FromPage::Open {
                number,
                address,
                name,
                ..
            } => {
                let may = std::mem::take(&mut d.grants.go) && is_attended;
                self.open_for(id, number, address.as_str(), name, may);
            }
            FromPage::Close { whom, .. } => self.close_for(id, whom),
            FromPage::Adrift { .. } => {
                if let Some(at) = d.grants.drift.take()
                    && is_attended
                {
                    self.drift(id, at, at, false);
                }
            }
            FromPage::Menu { what, .. } => {
                if let Some(at) = d.grants.menu.take()
                    && is_attended
                {
                    self.open_here(id, *what, at, refers);
                }
            }
            FromPage::MenuAt { at, what, .. } => {
                if std::mem::take(&mut d.grants.menu_there) && is_attended {
                    let (v, corner) = (self.view(), self.corner_of(id));
                    // Wherever the page says that it is, it is in the page.
                    let x = corner.0.saturating_add(at.0).clamp(0, v.w);
                    let y = corner.1.saturating_add(at.1).clamp(0, v.h);
                    let at = Point {
                        x: v.x + x,
                        y: v.y + y,
                    };
                    self.open_here(id, *what, at, refers);
                }
            }
            FromPage::Save {
                name, kind, bytes, ..
            } => {
                let bytes = d.sends.whole(bytes.as_slice());
                // What is in a frame puts nothing in the reader's folder.
                let may = std::mem::take(&mut d.grants.save) && d.inside.is_none();
                if may && is_active {
                    self.save_made(id, name.as_str(), kind.as_str(), bytes);
                }
            }
            FromPage::Print { .. } => {
                // The reader is told once they see it: a page may want this as it opens.
                let old = std::mem::replace(&mut d.wants_paper, d.inside.is_none());
                if is_active && self.may_print(id) {
                    if let Some(d) = self.docs.get_mut(&id) {
                        d.wants_paper = old;
                    }
                    self.print(id, true);
                }
            }
            FromPage::Printed { name, bytes, .. } => {
                let bytes = d.sends.whole(bytes.as_slice());
                if !std::mem::take(&mut d.prints) {
                    return;
                }
                if bytes.as_ref().is_some_and(Vec::is_empty) {
                    self.words = Some(px_brand::ui::NO_PDF.to_string());
                } else {
                    let top = self.root_of(id);
                    self.save_made(top, name.as_str(), "application/pdf", bytes);
                }
            }
            FromPage::Submit {
                action, send, into, ..
            } => {
                let before = std::mem::take(&mut d.sends);
                let alone = !(std::mem::take(&mut d.grants.go) && is_attended);
                self.submit(id, into, action.as_str(), (send, before), (alone, refers));
            }
            FromPage::Go {
                address,
                replace,
                whom,
                ..
            } => {
                let alone = !(std::mem::take(&mut d.grants.go) && is_attended);
                self.go(id, whom, address.as_str(), (replace, alone), refers);
            }
            FromPage::Frame { frame, said, .. } => self.frame_said(id, frame, *said),
            FromPage::Unframe { frame, .. } => self.unframe(id, frame),
            FromPage::Frames { places, .. } => d.next.place(places),
            FromPage::Over {
                frame, y, pixels, ..
            } => {
                let most = d.look.map_or(0, |l| area(l.size).saturating_mul(8));
                d.next.over(frame, y, pixels.into_vec(), most);
            }
            FromPage::Unscrolled { by, .. } => self.unscrolled(id, by),
            FromPage::Apart { number, .. } => self.is_apart(id, number),
            FromPage::Post {
                whom,
                meant_for,
                data,
                ..
            } => {
                if let Some(data) = d.sends.whole(data.as_slice()) {
                    self.post(id, whom, meant_for.as_str(), data);
                }
            }
            FromPage::Reload { .. } => self.reload(id),
            FromPage::Travel { by, .. } => self.go_by(id, by),
            FromPage::Moved {
                address,
                replace,
                mark,
                ..
            } => {
                let alone = !(replace || std::mem::take(&mut d.grants.go) && is_attended);
                self.moved(id, address.as_str(), replace, mark, alone);
            }
            FromPage::Astir { astir, .. } => d.astir = astir,
            FromPage::Holds { holds, .. } => d.holds = holds,
            FromPage::Stays { stays, .. } => self.has_answered(id, stays),
            FromPage::Focus { to, .. } => self.move_focus(id, to),
            FromPage::Tabbed { to, back, .. } => self.tab_leads(id, to, back),
            FromPage::Takes { takes, last, .. } => self.takes(id, takes, last),
            FromPage::Told {
                bytes, last, fine, ..
            } => self.told(id, bytes.as_slice(), last, fine),
            FromPage::Keep { store, change, .. } => self.keep(id, store, change),
            FromPage::Shelf { name, .. } => self.give_shelf(id, name),
            FromPage::Shelve {
                name, steps, last, ..
            } => self.shelve(id, name, &steps, last),
            FromPage::Lock {
                number,
                name,
                shared,
                wish,
                ..
            } => self.lock(id, number, (name, shared), wish),
            FromPage::Unlock { number, .. } => self.unlock(id, number),
            FromPage::Heard {
                begins,
                things,
                gone,
                focus,
                last,
                ..
            } => self.heard_of(
                id,
                begins,
                things.into_vec(),
                gone.as_slice(),
                (focus, last),
            ),
            FromPage::Locks { .. } => self.tell_of_locks(id),
            FromPage::Broadcast { name, data, .. } => self.broadcast(id, &name, &data),
            FromPage::SetCookie { cookie, .. } => {
                if let Some(load) = d.load {
                    self.loads.set_cookie(load, cookie.into_string());
                }
            }
            // They are about no page.
            FromPage::Tock(_)
            | FromPage::FindFace { .. }
            | FromPage::ReadFace(_)
            | FromPage::Waits { .. } => {}
        }
    }

    /// Get a page something it needs, if it may have it.
    fn fetch(&mut self, doc: DocId, need: NeedId, what: Need, refers: Option<ReferrerPolicy>) {
        let Some(d) = self.docs.get_mut(&doc) else {
            return;
        };
        let sends = match &what {
            Need::Fetch(f) => d.sends.whole(f.body.as_slice()),
            _ => Some(Vec::new()),
        };
        if let Some(load) = d.load {
            let asked = sends.is_some_and(|body| self.loads.want(load, need, what, body, refers));
            if !asked {
                self.give(doc, need, None);
            }
        } else {
            let bytes = d.file.as_deref().and_then(|page| beside(page, &what));
            self.give(doc, need, bytes);
        }
    }

    pub(super) fn follow(
        &mut self,
        page: DocId,
        into: Whom,
        href: &str,
        save: Option<ShortText>,
        (beside, refers): (Option<Side>, Option<ReferrerPolicy>),
    ) {
        if let Some(at) = self.pressed_target(page, href) {
            if self.docs.get(&page).is_some_and(|d| d.own)
                && let Location::Web(url) = &at.loc
                && let Some(who) = crate::search::asked_by(url)
            {
                self.net.picked_search(who);
            }
            if save.is_none() && beside == Some(Side::Window) && self.may_open_window(page) {
                let from = self.docs.get(&page).and_then(|d| d.from.clone());
                self.open_window(What::Link(Box::new(Link { at, from, refers })));
                return self.point(Cursor::Default);
            }
            // For saving no other window is needed.
            let into = match (&save, beside) {
                (Some(_), _) => Whom::Own,
                (None, Some(_)) => Whom::Beside,
                (None, None) => into,
            };
            let trip = Trip {
                save: save.map(ShortText::into_string),
                behind: matches!(beside, Some(Side::Behind | Side::Window)),
                refers,
                ..Trip::from_page(at, page)
            };
            let d = self.docs.get(&page);
            if trip.save.is_some() && d.is_some_and(|d| d.inside.is_some()) {
                // What is in a frame stays there, and the file is for the reader.
                if d.is_some_and(|d| d.from.as_ref().is_none_or(|f| f.may_save())) {
                    self.leave(self.root_of(page), trip);
                }
            } else {
                self.send(into, trip);
            }
            self.point(Cursor::Default);
        }
    }

    /// Save what is at an address, wherever that is, because the reader said so.
    pub(super) fn save_by_reader(&mut self, page: DocId, address: &str) {
        if let Some(at) = self.link_target(page, address) {
            let trip = Trip {
                save: Some(String::new()),
                saves: true,
                ..Trip::from_page(at, page)
            };
            // By the page at the top: a frame has nothing to do with it.
            self.leave(self.root_of(page), trip);
        }
    }

    /// Whether the reader has pressed something for which this page may have itself printed:
    /// in it, or in one that may do with it what it likes. Shops put what is to be printed in
    /// a frame and press nothing there.
    fn may_print(&mut self, page: DocId) -> bool {
        let pressed = |d: (&DocId, &Doc)| d.1.grants.print.then_some(*d.0);
        let mut all = self.docs.iter().filter_map(pressed);
        let Some(by) = all.find(|d| *d == page || self.are_near(*d, page)) else {
            return false;
        };
        let grants = self.docs.get_mut(&by).map(|d| &mut d.grants.print);
        grants.is_some_and(std::mem::take)
    }

    /// Have a page put on paper: as it is, or as it was when it `asked`.
    pub(super) fn print(&mut self, page: DocId, asked: bool) {
        if let Some(d) = self.docs.get_mut(&page) {
            d.prints = true;
            let page = page.page();
            self.pages.tell(ToPage::Paper { page, asked });
        }
    }

    /// Put a file that a page made in the downloads folder.
    fn save_made(&mut self, page: DocId, name: &str, kind: &str, bytes: Option<Vec<u8>>) {
        let tab = self.tab_of(page);
        if !tab.is_some_and(|t| self.how(t).saves) {
            return;
        }
        let Some(bytes) = bytes else {
            self.words = Some(px_brand::ui::TOO_LARGE_TO_SAVE.to_string());
            return;
        };
        self.save_file(name, kind, bytes);
    }

    /// Put a file in the downloads folder, where the reader sees it come.
    pub(super) fn save_file(&mut self, name: &str, kind: &str, bytes: Vec<u8>) {
        let cancel = Cancel::default();
        if let Some((id, what)) = self.loads.save(name, kind, bytes, &cancel) {
            self.saves.begin(id, what, cancel);
            self.tell_downloads();
            self.chrome.show_downloads();
        }
    }

    /// Go where a form goes (HTML "form submission algorithm", from step 12 on).
    fn submit(
        &mut self,
        page: DocId,
        into: Whom,
        action: &str,
        (send, mut before): (SendAs, Sends),
        (alone, refers): (bool, Option<ReferrerPolicy>),
    ) {
        let to = if action.is_empty() {
            self.place_of(page).map(|at| Target::from(at.loc))
        } else {
            self.link_target(page, action)
        };
        let Some(mut at) = to else { return };
        let mut post = None;
        if let Location::Web(url) = &mut at.loc {
            match send {
                SendAs::Query(query) => {
                    let end = url.find('?').unwrap_or(url.len());
                    url.truncate(end);
                    url.push('?');
                    url.push_str(query.as_str());
                }
                SendAs::Body {
                    content_type,
                    bytes,
                } => {
                    let content_type = content_type.into_string();
                    // A header is one line.
                    if content_type.chars().any(char::is_control) {
                        return;
                    }
                    let Some(body) = before.whole(bytes.as_slice()) else {
                        self.words = Some(px_brand::ui::TOO_LARGE_TO_SEND.to_string());
                        return;
                    };
                    post = Some(Arc::new(Post { content_type, body }));
                }
            }
        }
        let trip = Trip {
            form: true,
            post,
            alone,
            replace: alone,
            refers,
            ..Trip::from_page(at, page)
        };
        self.send_form(page, into, trip);
    }

    // -- the window ---------------------------------------------------------------

    /// Have the pointer look like this.
    fn point(&mut self, cursor: Cursor) {
        let shape = match self.drifting().unwrap_or(cursor) {
            Cursor::Default => CursorShape::Default,
            Cursor::Text => CursorShape::Text,
            Cursor::Hand => CursorShape::Pointer,
            Cursor::Busy => CursorShape::Busy,
            Cursor::Cross => CursorShape::Cross,
            Cursor::Move => CursorShape::Move,
            Cursor::Forbidden => CursorShape::Forbidden,
            Cursor::Across => CursorShape::Resize(ResizeEdge::East),
            Cursor::UpDown => CursorShape::Resize(ResizeEdge::South),
            Cursor::Falling => CursorShape::Resize(ResizeEdge::SouthEast),
            Cursor::Rising => CursorShape::Resize(ResizeEdge::NorthEast),
        };
        if shape != self.shape {
            self.shape = shape;
            self.errands.push(Errand::Cursor(shape));
        }
    }

    /// As the page under it has it.
    pub(super) fn point_as_page(&mut self) {
        let over = self.pointed.or(self.active_doc_id());
        if let Some(cursor) = over.and_then(|d| self.docs.get(&d)).map(|d| d.cursor) {
            self.point(cursor);
        }
        self.say_where();
    }

    /// Show where the link leads that the pointer is on, or that has the keyboard. The address is
    /// one that the window has read and would go to, and not what the page has to say of it.
    pub(super) fn say_where(&mut self) {
        let has = [self.pointed, self.focused_id(), self.active_doc_id()];
        let mut has = has.into_iter().flatten().filter(|d| self.is_in_active(*d));
        let to = has.find_map(|d| self.docs.get(&d)?.leads.as_ref());
        let shown = to.map(Target::display);
        if self.chrome.set_leads(shown) {
            self.errands.push(Errand::Redraw);
        }
    }

    pub(super) fn run_errands(&mut self, window: &mut dyn PlatformWindow) {
        let mut redraw = false;
        for e in self.errands.drain(..) {
            match e {
                Errand::Redraw => redraw = true,
                Errand::Cursor(shape) => window.set_cursor(shape),
                Errand::Copy(text) => window.clipboard_write(&text),
                Errand::Ime(on) => window.set_ime_allowed(on),
                Errand::Takes(takes) => window.takes_files(takes),
                Errand::Window(action) => window.window_action(action),
                Errand::Paste => window.clipboard_request_read(),
            }
        }
        if redraw {
            window.request_redraw();
        }
    }

    /// Whether what the reader types goes to the page.
    pub(super) fn is_active(&self) -> bool {
        self.chrome.window_focused() && !self.chrome.has_keyboard_focus()
    }

    /// Tell the window whether text is being typed, and where.
    pub(super) fn tell_input_method(&mut self, window: &mut dyn PlatformWindow) {
        let doc = self.focused_id().filter(|_| self.is_active());
        let caret = doc.and_then(|id| Some((self.docs.get(&id)?.typing?, self.corner_of(id))));
        let caret =
            caret.map(|((x, y, h), at)| (at.0.saturating_add(x), at.1.saturating_add(y), h));
        let typing = caret.is_some();
        // The address bar speaks for itself while it is the one typed in.
        if typing != self.typing && (typing || !self.chrome.has_keyboard_focus()) {
            window.set_ime_allowed(typing);
        }
        self.typing = typing;
        if let Some((x, y, h)) = caret {
            let v = self.view();
            // Wherever the page says that it is, it is in the page.
            let (x, y) = (x.clamp(0, v.w), y.clamp(0, v.h));
            let k = self.chrome.scale();
            let (x, y) = (k.back(v.x + x), k.back(v.y + y));
            window.set_ime_cursor_area(Rect::new(x, y, 1, k.back(h.clamp(0, v.h))));
        }
    }
}

impl Doc {
    /// A page that has just come, which the load `load` answers for.
    pub(super) fn new(tab: TabId, page: Arrived, load: Option<u64>) -> Doc {
        Doc {
            inside: None,
            at: None,
            frames: BTreeMap::new(),
            order: Vec::new(),
            next: Next::default(),
            known: Vec::new(),
            beside: BTreeMap::new(),
            opened: BTreeMap::new(),
            unread: 0,
            turned: (0, 0),
            keys: None,
            title: String::new(),
            tab,
            keeper: None,
            from: page.from,
            base: match &page.opening.base {
                Base::Web(url) if page.written => Some(url.as_str().to_owned()),
                _ => None,
            },
            load,
            file: match &page.opening.base {
                Base::File(p) => Some(PathBuf::from(p.as_str())),
                _ => None,
            },
            own: page.site.is_empty(),
            site: page.site,
            group: tab.0,
            keeps: false,
            may_keep: !page.failed && !page.no_store,
            ended: page.final_url.map(|u| (u, page.posted)),
            failed: page.failed,
            trackers: 0,
            pictures: 0,
            astir: false,
            look: None,
            largest: 0,
            rows: Default::default(),
            canvas: None,
            cursor: Cursor::Default,
            leads: None,
            typing: None,
            selected: (false, None),
            grants: Grants::default(),
            prints: false,
            wants_paper: false,
            waiting: None,
            door: None,
            calls: ShortText::truncated(String::new()),
            refers: None,
            sayings: Sayings::default(),
            holds: false,
            touched: false,
            awaits_paste: false,
            sends: Sends::default(),
        }
    }

    /// Put the rows that came together as a picture of this size.
    fn draw(&mut self, size: (u16, u16)) {
        let (rows, _) = std::mem::take(&mut self.rows);
        // One larger than any it was told to draw is not its own idea of an old one.
        let known = area(size) <= self.largest;
        self.place_frames(if known { size } else { (0, 0) });
        // One of a size it is not shown at any more is not worth showing.
        if self.look.map(|l| l.size) != Some(size) {
            return;
        }
        let (w, h) = (u32::from(size.0), u32::from(size.1));
        if self
            .canvas
            .as_ref()
            .is_none_or(|c| (c.width, c.height) != (w, h))
        {
            self.canvas = Canvas::new(w, h).ok();
        }
        let framed = self.inside.is_some();
        let Some(canvas) = &mut self.canvas else {
            return;
        };
        put_rows(canvas, &rows, !framed);
    }
}

/// How many bytes a picture of this size is.
fn area(size: (u16, u16)) -> usize {
    usize::from(size.0) * usize::from(size.1) * 4
}

/// Bytes in pieces that fit in a message, and which is the last. Nothing is one piece.
pub(super) fn pieces(bytes: &[u8]) -> Vec<(Chunk, bool)> {
    if bytes.is_empty() {
        return Raw::new(Vec::new())
            .map(|c| (c, true))
            .into_iter()
            .collect();
    }
    let count = bytes.len().div_ceil(MAX_CHUNK_BYTES);
    let all = bytes.chunks(MAX_CHUNK_BYTES).enumerate();
    all.filter_map(|(i, b)| Some((Raw::new(b.to_vec()).ok()?, i + 1 == count)))
        .collect()
}
