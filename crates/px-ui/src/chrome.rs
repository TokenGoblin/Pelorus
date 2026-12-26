//! The chrome as a whole: input routing, focus, and the glue between the
//! tab strip, toolbar and address bar.
//!
//! [`Chrome::event`] is the only way input gets in and returns an [`Outcome`]:
//! whether the chrome consumed the event (otherwise it belongs to the page, and
//! the *browser* picks the frame) and the [`Effect`]s to carry out. It reads no
//! clock and does no I/O; the same events in the same order give the same
//! effects and the same display list.

use crate::address::{AddressBar, UrlDisplay};
use crate::asking::{Asking, AskingPart, Question};
use crate::downloads::{DownloadPart, DownloadRow, Downloads};
use crate::find::{FindBar, FindPart, Found};
use crate::geom::{Point, Rect, Scale, Size};
use crate::input::{
    AppRequest, Button, CursorShape, Effect, Event, Key, KeyEvent, Modifiers, Outcome,
    PlatformEffect, PointerEvent, PointerKind, PrimaryModifier, WheelEvent, WindowAction, ZoomStep,
};
use crate::layout::{self, ControlsPlacement, Layout, LayoutInput, Region};
use crate::marking::MarkPart;
use crate::menu::{Menu, MenuHit, MenuItem};
use crate::picker::{Picker, PickerPart, PickerView};
use crate::places::{Offers, Place, Places, PlacesPart, PlacesTab, PlacesView};
use crate::saying::{Said, Saying, SayingPart};
use crate::settings::{SettingPart, SettingRow, Settings};
use crate::shortcuts::{self, Command, OwnText, TabAct, keys_of};
use crate::tabs::{Tab, TabId, TabStrip};
use crate::tell::Use;
use crate::text::{AU_PER_PX, TextShaper};
use crate::toolbar::Toolbar;

/// How the window-control dots are drawn at rest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ControlDots {
    /// Grey until the pointer is over the group, then red, amber and teal.
    #[default]
    Neutral,
    /// Always coloured.
    Coloured,
}

/// A place keyboard focus can rest in the chrome, in Tab order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    ActiveTab,
    NewTab,
    Back,
    Forward,
    Reload,
    /// The address field: focused means editing.
    Field,
    Programs,
    Overflow,
}

/// What the platform layer tells the chrome once, at start (and again if it
/// changes, e.g. the window is maximised and loses its corners).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlatformConfig {
    pub controls: ControlsPlacement,
    pub primary: PrimaryModifier,
    /// Window corner radius in px; 0 when maximised or fullscreen.
    pub window_radius: i32,
    pub control_dots: ControlDots,
}

impl PlatformConfig {
    /// Windows and Linux defaults: Control is primary, dots on the left as in
    /// the mockups, rounded window.
    pub fn desktop() -> PlatformConfig {
        PlatformConfig {
            controls: ControlsPlacement::Left,
            primary: PrimaryModifier::Ctrl,
            window_radius: layout::WINDOW_RADIUS,
            control_dots: ControlDots::Neutral,
        }
    }
}

/// Which part owns the pointer between a press and its release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Capture {
    None,
    Strip,
    Toolbar,
    /// Selecting text in the address field.
    Field,
    Control(usize),
    /// Selecting text in the find bar.
    Find,
    /// A press that a panel over the page took.
    Panel,
}

/// What says where a link leads: how high it is, how wide at the most, and how far from the
/// edges of the page.
const LEADS_H: i32 = 26;
const LEADS_MOST: i32 = 620;
const LEADS_MARGIN: i32 = 10;

#[derive(Clone, Debug)]
pub struct Chrome {
    config: PlatformConfig,
    size: Size,
    tabs: TabStrip,
    toolbar: Toolbar,
    address: AddressBar,
    window_focused: bool,
    hover_control: Option<usize>,
    capture: Capture,
    cursor: CursorShape,
    scale: Scale,
    /// The window in pixels of the screen, where it is known: its logical size is rounded.
    frame: Option<Size>,
    tab_scroll: i32,
    revealed: Option<usize>,
    /// The window covers the screen, and the tabs and the toolbar are away.
    full: bool,
    /// It is as large as the desktop lets it be.
    maximised: bool,
    /// The pointer is where they were, so they are here for now.
    peeks: bool,
    pub(crate) focus: Option<Stop>,
    find: FindBar,
    menu: Option<Menu>,
    /// What was copied is on its way to the address field, and is an address to go to.
    goes_on: bool,
    settings: Settings,
    downloads: Downloads,
    places: Places,
    picker: Picker,
    asking: Asking,
    saying: Saying,
    /// Programs may use the browser, and one does.
    programs: Option<bool>,
    offers: Offers,
    /// What is in the address field, when something was last offered for it.
    typed: Option<String>,
    /// What the find bar opens with.
    find_seed: Option<String>,
    /// Where the link leads that the pointer is on.
    leads: Option<UrlDisplay>,
    /// Where the pointer is.
    pointer: Option<Point>,
}

impl Chrome {
    pub fn new(config: PlatformConfig, size: Size) -> Chrome {
        Chrome {
            config,
            size,
            tabs: TabStrip::new(),
            toolbar: Toolbar::new(),
            address: AddressBar::new(),
            window_focused: true,
            hover_control: None,
            capture: Capture::None,
            cursor: CursorShape::Default,
            scale: Scale::ONE,
            frame: None,
            tab_scroll: 0,
            revealed: None,
            full: false,
            maximised: false,
            peeks: false,
            focus: None,
            find: FindBar::default(),
            menu: None,
            goes_on: false,
            settings: Settings::default(),
            downloads: Downloads::default(),
            places: Places::default(),
            picker: Picker::default(),
            asking: Asking::default(),
            saying: Saying::default(),
            programs: None,
            offers: Offers::default(),
            typed: None,
            find_seed: None,
            leads: None,
            pointer: None,
        }
    }

    // -- state from the browser ----------------------------------------------

    pub fn set_tabs(&mut self, tabs: Vec<Tab>, active: Option<TabId>) {
        self.tabs.set_tabs(tabs, active);
        self.reveal_active();
    }

    pub fn set_url(&mut self, display: UrlDisplay) {
        self.address.set_display(display);
    }

    /// Forget what is being typed in the address bar, if anything is.
    pub fn leave_address(&mut self) -> Vec<Effect> {
        self.address.blur()
    }

    pub fn set_nav_state(&mut self, can_back: bool, can_forward: bool, loading: bool) {
        self.toolbar.set_nav_state(can_back, can_forward, loading);
    }

    /// Show the "Isolated" chip. The browser sets it only for what the product
    /// can honestly say (a sandboxed content process, invariant 1).
    pub fn set_isolated(&mut self, isolated: bool) {
        self.address.set_isolated(isolated);
    }

    /// Open the overflow menu with these items, or give the open one new words.
    pub fn open_menu(&mut self, items: Vec<MenuItem>) {
        if let Some(m) = &mut self.menu {
            m.set_items(items);
            return;
        }
        let window = Rect::new(0, 0, self.size.w, self.size.h);
        self.menu = Some(Menu::new(items, self.layout().overflow, window));
    }

    /// Open a menu about what is in the page at a point of the window.
    pub fn open_menu_at(&mut self, items: Vec<MenuItem>, p: Point) {
        self.menu = Some(Menu::at_point(items, p, self.page_rect()));
    }

    /// Whether the menu that is open is the overflow menu.
    #[must_use]
    pub fn has_main_menu(&self) -> bool {
        self.menu.as_ref().is_some_and(|m| !m.is_here())
    }

    #[must_use]
    pub fn menu(&self) -> Option<&Menu> {
        self.menu.as_ref()
    }

    /// What the find bar is to open with, in place of what it held last.
    pub fn set_find_seed(&mut self, text: Option<String>) {
        self.find_seed = text;
    }

    fn open_find(&mut self) -> Vec<Effect> {
        let mut e = self.address.blur();
        self.focus = None;
        self.menu = None;
        let seed = self.find_seed.take();
        e.extend(self.find.open(seed.as_deref()));
        e
    }

    /// Open the settings panel with these, or say how they are now.
    pub fn set_settings(&mut self, rows: Vec<SettingRow>, shaper: &dyn TextShaper) {
        let page = self.page_rect();
        self.settings.set_rows(rows, page, shaper);
    }

    #[must_use]
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Open the panel of bookmarks and history with this, or say how it is now.
    pub fn set_places(&mut self, view: PlacesView, shaper: &dyn TextShaper) {
        let page = self.page_rect();
        self.places.set_view(view, page, shaper);
    }

    #[must_use]
    pub fn places(&self) -> &Places {
        &self.places
    }

    /// Open the panel where files are picked for a page, or put it away.
    pub fn set_picker(&mut self, view: Option<PickerView>, shaper: &dyn TextShaper) {
        let Some(view) = view else {
            self.picker.close();
            return;
        };
        let _ = self.address.blur();
        let _ = self.find.blur();
        self.downloads.blur();
        self.settings.close();
        self.places.close();
        self.menu = None;
        self.focus = None;
        let page = self.page_rect();
        self.picker.set_view(view, page, shaper);
    }

    #[must_use]
    pub fn picker(&self) -> &Picker {
        &self.picker
    }

    /// Ask the reader this for a program that uses the browser, or nothing any more.
    pub fn set_question(&mut self, question: Option<Question>, shaper: &dyn TextShaper) {
        let page = self.page_rect();
        self.asking.set(question, page, shaper);
    }

    #[must_use]
    pub fn asking(&self) -> &Asking {
        &self.asking
    }

    /// What the page says to the reader before it goes on, or nothing any more. It gets the
    /// keyboard, unless the reader is at something of the window's.
    pub fn set_saying(&mut self, said: Option<Said>, shaper: &dyn TextShaper) -> Vec<Effect> {
        let page = self.page_rect();
        let mut e = self.saying.set(said, page, shaper);
        if !self.has_keyboard_focus() && self.focus.is_none() {
            e.extend(self.saying.take_focus());
        }
        e
    }

    #[must_use]
    pub fn saying(&self) -> &Saying {
        &self.saying
    }

    /// As if the question had been there for long enough to be answered.
    #[cfg(test)]
    pub fn settle_question(&mut self) {
        self.asking.settle();
    }

    /// Whether programs may use the browser, and whether one does.
    pub fn set_programs(&mut self, programs: Option<bool>) {
        self.programs = programs;
        if programs.is_none() && self.focus == Some(Stop::Programs) {
            self.focus = None;
        }
    }

    #[must_use]
    pub fn programs(&self) -> Option<bool> {
        self.programs
    }

    /// What the reader's own lists have for what is typed in the address field.
    pub fn set_offers(&mut self, list: Vec<Place>) {
        if self.address.is_editing() {
            self.offers.set(list);
        }
    }

    #[must_use]
    pub fn offers(&self) -> &Offers {
        &self.offers
    }

    /// Ask for something to offer when what is typed has changed.
    fn look_for_offers(&mut self) -> Option<Effect> {
        let typed = (self.address.is_editing() && self.address.is_edited())
            .then(|| self.address.text().trim().to_string())
            .filter(|t| !t.is_empty());
        if typed == self.typed {
            return None;
        }
        self.typed.clone_from(&typed);
        self.offers.set(Vec::new());
        typed.map(|t| Effect::App(AppRequest::Offer(t)))
    }

    fn toggle_places(&mut self, tab: PlacesTab) -> Vec<Effect> {
        if self.places.is_open() && self.places.view().tab == tab {
            self.places.close();
            return Vec::new();
        }
        let mut e = self.address.blur();
        e.extend(self.find.close());
        self.downloads.blur();
        self.focus = None;
        e.push(Effect::App(AppRequest::OpenPlaces(tab)));
        e
    }

