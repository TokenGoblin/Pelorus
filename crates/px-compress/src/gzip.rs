//! gzip (RFC 1952).

use crate::Error;
use crate::bits::{BitReader, Machine, Out, whole};
use crate::inflate::{Inflate, crc32, crc32_on};

/// Where a gzip file is.
enum At {
    /// Before a member, which has to be there if it is the first.
    Head { first: bool },
    Body {
        inner: Inflate,
        sum: u32,
        /// Modulo 2^32.
        len: u32,
    },
    /// Behind the last one.
    Padding,
}

pub(crate) struct Gzip(At);

impl Gzip {
    pub(crate) fn new() -> Gzip {
        Gzip(At::Head { first: true })
    }
}

impl Machine for Gzip {
    fn run(&mut self, r: &mut BitReader<'_>, out: &mut Out) -> Result<(), Error> {
        loop {
            match &mut self.0 {
                At::Head { first } => {
                    let rest = r.rest();
                    if !*first && rest.first().is_none_or(|b| *b == 0) {
                        if rest.is_empty() {
                            return Ok(());
                        }
                        self.0 = At::Padding;
                        continue;
                    }
                    let head = header_len(rest)?;
                    if rest.len() < head {
                        return Err(Error::Truncated);
                    }
                    r.take(head);
                    self.0 = At::Body {
                        inner: Inflate::new(),
                        sum: 0,
                        len: 0,
                    };
                }
                At::Padding => {
                    let rest = r.rest();
                    if rest.iter().any(|b| *b != 0) {
                        return Err(Error::Malformed("not gzip"));
                    }
                    r.take(rest.len());
                    return Ok(());
                }
                At::Body { inner, sum, len } => {
                    let from = out.len();
                    let ran = inner.run(r, out);
                    let new = out.since(from);
                    *sum = crc32_on(*sum, new);
                    *len = len.wrapping_add(new.len() as u32);
                    ran?;
                    let tail = r.rest().first_chunk::<8>().ok_or(Error::Truncated)?;
                    let [c0, c1, c2, c3, l0, l1, l2, l3] = *tail;
                    if *sum != u32::from_le_bytes([c0, c1, c2, c3]) {
                        return Err(Error::Malformed("gzip CRC-32 mismatch"));
                    }
                    if *len != u32::from_le_bytes([l0, l1, l2, l3]) {
                        return Err(Error::Malformed("gzip length mismatch"));
                    }
                    r.take(tail.len());
                    self.0 = At::Head { first: false };
                }
            }
        }
    }

    fn window(&self) -> usize {
        1 << 15
    }
}

/// Decompress a gzip file into at most `limit` bytes, checking every member's
/// CRC-32 and length. Zero bytes after the last member are padding and ignored, as
/// gzip itself does; anything else there is an error.
pub fn decompress(data: &[u8], limit: usize) -> Result<Vec<u8>, Error> {
    whole(Gzip::new(), data, limit).map(|(out, _)| out)
}

/// The length of the member header at the start of `d`.
fn header_len(d: &[u8]) -> Result<usize, Error> {
    let head = d.first_chunk::<10>().ok_or(Error::Truncated)?;
    let [m0, m1, method, flags, ..] = *head;
    if [m0, m1] != [0x1F, 0x8B] {
        return Err(Error::Malformed("not gzip"));
    }
    if method != 8 {
        return Err(Error::Unsupported("gzip method"));
    }
    if flags & 0xE0 != 0 {
        return Err(Error::Malformed("reserved gzip flag"));
    }
    let mut at = head.len();
    if flags & 4 != 0 {
        let len = d
            .get(at..)
            .and_then(|s| s.first_chunk::<2>())
            .ok_or(Error::Truncated)?;
        at += 2 + usize::from(u16::from_le_bytes(*len));
    }
    // The name and the comment, each ended by a zero.
    for bit in [8, 16] {
        if flags & bit != 0 {
            let text = d.get(at..).ok_or(Error::Truncated)?;
            at += 1 + text.iter().position(|b| *b == 0).ok_or(Error::Truncated)?;
        }
    }
    if flags & 2 != 0 {
        let sum = d
            .get(at..)
            .and_then(|s| s.first_chunk::<2>())
            .ok_or(Error::Truncated)?;
        let header = d.get(..at).ok_or(Error::Truncated)?;
        if crc32(header) as u16 != u16::from_le_bytes(*sum) {
            return Err(Error::Malformed("gzip header check"));
        }
        at += 2;
    }
    Ok(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A member holding `text` in one stored block, with the given flags and the
    /// header fields they announce.
    fn member(text: &[u8], flags: u8, fields: &[u8]) -> Vec<u8> {
        let mut v = vec![0x1F, 0x8B, 8, flags, 0, 0, 0, 0, 0, 255];
        v.extend_from_slice(fields);
        if flags & 2 != 0 {
            v.extend_from_slice(&(crc32(&v) as u16).to_le_bytes());
        }
        let n = u16::try_from(text.len()).unwrap();
        v.push(1);
        v.extend_from_slice(&n.to_le_bytes());
        v.extend_from_slice(&(!n).to_le_bytes());
        v.extend_from_slice(text);
        v.extend_from_slice(&crc32(text).to_le_bytes());
        v.extend_from_slice(&u32::from(n).to_le_bytes());
        v
    }

    #[test]
    fn every_header_field_is_skipped() {
        for (flags, fields) in [
            (0, &b""[..]),
            (1, b""),
            (4, b"\x03\x00abc"),
            (8, b"name.txt\0"),
            (16, b"a comment\0"),
            (2, b""),
            (31, b"\x02\x00xyname\0comment\0"),
        ] {
            let z = member(b"hello", flags, fields);
            assert_eq!(decompress(&z, 5).unwrap(), b"hello", "flags {flags}");
        }
    }

    #[test]
    fn members_join_and_share_the_limit() {
        let mut z = member(b"hello ", 0, b"");
        z.extend(member(b"world", 0, b""));
        assert_eq!(decompress(&z, 11).unwrap(), b"hello world");
        assert_eq!(decompress(&z, 10), Err(Error::TooLarge));
        z.extend([0; 100]);
        assert_eq!(decompress(&z, 11).unwrap(), b"hello world");
        z.push(7);
        assert!(decompress(&z, 11).is_err());
    }

    #[test]
    fn damage_is_an_error() {
        let z = member(b"hello", 2 | 8, b"n\0");
        for cut in 0..z.len() {
            assert!(decompress(&z[..cut], 100).is_err(), "cut at {cut}");
        }
        for i in 0..z.len() {
            // Bytes 4..10 are the time, the level and the system, which mean
            // nothing here but are covered by the header check. Byte 14 has the
            // stored block's three header bits and five that mean nothing.
            if i == 14 {
                continue;
            }
            let mut bad = z.clone();
            bad[i] ^= 0x10;
            assert!(decompress(&bad, 100).is_err(), "byte {i}");
        }
    }
}
