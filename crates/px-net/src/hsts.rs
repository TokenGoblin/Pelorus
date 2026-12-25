//! The HSTS preload list: hosts that must never be reached over plaintext.
//!
//! # What the preload list is actually for
//!
//! A `Strict-Transport-Security` header only protects the *second* visit. The
//! first request to a host goes out before any header has been seen, and if it
//! goes out over plaintext it is interceptable — the sslstrip position, where
//! an attacker on the path rewrites the response and the user never sees a
//! padlock they were not shown.
//!
//! The preload list is the only thing that closes that window. It is the set
//! of hosts a browser knows, before contacting them at all, that plaintext is
//! never correct for.
//!
//! # Refusing rather than upgrading
//!
//! HSTS is specified as an *upgrade*: rewrite `http://` to `https://` and
//! proceed. This module reports, and [`crate::fetch`] refuses. Upgrading inside
//! the fetch would change the origin — scheme and port are both part of it —
//! and therefore change the partition the request belongs to, after the caller
//! had already built a key for the other one. A request that silently moves
//! between partitions is worse than one that fails loudly.
//!
//! So the caller consults [`PreloadList::requires_https`] *before* building the
//! key, and [`PreloadList::upgrade`] gives it the origin it should have used.
//! Same outcome, with the partition decision made where it can be seen.
//!
//! # Matching rules
//!
//! An entry is either an exact host, or — written with a leading `.` — a host
//! and everything under it. `example.com` matches only `example.com`;
//! `.example.com` matches `example.com`, `a.example.com` and `a.b.example.com`.
//! Nothing matches across a label boundary: `notexample.com` is not covered by
//! `.example.com`, which is the bug a naive suffix comparison produces.

use std::borrow::Cow;
use std::cmp::Ordering;

use crate::partition::Origin;

/// The preloaded hosts: a line for each, in order, as they are shipped. A list with a hundred
/// thousand of them is looked into where it is and never taken apart, since that would be half
/// of what the network's process has to do before the first page.
#[derive(Debug, Default)]
pub struct PreloadList {
    /// Lower case, sorted by bytes, without anything else. One that begins with `.` covers what
    /// is below it as well.
    text: Cow<'static, str>,
}

const SHIPPED: &str = include_str!("../../../data/hsts_preload.txt");

/// Why a list could not be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreloadError {
    /// The list held no entries. An empty list is not a permissive one, it is
    /// a broken one — and it would silently remove first-visit protection from
    /// every host at once.
    Empty,
}

impl std::fmt::Display for PreloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => write!(f, "the HSTS preload list contained no entries"),
        }
    }
}

impl std::error::Error for PreloadError {}

/// Whether a list has nothing but hosts in lower case, in order and each on a line.
fn is_as_shipped(text: &str) -> bool {
    let mut last = "";
    text.split_terminator('\n').all(|line| {
        let is_host = |b: u8| b > b' ' && b != b'#' && !b.is_ascii_uppercase();
        let goes = line > last && line != "." && line.bytes().all(is_host);
        last = line;
        goes
    })
}

impl PreloadList {
    /// Parse the shipped form: one host per line, `.` prefix for subdomains. A host that is
    /// there both ways covers what is below it: widening protection on ambiguous data is the
    /// safe direction, and narrowing it would silently drop hosts.
    pub fn parse(text: impl Into<Cow<'static, str>>) -> Result<Self, PreloadError> {
        let mut text = text.into();
        if !is_as_shipped(&text) {
            let clean = |line: &str| {
                let line = line.trim();
                let is_host = !matches!(line, "" | ".") && !line.starts_with('#');
                is_host.then(|| line.to_ascii_lowercase())
            };
            let mut hosts: Vec<String> = text.lines().filter_map(clean).collect();
            hosts.sort();
            hosts.dedup();
            text = hosts.join("\n").into();
        }
        if text.is_empty() {
            return Err(PreloadError::Empty);
        }
        Ok(Self { text })
    }

    /// The one that comes with the browser. That it is as [`PreloadList::parse`] would have it
    /// is seen to by a test, and not each time that the browser starts.
    #[must_use]
    pub fn shipped() -> Self {
        Self {
            text: SHIPPED.into(),
        }
    }

    /// How many hosts are preloaded.
    pub fn len(&self) -> usize {
        self.text.lines().count()
    }

    /// Whether the list is empty. Never true for a list from [`Self::parse`].
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Whether this is one of its lines.
    fn has(&self, line: &str) -> bool {
        let bytes = self.text.as_bytes();
        let (mut from, mut to) = (0, bytes.len());
        while from < to {
            // The line that the middle is in.
            let half = from + (to - from) / 2;
            let before = bytes.get(from..half).unwrap_or_default();
            let start = before
                .iter()
                .rposition(|b| *b == b'\n')
                .map_or(from, |n| from + n + 1);
            let rest = bytes.get(start..to).unwrap_or_default();
            let long = rest.iter().position(|b| *b == b'\n').unwrap_or(rest.len());
            let here = rest.get(..long).unwrap_or_default();
            match here.cmp(line.as_bytes()) {
                Ordering::Equal => return true,
                Ordering::Less => from = start + long + 1,
                Ordering::Greater => to = start,
            }
        }
        false
    }

