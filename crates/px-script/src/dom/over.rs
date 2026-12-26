//! What a page puts over itself: dialogs (HTML, "the dialog element"), popovers ("the
//! popover attribute") and the buttons that open and close them without a script.

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::object::builtins::JsPromise;
use boa_engine::{Context, JsResult, JsValue};
use px_dom::NodeId;
use px_dom::top::Top;

use super::events::{self, Fired, Member};
use super::host::{self, HTMLElement};
use super::{Ask, H, Keyboard, Page, R, boa, dom, html, on};

type This = Rc<RefCell<Page>>;

/// The two kinds of popover: one that goes when the reader does something else, and one
/// that stays until it is told to go.
const POPOVERS: &[&str] = &["auto", "manual", "hint"];

fn told<T>(ctx: &mut Context, r: R<T>) -> JsResult<T> {
    r.map_err(|e| boa::host_error(ctx, e))
}

fn toggle(kind: &str, open: bool, by: Option<NodeId>) -> Fired {
    let state = |open| Member::Text(if open { "open" } else { "closed" }.to_owned());
    let mut e = Fired::of("ToggleEvent", kind)
        .with("oldState", state(!open))
        .with("newState", state(open))
        .with("source", by.map_or(Member::Nothing, Member::Node));
    e.bubbles = false;
    // The page can say no to one that opens, and only before it does.
    e.cancelable = open && kind == "beforetoggle";
    e
}

/// A `<details>` was opened or closed.
#[must_use]
pub fn unfolded(open: bool) -> Fired {
    toggle("toggle", open, None)
}

fn kind_of(value: &str) -> &'static str {
    let known = POPOVERS.iter().find(|k| k.eq_ignore_ascii_case(value));
    match known {
        Some(k) => k,
        None if value.is_empty() => "auto",
        None => "manual",
    }
}

impl Page {
    /// The kind of popover an element is, if it is one.
    pub fn popover_kind(&self, id: NodeId) -> Option<&'static str> {
        self.attribute_of(id, "popover").map(|v| kind_of(&v))
    }

    fn raised(&self, id: NodeId) -> Option<Top> {
        self.arena.borrow().raised(id)
    }

    fn raise(&mut self, id: NodeId, why: Top) {
        self.arena.borrow_mut().raise(id, why);
        self.outside.changed();
    }

    fn lower(&mut self, id: NodeId) {
        if self.arena.borrow_mut().lower(id) {
            self.outside.changed();
        }
    }

    /// The element that an attribute of a button names, or that script gave it.
    fn target_of_button(&self, id: NodeId, attribute: &'static str) -> Option<NodeId> {
        let root = self.arena.borrow().ancestors(id).last()?;
        if let Some(given) = self.targets.get(&(id, attribute)) {
            return Some(*given).filter(|n| self.arena.borrow().contains(*n));
        }
        let name = self.attribute_of(id, attribute)?;
        let arena = self.arena.borrow();
        let named = |n: &NodeId| {
            let node = arena.get(*n);
            node.is_some_and(|n| n.attribute("id") == Some(name.as_str()))
        };
        arena.descendants(root).find(named)
    }

    /// The popovers that go when something else is opened or touched: those of the kind
    /// that does, but for the ones that `within` is in or was opened from.
    fn passing(&self, within: Option<NodeId>) -> Vec<NodeId> {
        let arena = self.arena.borrow();
        let all: Vec<NodeId> = arena
            .top_layer()
            .filter(|t| t.1 == Top::Popover && self.popover_kind(t.0) != Some("manual"))
            .map(|t| t.0)
            .collect();
        let mut keep = 0;
        let around = within.into_iter().flat_map(|id| {
            let up = arena.on_the_way(id);
            std::iter::once(id).chain(up)
        });
        for n in around {
            let own = all.iter().position(|p| *p == n);
            let own = own.or_else(|| {
                let target = self.target_of_button(n, "popovertarget")?;
                all.iter().position(|p| *p == target)
            });
            keep = keep.max(own.map_or(0, |o| o + 1));
        }
        all.get(keep..).unwrap_or_default().to_vec()
    }
}

/// Take the keyboard to what is in something that has opened: what asks for it, or the
/// first thing that takes it.
fn go_in(ctx: &mut Context, page: &This, id: NodeId, any: bool) -> JsResult<()> {
    let all: Vec<NodeId> = {
        let p = page.borrow();
        let arena = p.arena.borrow();
        let inside = arena.descendants(id);
        let asks = |n: &NodeId| p.attribute_of(*n, "autofocus").is_some();
        let (mut first, others): (Vec<_>, Vec<_>) = inside
            .filter(|n| arena.get(*n).is_some_and(|n| n.element_name().is_some()))
            .partition(asks);
        if any {
            first.extend(others);
        }
        first
    };
    for n in all {
        html::focus(ctx, page, Page::target_of(n), Some(Keyboard::default()))?;
        if page.borrow_mut().outside.focused() == Some(n) {
            break;
        }
    }
    Ok(())
}

