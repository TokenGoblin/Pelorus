//! The window, and what hangs on it: where the page is, where it has been, and by what
//! names the browser goes.

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::{Context, JsResult, JsValue};
use px_dom::NodeId;
use px_websec::storage::Store;

use super::host::{self, Location, Navigator, Window, WindowOrFramedWindow, rt};
use super::things::Thing;
use super::{Ask, H, Kind, Pace, Page, R, Wants, boa, dom, from_key, key, on};

/// Tell a page that it is at another place in the history than before.
pub(super) fn popped(ctx: &mut Context, page: &Rc<RefCell<Page>>) -> JsResult<()> {
    let made = {
        let mut p = page.borrow_mut();
        let members = vec![("state", p.history_state.clone())];
        let kind = "popstate".to_owned();
        let mut e = super::events::Event::new("PopStateEvent", kind, members, (p.now_ms)());
        e.trusted = true;
        p.things.add(Thing::Event(Box::new(e)))
    };
    let at = key::<host::EventTarget>(Kind::Window.only());
    super::events::dispatch(ctx, page, at, made, false).map(|_| ())
}

impl Page {
    /// Go to an address (HTML, "location-object navigate").
    pub fn go_to(&mut self, to: url::Url, replace: bool) {
        let own = url::Url::parse(&self.address).ok();
        let same = own.is_some_and(|mut own| {
            let mut other = to.clone();
            own.set_fragment(None);
            other.set_fragment(None);
            own == other
        });
        let address = String::from(to.clone());
        if same && to.fragment().is_some() {
            // The place where it is already is gone to again, and is no other.
            let replace = replace || address == self.address;
            let old = std::mem::replace(&mut self.address, address.clone());
            if !replace {
                self.goes_on();
            }
            self.history_state = rt::ScriptValue::Null;
            self.outside.goes_to(to.fragment().unwrap_or_default());
            let mark = self.mark_place();
            // That it is another place it hears at once, and what is another later.
            self.later(super::Due::Popped);
            self.ask(Ask::Moved {
                address,
                replace,
                old: Some(old),
                mark,
            });
            return;
        }
        // A page that goes elsewhere before it is there itself is not one to come back to.
        let replace = replace || self.ready != host::DocumentReadyState::Complete;
        self.ask(Ask::Go {
            address,
            replace,
            to: super::Whom::Own,
        });
    }

    fn go(&mut self, address: &str, replace: bool) -> R<()> {
        match self.resolve_url(address) {
            Some(u) if u.scheme() == "javascript" => Ok(()),
            Some(u) => {
                self.go_to(u, replace);
                Ok(())
            }
            None => dom("SyntaxError", &format!("'{address}' is not an address")),
        }
    }

    fn scroll_window(&mut self, x: Option<f64>, y: Option<f64>, by: bool, pace: Pace) -> R<()> {
        let at = self.outside.scrolled();
        let to = |given: Option<f64>, now: f64| match given.filter(|g| g.is_finite()) {
            Some(g) if by => now + g,
            Some(g) => g,
            None => now,
        };
        self.outside.scroll(None, to(x, at.0), to(y, at.1), pace);
        Ok(())
    }

    pub(super) fn origin_text(&self) -> String {
        self.origin.clone().unwrap_or_else(|| "null".to_owned())
    }

    /// The address of the page, without what is after the `#`.
    pub(super) fn without_fragment(&self) -> String {
        let at = self.address.split('#').next();
        at.unwrap_or_default().to_owned()
    }

    /// `pushState` and `replaceState`.
    fn change_state(
        &mut self,
        data: rt::ScriptValue,
        address: Option<String>,
        replace: bool,
    ) -> R<()> {
        // An empty one is that of the page, whatever its base is.
        let new = match address.filter(|a| !a.is_empty()) {
            Some(a) => match self.resolve_url(&a) {
                Some(u) => u,
                None => return dom("SecurityError", "that is not an address"),
            },
            None => match url::Url::parse(&self.address) {
                Ok(u) => u,
                Err(_) => return Ok(()),
            },
        };
        let own = url::Url::parse(&self.address).ok();
        let allowed = own.is_some_and(|o| {
            let same = o.scheme() == new.scheme()
                && o.username() == new.username()
                && o.password() == new.password()
                && o.host_str() == new.host_str()
                && o.port() == new.port();
            let free = matches!(new.scheme(), "http" | "https");
            same && (free || o.path() == new.path())
        });
        if !allowed {
            return dom("SecurityError", "a page can only say it is on its own site");
        }
        self.history_state = data;
        if !replace {
            self.goes_on();
        }
        self.address = new.into();
        let mark = self.mark_place();
        self.ask(Ask::Moved {
            address: self.address.clone(),
            replace,
            old: None,
            mark,
        });
        Ok(())
    }

    /// The next place in the history is after this one, and whatever was there is gone.
    fn goes_on(&mut self) {
        self.history_at = self.history_at.saturating_add(1);
        self.history_length = self.history_at.saturating_add(1);
    }

    /// Remember the state of the place in the history that the page is at now.
    fn mark_place(&mut self) -> u32 {
        let mark = u32::try_from(self.states.len()).unwrap_or(u32::MAX);
        self.states.push(self.history_state.clone());
        mark
    }
}

