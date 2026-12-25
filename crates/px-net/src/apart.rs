//! [`crate::talk`] in messages: how a line is spoken of between the window and the process
//! that reads it (`px_ipc::net`, ADR 064).

use std::sync::Arc;

use px_ipc::gpu::Bounded;
use px_ipc::net::{self, FromNet, LineId, Why};
use px_ipc::page::Raw;
use px_ipc::script::BoundedStr;
use rustls::pki_types::CertificateDer;
use rustls::{ClientConfig, RootCertStore};

use crate::fetch::FetchError;
use crate::http1::{Framing, Header, Http1Error, ResponseHead};
use crate::http2::Event;
use crate::talk::Turn;
use crate::tls;

/// The certificates that this computer trusts, as they are sent.
pub struct Trusted {
    pub ders: Vec<Vec<u8>>,
    /// Those that were shipped with the browser, too.
    pub built_in: bool,
}

/// What the computer says. Reading it takes longer than a request does.
#[must_use]
pub fn trusted() -> Trusted {
    let own = px_sandbox::roots::platform_roots();
    let built_in = own.is_err();
    #[cfg_attr(
        not(feature = "testing"),
        expect(unused_mut, reason = "tests add to it")
    )]
    let mut ders = own.unwrap_or_default();
    #[cfg(feature = "testing")]
    ders.extend(crate::testing_proxy::anchors().unwrap_or_default());
    Trusted { ders, built_in }
}

/// Those of a computer that says nothing.
#[must_use]
pub fn nobody() -> Trusted {
    Trusted {
        ders: Vec::new(),
        built_in: false,
    }
}

/// Ask the computer whether it knows who vouches for the first of these. What it says is in
/// what it trusts afterwards ([`trusted`]).
pub fn ask(chain: &[Vec<u8>]) {
    px_sandbox::roots::ask(chain);
}

/// Those that have come so far.
pub struct Roots(RootCertStore);

impl Default for Roots {
    fn default() -> Self {
        Roots(RootCertStore::empty())
    }
}

impl Roots {
    /// Add these. One that is no anchor is left out, not the rest because of it.
    pub fn add<'a>(&mut self, ders: impl Iterator<Item = &'a [u8]>, built_in: bool) {
        for der in ders {
            let _ = self.0.add(CertificateDer::from(der.to_vec()));
        }
        if built_in {
            self.0
                .extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        }
    }

    /// A client that trusts them; those that were shipped, when there is not one among
    /// them that can be used.
    #[must_use]
    pub fn config(mut self) -> Arc<ClientConfig> {
        if self.0.is_empty() {
            self.add(std::iter::empty(), true);
        }
        tls::config_for(self.0)
    }
}

/// A turn, said.
#[must_use]
pub fn turn(line: LineId, turn: Turn, answered: bool) -> FromNet {
    let turn = match turn {
        Turn::Ready => net::Turn::Ready,
        Turn::Many => net::Turn::Many,
        Turn::More => net::Turn::More,
        Turn::Done { reusable } => net::Turn::Done { reusable },
        Turn::Head(h) => {
            let headers = h.headers.into_iter();
            let headers = headers.map(|h| (cut(h.name), cut(h.value))).collect();
            net::Turn::Head(Box::new(net::Head {
                status: h.status,
                headers: Bounded::truncated(headers),
                framing: match h.framing {
                    Framing::Length(n) => net::Framing::Length(n),
                    Framing::Chunked => net::Framing::Chunked,
                    Framing::UntilClose => net::Framing::UntilClose,
                    Framing::Empty => net::Framing::Empty,
                },
                persistent: h.persistent,
            }))
        }
    };
    FromNet::Turn {
        line,
        turn,
        answered,
    }
}

/// The parser lets nothing longer through.
fn cut<const MAX: usize>(s: String) -> BoundedStr<MAX> {
    BoundedStr::truncated(s)
}