/// Give the keyboard back to what had it before `id` was opened.
fn go_back(ctx: &mut Context, page: &This, id: NodeId) -> JsResult<()> {
    let before = {
        let mut p = page.borrow_mut();
        let now = p.outside.focused();
        let inside = now.is_none_or(|n| p.is_in(n, id));
        p.before.remove(&id).filter(|_| inside)
    };
    match before {
        Some(n) => html::focus(ctx, page, Page::target_of(n), Some(Keyboard::default())),
        None => Ok(()),
    }
}

/// `dialog.show()` and `showModal()`.
pub(crate) fn show_dialog(
    ctx: &mut Context,
    page: &This,
    this: H<host::HTMLDialogElement>,
    modal: bool,
) -> JsResult<()> {
    let id = page.borrow().node(this);
    let id = told(ctx, id)?;
    let (open, was_modal, here, shown) = {
        let p = page.borrow();
        (
            p.attribute_of(id, "open").is_some(),
            p.raised(id) == Some(Top::Modal),
            p.is_connected_node(id),
            p.raised(id) == Some(Top::Popover),
        )
    };
    if open && was_modal == modal {
        return Ok(());
    }
    if open || (modal && (!here || shown)) {
        let message = "it is open already, or not in the page";
        return told(ctx, dom("InvalidStateError", message));
    }
    let key = Page::target_of(id);
    if !events::fire(ctx, page, key, &toggle("beforetoggle", true, None), true)? {
        return Ok(());
    }
    {
        let mut p = page.borrow_mut();
        if p.attribute_of(id, "open").is_some() || (modal && !p.is_connected_node(id)) {
            return Ok(());
        }
        let opened = p.set_flag(this, "open", true);
        drop(p);
        told(ctx, opened)?;
    }
    for p in page.borrow().passing(None) {
        hide(ctx, page, p, None)?;
    }
    {
        let mut p = page.borrow_mut();
        let focused = p.outside.focused();
        if let Some(f) = focused {
            p.before.insert(id, f);
        }
        if modal {
            p.raise(id, Top::Modal);
        }
        p.tell(id, toggle("toggle", true, None));
    }
    go_in(ctx, page, id, true)
}

/// Close the dialog that a form is in, with what the button says that sent it. Whether it is in
/// one.
pub(crate) fn answer(
    ctx: &mut Context,
    page: &This,
    form: NodeId,
    by: Option<NodeId>,
) -> JsResult<bool> {
    let (dialog, value) = {
        let p = page.borrow();
        let arena = p.arena.borrow();
        let mut up = arena.ancestors(form);
        let open = |n: &NodeId| p.is_html(*n, "dialog") && p.attribute_of(*n, "open").is_some();
        (up.find(open), by.and_then(|b| p.attribute_of(b, "value")))
    };
    let Some(dialog) = dialog else {
        return Ok(false);
    };
    close_dialog(ctx, page, dialog, value)?;
    Ok(true)
}

/// `dialog.close()`.
pub(crate) fn close_dialog(
    ctx: &mut Context,
    page: &This,
    id: NodeId,
    value: Option<String>,
) -> JsResult<()> {
    if page.borrow().attribute_of(id, "open").is_none() {
        return Ok(());
    }
    let key = Page::target_of(id);
    events::fire(ctx, page, key, &toggle("beforetoggle", false, None), true)?;
    let closed = {
        let mut p = page.borrow_mut();
        if p.attribute_of(id, "open").is_none() {
            return Ok(());
        }
        let closed = p.set_flag::<host::HTMLDialogElement>(on(id), "open", false);
        p.lower(id);
        if let Some(v) = value {
            p.answers.insert(id, v);
        }
        p.tell(id, toggle("toggle", false, None));
        p.ask(Ask::Fire {
            node: id,
            event: "close",
        });
        closed
    };
    told(ctx, closed)?;
    go_back(ctx, page, id)
}

/// `dialog.requestClose()`, and what the reader means by Escape: the page may say no.
pub(crate) fn request_close(
    ctx: &mut Context,
    page: &This,
    id: NodeId,
    value: Option<String>,
) -> JsResult<()> {
    if page.borrow().attribute_of(id, "open").is_none() {
        return Ok(());
    }
    let mut cancel = Fired::plain("cancel");
    cancel.cancelable = true;
    if events::fire(ctx, page, Page::target_of(id), &cancel, true)? {
        close_dialog(ctx, page, id, value)?;
    }
    Ok(())
}

