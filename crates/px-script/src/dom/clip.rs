//! What a page puts on the clipboard: `navigator.clipboard.writeText()` and
//! `document.execCommand('copy')` (Clipboard API and events; ADR 092).
//!
//! It is what a button for copying a code or an address does, so it takes a press of the
//! reader in the page, and the window says each time what is there now. Nothing here reads
//! the clipboard, and what the reader copies themselves is not the page's to change
//! ([`super::transfer`]).

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::object::builtins::JsPromise;
use boa_engine::{Context, JsResult, JsValue};

use super::events::{self, Fired, Member};
use super::host;
use super::transfer::{Carried, Carry};
use super::{Ask, Page, R, boa};

type This = Rc<RefCell<Page>>;

impl Page {
    /// Whether it may: the reader has pressed something in it just now, and it is in no
    /// other page.
    fn may_clip(&self) -> bool {
        self.is_pressed() && self.within.is_none()
    }

    /// Where a copy would be told of, and what is selected there: in the field that has the
    /// keyboard, or else in the page.
    fn what_to_copy(&mut self) -> R<(px_dom::NodeId, String)> {
        let top = self.document_node();
        let focused = self.focused_in(top);
        let field =
            focused.filter(|n| self.is_html(*n, "textarea") || self.input_type(*n) == "text");
        if let Some(id) = field {
            let (start, end) = self.selection(id);
            let units: Vec<u16> = self.text_held(id).encode_utf16().collect();
            let text = String::from_utf16_lossy(units.get(start..end).unwrap_or_default());
            return Ok((id, text));
        }
        let selection = self.single("Selection");
        let text = host::SelectionHost::stringifier(self, selection)?;
        let at = self.selected_ends().map(|(start, ..)| start.node());
        let element = at.and_then(|n| {
            let arena = self.arena.borrow();
            std::iter::once(n)
                .chain(arena.ancestors(n))
                .find(|n| arena.get(*n).is_some_and(px_dom::Node::is_element))
        });
        Ok((element.or(focused).unwrap_or(top), text))
    }
}

/// `writeText()`.
pub(super) fn write(ctx: &mut Context, page: &This, text: String) -> JsResult<JsValue> {
    if !page.borrow().may_clip() {
        return super::asks::refused(ctx, "NotAllowedError", "the reader did not ask for that");
    }
    page.borrow_mut().ask(Ask::Clip(text));
    Ok(JsPromise::resolve(JsValue::undefined(), ctx)?.into())
}

/// `readText()`: what is there is no page's.
pub(super) fn read(ctx: &mut Context) -> JsResult<JsValue> {
    super::asks::refused(
        ctx,
        "NotAllowedError",
        "what is on the clipboard is the reader's",
    )
}

/// `execCommand('copy')`. The page is told, and may give something else than what is selected.
pub(super) fn copy(ctx: &mut Context, page: &This) -> JsResult<bool> {
    if !page.borrow().may_clip() {
        return Ok(false);
    }
    let found = page.borrow_mut().what_to_copy();
    let (at, selected) = found.map_err(|e| boa::host_error(ctx, e))?;
    let mut given = Carried::default();
    let key = page.borrow_mut().carried(&given, Carry::Begins);
    let event =
        Fired::of("ClipboardEvent", "copy").with("clipboardData", Member::Of(key, "DataTransfer"));
    let left = events::fire(ctx, page, Page::target_of(at), &event, false)?;
    page.borrow_mut().carry_on(key, &mut given);
    let text = if left {
        selected
    } else {
        given.text().unwrap_or_default().to_owned()
    };
    if text.is_empty() {
        return Ok(!left);
    }
    page.borrow_mut().ask(Ask::Clip(text));
    Ok(true)
}
