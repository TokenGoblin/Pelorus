//! Content codings: undoing `Content-Encoding` (RFC 9110 section 8.4, ADR 053).

use px_compress::{Error, brotli, gzip, inflate};

/// What this browser can undo, as the `Accept-Encoding` it sends.
pub const ACCEPT_ENCODING: &str = "gzip, deflate, br";

/// The most codings one response may stack. Each is a chance to expand again.
const MAX_CODINGS: usize = 3;

/// The words that say how a body is packed: those that are registered (RFC 9110, 18.6), and the
/// older names of two of them.
const CODINGS: &[&str] = &[
    "aes128gcm",
    "br",
    "compress",
    "dcb",
    "dcz",
    "deflate",
    "exi",
    "gzip",
    "pack200-gzip",
    "x-compress",
    "x-gzip",
    "zstd",
];

/// Undo the codings listed in the `Content-Encoding` headers `fields`, in the
/// order they were applied, producing at most `limit` bytes at every step. A
/// coding that was not asked for is an error, as is a body that does not decode:
/// what is left would not be what the server meant to send. Two slips are known for
/// what they are (ADR 115): a word that is no coding, such as `utf-8` or `none`, says
/// nothing, and what does not begin as gzip does was never packed.
pub fn decode<'a>(
    fields: impl Iterator<Item = &'a str>,
    body: Vec<u8>,
    limit: usize,
) -> Result<Vec<u8>, Error> {
    let codings: Vec<String> = fields
        .flat_map(|f| f.split(','))
        .map(|c| c.trim().to_ascii_lowercase())
        .filter(|c| CODINGS.contains(&c.as_str()))
        .collect();
    // Nothing to undo in a response with no body, whatever it says.
    if body.is_empty() {
        return Ok(body);
    }
    if codings.len() > MAX_CODINGS {
        return Err(Error::Unsupported("too many content codings"));
    }
    let mut body = body;
    for coding in codings.iter().rev() {
        body = match coding.as_str() {
            "gzip" | "x-gzip" if codings.len() == 1 && !body.starts_with(&[0x1F, 0x8B]) => body,
            "gzip" | "x-gzip" => gzip::decompress(&body, limit)?,
            "br" => brotli::decompress(&body, limit)?,
            // The name means zlib, and some servers send bare DEFLATE for it.
            "deflate" => match inflate::zlib_decompress(&body, limit) {
                Err(Error::Malformed("bad zlib header")) => inflate::inflate(&body, limit)?,
                other => other?,
            },
            _ => return Err(Error::Unsupported("content coding")),
        };
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "hello" ten times, as each encoder wrote it.
    const PLAIN: &[u8] = b"hellohellohellohellohellohellohellohellohellohello";
    const ZLIB: &[u8] = &[
        0x78, 0x9C, 0xCB, 0x48, 0xCD, 0xC9, 0xC9, 0xCF, 0x20, 0x85, 0x00, 0x00, 0x11, 0x6A, 0x14,
        0xC9,
    ];

    fn raw() -> &'static [u8] {
        ZLIB.get(2..ZLIB.len() - 4).unwrap()
    }

    fn gz(data: &[u8], plain: &[u8]) -> Vec<u8> {
        let mut v = vec![0x1F, 0x8B, 8, 0, 0, 0, 0, 0, 0, 3];
        v.extend_from_slice(data);
        v.extend_from_slice(&inflate::crc32(plain).to_le_bytes());
        v.extend_from_slice(&(plain.len() as u32).to_le_bytes());
        v
    }

    fn undo(fields: &[&str], body: &[u8], limit: usize) -> Result<Vec<u8>, Error> {
        decode(fields.iter().copied(), body.to_vec(), limit)
    }

    #[test]
    fn each_coding_by_each_of_its_names() {
        let g = gz(raw(), PLAIN);
        for (field, body) in [
            ("gzip", &g[..]),
            ("x-gzip", &g[..]),
            (" GZip ", &g[..]),
            ("deflate", ZLIB),
            ("deflate", raw()),
            ("identity", PLAIN),
            ("", PLAIN),
            ("utf-8", PLAIN),
            ("none", PLAIN),
            ("gzip", PLAIN),
        ] {
            assert_eq!(undo(&[field], body, 50).as_deref(), Ok(PLAIN), "{field}");
        }
        assert_eq!(undo(&[], PLAIN, 0).as_deref(), Ok(PLAIN));
        // The reference encoder's stream for a short text.
        let br = include_bytes!("../../px-compress/tests/data/brotli/html.br");
        let want = include_bytes!("../../px-compress/tests/data/brotli/html.raw");
        assert_eq!(undo(&["br"], br, want.len()).as_deref(), Ok(&want[..]));
    }

    #[test]
    fn stacked_codings_come_off_last_first() {
        let g = gz(raw(), PLAIN);
        // The gzip file again, in one stored block.
        let n = g.len() as u16;
        let mut stored = vec![1];
        stored.extend_from_slice(&n.to_le_bytes());
        stored.extend_from_slice(&(!n).to_le_bytes());
        stored.extend_from_slice(&g);
        assert_eq!(undo(&["gzip, deflate"], &stored, 50).as_deref(), Ok(PLAIN));
        assert_eq!(
            undo(&["gzip", "deflate"], &stored, 50).as_deref(),
            Ok(PLAIN)
        );
        assert!(undo(&["deflate, gzip"], &stored, 50).is_err());
        assert!(undo(&["gzip, gzip, gzip, gzip"], &g, 50).is_err());
    }

    #[test]
    fn what_cannot_be_undone_is_an_error() {
        let g = gz(raw(), PLAIN);
        assert_eq!(undo(&["gzip"], &g, 49), Err(Error::TooLarge));
        assert!(undo(&["zstd"], &g, 50).is_err());
        assert!(undo(&["gzip"], &g[..g.len() - 1], 50).is_err());
        assert_eq!(undo(&["gzip"], b"", 50).as_deref(), Ok(&b""[..]));
    }
}
