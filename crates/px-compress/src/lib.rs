#![forbid(unsafe_code)]

//! DEFLATE, zlib, gzip and Brotli decompression for hostile input (ADR 053).
//!
//! Every function takes the most bytes it may produce and stops there. [`stream`] unpacks what
//! has not all come yet.

mod bits;
pub mod brotli;
mod brotli_tables;
pub mod gzip;
pub mod inflate;
pub mod stream;

/// Why decompression stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The input ended inside a structure.
    Truncated,
    /// The stream breaks a rule of the format. The string says which.
    Malformed(&'static str),
    /// Valid, but uses a feature this crate does not implement.
    Unsupported(&'static str),
    /// The output would be larger than the caller allows, or than there is
    /// memory for.
    TooLarge,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Truncated => write!(f, "compressed data is cut short"),
            Error::Malformed(m) => write!(f, "malformed compressed data: {m}"),
            Error::Unsupported(m) => write!(f, "unsupported compression feature: {m}"),
            Error::TooLarge => write!(f, "compressed data expands past its limit"),
        }
    }
}

impl std::error::Error for Error {}