fn whole(n: f64) -> i32 {
    n.round() as i32
}

/// `print()` (HTML, "printing steps"). Pages change themselves for it and back again right
/// after, so what they are in between is what is kept.
pub(crate) fn print(ctx: &mut Context, page: &Rc<RefCell<Page>>) -> JsResult<()> {
    if page.borrow().prints {
        return Ok(());
    }
    page.borrow_mut().prints = true;
    let window = key::<Window>(Kind::Window.only());
    let tell = |ctx: &mut Context, what| {
        super::events::fire(ctx, page, window, &super::events::Fired::plain(what), false)
            .map(|_| ())
    };
    let done = tell(ctx, "beforeprint").and_then(|()| {
        let mut p = page.borrow_mut();
        p.outside.keep_sight();
        p.ask(Ask::Print);
        drop(p);
        tell(ctx, "afterprint")
    });
    page.borrow_mut().prints = false;
    done
}

impl host::WindowHost for Page {
    fn indexed_db(&mut self, _: H<Window>) -> R<H<host::IDBFactory>> {
        Ok(Page::idb_factory())
    }

    fn window(&mut self, this: H<Window>) -> R<H<Window>> {
        Ok(this)
    }

    fn self_(&mut self, this: H<Window>) -> R<H<Window>> {
        Ok(this)
    }

    fn document(&mut self, _: H<Window>) -> R<H<host::Document>> {
        Ok(on(self.document_node()))
    }

    fn name(&mut self, _: H<Window>) -> R<String> {
        Ok(self.window_name.clone())
    }

    fn set_name(&mut self, _: H<Window>, value: String) -> R<()> {
        self.window_name = value;
        Ok(())
    }

    fn location(&mut self, _: H<Window>) -> R<H<Location>> {
        Ok(Kind::Location.only())
    }

    fn history(&mut self, _: H<Window>) -> R<H<host::History>> {
        Ok(Kind::History.only())
    }

    fn closed(&mut self, _: H<Window>) -> R<bool> {
        Ok(false)
    }

    fn length(&mut self, _: H<Window>) -> R<u32> {
        Ok(u32::try_from(self.frame_elements().len()).unwrap_or(u32::MAX))
    }

    fn frames(&mut self, this: H<Window>) -> R<H<Window>> {
        Ok(this)
    }

    fn anonymous_getter(
        &mut self,
        _: H<Window>,
        name: String,
    ) -> R<Option<host::FramedWindowOrElementOrHTMLCollection>> {
        self.named_on_window(&name)
    }

    fn stop(&mut self, _: H<Window>) -> R<()> {
        Ok(())
    }

    fn event(&mut self, _: H<Window>) -> R<rt::ScriptValue> {
        Ok(match self.telling {
            Some((i, g)) => rt::ScriptValue::Platform(i, g, "Event"),
            None => rt::ScriptValue::Undefined,
        })
    }

    // The page that opened this one is not told of, and there is no reaching it.
    fn opener(&mut self, _: H<Window>) -> R<rt::ScriptValue> {
        Ok(match &self.opener {
            Some(set) => set.clone(),
            None if self.windows.has_opener() => self.sender(super::Whom::Opener),
            None => rt::ScriptValue::Null,
        })
    }

    fn set_opener(&mut self, _: H<Window>, value: rt::ScriptValue) -> R<()> {
        if matches!(value, rt::ScriptValue::Null) {
            self.is_told_apart();
        }
        self.opener = Some(value);
        Ok(())
    }

    fn status(&mut self, _: H<Window>) -> R<String> {
        Ok(self.status.clone())
    }

    fn set_status(&mut self, _: H<Window>, value: String) -> R<()> {
        self.status = value;
        Ok(())
    }

    fn origin_agent_cluster(&mut self, _: H<Window>) -> R<bool> {
        Ok(true)
    }

    fn locationbar(&mut self, _: H<Window>) -> R<H<host::BarProp>> {
        Ok(Kind::Bar.only())
    }

    fn menubar(&mut self, _: H<Window>) -> R<H<host::BarProp>> {
        Ok(Kind::Bar.only())
    }

    fn personalbar(&mut self, _: H<Window>) -> R<H<host::BarProp>> {
        Ok(Kind::Bar.only())
    }

    fn scrollbars(&mut self, _: H<Window>) -> R<H<host::BarProp>> {
        Ok(Kind::Bar.only())
    }

    fn statusbar(&mut self, _: H<Window>) -> R<H<host::BarProp>> {
        Ok(Kind::Bar.only())
    }

    fn toolbar(&mut self, _: H<Window>) -> R<H<host::BarProp>> {
        Ok(Kind::Bar.only())
    }

    fn get_selection(&mut self, _: H<Window>) -> R<Option<H<host::Selection>>> {
        Ok(Some(Kind::Selection.only()))
    }

    // A page does not move the reader's window.
    fn move_to(&mut self, _: H<Window>, _: i32, _: i32) -> R<()> {
        Ok(())
    }

    fn move_by(&mut self, _: H<Window>, _: i32, _: i32) -> R<()> {
        Ok(())
    }

    fn resize_to(&mut self, _: H<Window>, _: i32, _: i32) -> R<()> {
        Ok(())
    }

    fn resize_by(&mut self, _: H<Window>, _: i32, _: i32) -> R<()> {
        Ok(())
    }

