//! Locations: what a tab can be showing, how a link or typed text resolves to one,
//! and how one is loaded: local files, the built-in `about:` pages, and `http(s)`
//! pages fetched through `px-net` (see [`crate::web`]).

use std::path::{Path, PathBuf};

use px_ui::address::UrlDisplay;
use px_websec::reference::{drive_path, file_url, percent_decode};

use crate::arrive::Arrived;

/// Pages compiled into the binary.
pub const BUILTIN: &[(&str, &str)] = &[
    (NEW_TAB, px_pages::NEW_TAB),
    ("privacy", px_pages::PRIVACY),
    ("version", px_pages::VERSION),
    // What the tests look at.
    #[cfg(any(test, feature = "testing"))]
    ("welcome", include_str!("builtin/welcome.html")),
    #[cfg(any(test, feature = "testing"))]
    ("flex", include_str!("builtin/flex.html")),
    #[cfg(any(test, feature = "testing"))]
    ("long", include_str!("builtin/long.html")),
    ("blank", "<!doctype html>"),
];

/// What the name of the page begins with that asks who is to search. The words follow.
const SEARCH: &str = "search?";

/// The page of a tab in which nothing is open.
const NEW_TAB: &str = "newtab";

/// The largest file this shell will read.
const MAX_FILE: u64 = 8 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Location {
    File(PathBuf),
    About(String),
    /// An absolute `http(s)` URL, fetched through `px-net`.
    Web(String),
}

/// Somewhere to go: a location, and the fragment in it to scroll to. The fragment
/// is kept apart because it is not part of what is loaded, and is never sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub loc: Location,
    pub fragment: Option<String>,
}

impl From<Location> for Target {
    fn from(loc: Location) -> Target {
        Target {
            loc,
            fragment: None,
        }
    }
}

/// Why something that was typed is no address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoAddress {
    /// It is words, which somebody may know something about.
    Words,
    /// It was meant as one.
    Why(String),
}

/// Split `#fragment` off a reference.
fn split_fragment(s: &str) -> (&str, Option<String>) {
    match s.split_once('#') {
        Some((head, f)) => (head, Some(f.to_string())),
        None => (s, None),
    }
}

impl Target {
    /// An `http(s)` address, which may carry a fragment.
    #[must_use]
    pub fn web(url: &str) -> Target {
        let (url, fragment) = split_fragment(url);
        Target {
            loc: Location::Web(url.to_string()),
            fragment,
        }
    }

    /// A page named on the command line. A file that is there wins, because a
    /// shell user means the file `notes.md` and not the site of that name; then
    /// it is an address, like one typed in the address bar.
    pub fn from_argument(text: &str) -> Result<Target, String> {
        if Path::new(text).is_file() {
            return Ok(Location::File(PathBuf::from(text)).into());
        }
        Target::from_address(text)
    }

    /// The words that [`Target::from_address`] makes this of, wherever that is done.
    #[must_use]
    pub fn to_address(&self) -> String {
        let at = match &self.loc {
            Location::File(p) => {
                let p = std::path::absolute(p).unwrap_or_else(|_| p.clone());
                return p.to_string_lossy().into_owned();
            }
            Location::About(name) => format!("about:{name}"),
            Location::Web(url) => url.clone(),
        };
        match &self.fragment {
            Some(f) => format!("{at}#{f}"),
            None => at,
        }
    }

    /// What was typed in the address bar: `about:name`, a `file:` or `http(s)`
    /// URL, an absolute or dotted path, or a web address without its scheme
    /// (`example.com/x`, `localhost:8080`). A relative file name is never
    /// guessed at, so no file in the current directory can stand in for a site.
    pub fn from_address(text: &str) -> Result<Target, String> {
        Target::read(text).map_err(|e| match e {
            NoAddress::Words => format!(
                "\u{201c}{}\u{201d} is not an address. One looks like example.com.",
                text.trim()
            ),
            NoAddress::Why(why) => why,
        })
    }

