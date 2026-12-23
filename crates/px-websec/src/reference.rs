//! A reference a page wrote, against the address it is relative to.
//!
//! Pure text to text, like the rest of this crate, so that the process that reads a page
//! can name what it wants without linking what fetches it.

use crate::origin::{Origin, Url};

fn encode_path_char(c: char, out: &mut String) {
    if c <= ' '
        || c == '"'
        || c == '<'
        || c == '>'
        || c == '`'
        || c == '{'
        || c == '}'
        || c == '\u{7f}'
    {
        let mut buf = [0u8; 4];
        for b in c.encode_utf8(&mut buf).bytes() {
            out.push_str(&format!("%{b:02X}"));
        }
    } else if c.is_ascii() {
        out.push(c);
    } else {
        let mut buf = [0u8; 4];
        for b in c.encode_utf8(&mut buf).bytes() {
            out.push_str(&format!("%{b:02X}"));
        }
    }
}

fn remove_dot_segments(path: &str) -> String {
    let mut stack: Vec<&str> = Vec::new();
    let mut trailing = false;
    for seg in path.split('/').skip(1) {
        trailing = false;
        match seg {
            "." => trailing = true,
            ".." => {
                stack.pop();
                trailing = true;
            }
            s => stack.push(s),
        }
    }
    let mut out = String::new();
    for s in &stack {
        out.push('/');
        out.push_str(s);
    }
    if out.is_empty() || trailing {
        out.push('/');
    }
    out
}

/// Resolve `reference` against the absolute http(s) URL `base` (RFC 3986 §5,
/// for the forms a page uses). `None` for anything that is not an http(s)
/// result. The fragment is kept so the caller can decide what to do with it.
#[must_use]
pub fn resolve(base: &str, reference: &str) -> Option<String> {
    let base = Url::parse(base)?;
    if !matches!(base.scheme(), "http" | "https") {
        return None;
    }
    let mut encoded = String::new();
    for c in reference.trim().chars() {
        if matches!(c, '\t' | '\n' | '\r') {
            continue;
        }
        encode_path_char(c, &mut encoded);
    }
    let r = encoded.as_str();
    let origin = Origin::from_url(&base).serialize();
    let (r_no_frag, frag) = match r.split_once('#') {
        Some((a, f)) => (a, Some(f)),
        None => (r, None),
    };
    let base_query = base.query().map(|q| format!("?{q}")).unwrap_or_default();
    let mut s = if r.is_empty() || r.starts_with('#') {
        format!("{origin}{}{base_query}", base.path())
    } else if let Some(rest) = r_no_frag.strip_prefix("//") {
        format!("{}://{rest}", base.scheme())
    } else if r_no_frag.starts_with('/') {
        let (p, q) = r_no_frag.split_once('?').unwrap_or((r_no_frag, ""));
        let q = if r_no_frag.contains('?') {
            format!("?{q}")
        } else {
            String::new()
        };
        format!("{origin}{}{q}", remove_dot_segments(p))
    } else if r_no_frag.starts_with('?') {
        format!("{origin}{}{r_no_frag}", base.path())
    } else if Url::parse(r_no_frag).is_some_and(|u| !u.scheme().is_empty())
        && starts_with_scheme(r_no_frag)
    {
        r_no_frag.to_string()
    } else {
        let (p, q) = match r_no_frag.split_once('?') {
            Some((p, q)) => (p, format!("?{q}")),
            None => (r_no_frag, String::new()),
        };
        let dir = match base.path().rfind('/') {
            Some(i) => base.path().get(..=i).unwrap_or("/"),
            None => "/",
        };
        format!("{origin}{}{q}", remove_dot_segments(&format!("{dir}{p}")))
    };
    if let Some(f) = frag {
        s.push('#');
        s.push_str(f);
    }
    let parsed = Url::parse(&s)?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    Some(parsed.serialize(false))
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
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b.get(i) == Some(&b'%')
            && let Some(h) = s.get(i + 1..i + 3)
            && let Ok(v) = u8::from_str_radix(h, 16)
        {
            out.push(v);
            i += 3;
        } else {
            out.push(*b.get(i)?);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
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

    #[test]
    fn file_urls_and_paths_round_trip_for_both_path_styles() {
        assert_eq!(file_url("/tmp/a/p.html"), "file:///tmp/a/p.html");
        assert_eq!(file_url(r"C:\Users\u\p.html"), "file:///C:/Users/u/p.html");
        assert_eq!(drive_path("/C:/Users/u/b.png"), "C:/Users/u/b.png");
        assert_eq!(drive_path("/tmp/a/b.png"), "/tmp/a/b.png");
        assert_eq!(drive_path("/c/d.png"), "/c/d.png");
    }
}