/// Show a popover. `by` is the button that did it.
pub(crate) fn show(ctx: &mut Context, page: &This, id: NodeId, by: Option<NodeId>) -> JsResult<()> {
    let ready = |p: &Page| -> R<bool> {
        let Some(kind) = p.popover_kind(id) else {
            return dom("NotSupportedError", "it is no popover");
        };
        if !p.is_connected_node(id) || p.raised(id) == Some(Top::Modal) {
            return dom("InvalidStateError", "it is not in the page, or a dialog");
        }
        Ok(kind != "manual")
    };
    let passes = ready(&page.borrow());
    let passes = told(ctx, passes)?;
    if page.borrow().raised(id).is_some() {
        return Ok(());
    }
    let key = Page::target_of(id);
    if !events::fire(ctx, page, key, &toggle("beforetoggle", true, by), true)? {
        return Ok(());
    }
    if passes {
        let from = by.or_else(|| page.borrow().parent_of(id));
        let others = page.borrow().passing(from);
        for other in others.into_iter().rev() {
            hide(ctx, page, other, None)?;
        }
    }
    {
        let mut p = page.borrow_mut();
        if ready(&p).is_err() || p.raised(id).is_some() {
            return Ok(());
        }
        if let Some(f) = p.outside.focused() {
            p.before.insert(id, f);
        }
        p.raise(id, Top::Popover);
        p.tell(id, toggle("toggle", true, by));
    }
    go_in(ctx, page, id, false)
}

/// Hide a popover.
pub(crate) fn hide(ctx: &mut Context, page: &This, id: NodeId, by: Option<NodeId>) -> JsResult<()> {
    if page.borrow().raised(id) != Some(Top::Popover) {
        return Ok(());
    }
    // Those opened from it go with it.
    let later = page.borrow().passing(Some(id));
    for other in later.into_iter().rev().filter(|o| *o != id) {
        hide(ctx, page, other, None)?;
    }
    let key = Page::target_of(id);
    events::fire(ctx, page, key, &toggle("beforetoggle", false, by), true)?;
    {
        let mut p = page.borrow_mut();
        if p.raised(id) != Some(Top::Popover) {
            return Ok(());
        }
        p.lower(id);
        p.tell(id, toggle("toggle", false, by));
    }
    go_back(ctx, page, id)
}

/// `element.togglePopover()`: returns whether it is shown then.
pub(crate) fn turn(
    ctx: &mut Context,
    page: &This,
    this: H<HTMLElement>,
    force: Option<bool>,
) -> JsResult<bool> {
    let id = page.borrow().node(this);
    let id = told(ctx, id)?;
    let is = page.borrow().raised(id) == Some(Top::Popover);
    match (is, force) {
        (true, None | Some(false)) => hide(ctx, page, id, None)?,
        (false, None | Some(true)) => show(ctx, page, id, None)?,
        (false, Some(false)) if page.borrow().popover_kind(id).is_none() => {
            return told(ctx, dom("NotSupportedError", "it is no popover"));
        }
        _ => {}
    }
    Ok(page.borrow().raised(id) == Some(Top::Popover))
}

/// Do what the attributes of a button say of a dialog or a popover (`popovertarget`, and
/// `command` with `commandfor`). Returns whether they say anything.
pub(crate) fn act(ctx: &mut Context, page: &This, button: NodeId) -> JsResult<bool> {
    let (target, command) = {
        let p = page.borrow();
        let target = p.target_of_button(button, "commandfor");
        (target, p.command_of(button))
    };
    if let (Some(target), Some(command)) = (target, command) {
        let mut e = Fired::plain("command")
            .with("source", Member::Node(button))
            .with("command", Member::Text(command.clone()));
        e.interface = "CommandEvent";
        e.cancelable = true;
        if !events::fire(ctx, page, Page::target_of(target), &e, true)? {
            return Ok(true);
        }
        let dialog = page.borrow().is_html(target, "dialog");
        let value = page.borrow().attribute_of(button, "value");
        match (&*command, dialog) {
            ("show-modal", true) => show_dialog(ctx, page, on(target), true)?,
            ("close", true) => close_dialog(ctx, page, target, value)?,
            ("request-close", true) => request_close(ctx, page, target, value)?,
            _ => by_button(ctx, page, target, button, command.strip_suffix("-popover"))?,
        }
        return Ok(true);
    }
    let (target, how) = {
        let p = page.borrow();
        let how = p.attribute_of(button, "popovertargetaction");
        (p.target_of_button(button, "popovertarget"), how)
    };
    let Some(target) = target else {
        return Ok(false);
    };
    let how = how.map(|h| h.to_ascii_lowercase());
    let known = how.as_deref().filter(|h| matches!(*h, "show" | "hide"));
    by_button(ctx, page, target, button, Some(known.unwrap_or("toggle")))?;
    Ok(true)
}

