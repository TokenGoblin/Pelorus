//! The browser state behind the window: tabs with history, the page in each, scroll,
//! link clicks, and the compositing of the page under the chrome.
//!
//! Window-independent on purpose: events go in through [`Shell::handle`] with any
//! `PlatformWindow`, frames come out of [`Shell::frame`], so the tests drive it with
//! a mock window and no display.

use px_paint::raster::Canvas;
use px_ui::geom::{Point, Rect, Size};
use px_ui::input::{AppRequest, Button, CursorShape, Event, Key, PointerKind};
use px_ui::paint;
use px_ui::platform::{PlatformWindow, pump};
use px_ui::tabs::{Tab, TabId};
use px_ui::theme::Theme;
use px_ui::{Chrome, PlatformConfig};

use crate::fonts::{ChromeFont, LayoutFonts};
use crate::nav::{self, Location, Target};
use crate::page::{self, Laid, Resources};
use crate::web::Net;

/// Pixels per wheel detent, and per arrow-key press.
const KEY_STEP: i32 = 40;

struct Entry {
    at: Target,
    scroll: i32,
    /// The document this entry shows. Entries that differ only in their fragment
    /// share one, so moving between them scrolls and loads nothing.
    doc: u64,
}

struct Doc {
    /// Which entries show this document; 0 for a page that belongs to none (a
    /// blank tab, or the reason an address was refused).
    id: u64,
    /// The fragment to scroll to once the page is laid out.
    seek: Option<String>,
    source: String,
    res: Resources,
    laid: Option<Laid>,
    title: String,
}

struct TabState {
    id: TabId,
    history: Vec<Entry>,
    pos: usize,
    doc: Doc,
}

impl TabState {
    fn entry(&mut self) -> Option<&mut Entry> {
        self.history.get_mut(self.pos)
    }
    fn at(&self) -> Option<&Target> {
        self.history.get(self.pos).map(|e| &e.at)
    }
    fn loc(&self) -> Option<&Location> {
        self.at().map(|t| &t.loc)
    }
    fn scroll(&self) -> i32 {
        self.history.get(self.pos).map_or(0, |e| e.scroll)
    }

    /// Scroll to the fragment waiting for this page's layout, if there is one. A
    /// fragment that names nothing leaves the page where it is.
    fn seek(&mut self, view_h: i32) {
        let Some(laid) = &self.doc.laid else { return };
        let Some(fragment) = self.doc.seek.take() else {
            return;
        };
        let (y, max) = (laid.anchor(&fragment), laid.max_scroll(view_h));
        if let (Some(y), Some(e)) = (y, self.entry()) {
            e.scroll = y.clamp(0, max);
        }
    }
}

fn blank_doc() -> Doc {
    Doc {
        id: 0,
        seek: None,
        source: String::new(),
        res: Resources::default(),
        laid: None,
        title: String::new(),
    }
}

pub struct Shell {
    chrome: Chrome,
    font: ChromeFont,
    theme: Theme,
    tabs: Vec<TabState>,
    active: usize,
    next_id: u64,
    next_doc: u64,
    /// The link under the pointer, as a document-space href.
    hover: Option<String>,
    /// The href a primary press started on; a release on the same one follows it.
    pressed: Option<String>,
    /// The network handle (parsed lists, built on the first web load).
    net: Net,
}

impl Shell {
    pub fn new(size: Size, config: PlatformConfig, theme: Theme, start: &[Target]) -> Shell {
        let mut s = Shell {
            chrome: Chrome::new(config, size),
            font: ChromeFont::new(),
            theme,
            tabs: Vec::new(),
            active: 0,
            next_id: 1,
            next_doc: 1,
            hover: None,
            pressed: None,
            net: Net::default(),
        };
        for at in start {
            s.open_tab(at.clone());
        }
        if s.tabs.is_empty() {
            s.open_tab(Location::welcome().into());
        }
        s.active = 0;
        s.sync();
        s
    }

    // -- inspection (tests and the binary's flags) --------------------------------

