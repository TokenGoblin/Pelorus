//! Cookies: parsing `Set-Cookie`, and the jar that partitions them.
//!
//! # The two things that actually matter
//!
//! **A cookie must never be set on a public suffix.** `Domain=.com` would be a
//! cookie every `.com` site could read and write — the supercookie, and the
//! original reason the Public Suffix List exists. This is checked against the
//! real list rather than a heuristic about dot counts, which is the check
//! browsers historically got wrong.
//!
//! **The jar is partitioned by the top-level site of a [`PartitionKey`]**, so a
//! cookie set for `cdn.example` while the user is on `news.example` is not the
//! same cookie as one set for `cdn.example` while they are on `other.example`.
//! That is invariant 2, and without it a third party embedded on two sites can
//! join them — which is the entire mechanism of third-party tracking.
//!
//! *Inside* a site a cookie goes where its own `Domain`, `Path`, `Secure` and
//! `SameSite` say, over every host of the site (ADR 054). One that asks for no `Domain`
//! stays with the host that set it.
//!
//! # What an attribute that says nothing does
//!
//! As the standard has it (RFC 6265bis, 5.6), and that is the closed side each time: a
//! `Domain` with nothing in it leaves the cookie with its host, a `Path` that is none with
//! the directory of the page, a `SameSite` that nobody knows with `Lax`, and a lifetime that
//! cannot be read makes it a cookie of this session. What asks for more than it may have
//! gets nothing: a `Domain` that does not domain-match the origin rejects the cookie. So do a
//! `Secure` that did not come over TLS and a name whose promise is not kept.
//!
//! These used to reject the cookie as well, and signing in at a site that writes one of them
//! went round in circles.

use std::collections::BTreeMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::partition::{Origin, PartitionKey};
use crate::psl::PublicSuffixList;

/// Longest name and value together, in bytes (RFC 6265bis 5.7).
const MAX_COOKIE_BYTES: usize = 4096;

/// Longest value of an attribute, in bytes. A longer one says nothing (RFC 6265bis 5.6).
const MAX_ATTRIBUTE_BYTES: usize = 1024;

/// Most cookies stored for one domain in one partition. Large sites have more than the 50
/// that RFC 6265bis asks for at least.
const MAX_PER_DOMAIN: usize = 180;

/// Most cookies stored in one partition.
///
/// Partitioning multiplies the number of jars, so a cap per domain alone would
/// let one page with many third parties store without limit.
const MAX_PER_SITE: usize = 600;

/// The longest any cookie is kept (RFC 6265bis 5.5).
const MAX_LIFETIME: Duration = Duration::from_secs(400 * 24 * 60 * 60);

/// How a cookie restricts cross-site sending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SameSite {
    /// Never sent on a cross-site request.
    Strict,
    /// Sent on a top-level navigation only.
    Lax,
    /// Sent on any request. Requires `Secure`; a `SameSite=None` cookie
    /// without it is rejected, which is what the specification says and what
    /// stops the attribute being used to opt out of the default.
    None,
}

/// Why a `Set-Cookie` was not stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rejected {
    /// The name and the value were longer than [`MAX_COOKIE_BYTES`].
    TooLarge,
    /// There was no `name=value`, or something in it that no text has.
    Malformed,
    /// `Domain` named a public suffix. The supercookie.
    PublicSuffixDomain,
    /// `Domain` did not domain-match the origin that sent it.
    DomainMismatch,
    /// `SameSite=None` without `Secure`.
    InsecureSameSiteNone,
    /// A `__Secure-` or `__Host-` prefix whose requirements were not met.
    PrefixViolation(&'static str),
    /// The jar for this partition is full of `Secure` ones, and this came over plaintext.
    JarFull,
    /// A `Secure` cookie arrived over a connection that is not secure.
    ///
    /// RFC 6265bis 5.7: otherwise a network attacker can plant or overwrite a
    /// cookie the site believes only TLS can write.
    InsecureOrigin,
    /// A cookie set over plaintext would replace or shadow a `Secure` one.
    ///
    /// The same rule from the other side (RFC 6265bis 5.7, "leave Secure cookies
    /// alone"): the attacker does not need the flag to be believed.
    ShadowsSecure,
    /// A script set one that scripts are not to see, or that is there already.
    HttpOnly,
}

