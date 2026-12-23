//! One page as the reader has it: laid out, scrolled, filled in, selected, looked
//! through.
//!
//! Everything goes in and out as `px_ipc::page` has it. A view says what changed only
//! when something did: it remembers what it said last ([`Told`]). It lays the page out
//! when that is needed to answer something, and paints it once for everything that
//! happened since ([`View::settle`]).

use std::time::{Duration, Instant};

use px_ipc::gpu::Bounded;
use px_ipc::page::{
    Cursor, FromPage, Input, LongText, Look, MAX_CHUNK_BYTES, MAX_FIND_BYTES, Mods, Opening,
    PageId, Pointer, Raw, Scrolled, SendAs, ShortText, TitleText, UrlText,
};
use px_layout::scroll::{Positions, SpaceId};
use px_paint::raster::Canvas;
use px_paint::scene::Bar;
use px_ui::input::{Key, KeyEvent, Modifiers, PrimaryModifier};
use px_websec::reference::percent_decode;

use crate::forms::{At, Did, Filling};
use crate::load::{Load, cannot};
use crate::marks::{Finding, Marks, Selection};
use crate::page::{self, Laid, Resources, Use, px_of};

/// Pixels per arrow-key press.
pub const KEY_STEP: i32 = 40;
/// How often a selection that is held above or below the page goes on.
const GO_ON: Duration = Duration::from_millis(15);
/// Two presses this close in time and place are one on a word.
const DOUBLE: Duration = Duration::from_millis(500);
const NEAR: i32 = 3;

type P = (i32, i32);

/// A scrollbar's thumb being dragged.
struct Drag {
    bar: Bar,
    /// Where the pointer was pressed, and the scroll position then.
    from: (P, P),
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

/// The last press, to tell a double one by.
#[derive(Clone, Copy)]
struct Press {
    at: P,
    when: Instant,
    times: u32,
}

/// What the window was told last.
#[derive(Default)]
struct Told {
    title: String,
    scrolled: Scrolled,
    cursor: Option<Cursor>,
    typing: Option<(i32, i32, i32)>,
    selected: (bool, Option<String>),
    found: Option<px_ipc::page::Found>,
    ready: bool,
    whole: bool,
}

/// See the module documentation.
pub struct View {
    id: PageId,
    load: Load,
    look: Option<Look>,
    primary: PrimaryModifier,
    laid: Option<Laid>,
    /// The controls as the reader left them, once the page has been laid out.
    filling: Option<Filling>,
    selection: Selection,
    finding: Option<Finding>,
    scroll: Positions,
    /// Where to put it once it is laid out.
    place: Option<Scrolled>,
    /// The fragment to scroll to then.
    seek: Option<String>,
    /// What the keyboard scrolls: what the reader last clicked in.
    keys: Option<SpaceId>,
    /// The link under the pointer.
    hover: Option<String>,
    /// The one a press started on; letting go on the same one follows it.
    pressed: Option<String>,
    cursor: Cursor,
    drag: Option<Drag>,
    selecting: Option<Selecting>,
    last_press: Option<Press>,
    /// It is to be painted again.
    dirty: bool,
    sent: Option<Canvas>,
    told: Told,
    out: Vec<FromPage>,
}

fn mods_of(m: Mods) -> Modifiers {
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
    }
}

impl View {
    #[must_use]
    pub fn new(id: PageId, opening: Opening, primary: PrimaryModifier) -> View {
        View {
            id,
            load: Load::new(id, opening),
            look: None,
            primary,
            laid: None,
            filling: None,
            selection: Selection::default(),
            finding: None,
            scroll: Positions::default(),
            place: None,
            seek: None,
            keys: None,
            hover: None,
            pressed: None,
            cursor: Cursor::Default,
            drag: None,
            selecting: None,
            last_press: None,
            dirty: false,
            sent: None,
            told: Told::default(),
            out: Vec::new(),
        }
    }

    // -- for tests ----------------------------------------------------------------

