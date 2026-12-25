//! Fetching a single resource: connect, request, parse, close.
//!
//! # Every request is partitioned
//!
//! [`fetch`] takes a [`PartitionKey`], not a URL and not a host. There is no
//! overload that omits it. The connection this opens, and the pool entry it
//! may later become, belong to that key and to nothing else — see
//! [`crate::partition`] for why the *pair* rather than the destination alone.
//!
//! # What this deliberately does not do
//!
//! - **No redirects.** A redirect is a policy decision — whether the target is
//!   in the same partition, whether a downgrade to `http` is permitted,
//!   whether credentials survive — and following one silently inside a fetch
//!   primitive is how a request ends up somewhere the caller never approved.
//!   [`Response::redirect_target`] surfaces the location and the caller
//!   decides.
//! - **No cookies, no cache, no authentication.** Those are partitioned state,
//!   and this is the layer beneath them.
//! - **No HTTP/2.** ADR 015. ALPN offers `http/1.1` only.
//!
//! # Invariant 4
//!
//! One connection is opened, to the origin named in the key, and nothing else.
//! No preconnect, no DNS prefetch, no OCSP — ADR 013 — and no "helpful"
//! parallel connection. `crates/px-net/tests/connections.rs` asserts it by
//! watching what the process actually opens.

use std::sync::Arc;
use std::time::Duration;

use crate::http1::{Http1Error, ResponseHead};
use crate::partition::PartitionKey;
use crate::place::Place;
use crate::save::Take;
use crate::sock::Mouth;
use crate::transport::{Cancel, Connections};

/// What can go wrong fetching a resource.
#[derive(Debug)]
pub enum FetchError {
    /// The name did not resolve, or the connection was refused.
    Connect(std::io::Error),
    /// The TLS handshake failed — a bad certificate, an untrusted chain, a
    /// name mismatch. Never downgraded to plaintext: invariant 8.
    Tls(String),
    /// The server says who it is, and nobody that is trusted here says so. These are the
    /// certificates that it showed, its own first. Whoever opens a connection asks whether
    /// the computer knows better ([`crate::talk::Wire::ask`]) and says [`Self::Tls`] if not.
    Unknown(Vec<Vec<u8>>),
    /// The response was not a well-formed HTTP/1.1 message.
    Protocol(Http1Error),
    /// The body does not decode the way its `Content-Encoding` says.
    Encoding(px_compress::Error),
    /// The transport failed mid-exchange.
    Io(std::io::Error),
    /// What reads for this process is gone, or cannot be had; why, in words for the
    /// reader (see [`crate::talk`]).
    Reader(&'static str),
    /// The server did not look at the request, and says so: it may be asked again,
    /// whatever it is (RFC 9113 section 8.7).
    Untouched,
    /// The request could not be built — a path with a control character, a
    /// header value that would split the request.
    BadRequest(&'static str),
    /// What was to be saved could not be written where it was to go.
    Save(std::io::Error),
    /// It is nearer to the reader than the page that asks for it may reach (ADR 061).
    TooNear,
    /// It was to come from what is here already, and is not here.
    NotHere,
    /// The load was stopped before the answer was complete.
    Cancelled,
    /// The host is on the HSTS preload list and the origin is plaintext.
    ///
    /// Refused rather than upgraded, because upgrading would change the origin
    /// — scheme and port are both part of it — and therefore move the request
    /// into a partition the caller did not build a key for. The caller
    /// consults `hsts::PreloadList::upgrade` first; see `crate::hsts`.
    PlaintextToPreloadedHost,
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Connect(error) => write!(f, "could not connect: {error}"),
            Self::Tls(detail) => write!(f, "TLS failed: {detail}"),
            Self::Unknown(_) => write!(f, "TLS failed: {}", crate::tls::UNKNOWN),
            Self::Protocol(error) => write!(f, "malformed response: {error}"),
            Self::Encoding(error) => write!(f, "undecodable response: {error}"),
            Self::Io(error) => write!(f, "transport error: {error}"),
            Self::Save(error) => write!(f, "could not be saved: {error}"),
            Self::Reader(why) => write!(f, "{why}"),
            Self::Untouched => write!(f, "the server took no more requests"),
            Self::BadRequest(detail) => write!(f, "cannot build the request: {detail}"),
            Self::TooNear => write!(f, "nearer to the reader than this page may reach"),
            Self::NotHere => write!(f, "not here"),
            Self::Cancelled => write!(f, "stopped"),
            Self::PlaintextToPreloadedHost => write!(
                f,
                "this host is on the HSTS preload list and must be reached over                  https; build the key from the upgraded origin"
            ),
        }
    }
}