    fn open(
        &mut self,
        _: H<Window>,
        address: String,
        name: String,
        features: String,
    ) -> R<Option<WindowOrFramedWindow>> {
        self.open_window(&address, &name, &features)
    }

    fn top(&mut self, _: H<Window>) -> R<Option<WindowOrFramedWindow>> {
        Ok(Some(self.window_at_top()))
    }

    fn parent(&mut self, _: H<Window>) -> R<Option<WindowOrFramedWindow>> {
        Ok(Some(self.window_around(1)))
    }

    fn navigator(&mut self, _: H<Window>) -> R<H<Navigator>> {
        Ok(Kind::Navigator.only())
    }

    fn client_information(&mut self, this: H<Window>) -> R<H<Navigator>> {
        self.navigator(this)
    }

    fn performance(&mut self, _: H<Window>) -> R<H<host::Performance>> {
        Ok(Kind::Performance.only())
    }

    fn visual_viewport(&mut self, _: H<Window>) -> R<Option<H<host::VisualViewport>>> {
        Ok(Some(Kind::Viewport.only()))
    }

    fn screen(&mut self, _: H<Window>) -> R<H<host::Screen>> {
        Ok(Kind::Screen.only())
    }

    fn inner_width(&mut self, _: H<Window>) -> R<i32> {
        Ok(whole(self.outside.sight().width))
    }

    fn inner_height(&mut self, _: H<Window>) -> R<i32> {
        Ok(whole(self.outside.sight().height))
    }

    fn scroll_x(&mut self, _: H<Window>) -> R<f64> {
        Ok(self.outside.scrolled().0)
    }

    fn page_x_offset(&mut self, this: H<Window>) -> R<f64> {
        self.scroll_x(this)
    }

    fn scroll_y(&mut self, _: H<Window>) -> R<f64> {
        Ok(self.outside.scrolled().1)
    }

    fn page_y_offset(&mut self, this: H<Window>) -> R<f64> {
        self.scroll_y(this)
    }

    // Where the window is on the screen, how much frame it has and what the screen is like
    // are nobody's business but the person's: a page is told of the part it is seen in.
    fn screen_x(&mut self, _: H<Window>) -> R<i32> {
        Ok(0)
    }

    fn screen_left(&mut self, _: H<Window>) -> R<i32> {
        Ok(0)
    }

    fn screen_y(&mut self, _: H<Window>) -> R<i32> {
        Ok(0)
    }

    fn screen_top(&mut self, _: H<Window>) -> R<i32> {
        Ok(0)
    }

    fn outer_width(&mut self, this: H<Window>) -> R<i32> {
        self.inner_width(this)
    }

    fn outer_height(&mut self, this: H<Window>) -> R<i32> {
        self.inner_height(this)
    }

    fn device_pixel_ratio(&mut self, _: H<Window>) -> R<f64> {
        Ok(1.0)
    }

    fn origin(&mut self, _: H<Window>) -> R<String> {
        Ok(self.origin_text())
    }

    fn is_secure_context(&mut self, _: H<Window>) -> R<bool> {
        if self.within.as_ref().is_some_and(|w| !w.safe) {
            return Ok(false);
        }
        let own = self.fallback.as_ref().unwrap_or(&self.address);
        let Ok(u) = url::Url::parse(own) else {
            return Ok(false);
        };
        let local = match u.host() {
            Some(url::Host::Domain(d)) => d == "localhost" || d.ends_with(".localhost"),
            Some(url::Host::Ipv4(a)) => a.is_loopback(),
            Some(url::Host::Ipv6(a)) => a.is_loopback(),
            None => false,
        };
        Ok(u.scheme() == "https" || u.scheme() == "file" || local)
    }

    fn cross_origin_isolated(&mut self, _: H<Window>) -> R<bool> {
        Ok(false)
    }

    // A window the person opened is theirs to close, and to look at.
    fn close(&mut self, _: H<Window>) -> R<()> {
        // Only one that a script opened, which the window knows.
        self.ask(Ask::Close {
            to: super::Whom::Own,
        });
        Ok(())
    }

    fn focus(&mut self, _: H<Window>) -> R<()> {
        self.ask(super::Ask::Focus { frame: None });
        Ok(())
    }

    fn blur(&mut self, _: H<Window>) -> R<()> {
        Ok(())
    }

    // The page waits for these, and with it all pages of its process.
    fn alert(&mut self, _: H<Window>) -> R<()> {
        self.outside.ask_reader(Wants::Nothing, "", "");
        Ok(())
    }

    fn alert_1(&mut self, _: H<Window>, text: String) -> R<()> {
        self.outside.ask_reader(Wants::Nothing, &text, "");
        Ok(())
    }

    fn confirm(&mut self, _: H<Window>, text: String) -> R<bool> {
        Ok(self.outside.ask_reader(Wants::Word, &text, "").is_some())
    }

    fn prompt(&mut self, _: H<Window>, text: String, given: String) -> R<Option<String>> {
        Ok(self.outside.ask_reader(Wants::Text, &text, &given))
    }

    fn match_media(&mut self, _: H<Window>, query: String) -> R<H<host::MediaQueryList>> {
        Ok(from_key(self.things.add(Thing::Media(query))))
    }