    fn toggle_settings(&mut self) -> Vec<Effect> {
        if self.settings.is_open() {
            self.settings.close();
            return Vec::new();
        }
        let mut e = self.address.blur();
        e.extend(self.find.close());
        self.downloads.blur();
        self.focus = None;
        e.push(Effect::App(AppRequest::OpenSettings));
        e
    }

    /// What the downloads panel lists.
    pub fn set_downloads(&mut self, rows: Vec<DownloadRow>) {
        self.downloads.set_rows(rows);
    }

    /// Show the downloads panel, because something in it is new.
    pub fn show_downloads(&mut self) {
        self.downloads.open(false);
    }

    #[must_use]
    pub fn downloads(&self) -> &Downloads {
        &self.downloads
    }

    fn toggle_downloads(&mut self) -> Vec<Effect> {
        if self.downloads.is_open() {
            self.downloads.close();
            return Vec::new();
        }
        let mut e = self.address.blur();
        e.extend(self.find.blur());
        self.focus = None;
        self.downloads.open(true);
        e
    }

    /// What was found of what the find bar holds.
    pub fn set_found(&mut self, found: Option<Found>) {
        self.find.set_found(found);
    }

    #[must_use]
    pub fn find(&self) -> &FindBar {
        &self.find
    }

    /// Whether a point is over a panel that is over the page.
    fn is_over_panel(&self, p: Point) -> bool {
        self.menu.as_ref().is_some_and(|m| m.panel().contains(p))
            || self.find.hit(p, self.page_rect()).is_some()
            || self.downloads.hit(p, self.page_rect()).is_some()
            || self.settings.hit(p).is_some()
            || self.places.hit(p, self.page_rect()).is_some()
            || self.picker.hit(p, self.page_rect()).is_some()
            || self.asking.hit(p, self.page_rect()).is_some()
            || self.saying.hit(p, self.page_rect()).is_some()
            || self.offers.hit(p, self.layout().field).is_some()
    }

    pub fn set_config(&mut self, config: PlatformConfig) {
        self.config = config;
    }

    // -- state out -------------------------------------------------------------

    pub fn config(&self) -> PlatformConfig {
        let radius = if self.full || self.maximised {
            0
        } else {
            self.config.window_radius
        };
        PlatformConfig {
            window_radius: radius,
            ..self.config
        }
    }

    /// The window is as large as the desktop lets it be, or no longer.
    pub fn set_maximised(&mut self, maximised: bool) {
        self.maximised = maximised;
    }

    /// The window covers the screen because the reader said so.
    pub fn is_full_screen(&self) -> bool {
        self.full
    }

    /// The tabs and the toolbar are away: nobody reaches for them.
    pub(crate) fn is_bare(&self) -> bool {
        self.full
            && !self.peeks
            && !self.address.is_editing()
            && self.focus.is_none()
            && self.menu.is_none()
    }

    /// How large the page is. On the whole screen that is all of it also while the tabs and
    /// the toolbar are here for a moment: the page makes way for them and stays as it is.
    pub fn window_size(&self) -> Size {
        self.size
    }

    pub fn page_size(&self) -> Size {
        if self.full {
            return self.size;
        }
        let page = self.page_rect();
        Size::new(page.w, page.h)
    }

    pub fn size(&self) -> Size {
        self.size
    }

    /// How large a logical pixel is on the screen. Layout stays logical; the
    /// painter multiplies.
    pub fn scale(&self) -> Scale {
        self.scale
    }

    pub fn set_scale(&mut self, scale: Scale) {
        self.scale = scale;
        self.frame = None;
    }

    /// The window is this large on a screen of this scale.
    pub fn fit(&mut self, scale: Scale, frame: Size) {
        self.scale = scale;
        self.frame = Some(frame);
    }

    /// Size of the frame to paint, in physical pixels.
    pub fn physical_size(&self) -> Size {
        let own = Size::new(self.size.w * self.scale, self.size.h * self.scale);
        let near = |a: i32, b: i32| (a - b).abs() <= 1 * self.scale;
        // One that is of another size belongs to a window that was resized since.
        self.frame
            .filter(|f| near(f.w, own.w) && near(f.h, own.h))
            .unwrap_or(own)
    }

    /// Where something is in the frame. What ends at the end of the window does so there.
    pub fn in_frame(&self, r: Rect) -> Rect {
        let (at, frame) = (self.scale.rect(r), self.physical_size());
        let end = |v: i32, whole: i32, end: i32, is: i32| if v == whole { is } else { end };
        let right = end(r.right(), self.size.w, at.right(), frame.w);
        let bottom = end(r.bottom(), self.size.h, at.bottom(), frame.h);
        Rect::new(at.x, at.y, right - at.x, bottom - at.y)
    }

    /// Keyboard focus resting on a chrome control (not the address field).
    pub fn focus_stop(&self) -> Option<Stop> {
        self.focus
    }

    /// Our window is frameless: the chrome supplies move and resize.
    pub fn frameless(&self) -> bool {
        self.config.controls != ControlsPlacement::None && self.config().window_radius > 0
    }

    pub fn tabs(&self) -> &TabStrip {
        &self.tabs
    }

    pub fn toolbar(&self) -> &Toolbar {
        &self.toolbar
    }

    pub fn address(&self) -> &AddressBar {
        &self.address
    }

    pub fn window_focused(&self) -> bool {
        self.window_focused
    }

    pub fn hover_control(&self) -> Option<usize> {
        self.hover_control
    }

    pub fn layout(&self) -> Layout {
        layout::compute(&LayoutInput {
            size: self.size,
            controls: self.config.controls,
            tab_count: self.tabs.tabs().len(),
            active: self.tabs.active_index(),
            isolated: self.address.is_isolated(),
            programs: self.programs.is_some(),
            scroll: self.tab_scroll,
            grips: self.frameless(),
            bare: self.is_bare(),
        })
    }

    /// Whether the pointer calls for the tabs and the toolbar: it is at the top of the
    /// screen, or still on them. One that is on its way there with something from the page
    /// is not told of here.
    fn peek(&mut self, p: PointerEvent) -> bool {
        if !self.full || p.kind != PointerKind::Move || self.capture != Capture::None {
            return false;
        }
        let end = if self.is_bare() { 0 } else { layout::CHROME_H };
        let was = std::mem::replace(&mut self.peeks, p.pos.y <= end);
        was != self.peeks
    }

    /// Bring the active tab into view, once per change of the active tab.
    fn reveal_active(&mut self) {
        let active = self.tabs.active_index();
        if active == self.revealed || self.is_bare() {
            return;
        }
        self.revealed = active;
        if let Some(i) = active {
            self.tab_scroll = self.layout().scroll_to_reveal(i);
        }
    }

    fn wheel(&mut self, w: WheelEvent) -> Outcome {
        let page = self.page_rect();
        if self.menu.is_none()
            && self.asking.hit(w.pos, page).is_none()
            && self.settings.hit(w.pos).is_some()
        {
            if w.dy != 0 {
                self.settings.wheel(w.dy > 0);
            }
            return consumed(Vec::new());
        }
        if self.menu.is_none() && self.picker.hit(w.pos, page).is_some() {
            if w.dy != 0 {
                self.picker.wheel(w.dy > 0, page);
            }
            return consumed(Vec::new());
        }
        if self.menu.is_none() && self.places.hit(w.pos, page).is_some() {
            if w.dy != 0 {
                self.places.wheel(w.dy > 0, page);
            }
            return consumed(Vec::new());
        }
        if self.menu.is_none() && self.downloads.hit(w.pos, page).is_some() {
            if w.dy != 0 {
                self.downloads.wheel(w.dy > 0, page);
            }
            return consumed(Vec::new());
        }
        if self.is_over_panel(w.pos) {
            return consumed(Vec::new());
        }
        let layout = self.layout();
        match layout.hit(w.pos) {
            Region::Page | Region::Outside => Outcome::default(),
            _ => {
                if w.pos.y < layout::STRIP_H {
                    let d = if w.dx != 0 { w.dx } else { w.dy };
                    self.tab_scroll = (layout.scroll + d).clamp(0, layout.scroll_max);
                }
                consumed(Vec::new())
            }
        }
    }

    /// The Tab-order stops that exist now.
    fn stops(&self) -> Vec<Stop> {
        let mut v = Vec::new();
        if self.tabs.active_index().is_some() {
            v.push(Stop::ActiveTab);
        }
        v.push(Stop::NewTab);
        if self.toolbar.enabled(crate::toolbar::ToolButton::Back) {
            v.push(Stop::Back);
        }
        if self.toolbar.enabled(crate::toolbar::ToolButton::Forward) {
            v.push(Stop::Forward);
        }
        v.extend([Stop::Reload, Stop::Field]);
        if self.programs.is_some() {
            v.push(Stop::Programs);
        }
        v.push(Stop::Overflow);
        v
    }

    /// Tab (or Shift+Tab) through the chrome. Past either end focus leaves the
    /// chrome and the key is the page's.
    fn traverse(&mut self, backwards: bool) -> Outcome {
        let stops = self.stops();
        let cur = if self.address.is_editing() {
            Some(Stop::Field)
        } else {
            self.focus
        };
        let mut e = Vec::new();
        if self.address.is_editing() {
            e.extend(self.address.blur());
        }
        let at = cur.and_then(|c| stops.iter().position(|s| *s == c));
        let next = match (at, backwards) {
            (Some(i), false) => stops.get(i + 1),
            (Some(i), true) => i.checked_sub(1).and_then(|j| stops.get(j)),
            (None, false) => stops.first(),
            (None, true) => stops.last(),
        }
        .copied();
        self.focus = None;
        match next {
            Some(Stop::Field) => e.extend(self.address.focus()),
            Some(s) => self.focus = Some(s),
            None => {}
        }
        e.push(Effect::Platform(PlatformEffect::Redraw));
        Outcome {
            consumed: next.is_some(),
            effects: e,
        }
    }

    fn activate_stop(&mut self, s: Stop) -> Vec<Effect> {
        use crate::toolbar::ToolButton as B;
        let layout = self.layout();
        match s {
            Stop::NewTab => vec![Effect::App(AppRequest::NewTab)],
            Stop::Back => self.toolbar.activate(B::Back, &layout),
            Stop::Forward => self.toolbar.activate(B::Forward, &layout),
            Stop::Reload => self.toolbar.activate(B::Reload, &layout),
            Stop::Overflow => self.toolbar.activate(B::Overflow, &layout),
            Stop::Programs => self.toolbar.activate(B::Programs, &layout),
            Stop::ActiveTab | Stop::Field => Vec::new(),
        }
    }

    /// Where the compositor may put the page surface.
    /// Say where a link leads, or nothing any more. Whether that is something else than before.
    pub fn set_leads(&mut self, to: Option<UrlDisplay>) -> bool {
        let to = to.filter(|t| !t.is_empty());
        std::mem::replace(&mut self.leads, to) != self.leads
    }

    #[must_use]
    pub fn leads(&self) -> Option<&UrlDisplay> {
        self.leads.as_ref()
    }