    /// As [`Target::from_address`], and whether it is words when it is none.
    pub fn read(text: &str) -> Result<Target, NoAddress> {
        let t = text.trim();
        if t.is_empty() {
            return Err(NoAddress::Why("empty address".into()));
        }
        if let Some(rest) = strip_scheme(t, "about:") {
            let (name, fragment) = split_fragment(rest);
            return Ok(Target {
                loc: Location::About(name.to_string()),
                fragment,
            });
        }
        if let Some(rest) = strip_scheme(t, "file:") {
            return file_target(rest)
                .ok_or_else(|| NoAddress::Why("that file address could not be understood".into()));
        }
        if is_path(t) {
            return Ok(Location::File(PathBuf::from(t)).into());
        }
        let web = |address: &str| {
            px_net::browse::address_from_text(address)
                .map(|u| Target::web(&u))
                .ok_or_else(|| NoAddress::Why("that web address could not be understood".into()))
        };
        if strip_scheme(t, "http://").is_some() || strip_scheme(t, "https://").is_some() {
            return web(t);
        }
        match typed_host(t) {
            // This machine: nothing leaves it, and a local server rarely has a
            // certificate.
            Some(host) if is_loopback(host) => web(&format!("http://{t}")),
            Some(_) => web(&format!("https://{t}")),
            None if has_scheme(t) => Err(NoAddress::Why(format!(
                "{} pages are not available: this build opens web (http, https) and local pages only",
                t.split(':').next().unwrap_or("network")
            ))),
            None => Err(NoAddress::Words),
        }
    }

    /// Resolve a link `href` found on this page, whose relative links are against
    /// `base` when it is a web page. `None` means "do nothing": a target this
    /// kind of page may not open.
    pub fn resolve(&self, base: Option<&str>, href: &str) -> Option<Target> {
        let h = href.trim();
        if let Location::Web(own) = &self.loc {
            return px_net::browse::resolve(base.unwrap_or(own), h).map(|u| Target::web(&u));
        }
        // The empty page of a window that a script opened is relative to that script's page.
        if let (Location::About(_), Some(base)) = (&self.loc, base) {
            return px_net::browse::resolve(base, h).map(|u| Target::web(&u));
        }
        let (h, fragment) = split_fragment(h);
        let h = h.split('?').next().unwrap_or("");
        if h.is_empty() {
            return Some(Target {
                loc: self.loc.clone(),
                fragment,
            });
        }
        if let Some(name) = strip_scheme(h, "about:") {
            return Some(Target {
                loc: Location::About(name.to_string()),
                fragment,
            });
        }
        if let Some(rest) = strip_scheme(h, "file:") {
            return file_target(rest).map(|t| Target {
                loc: t.loc,
                fragment,
            });
        }
        // Of ours one says who can be asked to search, and another where a site may be.
        let is_web = strip_scheme(h, "http://").or_else(|| strip_scheme(h, "https://"));
        if matches!(self.loc, Location::About(_)) && is_web.is_some() {
            return px_net::browse::resolve(href, href).map(|u| Target::web(&u));
        }
        // A backslash is a slash in a `file:` URL; two of them name a server.
        let h = h.replace('\\', "/");
        if has_scheme(&h) || h.starts_with("//") {
            return None;
        }
        let dir: PathBuf = match &self.loc {
            Location::File(p) => p.parent().map(Path::to_path_buf).unwrap_or_default(),
            Location::About(_) | Location::Web(_) => PathBuf::new(),
        };
        Some(Target {
            loc: Location::File(dir.join(percent_decode(&h)?)),
            fragment,
        })
    }

    /// The address bar: scheme hidden in the edit text, the file name emphasised.
    pub fn display(&self) -> UrlDisplay {
        self.loc.display(self.fragment.as_deref())
    }
}

/// Whether what goes to and fro with an address can be read on the way: it is an `http` one,
/// and not of this computer.
pub(crate) fn is_plain(url: &str) -> bool {
    use px_websec::csp::url::{CspUrl, is_potentially_trustworthy};
    CspUrl::parse(url).is_some_and(|u| !is_potentially_trustworthy(&u))
}