    /// What the reader has filled in, once it has been laid out.
    #[must_use]
    pub fn filling(&self) -> Option<&Filling> {
        self.filling.as_ref()
    }

    /// The page as it came, and what came with it.
    #[must_use]
    pub fn loaded(&self) -> (&str, &Resources) {
        (&self.load.source, &self.load.res)
    }

    /// Where the link leads that the reader sees at a point.
    #[must_use]
    pub fn link_at(&self, point: (i32, i32)) -> Option<String> {
        let laid = self.laid.as_ref()?;
        laid.link_at(point, &self.scroll, self.view())
            .map(str::to_string)
    }

    /// The page as laid out, if it is.
    #[must_use]
    pub fn laid(&self) -> Option<&Laid> {
        self.laid.as_ref()
    }

    /// The selected text.
    #[must_use]
    pub fn selected_text(&self) -> Option<String> {
        let text = &self.laid.as_ref()?.text;
        Some(text.copied(self.selection.range(text)?))
    }

    // -- arriving -----------------------------------------------------------------

    pub fn body(&mut self, bytes: &[u8], last: bool) {
        self.loading(|l, out| l.body(bytes, last, out));
    }

    pub fn part(&mut self, need: px_ipc::page::NeedId, bytes: &[u8], last: bool) {
        self.loading(|l, out| l.part(need, bytes, last, out));
    }

    pub fn missing(&mut self, need: px_ipc::page::NeedId) {
        self.loading(|l, out| l.missing(need, out));
    }

    pub fn stop(&mut self) {
        self.loading(Load::stop);
    }

    fn loading(&mut self, f: impl FnOnce(&mut Load, &mut Vec<FromPage>)) {
        let before = (self.load.is_ready(), self.load.is_whole());
        f(&mut self.load, &mut self.out);
        if before != (self.load.is_ready(), self.load.is_whole()) {
            // With more in it than before: laid out again, where the reader is.
            self.laid = None;
            self.dirty = true;
        }
    }

    // -- what the window says -----------------------------------------------------

    pub fn show(&mut self, look: Option<Look>) {
        if look == self.look {
            return;
        }
        if look.is_none() {
            // It is painted whole when it is seen again.
            self.sent = None;
        }
        self.look = look;
        self.dirty = true;
    }

    pub fn place(&mut self, scrolled: Option<Scrolled>, fragment: Option<String>) {
        if scrolled.is_some() {
            self.place = scrolled;
        }
        self.seek = fragment;
        self.dirty = true;
    }

    /// When to call [`View::on_time`], if ever.
    #[must_use]
    pub fn wakes(&self) -> Option<Duration> {
        let on = self
            .selecting
            .as_ref()
            .filter(|s| s.begun && self.beyond(s.last) != 0);
        let on = on.map(|s| GO_ON.saturating_sub(s.on.elapsed()));
        [on, self.load.wakes()].into_iter().flatten().min()
    }

    pub fn on_time(&mut self) {
        self.loading(Load::late);
        self.select_on();
    }

    // -- layout -------------------------------------------------------------------

    fn view(&self) -> P {
        self.look
            .map_or((1, 1), |l| (i32::from(l.size.0), i32::from(l.size.1)))
    }

    /// Open whatever sections hide the fragment that is waiting to be scrolled to.
    /// Whether any was closed: then the page is to be laid out again.
    fn unfold(&mut self) -> bool {
        let (Some(name), Some(filling)) = (&self.seek, &mut self.filling) else {
            return false;
        };
        filling.reveal(name) || percent_decode(name).is_some_and(|n| filling.reveal(&n))
    }

