//! Answers that are saved and not shown (HTML "handle as a download").
//!
//! Whether to is known when the answer's head has arrived, and by whoever shows pages:
//! a navigation carries a [`Taker`], which is asked then. One that takes the answer
//! gives back where its body is to go, and the transport writes it there as it comes,
//! so that a file larger than memory can be saved. Every check that comes before a
//! request comes before one of these too; what a check after it refuses, the load
//! reports, and the taker is to throw away what it was given.

use std::io::Write;
use std::sync::Arc;

use crate::disposition::{Disposition, file_name};
use crate::http1::ResponseHead;

/// An answer that has begun, as a [`Taker`] is asked about it.
#[derive(Debug)]
pub struct Answer<'a> {
    /// The address it came from.
    pub url: &'a str,
    /// Its `Content-Type`.
    pub content_type: Option<&'a str>,
    /// Its site says that it is to be saved and not shown.
    pub attachment: bool,
    /// What to call it: a name, whatever its site says (see [`crate::disposition`]).
    pub name: String,
    /// How long it is, if it says so.
    pub length: Option<u64>,
    /// It came over plaintext, where anyone on the way could have changed it.
    pub plaintext: bool,
}

/// Decides whether an answer is saved.
pub trait Taker: Send + Sync {
    /// Where the body of `answer` is to go, or `None` for it to be shown.
    fn take(&self, answer: &Answer<'_>) -> Option<Box<dyn Write + Send>>;
}

/// A request's [`Taker`], and what is known of the request.
#[derive(Clone)]
pub struct Take {
    pub(crate) url: String,
    pub(crate) plaintext: bool,
    /// The link was for saving, under this name if it is not empty.
    pub(crate) named: Option<String>,
    pub(crate) by: Arc<dyn Taker>,
}

impl std::fmt::Debug for Take {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Take")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

impl Take {
    /// Ask about the answer that begins with `head`. Only one that is what was asked
    /// for can be saved: an error is a page to read.
    pub(crate) fn offer(&self, head: &ResponseHead) -> Option<Box<dyn Write + Send>> {
        if !(200..300).contains(&head.status) {
            return None;
        }
        let content_type = head.content_type();
        let content_type = content_type.as_deref();
        let mut disposition = head
            .header("content-disposition")
            .map(Disposition::parse)
            .unwrap_or_default();
        if let Some(name) = &self.named {
            disposition.attachment = true;
            // What the site calls it goes first.
            let theirs = disposition.name.take();
            disposition.name = theirs.or_else(|| Some(name.clone()).filter(|n| !n.is_empty()));
        }
        let length = match head.framing {
            crate::http1::Framing::Length(n) if !is_coded(head) => Some(n),
            _ => None,
        };
        self.by.take(&Answer {
            url: &self.url,
            content_type,
            attachment: disposition.attachment,
            name: file_name(&disposition, &self.url, content_type),
            length,
            plaintext: self.plaintext,
        })
    }
}

/// Whether the body is to be decoded before it is what was asked for. A server that
/// sends a `.gz` file and says that `gzip` is its *coding* means the file, and other
/// browsers save it as it is.
pub(crate) fn is_coded(head: &ResponseHead) -> bool {
    let archive = matches!(
        head.content_type()
            .and_then(|c| c.split(';').next().map(str::to_owned))
            .map(|c| c.trim().to_ascii_lowercase())
            .as_deref(),
        Some(
            "application/gzip"
                | "application/x-gzip"
                | "application/x-gunzip"
                | "application/x-tar"
                | "application/x-compressed-tar"
                | "application/x-tgz"
        )
    );
    head.codings()
        .flat_map(|f| f.split(','))
        .map(str::trim)
        .any(|c| {
            !c.is_empty()
                && !c.eq_ignore_ascii_case("identity")
                && !(archive && matches!(c.to_ascii_lowercase().as_str(), "gzip" | "x-gzip"))
        })
}