    /// Whether `host` must be reached over HTTPS.
    ///
    /// Walks the host upward one label at a time. The exact host matches
    /// whichever form it was listed as; a parent matches only if that parent
    /// covers subdomains. Stepping label by label rather than comparing
    /// suffixes is what stops `notexample.com` matching `.example.com`.
    pub fn requires_https(&self, host: &str) -> bool {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        if host.is_empty() {
            return false;
        }

        // With a dot before it, each parent is there as its line has it.
        let dotted = format!(".{host}");
        if self.has(&host) || self.has(&dotted) {
            return true;
        }
        let mut rest = host.as_str();
        while let Some(at) = rest.find('.') {
            let parent = rest.get(at..).unwrap_or_default();
            if parent.len() < 2 {
                break;
            }
            if self.has(parent) {
                return true;
            }
            rest = parent.get(1..).unwrap_or_default();
        }
        false
    }

    /// The origin the caller should have used, if this one is preloaded and
    /// plaintext.
    ///
    /// Returns `None` when the origin is already secure or not preloaded —
    /// that is, when there is nothing to correct.
    pub fn upgrade(&self, origin: &Origin) -> Option<Origin> {
        if origin.is_secure() || !self.requires_https(origin.host()) {
            return None;
        }
        // Port 80 becomes 443; a non-default port is kept, because a host
        // deliberately served on 8080 is not served on 8443 by implication.
        let port = if origin.port() == 80 {
            443
        } else {
            origin.port()
        };
        Origin::new("https", origin.host(), port)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list() -> Option<PreloadList> {
        PreloadList::parse(".example.com\nexact.test\n.co.uk\n").ok()
    }

    #[test]
    fn an_exact_entry_matches_only_itself() {
        let list = list().expect("a valid list");
        assert!(list.requires_https("exact.test"));
        assert!(
            !list.requires_https("sub.exact.test"),
            "an entry without a leading dot must not cover subdomains"
        );
    }

    #[test]
    fn a_subdomain_entry_covers_the_host_and_everything_under_it() {
        let list = list().expect("a valid list");
        assert!(list.requires_https("example.com"));
        assert!(list.requires_https("a.example.com"));
        assert!(list.requires_https("a.b.c.example.com"));
    }

    /// The bug a suffix comparison produces, and the reason this walks labels.
    #[test]
    fn matching_does_not_cross_a_label_boundary() {
        let list = list().expect("a valid list");
        assert!(
            !list.requires_https("notexample.com"),
            "'notexample.com' ends with 'example.com' as a string and is a \
             different site; a suffix comparison would wrongly cover it"
        );
        assert!(!list.requires_https("example.com.evil.test"));
    }

    #[test]
    fn an_unlisted_host_is_not_preloaded() {
        let list = list().expect("a valid list");
        assert!(!list.requires_https("example.org"));
        assert!(!list.requires_https(""));
    }

    #[test]
    fn case_and_a_trailing_dot_do_not_change_the_answer() {
        let list = list().expect("a valid list");
        assert!(list.requires_https("A.Example.COM."));
    }

    /// The one that is shipped is not taken apart, and one in another order is as good.
    #[test]
    fn every_line_is_found_in_any_order() {
        let (text, list) = (SHIPPED, PreloadList::shipped());
        assert!(is_as_shipped(text));
        assert!(list.len() > 50_000);
        for line in text.lines().step_by(97).chain(text.lines().last()) {
            assert!(list.has(line), "{line}");
            assert!(list.requires_https(line.trim_start_matches('.')), "{line}");
            assert!(!list.has(&format!("{line}~")));
        }
        let list =
            PreloadList::parse(" .B.test\r\n# no\n\nz.test\n.b.test\na.test\nb.test").unwrap();
        assert_eq!(list.len(), 4);
        for host in ["a.test", "b.test", "x.b.test", "z.test"] {
            assert!(list.requires_https(host), "{host}");
        }
        assert!(!list.requires_https("x.a.test") && !list.requires_https("test"));
    }

    #[test]
    fn an_empty_list_is_refused_rather_than_accepted() {
        assert!(PreloadList::parse("# only a comment").is_err());
    }

    #[test]
    fn upgrading_rewrites_the_scheme_and_the_default_port_only() {
        let list = list().expect("a valid list");

        let plain = Origin::new("http", "a.example.com", 80).expect("origin");
        let upgraded = list.upgrade(&plain).expect("a preloaded host upgrades");
        assert_eq!(upgraded.scheme(), "https");
        assert_eq!(upgraded.port(), 443);

        // A deliberate non-default port is kept: a host served on 8080 is not
        // served on 8443 by implication.
        let odd = Origin::new("http", "a.example.com", 8080).expect("origin");
        let upgraded = list.upgrade(&odd).expect("still preloaded");
        assert_eq!(upgraded.port(), 8080);

        // Nothing to correct.
        let secure = Origin::new("https", "a.example.com", 443).expect("origin");
        assert_eq!(list.upgrade(&secure), None);
        let unlisted = Origin::new("http", "example.org", 80).expect("origin");
        assert_eq!(list.upgrade(&unlisted), None);
    }
}