impl std::fmt::Display for Rejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLarge => write!(f, "the cookie is too large"),
            Self::Malformed => write!(f, "no name=value in the Set-Cookie header"),
            Self::PublicSuffixDomain => {
                write!(f, "Domain names a public suffix; that is a supercookie")
            }
            Self::DomainMismatch => write!(f, "Domain does not match the origin that sent it"),
            Self::InsecureSameSiteNone => write!(f, "SameSite=None requires Secure"),
            Self::PrefixViolation(which) => write!(f, "{which}"),
            Self::JarFull => write!(f, "this partition already holds the maximum cookies"),
            Self::InsecureOrigin => write!(f, "a Secure cookie cannot be set over plaintext"),
            Self::ShadowsSecure => write!(f, "plaintext cannot replace a Secure cookie"),
            Self::HttpOnly => write!(f, "a script cannot set or replace an HttpOnly cookie"),
        }
    }
}

impl std::error::Error for Rejected {}

/// A stored cookie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cookie {
    /// The name, as sent.
    pub name: String,
    /// The value, as sent.
    pub value: String,
    /// The host this cookie is scoped to, lowercased.
    pub domain: String,
    /// Whether it covers subdomains of [`Cookie::domain`].
    pub host_only: bool,
    /// The path prefix it applies to.
    pub path: String,
    /// Sent only over TLS.
    pub secure: bool,
    /// Not readable from script ([`Jar::for_script`]).
    pub http_only: bool,
    /// Cross-site sending rule.
    pub same_site: SameSite,
    /// Until when a form on another site may send it, where its site has not said what it wants
    /// ([`Asker::Form`]).
    pub fresh_until: Option<Instant>,
    /// When it expires, if it is not a session cookie.
    pub expires_at: Option<Instant>,
}

impl Cookie {
    /// Whether this cookie applies to `host`.
    ///
    /// Label-wise, not by string suffix: `notexample.com` must not match a
    /// cookie for `example.com`, which is the bug an `ends_with` produces.
    /// Public because it is a security rule, and a security rule that can only
    /// be tested through three other layers is one that gets tested loosely.
    pub fn matches_host(&self, host: &str) -> bool {
        let host = host.to_ascii_lowercase();
        host == self.domain || (!self.host_only && is_under(&host, &self.domain))
    }

    /// Whether this cookie applies to `path`, per the RFC 6265 rule.
    pub fn matches_path(&self, path: &str) -> bool {
        if path == self.path {
            return true;
        }
        let Some(rest) = path.strip_prefix(&self.path) else {
            return false;
        };
        self.path.ends_with('/') || rest.starts_with('/')
    }

    /// As it is sent: `name=value`, or the value of one without a name.
    #[must_use]
    pub fn pair(&self) -> String {
        if self.name.is_empty() {
            self.value.clone()
        } else {
            format!("{}={}", self.name, self.value)
        }
    }

    fn is_expired(&self, now: Instant) -> bool {
        self.expires_at.is_some_and(|at| at <= now)
    }
}

/// How long a cookie whose site did not say who may send it goes along with a form of another
/// site. Chromium's figure: long enough to pay at one's bank, or to sign in elsewhere.
const FRESH: Duration = Duration::from_secs(120);

/// Whether `host` is a subdomain of `domain`, by whole labels.
fn is_under(host: &str, domain: &str) -> bool {
    host.strip_suffix(domain)
        .and_then(|prefix| prefix.strip_suffix('.'))
        .is_some_and(|prefix| !prefix.is_empty())
}