    pub fn tab_titles(&self) -> Vec<String> {
        self.tabs.iter().map(|t| self.title_of(t)).collect()
    }

    pub fn active_location(&self) -> Option<&Location> {
        self.tabs.get(self.active).and_then(TabState::loc)
    }

    pub fn scroll(&self) -> i32 {
        self.tabs.get(self.active).map_or(0, TabState::scroll)
    }

    pub fn address_text(&self) -> String {
        self.chrome
            .address()
            .display()
            .segments
            .iter()
            .map(|s| s.text.as_str())
            .collect()
    }

    pub fn set_scroll(&mut self, y: i32) {
        self.scroll_to(y);
    }

    // -- state --------------------------------------------------------------------

    fn title_of(&self, t: &TabState) -> String {
        if t.doc.title.is_empty() {
            t.loc().map(Location::fallback_title).unwrap_or_default()
        } else {
            t.doc.title.clone()
        }
    }

    fn sync(&mut self) {
        let tabs: Vec<Tab> = self
            .tabs
            .iter()
            .map(|t| Tab::new(t.id, &self.title_of(t), false))
            .collect();
        let active = self.tabs.get(self.active).map(|t| t.id);
        self.chrome.set_tabs(tabs, active);
        if let Some(t) = self.tabs.get(self.active) {
            self.chrome.set_url(
                t.at()
                    .cloned()
                    .unwrap_or_else(|| Location::welcome().into())
                    .display(),
            );
            self.chrome
                .set_nav_state(t.pos > 0, t.pos + 1 < t.history.len(), false);
        }
    }

    fn new_entry(&mut self, at: Target) -> Entry {
        let doc = self.next_doc;
        self.next_doc += 1;
        Entry { at, scroll: 0, doc }
    }

    fn open_tab(&mut self, at: Target) {
        let id = TabId(self.next_id);
        self.next_id += 1;
        let fragment = at.fragment.clone();
        let mut t = TabState {
            id,
            history: vec![self.new_entry(at)],
            pos: 0,
            doc: blank_doc(),
        };
        load_into(&mut t, &mut self.net);
        t.doc.seek = fragment;
        self.tabs.push(t);
        self.active = self.tabs.len() - 1;
    }

    /// Go to `at` in the active tab (HTML "navigate"): within the page already
    /// shown when only the fragment differs, by loading it otherwise. Going to
    /// the very address shown replaces its history entry and does not add one.
    fn navigate(&mut self, at: Target) {
        let mut entry = self.new_entry(at);
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        let seek = entry.at.fragment.clone();
        let here = t.history.get(t.pos);
        let same_address = here.is_some_and(|e| e.at == entry.at);
        let same_document =
            seek.is_some() && here.is_some_and(|e| e.at.loc == entry.at.loc && e.doc == t.doc.id);
        if same_document {
            entry.doc = t.doc.id;
            entry.scroll = t.scroll();
        }
        t.history.truncate(t.pos + usize::from(!same_address));
        t.history.push(entry);
        t.pos = t.history.len() - 1;
        if !same_document {
            load_into(t, &mut self.net);
        }
        t.doc.seek = seek;
        self.hover = None;
        self.pressed = None;
        self.sync();
    }

    fn go_history(&mut self, delta: i32) {
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        let to = t.pos as i64 + i64::from(delta);
        if to < 0 || to as usize >= t.history.len() {
            return;
        }
        t.pos = to as usize;
        t.doc.seek = None;
        if t.history.get(t.pos).is_none_or(|e| e.doc != t.doc.id) {
            load_into(t, &mut self.net);
        }
        self.hover = None;
        self.sync();
    }

