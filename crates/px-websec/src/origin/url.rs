//! An absolute URL, as the policies here ask about it.
//!
//! It is read by the `url` crate and by nothing else (ADR 126), so that what a policy decides
//! about is what is then fetched, what a script is told and what the reader is shown. This type
//! is what is kept of it, with a limit to its length, and answers in the form that the policies
//! want.
//!
//! What is asked for it by its text is asked again when that text is read: a serialised URL
//! parses back to itself. A control character at the end once did not, and `twclid\0` became
//! `twclid`, a different parameter from the one that had just been checked.

use std::borrow::Cow;

/// Longest URL accepted, as it is written and as it is read. Longer input is refused, not
/// truncated.
pub const MAX_URL_BYTES: usize = 8192;

/// A parsed host.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Host {
    /// A lowercase ASCII domain. Letters of other scripts are in Punycode.
    Domain(String),
    /// IPv4 address.
    Ipv4([u8; 4]),
    /// IPv6 address.
    Ipv6([u16; 8]),
    /// Host of a non-special URL: validated, not interpreted.
    Opaque(String),
    /// The empty host (`file:///x`).
    Empty,
}

impl Host {
    /// Serialisation as in a URL (IPv6 in brackets).
    pub fn serialize(&self) -> String {
        match self {
            Host::Domain(d) | Host::Opaque(d) => d.clone(),
            Host::Ipv4(a) => std::net::Ipv4Addr::from(*a).to_string(),
            Host::Ipv6(p) => {
                let all: url::Host = url::Host::Ipv6(std::net::Ipv6Addr::from(*p));
                all.to_string()
            }
            Host::Empty => String::new(),
        }
    }

    fn of(url: &url::Url) -> Option<Host> {
        Some(match url.host() {
            Some(url::Host::Domain("")) => Host::Empty,
            Some(url::Host::Domain(d)) if is_special_scheme(url.scheme()) => {
                Host::Domain(d.to_string())
            }
            Some(url::Host::Domain(d)) => Host::Opaque(d.to_string()),
            Some(url::Host::Ipv4(a)) => Host::Ipv4(a.octets()),
            Some(url::Host::Ipv6(a)) => Host::Ipv6(a.segments()),
            None if url.has_authority() || url.scheme() == "file" => Host::Empty,
            None => return None,
        })
    }
}

/// A parsed absolute URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    url: url::Url,
    host: Option<Host>,
}

/// Default port of a special scheme.
pub fn default_port(scheme: &str) -> Option<u16> {
    match scheme {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        "ftp" => Some(21),
        _ => None,
    }
}

/// Whether `scheme` is a WHATWG "special" scheme.
pub fn is_special_scheme(scheme: &str) -> bool {
    matches!(scheme, "http" | "https" | "ws" | "wss" | "ftp" | "file")
}

impl Url {
    /// Parse an absolute URL; `None` for what is none, or is too long.
    pub fn parse(input: &str) -> Option<Url> {
        if input.len() > MAX_URL_BYTES {
            return None;
        }
        Self::of(url::Url::parse(&plain(input)).ok()?)
    }

    /// What `reference` names where this is the base, as a page writes it.
    pub fn join(&self, reference: &str) -> Option<Url> {
        if reference.len() > MAX_URL_BYTES {
            return None;
        }
        Self::of(self.url.join(&plain(reference)).ok()?)
    }

    fn of(url: url::Url) -> Option<Url> {
        let host = Host::of(&url);
        (url.as_str().len() <= MAX_URL_BYTES).then_some(Url { url, host })
    }

    /// Lowercase scheme, no colon.
    pub fn scheme(&self) -> &str {
        self.url.scheme()
    }
    /// Username, percent-encoded (may be empty).
    pub fn username(&self) -> &str {
        self.url.username()
    }
    /// Password, percent-encoded (may be empty).
    pub fn password(&self) -> &str {
        self.url.password().unwrap_or_default()
    }
    /// The host, if the URL has an authority.
    pub fn host(&self) -> Option<&Host> {
        self.host.as_ref()
    }
    /// The port, `None` when absent or the scheme's default.
    pub fn port(&self) -> Option<u16> {
        self.url.port()
    }
    /// The effective port: explicit or the scheme default.
    pub fn effective_port(&self) -> Option<u16> {
        self.port().or_else(|| default_port(self.scheme()))
    }
    /// Path, percent-encoded, with no dot segments.
    pub fn path(&self) -> &str {
        self.url.path()
    }
    /// Query without `?`, percent-encoded.
    pub fn query(&self) -> Option<&str> {
        self.url.query()
    }
    /// Fragment without `#`, percent-encoded.
    pub fn fragment(&self) -> Option<&str> {
        self.url.fragment()
    }
    /// Whether the scheme is special.
    pub fn is_special(&self) -> bool {
        is_special_scheme(self.scheme())
    }
    /// Whether username or password is non-empty.
    pub fn has_credentials(&self) -> bool {
        !self.username().is_empty() || !self.password().is_empty()
    }
    /// Remove username and password.
    pub fn strip_credentials(&mut self) {
        // Neither can be there where neither can be set.
        let _ = self.url.set_username("");
        let _ = self.url.set_password(None);
    }
    /// Remove the fragment.
    pub fn strip_fragment(&mut self) {
        self.url.set_fragment(None);
    }
    /// `http` -> `https` (port 80 becomes the default); `None` for any other
    /// scheme. Mixed Content "upgrade a request to a potentially trustworthy
    /// URL".
    pub fn upgraded_to_https(&self) -> Option<Url> {
        if self.scheme() != "http" {
            return None;
        }
        let mut u = self.clone();
        u.url.set_scheme("https").ok()?;
        if u.port() == Some(443) {
            u.url.set_port(None).ok()?;
        }
        Some(u)
    }
    /// Remove the path (set to `/`) and query: the "origin-only" form.
    pub fn set_origin_only(&mut self) {
        self.url.set_path("/");
        self.url.set_query(None);
    }