impl std::error::Error for FetchError {}

/// A fetched resource.
#[derive(Debug, Clone)]
pub struct Response {
    /// The parsed head.
    pub head: ResponseHead,
    /// The body, decoded if it was chunked.
    pub body: Vec<u8>,
    /// The body went to what [`RequestSpec::take`] offered it to, whole, and `body` is
    /// empty.
    pub taken: bool,
    /// Where it came from.
    pub place: Place,
}

impl Response {
    /// The `Location` of a redirect, if this is one.
    ///
    /// Returned rather than followed. See the module documentation.
    pub fn redirect_target(&self) -> Option<&str> {
        match self.head.status {
            301 | 302 | 303 | 307 | 308 => self.head.header("location"),
            _ => None,
        }
    }
}

/// Fetch `path` from the origin named by `key`.
///
/// The path must be an origin-relative request target — `/index.html`. A
/// caller holding a full URL resolves it to a key and a path first, which is
/// what forces the partition decision to be made rather than inferred.
pub fn fetch(key: &PartitionKey, path: &str) -> Result<Response, FetchError> {
    fetch_with_hsts(key, path, None)
}

/// Fetch, checking the origin against an HSTS preload list first.
///
/// Separate from [`fetch`] rather than folded into it because the list is
/// large and loading it per request would be absurd — the caller owns it and
/// passes a reference. A `None` list means the check is skipped, which is
/// correct for a caller that has already done it and wrong for one that has
/// not; that is why the parameter is explicit rather than defaulted.
pub fn fetch_with_hsts(
    key: &PartitionKey,
    path: &str,
    preload: Option<&crate::hsts::PreloadList>,
) -> Result<Response, FetchError> {
    fetch_request(key, &RequestSpec::get(path), preload)
}

/// One request to send: what [`crate::secure`] builds after every policy
/// check has passed. `fetch` and `fetch_with_hsts` are the `GET` special case.
///
/// Header names and values are validated here, at the last point before the
/// bytes are written, and not trusted to have been validated by the caller:
/// a CR, LF or NUL in any of them is request splitting.
#[derive(Debug, Clone)]
pub struct RequestSpec {
    /// Request method (an RFC 9110 token).
    pub method: String,
    /// Origin-relative request target.
    pub path: String,
    /// Extra headers. `Host`, `Connection`, `Content-Length` and
    /// `Transfer-Encoding` are written by this module and refused here.
    pub headers: Vec<(String, String)>,
    /// Request body. A non-empty body, or `POST`/`PUT`, writes
    /// `Content-Length`.
    pub body: Vec<u8>,
    /// Whether the answer is still wanted.
    pub cancel: Cancel,
    /// Who may take the body of a good answer as it arrives.
    pub take: Option<Take>,
    /// What is said on the connection once the server has agreed to talk.
    pub talk: Option<Arc<Mouth>>,
    /// The nearest place it may go to.
    pub nearest: Place,
    /// How long a server that says nothing yet is waited for, when that is less than usual.
    pub hurry: Option<Duration>,
    /// Test-only: connect here instead of resolving the key's host. Lets a
    /// test give a non-loopback name to a loopback server, which mixed-content
    /// and cross-site scenarios need. Absent from a build without `testing`.
    #[cfg(feature = "testing")]
    pub connect_to: Option<std::net::SocketAddr>,
}