/// Where a request comes from, seen from the site it goes to (RFC 6265bis 5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asker {
    /// The site itself, or the person at the browser.
    SameSite,
    /// A link on another site that is taken there: the page changes, and the request
    /// asks for nothing to be done (`GET`).
    Link,
    /// A form on another site that is sent there and brings the reader along: how a bank, or
    /// somebody one signs in with, gives the reader back to a shop.
    Form,
    /// Another site, in any other way.
    Elsewhere,
}

impl From<bool> for Asker {
    fn from(cross_site: bool) -> Asker {
        if cross_site {
            Asker::Elsewhere
        } else {
            Asker::SameSite
        }
    }
}

/// Cookies, partitioned by the top-level site of the [`PartitionKey`] they come with.
#[derive(Debug, Default)]
pub struct Jar {
    shelves: BTreeMap<String, Vec<Cookie>>,
}

/// Whose cookies there are the most of on a shelf.
fn most_of(shelf: &[Cookie]) -> Option<String> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for c in shelf {
        *counts.entry(&c.domain).or_default() += 1;
    }
    let most = counts.into_iter().max_by_key(|(_, n)| *n)?;
    Some(most.0.to_owned())
}

/// Put `cookie`, which came from a secure origin or not, on a shelf.
fn admit(shelf: &mut Vec<Cookie>, cookie: Cookie, secure: bool) -> Result<(), Rejected> {
    if !secure
        && shelf.iter().any(|stored| {
            stored.secure
                && stored.name == cookie.name
                && (stored.domain == cookie.domain
                    || is_under(&stored.domain, &cookie.domain)
                    || is_under(&cookie.domain, &stored.domain))
                && stored.matches_path(&cookie.path)
        })
    {
        return Err(Rejected::ShadowsSecure);
    }
    // Replacing an existing cookie is not "adding one", so the cap is
    // checked after the replacement is accounted for.
    if let Some(slot) = shelf.iter_mut().find(|stored| {
        stored.name == cookie.name && stored.domain == cookie.domain && stored.path == cookie.path
    }) {
        *slot = cookie;
        return Ok(());
    }
    let now = Instant::now();
    shelf.retain(|stored| !stored.is_expired(now));
    let alike = shelf.iter().filter(|c| c.domain == cookie.domain).count();
    if alike >= MAX_PER_DOMAIN || shelf.len() >= MAX_PER_SITE {
        let domain = if alike >= MAX_PER_DOMAIN {
            cookie.domain.clone()
        } else {
            most_of(shelf).ok_or(Rejected::JarFull)?
        };
        // The oldest makes room, and first one that is not `Secure` (RFC 6265bis 5.7). Who writes
        // over plaintext does not get at the others.
        let mut of = shelf.iter().enumerate().filter(|(_, c)| c.domain == domain);
        let oldest = of.clone().find(|(_, c)| !c.secure);
        let gone = oldest.or_else(|| of.next().filter(|_| secure));
        let (at, _) = gone.ok_or(Rejected::JarFull)?;
        shelf.remove(at);
    }
    shelf.push(cookie);
    Ok(())
}

impl Jar {
    /// An empty jar.
    pub fn new() -> Self {
        Self::default()
    }

    /// The top-level sites that have cookies here.
    pub fn sites(&self) -> impl Iterator<Item = &str> {
        self.shelves.keys().map(String::as_str)
    }

    /// Store a `Set-Cookie` received from `key`'s origin.
    ///
    /// The partition key is required, not optional. There is no unpartitioned
    /// store to call by accident — the same design rule as the connection
    /// pool.
    pub fn store(
        &mut self,
        psl: &PublicSuffixList,
        key: &PartitionKey,
        header: &str,
    ) -> Result<(), Rejected> {
        self.store_at(psl, key, "/", header)
    }

    /// As [`Jar::store`], from the answer for `path`.
    pub fn store_at(
        &mut self,
        psl: &PublicSuffixList,
        key: &PartitionKey,
        path: &str,
        header: &str,
    ) -> Result<(), Rejected> {
        let cookie = parse_at(psl, key.origin(), path, header)?;

        let shelf = key.top_level_site().to_owned();
        let shelf = self.shelves.entry(shelf).or_default();
        admit(shelf, cookie, key.origin().is_secure())
    }