    fn scroll(&mut self, _: H<Window>, o: host::ScrollToOptions) -> R<()> {
        self.scroll_window(o.left, o.top, false, o.parent.behavior.into())
    }

    fn scroll_1(&mut self, _: H<Window>, x: f64, y: f64) -> R<()> {
        self.scroll_window(Some(x), Some(y), false, Pace::Auto)
    }

    fn scroll_to(&mut self, _: H<Window>, o: host::ScrollToOptions) -> R<()> {
        self.scroll_window(o.left, o.top, false, o.parent.behavior.into())
    }

    fn scroll_to_1(&mut self, _: H<Window>, x: f64, y: f64) -> R<()> {
        self.scroll_window(Some(x), Some(y), false, Pace::Auto)
    }

    fn scroll_by(&mut self, _: H<Window>, o: host::ScrollToOptions) -> R<()> {
        self.scroll_window(o.left, o.top, true, o.parent.behavior.into())
    }

    fn scroll_by_1(&mut self, _: H<Window>, x: f64, y: f64) -> R<()> {
        self.scroll_window(Some(x), Some(y), true, Pace::Auto)
    }

    fn get_computed_style(
        &mut self,
        _: H<Window>,
        element: H<host::Element>,
        pseudo: Option<Option<String>>,
    ) -> R<H<host::CSSStyleDeclaration>> {
        let id = self.node(element)?;
        let part = match pseudo.flatten().unwrap_or_default().trim_start_matches(':') {
            "before" => Some(super::Pseudo::Before),
            "after" => Some(super::Pseudo::After),
            _ => None,
        };
        Ok(self.computed_style(id, part))
    }

    fn session_storage(&mut self, _: H<Window>) -> R<H<host::Storage>> {
        self.storage(Store::Tab)
    }

    fn local_storage(&mut self, _: H<Window>) -> R<H<host::Storage>> {
        self.storage(Store::Site)
    }

    fn crypto(&mut self, _: H<Window>) -> R<H<host::Crypto>> {
        Ok(Kind::Crypto.only())
    }

    fn custom_elements(&mut self, _: H<Window>) -> R<H<host::CustomElementRegistry>> {
        Ok(Kind::Registry.only())
    }

    fn btoa(&mut self, _: H<Window>, data: String) -> R<String> {
        let mut bytes = Vec::with_capacity(data.len());
        for c in data.chars() {
            match u8::try_from(u32::from(c)) {
                Ok(b) => bytes.push(b),
                Err(_) => return dom("InvalidCharacterError", "a character is past U+00FF"),
            }
        }
        Ok(encode64(&bytes))
    }

    fn atob(&mut self, _: H<Window>, data: String) -> R<Vec<u8>> {
        match decode64(&data) {
            Some(b) => Ok(b),
            None => dom("InvalidCharacterError", "the text is not base64"),
        }
    }

    fn request_animation_frame(
        &mut self,
        _: H<Window>,
        callback: rt::Callback<host::FrameRequestCallback>,
    ) -> R<u32> {
        self.next_frame = self.next_frame.wrapping_add(1).max(1);
        self.frames.push((self.next_frame, callback.id));
        Ok(self.next_frame)
    }

    fn cancel_animation_frame(&mut self, _: H<Window>, handle: u32) -> R<()> {
        self.frames.retain(|f| f.0 != handle);
        Ok(())
    }

    fn scheduler(&mut self, _: H<Window>) -> R<H<host::Scheduler>> {
        Ok(self.single("Scheduler"))
    }

    fn cancel_idle_callback(&mut self, _: H<Window>, handle: u32) -> R<()> {
        self.idle.retain(|f| f.0 != handle);
        Ok(())
    }
}

/// `history.pushState` and `replaceState`.
pub(super) fn set_state(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    data: &JsValue,
    address: Option<String>,
    replace: bool,
) -> JsResult<()> {
    let data = super::clone::send(ctx, page, data, &[])?.value;
    let data = boa::conv_any(ctx, &data)?;
    let done = page.borrow_mut().change_state(data, address, replace);
    done.map_err(|e| boa::host_error(ctx, e))
}

/// How long one that waited may go on, in milliseconds.
const IDLE: f64 = 50.0;

/// `requestIdleCallback`. The page is idle once everything has run that waits now, so none
/// is ever told that its time ran out before that.
pub(super) fn when_idle(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    callback: u64,
) -> JsResult<u32> {
    let number = {
        let mut p = page.borrow_mut();
        p.next_frame = p.next_frame.wrapping_add(1).max(1);
        let number = p.next_frame;
        p.idle.push((number, callback));
        number
    };
    crate::runtime::later(ctx, page, 1, move |ctx, page| {
        let (callback, deadline) = {
            let mut p = page.borrow_mut();
            let Some(at) = p.idle.iter().position(|f| f.0 == number) else {
                return Ok(());
            };
            let until = (p.now_ms)() + IDLE;
            let deadline: H<host::IdleDeadline> = from_key(p.things.add(Thing::Idle(until)));
            (p.idle.remove(at).1, deadline)
        };
        let deadline = boa::wrap::<Page, _>(ctx, "IdleDeadline", deadline)?;
        if let Some(f) = boa::kept_value(ctx, callback)?.as_object() {
            f.call(&JsValue::undefined(), &[deadline], ctx)?;
        }
        Ok(())
    });
    Ok(number)
}