    fn apply(&mut self, r: AppRequest) {
        match r {
            AppRequest::NewTab => {
                self.open_tab(Location::welcome().into());
            }
            AppRequest::CloseTab(id) => {
                self.tabs.retain(|t| t.id != id);
                if self.tabs.is_empty() {
                    self.open_tab(Location::welcome().into());
                }
                self.active = self.active.min(self.tabs.len() - 1);
            }
            AppRequest::ActivateTab(id) => {
                if let Some(i) = self.tabs.iter().position(|t| t.id == id) {
                    self.active = i;
                }
            }
            AppRequest::MoveTab { tab, to } => {
                if let Some(from) = self.tabs.iter().position(|t| t.id == tab) {
                    let active_id = self.tabs.get(self.active).map(|t| t.id);
                    let t = self.tabs.remove(from);
                    self.tabs.insert(to.min(self.tabs.len()), t);
                    self.active = self
                        .tabs
                        .iter()
                        .position(|t| Some(t.id) == active_id)
                        .unwrap_or(0);
                }
            }
            AppRequest::Navigate(text) => match Target::from_address(&text) {
                Ok(at) => self.navigate(at),
                Err(msg) => {
                    // Show the reason as a page in this tab's history.
                    if let Some(t) = self.tabs.get_mut(self.active) {
                        t.doc = Doc {
                            source: nav::error_page(&msg),
                            ..blank_doc()
                        };
                    }
                }
            },
            AppRequest::Back => self.go_history(-1),
            AppRequest::Forward => self.go_history(1),
            AppRequest::Reload => {
                if let Some(t) = self.tabs.get_mut(self.active) {
                    load_into(t, &mut self.net);
                }
            }
            AppRequest::Stop | AppRequest::OpenMenu(_) => {}
        }
        self.sync();
    }

    // -- scrolling ----------------------------------------------------------------

    fn view(&self) -> Rect {
        let r = self.chrome.page_rect();
        Rect::new(r.x, r.y, r.w.max(1), r.h.max(1))
    }

    fn max_scroll(&self) -> i32 {
        let v = self.view();
        self.tabs
            .get(self.active)
            .and_then(|t| t.doc.laid.as_ref())
            .map_or(0, |l| l.max_scroll(v.h))
    }

    fn scroll_to(&mut self, y: i32) {
        self.ensure_layout();
        let max = self.max_scroll();
        if let Some(e) = self.tabs.get_mut(self.active).and_then(TabState::entry) {
            e.scroll = y.clamp(0, max.max(0));
        }
    }

    fn scroll_by(&mut self, dy: i32) {
        let now = self.scroll();
        self.scroll_to(now.saturating_add(dy));
    }

    // -- input --------------------------------------------------------------------

    pub fn handle(&mut self, window: &mut dyn PlatformWindow, ev: Event) {
        let before = (self.scroll(), self.active, self.hover.clone());
        let (reqs, page_owns) = pump(window, &mut self.chrome, &self.font, ev.clone());
        for r in reqs {
            self.apply(r);
        }
        if page_owns {
            self.page_event(window, &ev);
        }
        if matches!(ev, Event::Resize(_)) {
            let s = self.scroll();
            self.scroll_to(s);
        }
        if before != (self.scroll(), self.active, self.hover.clone()) {
            window.request_redraw();
        }
        // Navigation changes the document under an unchanged chrome.
        if matches!(ev, Event::Pointer(_) | Event::Key(_)) {
            window.request_redraw();
        }
    }