impl RequestSpec {
    /// A bare `GET`.
    pub fn get(path: &str) -> Self {
        Self {
            method: "GET".to_string(),
            path: path.to_string(),
            headers: Vec::new(),
            body: Vec::new(),
            cancel: Cancel::default(),
            take: None,
            talk: None,
            nearest: Place::Computer,
            hurry: None,
            #[cfg(feature = "testing")]
            connect_to: None,
        }
    }
}

/// Send `spec` to the origin named by `key` on a connection of its own. See
/// [`fetch_with_hsts`]; a browsing session uses [`Connections`], which keeps them.
pub fn fetch_request(
    key: &PartitionKey,
    spec: &RequestSpec,
    preload: Option<&crate::hsts::PreloadList>,
) -> Result<Response, FetchError> {
    Connections::new().one_shot().request(key, spec, preload)
}

pub(crate) fn is_token(text: &str) -> bool {
    !text.is_empty()
        && text.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

/// Build the request bytes, refusing anything that could split the request.
pub(crate) fn build_request(
    host: &str,
    spec: &RequestSpec,
    keep: bool,
) -> Result<Vec<u8>, FetchError> {
    let path = spec.path.as_str();
    if path.is_empty() || !path.starts_with('/') {
        return Err(FetchError::BadRequest("the path must be origin-relative"));
    }
    // A control character in the target or the host is request splitting: it
    // terminates the line early and the rest is read as another header, or
    // another request.
    if path.bytes().any(|byte| byte < 0x21 || byte == 0x7f) {
        return Err(FetchError::BadRequest(
            "the path contains a control character or a space",
        ));
    }
    if host.bytes().any(|byte| byte < 0x21 || byte == 0x7f) {
        return Err(FetchError::BadRequest(
            "the host contains a control character",
        ));
    }
    if !is_token(&spec.method) {
        return Err(FetchError::BadRequest("the method is not a token"));
    }

    // Only what the protocol needs. Every other header, the constant ones a page
    // load sends included, is in `spec.headers`: `crate::secure` decides them
    // (ADR 053), so this primitive says nothing about anyone. A connection
    // is kept unless one side says otherwise (RFC 9112 section 9.3).
    let mut request = Vec::new();
    request.extend_from_slice(spec.method.as_bytes());
    request.push(b' ');
    request.extend_from_slice(path.as_bytes());
    request.extend_from_slice(b" HTTP/1.1\r\nHost: ");
    request.extend_from_slice(host.as_bytes());
    request.extend_from_slice(b"\r\n");
    if spec.talk.is_some() {
        request.extend_from_slice(b"Connection: Upgrade\r\n");
    } else if !keep {
        request.extend_from_slice(b"Connection: close\r\n");
    }
    for (name, value) in &spec.headers {
        if !is_token(name) {
            return Err(FetchError::BadRequest("a header name is not a token"));
        }
        if matches!(
            name.to_ascii_lowercase().as_str(),
            "host" | "connection" | "content-length" | "transfer-encoding"
        ) {
            return Err(FetchError::BadRequest(
                "that header is written by the transport",
            ));
        }
        if value
            .bytes()
            .any(|byte| (byte < 0x20 && byte != b'\t') || byte == 0x7f)
        {
            return Err(FetchError::BadRequest(
                "a header value contains a control character",
            ));
        }
        request.extend_from_slice(name.as_bytes());
        request.extend_from_slice(b": ");
        request.extend_from_slice(value.as_bytes());
        request.extend_from_slice(b"\r\n");
    }
    if !spec.body.is_empty() || matches!(spec.method.as_str(), "POST" | "PUT") {
        request.extend_from_slice(format!("Content-Length: {}\r\n", spec.body.len()).as_bytes());
    }
    request.extend_from_slice(b"\r\n");
    request.extend_from_slice(&spec.body);
    Ok(request)
}