/// A turn, heard. `None` is one that no reading of HTTP comes to.
#[must_use]
pub fn turn_of(turn: net::Turn) -> Option<Turn> {
    Some(match turn {
        net::Turn::Ready => Turn::Ready,
        net::Turn::Many => Turn::Many,
        net::Turn::More => Turn::More,
        net::Turn::Done { reusable } => Turn::Done { reusable },
        net::Turn::Head(h) => {
            let headers = h.headers.into_vec().into_iter();
            Turn::Head(ResponseHead {
                status: Some(h.status).filter(|s| (101..1000).contains(s))?,
                headers: headers
                    .map(|(name, value)| header(name.into_string(), value.into_string()))
                    .collect::<Option<_>>()?,
                framing: match h.framing {
                    net::Framing::Length(n) => Framing::Length(n),
                    net::Framing::Chunked => Framing::Chunked,
                    net::Framing::UntilClose => Framing::UntilClose,
                    net::Framing::Empty => Framing::Empty,
                },
                persistent: h.persistent,
            })
        }
    })
}

/// What the parser promises of a header holds for one that only looks as if it had been
/// through it.
fn header(name: String, value: String) -> Option<Header> {
    let named = crate::fetch::is_token(&name) && !name.bytes().any(|b| b.is_ascii_uppercase());
    let plain = !value.bytes().any(|b| matches!(b, b'\r' | b'\n' | 0));
    (named && plain).then_some(Header { name, value })
}

/// What was read of one of many answers, said, but for a piece of its body.
#[must_use]
pub fn event(line: LineId, event: Event) -> Option<FromNet> {
    Some(match event {
        Event::Head(head) => self::turn(line, Turn::Head(head), true),
        Event::Done => self::turn(line, Turn::Done { reusable: false }, true),
        Event::Failed(why, answered) => failed(line, &why, answered),
        Event::Body(_) => return None,
    })
}

/// A failure, said.
#[must_use]
pub fn failed(line: LineId, error: &FetchError, answered: bool) -> FromNet {
    let why = match error {
        FetchError::Tls(why) => Why::Tls(BoundedStr::truncated(why.clone())),
        FetchError::Protocol(Http1Error::Truncated) => Why::Cut,
        FetchError::Protocol(Http1Error::TooLarge { .. }) => Why::TooLarge,
        FetchError::Protocol(_) => Why::Malformed,
        FetchError::Encoding(_) => Why::Encoding,
        FetchError::Untouched => Why::Untouched,
        FetchError::Unknown(chain) => unknown(chain),
        _ => Why::Broken,
    };
    FromNet::Failed {
        line,
        why,
        answered,
    }
}

/// All of them, or it cannot be asked about.
fn unknown(chain: &[Vec<u8>]) -> Why {
    let all = chain.iter().map(|c| Raw::new(c.clone()).ok());
    let all = all
        .collect::<Option<Vec<_>>>()
        .and_then(|a| Bounded::new(a).ok());
    all.map_or_else(
        || Why::Tls(BoundedStr::truncated(tls::UNKNOWN.to_string())),
        Why::Unknown,
    )
}

/// A failure, heard.
#[must_use]
pub fn error_of(why: Why) -> FetchError {
    match why {
        Why::Tls(why) => FetchError::Tls(why.into_string()),
        Why::Cut => FetchError::Protocol(Http1Error::Truncated),
        Why::TooLarge => FetchError::Protocol(Http1Error::TooLarge { what: "the answer" }),
        Why::Malformed => FetchError::Protocol(Http1Error::BadHeader),
        Why::Encoding => FetchError::Encoding(px_compress::Error::Malformed("content coding")),
        Why::Untouched => FetchError::Untouched,
        Why::Unknown(chain) => {
            let chain = chain.into_vec().into_iter();
            FetchError::Unknown(chain.map(Raw::into_vec).collect())
        }
        Why::Broken => FetchError::Io(std::io::Error::other("the connection broke")),
    }
}