fn by_button(
    ctx: &mut Context,
    page: &This,
    target: NodeId,
    button: NodeId,
    how: Option<&str>,
) -> JsResult<()> {
    if page.borrow().popover_kind(target).is_none() {
        return Ok(());
    }
    let is = page.borrow().raised(target) == Some(Top::Popover);
    match (how, is) {
        (Some("toggle" | "show"), false) => show(ctx, page, target, Some(button)),
        (Some("toggle" | "hide"), true) => hide(ctx, page, target, Some(button)),
        _ => Ok(()),
    }
}

/// The reader pressed the button of the mouse at something: popovers that it is not in go.
pub(crate) fn touched(
    ctx: &mut Context,
    page: &This,
    at: Option<NodeId>,
    (x, y): (f64, f64),
) -> JsResult<()> {
    let all = page.borrow().passing(at);
    for id in all.into_iter().rev() {
        hide(ctx, page, id, None)?;
    }
    // A dialog that closes for a press beside it, which is on it too: on what is behind it.
    let beside = {
        let mut p = page.borrow_mut();
        let top = p.arena.borrow().top_layer().last();
        top.filter(|t| t.1 == Top::Modal && at == Some(t.0) && p.closed_by(t.0) == "any")
            .filter(|t| {
                let [left, top, w, h] = p.boxed(t.0).unwrap_or_default().placed;
                !((left..left + w).contains(&x) && (top..top + h).contains(&y))
            })
    };
    match beside {
        Some((id, _)) => request_close(ctx, page, id, None),
        None => Ok(()),
    }
}

/// The reader pressed Escape. Returns whether that was for something that is over the page.
pub(crate) fn escape(ctx: &mut Context, page: &This) -> JsResult<bool> {
    let top = {
        let p = page.borrow();
        let arena = p.arena.borrow();
        arena.top_layer().last()
    };
    match top {
        Some((id, Top::Modal)) => {
            if page.borrow().closed_by(id) != "none" {
                request_close(ctx, page, id, None)?;
            }
            Ok(true)
        }
        Some((id, Top::Popover)) if page.borrow().popover_kind(id) != Some("manual") => {
            hide(ctx, page, id, None)?;
            Ok(true)
        }
        _ => match leave(page) {
            Some(id) => done(ctx, page, id).map(|_| true),
            None => Ok(false),
        },
    }
}

// -- all there is for the page --------------------------------------------------
//
// The Fullscreen standard, but for one thing: "the screen" is the part of the window that
// shows the page (ADR 085). The tabs and the address stay until the reader sends them away.

/// The page is told that something changed, and then whoever asked for it.
fn done(ctx: &mut Context, page: &This, id: NodeId) -> JsResult<JsValue> {
    crate::runtime::as_a_task(ctx, page, move |ctx, page| {
        let change = Fired {
            bubbles: true,
            ..Fired::plain("fullscreenchange")
        };
        events::fire(ctx, page, Page::target_of(id), &change, false).map(drop)
    });
    let (promise, f) = JsPromise::new_pending(ctx);
    crate::runtime::tell_later(page, f.resolve.into(), Vec::new());
    Ok(promise.into())
}

/// `element.requestFullscreen()`.
pub(super) fn whole(ctx: &mut Context, page: &This, this: H<host::Element>) -> JsResult<JsValue> {
    let id = {
        let p = page.borrow();
        let id = p.node(this).map_err(|e| super::boa::host_error(ctx, e))?;
        let fits = p.is_connected_node(id) && p.raised(id).is_none_or(|t| t == Top::Whole);
        let asked = p.is_pressed() || p.arena.borrow().wholes().next().is_some();
        (fits && asked && !p.is_html(id, "dialog") && p.may_be_whole()).then_some(id)
    };
    let Some(id) = id else {
        return super::asks::denied(
            ctx,
            "the reader did not ask for that, or it cannot be shown",
        );
    };
    page.borrow_mut().raise(id, Top::Whole);
    done(ctx, page, id)
}

/// The one that is seen is where it was. Returns which that is.
fn leave(page: &This) -> Option<NodeId> {
    let mut p = page.borrow_mut();
    let id = p.arena.borrow().wholes().last()?;
    p.lower(id);
    Some(id)
}

