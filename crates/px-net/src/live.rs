//! Answers that go on: what a server says bit by bit, for as long as it likes, is handed
//! over as it comes (`fetch` with a body that is read as a stream, `EventSource`).
//!
//! What a page may see of an answer is decided by how the answer begins, before the first
//! byte of its body is passed on, by the checks that every other answer goes through. One
//! that must be whole to be checked (`integrity`), one that can be kept for the next time and
//! one that is packed are waited for as ever.

use std::io::Write;
use std::sync::Arc;

use px_websec::cors::Header;

use crate::http1::{Framing, ResponseHead};
use px_websec::cors::Tainting;

/// What a page may know of an answer that has begun.
#[derive(Clone, Debug)]
pub struct Begun {
    pub tainting: Tainting,
    pub status: u16,
    pub url: String,
    pub redirected: bool,
    pub headers: Vec<Header>,
}

/// Somebody who reads an answer while it comes.
pub trait Live: Send + Sync {
    /// It has begun, and this is where the rest goes.
    fn begins(&self, begun: Begun) -> Box<dyn Write + Send>;
}

/// What an answer may be that nobody waits for the end of.
const GOES_ON: &[&str] = &[
    "text/event-stream",
    "text/x-component",
    "application/x-ndjson",
    "application/ndjson",
    "application/jsonl",
    "application/json-seq",
    "application/stream+json",
    "multipart/mixed",
];

/// Whether an answer that begins like this is one to hand over as it comes.
pub(crate) fn goes_on(head: &ResponseHead) -> bool {
    let kind = head.header("content-type").unwrap_or_default();
    let kind = kind.split(';').next().unwrap_or_default().trim();
    let known = GOES_ON.iter().any(|k| k.eq_ignore_ascii_case(kind));
    let unkept = || {
        let said = head.header("cache-control").unwrap_or_default();
        said.to_ascii_lowercase().contains("no-store")
    };
    let open = !matches!(head.framing, Framing::Length(_) | Framing::Empty);
    (200..300).contains(&head.status) && open && !crate::save::is_coded(head) && (known || unkept())
}

/// Where the body of an answer goes that the page may not have.
pub(crate) struct Nowhere;

impl Write for Nowhere {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("the page may not have it"))
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// [`Live`], as a request carries it.
pub type Reader = Arc<dyn Live>;

impl std::fmt::Debug for dyn Live {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Live")
    }
}