    /// Where that is said, at the most this wide: at the bottom of the page and to its left, or
    /// to its right when the pointer is there.
    #[must_use]
    pub fn leads_rect(&self, wide: i32) -> Rect {
        let page = self.page_rect();
        let wide = wide.min(LEADS_MOST).min(page.w - 2 * LEADS_MARGIN).max(0);
        let y = page.y + page.h - LEADS_MARGIN - LEADS_H;
        let left = Rect::new(page.x + LEADS_MARGIN, y, wide, LEADS_H);
        // With some room, so that nothing is under it that the reader is about to press.
        let near = Rect::new(page.x, y - LEADS_H, wide + 3 * LEADS_MARGIN, 3 * LEADS_H);
        match self.pointer {
            Some(at) if near.contains(at) => {
                let x = page.x + page.w - LEADS_MARGIN - wide;
                Rect { x, ..left }
            }
            _ => left,
        }
    }

    pub fn page_rect(&self) -> Rect {
        self.layout().page
    }

    /// Does the chrome hold keyboard focus (versus the page)?
    pub fn has_keyboard_focus(&self) -> bool {
        self.address.is_editing()
            || self.find.is_focused()
            || self.settings.is_focused()
            || self.places.is_focused()
            || self.picker.is_open()
            || self.asking.is_focused()
            || self.saying.is_focused()
            || self.downloads.is_focused()
            || self.menu.is_some()
    }

    // -- input -------------------------------------------------------------------

    pub fn event(&mut self, ev: Event, shaper: &dyn TextShaper) -> Outcome {
        let copied = matches!(ev, Event::Clipboard(_));
        let wrote = self.marks();
        let mut out = match ev {
            Event::Resize(size) => {
                self.size = size;
                self.menu = None;
                self.settings.close();
                self.places.close();
                consumed(Vec::new())
            }
            Event::WindowFocus(f) => {
                self.window_focused = f;
                if !f {
                    self.hover_control = None;
                    self.capture = Capture::None;
                }
                consumed(Vec::new())
            }
            Event::Key(k) => self.key(k, shaper),
            // Not what was typed here.
            Event::KeyUp(_)
                if self.address.is_editing()
                    || self.find.is_focused()
                    || self.saying.is_open()
                    || wrote =>
            {
                consumed(Vec::new())
            }
            Event::Used(id, how) if id.whose == 0 => self.used(id, &how, shaper),
            Event::Used(_, how) if how != Use::Show => self.leave_for_page(shaper),
            Event::KeyUp(_) | Event::Files(_) | Event::Listened | Event::Used(..) => {
                Outcome::default()
            }
            Event::Text(s) | Event::Clipboard(s) => {
                let goes_on = std::mem::take(&mut self.goes_on) && copied;
                if self.address.is_editing() {
                    self.address.insert_text(&s);
                    // Nothing was copied, or not a text.
                    let go = goes_on && !s.trim().is_empty();
                    consumed(if go {
                        self.address
                            .key(KeyEvent::new(Key::Enter), self.config.primary)
                    } else {
                        Vec::new()
                    })
                } else if self.find.is_focused() {
                    consumed(self.find.insert(&s))
                } else if self.saying.is_open() {
                    self.saying.insert(&s);
                    consumed(Vec::new())
                } else if let Some(form) = self.places.form_mut() {
                    form.insert(&s);
                    consumed(Vec::new())
                } else {
                    Outcome::default()
                }
            }
            Event::Preedit(p) => {
                if self.address.is_editing() {
                    self.address.set_preedit(p);
                    consumed(Vec::new())
                } else if self.find.is_focused() {
                    self.find.set_preedit(p);
                    consumed(Vec::new())
                } else if self.saying.is_open() {
                    self.saying.set_preedit(p);
                    consumed(Vec::new())
                } else if let Some(form) = self.places.form_mut() {
                    form.set_preedit(p);
                    consumed(Vec::new())
                } else {
                    Outcome::default()
                }
            }
            Event::Pointer(p) => {
                self.pointer = (p.kind != PointerKind::Leave).then_some(p.pos);
                let peeked = self.peek(p);
                let beside =
                    matches!(p.kind, PointerKind::Down(_)) && !self.page_rect().contains(p.pos);
                let left = if beside {
                    self.saying.blur()
                } else {
                    Vec::new()
                };
                let mut out = match self.panel_pointer(p, shaper) {
                    Some(out) => out,
                    None => self.pointer(p, shaper),
                };
                out.effects.splice(0..0, left);
                if peeked && !out.consumed {
                    out.effects.push(Effect::Platform(PlatformEffect::Redraw));
                }
                out
            }
            Event::Scale(dpi) => {
                self.set_scale(Scale::from_dpi(dpi));
                consumed(Vec::new())
            }
            Event::Wheel(w) => self.wheel(w),
        };
        self.reveal_active();
        out.effects.extend(self.look_for_offers());
        let writes = self.marks();
        let elsewhere = self.address.is_editing() || self.find.is_focused();
        if writes != wrote && (writes || !elsewhere && self.saying.edit().is_none()) {
            let ime = PlatformEffect::SetImeAllowed(writes);
            out.effects.push(Effect::Platform(ime));
        }
        if out.consumed {
            let writes = writes || self.saying.focus() == Some(SayingPart::Field);
            if self.address.is_editing() || self.find.is_focused() || writes {
                out.effects
                    .push(Effect::Platform(PlatformEffect::SetImeCursorArea(
                        self.caret_rect(shaper),
                    )));
            }
            out.effects.push(Effect::Platform(PlatformEffect::Redraw));
        }
        out
    }

    /// Is a bookmark's name or folder typed in?
    fn marks(&self) -> bool {
        self.places.form().is_some_and(|f| f.edit().is_some())
    }

    fn key(&mut self, k: KeyEvent, shaper: &dyn TextShaper) -> Outcome {
        self.goes_on = false;
        // F6 goes to a question first, and from there to the address field.
        if k.key == Key::F(6) && self.asking.is_open() && !self.asking.is_focused() {
            let mut e = self.address.blur();
            e.extend(self.find.blur());
            self.settings.blur();
            self.downloads.blur();
            self.menu = None;
            self.focus = None;
            e.extend(self.saying.blur());
            self.asking.take_focus();
            return consumed(e);
        }
        if let Some(cmd) = shortcuts::resolve(k, self.config.primary) {
            self.asking.blur();
            self.menu = None;
            let mut e = self.saying.blur();
            e.extend(self.run(cmd));
            return consumed(e);
        }
        if let Some(menu) = &mut self.menu {
            let hit = match k.key {
                Key::Escape | Key::Tab => {
                    self.menu = None;
                    return consumed(Vec::new());
                }
                Key::Up | Key::Down => {
                    menu.step(k.key == Key::Up);
                    MenuHit::Nothing
                }
                Key::Left | Key::Right => menu.take(Some(k.key == Key::Right)),
                Key::Enter | Key::Char(' ') => menu.take(None),
                _ => MenuHit::Nothing,
            };
            return consumed(self.take(hit));
        }
        if self.asking.is_focused() {
            return consumed(self.asking.key(k));
        }
        if self.saying.is_focused() {
            return consumed(self.saying.key(k, self.config.primary));
        }
        if self.settings.is_focused() {
            return consumed(self.settings.key(k));
        }
        if self.picker.is_open() {
            let page = self.page_rect();
            return consumed(self.picker.key(k, page));
        }
        if self.places.is_focused() {
            let page = self.page_rect();
            let primary = self.config.primary;
            return consumed(self.places.key(k, page, primary, shaper));
        }
        if self.downloads.is_focused() {
            let page = self.page_rect();
            return consumed(self.downloads.key(k, page));
        }
        if self.find.is_focused() {
            return consumed(self.find.key(k, self.config.primary));
        }
        if k.key == Key::Escape
            && !self.address.is_editing()
            && self.toolbar.is_loading()
            && k.mods == crate::input::Modifiers::NONE
        {
            return consumed(self.run(Command::Stop));
        }
        let plain = !k.mods.ctrl && !k.mods.alt && !k.mods.meta;
        if k.key == Key::Tab && plain && (self.address.is_editing() || self.focus.is_some()) {
            return self.traverse(k.mods.shift);
        }
        if self.address.is_editing() && k.wants_menu() {
            let field = self.layout().field;
            self.open_own_menu(Point {
                x: field.x + 12,
                y: field.y + field.h,
            });
            return consumed(Vec::new());
        }
        if self.address.is_editing() {
            if plain && !self.offers.list().is_empty() {
                match k.key {
                    Key::Up | Key::Down => {
                        self.offers.step(k.key == Key::Up);
                        return consumed(Vec::new());
                    }
                    Key::Enter => {
                        if let Some(url) = self.offers.chosen().map(str::to_string) {
                            return consumed(self.go_to_offer(url));
                        }
                    }
                    _ => {}
                }
            }
            return consumed(self.address.key(k, self.config.primary));
        }
        if let (Some(stop), true) = (self.focus, plain) {
            match k.key {
                Key::Escape => {
                    self.focus = None;
                    return consumed(Vec::new());
                }
                Key::Enter | Key::Char(' ') | Key::Down if stop == Stop::ActiveTab => {
                    let at = self.tabs.active_index();
                    let place = at.and_then(|i| self.layout().tabs.get(i).map(|t| t.rect));
                    if let (Some(i), Some(r)) = (at, place) {
                        let under = Point {
                            x: r.x,
                            y: r.bottom(),
                        };
                        self.open_tab_menu(i, under);
                    }
                    return consumed(Vec::new());
                }
                Key::Enter | Key::Char(' ') => return consumed(self.activate_stop(stop)),
                Key::Left if stop == Stop::ActiveTab => {
                    return consumed(self.tabs.select_relative(-1));
                }
                Key::Right if stop == Stop::ActiveTab => {
                    return consumed(self.tabs.select_relative(1));
                }
                _ => {}
            }
        }
        // Nobody else has it, and the page can take no keys now.
        if self.saying.is_open() {
            let mut e = self.saying.take_focus();
            e.extend(self.saying.key(k, self.config.primary));
            return consumed(e);
        }
        Outcome::default()
    }

    fn go_to_offer(&mut self, url: String) -> Vec<Effect> {
        let mut e = self.address.blur();
        self.offers.set(Vec::new());
        e.push(Effect::App(AppRequest::Navigate(url)));
        e
    }