impl host::IdleDeadlineHost for Page {
    fn did_timeout(&mut self, _: H<host::IdleDeadline>) -> R<bool> {
        Ok(false)
    }

    fn time_remaining(&mut self, this: H<host::IdleDeadline>) -> R<f64> {
        match self.things.get(key(this)) {
            // Times since 1970 are not exact to the last bit.
            Some(Thing::Idle(until)) => Ok((until - (self.now_ms)()).clamp(0.0, IDLE)),
            _ => Err(rt::HostError::Stale),
        }
    }
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub(super) fn encode64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for part in bytes.chunks(3) {
        let at = |i: usize| u32::from(part.get(i).copied().unwrap_or(0));
        let all = (at(0) << 16) | (at(1) << 8) | at(2);
        for i in 0..4 {
            if i > part.len() {
                out.push('=');
                continue;
            }
            let six = (all >> (18 - 6 * i)) & 63;
            let c = ALPHABET.get(six as usize).copied().unwrap_or(b'A');
            out.push(char::from(c));
        }
    }
    out
}

/// Infra, "forgiving-base64 decode".
pub(super) fn decode64(text: &str) -> Option<Vec<u8>> {
    let mut all: Vec<char> = text.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if all.len().is_multiple_of(4) {
        for _ in 0..2 {
            if all.last() == Some(&'=') {
                all.pop();
            }
        }
    }
    if all.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::new();
    let (mut bits, mut have) = (0u32, 0u32);
    for c in all {
        let six = ALPHABET.iter().position(|a| char::from(*a) == c)?;
        bits = ((bits << 6) | u32::try_from(six).ok()?) & 0xFF_FFFF;
        have += 6;
        if have >= 8 {
            have -= 8;
            out.push(((bits >> have) & 0xFF) as u8);
        }
    }
    Some(out)
}

impl host::LocationHost for Page {
    fn href(&mut self, _: H<Location>) -> R<String> {
        Ok(self.address.clone())
    }

    fn set_href(&mut self, _: H<Location>, value: String) -> R<()> {
        self.go(&value, false)
    }

    fn assign(&mut self, _: H<Location>, value: String) -> R<()> {
        self.go(&value, false)
    }

    fn replace(&mut self, _: H<Location>, value: String) -> R<()> {
        self.go(&value, true)
    }

    fn reload(&mut self, _: H<Location>) -> R<()> {
        self.ask(Ask::Reload);
        Ok(())
    }

    super::url::all_address_parts!(Location);
}

impl host::HistoryHost for Page {
    fn scroll_restoration(&mut self, _: H<host::History>) -> R<host::ScrollRestoration> {
        Ok(self.keeps_scroll)
    }

    fn set_scroll_restoration(
        &mut self,
        _: H<host::History>,
        value: host::ScrollRestoration,
    ) -> R<()> {
        self.keeps_scroll = value;
        Ok(())
    }

    fn length(&mut self, _: H<host::History>) -> R<u32> {
        Ok(self.history_length)
    }

    fn state(&mut self, _: H<host::History>) -> R<rt::ScriptValue> {
        Ok(self.history_state.clone())
    }

    fn go(&mut self, _: H<host::History>, delta: i32) -> R<()> {
        self.ask(if delta == 0 {
            Ask::Reload
        } else {
            Ask::Travel(delta)
        });
        Ok(())
    }

    fn back(&mut self, _: H<host::History>) -> R<()> {
        self.ask(Ask::Travel(-1));
        Ok(())
    }

    fn forward(&mut self, _: H<host::History>) -> R<()> {
        self.ask(Ask::Travel(1));
        Ok(())
    }
}

/// What a page is told of the machine: what the standard fixes, and what is the same for
/// everyone.
impl host::NavigatorHost for Page {
    fn plugins(&mut self, _: H<Navigator>) -> R<H<host::PluginArray>> {
        Ok(Kind::Plugins.only())
    }

    fn mime_types(&mut self, _: H<Navigator>) -> R<H<host::MimeTypeArray>> {
        Ok(Kind::Mimes.only())
    }

    fn webdriver(&mut self, _: H<Navigator>) -> R<bool> {
        Ok(false)
    }

    fn max_touch_points(&mut self, _: H<Navigator>) -> R<i32> {
        Ok(0)
    }

    fn send_beacon(
        &mut self,
        _: H<Navigator>,
        address: String,
        data: Option<super::fetch::BodyInit>,
    ) -> R<bool> {
        self.beacon(address, data)
    }

    fn app_code_name(&mut self, _: H<Navigator>) -> R<String> {
        Ok("Mozilla".to_owned())
    }

    fn app_name(&mut self, _: H<Navigator>) -> R<String> {
        Ok("Netscape".to_owned())
    }

    fn app_version(&mut self, _: H<Navigator>) -> R<String> {
        let agent = self.outside.names().0;
        let after = agent.strip_prefix("Mozilla/").map(str::to_owned);
        Ok(after.unwrap_or(agent))
    }

    fn platform(&mut self, _: H<Navigator>) -> R<String> {
        Ok(String::new())
    }

    fn product(&mut self, _: H<Navigator>) -> R<String> {
        Ok("Gecko".to_owned())
    }

