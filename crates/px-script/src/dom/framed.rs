//! The windows of other pages: those that this one is in, and those in its frames.
//!
//! They are somewhere else, mostly in another process, and what a page can do with one is
//! what HTML leaves of a window of another origin: send it a message, send it to an address,
//! and compare it with another ([`host::FramedWindow`]). That is all even of a page of the
//! same origin (ADR 065).

use std::cell::RefCell;
use std::collections::HashSet;
use std::num::NonZeroU32;
use std::rc::Rc;

use boa_engine::{Context, JsResult, JsValue};
use px_dom::NodeId;

use super::host::{self, FramedLocation, FramedWindow, Window, WindowOrFramedWindow, rt};
use super::{Ask, H, Kind, Page, R, boa, clone, dom, key, parcel, ports};

/// A window, as a page can say which.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Whom {
    /// The page's own.
    Own,
    /// So many around it: the first is the one it is in.
    Around(u8),
    /// The one in this `<iframe>`.
    Frame(NodeId),
    /// One that has sent it a message, by the number that came with that.
    Known(u32),
    /// A new one.
    Beside,
    /// One that a script of the page opened, by its number.
    Opened(u32),
    /// The one with the script that opened this one.
    Opener,
}

/// The windows that the scripts of a page opened, and the one that opened it.
#[derive(Default)]
pub(crate) struct Windows {
    /// The name of each, by its number.
    names: Vec<String>,
    /// Those that are not there any more.
    closed: HashSet<u32>,
    has_opener: bool,
    /// Those that are not to know that this page opened them.
    apart: HashSet<u32>,
}

/// The most windows that a page has to do with at a time, whatever it opens.
const MOST_OPENED: usize = 4096;

impl Windows {
    pub fn new(has_opener: bool) -> Windows {
        Windows {
            has_opener,
            ..Windows::default()
        }
    }

    pub fn has_opener(&self) -> bool {
        self.has_opener
    }

    fn open(&mut self, name: &str) -> Option<u32> {
        let number = u32::try_from(self.names.len()).ok()?;
        self.names.push(name.to_owned());
        Some(number)
    }

    pub fn called(&self, name: &str) -> Option<u32> {
        let at = self.names.iter().rposition(|n| n == name)?;
        let n = u32::try_from(at).ok()?;
        (!self.closed.contains(&n)).then_some(n)
    }

    /// It is gone, or never came.
    pub fn close(&mut self, whom: Whom) {
        match whom {
            Whom::Opened(n) => {
                self.closed.insert(n);
            }
            Whom::Opener => self.has_opener = false,
            _ => {}
        }
    }
}

fn numbered<T>(kind: Kind, n: u32) -> H<T> {
    rt::Handle::new(kind.only::<T>().index() | n, NonZeroU32::MIN)
}

fn framed(whom: Whom) -> Option<H<FramedWindow>> {
    match whom {
        Whom::Around(n) => Some(numbered(Kind::AroundWindow, u32::from(n))),
        Whom::Known(n) => Some(numbered(Kind::KnownWindow, n & super::NUMBER)),
        Whom::Frame(node) => Some(Kind::InnerWindow.on(node)),
        Whom::Opened(n) => Some(numbered(Kind::OpenedWindow, n & super::NUMBER)),
        Whom::Opener => Some(numbered(Kind::OpenerWindow, 0)),
        Whom::Own | Whom::Beside => None,
    }
}

fn whom<T>(h: H<T>) -> R<Whom> {
    let n = h.index() & super::NUMBER;
    match Kind::of(h.index()) {
        Some(Kind::AroundWindow) => Ok(Whom::Around(u8::try_from(n).unwrap_or(u8::MAX))),
        Some(Kind::KnownWindow) => Ok(Whom::Known(n)),
        Some(Kind::OpenedWindow) => Ok(Whom::Opened(n)),
        Some(Kind::OpenerWindow) => Ok(Whom::Opener),
        Some(Kind::InnerWindow) => super::node_id(h.index(), h.generation())
            .map(Whom::Frame)
            .ok_or(rt::HostError::Stale),
        _ => Err(rt::HostError::Stale),
    }
}