/// `document.exitFullscreen()`.
pub(super) fn unwhole(ctx: &mut Context, page: &This) -> JsResult<JsValue> {
    match leave(page) {
        Some(id) => done(ctx, page, id),
        None => super::asks::denied(ctx, "nothing has all there is"),
    }
}

impl Page {
    /// Fire an event once the script that made it so is done.
    /// The `open` of a `<details>` was put there or taken away. The page is told of it once,
    /// however often that was. Of those with one name, one is open.
    pub(super) fn fold_changed(&mut self, id: NodeId, was: bool) {
        let open = self.attribute_of(id, "open").is_some();
        if open == was {
            return;
        }
        let mut event = unfolded(open);
        let at = self.asks.iter().position(
            |a| matches!(a, Ask::Tell { node, event } if *node == id && event.kind == "toggle"),
        );
        if let Some(Ask::Tell { event: first, .. }) = at.map(|at| self.asks.remove(at))
            && let Some(before) = first.members.into_iter().find(|m| m.0 == "oldState")
        {
            event.members.retain(|m| m.0 != "oldState");
            event.members.push(before);
        }
        self.tell(id, event);
        let name = self.attribute_of(id, "name").filter(|n| !n.is_empty());
        let Some(name) = name.filter(|_| open) else {
            return;
        };
        let others: Vec<NodeId> = {
            let arena = self.arena.borrow();
            let top = arena.ancestors(id).last().unwrap_or(id);
            let is = |n: &NodeId| {
                *n != id
                    && arena.get(*n).is_some_and(|d| d.is_html("details"))
                    && arena.attribute(*n, "name") == Some(&*name)
                    && arena.attribute(*n, "open").is_some()
            };
            arena.descendants(top).filter(is).collect()
        };
        for other in others {
            if let Some(open) = self.find_attribute(other, "open") {
                // There is one to take away.
                let _ = self.drop_attribute(other, &open);
            }
        }
    }

    fn tell(&mut self, node: NodeId, event: Fired) {
        self.ask(Ask::Tell {
            node,
            event: Box::new(event),
        });
    }

    /// What is a popover of another kind, or none any more, is not shown any more.
    pub(super) fn popover_kind_changed(&mut self, id: NodeId, old: Option<&str>) {
        let shown = self.raised(id) == Some(Top::Popover);
        if shown && old.map(kind_of) != self.popover_kind(id) {
            self.lower(id);
            self.tell(id, toggle("toggle", false, None));
        }
    }

    /// Whether something in the page can have all there is for it: not in a frame, which is
    /// a part of another page.
    pub(super) fn may_be_whole(&self) -> bool {
        self.within.is_none()
    }

    /// How the reader can close a dialog (`closedby`).
    pub(super) fn closed_by(&self, id: NodeId) -> &'static str {
        let value = self.attribute_of(id, "closedby").unwrap_or_default();
        let known = ["any", "closerequest", "none"];
        let known = known.into_iter().find(|k| k.eq_ignore_ascii_case(&value));
        let modal = self.raised(id) == Some(Top::Modal);
        known.unwrap_or(if modal { "closerequest" } else { "none" })
    }

    /// What a button asks of the element it names (`command`): one of the browser's own, or
    /// one that is the page's, with two dashes.
    pub(super) fn command_of(&self, id: NodeId) -> Option<String> {
        const KNOWN: [&str; 6] = [
            "toggle-popover",
            "show-popover",
            "hide-popover",
            "close",
            "request-close",
            "show-modal",
        ];
        let value = self.attribute_of(id, "command")?;
        let known = KNOWN.iter().find(|k| k.eq_ignore_ascii_case(&value));
        match known {
            Some(k) => Some((*k).to_owned()),
            None => Some(value).filter(|v| v.starts_with("--")),
        }
    }

    pub(super) fn button_target<T>(
        &self,
        this: H<T>,
        attribute: &'static str,
    ) -> R<Option<H<host::Element>>> {
        let id = self.node(this)?;
        Ok(self.target_of_button(id, attribute).map(on))
    }

    pub(super) fn set_button_target<T>(
        &mut self,
        this: H<T>,
        attribute: &'static str,
        value: Option<H<host::Element>>,
    ) -> R<()> {
        let id = self.node(this)?;
        match value {
            None => {
                self.targets.remove(&(id, attribute));
                self.drop_plain(this, attribute)
            }
            Some(v) => {
                let v = self.node(v)?;
                self.set_plain(this, attribute, "")?;
                self.targets.insert((id, attribute), v);
                Ok(())
            }
        }
    }
}
