//! Unpacking what has not all come yet.

use crate::Error;
use crate::bits::{BitReader, Machine, Out};
use crate::brotli::Brotli;
use crate::gzip::Gzip;
use crate::inflate::Zlib;

/// How something is packed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Gzip,
    /// zlib, or bare DEFLATE, which some servers send under its name.
    Deflate,
    Brotli,
}

/// What did not get anywhere with fewer bytes than this is tried again with one more. With
/// more it is tried again once there is a quarter more, so that bytes that come one at a
/// time do not have the same thing read again for each of them.
const FEW: usize = 256;

/// Unpacks bytes as they come, by the same rules as what unpacks them all at once.
pub struct Stream {
    machine: Box<dyn Machine + Send>,
    out: Out,
    /// What came and has not been used up.
    waiting: Vec<u8>,
    /// How many bits of its first byte have been.
    bit: u32,
    /// How much of it there has to be to go on.
    enough: usize,
    /// It may end here.
    may_end: bool,
    failed: Option<Error>,
}

impl Stream {
    /// One that gives at most `limit` bytes in all.
    #[must_use]
    pub fn new(kind: Kind, limit: usize) -> Stream {
        Stream {
            machine: match kind {
                Kind::Gzip => Box::new(Gzip::new()),
                Kind::Deflate => Box::new(Zlib::new(true)),
                Kind::Brotli => Box::new(Brotli::new()),
            },
            out: Out::new(limit),
            waiting: Vec::new(),
            bit: 0,
            enough: 0,
            may_end: false,
            failed: None,
        }
    }

    /// The next bytes. Gives what can be read by now.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<u8>, Error> {
        if let Some(e) = self.failed {
            return Err(e);
        }
        self.waiting.extend_from_slice(bytes);
        if self.waiting.len() < self.enough || bytes.is_empty() {
            return Ok(Vec::new());
        }
        self.go_on()?;
        Ok(self.out.hand_over(self.machine.window()))
    }

    /// There is no more. Gives what is left, or says that this cannot be the end.
    pub fn end(&mut self) -> Result<Vec<u8>, Error> {
        if let Some(e) = self.failed {
            return Err(e);
        }
        if self.enough > 0 {
            self.go_on()?;
        }
        if self.may_end {
            Ok(self.out.hand_over(0))
        } else {
            Err(Error::Truncated)
        }
    }

    fn go_on(&mut self) -> Result<(), Error> {
        let mut r = BitReader::new(&self.waiting);
        let ran = r.bits(self.bit).and_then(|_| {
            // What it goes on from is never cut off.
            self.machine.run(&mut r, &mut self.out)
        });
        self.may_end = ran.is_ok();
        match ran {
            Ok(()) | Err(Error::Truncated) => {}
            Err(e) => {
                self.failed = Some(e);
                return Err(e);
            }
        }
        let at = r.at();
        self.bit = (at % 8) as u32;
        self.waiting.drain(..(at / 8).min(self.waiting.len()));
        let left = self.waiting.len();
        self.enough = if left > FEW { left + left / 4 } else { 0 };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{brotli, gzip};

    const HTML: (&[u8], &[u8]) = (
        include_bytes!("../tests/data/brotli/html.br"),
        include_bytes!("../tests/data/brotli/html.raw"),
    );
    const MIXED: (&[u8], &[u8]) = (
        include_bytes!("../tests/data/brotli/mixed.br"),
        include_bytes!("../tests/data/brotli/mixed.raw"),
    );

    fn in_pieces(kind: Kind, packed: &[u8], of: usize, limit: usize) -> Result<Vec<u8>, Error> {
        let mut s = Stream::new(kind, limit);
        let mut all = Vec::new();
        for piece in packed.chunks(of) {
            all.extend(s.feed(piece)?);
        }
        all.extend(s.end()?);
        Ok(all)
    }

    #[test]
    fn pieces_of_every_size_come_to_the_same() {
        for (packed, plain) in [HTML, MIXED] {
            for of in [1, 2, 3, 7, 64, 255, 1000, 1 << 20] {
                let got = in_pieces(Kind::Brotli, packed, of, plain.len());
                assert!(got.as_deref() == Ok(plain), "in pieces of {of}");
            }
            let short = in_pieces(Kind::Brotli, packed, 100, plain.len() - 1);
            assert_eq!(short, Err(Error::TooLarge));
        }
    }

    /// As zlib has it with a flush after each of its parts, and one that is not packed.
    fn flushed(parts: &[&[u8]]) -> (Vec<u8>, Vec<usize>) {
        let mut z = vec![0x1F, 0x8B, 8, 0, 0, 0, 0, 0, 0, 3];
        let mut ends = Vec::new();
        for part in parts {
            let n = u16::try_from(part.len()).unwrap();
            z.push(0);
            z.extend_from_slice(&n.to_le_bytes());
            z.extend_from_slice(&(!n).to_le_bytes());
            z.extend_from_slice(part);
            ends.push(z.len());
        }
        let all: Vec<u8> = parts.concat();
        z.extend_from_slice(&[1, 0, 0, 0xFF, 0xFF]);
        z.extend_from_slice(&crate::inflate::crc32(&all).to_le_bytes());
        z.extend_from_slice(&(all.len() as u32).to_le_bytes());
        (z, ends)
    }

    #[test]
    fn what_has_come_can_be_read() {
        let (z, ends) = flushed(&[b"data: one\n\n", b"data: two\n\n"]);
        let mut s = Stream::new(Kind::Gzip, 100);
        assert_eq!(s.feed(&z[..ends[0]]).unwrap(), b"data: one\n\n");
        assert_eq!(s.feed(&z[ends[0]..ends[1]]).unwrap(), b"data: two\n\n");
        assert_eq!(s.feed(&z[ends[1]..]).unwrap(), b"");
        assert_eq!(s.end().unwrap(), b"");
        assert_eq!(gzip::decompress(&z, 100).unwrap().len(), 22);
        // Cut short, it is known to be.
        let mut s = Stream::new(Kind::Gzip, 100);
        assert_eq!(s.feed(&z[..ends[1]]).unwrap().len(), 22);
        assert_eq!(s.end(), Err(Error::Truncated));
        // What is wrong stays wrong.
        let mut s = Stream::new(Kind::Gzip, 21);
        assert_eq!(s.feed(&z), Err(Error::TooLarge));
        assert_eq!(s.feed(b""), Err(Error::TooLarge));
        assert_eq!(s.end(), Err(Error::TooLarge));
    }

    #[test]
    fn a_copy_reaches_back_over_what_was_forgotten() {
        // zlib, level 9, of 200 times the numbers from 0 to 255 and then a thousand zeros.
        let mut plain: Vec<u8> = (0..200).flat_map(|_| 0..=255u8).collect();
        plain.extend([0; 1000]);
        let (z, _) = flushed(&[&plain[..40_000], &plain[40_000..]]);
        for of in [1000, 33_000] {
            let got = in_pieces(Kind::Gzip, &z, of, plain.len());
            assert!(got.as_deref() == Ok(&plain));
        }
        let got = in_pieces(Kind::Brotli, MIXED.0, 10, MIXED.1.len());
        assert!(got.as_deref() == Ok(MIXED.1));
    }

    #[test]
    fn a_wrong_byte_is_found_in_pieces_too() {
        for i in 0..HTML.0.len() {
            let mut bad = HTML.0.to_vec();
            bad[i] ^= 4;
            let whole = brotli::decompress(&bad, 1 << 16);
            let pieces = in_pieces(Kind::Brotli, &bad, 5, 1 << 16);
            assert_eq!(whole, pieces, "byte {i}");
        }
    }
}
