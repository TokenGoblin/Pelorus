//! One page as the reader has it: laid out, scrolled, filled in, selected, looked
//! through.
//!
//! Everything goes in and out as `px_ipc::page` has it. A view says what changed only
//! when something did: it remembers what it said last ([`Told`]). It lays the page out
//! when that is needed to answer something, and paints it once for everything that
//! happened since ([`View::settle`]).
//!
//! What the reader does is told to the page's scripts first, and done unless one of them
//! says no; `crate::acts` is that half of it.

use std::time::{Duration, Instant};

use px_dom::NodeId;
use px_ipc::gpu::Bounded;
use px_ipc::page::{
    Cursor, Edit, FindAt, FrameNo, FromPage, Head, Input, LongText, Look, MAX_FIND_BYTES, Mods,
    NeedId, Opening, PageId, Pointer, Scrolled, SendAs, ShortText, TitleText, UrlText, Whom,
};
use px_layout::scroll::Positions;
use px_paint::raster::Canvas;
use px_paint::scene::Bar;
use px_script::{Fired, Member, Target, Writing};
use px_ui::input::{Key, KeyEvent, Modifiers, PrimaryModifier};
use px_websec::referrer::ReferrerPolicy;

use crate::acts::Acts;
use crate::ahead::Glance;
use crate::carry::{Carrying, Grasp};
use crate::files::in_pieces;
use crate::forms::{At, Did, Filling};
use crate::live::{Live, P, at_of};
use crate::load::{Around, Load};
use crate::marks::{Finding, Marks, Selection};
use crate::page::{How, Laid, Link, Resources, common_target, px_of};
use crate::run::{Means, Scripts};
use crate::write::{Caret, writing_of};

/// Pixels per arrow-key press.
pub const KEY_STEP: i32 = 40;
/// How often a selection that is held above or below the page goes on.
const GO_ON: Duration = Duration::from_millis(15);
/// Two presses this close in time and place are one on a word.
const DOUBLE: Duration = Duration::from_millis(500);
const NEAR: i32 = 3;
/// Further down a page nothing is.
const FAR: i32 = 1 << 24;
/// The reader who has not scrolled for so long is done with it.
const DONE: Duration = Duration::from_millis(150);
/// How often a page that changes by itself is drawn.
const FRAME: Duration = Duration::from_millis(16);
/// How long its scripts may keep everything else waiting before it is drawn again.
const TURN: Duration = Duration::from_millis(12);
/// How often a page that nobody sees may do something.
const UNSEEN: Duration = Duration::from_secs(1);

/// What the reader has scrolled by hand, until it has come to rest.
struct Settling {
    /// The box; none for the page.
    node: Option<NodeId>,
    /// Where it was before.
    from: P,
    since: Instant,
}

/// A scrollbar's thumb being dragged.
struct Drag {
    bar: Bar,
    /// The box it scrolls; none for the page.
    of: Option<NodeId>,
    /// Where the pointer was pressed, and the scroll position then.
    from: (P, P),
}

/// A box that the reader makes larger by its corner.
struct Growing {
    of: NodeId,
    ways: (bool, bool),
    /// Where the pointer was pressed.
    from: P,
    /// How large what its `width` and `height` are of was then, as the page counts.
    size: (f64, f64),
}

/// Text being selected with the pointer.
struct Selecting {
    from: P,
    /// It has gone far enough to be more than a press on a link.
    begun: bool,
    last: P,
    /// When it last went on by itself.
    on: Instant,
}

/// Something it needed that came while nothing of it went on.
enum Late {
    Head(NeedId, Head),
    Part(NeedId, Vec<u8>, bool),
    Missing(NeedId),
}

/// The last press, to tell a double one by.
#[derive(Clone, Copy)]
struct Press {
    at: P,
    when: Instant,
    times: u32,
}

/// The window of the page has the keyboard, or not any more.
fn told_of(name: &'static str) -> Fired {
    Fired {
        interface: "FocusEvent",
        ..Fired::plain(name)
    }
}

/// What the window was told last.
#[derive(Default)]
struct Told {
    title: String,
    scrolled: Scrolled,
    cursor: Option<Cursor>,
    leads: Option<String>,
    typing: Option<(i32, i32, i32)>,
    selected: (bool, Option<String>),
    found: Option<px_ipc::page::Found>,
    ready: bool,
    whole: bool,
    /// The document the title was read from last.
    version: u64,
}

/// See the module documentation.
pub struct View {
    pub(crate) id: PageId,
    pub(crate) load: Load,
    pub(crate) live: Live,
    pub(crate) scripts: Option<Scripts>,
    pub(crate) means: Means,
    pub(crate) primary: PrimaryModifier,
    /// Files that the reader is picking for it.
    pub(crate) coming: Option<crate::files::Coming>,
    /// It is the reader who has it printed.
    pub(crate) printing: bool,
    /// What came of a message whose end is still to come.
    pub(crate) posted: Vec<u8>,
    pub(crate) selection: Selection,
    finding: Option<Finding>,
    /// How often it had been laid out when that was last seen to.
    times: u64,
    /// What the keyboard scrolls: the box the reader last clicked in.
    keys: Option<NodeId>,
    /// The link under the pointer.
    hover: Option<Link>,
    /// The one a press started on; letting go on the same one follows it.
    pressed: Option<Link>,
    pub(crate) cursor: Cursor,
    drag: Option<Drag>,
    settling: Option<Settling>,
    /// The last key was one of a keyboard, and not a program's or a test's.
    by_hand: bool,
    growing: Option<Growing>,
    /// In a text that is edited in place.
    pub(crate) caret: Caret,
    selecting: Option<Selecting>,
    last_press: Option<Press>,
    /// When it may be drawn again without having been asked to.
    next: Instant,
    /// When what moves is next gone on with.
    glide: Instant,
    /// Where the pointer is, when it is on the page, and what it is pressed on.
    pub(crate) at: Option<P>,
    pub(crate) held: Option<NodeId>,
    /// Which of the places it made in the history it is at.
    pub(crate) mark: Option<u32>,
    /// When its scripts may do what they do for each picture.
    beat: Instant,
    /// It was put aside, for the reader to come back to: nothing of it goes on.
    asleep: bool,
    /// What came for it meanwhile.
    late: Vec<Late>,
    /// The window has been told that something is going on in it.
    astir: bool,
    /// It has said that it wants to be heard before the reader leaves it.
    holds: bool,
    /// What the reader has hold of, and what comes along with the pointer, and where that is.
    pub(crate) grasped: Option<Grasp>,
    /// Where the page goes on by itself, and what does (ADR 125).
    pub(crate) adrift: Option<(P, Option<NodeId>)>,
    pub(crate) carrying: Option<Carrying>,
    pub(crate) carried_at: Option<P>,
    /// What its scripts have been told of the pointer.
    pub(crate) acts: Acts,
    told: Told,
    /// What the scripts asked for is being done.
    pub(crate) obeying: bool,
    pub(crate) out: Vec<FromPage>,
    /// What had a number when it was last read to a program.
    pub(crate) numbers: Vec<NodeId>,
    /// Somebody hears what is in it.
    pub(crate) hearing: Option<crate::hear::Hearing>,
    /// Where it leads by itself.
    pub(crate) onward: Option<crate::onward::Onward>,
}

/// How far a wheel goes: Shift turns it sideways, unless it already is.
pub(crate) fn turned((dx, dy): P, shift: bool) -> P {
    if shift && dx == 0 { (dy, 0) } else { (dx, dy) }
}

pub(crate) fn mods_of(m: Mods) -> Modifiers {
    Modifiers {
        shift: m.shift,
        alt: m.alt,
        ctrl: m.ctrl,
        meta: m.meta,
    }
}

fn key_of(k: px_ipc::page::Key) -> Key {
    use px_ipc::page::Key as W;
    match k {
        W::Char(c) => Key::Char(c),
        W::Enter => Key::Enter,
        W::Escape => Key::Escape,
        W::Backspace => Key::Backspace,
        W::Delete => Key::Delete,
        W::Tab => Key::Tab,
        W::Left => Key::Left,
        W::Right => Key::Right,
        W::Up => Key::Up,
        W::Down => Key::Down,
        W::Home => Key::Home,
        W::End => Key::End,
        W::PageUp => Key::PageUp,
        W::PageDown => Key::PageDown,
        W::F(n) => Key::F(n),
        W::Shift => Key::Shift,
        W::Control => Key::Control,
        W::Alt => Key::Alt,
        W::Meta => Key::Meta,
        W::Menu => Key::Menu,
    }
}

