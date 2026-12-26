//! `data:` URLs: the "data: URL processor" of the Fetch Standard.
//!
//! The bytes are in the address, so nothing here touches the network, a cookie or
//! a partition. A page's Content-Security-Policy still decides whether it may be used,
//! which is for the caller to have asked.
//!
//! The input is whatever a page wrote. Both the address and the decoded body are
//! bounded by the caller's limit before anything is allocated for them.

/// What a `data:` URL holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataUrl {
    /// The media type without parameters, lower case. An address that gives none,
    /// or one that is not `type/subtype`, is `text/plain`, as the Standard says.
    pub essence: String,
    /// All of it, as a `Content-Type` says it.
    pub kind: String,
    /// The decoded body.
    pub body: Vec<u8>,
}

/// Whether `url` has the `data` scheme, white space before it ignored.
#[must_use]
pub fn is_data_url(url: &str) -> bool {
    url.trim_start_matches(|c: char| c <= ' ')
        .get(..5)
        .is_some_and(|s| s.eq_ignore_ascii_case("data:"))
}

/// Decode `url`. `None` when it is not a `data:` URL, has no comma, holds base64
/// that does not decode, or the body would be longer than `max_body` bytes.
///
/// A `#` ends the body, as in every URL: an unescaped one inside inline SVG
/// truncates the picture here as it does in other browsers.
#[must_use]
pub fn decode(url: &str, max_body: usize) -> Option<DataUrl> {
    if !is_data_url(url) {
        return None;
    }
    let rest = url.trim_matches(|c: char| c <= ' ').get(5..)?;
    let rest = rest.split('#').next().unwrap_or("");
    let (mime, body) = rest.split_once(',')?;
    // Every body byte needs at least one address byte; percent-encoding uses three
    // and base64 four for three. Anything past this cannot fit, whatever it is.
    if body.len() > max_body.saturating_mul(3) {
        return None;
    }
    let mime = mime.trim_matches(|c: char| c.is_ascii_whitespace());
    let (mime, base64) = match strip_base64_marker(mime) {
        Some(m) => (m, true),
        None => (mime, false),
    };
    let mut bytes = percent_decode(body);
    if base64 {
        bytes = forgiving_base64(&bytes)?;
    }
    if bytes.len() > max_body {
        return None;
    }
    Some(DataUrl {
        essence: essence(mime),
        kind: whole(mime),
        body: bytes,
    })
}

/// The media type before a trailing `; base64` (any case, spaces allowed before
/// the word), or `None` when there is no such marker.
fn strip_base64_marker(mime: &str) -> Option<&str> {
    let at = mime.len().checked_sub(6)?;
    let word = mime.get(at..)?;
    if !word.eq_ignore_ascii_case("base64") {
        return None;
    }
    mime.get(..at)?.trim_end_matches(' ').strip_suffix(';')
}

fn is_token(s: &str) -> bool {
    let of_one = |b| u8::is_ascii_alphanumeric(&b) || b"!#$%&'*+-.^_`|~".contains(&b);
    !s.is_empty() && s.bytes().all(of_one)
}

fn essence(mime: &str) -> String {
    let e = mime.split(';').next().unwrap_or("").trim();
    match e.split_once('/') {
        Some((t, s)) if is_token(t) && is_token(s) => e.to_ascii_lowercase(),
        _ => "text/plain".to_string(),
    }
}

/// The media type with what is said about it. One that has only that is of plain text, and
/// one that is none at all is that as it once was.
fn whole(mime: &str) -> String {
    let (e, rest) = mime.split_once(';').unwrap_or((mime, ""));
    let is_good = e.trim().split_once('/');
    let is_good = is_good.is_some_and(|(t, s)| is_token(t) && is_token(s));
    if !(is_good || mime.starts_with(';')) {
        return "text/plain;charset=US-ASCII".to_owned();
    }
    let mut out = essence(mime);
    let mut names: Vec<String> = Vec::new();
    for (name, value) in rest.split(';').filter_map(|p| p.split_once('=')) {
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim_end();
        if is_token(&name) && is_token(value) && !names.contains(&name) {
            out = format!("{out};{name}={value}");
            names.push(name);
        }
    }
    out
}

fn hex(b: u8) -> Option<u8> {
    char::from(b)
        .to_digit(16)
        .and_then(|d| u8::try_from(d).ok())
}

/// "String percent-decode": a `%` not followed by two hex digits stands for
/// itself. Tabs and newlines are dropped, as the URL parser drops them.
fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while let Some(&c) = b.get(i) {
        if c == b'%'
            && let (Some(h), Some(l)) = (
                b.get(i + 1).copied().and_then(hex),
                b.get(i + 2).copied().and_then(hex),
            )
        {
            out.push(h << 4 | l);
            i += 3;
            continue;
        }
        if !matches!(c, b'\t' | b'\n' | b'\r') {
            out.push(c);
        }
        i += 1;
    }
    out
}

