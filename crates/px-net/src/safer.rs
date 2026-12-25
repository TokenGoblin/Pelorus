//! Asking for an `http` page over `https` first (ADR 105).
//!
//! Most links that still say `http` lead to sites that have long been there over `https`, and
//! the first request of each would go out for anyone to read and to change. So the page is asked
//! for the safe way first, and as the link has it only when it is not there. That is never done
//! the other way round: an `https` address is not asked for over `http`, whatever comes of it
//! (invariant 8).

use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use px_websec::origin::{Host, Url};

use crate::browse::{Ask, Coming, Document};
use crate::fetch::FetchError;
use crate::psl::PublicSuffixList;
use crate::save::{Answer, Taker};
use crate::secure::State;

/// How long a site that says nothing over `https` is waited for. Some only drop what comes.
pub(crate) const PATIENCE: Duration = Duration::from_secs(3);

/// How often a site may lead from `https` to `http` on the way to one page (ADR 108).
pub(crate) const LED: usize = 4;

/// Names that are nobody's on the internet (RFC 6761, 6762 and 8375, and `internal`): what is
/// there is in the reader's own house if anywhere, and hardly has a certificate.
const NOBODYS: [&str; 8] = [
    "local",
    "localhost",
    "internal",
    "home.arpa",
    "test",
    "example",
    "invalid",
    "onion",
];

/// The address to ask for in place of the one in `ask`, and its host, if it is an `http` page
/// that may be there over `https`.
pub(crate) fn instead(
    ask: &Ask,
    state: &State,
    psl: &PublicSuffixList,
) -> Option<(String, String)> {
    // What is sent is sent once, and what is in a frame goes by its page.
    if ask.as_it_is || ask.post.is_some() || ask.frame.is_some() {
        return None;
    }
    let url = Url::parse(&ask.url)?;
    if url.scheme() != "http" || url.effective_port() != Some(80) {
        return None;
    }
    let Host::Domain(host) = url.host()? else {
        return None;
    };
    let within = |name: &&str| {
        let rest = host.strip_suffix(*name);
        rest.is_some_and(|r| r.is_empty() || r.ends_with('.'))
    };
    if NOBODYS.iter().any(within) {
        return None;
    }
    psl.registrable_domain(host)?;
    if state.is_plain(host) {
        return None;
    }
    Some((url.upgraded_to_https()?.serialize(false), host.clone()))
}

/// Whether what went wrong says that the site is not there over `https`.
pub(crate) fn is_not_there(why: &FetchError) -> bool {
    matches!(
        why,
        FetchError::Connect(_)
            | FetchError::Tls(_)
            | FetchError::Protocol(_)
            | FetchError::Encoding(_)
            | FetchError::Io(_)
    )
}

/// A [`Taker`], or somebody who shows a page while it comes, that is watched for whether it took
/// anything: then the answer was there, and is not asked for twice.
pub(crate) struct Seen<T: ?Sized> {
    by: Arc<T>,
    begun: AtomicBool,
}

impl<T: ?Sized> Seen<T> {
    pub(crate) fn new(by: Arc<T>) -> Seen<T> {
        Seen {
            by,
            begun: AtomicBool::new(false),
        }
    }

    pub(crate) fn has_begun(&self) -> bool {
        self.begun.load(Ordering::Relaxed)
    }
}

impl Coming for Seen<dyn Coming> {
    fn begins(&self, page: Document) -> Option<Box<dyn Write + Send>> {
        let into = self.by.begins(page)?;
        self.begun.store(true, Ordering::Relaxed);
        Some(into)
    }
}

impl Taker for Seen<dyn Taker> {
    fn take(&self, answer: &Answer<'_>) -> Option<Box<dyn Write + Send>> {
        let into = self.by.take(answer)?;
        self.begun.store(true, Ordering::Relaxed);
        Some(into)
    }
}