/// See [`FromPage::Refers`].
pub(crate) fn refers(page: PageId, policy: ReferrerPolicy, all: bool) -> FromPage {
    FromPage::Refers {
        page,
        policy: ShortText::truncated(policy.as_str().to_owned()),
        all,
    }
}

impl View {
    #[must_use]
    pub(crate) fn new(
        id: PageId,
        opening: Opening,
        primary: PrimaryModifier,
        means: Means,
    ) -> View {
        let mut live = Live::default();
        live.ahead = means.ahead.clone();
        live.page = Some(id);
        View {
            id,
            load: Load::new(id, opening, &mut live),
            live,
            scripts: None,
            means,
            primary,
            selection: Selection::default(),
            finding: None,
            times: 0,
            keys: None,
            hover: None,
            pressed: None,
            cursor: Cursor::Default,
            drag: None,
            settling: None,
            by_hand: false,
            growing: None,
            caret: Caret::default(),
            selecting: None,
            last_press: None,
            next: Instant::now(),
            glide: Instant::now(),
            at: None,
            held: None,
            mark: None,
            beat: Instant::now(),
            asleep: false,
            late: Vec::new(),
            astir: false,
            holds: false,
            grasped: None,
            adrift: None,
            carrying: None,
            carried_at: None,
            acts: Acts::default(),
            told: Told::default(),
            obeying: false,
            out: Vec::new(),
            coming: None,
            printing: false,
            posted: Vec::new(),
            numbers: Vec::new(),
            hearing: None,
            onward: None,
        }
    }

    /// These are in frames of the page so many around it.
    pub(crate) fn are_beside(&mut self, around: u8, all: &[px_ipc::page::Beside]) {
        let all = all.iter().map(|b| px_script::Beside {
            page: b.page.0,
            known: b.known,
            name: b.name.as_str().to_owned(),
        });
        self.live.beside.insert(around, all.collect());
        let all = self.live.beside.clone();
        self.with_scripts(|h| h.are_beside(all));
    }

    /// Where it is in the history, and how many places that has.
    pub(crate) fn is_at(&mut self, places: (u32, u32)) {
        self.live.places = Some(places);
        self.with_scripts(|h| h.is_at(places));
    }

    /// It is in the window that a page of its origin opened by this number.
    pub(crate) fn is_near(&mut self, to: Option<(PageId, u32)>) {
        self.load.near = to;
    }

    /// The page that a script made in a frame of another before the window knew of it.
    pub(crate) fn adopt(&mut self, mut scripts: Scripts) {
        let (kept, base) = (self.live.page, self.live.res.base.take());
        scripts.take_back(&mut self.live);
        self.live.page = kept;
        self.live.res.base = base.or_else(|| self.live.res.base.take());
        crate::kin::has_scripts(&self.means.kin, self.id, scripts.host().around());
        self.scripts = Some(scripts);
        self.loading(Load::is_there);
    }

    /// There is a page of its origin in one of its frames, whose scripts may look at it.
    pub(crate) fn has_kin(&mut self) {
        self.loading(Load::has_kin);
    }

    /// Say where the keyboard is to be, if that could be another page.
    pub(crate) fn say_focus(&mut self, to: px_ipc::page::Focus) {
        if self.load.within.is_some() || !self.live.frames.is_none() {
            self.out.push(FromPage::Focus { page: self.id, to });
        }
    }

    // -- for tests ----------------------------------------------------------------

    /// What the reader has filled in, once it has been laid out.
    #[must_use]
    pub fn filling(&self) -> Option<&Filling> {
        self.live.filling.as_ref()
    }

    /// The page as it came, and what came with it.
    #[must_use]
    pub fn loaded(&self) -> (&str, &Resources) {
        (&self.load.source, &self.live.res)
    }

    /// The markup of the page as it is now.
    #[must_use]
    pub fn markup(&self) -> String {
        self.live.doc.as_ref().map_or_else(String::new, |d| {
            let arena = d.arena.borrow();
            px_dom::html_of(&arena, arena.document())
        })
    }

    /// What its scripts threw that nobody caught.
    #[must_use]
    pub fn thrown(&self) -> Vec<String> {
        let host = self.scripts.as_ref().map(Scripts::host);
        host.map(px_script::Host::uncaught_errors)
            .unwrap_or_default()
    }

    /// How often it has been laid out.
    #[must_use]
    pub fn times_laid_out(&self) -> u64 {
        self.live.times
    }

    /// What its scripts wrote to `console`, the last of it.
    #[must_use]
    pub fn console(&self) -> Vec<String> {
        let host = self.scripts.as_ref().map(Scripts::host);
        host.map(px_script::Host::console).unwrap_or_default()
    }

    /// Where the link leads that the reader sees at a point.
    #[must_use]
    pub fn link_at(&self, point: (i32, i32)) -> Option<String> {
        let laid = self.live.laid.as_ref()?;
        laid.link_at(point, &self.live.scroll, self.live.view())
            .map(|l| l.href.clone())
    }

    /// The page as laid out, if it is.
    #[must_use]
    pub fn laid(&self) -> Option<&Laid> {
        self.live.laid.as_ref()
    }

    /// The selected text.
    #[must_use]
    pub fn selected_text(&self) -> Option<String> {
        let text = self.live.laid.as_ref()?.text();
        Some(text.copied(self.chosen_range()?))
    }

    // -- arriving -----------------------------------------------------------------

    pub(crate) fn body(&mut self, bytes: &[u8], last: bool) {
        self.loading(|l, cx| l.body(bytes, last, cx));
    }

    pub(crate) fn part(&mut self, need: NeedId, bytes: &[u8], last: bool) {
        if self.asleep {
            self.late.push(Late::Part(need, bytes.to_vec(), last));
            return;
        }
        self.loading(|l, cx| l.part(need, bytes, last, cx));
    }

    pub(crate) fn head(&mut self, need: NeedId, head: Head) {
        if self.asleep {
            self.late.push(Late::Head(need, head));
            return;
        }
        self.loading(|l, cx| l.head(need, head, cx));
    }

    pub(crate) fn missing(&mut self, need: NeedId) {
        if self.asleep {
            self.late.push(Late::Missing(need));
            return;
        }
        self.loading(|l, cx| l.missing(need, cx));
    }

    pub(crate) fn stop(&mut self) {
        self.loading(Load::stop);
        self.load.leads_on = None;
        self.onward = None;
    }