    /// Run a command: the same path for a shortcut and (later) a menu item.
    pub fn run(&mut self, cmd: Command) -> Vec<Effect> {
        if !matches!(cmd, Command::Bookmarks | Command::History) {
            self.places.close();
        }
        if cmd != Command::Downloads {
            self.downloads.blur();
        }
        if cmd != Command::Settings {
            self.settings.close();
        }
        let layout = self.layout();
        let tool = |t: &Toolbar, b| t.activate(b, &layout);
        use crate::toolbar::ToolButton as B;
        match cmd {
            Command::FocusAddress => {
                self.focus = None;
                let mut e = self.find.blur();
                e.extend(self.address.focus());
                e
            }
            Command::NewTab => vec![Effect::App(AppRequest::NewTab)],
            Command::ReopenTab => vec![Effect::App(AppRequest::ReopenTab)],
            Command::NewWindow => vec![Effect::App(AppRequest::NewWindow)],
            Command::PrivateWindow => vec![Effect::App(AppRequest::PrivateWindow)],
            Command::Privacy => vec![Effect::App(AppRequest::Privacy)],
            Command::CloseTab => self.tabs.close_active(),
            Command::NextTab => self.tabs.select_relative(1),
            Command::PrevTab => self.tabs.select_relative(-1),
            Command::SelectTab(i) => self.tabs.select_nth(Some(i)),
            Command::LastTab => self.tabs.select_nth(None),
            Command::MoveTabLeft => self.tabs.move_active(-1),
            Command::MoveTabRight => self.tabs.move_active(1),
            Command::Back => tool(&self.toolbar, B::Back),
            Command::Forward => tool(&self.toolbar, B::Forward),
            Command::Reload => {
                // F5 while loading restarts; the button's stop is its click.
                if self.toolbar.is_loading() {
                    vec![Effect::App(AppRequest::Reload)]
                } else {
                    tool(&self.toolbar, B::Reload)
                }
            }
            Command::Stop => vec![Effect::App(AppRequest::Stop)],
            Command::Find => self.open_find(),
            Command::FindNext | Command::FindPrevious => {
                if self.find.is_open() {
                    let back = cmd == Command::FindPrevious;
                    vec![Effect::App(AppRequest::FindStep { back })]
                } else {
                    self.open_find()
                }
            }
            Command::ZoomIn => vec![Effect::App(AppRequest::Zoom(ZoomStep::In))],
            Command::ZoomOut => vec![Effect::App(AppRequest::Zoom(ZoomStep::Out))],
            Command::ZoomReset => vec![Effect::App(AppRequest::Zoom(ZoomStep::Reset))],
            Command::Downloads => self.toggle_downloads(),
            Command::Paper => vec![Effect::App(AppRequest::Paper)],
            Command::Bookmark => vec![Effect::App(AppRequest::ToggleBookmark)],
            Command::Here(what) => vec![Effect::App(AppRequest::Here(what))],
            Command::Own(what) => self.do_own(what),
            Command::Tab(tab, act) => vec![Effect::App(AppRequest::Tab { tab, act })],
            Command::Trackers => vec![Effect::App(AppRequest::ToggleTrackers)],
            Command::Bookmarks => self.toggle_places(PlacesTab::Bookmarks),
            Command::History => self.toggle_places(PlacesTab::History),
            Command::Settings => self.toggle_settings(),
            Command::FullScreen => {
                self.full = !self.full;
                (self.peeks, self.focus) = (false, None);
                let mut e = self.address.blur();
                let action = WindowAction::FullScreen(self.full);
                e.push(Effect::Platform(PlatformEffect::Window(action)));
                e
            }
        }
    }

    /// The menu of the field that is typed in, at a point of the window.
    fn open_own_menu(&mut self, p: Point) {
        use px_brand::ui;
        let edit = if self.address.is_editing() {
            Some(self.address.edit())
        } else if self.find.is_focused() {
            Some(self.find.edit())
        } else {
            let form = self.places.form().and_then(|f| f.edit());
            self.saying.edit().or(form)
        };
        let chosen = edit.is_some_and(|e| e.selection().is_some());
        let primary = self.config.primary;
        let row = |label: &str, what: OwnText, enabled: bool| MenuItem::Row {
            label: label.to_string(),
            keys: keys_of(Command::Own(what), primary),
            command: Command::Own(what),
            enabled,
        };
        let mut items = vec![
            row(ui::CUT, OwnText::Cut, chosen),
            row(ui::COPY, OwnText::Copy, chosen),
            row(ui::PASTE, OwnText::Paste, true),
        ];
        if self.address.is_editing() {
            items.push(row(ui::PASTE_AND_GO, OwnText::PasteAndGo, true));
        }
        items.push(row(ui::SELECT_ALL, OwnText::SelectAll, true));
        self.open_menu_at(items, p);
    }

    /// The menu of a tab, at a point of the window (ADR 120).
    fn open_tab_menu(&mut self, i: usize, p: Point) {
        use px_brand::ui;
        let all = self.tabs.tabs();
        let Some(id) = all.get(i).map(|t| t.id) else {
            return;
        };
        let (several, last) = (all.len() > 1, i + 1 == all.len());
        let active = self.tabs.active_index() == Some(i);
        let primary = self.config.primary;
        // The keys do it to the tab in front.
        let row = |label: &str, like: Option<Command>, act: TabAct, enabled: bool| MenuItem::Row {
            label: label.to_string(),
            keys: like
                .filter(|_| active)
                .map_or(String::new(), |c| keys_of(c, primary)),
            command: Command::Tab(id, act),
            enabled,
        };
        let items = vec![
            row(ui::RELOAD, Some(Command::Reload), TabAct::Reload, true),
            row(ui::DUPLICATE_TAB, None, TabAct::Duplicate, true),
            MenuItem::Gap,
            row(ui::CLOSE_TAB, Some(Command::CloseTab), TabAct::Close, true),
            row(ui::CLOSE_OTHER_TABS, None, TabAct::CloseOthers, several),
            row(ui::CLOSE_TABS_AFTER, None, TabAct::CloseAfter, !last),
            MenuItem::Gap,
            MenuItem::Row {
                label: ui::REOPEN_TAB.to_string(),
                keys: keys_of(Command::ReopenTab, primary),
                command: Command::ReopenTab,
                enabled: true,
            },
        ];
        self.open_menu_at(items, p);
    }

    /// The same as the keys do.
    fn do_own(&mut self, what: OwnText) -> Vec<Effect> {
        let primary = self.config.primary;
        let press = |key| {
            let on = |p| primary == p;
            let mods = Modifiers {
                ctrl: on(PrimaryModifier::Ctrl),
                meta: on(PrimaryModifier::Meta),
                ..Modifiers::NONE
            };
            KeyEvent::with(Key::Char(key), mods)
        };
        let key = press(what.letter());
        if self.address.is_editing() {
            self.goes_on = what == OwnText::PasteAndGo;
            if self.goes_on {
                self.address.key(press('a'), primary);
            }
            self.address.key(key, primary)
        } else if self.find.is_focused() {
            self.find.key(key, primary)
        } else if self.saying.is_open() {
            self.saying.key(key, primary)
        } else if let Some(form) = self.places.form_mut() {
            form.key(key, primary)
        } else {
            Vec::new()
        }
    }

    fn take(&mut self, hit: MenuHit) -> Vec<Effect> {
        match hit {
            MenuHit::Run(cmd) => {
                self.menu = None;
                self.run(cmd)
            }
            MenuHit::Step(cmd) => self.run(cmd),
            MenuHit::Nothing => Vec::new(),
        }
    }

    /// The pointer over the panels that are over the page, or `None` where the event is
    /// not for them.
    fn panel_pointer(&mut self, ev: PointerEvent, shaper: &dyn TextShaper) -> Option<Outcome> {
        let page = self.page_rect();
        if matches!(self.capture, Capture::Find | Capture::Panel) {
            match ev.kind {
                PointerKind::Move if self.capture == Capture::Find => {
                    let at = self.find_index_at(ev.pos.x, shaper);
                    self.find.drag(at);
                }
                PointerKind::Up(_) => self.capture = Capture::None,
                _ => {}
            }
            return Some(consumed(Vec::new()));
        }
        if self.capture != Capture::None {
            return None;
        }
        let on_menu = self
            .menu
            .as_ref()
            .is_some_and(|m| m.panel().contains(ev.pos));
        let on_question = self.asking.hit(ev.pos, page).filter(|_| !on_menu);
        let covered = on_menu || on_question.is_some();
        let on_saying = self.saying.hit(ev.pos, page).filter(|_| !covered);
        let covered = covered || on_saying.is_some();
        let on_settings = self.settings.hit(ev.pos).filter(|_| !covered);
        let covered = covered || on_settings.is_some();
        let field = self.layout().field;
        let on_offer = self.offers.hit(ev.pos, field).filter(|_| !covered);
        let covered = covered || on_offer.is_some();
        let on_picker = self.picker.hit(ev.pos, page).filter(|_| !covered);
        let covered = covered || on_picker.is_some();
        let on_places = self.places.hit(ev.pos, page).filter(|_| !covered);
        let covered = covered || on_places.is_some();
        let on_downloads = self.downloads.hit(ev.pos, page).filter(|_| !covered);
        let covered = covered || on_downloads.is_some();
        let on_find = self.find.hit(ev.pos, page).filter(|_| !covered);
        match ev.kind {
            PointerKind::Move => {
                if let Some(m) = &mut self.menu {
                    m.hover(ev.pos);
                }
                self.find.set_hover(on_find);
                self.asking.set_hover(on_question);
                self.saying.set_hover(on_saying);
                self.settings.set_hover(on_settings);
                self.downloads.set_hover(on_downloads);
                self.places.set_hover(on_places);
                self.picker.set_hover(on_picker);
                if let Some(at) = on_offer {
                    self.offers.mark(at);
                }
                if !covered && on_find.is_none() {
                    // An open menu still takes what moves beside it.
                    return self.menu.is_some().then(|| consumed(Vec::new()));
                }
                let shape = match on_find {
                    Some(FindPart::Field) => CursorShape::Text,
                    _ if on_saying == Some(SayingPart::Field) => CursorShape::Text,
                    _ if matches!(
                        on_places,
                        Some(PlacesPart::Mark(MarkPart::Name | MarkPart::Folder))
                    ) =>
                    {
                        CursorShape::Text
                    }
                    Some(FindPart::Previous | FindPart::Next | FindPart::Close) => {
                        CursorShape::Pointer
                    }
                    _ if matches!(on_offer, Some(Some(_)))
                        || on_places.is_some_and(|p| p != PlacesPart::Panel)
                        || on_picker.is_some_and(|p| p != PickerPart::Panel)
                        || on_question.is_some_and(|p| p != AskingPart::Panel)
                        || on_saying.is_some_and(|p| p != SayingPart::Panel) =>
                    {
                        CursorShape::Pointer
                    }
                    _ => match (on_settings, on_downloads) {
                        (
                            Some(
                                SettingPart::Close | SettingPart::Switch(_) | SettingPart::Copy(_),
                            ),
                            _,
                        )
                        | (_, Some(DownloadPart::Close | DownloadPart::Act(..))) => {
                            CursorShape::Pointer
                        }
                        _ => CursorShape::Default,
                    },
                };
                Some(consumed(self.set_cursor(shape)))
            }
            PointerKind::Leave => {
                self.find.set_hover(None);
                self.asking.set_hover(None);
                self.saying.set_hover(None);
                self.settings.set_hover(None);
                self.downloads.set_hover(None);
                self.places.set_hover(None);
                self.picker.set_hover(None);
                None
            }
            PointerKind::Down(button) => {
                if self.menu.is_some() {
                    self.capture = Capture::Panel;
                    let hit = match &self.menu {
                        Some(m) if on_menu && button == Button::Primary => m.hit(ev.pos),
                        _ => MenuHit::Nothing,
                    };
                    if !on_menu {
                        self.menu = None;
                    }
                    return Some(consumed(self.take(hit)));
                }
                if let Some(part) = on_question {
                    self.capture = Capture::Panel;
                    let mut e = Vec::new();
                    if button == Button::Primary {
                        e.extend(self.asking.press(part));
                    }
                    return Some(consumed(e));
                }
                self.asking.blur();
                // The page behind it does nothing until it has its answer.
                let behind = self.saying.is_open() && page.contains(ev.pos) && !covered;
                if on_saying.is_some() || behind && on_find.is_none() {
                    self.capture = Capture::Panel;
                    let mut e = self.address.blur();
                    e.extend(self.find.blur());
                    self.settings.close();
                    self.focus = None;
                    let part = on_saying.unwrap_or(SayingPart::Panel);
                    let menu = button == Button::Secondary && part == SayingPart::Field;
                    let was = self.saying.focus() == Some(SayingPart::Field);
                    if button == Button::Primary || menu && !was {
                        let at = self.saying_index_at(ev.pos.x, shaper);
                        e.extend(self.saying.press(part, at, ev.mods.shift));
                    }
                    if menu {
                        self.open_own_menu(ev.pos);
                    }
                    return Some(consumed(e));
                }
                if let Some(part) = on_settings {
                    self.capture = Capture::Panel;
                    let mut e = self.address.blur();
                    self.downloads.blur();
                    self.focus = None;
                    if button == Button::Primary {
                        e.extend(self.settings.press(part));
                    }
                    return Some(consumed(e));
                }
                // A press beside it puts it away, and is a press on what is there.
                self.settings.close();
                if let Some(at) = on_offer {
                    self.capture = Capture::Panel;
                    self.offers.mark(at);
                    let url = self.offers.chosen().map(str::to_string);
                    let e = match url.filter(|_| button == Button::Primary) {
                        Some(url) => self.go_to_offer(url),
                        None => Vec::new(),
                    };
                    return Some(consumed(e));
                }
                if let Some(part) = on_picker {
                    self.capture = Capture::Panel;
                    let mut e = Vec::new();
                    if button == Button::Primary {
                        e.extend(self.picker.press(part));
                    }
                    return Some(consumed(e));
                }
                if let Some(part) = on_places {
                    self.capture = Capture::Panel;
                    let mut e = self.address.blur();
                    self.downloads.blur();
                    self.focus = None;
                    let field = match part {
                        PlacesPart::Mark(p @ (MarkPart::Name | MarkPart::Folder)) => Some(p),
                        _ => None,
                    };
                    let menu = button == Button::Secondary && field.is_some();
                    let was = self.places.focus() == Some(part);
                    match (part, field) {
                        (_, Some(field)) if button == Button::Primary || menu && !was => {
                            let at = self.mark_index_at(field, ev.pos.x, shaper);
                            e.extend(self.places.press_in_form(field, at, ev.mods.shift));
                        }
                        _ if button != Button::Primary => {}
                        (PlacesPart::Change(i), _) => self.places.change(i, shaper),
                        _ => e.extend(self.places.press(part)),
                    }
                    if menu {
                        self.open_own_menu(ev.pos);
                    }
                    return Some(consumed(e));
                }
                self.places.close();
                if let Some(part) = on_downloads {
                    self.capture = Capture::Panel;
                    let mut e = self.address.blur();
                    e.extend(self.find.blur());
                    self.focus = None;
                    if button == Button::Primary {
                        e.extend(self.downloads.press(part));
                    }
                    return Some(consumed(e));
                }
                self.downloads.blur();
                if self.downloads.is_over() && page.contains(ev.pos) && on_find.is_none() {
                    self.downloads.close();
                }
                let Some(part) = on_find else {
                    let effects = self.find.blur();
                    // The press goes on to whatever it is on.
                    let mut out = self.pointer(ev, shaper);
                    out.effects.splice(0..0, effects);
                    return Some(out);
                };
                self.capture = Capture::Panel;
                let menu = button == Button::Secondary && part == FindPart::Field;
                if button != Button::Primary && !menu {
                    return Some(consumed(Vec::new()));
                }
                let mut e = self.address.blur();
                self.focus = None;
                let was = self.find.is_focused();
                if menu && was {
                    self.open_own_menu(ev.pos);
                    return Some(consumed(e));
                }
                let at = self.find_index_at(ev.pos.x, shaper);
                e.extend(self.find.press(part, at, ev.mods.shift));
                if part == FindPart::Field && was {
                    self.capture = Capture::Find;
                }
                if menu {
                    self.open_own_menu(ev.pos);
                }
                Some(consumed(e))
            }
            PointerKind::Up(_) => None,
        }
    }

