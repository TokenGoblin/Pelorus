//! What one pass over a document has found out and may be asked again.
//!
//! How wide a box wants to be is asked by every box around it that is as wide as its
//! content, and its content is split into lines and boxes both to answer that and to lay
//! it out. None of it changes while a document is laid out, and none of it outlives that.

use std::cell::RefCell;

use px_dom::NodeId;
use style::properties::ComputedValues;

use crate::block::{Content, Intrinsic};
use crate::quick::Map;
use crate::text::TextStyle;

#[derive(Default)]
struct Known {
    /// By where the style is, which is there until the pass is over: layout reads styles
    /// and makes none.
    styles: Map<usize, TextStyle>,
    /// Of an element, and whether that is without what it says of its own width.
    intrinsic: Map<(NodeId, bool), Intrinsic>,
    content: Map<NodeId, Vec<Content>>,
}

thread_local! {
    static KNOWN: RefCell<Option<Known>> = const { RefCell::new(None) };
}

/// A pass over a document, from its start until this is dropped.
pub(crate) struct Pass(());

impl Pass {
    pub(crate) fn begin() -> Self {
        crate::text::begin_pass();
        KNOWN.set(Some(Known::default()));
        Pass(())
    }
}

impl Drop for Pass {
    fn drop(&mut self) {
        KNOWN.set(None);
        crate::text::end_pass();
    }
}

fn known<T>(ask: impl FnOnce(&mut Known) -> Option<T>) -> Option<T> {
    KNOWN.with_borrow_mut(|k| k.as_mut().and_then(ask))
}

/// The text properties of `style`, which `read` finds.
pub(crate) fn text_style(style: &ComputedValues, read: impl FnOnce() -> TextStyle) -> TextStyle {
    let at = std::ptr::from_ref(style).addr();
    if let Some(had) = known(|k| k.styles.get(&at).copied()) {
        return had;
    }
    let found = read();
    known(|k| k.styles.insert(at, found));
    found
}

/// How wide `node`'s margin box wants to be, if that was found before: as it says itself, or
/// as its content does (`bare`).
pub(crate) fn intrinsic(node: NodeId, bare: bool) -> Option<Intrinsic> {
    known(|k| k.intrinsic.get(&(node, bare)).copied())
}

pub(crate) fn keep_intrinsic(node: NodeId, bare: bool, size: Intrinsic) {
    known(|k| k.intrinsic.insert((node, bare), size));
}

/// Everything [`intrinsic`] knows, for the next pass.
pub(crate) fn widths() -> Map<(NodeId, bool), Intrinsic> {
    known(|k| Some(std::mem::take(&mut k.intrinsic))).unwrap_or_default()
}

/// What another pass found that holds in this one.
pub(crate) fn recall(all: impl Iterator<Item = ((NodeId, bool), Intrinsic)>) {
    known(|k| {
        k.intrinsic.extend(all);
        Some(())
    });
}

/// The content of `node`, if it was split up before. It is given out once.
pub(crate) fn content(node: NodeId) -> Option<Vec<Content>> {
    known(|k| k.content.remove(&node))
}

pub(crate) fn keep_content(node: NodeId, content: Vec<Content>) {
    known(|k| k.content.insert(node, content));
}