/// "Forgiving-base64 decode" (Infra Standard): ASCII white space is ignored, the
/// padding may be missing, and leftover bits are discarded. Anything else that
/// is not base64 is a failure.
fn forgiving_base64(input: &[u8]) -> Option<Vec<u8>> {
    let mut data: Vec<u8> = input
        .iter()
        .copied()
        .filter(|b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0c))
        .collect();
    if data.len().is_multiple_of(4) {
        for _ in 0..2 {
            if data.last() == Some(&b'=') {
                data.pop();
            }
        }
    }
    if data.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(data.len() / 4 * 3 + 2);
    for chunk in data.chunks(4) {
        let mut bits = 0u32;
        for &b in chunk {
            let v = match b {
                b'A'..=b'Z' => b - b'A',
                b'a'..=b'z' => b - b'a' + 26,
                b'0'..=b'9' => b - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => return None,
            };
            bits = bits << 6 | u32::from(v);
        }
        // Left-align a short final group: 2 characters hold 1 byte, 3 hold 2.
        let missing = 4usize.saturating_sub(chunk.len());
        for _ in 0..missing {
            bits <<= 6;
        }
        let [_, a, b, c] = bits.to_be_bytes();
        out.extend([a, b, c].into_iter().take(3usize.saturating_sub(missing)));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    fn d(url: &str) -> Option<(String, String)> {
        decode(url, 1000).map(|d| (d.essence, String::from_utf8_lossy(&d.body).into_owned()))
    }
    #[test]
    fn all_of_the_type_is_told_as_a_header_says_it() {
        for (url, kind) in [
            ("data:,a", "text/plain;charset=US-ASCII"),
            ("data:;charset=UTF-8,a", "text/plain;charset=UTF-8"),
            (
                "data:text/HTML; Charset=utf-8;x;charset=b,a",
                "text/html;charset=utf-8",
            ),
            ("data:image/png;base64,YQ==", "image/png"),
            ("data:nothing,a", "text/plain;charset=US-ASCII"),
        ] {
            assert_eq!(decode(url, 1000).unwrap().kind, kind, "{url}");
        }
    }

    fn ok(essence: &str, body: &str) -> Option<(String, String)> {
        Some((essence.into(), body.into()))
    }

    #[test]
    fn types_and_bodies() {
        assert_eq!(d("data:,hi%20there"), ok("text/plain", "hi there"));
        assert_eq!(d("data:text/css,a{b:c}"), ok("text/css", "a{b:c}"));
        assert_eq!(d(" DATA:Image/PNG;x=y,z"), ok("image/png", "z"));
        assert_eq!(d("data:nonsense,z"), ok("text/plain", "z"));
        assert_eq!(d("data:;charset=utf-8,z"), ok("text/plain", "z"));
        // Only the first comma separates; a bare percent sign stands.
        assert_eq!(d("data:,a,b%zz%4"), ok("text/plain", "a,b%zz%4"));
        assert_eq!(d("data:text/plain"), None, "no comma");
        assert_eq!(d("http://a/,x"), None);
        assert_eq!(d("dat\u{e9}:,x"), None);
    }

    #[test]
    fn a_fragment_ends_the_body() {
        assert_eq!(d("data:,abc#def"), ok("text/plain", "abc"));
        assert_eq!(d("data:,abc%23def"), ok("text/plain", "abc#def"));
    }

    #[test]
    fn base64_is_forgiving_in_the_ways_the_standard_names() {
        for (src, want) in [
            ("aGk=", "hi"),
            ("aGk", "hi"),
            (" a G\nk = ", "hi"),
            ("aGk%3D", "hi"),
            ("YWJj", "abc"),
            ("YWJjZA==", "abcd"),
            // Non-zero leftover bits are discarded.
            ("aGl=", "hi"),
            ("", ""),
        ] {
            assert_eq!(
                d(&format!("data:a/b;base64,{src}")),
                ok("a/b", want),
                "{src}"
            );
        }
        for bad in ["a", "aGk==", "aGk=x", "a-_b", "====", "aG=k"] {
            assert_eq!(d(&format!("data:a/b;base64,{bad}")), None, "{bad}");
        }
        assert_eq!(d("data:a/b;charset=x;  BASE64,aGk="), ok("a/b", "hi"));
        // `base64` is a marker only at the end and after a semicolon.
        assert_eq!(d("data:base64,aGk="), ok("text/plain", "aGk="));
        assert_eq!(d("data:a/b;base64;x=y,aGk="), ok("a/b", "aGk="));
    }

    #[test]
    fn the_body_is_bounded() {
        assert!(decode("data:,abcd", 4).is_some());
        assert!(decode("data:,abcde", 4).is_none());
        assert!(decode("data:;base64,YWJjZGU=", 4).is_none());
        assert!(decode(&format!("data:,{}", "%41".repeat(4)), 4).is_some());
        assert!(decode(&format!("data:,{}", "%41".repeat(5)), 4).is_none());
    }

    #[test]
    fn hostile_addresses_do_not_panic() {
        let seed = "data:image/svg+xml;charset=\u{1F600};base64,PHN2Zz48L3N2Zz4=%C3%A9#x";
        for i in 0..seed.len() {
            if let Some(s) = seed.get(..i) {
                let _ = decode(s, 64);
            }
            if let Some(s) = seed.get(i..) {
                let _ = decode(&format!("data:{s}"), 64);
            }
        }
    }
}