    /// Byte index in the answer to a page nearest to window x.
    fn saying_index_at(&self, x: i32, shaper: &dyn TextShaper) -> usize {
        let Some(edit) = self.saying.seen() else {
            return 0;
        };
        let shaped = shaper.shape(edit.text(), layout::TEXT_CHROME * self.scale);
        let rel = x - self.saying.layout(self.page_rect()).field.x - 10;
        let at = shaped.boundary_at(edit.text(), rel.saturating_mul(AU_PER_PX * self.scale));
        self.saying.place_in(at)
    }

    /// Byte index in a field of the form for a bookmark nearest to window x.
    fn mark_index_at(&self, field: MarkPart, x: i32, shaper: &dyn TextShaper) -> usize {
        let Some(edit) = self.places.form().and_then(|f| f.field(field)) else {
            return 0;
        };
        let Some(l) = self.places.layout(self.page_rect()).form else {
            return 0;
        };
        let shaped = shaper.shape(edit.text(), layout::TEXT_CHROME * self.scale);
        let rel = x - l.name.x - 10;
        shaped.boundary_at(edit.text(), rel.saturating_mul(AU_PER_PX * self.scale))
    }

    /// Byte index in the find bar's text nearest to window x.
    fn find_index_at(&self, x: i32, shaper: &dyn TextShaper) -> usize {
        let text = self.find.edit().text();
        let shaped = shaper.shape(text, layout::TEXT_CHROME * self.scale);
        let rel = x - self.find.layout(self.page_rect()).field.x;
        shaped.boundary_at(text, rel.saturating_mul(AU_PER_PX * self.scale))
    }

    fn pointer(&mut self, ev: PointerEvent, shaper: &dyn TextShaper) -> Outcome {
        let layout = self.layout();
        let region = layout.hit(ev.pos);
        let in_chrome = !matches!(region, Region::Page | Region::Outside);
        match ev.kind {
            PointerKind::Leave => {
                self.hover_control = None;
                let mut e = self.tabs.pointer(&ev, &layout);
                e.extend(self.toolbar.pointer(&ev, &layout));
                e.extend(self.set_cursor(CursorShape::Default));
                consumed(e)
            }
            PointerKind::Move => {
                let mut e = Vec::new();
                match self.capture {
                    Capture::Field => {
                        let idx = self.index_at(ev.pos.x, &layout, shaper);
                        self.address.place_caret(idx, true);
                    }
                    Capture::Strip => e.extend(self.tabs.pointer(&ev, &layout)),
                    Capture::Toolbar => e.extend(self.toolbar.pointer(&ev, &layout)),
                    Capture::Control(_) | Capture::Find | Capture::Panel => {}
                    Capture::None => {
                        e.extend(self.tabs.pointer(&ev, &layout));
                        e.extend(self.toolbar.pointer(&ev, &layout));
                        self.hover_control = match region {
                            Region::Control(i) => Some(i),
                            _ => None,
                        };
                    }
                }
                let shape = match region {
                    Region::Field => CursorShape::Text,
                    Region::Tab(_)
                    | Region::Close(_)
                    | Region::NewTab
                    | Region::Back
                    | Region::Forward
                    | Region::Reload
                    | Region::Overflow
                    | Region::Programs
                    | Region::Control(_) => CursorShape::Pointer,
                    Region::Edge(e) => CursorShape::Resize(e),
                    _ => CursorShape::Default,
                };
                e.extend(self.set_cursor(if self.capture == Capture::Field {
                    CursorShape::Text
                } else {
                    shape
                }));
                Outcome {
                    consumed: in_chrome || self.capture != Capture::None,
                    effects: e,
                }
            }
            PointerKind::Down(button) => {
                let mut e = Vec::new();
                // A press anywhere but the field ends editing; a press on the
                // page is then the page's.
                if self.address.is_editing() && region != Region::Field {
                    e.extend(self.address.blur());
                }
                if !in_chrome {
                    return Outcome {
                        consumed: false,
                        effects: e,
                    };
                }
                self.capture = Capture::None;
                self.focus = None;
                match region {
                    Region::Edge(edge) if button == Button::Primary => {
                        e.push(Effect::Platform(PlatformEffect::BeginResize(edge)));
                    }
                    Region::Bar
                        if button == Button::Primary
                            && self.config.controls != ControlsPlacement::None
                            && !self.full =>
                    {
                        e.push(Effect::Platform(PlatformEffect::BeginMove));
                    }
                    Region::Field if button == Button::Primary => {
                        if self.address.is_editing() {
                            let idx = self.index_at(ev.pos.x, &layout, shaper);
                            self.address.place_caret(idx, ev.mods.shift);
                            self.capture = Capture::Field;
                        } else {
                            e.extend(self.address.focus());
                        }
                    }
                    Region::Field if button == Button::Secondary => {
                        if !self.address.is_editing() {
                            e.extend(self.address.focus());
                        }
                        self.open_own_menu(ev.pos);
                    }
                    Region::Tab(i) | Region::Close(i) if button == Button::Secondary => {
                        self.open_tab_menu(i, ev.pos);
                    }
                    Region::Tab(_) | Region::Close(_) | Region::NewTab => {
                        self.capture = Capture::Strip;
                        e.extend(self.tabs.pointer(&ev, &layout));
                    }
                    Region::Back
                    | Region::Forward
                    | Region::Reload
                    | Region::Overflow
                    | Region::Programs => {
                        self.capture = Capture::Toolbar;
                        e.extend(self.toolbar.pointer(&ev, &layout));
                    }
                    Region::Control(i) if button == Button::Primary => {
                        self.capture = Capture::Control(i);
                    }
                    _ => {}
                }
                consumed(e)
            }
            PointerKind::Up(button) => {
                let capture = std::mem::replace(&mut self.capture, Capture::None);
                let mut e = Vec::new();
                match capture {
                    Capture::Strip => e.extend(self.tabs.pointer(&ev, &layout)),
                    Capture::Toolbar => e.extend(self.toolbar.pointer(&ev, &layout)),
                    Capture::Control(i) => {
                        if button == Button::Primary && region == Region::Control(i) {
                            let action = match i {
                                0 => WindowAction::Close,
                                1 => WindowAction::Minimize,
                                _ => WindowAction::Maximize,
                            };
                            if self.full && action == WindowAction::Maximize {
                                e.extend(self.run(Command::FullScreen));
                            } else {
                                e.push(Effect::Platform(PlatformEffect::Window(action)));
                            }
                        }
                    }
                    Capture::Field | Capture::Find | Capture::Panel | Capture::None => {}
                }
                Outcome {
                    consumed: in_chrome || capture != Capture::None,
                    effects: e,
                }
            }
        }
    }

    fn set_cursor(&mut self, shape: CursorShape) -> Vec<Effect> {
        if shape == self.cursor {
            return Vec::new();
        }
        self.cursor = shape;
        vec![Effect::Platform(PlatformEffect::SetCursor(shape))]
    }

    /// Byte index in the address text nearest to window x.
    fn index_at(&self, x: i32, layout: &Layout, shaper: &dyn TextShaper) -> usize {
        let text = self.address.text();
        let shaped = shaper.shape(text, layout::TEXT_ADDRESS * self.scale);
        let rel = (x - layout.text_x).saturating_mul(AU_PER_PX * self.scale);
        shaped.boundary_at(text, rel)
    }

    /// The caret as a rectangle, for IME candidate windows.
    pub fn caret_rect(&self, shaper: &dyn TextShaper) -> Rect {
        let layout = self.layout();
        if self.find.is_focused() {
            let (visible, caret) = self.find.edit().visible_text();
            let shaped = shaper.shape(&visible, layout::TEXT_CHROME * self.scale);
            let f = self.find.layout(layout.page).field;
            let x = f.x + shaped.x_at(caret) / (AU_PER_PX * self.scale);
            return Rect::new(x.min(f.right()), f.y + 10, 1, f.h - 20);
        }
        if self.saying.focus() == Some(SayingPart::Field)
            && let Some(edit) = self.saying.seen()
        {
            let (visible, caret) = edit.visible_text();
            let shaped = shaper.shape(&visible, layout::TEXT_CHROME * self.scale);
            let f = self.saying.layout(layout.page).field;
            let x = f.x + 10 + shaped.x_at(caret) / (AU_PER_PX * self.scale);
            return Rect::new(x.min(f.right()), f.y + 7, 1, f.h - 14);
        }
        let form = self.places.typing(layout.page);
        if let Some((edit, f)) = form.filter(|_| !self.address.is_editing()) {
            let (visible, caret) = edit.visible_text();
            let shaped = shaper.shape(&visible, layout::TEXT_CHROME * self.scale);
            let x = f.x + 10 + shaped.x_at(caret) / (AU_PER_PX * self.scale);
            return Rect::new(x.min(f.right()), f.y + 7, 1, f.h - 14);
        }
        let (visible, caret) = self.address.visible_text();
        let shaped = shaper.shape(&visible, layout::TEXT_ADDRESS * self.scale);
        let x = layout.text_x + shaped.x_at(caret) / (AU_PER_PX * self.scale);
        Rect::new(x, layout.field.y + 6, 1, layout.field.h - 12)
    }