    pub(crate) fn loading(&mut self, f: impl FnOnce(&mut Load, &mut Around<'_>)) {
        let mut cx = Around {
            live: &mut self.live,
            scripts: &mut self.scripts,
            means: &self.means,
            out: &mut self.out,
        };
        f(&mut self.load, &mut cx);
        self.obey();
    }

    // -- what the window says -----------------------------------------------------

    pub(crate) fn show(&mut self, look: Option<Look>) {
        if look == self.live.look {
            return;
        }
        if look.is_none() {
            // It is painted whole when it is seen again.
            self.means.ahead.hide(self.id);
            self.forget_places();
        }
        let was = self.live.sight();
        self.live.show(look);
        let now = self.live.sight();
        let resized = (was.size, was.zoom) != (now.size, now.zoom);
        self.with_scripts(|h| {
            h.set_seen(look.is_some());
            if resized {
                h.fire(
                    px_script::Target::Window,
                    &px_script::Fired::plain("resize"),
                );
            }
        });
    }

    pub(crate) fn place(&mut self, scrolled: Option<Scrolled>, fragment: Option<String>) {
        if scrolled.is_some() {
            self.live.place = scrolled;
        }
        if let Some(f) = &fragment {
            let end = self
                .load
                .address
                .find('#')
                .unwrap_or(self.load.address.len());
            self.load.address.truncate(end);
            self.load.address = format!("{}#{f}", self.load.address);
            self.mark = None;
            let address = self.load.address.clone();
            // The reader followed a link within the page.
            self.with_scripts(|h| h.travel(&address, None, false));
        }
        self.live.go_to(fragment);
        self.live.dirty = true;
    }

    /// The reader came back to a place in the history that is this page.
    pub(crate) fn travel(&mut self, address: String, mark: Option<u32>) {
        // Coming back from elsewhere to the place it was left at is nothing to it.
        let is_other = (&self.load.address, self.mark) != (&address, mark);
        self.mark = mark;
        let fragment = address.split_once('#').map(|(_, f)| f.to_owned());
        self.live.aim_at(fragment);
        self.live.goes_by(&address);
        self.load.address.clone_from(&address);
        // Last, since a page may go on to another place when it hears of it.
        if is_other {
            self.with_scripts(|h| h.travel(&address, mark, true));
        }
    }

    /// Put it aside as it is, or go on with it.
    pub(crate) fn sleep(&mut self, asleep: bool) {
        if asleep == self.asleep {
            return;
        }
        let kind = if asleep { "pagehide" } else { "pageshow" };
        let event = px_script::Fired {
            interface: "PageTransitionEvent",
            ..px_script::Fired::plain(kind)
        };
        let event = event.with("persisted", px_script::Member::Flag(true));
        self.with_scripts(|h| h.fire(px_script::Target::Window, &event));
        self.asleep = asleep;
        if !asleep {
            for late in std::mem::take(&mut self.late) {
                match late {
                    Late::Head(need, head) => self.head(need, head),
                    Late::Part(need, bytes, last) => self.part(need, &bytes, last),
                    Late::Missing(need) => self.missing(need),
                }
            }
        }
    }

    /// The reader is about to leave it.
    pub(crate) fn leaves(&mut self) {
        let stays = self.with_scripts(px_script::Host::stays);
        self.out.push(FromPage::Stays {
            page: self.id,
            stays: stays == Some(true),
        });
    }

    pub(crate) fn is_asleep(&self) -> bool {
        self.asleep
    }

    pub(crate) fn set_cookies(&mut self, cookies: String) {
        self.live.cookies = cookies;
    }

    /// How long until the scripts have something to do, if ever.
    fn scripts_wake(&self) -> Option<Duration> {
        let host = self.scripts.as_ref()?.host();
        let mut due = host.due();
        if self.live.look.is_none() {
            return due.map(|d| d.max(UNSEEN));
        }
        if host.wants_frame() {
            let frame = self.beat.saturating_duration_since(Instant::now());
            due = Some(due.map_or(frame, |d| d.min(frame)));
        }
        due
    }

    /// When to call [`View::on_time`], if ever.
    #[must_use]
    pub fn wakes(&self) -> Option<Duration> {
        let on = self
            .selecting
            .as_ref()
            .filter(|s| s.begun && self.beyond(s.last) != 0);
        let on = on.map(|s| GO_ON.saturating_sub(s.on.elapsed()));
        if self.asleep {
            return None;
        }
        let drawn = self.live.dirty && self.live.ready && self.live.look.is_some();
        let drawn = drawn.then(|| self.next.saturating_duration_since(Instant::now()));
        let moved = self.live.next_move().filter(|_| self.live.ready).map(|d| {
            let glide = self.glide.saturating_duration_since(Instant::now());
            if self.live.moves() {
                glide
            } else {
                d.max(glide)
            }
        });
        let still = self.carries_until();
        let settled = self.settling.as_ref().filter(|_| self.drag.is_none());
        let settled = settled.map(|s| DONE.saturating_sub(s.since.elapsed()));
        let rests = self.scrolling_ends().filter(|_| self.live.look.is_some());
        [
            on,
            self.load.wakes(),
            self.scripts_wake(),
            drawn,
            moved,
            rests,
            still,
            settled,
            self.says_in(),
            self.onward.as_ref().map(crate::onward::Onward::wakes),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    pub(crate) fn on_time(&mut self) {
        if self.asleep {
            return;
        }
        self.loading(Load::late);
        self.select_on();
        self.carry_still();
        self.come_to_rest();
        self.go_onward();
    }

    // -- scripts ------------------------------------------------------------------

    /// Have the page's scripts do something, if it has any, and then what they ask for.
    pub(crate) fn with_scripts<R>(
        &mut self,
        f: impl FnOnce(&mut px_script::Host) -> R,
    ) -> Option<R> {
        let scripts = self.scripts.as_mut()?;
        let out = scripts.with(&mut self.live, f);
        self.obey();
        Some(out)
    }

    /// The page is there for the scripts of others, until [`View::take_back`].
    pub(crate) fn lend(&mut self) {
        if let Some(s) = &mut self.scripts {
            s.lend(&mut self.live);
        }
    }

    pub(crate) fn take_back(&mut self) {
        if let Some(s) = &mut self.scripts {
            s.take_back(&mut self.live);
        }
    }

    /// What the page put off to its next frame (`requestAnimationFrame`) is done before the
    /// reader's next key, also when that comes while the last is still being drawn. Pages take
    /// it for granted: editors draw what was typed in a frame, and read the text again at the
    /// next key.
    fn frame_first(&mut self) {
        let waits = self
            .scripts
            .as_ref()
            .is_some_and(|s| s.host().wants_frame());
        if waits && self.live.look.is_some() && !self.asleep {
            self.with_scripts(px_script::Host::frame);
        }
    }

    /// Run what is due of the page's scripts, for a while.
    pub(crate) fn run_scripts(&mut self) {
        if self.scripts.is_none() || self.asleep {
            return;
        }
        let since = Instant::now();
        while since.elapsed() < TURN {
            let due = self.scripts.as_ref().and_then(|s| s.host().due());
            if due != Some(Duration::ZERO) {
                return;
            }
            self.with_scripts(px_script::Host::step);
        }
    }

    // -- layout -------------------------------------------------------------------

    pub(crate) fn view(&self) -> P {
        self.live.view()
    }

    /// Lay the page out for the area it is shown in, if it is not already.
    pub(crate) fn ensure_layout(&mut self) {
        self.live.ensure_layout();
        if self.times == self.live.times {
            return;
        }
        self.times = self.live.times;
        let view = self.view();
        let Some(laid) = &self.live.laid else { return };
        // What scrolls may have another number now.
        self.drag = self.drag.take().and_then(|d| {
            let space = laid.space_of(d.of)?;
            Some(Drag {
                bar: Bar { space, ..d.bar },
                ..d
            })
        });
        if let Some(f) = &mut self.finding {
            f.look(laid.text(), laid.first_in_sight(&self.live.scroll, view));
        }
    }

    // -- scrolling ----------------------------------------------------------------

    /// Change the scroll positions, once the page is laid out.
    pub(crate) fn scroll_with(
        &mut self,
        f: impl FnOnce(&Laid, &mut px_layout::scroll::Positions, P),
    ) {
        self.ensure_layout();
        self.live.halt();
        self.live.scroll_with(f);
    }

    /// The same when the reader does it. What the page has places for comes to rest at one of
    /// them once the reader is done.
    fn scroll_by_hand(&mut self, f: impl FnOnce(&Laid, &mut px_layout::scroll::Positions, P)) {
        let before = self.live.scroll.clone();
        self.scroll_with(f);
        let now = &self.live.scroll;
        let boxes = now.boxes.keys().map(|n| Some(*n));
        let moved = |n: &Option<NodeId>| at_of(&before, *n) != at_of(now, *n);
        let node = std::iter::once(None).chain(boxes).find(moved);
        self.has_scrolled(node, &before);
    }

    /// The same for a wheel that goes by notches and for keys, whose way there is seen.
    fn roll(&mut self, f: impl FnOnce(&Laid, &mut px_layout::scroll::Positions, P)) {
        self.ensure_layout();
        let before = self.live.scroll.clone();
        let node = self.live.roll(f);
        self.has_scrolled(node, &before);
    }

    /// The reader has scrolled this.
    fn has_scrolled(
        &mut self,
        node: Option<Option<NodeId>>,
        before: &px_layout::scroll::Positions,
    ) {
        let Some(node) = node else { return };
        let from = self.settling.take().filter(|s| s.node == node);
        let laid = self.live.laid.as_ref();
        if !laid.is_some_and(|l| l.has_places(node)) {
            return;
        }
        self.settling = Some(Settling {
            node,
            from: from.map_or(at_of(before, node), |s| s.from),
            since: Instant::now(),
        });
    }

    /// Bring what the reader has scrolled to a place that the page has for it.
    fn come_to_rest(&mut self) {
        let done = |s: &mut Settling| s.since.elapsed() >= DONE;
        if self.drag.is_some() {
            return;
        }
        let Some(s) = self.settling.take_if(done) else {
            return;
        };
        self.ensure_layout();
        let node = s.node;
        self.live
            .scroll_at(px_script::Pace::Smooth, None, |laid, at, view| {
                if let Some(space) = laid.space_of(node) {
                    let now = laid.position(space, at, view);
                    laid.put(space, laid.snapped(space, now, view, Some(s.from)), at);
                }
            });
    }

    /// Scroll what the keyboard scrolls.
    fn scroll_keys(&mut self, by: P) {
        let keys = self.keys;
        let go = |laid: &Laid, at: &mut px_layout::scroll::Positions, view: P| {
            let from = keys.and_then(|n| laid.space_of(Some(n)));
            let from = from.unwrap_or_else(|| laid.main_scroller(view));
            if !laid.scroll_from(from, by, at, view) {
                laid.push_page(by.1, at, view);
            }
        };
        if self.by_hand && self.selecting.is_none() {
            self.roll(go);
        } else {
            self.scroll_by_hand(go);
        }
    }

    /// Scroll it all the way up or down.
    fn scroll_keys_to(&mut self, y: i32) {
        let keys = self.keys;
        self.scroll_by_hand(|laid, at, view| {
            let space = keys.and_then(|n| laid.space_of(Some(n)));
            let space = space.unwrap_or_else(|| laid.main_scroller(view));
            let x = laid.position(space, at, view).0;
            laid.put(space, (x, y), at);
        });
    }

    /// A page further along a scrollbar's way, or back: as much as is seen, less a little to
    /// find the place again.
    fn page_on(&mut self, bar: &Bar, on: bool) {
        let bar = *bar;
        let size = if bar.vertical {
            bar.thumb.height
        } else {
            bar.thumb.width
        };
        let seen = (bar.travel + size).to_px();
        let by = (seen - seen / 8).max(1);
        let by = if on { by } else { -by };
        self.scroll_by_hand(|laid, at, view| {
            let now = laid.position(bar.space, at, view);
            let to = if bar.vertical {
                (now.0, now.1.saturating_add(by))
            } else {
                (now.0.saturating_add(by), now.1)
            };
            laid.put(bar.space, to, at);
        });
    }

    /// Follow a scrollbar's thumb being dragged. Returns whether there is one.
    fn drag_on(&mut self, kind: Pointer, to: P) -> bool {
        let Some(d) = &self.drag else { return false };
        let bar = d.bar;
        let ((from, start), vertical) = (d.from, bar.vertical);
        let moved = if vertical {
            to.1 - from.1
        } else {
            to.0 - from.0
        };
        // Travel is in app units, a pixel's sixtieth.
        let by = i64::from(moved) * 60 * i64::from(bar.limit) / i64::from(bar.travel.0.max(1));
        let by = i32::try_from(by).unwrap_or(0);
        match kind {
            Pointer::Move => self.scroll_by_hand(|laid, at, view| {
                let now = laid.position(bar.space, at, view);
                let to = if vertical {
                    (now.0, start.1.saturating_add(by))
                } else {
                    (start.0.saturating_add(by), now.1)
                };
                laid.put(bar.space, to, at);
            }),
            Pointer::Up => self.drag = None,
            Pointer::Down | Pointer::Leave => {}
        }
        true
    }

    /// The box whose corner is here, if the reader may make it larger.
    fn corner_at(&mut self, point: P) -> Option<Growing> {
        let view = self.view();
        let laid = self.live.laid.as_ref()?;
        let around = laid.growing_at(point, &self.live.scroll, view);
        let zoom = self.live.zoom();
        let size = f64::from(px_paint::control::GRIP_SIZE);
        let at = (f64::from(point.0) / zoom, f64::from(point.1) / zoom);
        for (node, ways) in around {
            let Some(of) = self.live.laid.as_ref().and_then(|l| l.live(node)) else {
                continue;
            };
            let Some(b) = self.live.boxed(of) else {
                continue;
            };
            let [x, y, w, h] = b.placed;
            let near = |p: f64, end: f64| (end - size - 2.0..=end).contains(&p);
            if !near(at.0, x + w) || !near(at.1, y + h) {
                continue;
            }
            let mut own = |name: &str, or: f64| {
                let v = self.live.property(of, name);
                v.strip_suffix("px")
                    .and_then(|n| n.parse::<f64>().ok())
                    .unwrap_or(or)
            };
            return Some(Growing {
                of,
                ways,
                from: point,
                size: (own("width", w), own("height", h)),
            });
        }
        None
    }

    /// Follow the corner of a box being dragged. Returns whether there is one.
    fn grow(&mut self, kind: Pointer, to: P) -> bool {
        let Some(g) = &self.growing else {
            return false;
        };
        let zoom = self.live.zoom();
        let by = |a: i32, b: i32| f64::from(a - b) / zoom;
        let wide = (g.size.0 + by(to.0, g.from.0)).max(0.0);
        let high = (g.size.1 + by(to.1, g.from.1)).max(0.0);
        let (of, ways) = (g.of, g.ways);
        match kind {
            Pointer::Move => {
                let mut say = Vec::new();
                if ways.0 {
                    say.push(("width", format!("{wide:.0}px")));
                }
                if ways.1 {
                    say.push(("height", format!("{high:.0}px")));
                }
                self.live.say_of(of, &say);
            }
            Pointer::Up => self.growing = None,
            Pointer::Down | Pointer::Leave => {}
        }
        true
    }

    // -- the controls -------------------------------------------------------------

    /// Run `f` on what the reader has filled in, once the page is laid out.
    pub(crate) fn fill<R>(&mut self, f: impl FnOnce(&mut Filling, At<'_>) -> R) -> Option<R> {
        self.ensure_layout();
        self.live.fill(f)
    }

    /// As [`View::fill`], and do what `f` left to do. Returns whether it was for the
    /// page's controls.
    pub(crate) fn fill_in(&mut self, f: impl FnOnce(&mut Filling, At<'_>) -> Did) -> bool {
        let Some((did, before, after)) = self.fill(|filling, at| {
            let before = filling.focus();
            let did = f(filling, at);
            (did, before, filling.focus())
        }) else {
            return false;
        };
        let page = self.id;
        match did {
            Did::Nothing => return false,
            Did::Taken => {}
            Did::Draw => self.live.dirty = true,
            Did::Restyle => {
                self.live.fold();
                self.live.restyle();
            }
            Did::Follow(link) => self.follow(link),
            Did::Send(s) => self.send(s),
            Did::Click(node) => self.click_on(node),
            Did::Choose(node) => {
                self.choose(node);
            }
            Did::Submit(form) => self.submit(form, None, (0, 0)),
            Did::Copy(text) => self.copy(text),
            Did::Paste => self.out.push(FromPage::Paste { page }),
        }
        if before != after
            && let Some(f) = after.filter(|f| f.visible)
        {
            self.scroll_with(|laid, at, view| laid.reveal(f.node, at, view));
        }
        self.tell_of_changes();
        true
    }

    /// As [`View::fill_in`] with Tab, which goes on in a frame, or after the last thing in
    /// the page around, if there is one.
    pub(crate) fn tab_with(&mut self, back: bool, f: impl FnOnce(&mut Filling, At<'_>) -> Did) {
        self.fill_in(f);
        let filling = self.live.filling.as_ref();
        let Some(filling) = filling.filter(|f| !f.has_menu()) else {
            return;
        };
        let to = match filling.focus().map(|f| f.node) {
            None if self.load.within.is_some() => None,
            Some(node) => match self.live.frames.number_of(node) {
                Some(no) => Some(no),
                None => return,
            },
            None => return,
        };
        if to.is_some() {
            // What is in it shows where it is.
            self.fill_in(|f, _| f.focus_unseen());
        }
        let page = self.id;
        self.out.push(FromPage::Tabbed { page, to, back });
    }

    /// The keyboard is somewhere else now, among the pages that are in each other.
    pub(crate) fn keys_are(&mut self, keys: px_ipc::page::Keys) {
        use px_ipc::page::Keys;
        let was = self.acts.keys.replace(keys);
        let was = was.unwrap_or(if self.load.within.is_some() {
            Keys::Away
        } else {
            Keys::Own
        });
        if was == keys {
            return;
        }
        let held = self.live.filling.as_ref().and_then(Filling::focus);
        let held = held.map(|f| f.node);
        if let Keys::In(no) = keys
            && let Some(node) = self.live.frames.node_of(no)
        {
            self.fill_in(|f, _| {
                if f.is_in_frame(node) {
                    Did::Restyle
                } else {
                    Did::Nothing
                }
            });
        }
        self.with_scripts(|h| h.has_keys(keys != Keys::Away));
        // An element keeps its place while the keyboard is in another page.
        if keys == Keys::Away && was == Keys::Own && held.is_some() {
            self.with_scripts(|h| h.focus_moved(held, None));
        }
        if was == Keys::Own {
            self.with_scripts(|h| h.fire(Target::Window, &told_of("blur")));
        }
        if keys == Keys::Own {
            self.with_scripts(|h| h.fire(Target::Window, &told_of("focus")));
            if was == Keys::Away && held.is_some() {
                self.with_scripts(|h| h.focus_moved(None, held));
            }
        }
    }

    /// The reader's Tab comes to this page from another.
    pub(crate) fn tabbed(&mut self, back: bool, begins: bool) {
        self.tab_with(back, |f, at| {
            if begins {
                f.come_in(back, at)
            } else {
                f.tab(back, at)
            }
        });
    }

    /// Have a form sent.
    pub(crate) fn send(&mut self, s: px_dom::form::Submission) {
        let page = self.id;
        let mut pieces = Vec::new();
        let send = match s.send {
            px_dom::form::Send::Get { query } => LongText::new(query).ok().map(SendAs::Query),
            px_dom::form::Send::Post { content_type, body } => {
                match (ShortText::new(content_type), in_pieces(page, body)) {
                    (Ok(content_type), Some((before, bytes))) => {
                        pieces = before;
                        Some(SendAs::Body {
                            content_type,
                            bytes,
                        })
                    }
                    _ => None,
                }
            }
        };
        let common = self.live.doc.as_ref().filter(|_| s.target.is_empty());
        let target = common.map_or(s.target, |d| common_target(&d.arena.borrow()));
        let into = self.window_of(&target);
        if let (Ok(action), Some(send)) = (UrlText::new(s.action), send) {
            self.out.append(&mut pieces);
            self.refers(s.quiet.then_some(ReferrerPolicy::NoReferrer));
            self.out.push(FromPage::Submit {
                page,
                action,
                send,
                into,
            });
        }
    }

    /// What comes next has something to say about how much of the page's address goes along.
    pub(crate) fn refers(&mut self, policy: Option<ReferrerPolicy>) {
        self.out.extend(policy.map(|p| refers(self.id, p, false)));
    }

    pub(crate) fn follow(&mut self, link: Link) {
        let into = self.window_of(&link.target);
        if crate::load::is_script(&link.href) {
            // One for another page is that page's own to run.
            if into == Whom::Own {
                self.run_address(&link.href);
            }
            return;
        }
        if self.save_made(&link.href, link.save.as_deref()) {
            return;
        }
        if let Ok(href) = UrlText::new(link.href) {
            self.refers(link.refers);
            self.out.push(FromPage::Follow {
                page: self.id,
                href,
                into,
                save: link.save.map(ShortText::truncated),
            });
        }
    }

    /// Have a file saved that is in the page itself, if this address is of one: `name` is
    /// what a link for saving calls it. One that is a page is shown when it is not for
    /// saving, and so is what only an address holds. Returns whether it was such a one.
    pub(crate) fn save_made(&mut self, address: &str, name: Option<&str>) -> bool {
        if !crate::page::is_inside(address) {
            return false;
        }
        let Some((kind, bytes)) = self.live.res.file(address) else {
            return false;
        };
        let is_data = px_websec::data_url::is_data_url(address);
        if name.is_none() && (is_data || kind == "text/html") {
            return false;
        }
        if let Some((mut before, bytes)) = crate::files::in_pieces(self.id, bytes) {
            self.out.append(&mut before);
            self.out.push(FromPage::Save {
                page: self.id,
                name: ShortText::truncated(name.unwrap_or_default().to_owned()),
                kind: ShortText::truncated(kind),
                bytes,
            });
        }
        true
    }

    /// The window that goes by a name (HTML, "choosing a navigable"), as far as the page
    /// can know: one that it does not know is a new one.
    pub(crate) fn window_of(&mut self, name: &str) -> Whom {
        let is = |n: &str| name.eq_ignore_ascii_case(n);
        let within = self.load.within.as_ref();
        if name.is_empty() || is("_self") {
            Whom::Own
        } else if is("_parent") {
            within.map_or(Whom::Own, |_| Whom::Around(1))
        } else if is("_top") {
            within.map_or(Whom::Own, |w| Whom::Around(w.depth))
        } else if is("_blank") {
            Whom::Beside
        } else if within.is_some_and(|w| w.name.as_str() == name) {
            Whom::Own
        } else {
            // A script that sends a form to one has often just made it.
            self.see_to_frames();
            if let Some(frame) = self.live.frames.named(name) {
                self.make_known(frame);
                return Whom::Frame(frame);
            }
            // Shops open an empty one and send a form there.
            let opened = self.with_scripts(|h| h.window_called(name)).flatten();
            if let Some(opened) = opened {
                return Whom::Opened(opened);
            }
            // It may be of a frame beside this one, or in one (`frameset`), or of a window that a
            // link here or on the page before has opened, which is not known here.
            self.out.push(FromPage::Calls {
                page: self.id,
                name: ShortText::truncated(name.to_owned()),
            });
            Whom::Called
        }
    }

    /// Ask for what is on the clipboard.
    pub(crate) fn ask_paste(&mut self) {
        self.out.push(FromPage::Paste { page: self.id });
    }

    pub(crate) fn copy(&mut self, text: String) {
        self.out.push(FromPage::Copy {
            page: self.id,
            text: LongText::truncated(text),
        });
    }

    // -- input --------------------------------------------------------------------

    pub(crate) fn input(&mut self, input: Input) {
        if self.carrying.is_some() {
            self.ensure_layout();
            match input {
                Input::Pointer(kind, point, mods) => return self.carry_on(kind, point, mods),
                Input::Key(px_ipc::page::Key::Escape, ..) => return self.give_back(),
                Input::Wheel(..) | Input::Notch(..) | Input::Drift(..) => {}
                _ => return,
            }
        }
        if matches!(input, Input::Key(..) | Input::Pointer(Pointer::Down, ..)) {
            self.frame_first();
        }
        self.ensure_layout();
        if self.acts.keeps(&input) {
            // A script answered for the key that this text comes from.
            return;
        }
        let notch = matches!(input, Input::Notch(..));
        if !matches!(input, Input::Drift(..)) {
            self.adrift = None;
        }
        match input {
            Input::Key(key, mods, stroke) if key_of(key).is_modifier() => {
                self.tell_key("keydown", key, mods, stroke);
            }
            Input::Key(key, mods, stroke) => {
                self.by_hand = stroke.place != 0;
                if self.tell_key("keydown", key, mods, stroke) {
                    self.key(KeyEvent::with(key_of(key), mods_of(mods)));
                }
            }
            Input::KeyUp(key, mods, stroke) => {
                self.tell_key("keyup", key, mods, stroke);
            }
            Input::Paste(t) if !self.tell_paste(t.as_str()) => {}
            Input::Text(t) => self.type_in(Writing::Text(t.into_string())),
            Input::Paste(t) => self.type_in(Writing::Paste(t.into_string())),
            Input::Compose(t) => {
                self.fill_in(|f, at| f.compose(t.map(|t| t.into_string()), at));
            }
            Input::Wheel(point, by, mods) | Input::Notch(point, by, mods) => {
                // What has been shown further down is there already.
                let there = self.means.ahead.is_off(self.id);
                self.means.ahead.take(self.id);
                if self.tell_wheel(point, by, mods) {
                    self.wheel(point, by, mods_of(mods), notch && !there);
                }
            }
            Input::Drift(point, by) => {
                self.means.ahead.take(self.id);
                self.drift(point, by);
            }
            Input::Pointer(kind, point, mods) => {
                // One that moves or lets go of what is held is not the page's.
                let ours = self.drag.is_some();
                if kind == Pointer::Move && !ours && self.drags_along(point) {
                    return;
                }
                if !ours {
                    self.see_pointer(kind, point);
                }
                let dragged = self.selecting.as_ref().is_some_and(|s| s.begun);
                if ours || self.tell_pointer(kind, point, mods) {
                    self.pointer(kind, point, mods_of(mods));
                    if kind == Pointer::Down && self.drag.is_none() {
                        self.grasp(point, mods);
                    }
                } else if kind == Pointer::Down {
                    self.say_focus(px_ipc::page::Focus::Before);
                }
                if kind == Pointer::Up {
                    self.grasped = None;
                }
                if kind == Pointer::Up && !ours {
                    self.tell_click(point, mods, dragged);
                }
            }
            Input::Press(which, point, mods) => self.press_other(which, point, mods),
            Input::Edit(edit) => {
                let key = match edit {
                    Edit::Cut => 'x',
                    Edit::Copy => 'c',
                    Edit::Paste => 'v',
                    Edit::All => 'a',
                };
                // What the key for it does, which nobody has pressed.
                let mods = Modifiers::only(self.primary);
                self.key(KeyEvent::with(Key::Char(key), mods));
            }
            Input::Elsewhere => {
                if self.fill(|f, _| f.close_menu()) == Some(true) {
                    self.live.dirty = true;
                }
            }
        }
        self.tell_of_changes();
    }

    fn key(&mut self, k: KeyEvent) {
        let primary = self.primary;
        let plain = !k.mods.ctrl && !k.mods.alt && !k.mods.meta;
        let menu = self.fill(|f, _| f.has_menu()) == Some(true);
        if k.key == Key::Escape && plain && !menu {
            let over = self.with_scripts(px_script::Host::escape);
            if over == Some(true) {
                return;
            }
        }
        if k.wants_menu() {
            return self.menu_by_key();
        }
        if self.write_key(k) {
            return;
        }
        let writes = self.is_typing().then(|| writing_of(k, primary)).flatten();
        if let Some(w) = writes
            && !self.may_type(&w)
        {
            return;
        }
        if k.key == Key::Tab && plain {
            self.tab_with(k.mods.shift, |f, at| f.key(k, primary, at));
            self.acts.typed = None;
            return;
        }
        let done = self.fill_in(|f, at| f.key(k, primary, at));
        self.acts.typed = None;
        if done || self.reading_key(k) {
            return;
        }
        if k.mods.ctrl || k.mods.alt || k.mods.meta {
            return;
        }
        let step = (self.view().1 * 9 / 10).max(KEY_STEP);
        match k.key {
            Key::Down => self.scroll_keys((0, KEY_STEP)),
            Key::Up => self.scroll_keys((0, -KEY_STEP)),
            Key::Right => self.scroll_keys((KEY_STEP, 0)),
            Key::Left => self.scroll_keys((-KEY_STEP, 0)),
            Key::PageDown => self.scroll_keys((0, step)),
            Key::PageUp => self.scroll_keys((0, -step)),
            Key::Home => self.scroll_keys_to(0),
            Key::End => self.scroll_keys_to(i32::MAX),
            Key::Char(' ') => {
                self.scroll_keys((0, if k.mods.shift { -step } else { step }));
            }
            _ => {}
        }
    }

    /// Keys that are about the text of the page. Returns whether this was one.
    fn reading_key(&mut self, k: KeyEvent) -> bool {
        let cmd = k.mods.primary(self.primary) && !k.mods.alt && !k.mods.shift;
        match k.key {
            Key::Char('c') if cmd => {
                let Some(text) = self.selected_text() else {
                    return false;
                };
                self.copy(text);
            }
            Key::Char('a') if cmd => {
                self.selection.clear();
                if let Some(laid) = &self.live.laid {
                    self.selection.all(laid.text());
                    self.live.dirty = true;
                }
            }
            Key::Escape if self.selected_text().is_some() => self.clear_selection(),
            _ => return self.extend_by_key(k),
        }
        true
    }

    fn wheel(&mut self, point: P, (dx, dy): P, mods: Modifiers, notch: bool) {
        if !mods.shift
            && dy != 0
            && self.fill_in(|f, at| f.wheel(point, dy, at).unwrap_or(Did::Nothing))
        {
            return;
        }
        let by = turned((dx, dy), mods.shift);
        let mut moved = false;
        let turn = |laid: &Laid, at: &mut px_layout::scroll::Positions, view: P| {
            moved = laid.scroll_under(point, by, at, view);
        };
        if notch {
            self.roll(turn);
        } else {
            self.scroll_by_hand(turn);
        }
        if self.load.within.is_some() && !moved {
            self.out.push(FromPage::Unscrolled { page: self.id, by });
        }
    }

    /// Go on by itself. What was under the pointer when it began goes on, whatever comes to
    /// be there meanwhile.
    fn drift(&mut self, point: P, by: P) {
        let view = self.view();
        let known = self.adrift.filter(|(at, _)| *at == point).map(|(_, of)| of);
        let Some(laid) = self.live.laid.as_ref() else {
            return;
        };
        let from = known.and_then(|of| laid.space_of(of));
        let from = from.unwrap_or_else(|| laid.scroller_at(point, &self.live.scroll, view));
        self.adrift = Some((point, laid.box_of(from)));
        let mut moved = false;
        self.scroll_by_hand(|laid, at, view| moved = laid.scroll_from(from, by, at, view));
        if self.load.within.is_some() && !moved {
            self.out.push(FromPage::Unscrolled { page: self.id, by });
        }
    }

    /// Where the link goes that the pointer is on, or that the keyboard was brought to.
    fn leads(&mut self) -> Option<String> {
        let mut link = self.hover.as_ref();
        let keyed;
        if link.is_none() {
            let has = self.fill(|f, _| f.focus()).flatten();
            let node = has.filter(|f| f.visible)?.node;
            keyed = self.live.laid.as_ref()?.link(node)?.clone();
            link = Some(&keyed);
        }
        let to = link.map(|l| l.href.as_str());
        to.filter(|to| !crate::load::is_script(to))
            .map(str::to_string)
    }

    /// Whether anything can be scrolled from here.
    pub(crate) fn can_drift(&self, point: P) -> bool {
        let Some(laid) = self.live.laid.as_ref() else {
            return false;
        };
        let goes = |by: P| laid.scroll_under(point, by, &mut self.live.scroll.clone(), self.view());
        self.load.within.is_some() || [(0, 1), (0, -1), (1, 0), (-1, 0)].into_iter().any(goes)
    }

    fn pointer(&mut self, kind: Pointer, point: P, mods: Modifiers) {
        if self.drag_on(kind, point) || self.grow(kind, point) || self.select(kind, point) {
            return;
        }
        let view = self.view();
        let inside = kind != Pointer::Leave
            && (0..view.0).contains(&point.0)
            && (0..view.1).contains(&point.1);
        let covered = inside && self.fill(|f, at| f.covers(point, at)) == Some(true);
        if inside && !covered {
            let corner = self.corner_at(point);
            if let Some(g) = corner {
                self.cursor = match g.ways {
                    (true, true) => Cursor::Falling,
                    (true, false) => Cursor::Across,
                    _ => Cursor::UpDown,
                };
                if kind == Pointer::Down {
                    self.pressed = None;
                    self.growing = Some(g);
                }
                return;
            }
        }
        let bar = self
            .live
            .laid
            .as_ref()
            .filter(|_| inside && !covered)
            .and_then(|l| l.bar_at(point, &self.live.scroll, view));
        if let (Some(bar), Pointer::Down) = (bar, kind) {
            let now = self
                .live
                .laid
                .as_ref()
                .map(|l| l.position(bar.space, &self.live.scroll, view));
            let of = self.live.laid.as_ref().and_then(|l| l.box_of(bar.space));
            self.drag = now.map(|now| Drag {
                bar,
                of,
                from: (point, now),
            });
            self.pressed = None;
            return;
        }
        let beside = self
            .live
            .laid
            .as_ref()
            .filter(|_| inside && !covered && bar.is_none())
            .and_then(|l| l.beside_bar(point, &self.live.scroll, view));
        if let (Some((bar, after)), Pointer::Down) = (beside, kind) {
            self.page_on(&bar, after);
            self.pressed = None;
            return;
        }
        let bar = bar.or(beside.map(|b| b.0));
        let (mut over, mut text) = (None, false);
        if inside && bar.is_none() && !covered {
            over = self
                .live
                .laid
                .as_ref()
                .and_then(|l| l.link_at(point, &self.live.scroll, view))
                .cloned();
            text = self.fill(|f, at| {
                f.is_over_text(point, at)
                    || (at.is_on_text(point) && f.summary_at(point, at).is_none())
            }) == Some(true);
        }
        let said = self.live.laid.as_ref().filter(|_| inside && !covered);
        let said = said.and_then(|l| l.pointing_at(point, &self.live.scroll, view));
        self.cursor = if let Some(said) = said {
            use px_css::paint::Pointing as Says;
            match said {
                Says::Default => Cursor::Default,
                Says::Text => Cursor::Text,
                Says::Hand => Cursor::Hand,
                Says::Busy => Cursor::Busy,
                Says::Cross => Cursor::Cross,
                Says::Move => Cursor::Move,
                Says::Forbidden => Cursor::Forbidden,
                Says::Across => Cursor::Across,
                Says::UpDown => Cursor::UpDown,
                Says::Falling => Cursor::Falling,
                Says::Rising => Cursor::Rising,
            }
        } else if over.is_some() {
            Cursor::Hand
        } else if text {
            Cursor::Text
        } else {
            Cursor::Default
        };
        self.hover = over;
        match kind {
            Pointer::Down if inside => self.press(point, mods),
            Pointer::Down => self.pressed = None,
            Pointer::Move => {
                self.fill_in(|f, at| f.drag(point, at));
            }
            Pointer::Up => {
                if self.fill_in(|f, at| f.release(point, at)) {
                    return;
                }
                let pressed = self.pressed.take();
                // With scripts, the click is told first, and does this.
                if self.scripts.is_none()
                    && let (Some(link), Some(down)) = (self.hover.clone(), pressed)
                    && link == down
                {
                    self.follow(link);
                }
            }
            Pointer::Leave => self.pressed = None,
        }
    }

    /// The first button went down on the page, on none of its scrollbars.
    pub(crate) fn press(&mut self, point: P, mods: Modifiers) {
        // A press on a control goes no further. One beside them all may still take the
        // keyboard from one, and is then a press on whatever is there.
        let own = self.fill(|f, at| {
            f.keeps_press(point, at)
                || f.control_at(point, at).is_some()
                || f.summary_at(point, at).is_some()
        }) == Some(true);
        self.fill_in(|f, at| f.press(point, mods, at));
        if own {
            self.pressed = None;
            self.clear_selection();
            return;
        }
        self.begin_selecting(point, mods.shift);
        self.pressed = self.hover.clone();
        let view = self.view();
        let laid = self.live.laid.as_ref();
        // Nowhere in particular is the page, or what stands in for it.
        self.keys = laid.and_then(|l| l.box_of(l.scroller_at(point, &self.live.scroll, view)));
    }

    // -- selecting ----------------------------------------------------------------

    fn text_at(&mut self, point: P) -> Option<usize> {
        self.ensure_layout();
        let view = self.view();
        self.live
            .laid
            .as_ref()?
            .text_at(point, &self.live.scroll, view)
    }

    /// A press on the page, beside its controls.
    /// What was pressed is not text that is about to be selected.
    pub(crate) fn let_go_of_text(&mut self) {
        self.selecting = None;
    }

    fn begin_selecting(&mut self, point: P, extend: bool) {
        let view = self.view();
        let laid = self.live.laid.as_ref();
        if !laid.is_none_or(|l| l.can_select_at(point, &self.live.scroll, view)) {
            return;
        }
        let now = Instant::now();
        let near = |a: P| (a.0 - point.0).abs() <= NEAR && (a.1 - point.1).abs() <= NEAR;
        let times = match self.last_press {
            Some(l) if near(l.at) && now - l.when <= DOUBLE => l.times % 3 + 1,
            _ => 1,
        };
        self.last_press = Some(Press {
            at: point,
            when: now,
            times,
        });
        self.selecting = Some(Selecting {
            from: point,
            begun: false,
            last: point,
            on: now,
        });
        if self.press_in_edited(point, times, extend) {
            return;
        }
        if let Some(at) = self.text_at(point)
            && let Some(laid) = &self.live.laid
        {
            self.selection.press(laid.text(), at, times, extend);
            self.live.dirty = true;
        }
    }

    /// The pointer while text is being selected, wherever it is. Returns whether that was
    /// all.
    fn select(&mut self, kind: Pointer, point: P) -> bool {
        let Some(s) = &mut self.selecting else {
            return false;
        };
        match kind {
            Pointer::Move => {
                s.last = point;
                let far = (point.0 - s.from.0).abs() > NEAR || (point.1 - s.from.1).abs() > NEAR;
                if !s.begun && !far {
                    return true;
                }
                s.begun = true;
                // It is no press on the link it began on any more.
                self.pressed = None;
                self.select_to(point);
                self.cursor = Cursor::Text;
                true
            }
            Pointer::Up => {
                self.selecting = None;
                false
            }
            Pointer::Down | Pointer::Leave => false,
        }
    }

    fn select_to(&mut self, point: P) {
        if self.drag_in_edited(point) {
            return;
        }
        if let Some(at) = self.text_at(point) {
            self.selection.drag(at);
            self.live.dirty = true;
        }
    }

    /// How far above or below the page a point is.
    fn beyond(&self, point: P) -> i32 {
        point.1.min(0) + (point.1 - self.view().1).max(0)
    }

    /// Go on scrolling while the pointer is held above or below the page.
    fn select_on(&mut self) {
        let Some(s) = self.selecting.as_mut().filter(|s| s.begun) else {
            return;
        };
        if s.on.elapsed() < GO_ON {
            return;
        }
        s.on = Instant::now();
        let last = s.last;
        let beyond = self.beyond(last);
        if beyond != 0 {
            self.scroll_keys((0, (beyond / 2).clamp(-60, 60)));
            self.select_to(last);
        }
    }

    fn clear_selection(&mut self) {
        self.selection.clear();
        self.live.dirty = true;
    }

    // -- finding ------------------------------------------------------------------

    pub(crate) fn find(&mut self, what: String) {
        self.ensure_layout();
        let view = self.view();
        // Typing on stays with the place it is at.
        let from = self.finding.as_ref().and_then(Finding::shown);
        let from = from.map(|r| r.start);
        let mut f = Finding::new(what);
        if let Some(laid) = &self.live.laid {
            let from = from.unwrap_or_else(|| laid.first_in_sight(&self.live.scroll, view));
            f.look(laid.text(), from);
        }
        self.finding = Some(f);
        // Said even if it is the same number of places as before.
        self.told.found = None;
        self.show_found();
    }

    /// The same for a page in a frame, where the place to show is in another page so far.
    pub(crate) fn find_beside(&mut self, what: String) {
        self.ensure_layout();
        let mut f = Finding::beside(what);
        if let Some(laid) = &self.live.laid {
            f.look(laid.text(), 0);
        }
        self.finding = Some(f);
        self.told.found = None;
        self.live.dirty = true;
    }

    pub(crate) fn find_at(&mut self, at: FindAt) {
        self.ensure_layout();
        if let Some(f) = &mut self.finding {
            f.go_to(at);
        }
        self.show_found();
    }

    /// Have a part of what is seen of a frame in sight.
    pub(crate) fn in_sight(&mut self, frame: FrameNo, (top, high): (i32, i32)) {
        let Some(node) = self.live.frames.node_of(frame) else {
            return;
        };
        // It is what the page in it says.
        let (top, high) = (top.clamp(0, FAR), high.clamp(0, FAR));
        self.scroll_with(|laid, at, view| laid.reveal_in_box(node, (top, high), at, view));
        let laid = self.live.laid.as_ref();
        let y = laid.and_then(|l| l.top_of(node, &self.live.scroll, self.view()));
        if let Some(y) = y {
            self.say_what_it_shows(y.saturating_add(top), high);
        }
    }

    /// What is around the page, if anything is, may have to scroll for it.
    fn say_what_it_shows(&mut self, top: i32, high: i32) {
        let page = self.id;
        self.out.push(FromPage::Shows { page, top, high });
    }

    pub(crate) fn find_step(&mut self, back: bool) {
        self.ensure_layout();
        if let Some(f) = &mut self.finding {
            f.step(back);
        }
        self.show_found();
    }

    pub(crate) fn find_end(&mut self, select: bool) {
        let shown = self.finding.take().and_then(|f| f.shown().cloned());
        if let Some(r) = shown.filter(|_| select) {
            self.selection.set(r.start, r.end);
        }
        self.live.dirty = true;
    }

    fn show_found(&mut self) {
        self.live.dirty = true;
        if let Some(r) = self.finding.as_ref().and_then(Finding::shown).cloned() {
            self.scroll_with(|laid, at, view| laid.reveal_text(&r, at, view));
            let laid = self.live.laid.as_ref();
            let at = laid.and_then(|l| l.caret_at(r.start, &self.live.scroll, self.view()));
            if let Some(at) = at {
                let px = crate::page::px_of;
                self.say_what_it_shows(px(at.y), px(at.height));
            }
        }
    }

    // -- what there is to say -----------------------------------------------------

    /// Paint what changed after [`Self::run_scripts`], and say what is news: at once when the window waits for it, and
    /// otherwise no oftener than a page is drawn.
    pub(crate) fn settle(&mut self, at_once: bool, out: &mut Vec<FromPage>) {
        // What scripts of other pages had this one's do.
        self.obey();
        let now = Instant::now();
        let wants = self.live.look.is_some() && !self.asleep && now >= self.beat && {
            let scripts = self.scripts.as_ref();
            scripts.is_some_and(|s| s.host().wants_frame())
        };
        if self.live.ready && self.live.frames_old && !self.asleep {
            self.see_to_frames();
            self.loading(Load::go_on);
        }
        let moves = self.live.look.is_some()
            && !self.asleep
            && now >= self.glide
            && self
                .live
                .next_move()
                .is_some_and(|d| d.is_zero() || self.live.moves());
        if self.live.ready && (at_once || wants || moves || now >= self.next) {
            if moves {
                self.move_on();
            }
            if self.live.look.is_some() && !self.asleep {
                self.tell_of_scrolling();
            }
            if wants {
                self.with_scripts(px_script::Host::frame);
            }
            self.ensure_layout();
            if self.live.has_news() {
                self.loading(Load::look_again);
                self.ensure_layout();
            }
            self.tell_of_boxes();
            let anew = self.live.dirty;
            self.paint();
            if anew && self.live.has_moved_under() {
                self.see_pointer_again();
            }
            self.tell();
            // A page that takes long to draw leaves time for everything else.
            self.next = now + (now.elapsed() * 3 / 2).max(FRAME);
            if wants {
                self.beat = self.next;
            }
            if moves {
                self.glide = self.next;
            }
            self.may_be_another(anew);
        }
        self.say_what_there_is();
        self.live.tell_cookies(self.id, &mut self.out);
        let astir = self.wakes().is_some();
        let holds = self.scripts.as_ref().is_some_and(|s| s.host().holds());
        if std::mem::replace(&mut self.holds, holds) != holds {
            let page = self.id;
            self.out.push(FromPage::Holds { page, holds });
        }
        if std::mem::replace(&mut self.astir, astir) != astir {
            let page = self.id;
            self.out.push(FromPage::Astir { page, astir });
        }
        out.append(&mut self.out);
    }

    /// Go on with what moves in the page, and tell its scripts.
    fn move_on(&mut self) {
        for t in self.live.go_on() {
            let moves = t.event.starts_with("transition");
            let (interface, name) = if moves {
                ("TransitionEvent", "propertyName")
            } else {
                ("AnimationEvent", "animationName")
            };
            let event = Fired {
                interface,
                bubbles: true,
                cancelable: t.event.ends_with("end"),
                ..Fired::plain(t.event)
            }
            .with(name, Member::Text(t.name))
            .with("elapsedTime", Member::Number(t.elapsed))
            .with("pseudoElement", Member::Text(t.pseudo.to_owned()));
            self.with_scripts(|h| h.fire(Target::Node(t.node), &event));
        }
    }

    /// Tell the page where the boxes are that it watches, once something is another than when
    /// it was last told.
    fn tell_of_boxes(&mut self) {
        let host = self.scripts.as_ref().map(super::run::Scripts::host);
        let due = host.is_some_and(|h| h.watches_boxes() && (self.live.dirty || h.wants_look()));
        if due && self.live.look.is_some() && !self.asleep {
            self.with_scripts(px_script::Host::look);
            self.ensure_layout();
        }
    }

    /// Whether a script may want the wheel for itself.
    fn listens_to_wheel(&self) -> bool {
        self.scripts
            .as_ref()
            .is_some_and(|s| s.host().may_stop("wheel"))
    }

    /// The page area as it looks now, without what a reader has chosen in it.
    pub(crate) fn picture(&self) -> Option<Canvas> {
        let look = self.live.look?;
        let (laid, filling) = (self.live.laid.as_ref()?, self.live.filling.as_ref()?);
        let marks = Marks {
            chosen: None,
            finding: None,
            caret: None,
        };
        let size = (u32::from(look.size.0.max(1)), u32::from(look.size.1.max(1)));
        let how = How {
            active: look.active,
            clear: false,
        };
        let drawn = laid.render_with(&self.live.scroll, size, filling, how, marks);
        drawn.ok().map(|(canvas, _)| canvas)
    }

    fn paint(&mut self) {
        let Some(look) = self.live.look else {
            return;
        };
        if !self.means.ahead.is_off(self.id) && !self.live.dirty {
            return;
        }
        self.live.dirty = false;
        let (Some(laid), Some(filling)) = (&self.live.laid, &self.live.filling) else {
            return;
        };
        let marks = Marks {
            chosen: self.chosen_range().map(|r| (r.start, r.end)),
            finding: self.finding.as_ref(),
            caret: self.caret_shown().filter(|_| look.active),
        };
        let (w, h) = (u32::from(look.size.0.max(1)), u32::from(look.size.1.max(1)));
        let how = How {
            active: look.active,
            clear: self.load.within.is_some(),
        };
        let mut at = self.live.scroll.clone();
        let view = self.view();
        let on = |point, by, at: &mut Positions| {
            laid.scroll_under(point, by, at, view);
        };
        self.means.ahead.go_on(self.id, on, &mut at);
        let drawn = laid.render_with(&at, (w, h), filling, how, marks);
        let Ok((mut canvas, frames)) = drawn else {
            return;
        };
        self.draw_carried(&mut canvas);
        let (marks_chosen, marks_caret) = (marks.chosen, marks.caret);
        let filling_hangs = filling.has_something_over();
        let framed = frames.iter().any(|f| !f.shown.seen.is_empty());
        self.place_frames(frames, self.live.view());
        self.fetch_what_is_near();
        let page = self.id;
        // Not while something hangs over it that stays where it is, nor in a frame, which
        // may be see-through.
        let still = self.carrying.is_some()
            || filling_hangs
            || how.clear
            || framed
            || self.listens_to_wheel();
        let glance = (!still)
            .then(|| {
                let (laid, filling) = (self.live.laid.as_ref()?, self.live.filling.as_ref()?);
                Some(Glance {
                    drawn: laid.shared(),
                    filling: filling.clone(),
                    at: self.live.scroll.clone(),
                    look,
                    chosen: marks_chosen,
                    caret: marks_caret,
                })
            })
            .flatten();
        self.means
            .ahead
            .put(page, (canvas, at.document.1), glance, &mut self.out);
    }

    fn tell(&mut self) {
        let page = self.id;
        if let Some(s) = &self.scripts
            && let Some(doc) = &self.live.doc
        {
            let version = s.host().version();
            if self.told.version != version {
                self.told.version = version;
                self.load.title = crate::page::title_of(&doc.arena.borrow());
            }
        }
        if self.told.title != self.load.title {
            self.told.title.clone_from(&self.load.title);
            let title = TitleText::truncated(self.load.title.clone());
            self.out.push(FromPage::Title { page, title });
        }
        // Not while it waits to be put somewhere else.
        if self.live.laid.is_some() {
            let boxes = self.live.scroll.boxes.iter();
            let boxes = boxes.map(|(n, (x, y))| (n.index(), *x, *y)).collect();
            let scrolled = Scrolled {
                document: self.live.scroll.document,
                boxes: Bounded::truncated(boxes),
            };
            if scrolled != self.told.scrolled {
                self.told.scrolled = scrolled.clone();
                self.out.push(FromPage::At { page, scrolled });
            }
        }
        if self.told.cursor != Some(self.cursor) {
            self.told.cursor = Some(self.cursor);
            let cursor = self.cursor;
            self.out.push(FromPage::Cursor { page, cursor });
        }
        let leads = self.leads();
        if self.told.leads != leads {
            let to = leads.clone().and_then(|t| UrlText::new(t).ok());
            self.told.leads = leads;
            self.out.push(FromPage::Leads { page, to });
        }
        let caret = self.fill(|f, at| {
            // An input method is not to hear what nobody is to see.
            let is_open = f.is_typing() && !f.is_secret();
            let caret = is_open.then(|| f.caret_rect(at)).flatten()?;
            Some((px_of(caret.x), px_of(caret.y), px_of(caret.height)))
        });
        let caret = caret.flatten().or_else(|| self.caret_on_screen());
        if caret != self.told.typing {
            self.told.typing = caret;
            self.out.push(FromPage::Typing { page, caret });
        }
        let text = self.live.laid.as_ref().map(|l| l.text());
        let range = self.chosen_range();
        let short = range.clone().filter(|r| r.len() <= MAX_FIND_BYTES);
        let short = short.and_then(|r| Some(text?.copied(r)));
        let short = short.and_then(|t| ShortText::new(t).ok());
        let selected = (
            range.is_some(),
            short.as_ref().map(|t| t.as_str().to_string()),
        );
        if selected != self.told.selected {
            self.told.selected = selected;
            self.out.push(FromPage::Selected {
                page,
                any: range.is_some(),
                text: short,
            });
        }
        let found = self.finding.as_ref().and_then(Finding::count);
        if found != self.told.found {
            self.told.found = found;
            self.out.push(FromPage::Found { page, found });
        }
        if !self.told.ready {
            self.told.ready = true;
            self.out.push(FromPage::Ready { page });
        }
        if self.load.is_whole() && !self.told.whole {
            self.told.whole = true;
            self.lead_on();
            let pictures = u32::try_from(self.live.res.images.len()).unwrap_or(u32::MAX);
            self.out.push(FromPage::Whole { page, pictures });
        }
    }
}
