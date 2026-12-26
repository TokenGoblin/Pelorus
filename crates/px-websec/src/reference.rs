//! A reference a page wrote, against the address it is relative to.
//!
//! Pure text to text, like the rest of this crate, so that the process that reads a page
//! can name what it wants without linking what fetches it.

use crate::origin::Url;

/// Resolve `reference` against the absolute http(s) URL `base`. `None` for what is not an
/// http(s) result, and for what is no address at all: that is never a file beside the page. The
/// fragment is kept so the caller can decide what to do with it.
#[must_use]
pub fn resolve(base: &str, reference: &str) -> Option<String> {
    let is_web = |u: &Url| matches!(u.scheme(), "http" | "https");
    let base = Url::parse(base).filter(is_web)?;
    let named = base.join(reference).filter(is_web)?;
    Some(named.serialize(false))
}

/// Whether `s` begins with a scheme and its colon.
#[must_use]
pub fn starts_with_scheme(s: &str) -> bool {
    let Some((head, _)) = s.split_once(':') else {
        return false;
    };
    !head.is_empty()
        && head.starts_with(|c: char| c.is_ascii_alphabetic())
        && head
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// Percent-decode `s` (bytes that are not valid UTF-8 after decoding make it
/// `None`).
#[must_use]
pub fn percent_decode(s: &str) -> Option<String> {
    String::from_utf8(percent_bytes(s)).ok()
}

/// The same with U+FFFD for what is no text, as the parts of a page are named by an address
/// (HTML, "the indicated part of the document").
#[must_use]
pub fn percent_text(s: &str) -> String {
    String::from_utf8_lossy(&percent_bytes(s)).into_owned()
}

/// The bytes that `s` stands for (URL, "percent-decode").
#[must_use]
pub fn percent_bytes(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0usize;
    while let Some(&c) = b.get(i) {
        if c == b'%' {
            let hi = b.get(i + 1).and_then(|&h| (h as char).to_digit(16));
            let lo = b.get(i + 2).and_then(|&l| (l as char).to_digit(16));
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

/// `file://` + an absolute path, as a URL a CSS engine can resolve against.
/// On Windows the path is `C:\dir\p.html`, and `file://C:\dir\p.html` is a
/// host `C` plus garbage on any parser that does not carry the drive-letter
/// quirk; the URL is `file:///C:/dir/p.html`.
#[must_use]
pub fn file_url(path: &str) -> String {
    let slashed = path.replace('\\', "/");
    if slashed.starts_with('/') {
        format!("file://{slashed}")
    } else {
        format!("file:///{slashed}")
    }
}

/// The path in a `file:` URL, with the leading `/` of `/C:/dir` dropped: that
/// slash belongs to the URL, and `/C:/dir` is not a path on Windows.
#[must_use]
pub fn drive_path(path: &str) -> String {
    let drive = path
        .strip_prefix('/')
        .filter(|p| matches!(p.as_bytes(), [d, b':', ..] if d.is_ascii_alphabetic()));
    drive.unwrap_or(path).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Some of what the URL Standard's own tests ask, all of which hold (ADR 126).
    #[test]
    fn a_reference_is_read_as_the_web_reads_it() {
        const BASE: &str = "http://page.test/dir/file?q#f";
        for (written, is) in [
            ("a", "http://page.test/dir/a"),
            ("", "http://page.test/dir/file?q"),
            ("#x", "http://page.test/dir/file?q#x"),
            ("?x", "http://page.test/dir/file?x"),
            ("../../a", "http://page.test/a"),
            ("/a/./b/%2e%2E/c", "http://page.test/a/c"),
            ("//else.test/a/../b", "http://else.test/b"),
            ("https://else.test/a/../b", "https://else.test/b"),
            // A backslash is a slash, so this is another site and not a file here.
            ("\\\\else.test\\a", "http://else.test/a"),
            ("http:a", "http://page.test/dir/a"),
            ("https:else.test/a", "https://else.test/a"),
            (
                "/\u{e9} \"'?\u{e9} \"'",
                "http://page.test/%C3%A9%20%22'?%C3%A9%20%22%27",
            ),
            ("a\tb\nc", "http://page.test/dir/abc"),
            ("//b\u{fc}cher.test/", "http://xn--bcher-kva.test/"),
        ] {
            assert_eq!(resolve(BASE, written).as_deref(), Some(is), "{written:?}");
        }
        // What is no address is nothing, and not a file beside the page.
        for bad in [
            "http://a:port/",
            "http://256.1.1.1/",
            "https://a b/",
            "//a%00b/",
            "mailto:somebody@page.test",
            "javascript:void 0",
            "unheard-of://a/b",
        ] {
            assert_eq!(resolve(BASE, bad), None, "{bad:?}");
        }
        assert_eq!(resolve("file:///a/b", "c"), None);
    }

    #[test]
    fn file_urls_and_paths_round_trip_for_both_path_styles() {
        assert_eq!(file_url("/tmp/a/p.html"), "file:///tmp/a/p.html");
        assert_eq!(file_url(r"C:\Users\u\p.html"), "file:///C:/Users/u/p.html");
        assert_eq!(drive_path("/C:/Users/u/b.png"), "C:/Users/u/b.png");
        assert_eq!(drive_path("/tmp/a/b.png"), "/tmp/a/b.png");
        assert_eq!(drive_path("/c/d.png"), "/c/d.png");
    }
}