    fn product_sub(&mut self, _: H<Navigator>) -> R<String> {
        Ok("20030107".to_owned())
    }

    fn user_agent(&mut self, _: H<Navigator>) -> R<String> {
        Ok(self.outside.names().0)
    }

    fn vendor(&mut self, _: H<Navigator>) -> R<String> {
        Ok(String::new())
    }

    fn vendor_sub(&mut self, _: H<Navigator>) -> R<String> {
        Ok(String::new())
    }

    fn language(&mut self, _: H<Navigator>) -> R<String> {
        Ok(self.outside.names().1)
    }

    fn languages(&mut self, _: H<Navigator>) -> R<Vec<String>> {
        Ok(vec![self.outside.names().1])
    }

    fn on_line(&mut self, _: H<Navigator>) -> R<bool> {
        Ok(true)
    }

    fn cookie_enabled(&mut self, _: H<Navigator>) -> R<bool> {
        Ok(true)
    }

    fn pdf_viewer_enabled(&mut self, _: H<Navigator>) -> R<bool> {
        Ok(false)
    }

    fn hardware_concurrency(&mut self, _: H<Navigator>) -> R<u64> {
        Ok(4)
    }

    fn permissions(&mut self, _: H<Navigator>) -> R<H<host::Permissions>> {
        Ok(self.single("Permissions"))
    }

    fn locks(&mut self, _: H<Navigator>) -> R<H<host::LockManager>> {
        Ok(self.single("LockManager"))
    }

    fn storage(&mut self, _: H<Navigator>) -> R<H<host::StorageManager>> {
        Ok(self.single("StorageManager"))
    }

    fn user_activation(&mut self, _: H<Navigator>) -> R<H<host::UserActivation>> {
        Ok(self.single("UserActivation"))
    }

    fn geolocation(&mut self, _: H<Navigator>) -> R<H<host::Geolocation>> {
        Ok(self.single("Geolocation"))
    }

    fn java_enabled(&mut self, _: H<Navigator>) -> R<bool> {
        Ok(false)
    }
}

type Viewport = H<host::VisualViewport>;

/// There is no pinching, so what is seen is the window.
impl host::VisualViewportHost for Page {
    fn offset_left(&mut self, _: Viewport) -> R<f64> {
        Ok(0.0)
    }

    fn offset_top(&mut self, _: Viewport) -> R<f64> {
        Ok(0.0)
    }

    fn page_left(&mut self, _: Viewport) -> R<f64> {
        Ok(self.outside.scrolled().0)
    }

    fn page_top(&mut self, _: Viewport) -> R<f64> {
        Ok(self.outside.scrolled().1)
    }

    fn width(&mut self, _: Viewport) -> R<f64> {
        Ok(self.outside.sight().width)
    }

    fn height(&mut self, _: Viewport) -> R<f64> {
        Ok(self.outside.sight().height)
    }

    fn scale(&mut self, _: Viewport) -> R<f64> {
        Ok(1.0)
    }
}

impl host::ScreenHost for Page {
    fn avail_width(&mut self, _: H<host::Screen>) -> R<i32> {
        Ok(whole(self.outside.sight().width))
    }

    fn avail_height(&mut self, _: H<host::Screen>) -> R<i32> {
        Ok(whole(self.outside.sight().height))
    }

    fn width(&mut self, _: H<host::Screen>) -> R<i32> {
        Ok(whole(self.outside.sight().width))
    }

    fn height(&mut self, _: H<host::Screen>) -> R<i32> {
        Ok(whole(self.outside.sight().height))
    }

    fn orientation(&mut self, _: H<host::Screen>) -> R<H<host::ScreenOrientation>> {
        Ok(self.single("ScreenOrientation"))
    }

    fn color_depth(&mut self, _: H<host::Screen>) -> R<u32> {
        Ok(24)
    }

    fn pixel_depth(&mut self, _: H<host::Screen>) -> R<u32> {
        Ok(24)
    }
}

// ---- what events say of themselves ------------------------------------------

impl Page {
    fn event_number<T>(&mut self, this: H<T>, name: &str) -> R<f64> {
        let e = self.event(this)?;
        Ok(match e.members.iter().find(|m| m.0 == name) {
            Some((_, rt::ScriptValue::Number(n))) => *n,
            _ => 0.0,
        })
    }

    fn event_modifier<T>(&mut self, this: H<T>, wanted: &str) -> R<bool> {
        let name = match wanted {
            "Alt" => "altKey",
            "Control" => "ctrlKey",
            "Meta" => "metaKey",
            "Shift" => "shiftKey",
            _ => return Ok(false),
        };
        let e = self.event(this)?;
        let mut all = e.members.iter();
        Ok(all.any(|m| m.0 == name && m.1 == rt::ScriptValue::Boolean(true)))
    }

    fn event_node<T>(&mut self, this: H<T>) -> R<Option<NodeId>> {
        let target = self.event(this)?.target;
        Ok(target.and_then(|t| self.node::<host::Node>(from_key(t)).ok()))
    }
}

impl Page {
    fn put_member(&mut self, this: super::Key, name: &'static str, value: rt::ScriptValue) {
        if let Some(super::things::Thing::Event(e)) = self.things.get_mut(this) {
            e.members.retain(|m| m.0 != name);
            e.members.push((name, value));
        }
    }
}

