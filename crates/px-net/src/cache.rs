//! What a site's pages have already fetched, so that the next page need not fetch it
//! again (RFC 9111, a private cache).
//!
//! # What it must not become
//!
//! A cache that two sites share answers one site's question about the other: a script
//! that comes back at once was fetched before, so the reader has been where it is used.
//! So nothing is found here without the [`PartitionKey`] it was put away under, the
//! top-level site and the origin both, and there is no way to ask with less
//! (invariant 2, ADR 067). A validator is an identifier that a server chooses, as a
//! cookie is, and it stays in the same place.
//!
//! It is in memory and goes with the session, and with the cookies when those are
//! forgotten.
//!
//! # Room
//!
//! Every top-level site has the same room, and what is longest unused there makes way
//! for what is new there. Only when all sites together are too much does the site that
//! has been away longest lose everything it has: which of its things are gone tells a
//! site nothing about what another one put away.

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use crate::cookie::parse_date;
use crate::fetch::{RequestSpec, Response};
use crate::http1::{Framing, Header, ResponseHead};
use crate::partition::PartitionKey;
use crate::place::Place;

/// The largest answer that is put away.
pub const MAX_ENTRY_BYTES: usize = 8 << 20;
/// The room one top-level site has.
pub const MAX_SITE_BYTES: usize = 64 << 20;
/// The room all of them have.
pub const MAX_BYTES: usize = 192 << 20;
/// What an answer takes up besides its body and headers, roughly.
const ENTRY_COST: usize = 512;
/// How many answers one address may have, by what was asked for with it.
const MAX_VARIANTS: usize = 4;
/// The longest an answer is taken to be good for when it does not say.
const LONGEST_GUESS: Duration = Duration::from_secs(24 * 60 * 60);
/// The longest a server is believed (RFC 9111 1.2.2 allows for a bound).
const LONGEST: u64 = 365 * 24 * 60 * 60;

/// How a request looks at what is here (Fetch, "cache mode").
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CacheMode {
    /// What is still good will do; what is not is asked about.
    #[default]
    Default,
    /// Neither look nor put away.
    NoStore,
    /// Do not look, but put away.
    Reload,
    /// Ask about it, however good it is.
    NoCache,
    /// It will do, however old.
    ForceCache,
    /// It will do, however old, and there is no asking.
    OnlyIfCached,
}

/// The things a request is told apart by besides its place and address: whether it was
/// made for another site to share, and whether it said who the reader is. An answer to
/// one may be no answer to the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Manner {
    pub shared: bool,
    pub known: bool,
}

#[derive(Debug, PartialEq, Eq, Hash, Clone)]
struct Address {
    key: PartitionKey,
    target: String,
    manner: Manner,
}

#[derive(Debug)]
struct Entry {
    status: u16,
    headers: Vec<Header>,
    body: Vec<u8>,
    place: Place,
    /// What the request said in the headers that `Vary` names.
    vary: Vec<(String, Option<String>)>,
    since: Instant,
    good: Good,
    used: u64,
}

/// For how long an answer will do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Good {
    left: Duration,
    /// It did not say, and this is a guess.
    guessed: bool,
}

/// The things of one top-level site.
#[derive(Debug, Default)]
struct Site {
    kept: HashMap<Address, Vec<Entry>>,
    bytes: usize,
    used: u64,
}

/// What there is for a request.
#[derive(Debug)]
pub enum Found {
    /// Nothing that would do.
    Nothing,
    /// This will do.
    Good(Response),
    /// This may do, if the server says so when asked with these headers.
    Ask(Vec<(String, Vec<u8>)>),
}

/// See the module documentation.
#[derive(Debug, Default)]
pub struct Cache {
    sites: BTreeMap<String, Site>,
    bytes: usize,
    turn: u64,
}

fn lines<'h>(headers: &'h [Header], name: &'h str) -> impl Iterator<Item = &'h str> {
    headers
        .iter()
        .filter(move |h| h.name.eq_ignore_ascii_case(name))
        .map(|h| h.value.as_str())
}

/// What `Cache-Control` says about `name`: whether it is there, and its value.
fn control<'h>(headers: &'h [Header], name: &str) -> Option<&'h str> {
    lines(headers, "cache-control")
        .flat_map(|l| l.split(','))
        .find_map(|part| {
            let (n, v) = part.split_once('=').unwrap_or((part, ""));
            n.trim()
                .eq_ignore_ascii_case(name)
                .then(|| v.trim().trim_matches('"'))
        })
}