impl Page {
    fn own_window(&self) -> H<Window> {
        Kind::Window.only()
    }

    fn window_for(&self, to: Whom) -> WindowOrFramedWindow {
        framed(to).map_or_else(
            || WindowOrFramedWindow::Window(self.own_window()),
            WindowOrFramedWindow::FramedWindow,
        )
    }

    /// The window so many out from this one, or the last there is.
    pub(super) fn window_around(&self, n: u8) -> WindowOrFramedWindow {
        let depth = self.within.as_ref().map_or(0, |w| w.depth);
        self.window_for(match n.min(depth) {
            0 => Whom::Own,
            n => Whom::Around(n),
        })
    }

    pub(super) fn window_at_top(&self) -> WindowOrFramedWindow {
        self.window_around(u8::MAX)
    }

    /// What a script is told of whoever sent a message.
    pub(super) fn sender(&self, by: Whom) -> rt::ScriptValue {
        match framed(by) {
            Some(h) => rt::ScriptValue::Platform(h.index(), h.generation(), "FramedWindow"),
            None => {
                let window = key(self.own_window());
                rt::ScriptValue::Platform(window.0, window.1, "Window")
            }
        }
    }

    /// The frames of the page, in order.
    pub(super) fn frame_elements(&self) -> Vec<NodeId> {
        let arena = self.arena.borrow();
        let all = arena.descendants(arena.document());
        all.filter(|n| arena.get(*n).is_some_and(|n| n.is_frame()))
            .collect()
    }

    pub(super) fn window_in(&self, frame: NodeId) -> Option<H<FramedWindow>> {
        framed(Whom::Frame(frame)).filter(|_| self.is_connected_node(frame))
    }

    /// The window that goes by a name, as far as the page knows it (HTML, "choosing a
    /// navigable").
    fn window_called(&self, name: &str) -> Whom {
        let is = |n: &str| name.eq_ignore_ascii_case(n);
        let around = |n: u8| match self.window_around(n) {
            WindowOrFramedWindow::Window(_) => Whom::Own,
            WindowOrFramedWindow::FramedWindow(h) => whom(h).unwrap_or(Whom::Own),
        };
        if name.is_empty() || is("_blank") {
            return Whom::Beside;
        }
        if is("_self") || name == self.window_name {
            return Whom::Own;
        }
        if is("_parent") {
            return around(1);
        }
        if is("_top") {
            return around(u8::MAX);
        }
        let named = self.frame_elements().into_iter().find(|f| {
            let arena = self.arena.borrow();
            arena.attribute(*f, "name") == Some(name)
        });
        match named {
            Some(frame) => Whom::Frame(frame),
            None => self.windows.called(name).map_or(Whom::Beside, Whom::Opened),
        }
    }

    /// `window.open`. A new one is there only when the reader has just pressed something,
    /// and is a tab whatever it is asked to look like.
    pub(super) fn open_window(
        &mut self,
        address: &str,
        name: &str,
        features: &str,
    ) -> R<Option<WindowOrFramedWindow>> {
        let is_blank = name.is_empty() || name.eq_ignore_ascii_case("_blank");
        let to = self.window_called(name);
        let says = |what: &str| {
            features.split([',', ' ']).any(|f| {
                let (name, value) = f.split_once('=').unwrap_or((f, "yes"));
                name.trim().eq_ignore_ascii_case(what)
                    && !matches!(value.trim(), "0" | "no" | "false")
            })
        };
        // Neither is to know anything of the other.
        let quiet = says("noreferrer");
        let apart = quiet || says("noopener");
        if to == Whom::Beside && !apart {
            if !self.is_pressed() || self.windows.names.len() >= MOST_OPENED {
                return Ok(None);
            }
            let Some(address) = self.address_to_open(address) else {
                return dom("SyntaxError", "that is not an address");
            };
            let name = if is_blank { "" } else { name };
            let Some(number) = self.windows.open(name) else {
                return Ok(None);
            };
            if address.starts_with("javascript:") {
                self.windows.close(Whom::Opened(number));
                return Ok(None);
            }
            let is_empty = address == "about:blank";
            self.ask(Ask::Open {
                number,
                address,
                name: name.to_owned(),
            });
            self.fill_window(number, name, !is_empty);
            return Ok(Some(self.window_for(Whom::Opened(number))));
        }
        if !address.is_empty() || to == Whom::Beside {
            let Some(address) = self.address_to_open(address) else {
                return dom("SyntaxError", "that is not an address");
            };
            if quiet {
                self.ask(Ask::Quiet);
            }
            self.send_window(to, address);
        }
        Ok((to != Whom::Beside).then(|| self.window_for(to)))
    }