/// A host in what stands before the name that its owner registered, that, and the port. One
/// that nobody registered, such as a number, is all of the second.
pub(crate) fn parts_of(host: &str) -> (&str, &str, &str) {
    let name = host.rfind(':').map_or(host, |i| match host.get(i + 1..) {
        // The last of a number in brackets is no port.
        Some(p) if p.bytes().all(|b| b.is_ascii_digit()) && !p.is_empty() => &host[..i],
        _ => host,
    });
    let port = &host[name.len()..];
    let list = px_net::psl::PublicSuffixList::shipped();
    let own = list.and_then(|l| l.registrable_domain(name));
    // A dot at the end is of no meaning, and goes with the name.
    let dotted = name.trim_end_matches('.').len();
    let at = own.and_then(|own| dotted.checked_sub(own.len()));
    let at = at.filter(|i| *i == 0 || name.get(..*i).is_some_and(|b| b.ends_with('.')));
    let (before, own) = name.split_at_checked(at.unwrap_or(0)).unwrap_or(("", name));
    (before, own, port)
}

/// What follows `scheme` in `s`, whatever the case of the scheme.
fn strip_scheme<'a>(s: &'a str, scheme: &str) -> Option<&'a str> {
    let head = s.get(..scheme.len())?;
    if head.eq_ignore_ascii_case(scheme) {
        s.get(scheme.len()..)
    } else {
        None
    }
}

/// The file in a `file:` URL, given what follows `file:`. A URL that names
/// another machine is refused: opening it would sign in to that machine.
fn file_target(rest: &str) -> Option<Target> {
    let (rest, fragment) = split_fragment(rest);
    let rest = rest.split('?').next()?.replace('\\', "/");
    let path = match rest.strip_prefix("//") {
        Some(r) => {
            let r = r.strip_prefix("localhost/").map_or(r, |_| &r[9..]);
            if !r.starts_with('/') {
                return None;
            }
            r
        }
        None => rest.as_str(),
    };
    if path.starts_with("//") {
        return None;
    }
    Some(Target {
        loc: Location::File(PathBuf::from(drive_path(&percent_decode(path)?))),
        fragment,
    })
}

/// Typed text that can only be a path: absolute, dotted, or with a drive letter.
fn is_path(t: &str) -> bool {
    let b = t.as_bytes();
    let drive = b.first().is_some_and(u8::is_ascii_alphabetic)
        && b.get(1) == Some(&b':')
        && matches!(b.get(2), Some(b'/' | b'\\'));
    drive
        || t.starts_with(['/', '\\'])
        || ["./", "../", ".\\", "..\\"]
            .iter()
            .any(|p| t.starts_with(p))
}

/// The host in typed text that reads as a web address without a scheme, or
/// `None` when it does not: words, or something with another scheme.
fn typed_host(t: &str) -> Option<&str> {
    let authority = t.split(['/', '\\', '?', '#']).next()?;
    if authority.contains(char::is_whitespace) {
        return None;
    }
    if authority.starts_with('[') {
        let end = authority.find(']')?;
        return authority.get(..=end);
    }
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if port.is_some_and(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let last = host.trim_end_matches('.').rsplit('.').next()?;
    let number = !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit());
    let named = if number {
        // `3.14` is a number and not the address 3.0.0.14 it would parse as.
        host.parse::<std::net::Ipv4Addr>().is_ok()
    } else {
        // `nas/` is a computer at home, and `and/or` is words.
        let ends = t.strip_suffix('/') == Some(authority);
        !last.is_empty() && (host.contains('.') || port.is_some() || ends || is_loopback(host))
    };
    named.then_some(host)
}

/// A name or address of this machine.
fn is_loopback(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    h == "localhost"
        || h.ends_with(".localhost")
        || h == "[::1]"
        || h.parse::<std::net::Ipv4Addr>()
            .is_ok_and(|a| a.is_loopback())
}

impl Location {
    /// Where a tab is that has nothing open yet.
    #[must_use]
    pub fn new_tab() -> Location {
        Location::About(NEW_TAB.into())
    }

    /// What is kept and what is sent.
    #[must_use]
    pub fn privacy() -> Location {
        Location::About("privacy".into())
    }