    /// Lay the page out for the area it is shown in, if it is not already.
    fn ensure_layout(&mut self) {
        let Some(look) = self.look.filter(|_| self.load.is_ready()) else {
            return;
        };
        let size = (u32::from(look.size.0.max(1)), u32::from(look.size.1.max(1)));
        let zoom = u32::from(look.zoom);
        let opened = self.unfold();
        let same = |l: &Laid| l.view == size && l.zoom == zoom;
        if !opened && self.laid.as_ref().is_some_and(same) {
            self.arrange();
            return;
        }
        // Shown larger, the same words are further down.
        if let Some(was) = self.laid.as_ref().map(|l| l.zoom).filter(|z| *z != zoom) {
            let by = |v: &mut i32| {
                let to = i64::from(*v) * i64::from(zoom) / i64::from(was.max(1));
                *v = i32::try_from(to).unwrap_or(*v);
            };
            let all = self.scroll.boxes.values_mut();
            for p in all.chain([&mut self.scroll.document]) {
                by(&mut p.0);
                by(&mut p.1);
            }
        }
        let used = Use {
            forms: self.filling.as_ref().map(|f| (f.forms(), f.focus())),
            zoom,
        };
        let (source, res) = (&self.load.source, &self.load.res);
        let laid = match page::layout_in_use(source, res, size.0, size.1, used) {
            Ok(l) => l,
            Err(why) => {
                self.load.source = cannot(&why);
                self.load.res = Resources::default();
                self.filling = None;
                match page::layout(&self.load.source, &Resources::default(), size.0, size.1) {
                    Ok(l) => l,
                    Err(_) => return,
                }
            }
        };
        self.dirty = true;
        if self.filling.is_none() {
            let mut filling = Filling::new(laid.forms.clone());
            let again = filling.take_autofocus(&laid);
            self.filling = Some(filling);
            if self.unfold() || again {
                // Once more, for how the page shows what has the keyboard, or what the
                // address names.
                self.ensure_layout();
                return;
            }
            self.keys = None;
        }
        self.laid = Some(laid);
        self.drag = None;
        self.arrange();
        self.scroll_with(|_, _, _| {});
        let view = self.view();
        if let (Some(f), Some(laid)) = (&mut self.finding, &self.laid) {
            f.look(&laid.text, laid.first_in_sight(&self.scroll, view));
        }
    }

    /// Put the page where it is waiting to be put.
    fn arrange(&mut self) {
        let view = self.view();
        let Some(laid) = &self.laid else { return };
        if let Some(to) = self.place.take() {
            self.scroll = Positions {
                document: to.document,
                ..Positions::default()
            };
            for (number, x, y) in to.boxes.as_slice() {
                laid.put_box(*number, (*x, *y), &mut self.scroll);
            }
            laid.clamp(&mut self.scroll, view);
            self.dirty = true;
        }
        if let Some(fragment) = self.seek.take() {
            laid.seek(&fragment, &mut self.scroll, view);
            self.dirty = true;
        }
    }

    // -- scrolling ----------------------------------------------------------------

    /// Change the scroll positions, once the page is laid out.
    fn scroll_with(&mut self, f: impl FnOnce(&Laid, &mut Positions, P)) {
        self.ensure_layout();
        let view = self.view();
        let Some(laid) = &self.laid else { return };
        let before = self.scroll.clone();
        f(laid, &mut self.scroll, view);
        laid.clamp(&mut self.scroll, view);
        self.dirty |= before != self.scroll;
    }

    /// Scroll what the keyboard scrolls.
    fn scroll_keys(&mut self, by: P) {
        let keys = self.keys;
        self.scroll_with(|laid, at, view| {
            let from = keys.unwrap_or_else(|| laid.main_scroller(view));
            laid.scroll_from(from, by, at, view);
        });
    }