    /// The cookies to send with a request to `key`'s origin at `path`.
    ///
    /// `from` says where the request comes from, which decides what `SameSite`
    /// permits. The caller knows; the jar cannot work it out, and guessing would make
    /// the attribute decorative. A `bool` is whether the request is cross-site.
    pub fn cookies_for(
        &self,
        key: &PartitionKey,
        path: &str,
        from: impl Into<Asker>,
    ) -> Vec<&Cookie> {
        let from = from.into();
        let now = Instant::now();
        let origin = key.origin();
        let Some(jar) = self.shelves.get(key.top_level_site()) else {
            return Vec::new();
        };

        let mut matching: Vec<&Cookie> = jar
            .iter()
            .filter(|cookie| !cookie.is_expired(now))
            .filter(|cookie| cookie.matches_host(origin.host()))
            .filter(|cookie| cookie.matches_path(path))
            // A Secure cookie never travels in plaintext. This is the rule
            // that stops a network attacker reading a session cookie by
            // forcing one plaintext request.
            .filter(|cookie| !cookie.secure || origin.is_secure())
            .filter(|cookie| match cookie.same_site {
                SameSite::None => true,
                SameSite::Lax => match from {
                    Asker::SameSite | Asker::Link => true,
                    Asker::Form => cookie.fresh_until.is_some_and(|until| now < until),
                    Asker::Elsewhere => false,
                },
                SameSite::Strict => from == Asker::SameSite,
            })
            .collect();
        // RFC 6265bis 5.8.3: longer paths first. The sort is stable, so ties
        // keep insertion (creation) order.
        matching.sort_by_key(|cookie| std::cmp::Reverse(cookie.path.len()));
        matching
    }