    /// Where words are that are no address, until the reader says who to ask about them.
    #[must_use]
    pub fn words(words: &str) -> Location {
        Location::About(format!("{SEARCH}{words}"))
    }

    /// A page with nothing in it, for a window that a script fills later.
    pub(crate) fn blank() -> Location {
        Location::About("blank".into())
    }

    fn display(&self, fragment: Option<&str>) -> UrlDisplay {
        let mark = fragment.map(|f| format!("#{f}")).unwrap_or_default();
        match self {
            // There is an address to be entered, and none to be read.
            Location::About(n) if n == NEW_TAB => UrlDisplay::default(),
            Location::About(n) if n.starts_with(SEARCH) => {
                UrlDisplay::from_parts("", "", "", n.strip_prefix(SEARCH).unwrap_or(n))
            }
            Location::About(n) => UrlDisplay::from_parts("about:", "", n, &mark),
            Location::Web(u) => {
                // What is before and behind the part that somebody had to register can say
                // whatever they like, such as another site's name.
                let (scheme, rest) = u.split_once("://").unwrap_or(("https", u.as_str()));
                let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
                let (host, tail) = rest.split_at(end);
                // A name and a password to sign in with, which nothing is opened with, can
                // look like a host.
                let host = host.rsplit('@').next().unwrap_or(host);
                let tail = if tail == "/" && mark.is_empty() {
                    ""
                } else {
                    tail
                };
                let (before, own, port) = parts_of(host);
                let shown = UrlDisplay::from_parts(
                    &format!("{scheme}://"),
                    before,
                    own,
                    &format!("{port}{tail}{mark}"),
                );
                if is_plain(u) {
                    shown.noted(px_brand::ui::NOT_ENCRYPTED)
                } else {
                    shown
                }
            }
            Location::File(p) => {
                // As a URL, so what is shown can be typed back: only the
                // characters that would end the path are escaped.
                let abs = std::path::absolute(p).unwrap_or_else(|_| p.clone());
                let url = file_url(&abs.to_string_lossy())
                    .replace('%', "%25")
                    .replace('#', "%23")
                    .replace('?', "%3F");
                let path = url.strip_prefix("file://").unwrap_or(&url);
                let (dir, name) = path.split_at(path.rfind('/').map_or(0, |i| i + 1));
                UrlDisplay::from_parts("file://", dir, name, &mark)
            }
        }
    }

    /// A tab title for a page that has none of its own.
    pub fn fallback_title(&self) -> String {
        match self {
            Location::About(n) => n.clone(),
            Location::Web(u) => u
                .split_once("://")
                .map_or(u.as_str(), |(_, r)| r)
                .split(['/', '?', '#'])
                .next()
                .unwrap_or("")
                .to_string(),
            Location::File(p) => p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        }
    }

    /// The page itself, if that is on this computer; `None` for one that is not.
    #[must_use]
    pub fn open(&self) -> Option<Arrived> {
        Some(match self {
            Location::Web(_) => return None,
            Location::About(n) if n.starts_with(SEARCH) => {
                let words = n.strip_prefix(SEARCH).unwrap_or(n);
                Arrived::own(&crate::search::page(words))
            }
            Location::About(n) => match BUILTIN.iter().find(|(name, _)| name == n) {
                Some((_, source)) => Arrived::own(source),
                None => Arrived::failed(&error_page(&format!(
                    "there is no built-in page called about:{n}"
                ))),
            },
            Location::File(p) => match read_file(p) {
                Ok(body) => Arrived::file(p, body),
                Err(why) => Arrived::failed(&error_page(&why)),
            },
        })
    }
}