    fn address_to_open(&self, address: &str) -> Option<String> {
        if address.is_empty() {
            Some("about:blank".to_owned())
        } else {
            self.resolve(address)
        }
    }

    fn send_window(&mut self, to: Whom, address: String) {
        // A script is run by the page it is in.
        if !address.starts_with("javascript:") {
            self.ask(Ask::Go {
                address,
                replace: false,
                to,
            });
        }
    }
}

/// `postMessage` of a window that is somewhere else.
pub(super) fn post(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    to: H<FramedWindow>,
    value: &JsValue,
    options: host::WindowPostMessageOptionsOrUsvString,
    transfer: Vec<rt::ObjectHandle>,
) -> JsResult<()> {
    let (meant_for, transfer) = ports::meant_for(ctx, options, transfer)?;
    let transfer = clone::kept_all(ctx, &transfer)?;
    let data = parcel::wrap_up(ctx, page, value, &transfer, px_websec::parcel::MOST_POSTED)?;
    let Ok(to) = whom(to) else { return Ok(()) };
    page.borrow_mut().ask(Ask::Post {
        to,
        meant_for,
        data,
    });
    Ok(())
}

fn not_ours<T>() -> R<T> {
    dom("SecurityError", "that is another page's own")
}

impl host::FramedWindowHost for Page {
    fn window(&mut self, this: H<FramedWindow>) -> R<H<FramedWindow>> {
        Ok(this)
    }

    fn self_(&mut self, this: H<FramedWindow>) -> R<H<FramedWindow>> {
        Ok(this)
    }

    fn frames(&mut self, this: H<FramedWindow>) -> R<H<FramedWindow>> {
        Ok(this)
    }

    fn top(&mut self, this: H<FramedWindow>) -> R<Option<WindowOrFramedWindow>> {
        Ok(Some(match whom(this)? {
            // In a tab of its own, where it is the only one that this page knows.
            Whom::Opened(_) | Whom::Opener => WindowOrFramedWindow::FramedWindow(this),
            _ => self.window_at_top(),
        }))
    }

    fn parent(&mut self, this: H<FramedWindow>) -> R<Option<WindowOrFramedWindow>> {
        Ok(Some(match whom(this)? {
            Whom::Around(n) => self.window_around(n.saturating_add(1)),
            Whom::Frame(_) => WindowOrFramedWindow::Window(self.own_window()),
            // Whose it is, is not this page's to know.
            _ => WindowOrFramedWindow::FramedWindow(this),
        }))
    }

    fn opener(&mut self, this: H<FramedWindow>) -> R<rt::ScriptValue> {
        // Of others it is not known.
        Ok(match whom(this)? {
            Whom::Opened(n) if !self.windows.apart.contains(&n) => self.sender(Whom::Own),
            _ => rt::ScriptValue::Null,
        })
    }

    /// Whoever opens a window for a stranger takes this away. Nothing else can be put there.
    fn set_opener(&mut self, this: H<FramedWindow>, value: rt::ScriptValue) -> R<()> {
        if let (Whom::Opened(n), rt::ScriptValue::Null) = (whom(this)?, value) {
            self.windows.apart.insert(n);
            self.ask(Ask::Apart(Some(n)));
            self.has_none_there(n);
        }
        Ok(())
    }

    fn closed(&mut self, this: H<FramedWindow>) -> R<bool> {
        Ok(match whom(this)? {
            Whom::Frame(node) => !self.is_connected_node(node),
            Whom::Opened(n) => self.windows.closed.contains(&n),
            Whom::Opener => !self.windows.has_opener,
            _ => false,
        })
    }

