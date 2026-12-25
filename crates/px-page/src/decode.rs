//! Decoding a fetched page's bytes to text: a byte-order mark, the
//! `Content-Type` charset, then a prescan for `<meta charset>` /
//! `<meta http-equiv=content-type>` in the first 1024 bytes (the HTML
//! encoding-sniffing order, in outline). Supported: UTF-8, UTF-16 (BOM only),
//! and the single-byte Western set (`windows-1252`, `iso-8859-1`, `us-ascii`,
//! which the Encoding Standard folds into `windows-1252`). Any other label is
//! decoded as UTF-8 with replacement characters; no page is refused for it.

use px_dom::encoding::{Decoder, Encoding};

fn label(l: &str) -> Option<Encoding> {
    Encoding::of_label(l.trim().trim_matches(['"', '\'']))
}

/// The charset parameter of a `Content-Type` value.
fn header_charset(content_type: &str) -> Option<&str> {
    content_type.split(';').skip(1).find_map(|p| {
        let (k, v) = p.split_once('=')?;
        k.trim().eq_ignore_ascii_case("charset").then_some(v.trim())
    })
}

/// A `charset=` declared in the first 1024 bytes of markup.
fn prescan(bytes: &[u8]) -> Option<Encoding> {
    let head = bytes.get(..bytes.len().min(1024))?;
    let text: String = head.iter().map(|&b| char::from(b)).collect();
    let lower = text.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower.get(from..)?.find("charset") {
        let at = from + i + "charset".len();
        let rest = lower.get(at..)?.trim_start();
        if let Some(rest) = rest.strip_prefix('=') {
            let rest = rest.trim_start().trim_start_matches(['"', '\'']);
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':')))
                .unwrap_or(rest.len());
            if let Some(e) = rest.get(..end).and_then(label) {
                return Some(e);
            }
        }
        from = at;
    }
    None
}

/// How many bytes of a page there have to be to say how it is written, if they are not all.
pub const ENOUGH: usize = 1024;

/// What reads a page that begins with `bytes`, and how many of those are a mark and no text.
#[must_use]
pub fn decoder(bytes: &[u8], content_type: Option<&str>) -> (Decoder, usize) {
    let said = || {
        let header = content_type.and_then(header_charset).and_then(label);
        // Markup that says it is UTF-16 is not: it could not have been read.
        header.or_else(|| match prescan(bytes)? {
            Encoding::Utf16Le | Encoding::Utf16Be => Some(Encoding::Utf8),
            other => Some(other),
        })
    };
    let (encoding, skip) =
        Encoding::of_mark(bytes).unwrap_or_else(|| (said().unwrap_or(Encoding::Utf8), 0));
    (Decoder::new(encoding), skip)
}

/// Decode `bytes` as a page. `content_type` is the response header, if any.
#[must_use]
pub fn decode_html(bytes: &[u8], content_type: Option<&str>) -> String {
    let (mut decoder, skip) = decoder(bytes, content_type);
    decoder
        .decode(bytes.get(skip..).unwrap_or_default(), true)
        .0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_default_and_bom() {
        assert_eq!(decode_html("é".as_bytes(), None), "é");
        assert_eq!(decode_html(b"\xEF\xBB\xBFhi", None), "hi");
    }

    #[test]
    fn header_charset_wins_over_meta() {
        assert_eq!(
            decode_html(
                b"<meta charset=utf-8>\xE9",
                Some("text/html; charset=ISO-8859-1")
            ),
            "<meta charset=utf-8>é"
        );
    }

    #[test]
    fn meta_charset_is_prescanned() {
        assert!(
            decode_html(b"<meta charset=\"windows-1252\">\x93x\x94", None)
                .ends_with("\u{201C}x\u{201D}")
        );
        assert_eq!(
            decode_html(
                b"<meta http-equiv=\"Content-Type\" content=\"text/html; charset=iso-8859-1\">\xE9",
                None
            )
            .chars()
            .last(),
            Some('é')
        );
    }

    #[test]
    fn utf16_with_bom_and_bad_utf8() {
        assert_eq!(decode_html(&[0xFF, 0xFE, b'a', 0, b'b', 0], None), "ab");
        assert_eq!(decode_html(b"a\xFFb", None), "a\u{FFFD}b");
    }
}
