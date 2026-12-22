#![no_main]

//! Compressed bytes from a server, a font or a picture, through every decoder in
//! `px-compress` (ADR 053). The first byte picks one, so each input explores one.
//!
//! Whatever the bytes: no panic, never more output than the limit, and the same
//! answer twice. The limit is small enough that a bomb costs nothing and large
//! enough that window and back-reference arithmetic is reached.

use libfuzzer_sys::fuzz_target;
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

fuzz_target!(|data: &[u8]| {
    let Some((which, data)) = data.split_first() else {
        return;
    };
    let out = run(*which, data);
    if let Ok(out) = &out {
        assert!(out.len() <= LIMIT);
    }
    assert_eq!(out, run(*which, data));
});