    /// The cookies of `key`'s origin that a script of a page at `path` may see
    /// (`document.cookie`): `name=value` with `; ` between.
    #[must_use]
    pub fn for_script(&self, key: &PartitionKey, path: &str) -> String {
        self.cookies_for(key, path, Asker::SameSite)
            .into_iter()
            .filter(|c| !c.http_only)
            .map(Cookie::pair)
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// Store a cookie that a script of a page at `path` of `key`'s origin set (RFC 6265bis 5.7, a "non-HTTP"
    /// API): it cannot make one that scripts do not see, nor touch one.
    pub fn store_from_script(
        &mut self,
        psl: &PublicSuffixList,
        key: &PartitionKey,
        path: &str,
        text: &str,
    ) -> Result<(), Rejected> {
        let cookie = parse_at(psl, key.origin(), path, text)?;
        let shelf = key.top_level_site().to_owned();
        let shelf = self.shelves.entry(shelf).or_default();
        let hidden = |c: &Cookie| {
            c.http_only
                && c.name == cookie.name
                && c.domain == cookie.domain
                && c.path == cookie.path
        };
        if cookie.http_only || shelf.iter().any(hidden) {
            return Err(Rejected::HttpOnly);
        }
        admit(shelf, cookie, key.origin().is_secure())
    }

    /// Every cookie that `key` shares a shelf with, for whoever keeps them.
    pub fn partition(&self, key: &PartitionKey) -> &[Cookie] {
        self.shelves
            .get(key.top_level_site())
            .map_or(&[], Vec::as_slice)
    }

    /// Drop everything stored for the partition `key` is in.
    pub fn forget(&mut self, key: &PartitionKey) {
        self.shelves.remove(key.top_level_site());
    }

    /// How many cookies are stored in total.
    pub fn len(&self) -> usize {
        self.shelves.values().map(Vec::len).sum()
    }

    /// Whether the jar holds nothing.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Drop expired cookies.
    pub fn expire(&mut self) {
        let now = Instant::now();
        for jar in self.shelves.values_mut() {
            jar.retain(|cookie| !cookie.is_expired(now));
        }
        self.shelves.retain(|_, jar| !jar.is_empty());
    }
}

/// The directory of what is at `path` (RFC 6265bis 5.1.4, "default-path").
fn directory(path: &str) -> &str {
    let path = path.split(['?', '#']).next().unwrap_or_default();
    match path.rsplit_once('/') {
        Some((before, _)) if before.starts_with('/') => before,
        _ => "/",
    }
}

/// Parse one `Set-Cookie` value against the origin that sent it, at its root.
pub fn parse(psl: &PublicSuffixList, origin: &Origin, header: &str) -> Result<Cookie, Rejected> {
    parse_at(psl, origin, "/", header)
}

/// Parse one `Set-Cookie` value against the origin that sent it with what is at `at`.
pub fn parse_at(
    psl: &PublicSuffixList,
    origin: &Origin,
    at: &str,
    header: &str,
) -> Result<Cookie, Rejected> {
    // What no text has could be taken for its end (RFC 6265bis 5.6, step 1).
    if header.bytes().any(|b| b < 0x20 && b != b'\t' || b == 0x7f) {
        return Err(Rejected::Malformed);
    }
    let mut parts = header.split(';');
    let pair = parts.next().unwrap_or_default();
    // Without a `=` all of it is the value of one that has no name.
    let (name, value) = pair.split_once('=').unwrap_or(("", pair));
    let name = name.trim().to_owned();
    let value = value.trim().to_owned();
    let promises = |text: &str| {
        let text = text.to_ascii_lowercase();
        text.starts_with("__secure-") || text.starts_with("__host-")
    };
    // It is sent as its value alone, which must not read like one with a name that promises.
    if name.is_empty() && (value.is_empty() || promises(&value)) {
        return Err(Rejected::Malformed);
    }
    if name.len().saturating_add(value.len()) > MAX_COOKIE_BYTES {
        return Err(Rejected::TooLarge);
    }

    let mut domain: Option<String> = None;
    let mut path: Option<String> = None;
    let mut secure = false;
    let mut http_only = false;
    let mut same_site = SameSite::Lax;
    let mut said = false;
    let mut max_age: Option<i64> = None;
    let mut expires: Option<i64> = None;

    for attribute in parts {
        let attribute = attribute.trim();
        if attribute.is_empty() {
            continue;
        }
        let (key, val) = match attribute.split_once('=') {
            Some((key, val)) => (key.trim().to_ascii_lowercase(), val.trim()),
            None => (attribute.to_ascii_lowercase(), ""),
        };
        if val.len() > MAX_ATTRIBUTE_BYTES {
            continue;
        }

        match key.as_str() {
            "domain" => {
                let host = val.strip_prefix('.').unwrap_or(val).to_ascii_lowercase();
                domain = Some(host).filter(|h| !h.is_empty());
            }
            "path" => path = Some(val.to_owned()).filter(|p| p.starts_with('/')),
            "secure" => secure = true,
            "httponly" => http_only = true,
            "samesite" => {
                let known = match val.to_ascii_lowercase().as_str() {
                    "strict" => Some(SameSite::Strict),
                    "none" => Some(SameSite::None),
                    "lax" => Some(SameSite::Lax),
                    _ => None,
                };
                said = known.is_some();
                same_site = known.unwrap_or(SameSite::Lax);
            }
            "max-age" => {
                let (sign, digits) = match val.strip_prefix('-') {
                    Some(digits) => (-1, digits),
                    None => (1, val),
                };
                if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                    max_age = Some(sign * digits.parse().unwrap_or(i64::MAX));
                }
            }
            "expires" => expires = parse_date(val).or(expires),
            // Unknown attributes are ignored, which the RFC requires.
            _ => {}
        }
    }

    // SameSite=None is a request to be sent cross-site. Without Secure that is
    // a cookie readable by a network attacker on every third-party request.
    if same_site == SameSite::None && !secure {
        return Err(Rejected::InsecureSameSiteNone);
    }

