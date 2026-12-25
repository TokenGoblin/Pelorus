//! Answers that go on: what a server says bit by bit, for as long as it likes, is handed
//! over as it comes (`fetch` with a body that is read as a stream, `EventSource`).
//!
//! What a page may see of an answer is decided by how the answer begins, before the first
//! byte of its body is passed on, by the checks that every other answer goes through. One
//! that must be whole to be checked (`integrity`) and one that can be kept for the next time
//! are waited for as ever.
//!
//! A page is shown while it comes, too ([`Page`]). It is also kept as it comes, for the next
//! time, and what has come when a connection breaks is what there is.

use std::io::Write;
use std::sync::Arc;

use px_websec::cors::Header;

use crate::http1::{Framing, ResponseHead};
use crate::secure::{DocumentFacts, ResponseView};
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

/// Where an answer goes while it comes.
pub enum Ear {
    /// All of it goes there, and is kept nowhere else.
    All(Box<dyn Write + Send>),
    /// It goes there too, for as long as that takes it.
    Also(Box<dyn Write + Send>),
}

/// Somebody who shows a page while it comes.
pub(crate) trait Page: Send + Sync {
    /// It has begun like this, and everything that its beginning decides is decided. `None` to
    /// wait for all of it.
    fn begins(&self, view: ResponseView, facts: DocumentFacts) -> Option<Box<dyn Write + Send>>;
}

impl std::fmt::Debug for dyn Page {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Page")
    }
}

/// Whether the answer that begins like this is a page that can be shown while it comes.
pub(crate) fn is_page(head: &ResponseHead) -> bool {
    let kind = head.header("content-type").unwrap_or_default();
    let kind = kind.split(';').next().unwrap_or_default().trim();
    let html = ["text/html", "application/xhtml+xml"];
    let html = html.iter().any(|k| k.eq_ignore_ascii_case(kind));
    html && (200..300).contains(&head.status) && !matches!(head.status, 204 | 205)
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

/// Whether an answer to `method` that begins like this is one to hand over as it comes.
pub(crate) fn goes_on(method: &str, head: &ResponseHead) -> bool {
    let kind = head.header("content-type").unwrap_or_default();
    let kind = kind.split(';').next().unwrap_or_default().trim();
    let known = GOES_ON.iter().any(|k| k.eq_ignore_ascii_case(kind));
    let unkept = || {
        let said = head.header("cache-control").unwrap_or_default();
        // What says none of these is good for no time and cannot be asked about (`cache::put`).
        let says = ["cache-control", "expires", "etag", "last-modified"];
        method != "GET"
            || said.to_ascii_lowercase().contains("no-store")
            || says.iter().all(|n| head.header(n).is_none())
    };
    let open = !matches!(head.framing, Framing::Length(_) | Framing::Empty);
    (200..300).contains(&head.status) && open && (known || unkept())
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http1::Header;

    #[test]
    fn what_cannot_be_kept_is_not_waited_for() {
        let of = |method: &str, framing, headers: &[(&str, &str)]| {
            let header = |(n, v): &(&str, &str)| Header {
                name: (*n).to_owned(),
                value: (*v).to_owned(),
            };
            let head = ResponseHead {
                status: 200,
                headers: headers.iter().map(header).collect(),
                framing,
                persistent: true,
            };
            goes_on(method, &head)
        };
        let text = ("content-type", "text/plain; charset=utf-8");
        assert!(of("POST", Framing::Chunked, &[text, ("etag", "1")]));
        assert!(of("GET", Framing::Chunked, &[text]));
        assert!(of(
            "GET",
            Framing::Chunked,
            &[text, ("cache-control", "no-store")]
        ));
        assert!(of(
            "GET",
            Framing::Chunked,
            &[("content-type", "text/event-stream"), ("etag", "1")]
        ));
        assert!(!of(
            "GET",
            Framing::Chunked,
            &[text, ("cache-control", "max-age=9")]
        ));
        assert!(!of("GET", Framing::Chunked, &[text, ("etag", "1")]));
        assert!(!of("POST", Framing::Length(9), &[text]));
        assert!(of(
            "POST",
            Framing::Chunked,
            &[text, ("content-encoding", "br")]
        ));
    }
}
