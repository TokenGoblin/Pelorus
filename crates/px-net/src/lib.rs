#![forbid(unsafe_code)]

//! Rustls, DoH, HTTP/1.1 and HTTP/2, partitioned pools.
//!
//! # Where the hostile bytes are
//!
//! [`http1`] parses what a server sends, and a server is whoever the page came
//! from. That module carries the reasoning; the short version is that it
//! refuses ambiguous framing rather than resolving it, because a client that
//! resolves an ambiguity differently from an upstream cache is one half of a
//! response-splitting bug. What it lets pass is in ADR 115. [`http2`] and [`hpack`] do the same for servers that take many
//! requests at once (ADR 088).

mod alias;
pub mod apart;
pub mod cache;
pub mod coding;
pub mod cookie;
mod dial;
mod digest;
pub mod disposition;
pub mod dns;
pub mod doors;
pub mod fetch;
pub mod hpack;
pub mod hsts;
pub mod http1;
pub mod http2;
pub mod live;
mod metadata;
pub mod partition;
pub mod place;
pub mod pool;
pub mod psl;
pub mod redirect;
pub mod resolver;
mod safer;
pub mod save;
pub mod secure;
mod shared;
pub mod sock;
pub mod talk;
pub mod tls;
pub mod transport;

pub mod browse;
pub use px_websec::data_url;
#[cfg(feature = "testing")]
pub mod testing_proxy;