fn date(headers: &[Header], name: &str) -> Option<i64> {
    lines(headers, name).next().and_then(parse_date)
}

/// How long `headers` say their answer is good for from the moment it came (RFC 9111
/// 4.2). A date that cannot be read is one that has passed.
fn good_for(status: u16, headers: &[Header]) -> Good {
    let known = |left: u64| Good {
        left: Duration::from_secs(left.min(LONGEST)),
        guessed: false,
    };
    if control(headers, "no-cache").is_some() {
        return known(0);
    }
    let whole = if let Some(age) = control(headers, "max-age") {
        // More than fits is more than enough; anything else is nothing.
        let digits = !age.is_empty() && age.bytes().all(|b| b.is_ascii_digit());
        Some(if digits {
            age.parse().unwrap_or(LONGEST)
        } else {
            0
        })
    } else if lines(headers, "expires").next().is_some() {
        let (until, from) = (date(headers, "expires"), date(headers, "date"));
        let left = until.zip(from).map_or(0, |(u, f)| u.saturating_sub(f));
        Some(u64::try_from(left).unwrap_or(0))
    } else {
        None
    };
    let age = lines(headers, "age").next();
    let age = age.and_then(|a| a.trim().parse::<u64>().ok()).unwrap_or(0);
    if let Some(whole) = whole {
        return known(whole.saturating_sub(age));
    }
    // It has not changed for a while, and will not for a tenth of that (RFC 9111 4.2.2).
    let still = date(headers, "date").zip(date(headers, "last-modified"));
    let still = still.map_or(0, |(now, then)| now.saturating_sub(then).max(0) / 10);
    let left = u64::try_from(still).unwrap_or(0).saturating_sub(age);
    let old_way = lines(headers, "pragma").any(|l| l.eq_ignore_ascii_case("no-cache"));
    let left = if old_way || status != 200 { 0 } else { left };
    Good {
        left: Duration::from_secs(left).min(LONGEST_GUESS),
        guessed: true,
    }
}

/// A header that belongs to the message it came in and not to the thing it is about, or
/// that must not be said twice.
fn passes(name: &str) -> bool {
    matches!(
        name,
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-connection"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "set-cookie"
            | "set-cookie2"
            | "clear-site-data"
    )
}

/// Whether the request is one that is looked up and put away at all: a plain `GET`
/// whose author said nothing about caches, parts, or who is asking.
fn may_be_kept(spec: &RequestSpec) -> bool {
    let special = |n: &str| {
        let n = n.to_ascii_lowercase();
        n.starts_with("if-")
            || matches!(
                n.as_str(),
                "range" | "authorization" | "cache-control" | "pragma"
            )
    };
    spec.method == "GET" && spec.body.is_empty() && !spec.headers.iter().any(|(n, _)| special(n))
}

fn said(spec: &RequestSpec, name: &str) -> Option<String> {
    let mut all = spec
        .headers
        .iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| crate::http1::text_of(v.trim_ascii().to_vec()));
    let first = all.next()?;
    Some(all.fold(first, |a, b| a + ", " + &b))
}

impl Entry {
    fn bytes(&self) -> usize {
        let of = |h: &Header| h.name.len() + h.value.len() + 48;
        ENTRY_COST + self.body.len() + self.headers.iter().map(of).sum::<usize>()
    }

    fn answers(&self, spec: &RequestSpec) -> bool {
        self.vary.iter().all(|(n, v)| said(spec, n) == *v)
    }

    fn is_good(&self, page: bool) -> bool {
        // A page that does not say how long it is good for is asked for again.
        !(page && self.good.guessed) && self.since.elapsed() < self.good.left
    }

    /// The headers that ask whether it still is what it was.
    fn question(&self) -> Vec<(String, Vec<u8>)> {
        let of = |from: &str, to: &str| {
            let v = lines(&self.headers, from).next()?;
            Some((to.to_string(), v.as_bytes().to_vec()))
        };
        let tag = of("etag", "If-None-Match");
        tag.into_iter()
            .chain(of("last-modified", "If-Modified-Since"))
            .collect()
    }