    if secure && !origin.is_secure() {
        return Err(Rejected::InsecureOrigin);
    }

    // Cookie name prefixes, which are the only integrity mechanism cookies
    // have. A browser that does not enforce them makes them worse than absent,
    // because a site relying on one believes it is protected.
    // Whatever the case: who reads them on the other side may not look at it.
    let prefix = name.to_ascii_lowercase();
    if prefix.starts_with("__secure-") && !secure {
        return Err(Rejected::PrefixViolation(
            "a __Secure- cookie must set Secure",
        ));
    }
    if prefix.starts_with("__host-") {
        if !secure {
            return Err(Rejected::PrefixViolation(
                "a __Host- cookie must set Secure",
            ));
        }
        if domain.is_some() {
            return Err(Rejected::PrefixViolation(
                "a __Host- cookie must not set Domain",
            ));
        }
        if path.as_deref() != Some("/") {
            return Err(Rejected::PrefixViolation(
                "a __Host- cookie must set Path=/",
            ));
        }
    }

    let host = origin.host().to_ascii_lowercase();
    let (domain, host_only) = match domain {
        // A host that is a site by itself has nothing to widen a cookie to (RFC
        // 6265bis 5.7): an address, `localhost`, a public suffix.
        Some(requested) if requested == host && psl.registrable_domain(&host).is_none() => {
            (host, true)
        }
        Some(requested) => {
            // The supercookie check, against the real list. A cookie for a
            // public suffix would be readable and writable by every site under
            // it.
            if psl.registrable_domain(&requested).is_none() {
                return Err(Rejected::PublicSuffixDomain);
            }
            // And it must cover the host that sent it: a site may widen a
            // cookie to its own parent domain, never to somebody else's.
            if host != requested && !is_under(&host, &requested) {
                return Err(Rejected::DomainMismatch);
            }
            (requested, false)
        }
        // No Domain attribute means the cookie is for exactly this host.
        None => (host, true),
    };

    // `Max-Age` wins over `Expires` (RFC 6265bis 5.7).
    let lifetime = max_age.or_else(|| expires.map(|at| at.saturating_sub(unix_now())));
    let expires_at = match lifetime {
        // A non-positive Max-Age is the documented way to delete a cookie, and
        // it is represented as one that has already expired rather than as a
        // special case the storage layer has to know about.
        Some(seconds) if seconds <= 0 => Some(Instant::now()),
        Some(seconds) => {
            let asked = Duration::from_secs(seconds.unsigned_abs());
            Instant::now().checked_add(asked.min(MAX_LIFETIME))
        }
        None => None,
    };

    Ok(Cookie {
        name,
        value,
        domain,
        host_only,
        path: path.unwrap_or_else(|| directory(at).to_owned()),
        secure,
        http_only,
        same_site,
        fresh_until: (!said).then(|| Instant::now() + FRESH),
        expires_at,
    })
}

/// The wall clock, in seconds since 1970.
fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