/// How a pen is held, as the angles of a ball around its tip: how far up from the screen,
/// and which way round (Pointer Events, "Converting between tiltX / tiltY and
/// altitudeAngle / azimuthAngle").
fn held(tilt_x: f64, tilt_y: f64) -> (f64, f64) {
    use std::f64::consts::{FRAC_PI_2, PI, TAU};
    let (x, y) = (tilt_x.to_radians(), tilt_y.to_radians());
    let flat = tilt_x.abs() >= 90.0 || tilt_y.abs() >= 90.0;
    let round = match (tilt_x == 0.0, tilt_y == 0.0) {
        (true, true) => 0.0,
        (true, false) => FRAC_PI_2 * if y > 0.0 { 1.0 } else { 3.0 },
        (false, true) if x < 0.0 => PI,
        (false, true) => 0.0,
        (false, false) if flat => 0.0,
        (false, false) => y.tan().atan2(x.tan()).rem_euclid(TAU),
    };
    let up = if flat {
        0.0
    } else {
        (1.0 / x.tan().hypot(y.tan())).atan()
    };
    (up, round)
}

impl Page {
    fn tilt(&mut self, this: H<host::PointerEvent>) -> R<(f64, f64)> {
        let e = self.event(this)?;
        let of = |name: &str| {
            let found = e.members.iter().find(|m| m.0 == name);
            match found.map(|m| &m.1) {
                Some(rt::ScriptValue::Number(n)) => *n,
                _ => 0.0,
            }
        };
        Ok(held(of("tiltX"), of("tiltY")))
    }
}

impl host::PointerEventHost for Page {
    fn altitude_angle(&mut self, this: H<host::PointerEvent>) -> R<f64> {
        Ok(self.tilt(this)?.0)
    }

    fn azimuth_angle(&mut self, this: H<host::PointerEvent>) -> R<f64> {
        Ok(self.tilt(this)?.1)
    }

    fn get_coalesced_events(
        &mut self,
        this: H<host::PointerEvent>,
    ) -> R<Vec<H<host::PointerEvent>>> {
        Ok(vec![this])
    }

    fn get_predicted_events(&mut self, _: H<host::PointerEvent>) -> R<Vec<H<host::PointerEvent>>> {
        Ok(Vec::new())
    }
}

impl host::UIEventHost for Page {
    fn init_ui_event(
        &mut self,
        this: H<host::UIEvent>,
        kind: String,
        bubbles: bool,
        cancelable: bool,
        view: Option<H<Window>>,
        detail: i32,
    ) -> R<()> {
        if self.event(this)?.dispatching {
            return Ok(());
        }
        host::EventHost::init_event(self, super::cast(this), kind, bubbles, cancelable)?;
        let view = view.map_or(rt::ScriptValue::Null, |w| {
            rt::ScriptValue::Platform(w.index(), w.generation(), "Window")
        });
        self.put_member(key(this), "view", view);
        let detail = rt::ScriptValue::Number(f64::from(detail));
        self.put_member(key(this), "detail", detail);
        Ok(())
    }

    fn which(&mut self, this: H<host::UIEvent>) -> R<u32> {
        if self.event(this)?.interface == "KeyboardEvent" {
            let code = self.event_number(this, "keyCode")?;
            let code = if code == 0.0 {
                self.event_number(this, "charCode")?
            } else {
                code
            };
            return Ok(code as u32);
        }
        let pressed = !matches!(self.event(this)?.kind.as_str(), "mousemove" | "pointermove");
        let button = self.event_number(this, "button")?;
        let mouse = self.event(this)?.members.iter().any(|m| m.0 == "clientX");
        Ok(if mouse && pressed {
            button as u32 + 1
        } else {
            0
        })
    }
}

impl host::KeyboardEventHost for Page {
    fn get_modifier_state(&mut self, this: H<host::KeyboardEvent>, name: String) -> R<bool> {
        self.event_modifier(this, &name)
    }

    fn init_keyboard_event(
        &mut self,
        this: H<host::KeyboardEvent>,
        kind: String,
        bubbles: bool,
        cancelable: bool,
        view: Option<H<Window>>,
        typed: String,
        location: u32,
        ctrl: bool,
        alt: bool,
        shift: bool,
        meta: bool,
    ) -> R<()> {
        if self.event(this)?.dispatching {
            return Ok(());
        }
        let of = super::cast(this);
        host::UIEventHost::init_ui_event(self, of, kind, bubbles, cancelable, view, 0)?;
        let at = key(this);
        self.put_member(at, "key", rt::ScriptValue::String(typed));
        let location = rt::ScriptValue::Number(f64::from(location));
        self.put_member(at, "location", location);
        let keys = [
            ("ctrlKey", ctrl),
            ("altKey", alt),
            ("shiftKey", shift),
            ("metaKey", meta),
        ];
        for (name, down) in keys {
            self.put_member(at, name, rt::ScriptValue::Boolean(down));
        }
        Ok(())
    }
}

impl host::MouseEventHost for Page {
    // From the padding edge of what it is over, which is what most of its uses are for.
    fn layer_x(&mut self, this: H<host::MouseEvent>) -> R<i32> {
        Ok(self.offset_x(this)? as i32)
    }

