//! The windows of other pages: those that this one is in, and those in its frames.
//!
//! They are somewhere else, mostly in another process, and what a page can do with one is
//! what HTML leaves of a window of another origin: send it a message, send it to an address,
//! and compare it with another ([`host::FramedWindow`]). That is all even of a page of the
//! same origin (ADR 065).

use std::cell::RefCell;
use std::num::NonZeroU32;
use std::rc::Rc;

use boa_engine::{Context, JsResult, JsValue};
use px_dom::NodeId;

use super::host::{self, FramedLocation, FramedWindow, Window, WindowOrFramedWindow, rt};
use super::{Ask, H, Kind, Page, R, clone, dom, key, parcel, ports};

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
}

fn numbered<T>(kind: Kind, n: u32) -> H<T> {
    rt::Handle::new(kind.only::<T>().index() | n, NonZeroU32::MIN)
}

fn framed(whom: Whom) -> Option<H<FramedWindow>> {
    match whom {
        Whom::Around(n) => Some(numbered(Kind::AroundWindow, u32::from(n))),
        Whom::Known(n) => Some(numbered(Kind::KnownWindow, n & super::NUMBER)),
        Whom::Frame(node) => Some(Kind::InnerWindow.on(node)),
        Whom::Own | Whom::Beside => None,
    }
}

fn whom<T>(h: H<T>) -> R<Whom> {
    let n = h.index() & super::NUMBER;
    match Kind::of(h.index()) {
        Some(Kind::AroundWindow) => Ok(Whom::Around(u8::try_from(n).unwrap_or(u8::MAX))),
        Some(Kind::KnownWindow) => Ok(Whom::Known(n)),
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
        all.filter(|n| arena.get(*n).is_some_and(|n| n.is_html("iframe")))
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
        named.map_or(Whom::Beside, Whom::Frame)
    }

    /// `window.open`. A page is not told of the window it opened, nor whether it did: that
    /// one knows nothing of this one either.
    pub(super) fn open_window(
        &mut self,
        address: &str,
        name: &str,
    ) -> R<Option<WindowOrFramedWindow>> {
        let to = self.window_called(name);
        if !address.is_empty() || to == Whom::Beside {
            let address = if address.is_empty() {
                Some("about:blank".to_owned())
            } else {
                self.resolve(address)
            };
            let Some(address) = address else {
                return dom("SyntaxError", "that is not an address");
            };
            self.send_window(to, address);
        }
        Ok((to != Whom::Beside).then(|| self.window_for(to)))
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
    let data = parcel::wrap_up(ctx, page, value, &transfer)?;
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

    fn top(&mut self, _: H<FramedWindow>) -> R<Option<WindowOrFramedWindow>> {
        // All that a page can reach are in one tab.
        Ok(Some(self.window_at_top()))
    }

    fn parent(&mut self, this: H<FramedWindow>) -> R<Option<WindowOrFramedWindow>> {
        Ok(Some(match whom(this)? {
            Whom::Around(n) => self.window_around(n.saturating_add(1)),
            Whom::Frame(_) => WindowOrFramedWindow::Window(self.own_window()),
            // Whose it is, is not this page's to know.
            _ => WindowOrFramedWindow::FramedWindow(this),
        }))
    }

    fn opener(&mut self, _: H<FramedWindow>) -> R<Option<H<FramedWindow>>> {
        Ok(None)
    }

    fn closed(&mut self, this: H<FramedWindow>) -> R<bool> {
        Ok(match whom(this)? {
            Whom::Frame(node) => !self.is_connected_node(node),
            _ => false,
        })
    }

    fn length(&mut self, _: H<FramedWindow>) -> R<u32> {
        // How many frames another site has is a way to tell what its reader sees there.
        Ok(0)
    }

    fn location(&mut self, this: H<FramedWindow>) -> R<H<FramedLocation>> {
        let kind = match Kind::of(this.index()) {
            Some(Kind::AroundWindow) => Kind::AroundPlace,
            Some(Kind::KnownWindow) => Kind::KnownPlace,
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

    fn close(&mut self, _: H<FramedWindow>) -> R<()> {
        Ok(())
    }

    fn focus(&mut self, _: H<FramedWindow>) -> R<()> {
        Ok(())
    }

    fn blur(&mut self, _: H<FramedWindow>) -> R<()> {
        Ok(())
    }
}

impl host::FramedLocationHost for Page {
    fn href(&mut self, _: H<FramedLocation>) -> R<String> {
        not_ours()
    }

    fn set_href(&mut self, this: H<FramedLocation>, value: String) -> R<()> {
        let n = this.index() & super::NUMBER;
        let kind = match Kind::of(this.index()) {
            Some(Kind::AroundPlace) => Kind::AroundWindow,
            Some(Kind::KnownPlace) => Kind::KnownWindow,
            _ => Kind::InnerWindow,
        };
        let index = kind.only::<FramedWindow>().index() | n;
        let to = whom::<FramedWindow>(rt::Handle::new(index, this.generation()))?;
        let Some(address) = self.resolve(&value) else {
            return dom("SyntaxError", "that is not an address");
        };
        self.send_window(to, address);
        Ok(())
    }

    fn replace(&mut self, this: H<FramedLocation>, url: String) -> R<()> {
        self.set_href(this, url)
    }
}
