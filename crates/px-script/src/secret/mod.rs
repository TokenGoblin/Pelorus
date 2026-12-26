//! What `crypto.subtle` has besides digests: AES, RSA and the curves of NIST, by hand (ADR 132).
//!
//! Using a key takes a time that does not depend on what is kept secret: nothing is looked up
//! at a place, and no way is chosen, by a key or by what is hidden with it. Where something is
//! known to everybody (a public key, the length of a message) that does not matter, and the
//! code says so. Only *making* an RSA key is not held to it, since that tries numbers until one
//! is a prime.

pub mod aes;
pub mod curve;
pub mod der;
pub mod number;
pub mod rsa;

/// All ones if two numbers are the same, or none.
#[must_use]
pub fn is_same(a: u64, b: u64) -> u64 {
    let d = std::hint::black_box(a ^ b);
    // The top bit is set for all but nothing.
    let some = (d | d.wrapping_neg()) >> 63;
    some.wrapping_sub(1)
}

/// All ones if two texts of one length are the same, or none.
#[must_use]
pub fn are_same(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let d = a.iter().zip(b).fold(0, |d, (x, y)| d | (x ^ y));
    is_same(u64::from(d), 0) != 0
}