/// A cookie date (RFC 6265 5.1.1), in seconds since 1970: the one algorithm that reads
/// every form servers send, by looking for a time, a day, a month and a year among
/// the words and ignoring the rest, time zone included.
pub(crate) fn parse_date(text: &str) -> Option<i64> {
    let delimiter =
        |b: u8| matches!(b, 0x09 | 0x20..=0x2F | 0x3B..=0x40 | 0x5B..=0x60 | 0x7B..=0x7E);
    let (mut time, mut day, mut month, mut year) = (None, None, None, None);
    for word in text.as_bytes().split(|b| delimiter(*b)) {
        if word.is_empty() {
            continue;
        }
        if time.is_none()
            && let Some(t) = clock_time(word)
        {
            time = Some(t);
        } else if day.is_none()
            && let Some(d) = leading_number(word, 1, 2)
        {
            day = Some(d);
        } else if month.is_none()
            && let Some(m) = month_of(word)
        {
            month = Some(m);
        } else if year.is_none()
            && let Some(y) = leading_number(word, 2, 4)
        {
            year = Some(y);
        }
    }
    let ((h, m, s), day, month) = (time?, day?, month?);
    let year = match year? {
        y @ 70..=99 => y + 1900,
        y @ 0..=69 => y + 2000,
        y => y,
    };
    if !(1..=31).contains(&day) || year < 1601 || h > 23 || m > 59 || s > 59 {
        return None;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let longest = match month {
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => 31,
    };
    (day <= longest).then(|| days_from_1970(year, month, day) * 86_400 + h * 3600 + m * 60 + s)
}

/// The number at the start of `word`, `least` to `most` digits long and not followed by
/// another digit.
fn leading_number(word: &[u8], least: usize, most: usize) -> Option<i64> {
    let digits = word.iter().take_while(|b| b.is_ascii_digit()).count();
    if digits < least || digits > most {
        return None;
    }
    std::str::from_utf8(word.get(..digits)?).ok()?.parse().ok()
}

fn clock_time(word: &[u8]) -> Option<(i64, i64, i64)> {
    let mut parts = word.splitn(3, |b| *b == b':');
    let whole = |p: &[u8]| leading_number(p, 1, 2).filter(|_| p.iter().all(u8::is_ascii_digit));
    let (h, m) = (whole(parts.next()?)?, whole(parts.next()?)?);
    Some((h, m, leading_number(parts.next()?, 1, 2)?))
}

fn month_of(word: &[u8]) -> Option<i64> {
    const NAMES: [&[u8]; 12] = [
        b"jan", b"feb", b"mar", b"apr", b"may", b"jun", b"jul", b"aug", b"sep", b"oct", b"nov",
        b"dec",
    ];
    let start = word.get(..3)?;
    let i = NAMES.iter().position(|n| start.eq_ignore_ascii_case(n))?;
    i64::try_from(i + 1).ok()
}

/// Days from 1 January 1970 to a date of the Gregorian calendar.
fn days_from_1970(year: i64, month: i64, day: i64) -> i64 {
    // Counted from 1 March, so that the leap day is a year's last.
    let y = if month <= 2 { year - 1 } else { year };
    let from_march = (month + 9) % 12;
    let day_of_year = (153 * from_march + 2) / 5 + day - 1;
    365 * y + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) + day_of_year - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_in_every_form_servers_send() {
        // `date -u -d ... +%s`
        let want = Some(1_445_412_480);
        for text in [
            "Wed, 21 Oct 2015 07:28:00 GMT",
            "Wednesday, 21-Oct-15 07:28:00 GMT",
            "Wed Oct 21 07:28:00 2015",
            "Wed, 21-Oct-2015 07:28:00 GMT",
            "21 oct 2015 7:28:0",
        ] {
            assert_eq!(parse_date(text), want, "{text}");
        }
        assert_eq!(parse_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert_eq!(parse_date("Thu, 01-Jan-70 00:00:01 GMT"), Some(1));
        assert_eq!(
            parse_date("Thu, 29 Feb 2024 12:00:00 GMT"),
            Some(1_709_208_000)
        );
        assert_eq!(parse_date("Tue, 19 Jan 2038 03:14:08 GMT"), Some(1 << 31));
        assert_eq!(
            parse_date("Fri, 31 Dec 9999 23:59:59 GMT"),
            Some(253_402_300_799)
        );
    }

    #[test]
    fn what_is_no_date() {
        for text in [
            "",
            "0",
            "-1",
            "Wed, 21 Oct 2015",
            "Oct 2015 07:28:00",
            "Wed, 21 Oct 2015 24:00:00 GMT",
            "Thu, 29 Feb 2023 12:00:00 GMT",
            "Wed, 21 Foo 2015 07:28:00 GMT",
            "Wed, 21 Oct 1600 07:28:00 GMT",
            "Wed, 21 Oct 20155 07:28:00 GMT",
        ] {
            assert_eq!(parse_date(text), None, "{text}");
        }
    }
}
