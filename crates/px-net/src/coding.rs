//! Content codings: undoing `Content-Encoding` (RFC 9110 section 8.4, ADR 053).

use px_compress::Error;
use px_compress::stream::{Kind, Stream};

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

/// Undoes the codings listed in the `Content-Encoding` headers of an answer as its body comes,
/// producing at most so many bytes at every step. A coding that was not asked for is an error,
/// as is a body that does not decode: what is left would not be what the server meant to send.
/// Two slips are known for what they are (ADR 115): a word that is no coding, such as `utf-8` or
/// `none`, says nothing, and what does not begin as gzip does was never packed.
pub struct Undo {
    /// The last that was applied comes off first.
    steps: Vec<Stream>,
    /// There is a coding nobody here knows. A body with nothing in it has nothing to undo.
    wrong: Option<Error>,
    /// The beginning, while it is too short to say whether it is packed at all.
    first: Option<Vec<u8>>,
    any: bool,
}

const GZIP: [u8; 2] = [0x1F, 0x8B];

impl std::fmt::Debug for Undo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Undo")
    }
}

impl Undo {
    /// In the order they were applied. `None` when there are none.
    pub fn of<'a>(fields: impl Iterator<Item = &'a str>, limit: usize) -> Option<Undo> {
        let codings: Vec<String> = fields
            .flat_map(|f| f.split(','))
            .map(|c| c.trim().to_ascii_lowercase())
            .filter(|c| CODINGS.contains(&c.as_str()))
            .collect();
        let step = |c: &String| match c.as_str() {
            "gzip" | "x-gzip" => Ok(Stream::new(Kind::Gzip, limit)),
            "br" => Ok(Stream::new(Kind::Brotli, limit)),
            "deflate" => Ok(Stream::new(Kind::Deflate, limit)),
            _ => Err(Error::Unsupported("content coding")),
        };
        let steps = if codings.len() > MAX_CODINGS {
            Err(Error::Unsupported("too many content codings"))
        } else {
            codings.iter().rev().map(step).collect()
        };
        let (steps, wrong) = match steps {
            Ok(steps) => (steps, None),
            Err(e) => (Vec::new(), Some(e)),
        };
        let one = matches!(codings.as_slice(), [c] if c.ends_with("gzip"));
        (!codings.is_empty()).then(|| Undo {
            steps,
            wrong,
            first: one.then(Vec::new),
            any: false,
        })
    }

    /// The next of the body, and what it comes to.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<u8>, Error> {
        if bytes.is_empty() {
            return Ok(Vec::new());
        }
        self.any = true;
        if let Some(e) = self.wrong {
            return Err(e);
        }
        let mut body = bytes.to_vec();
        if let Some(mut first) = self.first.take() {
            first.append(&mut body);
            if first.len() < GZIP.len() && GZIP.starts_with(&first) {
                self.first = Some(first);
                return Ok(Vec::new());
            }
            if !first.starts_with(&GZIP) {
                self.steps.clear();
            }
            body = first;
        }
        for step in &mut self.steps {
            body = step.feed(&body)?;
        }
        Ok(body)
    }

    /// That was all of it. What is left, or an error if it cannot have been.
    pub fn end(&mut self) -> Result<Vec<u8>, Error> {
        if let Some(first) = self.first.take() {
            return Ok(first);
        }
        let mut body = Vec::new();
        for step in self.steps.iter_mut().filter(|_| self.any) {
            body = step.feed(&body)?;
            body.append(&mut step.end()?);
        }
        Ok(body)
    }
}

/// See [`Undo`], for a body that is here.
#[cfg(test)]
fn decode<'a>(
    fields: impl Iterator<Item = &'a str>,
    body: Vec<u8>,
    limit: usize,
) -> Result<Vec<u8>, Error> {
    let Some(mut undo) = Undo::of(fields, limit) else {
        return Ok(body);
    };
    let mut all = Vec::new();
    for piece in body.chunks(3) {
        all.append(&mut undo.feed(piece)?);
    }
    all.append(&mut undo.end()?);
    Ok(all)
}

#[cfg(test)]
mod tests {
    use px_compress::inflate;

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