    fn layer_y(&mut self, this: H<host::MouseEvent>) -> R<i32> {
        Ok(self.offset_y(this)? as i32)
    }

    fn init_mouse_event(
        &mut self,
        this: H<host::MouseEvent>,
        kind: String,
        bubbles: bool,
        cancelable: bool,
        view: Option<H<Window>>,
        detail: i32,
        screen_x: i32,
        screen_y: i32,
        client_x: i32,
        client_y: i32,
        ctrl: bool,
        alt: bool,
        shift: bool,
        meta: bool,
        button: i16,
        related: Option<H<host::EventTarget>>,
    ) -> R<()> {
        if self.event(this)?.dispatching {
            return Ok(());
        }
        host::UIEventHost::init_ui_event(
            self,
            super::cast(this),
            kind,
            bubbles,
            cancelable,
            view,
            detail,
        )?;
        let at = key(this);
        for (name, n) in [
            ("screenX", screen_x),
            ("screenY", screen_y),
            ("clientX", client_x),
            ("clientY", client_y),
            ("button", i32::from(button)),
        ] {
            self.put_member(at, name, rt::ScriptValue::Number(f64::from(n)));
        }
        for (name, on) in [
            ("ctrlKey", ctrl),
            ("altKey", alt),
            ("shiftKey", shift),
            ("metaKey", meta),
        ] {
            self.put_member(at, name, rt::ScriptValue::Boolean(on));
        }
        let related = related.map_or(rt::ScriptValue::Null, |r| {
            rt::ScriptValue::Platform(r.index(), r.generation(), "EventTarget")
        });
        self.put_member(at, "relatedTarget", related);
        Ok(())
    }

    fn page_x(&mut self, this: H<host::MouseEvent>) -> R<f64> {
        Ok(self.event_number(this, "clientX")? + self.outside.scrolled().0)
    }

    fn page_y(&mut self, this: H<host::MouseEvent>) -> R<f64> {
        Ok(self.event_number(this, "clientY")? + self.outside.scrolled().1)
    }

    fn x(&mut self, this: H<host::MouseEvent>) -> R<f64> {
        self.event_number(this, "clientX")
    }

    fn y(&mut self, this: H<host::MouseEvent>) -> R<f64> {
        self.event_number(this, "clientY")
    }

    fn offset_x(&mut self, this: H<host::MouseEvent>) -> R<f64> {
        let x = self.event_number(this, "clientX")?;
        let node = self.event_node(this)?;
        let b = node.and_then(|n| self.boxed(n)).unwrap_or_default();
        Ok(x - b.border[0] - b.client[0])
    }

    fn offset_y(&mut self, this: H<host::MouseEvent>) -> R<f64> {
        let y = self.event_number(this, "clientY")?;
        let node = self.event_node(this)?;
        let b = node.and_then(|n| self.boxed(n)).unwrap_or_default();
        Ok(y - b.border[1] - b.client[1])
    }

    fn get_modifier_state(&mut self, this: H<host::MouseEvent>, name: String) -> R<bool> {
        self.event_modifier(this, &name)
    }
}

/// How far a wheel was turned, as was said before it had a unit: 120 for a notch, which is
/// about 100 pixels, and up is more.
impl host::WheelEventHost for Page {
    fn wheel_delta(&mut self, this: H<host::WheelEvent>) -> R<i32> {
        match self.wheel_delta_y(this)? {
            0 => self.wheel_delta_x(this),
            y => Ok(y),
        }
    }

    fn wheel_delta_x(&mut self, this: H<host::WheelEvent>) -> R<i32> {
        Ok((self.event_number(this, "deltaX")? * -1.2) as i32)
    }

    fn wheel_delta_y(&mut self, this: H<host::WheelEvent>) -> R<i32> {
        Ok((self.event_number(this, "deltaY")? * -1.2) as i32)
    }
}

impl host::BeforeUnloadEventHost for Page {
    fn return_value(&mut self, this: H<host::BeforeUnloadEvent>) -> R<String> {
        let e = self.event(this)?;
        Ok(match e.members.iter().find(|m| m.0 == "returnValue") {
            Some((_, rt::ScriptValue::String(s))) => s.clone(),
            _ => String::new(),
        })
    }

    fn set_return_value(&mut self, this: H<host::BeforeUnloadEvent>, value: String) -> R<()> {
        let e = self.event(this)?;
        // How pages said that they mind before they could cancel it.
        if !value.is_empty() {
            e.cancel();
        }
        e.members.retain(|m| m.0 != "returnValue");
        e.members
            .push(("returnValue", rt::ScriptValue::String(value)));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{decode64, encode64};

    #[test]
    fn base64_goes_there_and_back() {
        for (plain, coded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
        ] {
            assert_eq!(encode64(plain.as_bytes()), coded);
            assert_eq!(decode64(coded).as_deref(), Some(plain.as_bytes()));
        }
        assert_eq!(decode64("Zm 9v\n").as_deref(), Some(&b"foo"[..]));
        assert_eq!(decode64("Zg").as_deref(), Some(&b"f"[..]));
        assert_eq!(decode64("Z"), None);
        assert_eq!(decode64("Zg="), None);
        assert_eq!(decode64("Zm9v*"), None);
    }
}