    fn page_event(&mut self, window: &mut dyn PlatformWindow, ev: &Event) {
        let page = self.view();
        let step = (page.h * 9 / 10).max(KEY_STEP);
        match ev {
            Event::Wheel(w) => self.scroll_by(w.dy),
            Event::Key(k) if !k.mods.ctrl && !k.mods.alt && !k.mods.meta => match k.key {
                Key::Down => self.scroll_by(KEY_STEP),
                Key::Up => self.scroll_by(-KEY_STEP),
                Key::PageDown => self.scroll_by(step),
                Key::PageUp => self.scroll_by(-step),
                Key::Home => self.scroll_to(0),
                Key::End => self.scroll_to(i32::MAX),
                Key::Char(' ') => self.scroll_by(if k.mods.shift { -step } else { step }),
                _ => {}
            },
            Event::Pointer(p) => {
                let over = if self.chrome.is_page_point(p.pos) {
                    self.link_at(p.pos)
                } else {
                    None
                };
                let shape = if over.is_some() {
                    CursorShape::Pointer
                } else {
                    CursorShape::Default
                };
                if over != self.hover {
                    window.set_cursor(shape);
                    self.hover = over;
                }
                match p.kind {
                    PointerKind::Down(Button::Primary) => self.pressed = self.hover.clone(),
                    PointerKind::Up(Button::Primary) => {
                        let pressed = self.pressed.take();
                        if let (Some(href), Some(down)) = (self.hover.clone(), pressed)
                            && href == down
                            && let Some(at) = self.link_target(&href)
                        {
                            self.navigate(at);
                            self.hover = None;
                            window.set_cursor(CursorShape::Default);
                        }
                    }
                    PointerKind::Leave => {
                        self.hover = None;
                        self.pressed = None;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// The href under a window point, if it is on a link in the page.
    fn link_at(&mut self, p: Point) -> Option<String> {
        self.ensure_layout();
        let v = self.view();
        let scroll = self.scroll();
        self.tabs
            .get(self.active)?
            .doc
            .laid
            .as_ref()?
            .link_at(p.x - v.x, p.y - v.y + scroll)
            .map(str::to_string)
    }

    /// Where a link on the active page goes.
    fn link_target(&self, href: &str) -> Option<Target> {
        let t = self.tabs.get(self.active)?;
        t.at()?.resolve(t.doc.res.base.as_deref(), href)
    }

    // -- frames -------------------------------------------------------------------

    /// Lay the active page out for the current page area if it is not already.
    fn ensure_layout(&mut self) {
        let v = self.view();
        let (w, h) = (v.w as u32, v.h as u32);
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        if t.doc.laid.as_ref().is_some_and(|l| l.width == w) {
            t.seek(v.h);
            return;
        }
        let laid = match page::layout(&t.doc.source, &t.doc.res, w, h) {
            Ok(l) => l,
            Err(e) => {
                t.doc.source = nav::error_page(&e);
                t.doc.res = Resources::default();
                match page::layout(&t.doc.source, &Resources::default(), w, h) {
                    Ok(l) => l,
                    Err(_) => return,
                }
            }
        };
        t.doc.title = laid.title.clone();
        t.doc.laid = Some(laid);
        t.seek(v.h);
        let s = t.scroll();
        self.scroll_to(s);
        self.sync();
    }

    /// The whole window: chrome, then the page blitted into its area.
    pub fn frame(&mut self) -> Option<Canvas> {
        self.ensure_layout();
        let s = self.chrome.size();
        let (w, h) = (
            u32::try_from(s.w).ok()?.max(1),
            u32::try_from(s.h).ok()?.max(1),
        );
        let mut list = px_paint::DisplayList::new();
        paint::paint(
            &self.chrome,
            &self.font,
            self.theme,
            Point::default(),
            &mut list,
        );
        let mut cv = px_paint::raster::rasterize_with(&list, w, h, &LayoutFonts).ok()?;
        let v = self.view();
        let laid = self.tabs.get(self.active)?.doc.laid.as_ref()?;
        if let Ok(pg) = laid.render(self.scroll(), v.w as u32, v.h as u32) {
            blit(&mut cv, &pg, v.x, v.y, self.chrome.config().window_radius);
        }
        Some(cv)
    }
}

/// Load the tab's current history entry. A web page that ended elsewhere (a
/// redirect) makes every entry for this document say where it ended, so the
/// address shown is the one that answered.
fn load_into(t: &mut TabState, net: &mut Net) {
    let Some((loc, id)) = t.history.get(t.pos).map(|e| (e.at.loc.clone(), e.doc)) else {
        return;
    };
    let l = loc.load(net);
    if let Some(u) = l.final_url {
        let end = Target::web(&u).loc;
        for e in t.history.iter_mut().filter(|e| e.doc == id) {
            e.at.loc = end.clone();
        }
    }
    t.doc = Doc {
        id,
        source: l.source,
        res: l.res,
        ..blank_doc()
    };
}

/// Copy `src` into `dst` at (`x`, `y`), clipped to `dst`, leaving the chrome's own
/// pixels in the bottom corners of a rounded window (`radius` px, 0 for square).
fn blit(dst: &mut Canvas, src: &Canvas, x: i32, y: i32, radius: i32) {
    for row in 0..src.height as i32 {
        let dy = y + row;
        if dy < 0 || dy >= dst.height as i32 {
            continue;
        }
        let x0 = x.max(0);
        let x1 = (x + src.width as i32).min(dst.width as i32);
        if x0 >= x1 {
            continue;
        }
        let s = (row as usize * src.width as usize + (x0 - x) as usize) * 4;
        let d = (dy as usize * dst.width as usize + x0 as usize) * 4;
        let n = (x1 - x0) as usize * 4;
        let Some(from) = src.pixels.get(s..s + n) else {
            continue;
        };
        // Rows within `radius` of the window's bottom edge lose their corner pixels.
        let up = dst.height as i32 - 1 - dy;
        let inset = if radius > 0 && up < radius {
            let dyc = radius - 1 - up;
            let half =
                (i64::from(radius) * i64::from(radius) - i64::from(dyc) * i64::from(dyc)).max(0);
            radius - (half as f64).sqrt() as i32
        } else {
            0
        };
        let (a, b) = (x0.max(inset), x1.min(dst.width as i32 - inset));
        if a >= b {
            continue;
        }
        let (fa, ta) = (((a - x0) * 4) as usize, ((a - x0) * 4) as usize);
        let len = ((b - a) * 4) as usize;
        if let (Some(f), Some(t)) = (
            from.get(fa..fa + len),
            dst.pixels.get_mut(d + ta..d + ta + len),
        ) {
            t.copy_from_slice(f);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use px_ui::input::{KeyEvent, PointerEvent, WheelEvent};
    use px_ui::platform::PlatformError;

    #[derive(Default)]
    struct Mock {
        redraws: usize,
        cursor: Option<CursorShape>,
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
        fn clipboard_write(&mut self, _: &str) {}
        fn clipboard_request_read(&mut self) {}
        fn window_action(&mut self, _: px_ui::input::WindowAction) {}
        fn request_redraw(&mut self) {
            self.redraws += 1;
        }
    }

    fn shell(start: &[Location]) -> Shell {
        let start: Vec<Target> = start.iter().cloned().map(Target::from).collect();
        let mut s = Shell::new(
            Size::new(900, 600),
            PlatformConfig::desktop(),
            Theme::Light,
            &start,
        );
        s.frame();
        s
    }

    fn click(s: &mut Shell, w: &mut Mock, x: i32, y: i32) {
        for kind in [
            PointerKind::Move,
            PointerKind::Down(Button::Primary),
            PointerKind::Up(Button::Primary),
        ] {
            s.handle(w, Event::Pointer(PointerEvent::new(x, y, kind)));
        }
    }

    fn tmp(name: &str, body: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("px-shell-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, body).unwrap();
        p
    }

    #[test]
    fn wheel_and_keys_scroll_and_clamp() {
        let mut s = shell(&[Location::About("long".into())]);
        let mut w = Mock::default();
        assert_eq!(s.scroll(), 0);
        s.handle(&mut w, Event::Wheel(WheelEvent::new(300, 300, 0, 96)));
        assert_eq!(s.scroll(), 96);
        s.handle(&mut w, Event::Wheel(WheelEvent::new(300, 300, 0, -480)));
        assert_eq!(s.scroll(), 0);
        s.handle(&mut w, Event::Key(KeyEvent::new(Key::End)));
        let max = s.scroll();
        assert!(max > 500);
        s.handle(&mut w, Event::Key(KeyEvent::new(Key::PageDown)));
        assert_eq!(s.scroll(), max);
        s.handle(&mut w, Event::Key(KeyEvent::new(Key::Home)));
        assert_eq!(s.scroll(), 0);
        s.handle(&mut w, Event::Key(KeyEvent::new(Key::Char(' '))));
        assert!(s.scroll() > 100);
        assert!(w.redraws > 0);
    }

    #[test]
    fn clicking_a_link_navigates_and_updates_title_and_address() {
        let b = tmp("b.html", "<!doctype html><title>Page B</title><p>b</p>");
        let a = tmp(
            "a.html",
            "<!doctype html><title>Page A</title><body style='margin:0'>\
             <p style='margin:0'><a href='b.html'>go to b go to b go to b</a></p>",
        );
        let mut s = shell(&[Location::File(a.clone())]);
        assert_eq!(s.tab_titles(), vec!["Page A".to_string()]);
        assert!(s.address_text().ends_with("a.html"));
        let mut w = Mock::default();
        let v = s.view();
        // A move over the link shows the pointer cursor.
        s.handle(
            &mut w,
            Event::Pointer(PointerEvent::new(v.x + 10, v.y + 8, PointerKind::Move)),
        );
        assert_eq!(w.cursor, Some(CursorShape::Pointer));
        click(&mut s, &mut w, v.x + 10, v.y + 8);
        s.frame();
        assert_eq!(s.active_location(), Some(&Location::File(b.clone())));
        assert_eq!(s.tab_titles(), vec!["Page B".to_string()]);
        assert!(s.address_text().ends_with("b.html"));
        // Back returns, with history.
        s.apply(AppRequest::Back);
        s.frame();
        assert_eq!(s.tab_titles(), vec!["Page A".to_string()]);
        // A click on empty space does nothing.
        click(&mut s, &mut w, v.x + 600, v.y + 400);
        assert_eq!(s.active_location(), Some(&Location::File(a)));
    }

    #[test]
    fn resize_relayouts_and_reclamps() {
        let mut s = shell(&[Location::About("long".into())]);
        let mut w = Mock::default();
        s.handle(&mut w, Event::Key(KeyEvent::new(Key::End)));
        let before = s.scroll();
        s.handle(&mut w, Event::Resize(Size::new(500, 900)));
        let cv = s.frame().unwrap();
        assert_eq!((cv.width, cv.height), (500, 900));
        assert!(s.scroll() <= s.max_scroll());
        assert_ne!(before, s.scroll());
    }

    #[test]
    fn a_frame_has_page_pixels_under_the_chrome() {
        let mut s = shell(&[Location::About("welcome".into())]);
        let cv = s.frame().unwrap();
        let v = s.view();
        // Somewhere in the page area there is ink that is not the chrome's.
        let mut inks = std::collections::HashSet::new();
        for y in (v.y..v.y + v.h).step_by(7) {
            for x in (v.x..v.x + v.w).step_by(7) {
                inks.insert(cv.pixel(x as u32, y as u32));
            }
        }
        assert!(inks.len() > 3);
    }

    #[test]
    fn unsupported_schemes_are_refused_with_a_page() {
        let mut s = shell(&[Location::welcome()]);
        s.apply(AppRequest::Navigate("ftp://example.com/".into()));
        s.frame();
        assert_eq!(s.active_location(), Some(&Location::welcome()));
        assert!(
            s.tabs
                .first()
                .unwrap()
                .doc
                .source
                .contains("web (http, https)")
        );
    }

    #[test]
    fn a_failed_web_load_is_the_error_page() {
        // A closed loopback port: refused at once, no external network.
        let mut s = shell(&[Location::welcome()]);
        s.apply(AppRequest::Navigate("http://127.0.0.1:9/".into()));
        s.frame();
        let src = &s.tabs.first().unwrap().doc.source;
        assert!(src.contains("could not be opened"), "{src}");
        assert!(src.contains("http://127.0.0.1:9/"));
        assert!(!src.contains("<script"));
    }

    #[test]
    fn tabs_open_close_and_switch() {
        let mut s = shell(&[Location::welcome(), Location::About("flex".into())]);
        assert_eq!(s.tab_titles().len(), 2);
        s.apply(AppRequest::NewTab);
        assert_eq!(s.tab_titles().len(), 3);
        let id = s.tabs.first().unwrap().id;
        s.apply(AppRequest::ActivateTab(id));
        assert_eq!(s.active, 0);
        s.apply(AppRequest::CloseTab(id));
        assert_eq!(s.tab_titles().len(), 2);
    }

    const PARTS: &str = "<!doctype html><title>Parts</title><body style='margin:0'>\
         <p style='margin:0'><a href='#two'>go to two go to two</a></p>\
         <div style='height:900px'></div><a id=empty></a>\
         <h2 id=one style='margin:0'>one</h2><div style='height:900px'></div>\
         <p style='margin:0'><a name=two>two</a></p>\
         <p hidden id=gone>x</p><p id='caf\u{e9}'>c</p>\
         <div style='height:3000px'></div>";

    #[test]
    fn a_fragment_link_scrolls_and_loads_nothing() {
        let p = tmp("parts.html", PARTS);
        let mut s = shell(&[Location::File(p.clone())]);
        let mut w = Mock::default();
        let v = s.view();
        s.scroll_to(3);
        click(&mut s, &mut w, v.x + 10, v.y + 8);
        // Gone from disk: a reload would show the error page.
        std::fs::remove_file(&p).unwrap();
        s.frame();
        let two = s.scroll();
        assert!(two > 1800, "{two}");
        assert!(s.address_text().ends_with("parts.html#two"));
        assert_eq!(s.tab_titles(), vec!["Parts".to_string()]);
        // Back restores where the page was, and forward the anchor.
        s.apply(AppRequest::Back);
        s.frame();
        assert_eq!(s.scroll(), 3);
        assert!(s.address_text().ends_with("parts.html"));
        s.apply(AppRequest::Forward);
        s.frame();
        assert_eq!((s.scroll(), s.tab_titles()), (two, vec!["Parts".into()]));
        // The same address again scrolls back to it and adds no entry.
        s.scroll_to(0);
        let at = s.tabs.first().unwrap().at().unwrap().clone();
        s.navigate(at);
        s.frame();
        assert_eq!(s.scroll(), two);
        assert_eq!(s.tabs.first().unwrap().history.len(), 2);
        // A new width lays the page out again and does not jump back.
        s.scroll_to(100);
        s.handle(&mut w, Event::Resize(Size::new(700, 600)));
        s.frame();
        assert_eq!(s.scroll(), 100);
    }

    #[test]
    fn what_a_fragment_names() {
        let laid = page::layout(PARTS, &Resources::default(), 600, 400).unwrap();
        let one = laid.anchor("one").unwrap();
        assert!(one > 900, "{one}");
        assert_eq!(
            laid.anchor("empty"),
            Some(one),
            "starts where the next box does"
        );
        assert!(laid.anchor("two").unwrap() > one);
        assert_eq!(laid.anchor("gone"), None, "nothing to scroll to");
        assert_eq!(laid.anchor("caf%C3%A9"), laid.anchor("caf\u{e9}"));
        assert!(laid.anchor("caf%C3%A9").is_some());
        assert_eq!(laid.anchor(""), Some(0));
        assert_eq!(laid.anchor("TOP"), Some(0));
        assert_eq!(laid.anchor("missing"), None);
        assert_eq!(laid.anchor("%ff"), None);
    }

    #[test]
    fn opening_an_address_with_a_fragment_starts_there() {
        let p = tmp("parts2.html", PARTS);
        let mut s = shell(&[Location::welcome()]);
        s.navigate(Target {
            loc: Location::File(p),
            fragment: Some("one".into()),
        });
        s.frame();
        assert!(s.scroll() > 900);
        // Reloading keeps the reader's place.
        s.scroll_to(50);
        s.apply(AppRequest::Reload);
        s.frame();
        assert_eq!(s.scroll(), 50);
    }
}
