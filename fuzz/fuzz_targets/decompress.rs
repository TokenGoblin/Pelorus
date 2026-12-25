#![no_main]

//! Compressed bytes from a server, a font or a picture, through every decoder in
//! `px-compress` (ADR 053). The first byte picks one, so each input explores one.
//!
//! Whatever the bytes: no panic, never more output than the limit, and the same
//! answer when they come in pieces. The limit is small enough that a bomb costs nothing and large
//! enough that window and back-reference arithmetic is reached.

use libfuzzer_sys::fuzz_target;
use px_compress::stream::{Kind, Stream};
use px_compress::{Error, brotli, gzip, inflate};

const LIMIT: usize = 1 << 16;

fn run(which: u8, data: &[u8]) -> Result<Vec<u8>, Error> {
    match which % 4 {
        0 => gzip::decompress(data, LIMIT),
        1 => brotli::decompress(data, LIMIT),
        2 => inflate::zlib_decompress(data, LIMIT),
        _ => inflate::inflate_prefix(data, LIMIT).map(|(out, used)| {
            assert!(used <= data.len());
            out
        }),
    }
}

/// In pieces of 1 to 256 bytes, by a decoder that keeps only what it may go back to.
fn in_pieces(kind: Kind, of: usize, data: &[u8]) -> Result<Vec<u8>, Error> {
    let mut stream = Stream::new(kind, LIMIT);
    let mut all = Vec::new();
    for piece in data.chunks(of) {
        all.append(&mut stream.feed(piece)?);
    }
    all.append(&mut stream.end()?);
    Ok(all)
}

fuzz_target!(|data: &[u8]| {
    let Some((which, data)) = data.split_first() else {
        return;
    };
    let out = run(*which, data);
    if let Ok(out) = &out {
        assert!(out.len() <= LIMIT);
    }
    let of = usize::from(*which) + 1;
    match which % 4 {
        0 => assert_eq!(out, in_pieces(Kind::Gzip, of, data)),
        1 => assert_eq!(out, in_pieces(Kind::Brotli, of, data)),
        // What is not zlib is read as bare DEFLATE when it comes in pieces.
        2 if out != Err(Error::Malformed("bad zlib header")) => {
            assert_eq!(out, in_pieces(Kind::Deflate, of, data));
        }
        _ => assert_eq!(out, run(*which, data)),
    }
});