    /// For the platform: should a pointer at `p` be offered to the page?
    pub fn is_page_point(&self, p: Point) -> bool {
        self.layout().hit(p) == Region::Page && !self.is_over_panel(p)
    }
}

fn consumed(effects: Vec<Effect>) -> Outcome {
    Outcome {
        consumed: true,
        effects,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Modifiers;
    use crate::text::testing::Mono;

    fn chrome() -> Chrome {
        let mut c = Chrome::new(PlatformConfig::desktop(), Size::new(920, 568));
        c.set_tabs(
            vec![
                Tab::new(TabId(1), "One", false),
                Tab::new(TabId(2), "Two", false),
            ],
            Some(TabId(1)),
        );
        c.set_url(UrlDisplay::from_parts("https://", "", "example.com", "/a"));
        c.set_isolated(true);
        c
    }

    fn ctrl(key: Key) -> Event {
        Event::Key(KeyEvent::with(
            key,
            Modifiers {
                ctrl: true,
                ..Modifiers::NONE
            },
        ))
    }

    fn ptr(x: i32, y: i32, kind: PointerKind) -> Event {
        Event::Pointer(PointerEvent::new(x, y, kind))
    }

    fn click(c: &mut Chrome, p: Point) -> Vec<Effect> {
        let m = Mono;
        let mut e = c
            .event(ptr(p.x, p.y, PointerKind::Down(Button::Primary)), &m)
            .effects;
        e.extend(
            c.event(ptr(p.x, p.y, PointerKind::Up(Button::Primary)), &m)
                .effects,
        );
        e
    }

    fn apps(e: &[Effect]) -> Vec<AppRequest> {
        e.iter()
            .filter_map(|e| match e {
                Effect::App(a) => Some(a.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn where_a_link_leads_gets_out_of_the_way_of_the_pointer() {
        let mut c = Chrome::new(PlatformConfig::desktop(), Size::new(920, 568));
        let page = c.page_rect();
        let left = c.leads_rect(200);
        assert_eq!((left.x, left.w), (page.x + 10, 200));
        assert!(left.bottom() < page.bottom());
        assert_eq!(c.leads_rect(5000).w, 620, "no more than a line");
        let mut to = |x, y| {
            let kind = PointerKind::Move;
            c.event(Event::Pointer(PointerEvent::new(x, y, kind)), &Mono);
            c.leads_rect(200)
        };
        assert_eq!(to(500, 300), left);
        let right = to(left.x + 5, left.y + 5);
        assert_eq!(right.right(), page.right() - 10);
        assert_eq!(to(left.x + 5, left.y - 60), left);
        // Something is said once.
        let shown = UrlDisplay::from_parts("https://", "", "a.test", "/");
        assert!(c.set_leads(Some(shown.clone())));
        assert!(!c.set_leads(Some(shown)));
        assert!(c.set_leads(None));
        assert!(!c.set_leads(Some(UrlDisplay::default())), "nothing to say");
    }

    #[test]
    fn keys_belong_to_the_page_until_the_address_is_focused() {
        let mut c = chrome();
        let m = Mono;
        let o = c.event(Event::Key(KeyEvent::new(Key::Char('x'))), &m);
        assert!(!o.consumed && o.effects.is_empty());
        let o = c.event(Event::Text("x".into()), &m);
        assert!(!o.consumed);
        let o = c.event(ctrl(Key::Char('l')), &m);
        assert!(o.consumed && c.address().is_editing() && c.has_keyboard_focus());
        let o = c.event(Event::Text("hi".into()), &m);
        assert!(o.consumed);
        assert_eq!(c.address().text(), "hi");
        // While editing, keys never leak to the page.
        let o = c.event(Event::Key(KeyEvent::new(Key::Char('q'))), &m);
        assert!(o.consumed);
    }

    #[test]
    fn a_bookmark_is_named_and_put_in_a_folder() {
        let (mut c, m) = (chrome(), Mono);
        let place = |url: &str, title: &str, folder: &str| Place {
            url: url.into(),
            title: title.into(),
            folder: folder.into(),
        };
        let view = PlacesView {
            tab: PlacesTab::Bookmarks,
            list: vec![
                place("https://a.example/", "", ""),
                place("https://b.example/", "Bread", "Kitchen"),
            ],
            ..PlacesView::default()
        };
        c.set_places(view.clone(), &m);
        let press = |c: &mut Chrome, r: Rect| {
            let p = r.center();
            let down = PointerKind::Down(Button::Primary);
            let e = c.event(Event::Pointer(PointerEvent::new(p.x, p.y, down)), &m);
            let up = PointerKind::Up(Button::Primary);
            c.event(Event::Pointer(PointerEvent::new(p.x, p.y, up)), &m);
            e.effects
        };
        let key = |c: &mut Chrome, k| c.event(Event::Key(KeyEvent::new(k)), &m).effects;
        let named = |title: &str, folder: &str| {
            vec![AppRequest::NameBookmark {
                url: "https://a.example/".into(),
                title: title.into(),
                folder: folder.into(),
            }]
        };
        let ime = |on| Effect::Platform(PlatformEffect::SetImeAllowed(on));
        let page = c.page_rect();
        let row = c.places().layout(page).rows[0].change;
        assert!(press(&mut c, row).contains(&ime(true)));
        assert!(c.has_keyboard_focus());
        // What it goes by is there to be typed over, and is no name if it is left.
        c.event(Event::Text("Apples".into()), &m);
        let form = c.places().layout(page).form.unwrap();
        assert!(
            c.caret_rect(&m).x > form.name.x + 10 && form.name.contains(c.caret_rect(&m).center())
        );
        press(&mut c, form.known[0].0);
        assert_eq!(c.places().typing(page).unwrap().0.text(), "Kitchen");
        let e = press(&mut c, form.save);
        assert!(e.contains(&ime(false)));
        assert_eq!(apps(&e), named("Apples", "Kitchen"));
        // The keyboard is where it was when the list is back.
        c.set_places(view.clone(), &m);
        assert_eq!(c.places().focus(), Some(PlacesPart::Go(0)));
        key(&mut c, Key::F(2));
        key(&mut c, Key::Tab);
        c.event(Event::Text("kitchen".into()), &m);
        assert_eq!(apps(&key(&mut c, Key::Enter)), named("", "Kitchen"));
        // And nothing is changed on the way out.
        c.set_places(view, &m);
        key(&mut c, Key::Down);
        key(&mut c, Key::F(2));
        assert_eq!(c.places().typing(page).unwrap().0.text(), "Bread");
        c.event(Event::Text("Cake".into()), &m);
        assert_eq!(key(&mut c, Key::Escape).first(), Some(&ime(false)));
        assert!(c.places().is_open() && c.places().form().is_none());
        assert_eq!(c.places().focus(), Some(PlacesPart::Go(1)));
    }

    #[test]
    fn typing_and_enter_navigates() {
        let mut c = chrome();
        let m = Mono;
        c.event(ctrl(Key::Char('l')), &m);
        c.event(Event::Text("rust lang".into()), &m);
        let o = c.event(Event::Key(KeyEvent::new(Key::Enter)), &m);
        assert_eq!(
            apps(&o.effects),
            vec![AppRequest::Navigate("rust lang".into())]
        );
        assert!(!c.address().is_editing());
        assert!(
            o.effects
                .contains(&Effect::Platform(PlatformEffect::Redraw))
        );
    }

    #[test]
    fn shortcuts_work_while_typing_and_ignore_a_dead_back_button() {
        let mut c = chrome();
        let m = Mono;
        c.event(ctrl(Key::Char('l')), &m);
        let o = c.event(ctrl(Key::Char('t')), &m);
        assert_eq!(apps(&o.effects), vec![AppRequest::NewTab]);
        let alt_left = Event::Key(KeyEvent::with(
            Key::Left,
            Modifiers {
                alt: true,
                ..Modifiers::NONE
            },
        ));
        assert!(apps(&c.event(alt_left.clone(), &m).effects).is_empty());
        c.set_nav_state(true, false, false);
        assert_eq!(apps(&c.event(alt_left, &m).effects), vec![AppRequest::Back]);
        let o = c.event(ctrl(Key::Tab), &m);
        assert_eq!(apps(&o.effects), vec![AppRequest::ActivateTab(TabId(2))]);
    }

    #[test]
    fn escape_stops_a_load_only_when_not_editing() {
        let mut c = chrome();
        let m = Mono;
        let esc = Event::Key(KeyEvent::new(Key::Escape));
        assert!(!c.event(esc.clone(), &m).consumed, "idle: the page's");
        c.set_nav_state(false, false, true);
        assert_eq!(
            apps(&c.event(esc.clone(), &m).effects),
            vec![AppRequest::Stop]
        );
        c.event(ctrl(Key::Char('l')), &m);
        assert!(
            apps(&c.event(esc, &m).effects).is_empty(),
            "leaves the field instead"
        );
        assert!(!c.address().is_editing());
    }

    #[test]
    fn clicks_in_the_page_are_the_pages_and_blur_the_field() {
        let mut c = chrome();
        let m = Mono;
        c.event(ctrl(Key::Char('l')), &m);
        let o = c.event(ptr(400, 300, PointerKind::Down(Button::Primary)), &m);
        assert!(!o.consumed, "the page gets the click");
        assert!(!c.address().is_editing(), "but the field let go first");
        assert!(
            o.effects
                .contains(&Effect::Platform(PlatformEffect::SetImeAllowed(false)))
        );
        assert!(c.is_page_point(Point { x: 400, y: 300 }));
        assert!(!c.is_page_point(Point { x: 400, y: 50 }));
    }

    #[test]
    fn first_click_in_the_field_selects_all_the_next_places_the_caret() {
        let mut c = chrome();
        let m = Mono;
        let l = c.layout();
        let f = l.field.center();
        c.event(ptr(f.x, f.y, PointerKind::Down(Button::Primary)), &m);
        assert!(c.address().is_editing());
        assert!(c.address().selection().is_some());
        c.event(ptr(f.x, f.y, PointerKind::Up(Button::Primary)), &m);
        // Second press: Mono is 8.4 px/char at 14 px; click at the 3rd boundary.
        let x = l.text_x + 25;
        c.event(ptr(x, f.y, PointerKind::Down(Button::Primary)), &m);
        assert_eq!(c.address().selection(), None);
        assert_eq!(c.address().cursor(), 3);
        // Drag to select to the right.
        c.event(ptr(x + 17, f.y, PointerKind::Move), &m);
        assert_eq!(c.address().selection(), Some((3, 5)));
        c.event(ptr(x + 17, f.y, PointerKind::Up(Button::Primary)), &m);
        // A move after release no longer extends.
        c.event(ptr(x + 60, f.y, PointerKind::Move), &m);
        assert_eq!(c.address().selection(), Some((3, 5)));
    }

    #[test]
    fn tab_and_toolbar_clicks_flow_through_to_requests() {
        let mut c = chrome();
        c.set_nav_state(true, false, false);
        let l = c.layout();
        assert_eq!(
            apps(&click(&mut c, l.tabs[1].rect.center())),
            vec![AppRequest::ActivateTab(TabId(2))]
        );
        let l = c.layout();
        assert_eq!(
            apps(&click(&mut c, l.back.center())),
            vec![AppRequest::Back]
        );
        assert_eq!(
            apps(&click(&mut c, l.new_tab.center())),
            vec![AppRequest::NewTab]
        );
        let close = l.tabs[1].close.center();
        assert_eq!(
            apps(&click(&mut c, close)),
            vec![AppRequest::CloseTab(TabId(2))]
        );
    }

    #[test]
    fn window_controls_emit_platform_actions() {
        let mut c = chrome();
        let l = c.layout();
        let e = click(&mut c, l.controls[0].center());
        assert!(e.contains(&Effect::Platform(PlatformEffect::Window(
            WindowAction::Close
        ))));
        let e = click(&mut c, l.controls[2].center());
        assert!(e.contains(&Effect::Platform(PlatformEffect::Window(
            WindowAction::Maximize
        ))));
    }

    #[test]
    fn cursor_changes_are_reported_once() {
        let mut c = chrome();
        let m = Mono;
        let f = c.layout().field.center();
        let o = c.event(ptr(f.x, f.y, PointerKind::Move), &m);
        assert!(
            o.effects
                .contains(&Effect::Platform(PlatformEffect::SetCursor(
                    CursorShape::Text
                )))
        );
        let o = c.event(ptr(f.x + 1, f.y, PointerKind::Move), &m);
        assert!(
            !o.effects
                .iter()
                .any(|e| matches!(e, Effect::Platform(PlatformEffect::SetCursor(_))))
        );
    }

    #[test]
    fn resize_relayouts_and_a_move_over_the_page_is_not_consumed() {
        let mut c = chrome();
        let m = Mono;
        c.event(Event::Resize(Size::new(640, 400)), &m);
        assert_eq!(c.layout().page, Rect::new(0, 92, 640, 308));
        assert!(!c.event(ptr(300, 200, PointerKind::Move), &m).consumed);
    }

    #[test]
    fn ime_area_follows_the_caret_while_editing() {
        let mut c = chrome();
        let m = Mono;
        let o = c.event(ctrl(Key::Char('l')), &m);
        assert!(
            o.effects
                .iter()
                .any(|e| matches!(e, Effect::Platform(PlatformEffect::SetImeCursorArea(_))))
        );
        c.event(Event::Text("abcd".into()), &m);
        let r = c.caret_rect(&m);
        assert_eq!(r.x, c.layout().text_x + 33); // 4 x 8.4 px
        assert!(r.h > 0);
    }

    #[test]
    fn the_button_for_programs_is_there_while_they_may_and_goes_to_the_settings() {
        let mut c = chrome();
        let m = Mono;
        let before = c.layout();
        assert!(before.programs.is_empty());
        for one in [false, true] {
            c.set_programs(Some(one));
            let l = c.layout();
            assert!(l.field.right() < l.programs.x && l.programs.right() < l.overflow.x);
            let p = l.programs.center();
            c.event(ptr(p.x, p.y, PointerKind::Down(Button::Primary)), &m);
            let o = c.event(ptr(p.x, p.y, PointerKind::Up(Button::Primary)), &m);
            let asks = Effect::App(AppRequest::OpenSettings);
            assert!(o.effects.contains(&asks), "{:?}", o.effects);
        }
        c.set_programs(None);
        assert_eq!(c.layout(), before);
    }

    #[test]
    fn a_question_takes_neither_keys_nor_presses_that_are_not_for_it() {
        let mut c = chrome();
        let m = Mono;
        let q = Question {
            ask: "May it?".into(),
            no: "No".into(),
            yes: "Yes".into(),
            ..Question::default()
        };
        c.set_question(Some(q), &m);
        c.settle_question();
        // What is typed is the page's, and so is a press beside it.
        assert!(!c.event(key(Key::Enter), &m).consumed);
        assert!(!c.has_keyboard_focus());
        let page = c.page_rect();
        let beside = ptr(
            page.x + 20,
            page.bottom() - 20,
            PointerKind::Down(Button::Primary),
        );
        assert!(!c.event(beside, &m).consumed);
        assert!(c.asking().is_open());
        // F6 goes to it, and from there to the address field.
        c.event(key(Key::F(6)), &m);
        assert!(c.asking().is_focused() && c.has_keyboard_focus());
        c.event(key(Key::F(6)), &m);
        assert!(c.address().is_editing() && !c.asking().is_focused());
        let yes = c.asking().layout(page).yes.center();
        let o = c.event(ptr(yes.x, yes.y, PointerKind::Down(Button::Primary)), &m);
        assert!(o.effects.contains(&Effect::App(AppRequest::Answer(true))));
        assert!(!c.asking().is_open());
    }

    #[test]
    fn window_focus_loss_cancels_a_press() {
        let mut c = chrome();
        let m = Mono;
        let l = c.layout();
        let p = l.controls[0].center();
        c.event(ptr(p.x, p.y, PointerKind::Down(Button::Primary)), &m);
        c.event(Event::WindowFocus(false), &m);
        let o = c.event(ptr(p.x, p.y, PointerKind::Up(Button::Primary)), &m);
        assert!(
            !o.effects
                .iter()
                .any(|e| matches!(e, Effect::Platform(PlatformEffect::Window(_))))
        );
    }
    fn key(k: Key) -> Event {
        Event::Key(KeyEvent::new(k))
    }

    fn shift_tab() -> Event {
        Event::Key(KeyEvent::with(
            Key::Tab,
            Modifiers {
                shift: true,
                ..Modifiers::NONE
            },
        ))
    }

    fn platform(e: &[Effect]) -> Vec<PlatformEffect> {
        e.iter()
            .filter_map(|e| match e {
                Effect::Platform(p) => Some(p.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn tab_walks_the_chrome_in_order_and_leaves_at_the_ends() {
        let mut c = chrome();
        let m = Mono;
        // Not in the chrome yet: Tab is the page's.
        assert!(!c.event(key(Key::Tab), &m).consumed);
        // F6 puts focus in the address field; Tab goes on to the menu button.
        c.event(key(Key::F(6)), &m);
        assert!(c.address().is_editing());
        c.event(key(Key::Tab), &m);
        assert!(!c.address().is_editing());
        assert_eq!(c.focus_stop(), Some(Stop::Overflow));
        // Enter presses the focused button.
        let o = c.event(key(Key::Enter), &m);
        assert!(matches!(
            apps(&o.effects).as_slice(),
            [AppRequest::OpenMenu(_)]
        ));
        // Past the last stop focus leaves; the page has the key.
        let o = c.event(key(Key::Tab), &m);
        assert!(!o.consumed && c.focus_stop().is_none());
        // Backwards from the field walks to the first stop, then leaves.
        let mut seen = Vec::new();
        c.event(key(Key::F(6)), &m);
        loop {
            let stop = if c.address().is_editing() {
                Stop::Field
            } else {
                match c.focus_stop() {
                    Some(s) => s,
                    None => break,
                }
            };
            seen.push(stop);
            c.event(shift_tab(), &m);
        }
        // Back and forward are disabled in this fixture, so they are no stops.
        assert_eq!(
            seen,
            vec![Stop::Field, Stop::Reload, Stop::NewTab, Stop::ActiveTab]
        );
    }

    #[test]
    fn disabled_buttons_are_skipped_and_enabled_ones_are_stops() {
        let mut c = chrome();
        c.set_nav_state(true, false, false);
        let m = Mono;
        c.event(key(Key::F(6)), &m);
        c.event(shift_tab(), &m);
        assert_eq!(c.focus_stop(), Some(Stop::Reload));
        c.event(shift_tab(), &m);
        assert_eq!(c.focus_stop(), Some(Stop::Back));
        let o = c.event(key(Key::Char(' ')), &m);
        assert_eq!(apps(&o.effects), vec![AppRequest::Back]);
    }

    #[test]
    fn escape_drops_chrome_focus_and_a_click_does_too() {
        let mut c = chrome();
        let m = Mono;
        c.event(key(Key::F(6)), &m);
        c.event(key(Key::Tab), &m);
        assert!(c.focus_stop().is_some());
        c.event(key(Key::Escape), &m);
        assert!(c.focus_stop().is_none());
        c.event(key(Key::F(6)), &m);
        c.event(key(Key::Tab), &m);
        let p = c.layout().field.center();
        c.event(ptr(p.x, p.y, PointerKind::Down(Button::Primary)), &m);
        assert!(c.focus_stop().is_none());
    }

    #[test]
    fn a_tab_has_a_menu_of_its_own() {
        let (mut c, m) = (chrome(), Mono);
        let rows = |c: &Chrome| -> Vec<(Command, bool, String)> {
            let of = |i: &MenuItem| match i {
                MenuItem::Row {
                    command,
                    enabled,
                    keys,
                    ..
                } => Some((*command, *enabled, keys.clone())),
                _ => None,
            };
            c.menu().unwrap().rows().filter_map(|r| of(r.0)).collect()
        };
        let all: Vec<TabId> = c.tabs().tabs().iter().map(|t| t.id).collect();
        let (active, last) = (c.tabs().active_index().unwrap(), all.len() - 1);
        assert!(active < last, "one behind the one in front");
        let p = c.layout().tabs[last].rect.center();
        c.event(ptr(p.x, p.y, PointerKind::Down(Button::Secondary)), &m);
        assert_eq!(c.tabs().active_index(), Some(active), "it stays behind");
        let seen = rows(&c);
        let of = |act| Command::Tab(all[last], act);
        assert_eq!(seen[0], (of(TabAct::Reload), true, String::new()));
        assert_eq!(seen[4], (of(TabAct::CloseAfter), false, String::new()));
        assert!(!seen[5].2.is_empty());
        c.event(key(Key::Down), &m);
        c.event(key(Key::Down), &m);
        let o = c.event(key(Key::Enter), &m);
        let (tab, act) = (all[last], TabAct::Duplicate);
        assert_eq!(apps(&o.effects), vec![AppRequest::Tab { tab, act }]);
        // The one in front, by the keyboard.
        c.event(key(Key::F(6)), &m);
        while c.focus_stop() != Some(Stop::ActiveTab) {
            c.event(shift_tab(), &m);
        }
        c.event(key(Key::Down), &m);
        let seen = rows(&c);
        assert_eq!(seen[2].0, Command::Tab(all[active], TabAct::Close));
        assert!(!seen[2].2.is_empty() && seen[3].1 && seen[4].1);
    }

    #[test]
    fn arrows_on_the_tab_stop_switch_tabs() {
        let mut c = chrome();
        let m = Mono;
        c.event(key(Key::F(6)), &m);
        for _ in 0..3 {
            c.event(shift_tab(), &m);
        }
        assert_eq!(c.focus_stop(), Some(Stop::ActiveTab));
        let o = c.event(key(Key::Right), &m);
        assert_eq!(apps(&o.effects), vec![AppRequest::ActivateTab(TabId(2))]);
    }

    #[test]
    fn pressing_the_bar_moves_and_a_grip_resizes_only_when_frameless() {
        let mut c = chrome();
        let m = Mono;
        let down = |c: &mut Chrome, x, y| {
            platform(
                &c.event(ptr(x, y, PointerKind::Down(Button::Primary)), &m)
                    .effects,
            )
        };
        assert!(down(&mut c, 700, 20).contains(&PlatformEffect::BeginMove));
        assert!(
            down(&mut c, 2, 300)
                .contains(&PlatformEffect::BeginResize(crate::input::ResizeEdge::West))
        );
        assert!(
            down(&mut c, 917, 565).contains(&PlatformEffect::BeginResize(
                crate::input::ResizeEdge::SouthEast
            ))
        );
        // Hovering a grip says which cursor.
        let o = c.event(ptr(400, 1, PointerKind::Move), &m);
        assert!(
            platform(&o.effects).contains(&PlatformEffect::SetCursor(CursorShape::Resize(
                crate::input::ResizeEdge::North
            )))
        );
        // The OS draws the frame: nothing of ours moves or resizes the window.
        let mut cfg = PlatformConfig::desktop();
        cfg.controls = ControlsPlacement::None;
        c.set_config(cfg);
        let e = down(&mut c, 700, 20);
        assert!(!e.contains(&PlatformEffect::BeginMove));
        assert!(down(&mut c, 2, 300).is_empty());
        // A maximised window has no corners and no grips, but its bar takes it from there.
        c.set_config(PlatformConfig::desktop());
        c.set_maximised(true);
        assert!(!c.frameless() && c.config().window_radius == 0);
        assert!(down(&mut c, 700, 20).contains(&PlatformEffect::BeginMove));
        assert!(down(&mut c, 2, 300).is_empty());
    }

    fn many_tabs(n: u64, active: u64) -> Chrome {
        let mut c = chrome();
        c.set_tabs(
            (1..=n).map(|i| Tab::new(TabId(i), "tab", false)).collect(),
            Some(TabId(active)),
        );
        c
    }

    #[test]
    fn the_wheel_scrolls_the_strip_and_leaves_the_page_alone() {
        use crate::input::WheelEvent;
        let mut c = many_tabs(30, 1);
        let m = Mono;
        assert_eq!(c.layout().scroll, 0);
        let wheel = |x, y, dx, dy| Event::Wheel(WheelEvent::new(x, y, dx, dy));
        let o = c.event(wheel(400, 20, 0, 90), &m);
        assert!(o.consumed);
        assert_eq!(c.layout().scroll, 90);
        // Horizontal deltas win; scrolling back clamps at zero.
        c.event(wheel(400, 20, -500, 10), &m);
        assert_eq!(c.layout().scroll, 0);
        c.event(wheel(400, 20, 100_000, 0), &m);
        assert_eq!(c.layout().scroll, c.layout().scroll_max);
        // A later hover does not snap it back to the active tab.
        c.event(ptr(400, 20, PointerKind::Move), &m);
        assert_eq!(c.layout().scroll, c.layout().scroll_max);
        // Over the page the wheel is the page's; over the toolbar it is nobody's.
        assert!(!c.event(wheel(400, 300, 0, 50), &m).consumed);
        let before = c.layout().scroll;
        assert!(c.event(wheel(600, 70, 0, 50), &m).consumed);
        assert_eq!(c.layout().scroll, before);
    }

    #[test]
    fn activating_a_tab_scrolls_it_into_view_once() {
        let mut c = many_tabs(30, 1);
        let m = Mono;
        assert_eq!(c.layout().scroll, 0);
        c.set_tabs(
            (1..=30).map(|i| Tab::new(TabId(i), "tab", false)).collect(),
            Some(TabId(30)),
        );
        let l = c.layout();
        assert_eq!(l.scroll, l.scroll_max);
        assert_eq!(l.tabs[29].rect, l.tabs[29].full, "fully visible");
        // Ctrl+Shift+Tab back round: the strip follows the active tab.
        c.event(
            Event::Key(KeyEvent::with(
                Key::Tab,
                Modifiers {
                    ctrl: true,
                    ..Modifiers::NONE
                },
            )),
            &m,
        );
        // The browser confirms with the new tab list; wrapping to the first tab
        // brings the strip back.
        c.set_tabs(
            (1..=30).map(|i| Tab::new(TabId(i), "tab", false)).collect(),
            Some(TabId(1)),
        );
        assert_eq!(c.layout().scroll, 0);
    }

    #[test]
    fn the_scale_event_is_clamped_and_changes_the_frame_size() {
        let mut c = chrome();
        let m = Mono;
        c.event(Event::Scale(192), &m);
        assert_eq!(c.physical_size(), Size::new(1840, 1136));
        c.event(Event::Scale(0), &m);
        assert_eq!(c.scale(), Scale::ONE);
        c.event(Event::Scale(144), &m);
        assert_eq!(c.physical_size(), Size::new(1380, 852));
        // The window has a pixel more than that, and what is at its end goes there.
        c.fit(Scale::from_dpi(144), Size::new(1381, 853));
        assert_eq!(c.physical_size(), Size::new(1381, 853));
        let page = c.in_frame(c.page_rect());
        assert_eq!((page.right(), page.bottom()), (1381, 853));
        // That was of another size of the window.
        c.fit(Scale::from_dpi(144), Size::new(900, 853));
        assert_eq!(c.physical_size(), Size::new(1380, 852));
        // Pointer positions stay logical: a click on the reload button is the
        // same click at every scale.
        let p = c.layout().reload.center();
        let e = click(&mut c, p);
        assert_eq!(apps(&e), vec![AppRequest::Reload]);
    }

    #[test]
    fn on_the_whole_screen_the_page_has_all_of_it_until_someone_reaches_for_the_bars() {
        let mut c = chrome();
        let (whole, all) = (Rect::new(0, 0, 920, 568), Size::new(920, 568));
        let f11 = |c: &mut Chrome| c.event(Event::Key(KeyEvent::new(Key::F(11))), &Mono);
        let screen = |on| Effect::Platform(PlatformEffect::Window(WindowAction::FullScreen(on)));
        let at = |c: &mut Chrome, y, kind| {
            c.event(Event::Pointer(PointerEvent::new(300, y, kind)), &Mono)
        };
        assert!(f11(&mut c).effects.contains(&screen(true)));
        assert_eq!((c.page_rect(), c.page_size()), (whole, all));
        assert!(!c.frameless() && c.config().window_radius == 0);
        assert!(c.is_page_point(Point { x: 300, y: 20 }));
        at(&mut c, 40, PointerKind::Move);
        assert_eq!(c.page_rect(), whole);
        // At the top they are here, and for as long as the pointer is on them. The page is
        // as large as it was.
        let out = at(&mut c, 0, PointerKind::Move);
        assert!(
            out.effects
                .contains(&Effect::Platform(PlatformEffect::Redraw))
        );
        assert_eq!((c.page_rect().y, c.page_size()), (92, all));
        at(&mut c, 80, PointerKind::Move);
        assert_eq!(c.page_rect().y, 92);
        at(&mut c, 120, PointerKind::Leave);
        assert_eq!(c.page_rect().y, 92);
        let out = at(&mut c, 120, PointerKind::Move);
        assert!(
            out.effects
                .contains(&Effect::Platform(PlatformEffect::Redraw))
        );
        assert_eq!(c.page_rect(), whole);
        // So they are for one who types an address, and for one who opens the menu.
        c.run(Command::FocusAddress);
        assert_eq!(c.page_rect().y, 92);
        c.event(Event::Key(KeyEvent::new(Key::Escape)), &Mono);
        c.event(Event::Key(KeyEvent::new(Key::Escape)), &Mono);
        assert_eq!(c.page_rect(), whole);
        c.open_menu(vec![MenuItem::Gap]);
        assert_eq!(c.page_rect().y, 92);
        // The third dot is the way out for a pointer.
        c.menu = None;
        at(&mut c, 0, PointerKind::Move);
        let dot = c.layout().controls[2].center();
        for kind in [
            PointerKind::Down(Button::Primary),
            PointerKind::Up(Button::Primary),
        ] {
            let out = c.event(Event::Pointer(PointerEvent::new(dot.x, dot.y, kind)), &Mono);
            if kind == PointerKind::Up(Button::Primary) {
                assert!(out.effects.contains(&screen(false)));
            }
        }
        assert!(!c.is_full_screen() && c.frameless());
        assert_eq!(c.page_size(), Size::new(920, 476));
    }

    fn second(c: &mut Chrome, p: Point) {
        let o = c.event(ptr(p.x, p.y, PointerKind::Down(Button::Secondary)), &Mono);
        assert!(o.consumed);
        c.event(ptr(p.x, p.y, PointerKind::Up(Button::Secondary)), &Mono);
    }

    /// The rows of the menu that is open, those that can be taken with a `+`.
    fn rows(c: &Chrome) -> Vec<String> {
        let row = |(i, _, _): (&MenuItem, Rect, bool)| match i {
            MenuItem::Row { label, enabled, .. } => {
                Some(format!("{}{label}", if *enabled { "+" } else { "-" }))
            }
            _ => None,
        };
        c.menu().unwrap().rows().filter_map(row).collect()
    }

    fn pick(c: &mut Chrome, what: &str) -> Vec<Effect> {
        let is = |i: &MenuItem| matches!(i, MenuItem::Row { label, .. } if label == what);
        let r = c.menu().unwrap().rows().find(|(i, _, _)| is(i)).unwrap().1;
        click(c, r.center())
    }

    #[test]
    fn the_second_button_has_a_menu_in_the_address_field() {
        let mut c = chrome();
        let field = c.layout().field.center();
        second(&mut c, field);
        assert!(c.address().is_editing());
        let all = ["+Cut", "+Copy", "+Paste", "+Paste and go", "+Select all"];
        assert_eq!(rows(&c), all);
        let e = pick(&mut c, "Copy");
        let copied = "https://example.com/a".to_string();
        let write = Effect::Platform(PlatformEffect::ClipboardWrite(copied));
        assert!(e.contains(&write), "{e:?}");
        assert!(c.menu().is_none());

        // What was copied goes in the place of the address, and there.
        second(&mut c, field);
        let e = pick(&mut c, "Paste and go");
        assert!(e.contains(&Effect::Platform(PlatformEffect::ClipboardRead)));
        let e = c
            .event(Event::Clipboard(" b.test/x ".into()), &Mono)
            .effects;
        let go = Effect::App(AppRequest::Navigate("b.test/x".into()));
        assert!(e.contains(&go), "{e:?}");

        // By itself it is only put there, also after one that brought nothing.
        second(&mut c, field);
        pick(&mut c, "Paste and go");
        c.event(ctrl(Key::Char('v')), &Mono);
        let e = c.event(Event::Clipboard("b.test/y".into()), &Mono).effects;
        assert!(
            !e.iter()
                .any(|e| matches!(e, Effect::App(AppRequest::Navigate(_))))
        );
        assert!(c.address().text().contains("b.test/y"));
        second(&mut c, field);
        let none = ["-Cut", "-Copy", "+Paste", "+Paste and go", "+Select all"];
        assert_eq!(rows(&c), none);
    }

    #[test]
    fn the_second_button_has_a_menu_in_the_find_field() {
        let mut c = chrome();
        c.event(ctrl(Key::Char('f')), &Mono);
        c.event(Event::Text("oak".into()), &Mono);
        let field = c.find().layout(c.page_rect()).field.center();
        second(&mut c, field);
        assert_eq!(rows(&c), ["-Cut", "-Copy", "+Paste", "+Select all"]);
        pick(&mut c, "Select all");
        second(&mut c, field);
        assert_eq!(rows(&c), ["+Cut", "+Copy", "+Paste", "+Select all"]);
        pick(&mut c, "Cut");
        assert_eq!(c.find().edit().text(), "");
    }
}