    /// Scroll it all the way up or down.
    fn scroll_keys_to(&mut self, y: i32) {
        let keys = self.keys;
        self.scroll_with(|laid, at, view| {
            let space = keys.unwrap_or_else(|| laid.main_scroller(view));
            let x = laid.position(space, at, view).0;
            laid.put(space, (x, y), at);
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
            Pointer::Move => self.scroll_with(|laid, at, view| {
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

    // -- the controls -------------------------------------------------------------

    /// Run `f` on what the reader has filled in, once the page is laid out.
    fn fill<R>(&mut self, f: impl FnOnce(&mut Filling, At<'_>) -> R) -> Option<R> {
        self.ensure_layout();
        let view = self.view();
        let (laid, filling) = (self.laid.as_ref()?, self.filling.as_mut()?);
        let at = At {
            laid,
            scroll: &self.scroll,
            view,
        };
        Some(f(filling, at))
    }

    /// As [`View::fill`], and do what `f` left to do. Returns whether it was for the
    /// page's controls.
    fn fill_in(&mut self, f: impl FnOnce(&mut Filling, At<'_>) -> Did) -> bool {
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
            Did::Draw => self.dirty = true,
            Did::Restyle => {
                self.laid = None;
                self.dirty = true;
            }
            Did::Follow(href) => self.follow(href),
            Did::Send(s) => {
                let send = match s.send {
                    px_dom::form::Send::Get { query } => {
                        LongText::new(query).ok().map(SendAs::Query)
                    }
                    px_dom::form::Send::Post { content_type, body } => {
                        match (ShortText::new(content_type), Raw::new(body)) {
                            (Ok(content_type), Ok(bytes)) => Some(SendAs::Body {
                                content_type,
                                bytes,
                            }),
                            _ => None,
                        }
                    }
                };
                if let (Ok(action), Some(send)) = (UrlText::new(s.action), send) {
                    self.out.push(FromPage::Submit { page, action, send });
                }
            }
            Did::Copy(text) => self.copy(text),
            Did::Paste => self.out.push(FromPage::Paste { page }),
        }
        if before != after
            && let Some(f) = after.filter(|f| f.visible)
        {
            self.scroll_with(|laid, at, view| laid.reveal(f.node, at, view));
        }
        true
    }

    fn follow(&mut self, href: String) {
        if let Ok(href) = UrlText::new(href) {
            self.out.push(FromPage::Follow {
                page: self.id,
                href,
            });
        }
    }

    fn copy(&mut self, text: String) {
        self.out.push(FromPage::Copy {
            page: self.id,
            text: LongText::truncated(text),
        });
    }

    // -- input --------------------------------------------------------------------

    pub fn input(&mut self, input: Input) {
        self.ensure_layout();
        match input {
            Input::Key(key, mods) => self.key(KeyEvent::with(key_of(key), mods_of(mods))),
            Input::Text(t) | Input::Paste(t) => {
                self.fill_in(|f, at| f.insert(t.as_str(), at));
            }
            Input::Compose(t) => {
                self.fill_in(|f, at| f.compose(t.map(|t| t.into_string()), at));
            }
            Input::Wheel(point, by, mods) => self.wheel(point, by, mods_of(mods)),
            Input::Pointer(kind, point, mods) => self.pointer(kind, point, mods_of(mods)),
            Input::Elsewhere => {
                if self.fill(|f, _| f.close_menu()) == Some(true) {
                    self.dirty = true;
                }
            }
        }
    }

    fn key(&mut self, k: KeyEvent) {
        let primary = self.primary;
        if self.fill_in(|f, at| f.key(k, primary, at)) || self.reading_key(k) {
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
                if let Some(laid) = &self.laid {
                    self.selection.all(&laid.text);
                    self.dirty = true;
                }
            }
            Key::Escape if self.selected_text().is_some() => self.clear_selection(),
            _ => return false,
        }
        true
    }

    fn wheel(&mut self, point: P, (dx, dy): P, mods: Modifiers) {
        if !mods.shift
            && dy != 0
            && self.fill_in(|f, at| f.wheel(point, dy, at).unwrap_or(Did::Nothing))
        {
            return;
        }
        // Shift turns a wheel sideways, unless it already is.
        let by = if mods.shift && dx == 0 {
            (dy, 0)
        } else {
            (dx, dy)
        };
        self.scroll_with(|laid, at, view| {
            laid.scroll_under(point, by, at, view);
        });
    }

    fn pointer(&mut self, kind: Pointer, point: P, mods: Modifiers) {
        if self.drag_on(kind, point) || self.select(kind, point) {
            return;
        }
        let view = self.view();
        let inside = kind != Pointer::Leave
            && (0..view.0).contains(&point.0)
            && (0..view.1).contains(&point.1);
        let covered = inside && self.fill(|f, at| f.covers(point, at)) == Some(true);
        let bar = self
            .laid
            .as_ref()
            .filter(|_| inside && !covered)
            .and_then(|l| l.bar_at(point, &self.scroll, view));
        if let (Some(bar), Pointer::Down) = (bar, kind) {
            let now = self
                .laid
                .as_ref()
                .map(|l| l.position(bar.space, &self.scroll, view));
            self.drag = now.map(|now| Drag {
                bar,
                from: (point, now),
            });
            self.pressed = None;
            return;
        }
        let (mut over, mut text) = (None, false);
        if inside && bar.is_none() && !covered {
            over = self
                .laid
                .as_ref()
                .and_then(|l| l.link_at(point, &self.scroll, view))
                .map(str::to_string);
            text = self.fill(|f, at| {
                f.is_over_text(point, at)
                    || (at.is_on_text(point) && f.summary_at(point, at).is_none())
            }) == Some(true);
        }
        self.cursor = if over.is_some() {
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
                if let (Some(href), Some(down)) = (self.hover.clone(), pressed)
                    && href == down
                {
                    self.follow(href);
                }
            }
            Pointer::Leave => self.pressed = None,
        }
    }

    /// The first button went down on the page, on none of its scrollbars.
    fn press(&mut self, point: P, mods: Modifiers) {
        // A press on a control goes no further. One beside them all may still take the
        // keyboard from one, and is then a press on whatever is there.
        let own = self.fill(|f, at| {
            f.has_menu() || f.control_at(point, at).is_some() || f.summary_at(point, at).is_some()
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
        let laid = self.laid.as_ref();
        // Nowhere in particular is the page, or what stands in for it.
        self.keys = laid
            .map(|l| l.scroller_at(point, &self.scroll, view))
            .filter(|s| *s != SpaceId::DOCUMENT);
    }

    // -- selecting ----------------------------------------------------------------

    fn text_at(&mut self, point: P) -> Option<usize> {
        self.ensure_layout();
        let view = self.view();
        self.laid.as_ref()?.text_at(point, &self.scroll, view)
    }

    /// A press on the page, beside its controls.
    fn begin_selecting(&mut self, point: P, extend: bool) {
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
        if let Some(at) = self.text_at(point)
            && let Some(laid) = &self.laid
        {
            self.selection.press(&laid.text, at, times, extend);
            self.dirty = true;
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
        if let Some(at) = self.text_at(point) {
            self.selection.drag(at);
            self.dirty = true;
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
        self.dirty = true;
    }

    // -- finding ------------------------------------------------------------------

    pub fn find(&mut self, what: String) {
        self.ensure_layout();
        let view = self.view();
        // Typing on stays with the place it is at.
        let from = self.finding.as_ref().and_then(Finding::shown);
        let from = from.map(|r| r.start);
        let mut f = Finding::new(what);
        if let Some(laid) = &self.laid {
            let from = from.unwrap_or_else(|| laid.first_in_sight(&self.scroll, view));
            f.look(&laid.text, from);
        }
        self.finding = Some(f);
        // Said even if it is the same number of places as before.
        self.told.found = None;
        self.show_found();
    }

    pub fn find_step(&mut self, back: bool) {
        self.ensure_layout();
        if let Some(f) = &mut self.finding {
            f.step(back);
        }
        self.show_found();
    }

    pub fn find_end(&mut self, select: bool) {
        let shown = self.finding.take().and_then(|f| f.shown().cloned());
        if let Some(r) = shown.filter(|_| select) {
            self.selection.set(r);
        }
        self.dirty = true;
    }

    fn show_found(&mut self) {
        self.dirty = true;
        if let Some(r) = self.finding.as_ref().and_then(Finding::shown).cloned() {
            self.scroll_with(|laid, at, view| laid.reveal_text(&r, at, view));
        }
    }

    // -- what there is to say -----------------------------------------------------

    /// Paint what changed, and say what is news.
    pub fn settle(&mut self, out: &mut Vec<FromPage>) {
        if self.load.is_ready() {
            self.ensure_layout();
            self.paint();
            self.tell();
        }
        out.append(&mut self.out);
    }

    fn paint(&mut self) {
        let Some(look) = self.look.filter(|_| self.dirty) else {
            return;
        };
        self.dirty = false;
        let (Some(laid), Some(filling)) = (&self.laid, &self.filling) else {
            return;
        };
        let marks = Marks {
            chosen: self.selection.range(&laid.text).map(|r| (r.start, r.end)),
            finding: self.finding.as_ref(),
        };
        let (w, h) = (u32::from(look.size.0.max(1)), u32::from(look.size.1.max(1)));
        let drawn = laid.render_with(&self.scroll, w, h, filling, look.active, marks);
        let Ok(canvas) = drawn else { return };
        let page = self.id;
        let row = canvas.width as usize * 4;
        let old = self
            .sent
            .as_ref()
            .filter(|c| (c.width, c.height) == (canvas.width, canvas.height));
        let most = (MAX_CHUNK_BYTES / row.max(1)).max(1);
        // Runs of rows that are not as they were.
        let mut run: Option<usize> = None;
        let rows = canvas.pixels.chunks_exact(row.max(1));
        let count = rows.len();
        let changed = |y: usize, now: &[u8]| {
            old.is_none_or(|o| o.pixels.get(y * row..(y + 1) * row) != Some(now))
        };
        let send = |from: usize, to: usize, out: &mut Vec<FromPage>| {
            let bytes = canvas.pixels.get(from * row..to * row);
            let bytes = bytes.unwrap_or_default().to_vec();
            if let (Ok(y), Ok(pixels)) = (u16::try_from(from), Raw::new(bytes)) {
                out.push(FromPage::Rows { page, y, pixels });
            }
        };
        for (y, now) in rows.enumerate() {
            match (run, changed(y, now)) {
                (None, true) => run = Some(y),
                (Some(from), true) if y - from >= most => {
                    send(from, y, &mut self.out);
                    run = Some(y);
                }
                (Some(from), false) => {
                    send(from, y, &mut self.out);
                    run = None;
                }
                _ => {}
            }
        }
        if let Some(from) = run {
            send(from, count, &mut self.out);
        }
        self.out.push(FromPage::Drawn {
            page,
            size: (look.size.0.max(1), look.size.1.max(1)),
        });
        self.sent = Some(canvas);
    }

    fn tell(&mut self) {
        let page = self.id;
        if self.told.title != self.load.title {
            self.told.title.clone_from(&self.load.title);
            let title = TitleText::truncated(self.load.title.clone());
            self.out.push(FromPage::Title { page, title });
        }
        // Not while it waits to be put somewhere else.
        if self.laid.is_some() {
            let boxes = self.scroll.boxes.iter();
            let boxes = boxes.map(|(n, (x, y))| (n.index(), *x, *y)).collect();
            let scrolled = Scrolled {
                document: self.scroll.document,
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
        let caret = self.fill(|f, at| {
            let caret = f.is_typing().then(|| f.caret_rect(at)).flatten()?;
            Some((px_of(caret.x), px_of(caret.y), px_of(caret.height)))
        });
        let caret = caret.flatten();
        if caret != self.told.typing {
            self.told.typing = caret;
            self.out.push(FromPage::Typing { page, caret });
        }
        let text = self.laid.as_ref().map(|l| &l.text);
        let range = text.and_then(|t| self.selection.range(t));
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
            let pictures = u32::try_from(self.load.res.images.len()).unwrap_or(u32::MAX);
            self.out.push(FromPage::Whole { page, pictures });
        }
    }
}