    fn length(&mut self, this: H<FramedWindow>) -> R<u32> {
        // How many frames another site has is a way to tell what its reader sees there. So it
        // is told of those only that are of whoever asks.
        Ok(match whom(this)? {
            Whom::Around(n) => u32::try_from(self.frames_around(n)).unwrap_or(u32::MAX),
            _ => 0,
        })
    }

    fn location(&mut self, this: H<FramedWindow>) -> R<H<FramedLocation>> {
        let kind = match Kind::of(this.index()) {
            Some(Kind::AroundWindow) => Kind::AroundPlace,
            Some(Kind::KnownWindow) => Kind::KnownPlace,
            Some(Kind::OpenedWindow) => Kind::OpenedPlace,
            Some(Kind::OpenerWindow) => Kind::OpenerPlace,
            _ => Kind::InnerPlace,
        };
        let n = this.index() & super::NUMBER;
        Ok(rt::Handle::new(
            kind.only::<FramedLocation>().index() | n,
            this.generation(),
        ))
    }

    fn document(&mut self, _: H<FramedWindow>) -> R<H<host::Document>> {
        not_ours()
    }

    fn close(&mut self, this: H<FramedWindow>) -> R<()> {
        let to = whom(this)?;
        if matches!(to, Whom::Opened(_)) {
            self.windows.close(to);
            self.ask(Ask::Close { to });
        }
        Ok(())
    }

    fn focus(&mut self, this: H<FramedWindow>) -> R<()> {
        if let Whom::Frame(node) = whom(this)? {
            self.ask(Ask::Focus { frame: Some(node) });
        }
        Ok(())
    }

    fn blur(&mut self, _: H<FramedWindow>) -> R<()> {
        Ok(())
    }
}

/// The window that a place is of.
fn window_of(at: H<FramedLocation>) -> H<FramedWindow> {
    let kind = match Kind::of(at.index()) {
        Some(Kind::AroundPlace) => Kind::AroundWindow,
        Some(Kind::KnownPlace) => Kind::KnownWindow,
        Some(Kind::OpenedPlace) => Kind::OpenedWindow,
        Some(Kind::OpenerPlace) => Kind::OpenerWindow,
        _ => Kind::InnerWindow,
    };
    let index = kind.only::<FramedWindow>().index() | (at.index() & super::NUMBER);
    rt::Handle::new(index, at.generation())
}

impl Page {
    /// The page that is in a window, if this one may do with it what it likes.
    fn page_there(&mut self, at: H<FramedLocation>) -> Option<Rc<RefCell<Page>>> {
        let window = window_of(at);
        let number = self.reach_by(window.index(), window.generation().get())?;
        boa::host_numbered::<Page>(number)
    }

    /// Where another window is. A page that sent the reader elsewhere to sign in looks at this
    /// until they are back.
    pub(super) fn address_there(&mut self, at: H<FramedLocation>) -> R<String> {
        match self.page_there(at) {
            Some(p) => Ok(p.borrow().address.clone()),
            None => not_ours(),
        }
    }
}

impl host::FramedLocationHost for Page {
    fn href(&mut self, this: H<FramedLocation>) -> R<String> {
        self.address_there(this)
    }

    fn set_href(&mut self, this: H<FramedLocation>, value: String) -> R<()> {
        let to = whom(window_of(this))?;
        let Some(address) = self.resolve(&value) else {
            return dom("SyntaxError", "that is not an address");
        };
        self.send_window(to, address);
        Ok(())
    }

    fn assign(&mut self, this: H<FramedLocation>, url: String) -> R<()> {
        self.set_href(this, url)
    }

    fn replace(&mut self, this: H<FramedLocation>, url: String) -> R<()> {
        self.set_href(this, url)
    }

    fn reload(&mut self, this: H<FramedLocation>) -> R<()> {
        match self.page_there(this) {
            Some(p) => {
                p.borrow_mut().ask(Ask::Reload);
                Ok(())
            }
            None => not_ours(),
        }
    }

    super::url::all_address_parts!(FramedLocation);
}