    fn response(&self) -> Response {
        Response {
            head: ResponseHead {
                status: self.status,
                headers: self.headers.clone(),
                framing: Framing::Length(self.body.len() as u64),
                persistent: true,
            },
            body: self.body.clone(),
            taken: false,
            place: self.place,
        }
    }
}

impl Cache {
    fn address(key: &PartitionKey, spec: &RequestSpec, manner: Manner) -> Address {
        Address {
            key: key.clone(),
            target: spec.path.clone(),
            manner,
        }
    }

    fn entry(
        &mut self,
        key: &PartitionKey,
        spec: &RequestSpec,
        manner: Manner,
    ) -> Option<&mut Entry> {
        self.turn += 1;
        let site = self.sites.get_mut(key.top_level_site())?;
        site.used = self.turn;
        let all = site.kept.get_mut(&Self::address(key, spec, manner))?;
        let entry = all.iter_mut().find(|e| e.answers(spec))?;
        entry.used = self.turn;
        Some(entry)
    }

    /// What there is for `spec`, asked in `mode`; `page` when it is a page of its own.
    pub fn find(
        &mut self,
        key: &PartitionKey,
        spec: &RequestSpec,
        manner: Manner,
        mode: CacheMode,
        page: bool,
    ) -> Found {
        if matches!(mode, CacheMode::NoStore | CacheMode::Reload) || !may_be_kept(spec) {
            return Found::Nothing;
        }
        let nearest = spec.nearest;
        let Some(e) = self.entry(key, spec, manner) else {
            return Found::Nothing;
        };
        // It came from nearer than this one may go (ADR 061).
        if e.place > nearest {
            return Found::Nothing;
        }
        // It is to be saved as it comes, by whoever waits for that.
        if spec.take.is_some() && lines(&e.headers, "content-disposition").next().is_some() {
            return Found::Nothing;
        }
        let will_do = match mode {
            CacheMode::ForceCache | CacheMode::OnlyIfCached => true,
            CacheMode::NoCache => false,
            _ => e.is_good(page),
        };
        if will_do {
            return Found::Good(e.response());
        }
        let question = e.question();
        if question.is_empty() {
            Found::Nothing
        } else {
            Found::Ask(question)
        }
    }

    /// Put away what `spec` was answered with, if it may be, in place of what was there.
    pub fn put(
        &mut self,
        key: &PartitionKey,
        spec: &RequestSpec,
        manner: Manner,
        mode: CacheMode,
        response: &Response,
    ) {
        // What a server in trouble says does not make what it said before worse.
        if mode == CacheMode::NoStore || !may_be_kept(spec) || response.head.status >= 500 {
            return;
        }
        self.remove(key, spec, manner);
        let (status, headers) = (response.head.status, &response.head.headers);
        // A body that ends when the connection does may not be all of it.
        let whole = !response.taken && !matches!(response.head.framing, Framing::UntilClose);
        let good = good_for(status, headers);
        let kind = match status {
            200 | 203 | 204 | 301 | 308 | 404 | 410 => true,
            // Only for as long as they say.
            302 | 307 => !good.guessed,
            _ => false,
        };
        if !whole || !kind || control(headers, "no-store").is_some() {
            return;
        }
        let names: Vec<&str> = lines(headers, "vary")
            .flat_map(|l| l.split(','))
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .collect();
        if names.contains(&"*") {
            return;
        }
        self.turn += 1;
        let entry = Entry {
            status,
            headers: headers
                .iter()
                .filter(|h| !passes(&h.name))
                .cloned()
                .collect(),
            body: response.body.clone(),
            place: response.place,
            vary: names
                .iter()
                .map(|n| (n.to_ascii_lowercase(), said(spec, n)))
                .collect(),
            since: Instant::now(),
            good,
            used: self.turn,
        };
        // Neither good now nor ever to be asked about: of no use.
        if good.left.is_zero() && entry.question().is_empty() {
            return;
        }
        let bytes = entry.bytes();
        if bytes > MAX_ENTRY_BYTES {
            return;
        }
        let site = self
            .sites
            .entry(key.top_level_site().to_string())
            .or_default();
        site.used = self.turn;
        let all = site
            .kept
            .entry(Self::address(key, spec, manner))
            .or_default();
        all.push(entry);
        site.bytes += bytes;
        self.bytes += bytes;
        if all.len() > MAX_VARIANTS {
            let old = all.remove(0).bytes();
            site.bytes -= old;
            self.bytes -= old;
        }
        self.make_room(key.top_level_site());
    }

