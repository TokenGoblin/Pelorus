//! Files that the reader picks for a page (ADR 077), and sending more at once than fits in
//! one message.
//!
//! A page says that it would have files, and nothing else. Which they are is between the
//! reader and the window, and what comes back is their names and what is in them.

use std::sync::Arc;

use px_dom::form::Picked;
use px_dom::{Node, NodeId};
use px_ipc::page::{
    Chunk, FileFacts, FromPage, MAX_BODY_BYTES, MAX_CHUNK_BYTES, MAX_SENT_BYTES, PageId, Raw,
    ShortText,
};

use crate::view::View;

/// The most that the files picked at once are together.
const MOST: usize = 256 << 20;

/// Files that are on their way to a field.
pub(crate) struct Coming {
    /// Otherwise they were dropped somewhere, and the page sees to them.
    field: Option<NodeId>,
    files: Vec<(FileFacts, Vec<u8>)>,
    size: usize,
}

/// What an element that has files picked for it asks for, if it is one.
fn wants(node: &Node) -> Option<(bool, ShortText)> {
    let is_one = node.is_html("input")
        && node
            .attribute("type")
            .is_some_and(|t| t.trim().eq_ignore_ascii_case("file"))
        && node.attribute("disabled").is_none();
    let accept = node.attribute("accept").unwrap_or_default().to_owned();
    is_one.then(|| {
        let many = node.attribute("multiple").is_some();
        (many, ShortText::truncated(accept))
    })
}

impl View {
    /// Ask for files where this is a field for them. Returns whether it is.
    pub(crate) fn choose(&mut self, field: NodeId) -> bool {
        let asks = self.live.doc.as_ref().and_then(|d| {
            let arena = d.arena.borrow();
            wants(arena.get(field)?)
        });
        let Some((many, accept)) = asks else {
            return false;
        };
        self.await_files(Some(field));
        let page = self.id;
        self.out.push(FromPage::Choose { page, many, accept });
        true
    }

    pub(crate) fn await_files(&mut self, field: Option<NodeId>) {
        self.coming = Some(Coming {
            field,
            files: Vec::new(),
            size: 0,
        });
    }

    /// The field for files that something is, or is the label of.
    pub(crate) fn wants_files(&self, node: NodeId) -> Option<NodeId> {
        let arena = self.live.doc.as_ref()?.arena.borrow();
        wants(arena.get(node)?).map(|_| node)
    }

    /// The next piece of what the reader picked.
    pub(crate) fn picked(&mut self, begins: Option<FileFacts>, bytes: &[u8], last: bool) {
        let Some(coming) = &mut self.coming else {
            return;
        };
        coming.files.extend(begins.map(|f| (f, Vec::new())));
        coming.size += bytes.len();
        if let Some((_, all)) = coming.files.last_mut()
            && coming.size <= MOST
        {
            all.extend_from_slice(bytes);
        }
        if !last {
            return;
        }
        let Some(Coming { field, files, size }) = self.coming.take() else {
            return;
        };
        let files = if size > MOST { Vec::new() } else { files };
        if size > MOST && field.is_some() {
            return;
        }
        let files: Vec<Picked> = files
            .into_iter()
            .map(|(f, bytes)| Picked {
                name: f.name.into_string(),
                kind: f.kind.into_string(),
                modified_ms: f.modified_ms,
                bytes: Arc::from(bytes),
            })
            .collect();
        let brought = self.carrying.is_some();
        let Some(field) = field else {
            self.dropped(&files);
            return;
        };
        if brought {
            let left = self.dropped(&files);
            let many = self.live.doc.as_ref().is_some_and(|d| {
                let arena = d.arena.borrow();
                arena.get(field).and_then(wants).is_some_and(|w| w.0)
            });
            if !left || files.is_empty() || files.len() > 1 && !many {
                return;
            }
        }
        if self.scripts.is_some() {
            self.with_scripts(|h| h.picked(field, files));
        } else if !files.is_empty()
            && let Some(f) = self.live.controls()
        {
            f.hold(field, |forms| {
                if let Some(c) = forms.get_mut(field) {
                    c.take_files(files);
                }
            });
            self.live.restyle();
        }
    }
}

/// Say what does not fit in one message before it, in pieces. Returns the rest. Of what is
/// too much altogether it is so much that the window sees that, which sends none of it.
pub(crate) fn in_pieces(
    page: PageId,
    mut body: Vec<u8>,
) -> Option<(Vec<FromPage>, Raw<MAX_BODY_BYTES>)> {
    body.truncate(MAX_SENT_BYTES + 1);
    if body.len() <= MAX_BODY_BYTES {
        return Some((Vec::new(), Raw::new(body).ok()?));
    }
    let mut pieces = body.chunks(MAX_CHUNK_BYTES);
    let end = Raw::new(pieces.next_back()?.to_vec()).ok()?;
    let mut before = Vec::new();
    for piece in pieces {
        let bytes: Chunk = Raw::new(piece.to_vec()).ok()?;
        before.push(FromPage::Sends { page, bytes });
    }
    Some((before, end))
}