fn read_file(p: &Path) -> Result<Vec<u8>, String> {
    let meta = std::fs::metadata(p).map_err(|e| format!("cannot open {}: {e}", p.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a file", p.display()));
    }
    if meta.len() > MAX_FILE {
        return Err(format!("{} is too large", p.display()));
    }
    std::fs::read(p).map_err(|e| format!("cannot read {}: {e}", p.display()))
}

/// `scheme:` at the start (two or more letters, so a Windows drive letter is a
/// path, not a scheme).
fn has_scheme(s: &str) -> bool {
    let Some((head, _)) = s.split_once(':') else {
        return false;
    };
    head.len() >= 2
        && head.starts_with(|c: char| c.is_ascii_alphabetic())
        && head
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// A page that says one thing, which is no error.
pub fn note_page(msg: &str) -> String {
    px_pages::note("Nothing to show", msg)
}

pub fn error_page(msg: &str) -> String {
    px_pages::note("This could not be opened", msg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use px_ui::address::Emphasis;

    fn file(p: &str) -> Result<Target, String> {
        Ok(Location::File(p.into()).into())
    }
    fn web(u: &str) -> Result<Target, String> {
        Ok(Target::web(u))
    }

    /// Whether anybody on the way can read it is said, and is no part of the address.
    #[test]
    fn an_address_says_when_it_is_not_encrypted() {
        for (url, plain) in [
            ("http://shop.example/a", true),
            ("http://192.0.2.7/a", true),
            ("https://shop.example/a", false),
            ("http://localhost:8080/a", false),
            ("http://127.0.0.1/a", false),
            ("http://localhost.shop.example/a", true),
        ] {
            let shown = Target::web(url).display();
            let note = if plain {
                px_brand::ui::NOT_ENCRYPTED
            } else {
                ""
            };
            assert_eq!((shown.note.as_str(), shown.edit_text.as_str()), (note, url));
        }
        assert_eq!(Target::from(Location::new_tab()).display().note, "");
    }

    /// What stands out is what somebody had to register, whatever the rest says.
    #[test]
    fn the_name_of_the_site_stands_out() {
        for (url, parts) in [
            ("https://shop.example/", ["", "shop.example", ""]),
            ("https://www.shop.example/a", ["www.", "shop.example", "/a"]),
            (
                "https://bank.example.account-check.test:8443/bank.example",
                ["bank.example.", "account-check.test", ":8443/bank.example"],
            ),
            ("https://a.b.co.uk/x", ["a.", "b.co.uk", "/x"]),
            // Pages of somebody who is not who the host belongs to.
            ("https://bank.github.io/", ["", "bank.github.io", ""]),
            ("https://github.io/", ["", "github.io", ""]),
            ("http://192.0.2.7:81/a", ["", "192.0.2.7", ":81/a"]),
            ("http://[::1]:81/", ["", "[::1]", ":81"]),
            ("http://[::1]/", ["", "[::1]", ""]),
            ("http://localhost:80/", ["", "localhost", ":80"]),
            // Letters that look like others are never shown as those.
            ("https://xn--pypal-4ve.com/", ["", "xn--pypal-4ve.com", ""]),
        ] {
            let shown = Target::web(url).display();
            let of = |e| {
                let all = shown.segments.iter().filter(|s| s.emphasis == e);
                all.map(|s| s.text.clone()).collect::<Vec<_>>()
            };
            let (strong, muted) = (of(Emphasis::Strong), of(Emphasis::Muted));
            assert_eq!(strong, [parts[1]], "{url}");
            let rest = parts.iter().enumerate();
            let rest = rest.filter(|(i, p)| *i != 1 && !p.is_empty());
            assert_eq!(muted, rest.map(|(_, p)| *p).collect::<Vec<_>>(), "{url}");
        }
        // Who types letters of another script gets what goes over the wire.
        let typed = Target::from_address("https://p\u{430}ypal.com/").expect("an address");
        assert!(typed.display().edit_text.starts_with("https://xn--"));
        // A name before an @ is not the host. Who types one is told that it is no address.
        assert!(Target::from_address("https://bank.example@else.test/").is_err());
        let link = Target::web("https://bank.example:pass@else.test/");
        assert_eq!(link.display().edit_text, "https://else.test");
    }

    /// Every line of `tests/spoof/addresses.txt`.
    #[test]
    fn no_address_passes_for_another_sites() {
        let corpus = include_str!("../../../tests/spoof/addresses.txt");
        let page = Target::web("https://page.test/dir/");
        let (mut tried, mut wrong) = (0, Vec::new());
        for line in corpus
            .lines()
            .filter(|l| !l.starts_with('%') && !l.is_empty())
        {
            let (address, own) = line.rsplit_once(" => ").expect("two sides");
            let address = written_out(address);
            for way in [
                page.resolve(None, &address),
                Target::from_address(&address).ok(),
            ] {
                let shown = way.map(|t| t.display());
                let strong = shown.as_ref().and_then(|d| {
                    let mut all = d.segments.iter();
                    all.find(|s| s.emphasis == Emphasis::Strong)
                });
                let strong = strong.map_or("", |s| s.text.as_str());
                if strong != own && !strong.is_empty() {
                    wrong.push(format!("{line}: {strong}"));
                }
                let text = shown.map(|d| d.edit_text).unwrap_or_default();
                let host = text.split("://").nth(1).unwrap_or_default();
                let host = host.split('/').next().unwrap_or_default();
                assert!(host.is_ascii(), "{line}: {host}");
            }
            tried += 1;
        }
        assert_eq!(wrong, [""; 0]);
        assert!(tried >= 40, "{tried}");
    }

    /// `\u{…}` for what cannot be seen, or not be told from something else.
    fn written_out(s: &str) -> String {
        let mut out = String::new();
        let mut rest = s;
        while let Some((before, after)) = rest.split_once("\\u{") {
            let (code, after) = after.split_once('}').expect("an end");
            let c = u32::from_str_radix(code, 16).ok().and_then(char::from_u32);
            out.push_str(before);
            out.push(c.expect("a character"));
            rest = after;
        }
        out + rest
    }

    #[test]
    fn typed_addresses() {
        let t = Target::from_address;
        assert_eq!(t("about:long"), Ok(Location::About("long".into()).into()));
        assert_eq!(t("nas/"), web("https://nas/"));
        assert_eq!(Target::read(" nas "), Err(NoAddress::Words));
        assert_eq!(t(" /tmp/a.html "), file("/tmp/a.html"));
        assert_eq!(t("./a.html"), file("./a.html"));
        assert_eq!(t("C:\\pages\\a.html"), file("C:\\pages\\a.html"));
        assert_eq!(t("https://example.com"), web("https://example.com/"));
        assert_eq!(t("HTTP://example.com/A"), web("http://example.com/A"));
        // A bare host is a web address, over https.
        assert_eq!(t("example.com"), web("https://example.com/"));
        assert_eq!(t("example.com/a?b=c#d"), web("https://example.com/a?b=c#d"));
        assert_eq!(t("example.com:8443/a"), web("https://example.com:8443/a"));
        assert_eq!(t("192.0.2.7"), web("https://192.0.2.7/"));
        // This machine is http.
        assert_eq!(t("localhost"), web("http://localhost/"));
        assert_eq!(t("localhost:8080/x"), web("http://localhost:8080/x"));
        assert_eq!(t("127.0.0.1:9"), web("http://127.0.0.1:9/"));
        assert_eq!(t("[::1]:8080"), web("http://[::1]:8080/"));
        // The fragment is kept apart.
        let x = t("https://example.com/p#part").unwrap();
        assert_eq!(x.loc, Location::Web("https://example.com/p".into()));
        assert_eq!(x.fragment.as_deref(), Some("part"));
    }

    #[test]
    fn typed_text_that_is_no_address() {
        for t in [
            "",
            "ftp://example.com/",
            "javascript:alert(1)",
            "mailto:a@example.com",
            "hello",
            "what is example.com",
            "3.14",
            "and/or",
            "1.2.3.4.5",
            "user@example.com",
            "user:pass@example.com",
            "https://user:pass@example.com/",
            "...",
        ] {
            assert!(Target::from_address(t).is_err(), "{t}");
        }
    }

    #[test]
    fn file_addresses() {
        let t = Target::from_address;
        assert_eq!(t("file:///tmp/a.html"), file("/tmp/a.html"));
        assert_eq!(t("file://localhost/tmp/a.html"), file("/tmp/a.html"));
        assert_eq!(t("file:///tmp/a%20b.html"), file("/tmp/a b.html"));
        // The slash before a drive letter belongs to the URL.
        assert_eq!(t("file:///C:/pages/a.html"), file("C:/pages/a.html"));
        assert_eq!(
            t("file:///tmp/a.html#x").unwrap().fragment.as_deref(),
            Some("x")
        );
        // Another machine: opening it on Windows would sign in to it.
        for u in [
            "file://server/share/a.html",
            "file:////server/share/a.html",
            "file:\\\\server\\share\\a.html",
        ] {
            assert!(t(u).is_err(), "{u}");
        }
    }

    #[test]
    fn a_file_named_on_the_command_line_wins_but_not_in_the_address_bar() {
        // Cargo runs a crate's tests in its own directory.
        assert_eq!(Target::from_argument("Cargo.toml"), file("Cargo.toml"));
        assert_eq!(
            Target::from_address("Cargo.toml"),
            web("https://cargo.toml/")
        );
        assert_eq!(
            Target::from_argument("example.com"),
            web("https://example.com/")
        );
    }

    #[test]
    fn the_address_shown_can_be_typed_back() {
        let name = if cfg!(windows) {
            "C:\\pages\\50% off #1.html"
        } else {
            "/pages/50% off #1?.html"
        };
        let here = Target {
            loc: Location::File(name.into()),
            fragment: Some("part".into()),
        };
        let again = Target::from_address(&here.display().edit_text).unwrap();
        assert_eq!(again.fragment, here.fragment);
        assert_eq!(again.display(), here.display());
        let here = Target::web("https://example.com/#part");
        assert_eq!(here.display().edit_text, "https://example.com/#part");
    }

    #[test]
    fn links_resolve_locally_or_not_at_all() {
        let here: Target = Location::File("/pages/a/index.html".into()).into();
        let r = |h: &str| here.resolve(None, h);
        assert_eq!(
            r("b.html#top"),
            Some(Target {
                loc: Location::File("/pages/a/b.html".into()),
                fragment: Some("top".into())
            })
        );
        assert_eq!(r("../c.html"), file("/pages/a/../c.html").ok());
        assert_eq!(r("my%20page.html?x"), file("/pages/a/my page.html").ok());
        assert_eq!(r("about:flex"), Some(Location::About("flex".into()).into()));
        assert_eq!(
            r("#frag"),
            Some(Target {
                loc: here.loc.clone(),
                fragment: Some("frag".into())
            })
        );
        for h in [
            "https://example.com/x",
            "//example.com/x",
            "\\\\server\\share\\x.html",
            "file://server/share/x.html",
            "javascript:alert(1)",
            "mailto:a@b.c",
        ] {
            assert_eq!(r(h), None, "{h}");
        }
    }

    #[test]
    fn web_links_resolve_against_the_base() {
        let page = Target::web("https://example.com/a/b.html#old");
        let r = |h: &str| page.resolve(None, h);
        assert_eq!(
            r("../c.html?x#y"),
            web("https://example.com/c.html?x#y").ok()
        );
        assert_eq!(r("#frag"), web("https://example.com/a/b.html#frag").ok());
        assert_eq!(r("//other.org/"), web("https://other.org/").ok());
        for h in ["javascript:alert(1)", "mailto:a@b.c", "file:///etc/passwd"] {
            assert_eq!(r(h), None, "{h}");
        }
        let base = Some("https://example.org/docs/");
        assert_eq!(
            page.resolve(base, "x.html"),
            web("https://example.org/docs/x.html").ok()
        );
        // HTML: a fragment-only link is relative to the base like any other.
        assert_eq!(
            page.resolve(base, "#x"),
            web("https://example.org/docs/#x").ok()
        );
    }

    #[test]
    fn failures_are_pages() {
        let l = Location::About("nope".into()).open().unwrap();
        assert!(l.failed);
        let said = String::from_utf8(l.body).unwrap();
        assert!(said.contains("no built-in page"));
        let l = Location::File("/nonexistent/x.html".into()).open().unwrap();
        assert!(l.failed);
    }

    #[test]
    fn every_builtin_loads() {
        for (n, _) in BUILTIN {
            assert!(!Location::About((*n).into()).open().unwrap().failed);
        }
    }
}