    /// The server says that what is here is still what it was, in `head`: the answer to
    /// `spec`, good for as long as it now says (RFC 9111 4.3.4). Nothing when it has
    /// meanwhile made way.
    pub fn still(
        &mut self,
        key: &PartitionKey,
        spec: &RequestSpec,
        manner: Manner,
        head: &ResponseHead,
    ) -> Option<Response> {
        let e = self.entry(key, spec, manner)?;
        let before = e.bytes();
        let of_the_body = |n: &str| n.starts_with("content-") && n != "content-security-policy";
        let new = head
            .headers
            .iter()
            .filter(|h| !passes(&h.name) && !of_the_body(&h.name));
        let new: Vec<Header> = new.cloned().collect();
        e.headers
            .retain(|h| h.name != "age" && !new.iter().any(|n| n.name == h.name));
        e.headers.extend(new);
        e.since = Instant::now();
        e.good = good_for(e.status, &e.headers);
        let (after, response) = (e.bytes(), e.response());
        let site = self.sites.get_mut(key.top_level_site())?;
        site.bytes = (site.bytes + after).saturating_sub(before);
        self.bytes = (self.bytes + after).saturating_sub(before);
        self.make_room(key.top_level_site());
        Some(response)
    }

    fn remove(&mut self, key: &PartitionKey, spec: &RequestSpec, manner: Manner) {
        let Some(site) = self.sites.get_mut(key.top_level_site()) else {
            return;
        };
        let address = Self::address(key, spec, manner);
        let Some(all) = site.kept.get_mut(&address) else {
            return;
        };
        let mut gone = 0;
        all.retain(|e| {
            let out = e.answers(spec);
            gone += if out { e.bytes() } else { 0 };
            !out
        });
        if all.is_empty() {
            site.kept.remove(&address);
        }
        site.bytes -= gone;
        self.bytes -= gone;
    }

    /// Something was done to `spec`'s address, so what is known of it is of no more use
    /// (RFC 9111 4.4).
    pub fn changed(&mut self, key: &PartitionKey, spec: &RequestSpec) {
        let Some(site) = self.sites.get_mut(key.top_level_site()) else {
            return;
        };
        let mut gone = 0;
        site.kept.retain(|a, all| {
            let out = a.key == *key && a.target == spec.path;
            gone += if out {
                all.iter().map(Entry::bytes).sum()
            } else {
                0
            };
            !out
        });
        site.bytes -= gone;
        self.bytes -= gone;
    }

    /// Forget everything.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    fn make_room(&mut self, site: &str) {
        if let Some(s) = self.sites.get_mut(site)
            && s.bytes > MAX_SITE_BYTES
        {
            // Some more than needed, so that this is not done again at once.
            let enough = MAX_SITE_BYTES - MAX_SITE_BYTES / 8;
            let mut turns: Vec<(u64, usize)> = s
                .kept
                .values()
                .flatten()
                .map(|e| (e.used, e.bytes()))
                .collect();
            turns.sort_unstable();
            let (mut left, mut last) = (s.bytes, 0);
            for (used, bytes) in turns {
                if left <= enough {
                    break;
                }
                left -= bytes;
                last = used;
            }
            s.kept.retain(|_, all| {
                all.retain(|e| e.used > last);
                !all.is_empty()
            });
            self.bytes -= s.bytes - left;
            s.bytes = left;
        }
        while self.bytes > MAX_BYTES {
            let others = self.sites.iter().filter(|(n, _)| *n != site);
            let oldest = others.min_by_key(|(_, s)| s.used).map(|(n, _)| n.clone());
            let Some(gone) = oldest.and_then(|n| self.sites.remove(&n)) else {
                break;
            };
            self.bytes -= gone.bytes;
        }
    }

    /// How many bytes are in use.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// How many answers there are.
    #[must_use]
    pub fn len(&self) -> usize {
        let of = |s: &Site| s.kept.values().map(Vec::len).sum::<usize>();
        self.sites.values().map(of).sum()
    }

    /// Whether there is nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
