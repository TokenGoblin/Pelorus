//! Answers that are saved and not shown (HTML "handle as a download").
//!
//! Whether to is known when the answer's head has arrived, and by whoever shows pages:
//! a navigation carries a [`Taker`], which is asked then. One that takes the answer
//! gives back where its body is to go, and the transport writes it there as it comes,
//! so that a file larger than memory can be saved. Every check that comes before a
//! request comes before one of these too; what a check after it refuses, the load
//! reports, and the taker is to throw away what it was given.

use std::io::{self, Write};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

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
    /// What has been taken, and how much of it came.
    pub(crate) half: Arc<Mutex<Option<Half>>>,
}

/// A body that began to be saved, for as long as it may have to be asked for the rest.
pub(crate) struct Half {
    to: Box<dyn Write + Send>,
    got: u64,
    /// The answer that it began with.
    head: ResponseHead,
}

/// The rest of a body that broke off.
pub(crate) struct Rest {
    pub(crate) got: u64,
    /// What tells that it is still the same one: the server's mark for it, or when it changed.
    pub(crate) mark: String,
}

/// Writes to a [`Half`].
struct Pen(Arc<Mutex<Option<Half>>>);

impl Write for Pen {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut half = held(&self.0);
        let half = half.as_mut().ok_or(io::ErrorKind::BrokenPipe)?;
        half.to.write_all(bytes)?;
        half.got = half.got.saturating_add(bytes.len() as u64);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut half = held(&self.0);
        half.as_mut().ok_or(io::ErrorKind::BrokenPipe)?.to.flush()
    }
}

fn held(half: &Mutex<Option<Half>>) -> MutexGuard<'_, Option<Half>> {
    half.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether an answer is what comes after the first `got` bytes of the body that `head` began.
fn goes_on(answer: &ResponseHead, got: u64, head: &ResponseHead) -> bool {
    let range = answer.header("content-range").unwrap_or_default().trim();
    let of = |text: &str| -> Option<(u64, u64, String)> {
        let (unit, range) = text.split_once(' ')?;
        let (part, whole) = range.trim().split_once('/')?;
        let (first, last) = part.split_once('-')?;
        let number = |t: &str| t.trim().parse::<u64>().ok();
        let is_known = unit.eq_ignore_ascii_case("bytes");
        is_known.then_some(())?;
        Some((number(first)?, number(last)?, whole.trim().to_owned()))
    };
    let Some((first, last, whole)) = of(range) else {
        return false;
    };
    // To the end of what it was, and no longer or shorter than that.
    let long = match head.framing {
        crate::http1::Framing::Length(n) => Some(n),
        _ => whole.parse().ok(),
    };
    answer.status == 206
        && !is_coded(answer)
        && first == got
        && long.is_some_and(|n| last.checked_add(1) == Some(n))
        && (whole == "*" || long == whole.parse().ok())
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
        let mut half = held(&self.half);
        if let Some(h) = &*half {
            // It may be better in a while.
            if head.status >= 500 || head.status == 429 {
                return None;
            }
            // Of anything else nothing is written: what is there is half of something.
            let pen = goes_on(head, h.got, &h.head).then(|| Pen(Arc::clone(&self.half)));
            return Some(match pen {
                Some(pen) => Box::new(pen),
                None => Box::new(Pen(Arc::default())),
            });
        }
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
        let to = self.by.take(&Answer {
            url: &self.url,
            content_type,
            attachment: disposition.attachment,
            name: file_name(&disposition, &self.url, content_type),
            length,
            plaintext: self.plaintext,
        })?;
        *half = Some(Half {
            to,
            got: 0,
            head: head.clone(),
        });
        Some(Box::new(Pen(Arc::clone(&self.half))))
    }

    /// How much is here of a body that broke off, if a server can be asked for the rest of
    /// it (RFC 9110 section 14).
    pub(crate) fn rest(&self) -> Option<Rest> {
        let half = held(&self.half);
        let h = half.as_ref()?;
        let head = &h.head;
        let refuses = head
            .header("accept-ranges")
            .is_some_and(|r| r.trim().eq_ignore_ascii_case("none"));
        if h.got == 0 || head.status != 200 || is_coded(head) || refuses {
            return None;
        }
        // One that is only much the same (`W/`) will not do.
        let tag = head.header("etag").map(str::trim);
        let tag = tag.filter(|t| t.starts_with('"'));
        let mark = tag.or_else(|| head.header("last-modified").map(str::trim))?;
        Some(Rest {
            got: h.got,
            mark: mark.to_owned(),
        })
    }

    /// The answer that it began with, if all of it is here now.
    pub(crate) fn whole(&self) -> Option<ResponseHead> {
        let half = held(&self.half);
        let h = half.as_ref()?;
        let is_whole = match h.head.framing {
            crate::http1::Framing::Length(n) => n == h.got,
            _ => true,
        };
        is_whole.then(|| h.head.clone())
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