    /// Serialise. `exclude_fragment` omits `#...`.
    pub fn serialize(&self, exclude_fragment: bool) -> String {
        let whole = self.url.as_str();
        let fragment = self.fragment().filter(|_| exclude_fragment);
        let without = fragment.map(|f| whole.len().saturating_sub(f.len() + 1));
        whole
            .get(..without.unwrap_or(whole.len()))
            .unwrap_or(whole)
            .to_string()
    }
}

/// An address without the tabs and line breaks in it, which the URL Standard takes out before
/// it reads any of it. The library passes over them as it goes, and then takes `file:a:<tab>..`
/// for something in drive `a:`, which it is not.
fn plain(input: &str) -> Cow<'_, str> {
    let breaks = ['\t', '\n', '\r'];
    if input.contains(breaks) {
        input.replace(breaks, "").into()
    } else {
        input.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_normalises() {
        let u = Url::parse("HTTPS://User:pw@Example.COM:443/a/b?q=1#frag").unwrap();
        assert_eq!(u.scheme(), "https");
        assert_eq!(u.host(), Some(&Host::Domain("example.com".into())));
        assert_eq!(u.port(), None, "default port elided");
        assert_eq!(u.effective_port(), Some(443));
        assert_eq!(u.username(), "User");
        assert_eq!(u.password(), "pw");
        assert_eq!(u.query(), Some("q=1"));
        assert_eq!(u.fragment(), Some("frag"));
        assert_eq!(u.serialize(true), "https://User:pw@example.com/a/b?q=1");
    }

    #[test]
    fn rejects_malformed() {
        for bad in [
            "",
            "example.com",
            "http://",
            "http://exa mple.com/",
            "http://a:99999/",
            "http://a:x/",
            "http://[::1/",
            "1http://a/",
            "http://ex%00ample/",
            "http://xn--/",
            "http://xn--a/",
            "http://\u{ad}/",
            "http://a%zz/",
            "http://%ff.example/",
            "http://a\u{2048}b.example/",
            "http://256.1.1.1/",
            "http://1.2.3.4.5/",
        ] {
            assert!(Url::parse(bad).is_none(), "{bad}");
        }
        assert!(Url::parse(&format!("http://a/{}", "x".repeat(MAX_URL_BYTES))).is_none());
    }

    #[test]
    fn hosts_in_any_script_become_what_goes_over_the_wire() {
        for (written, is) in [
            ("bücher.example", "xn--bcher-kva.example"),
            ("B\u{dc}CHER.example", "xn--bcher-kva.example"),
            ("b%C3%BCcher.example", "xn--bcher-kva.example"),
            ("stra\u{df}e.example", "xn--strae-oqa.example"),
            ("\u{65e5}\u{672c}\u{8a9e}\u{3002}jp", "xn--wgv71a119e.jp"),
            ("\u{ff45}xample.com", "example.com"),
            ("ex\u{ad}ample.com", "example.com"),
            ("xn--bcher-kva.example", "xn--bcher-kva.example"),
            ("a_b.example", "a_b.example"),
            ("-a-.example", "-a-.example"),
            ("r3---sn-1.example", "r3---sn-1.example"),
            ("\u{ff11}27.0.0.1", "127.0.0.1"),
        ] {
            let url = Url::parse(&format!("http://{written}/a"));
            let shown = url.map(|u| u.serialize(true));
            assert_eq!(shown, Some(format!("http://{is}/a")), "{written}");
        }
    }

    #[test]
    fn ipv4_forms() {
        let h = |s: &str| Url::parse(s).and_then(|u| u.host().cloned());
        assert_eq!(h("http://127.0.0.1/"), Some(Host::Ipv4([127, 0, 0, 1])));
        assert_eq!(h("http://127.1/"), Some(Host::Ipv4([127, 0, 0, 1])));
        assert_eq!(h("http://0x7f.1/"), Some(Host::Ipv4([127, 0, 0, 1])));
        assert_eq!(h("http://2130706433/"), Some(Host::Ipv4([127, 0, 0, 1])));
        assert_eq!(h("http://017700000001/"), Some(Host::Ipv4([127, 0, 0, 1])));
        assert_eq!(h("http://1.2.3.4./"), Some(Host::Ipv4([1, 2, 3, 4])));
        assert_eq!(h("http://example.1/"), None, "ends in a number but invalid");
        assert!(matches!(h("http://1.example/"), Some(Host::Domain(_))));
    }

    #[test]
    fn ipv6_forms() {
        let h = |s: &str| Url::parse(s).and_then(|u| u.host().cloned());
        assert_eq!(
            h("http://[::1]/"),
            Some(Host::Ipv6([0, 0, 0, 0, 0, 0, 0, 1]))
        );
        assert_eq!(
            h("http://[::ffff:127.0.0.1]/"),
            Some(Host::Ipv6([0, 0, 0, 0, 0, 0xffff, 0x7f00, 1]))
        );
        assert_eq!(
            Url::parse("http://[2001:db8:0:0:1:0:0:1]:8080/").map(|u| u.serialize(true)),
            Some("http://[2001:db8::1:0:0:1]:8080/".to_string())
        );
        assert_eq!(
            Url::parse("http://[::1]/").map(|u| u.serialize(true)),
            Some("http://[::1]/".to_string())
        );
        assert!(h("http://[1:2:3:4:5:6:7:8:9]/").is_none());
        assert!(h("http://[1::2::3]/").is_none());
        assert!(h("http://[1:2:3:4:5:6:7::8]/").is_none());
    }

    #[test]
    fn non_special_and_file() {
        let u = Url::parse("data:text/plain,hi").unwrap();
        assert_eq!(u.host(), None);
        assert_eq!(u.path(), "text/plain,hi");
        let f = Url::parse("file:///etc/passwd").unwrap();
        assert_eq!(f.host(), Some(&Host::Empty));
        assert_eq!(f.serialize(true), "file:///etc/passwd");
        // A path without a slash does not turn into a host when serialised.
        let r = Url::parse("file:evil.test/a").unwrap();
        assert_eq!(r.serialize(true), "file:///evil.test/a");
        let a = Url::parse("about:blank").unwrap();
        assert_eq!(a.path(), "blank");
        let c = Url::parse("custom://Host:81/x").unwrap();
        assert_eq!(c.host(), Some(&Host::Opaque("Host".into())));
        assert_eq!(c.port(), Some(81));
    }

    #[test]
    fn strips_whitespace_controls() {
        let u = Url::parse("  ht\ttp://exa\nmple.com/ ").unwrap();
        assert_eq!(u.serialize(true), "http://example.com/");
    }
    #[test]
    fn path_query_and_fragment_are_percent_encoded() {
        let u = Url::parse("https://a.com/my photo\u{1}.png?q=\"a b\"&n='\u{e9}#x y`").unwrap();
        assert_eq!(u.path(), "/my%20photo%01.png");
        assert_eq!(u.query(), Some("q=%22a%20b%22&n=%27%C3%A9"));
        assert_eq!(u.fragment(), Some("x%20y%60"));
        // An existing escape is not escaped again, valid or not.
        let e = Url::parse("https://a.com/%20%zz?%41%").unwrap();
        assert_eq!((e.path(), e.query()), ("/%20%zz", Some("%41%")));
        // `'` is encoded in the query of a special scheme only.
        let n = Url::parse("custom://h/p?a='b'").unwrap();
        assert_eq!(n.query(), Some("a='b'"));
        // An opaque path keeps its spaces and quotes, not its controls.
        let d = Url::parse("data:text/html,<p>a b\u{0}</p>").unwrap();
        assert_eq!(d.path(), "text/html,<p>a b%00</p>");
    }

    #[test]
    fn a_serialised_url_parses_back_to_itself() {
        for s in [
            "https://a.com/?x=1&twclid\0#",
            "https://a.com/p \u{1f}",
            "https://a.com/?ttclid\0\0\0\0\n\0\0",
            "https://a.com/?a#frag \u{7f}",
            "http://a.com/\\x\\y?z\\",
            "https://u:p@a.com:8443/a/b;c?k=v#f?x=1",
            "custom://Host:81/x y",
            "data:text/plain,hi there\u{1}",
            "file:///tmp/a b.html",
            "file:evil.test/a",
            "file:a:\t../http:/",
            "file:",
        ] {
            let u = Url::parse(s).unwrap();
            assert_eq!(Url::parse(&u.serialize(false)), Some(u), "{s:?}");
        }
    }

    #[test]
    fn a_component_that_outgrows_the_limit_is_refused() {
        let grows = format!("https://a/?{}", "\"".repeat(MAX_URL_BYTES - 20));
        assert!(Url::parse(&grows).is_none());
    }
}
