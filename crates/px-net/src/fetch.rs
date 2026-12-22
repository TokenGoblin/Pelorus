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

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use crate::http1::{self, Framing, Http1Error, ResponseHead};
use crate::partition::PartitionKey;
use crate::tls;

/// How long to wait for the connection and for the response.
///
/// A server that accepts a connection and never answers is otherwise a way to
/// hold a slot open indefinitely, which is the same wedge Phase 1's
/// adversarial session found in the IPC layer wearing different clothes.
const TIMEOUT: Duration = Duration::from_secs(30);

/// What can go wrong fetching a resource.
#[derive(Debug)]
pub enum FetchError {
    /// The name did not resolve, or the connection was refused.
    Connect(std::io::Error),
    /// The TLS handshake failed — a bad certificate, an untrusted chain, a
    /// name mismatch. Never downgraded to plaintext: invariant 8.
    Tls(String),
    /// The response was not a well-formed HTTP/1.1 message.
    Protocol(Http1Error),
    /// The body does not decode the way its `Content-Encoding` says.
    Encoding(px_compress::Error),
    /// The transport failed mid-exchange.
    Io(std::io::Error),
    /// The request could not be built — a path with a control character, a
    /// header value that would split the request.
    BadRequest(&'static str),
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
            Self::Protocol(error) => write!(f, "malformed response: {error}"),
            Self::Encoding(error) => write!(f, "undecodable response: {error}"),
            Self::Io(error) => write!(f, "transport error: {error}"),
            Self::BadRequest(detail) => write!(f, "cannot build the request: {detail}"),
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
            #[cfg(feature = "testing")]
            connect_to: None,
        }
    }
}

/// Send `spec` to the origin named by `key`. See [`fetch_with_hsts`].
pub fn fetch_request(
    key: &PartitionKey,
    spec: &RequestSpec,
    preload: Option<&crate::hsts::PreloadList>,
) -> Result<Response, FetchError> {
    let origin = key.origin();

    // Before anything is built or connected. A plaintext request to a
    // preloaded host is the sslstrip position, and it must not leave the
    // machine even once.
    if let Some(list) = preload
        && !origin.is_secure()
        && list.requires_https(origin.host())
    {
        return Err(FetchError::PlaintextToPreloadedHost);
    }

    // The port belongs in `Host` unless it is the scheme's own (RFC 9110 section
    // 7.2): a server that hosts two sites on two ports picks by it.
    let usual = if origin.is_secure() { 443 } else { 80 };
    let host = if origin.port() == usual {
        origin.host().to_string()
    } else {
        format!("{}:{}", origin.host(), origin.port())
    };
    let request = build_request(&host, spec)?;

    let address = format!("{}:{}", origin.host(), origin.port());
    #[cfg(feature = "testing")]
    let stream = match spec.connect_to {
        Some(addr) => TcpStream::connect(addr),
        None => match crate::testing_proxy::connect(origin.host(), origin.port()) {
            Some(tunnel) => tunnel,
            None => TcpStream::connect(&address),
        },
    }
    .map_err(FetchError::Connect)?;
    #[cfg(not(feature = "testing"))]
    let stream = TcpStream::connect(&address).map_err(FetchError::Connect)?;
    stream
        .set_read_timeout(Some(TIMEOUT))
        .map_err(FetchError::Io)?;
    stream
        .set_write_timeout(Some(TIMEOUT))
        .map_err(FetchError::Io)?;

    if origin.is_secure() {
        #[cfg(feature = "testing")]
        let config = if spec.connect_to.is_none() && crate::testing_proxy::applies_to(origin.host())
        {
            crate::testing_proxy::config()?
        } else {
            tls::client_config()?
        };
        #[cfg(not(feature = "testing"))]
        let config = tls::client_config()?;
        let mut session = tls::connect_with(origin.host(), stream, config)?;
        exchange(&mut session, &request)
    } else {
        // Plaintext is reachable only for an `http` origin, which
        // `Origin::new` allows and higher layers will restrict. There is no
        // path from `https` to here: a TLS failure is an error, never a
        // fallback (invariant 8).
        let mut stream = stream;
        exchange(&mut stream, &request)
    }
}

fn is_token(text: &str) -> bool {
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
fn build_request(host: &str, spec: &RequestSpec) -> Result<Vec<u8>, FetchError> {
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
    // (ADR 053), so this primitive says nothing about anyone. Connection: close because pooling is the caller's business and this
    // primitive does one exchange.
    let mut request = Vec::new();
    request.extend_from_slice(spec.method.as_bytes());
    request.push(b' ');
    request.extend_from_slice(path.as_bytes());
    request.extend_from_slice(b" HTTP/1.1\r\nHost: ");
    request.extend_from_slice(host.as_bytes());
    request.extend_from_slice(b"\r\nConnection: close\r\n");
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

/// Write the request, read until the message is complete, parse it.
fn exchange<S: Read + Write>(stream: &mut S, request: &[u8]) -> Result<Response, FetchError> {
    stream.write_all(request).map_err(FetchError::Io)?;
    stream.flush().map_err(FetchError::Io)?;

    let mut raw = Vec::new();
    let mut buffer = [0u8; 16 * 1024];

    // Read until the head parses, then until the body is complete. The head
    // has to arrive before its own length limit can be applied, so the read
    // is bounded by the head limit until the head is known.
    let (head, head_len) = loop {
        match http1::parse_response_head(&raw) {
            Ok(parsed) => break parsed,
            Err(Http1Error::Truncated) => {}
            Err(error) => return Err(FetchError::Protocol(error)),
        }
        if raw.len() > http1::MAX_BODY_BYTES {
            return Err(FetchError::Protocol(Http1Error::TooLarge {
                what: "response head",
            }));
        }
        let read = stream.read(&mut buffer).map_err(FetchError::Io)?;
        if read == 0 {
            return Err(FetchError::Protocol(Http1Error::Truncated));
        }
        raw.extend_from_slice(buffer.get(..read).unwrap_or_default());
    };

    let body = read_body(stream, &mut raw, head_len, head.framing, &mut buffer)?;
    Ok(Response { head, body })
}

/// Read the body according to the framing the head declared.
fn read_body<S: Read>(
    stream: &mut S,
    raw: &mut Vec<u8>,
    head_len: usize,
    framing: Framing,
    buffer: &mut [u8],
) -> Result<Vec<u8>, FetchError> {
    let mut fill = |raw: &mut Vec<u8>| -> Result<bool, FetchError> {
        let read = stream.read(buffer).map_err(FetchError::Io)?;
        if read == 0 {
            return Ok(false);
        }
        if raw.len().saturating_add(read) > http1::MAX_BODY_BYTES {
            return Err(FetchError::Protocol(Http1Error::TooLarge { what: "body" }));
        }
        raw.extend_from_slice(buffer.get(..read).unwrap_or_default());
        Ok(true)
    };

    match framing {
        Framing::Empty => Ok(Vec::new()),
        Framing::Length(length) => {
            while raw.len().saturating_sub(head_len) < length {
                if !fill(raw)? {
                    return Err(FetchError::Protocol(Http1Error::Truncated));
                }
            }
            let start = head_len;
            let end = start.saturating_add(length);
            Ok(raw.get(start..end).unwrap_or_default().to_vec())
        }
        Framing::Chunked => {
            // Incremental, and that is a correctness property rather than a
            // performance one. Re-decoding the whole buffer on every read is
            // quadratic in the body's length — measured at roughly a
            // quadrupling per doubling, which extrapolates to about twelve
            // seconds of CPU at MAX_BODY_BYTES, chosen by the server. See
            // `http1::ChunkedDecoder`.
            let mut decoder = http1::ChunkedDecoder::new();
            loop {
                let rest = raw.get(head_len..).unwrap_or_default();
                match decoder.push(rest) {
                    Ok(true) => return Ok(decoder.into_body()),
                    Ok(false) => {
                        if !fill(raw)? {
                            return Err(FetchError::Protocol(Http1Error::Truncated));
                        }
                    }
                    Err(error) => return Err(FetchError::Protocol(error)),
                }
            }
        }
        Framing::UntilClose => {
            while fill(raw)? {}
            Ok(raw.get(head_len..).unwrap_or_default().to_vec())
        }
    }
}

/// A configured fetcher, holding the TLS configuration so it is built once.
///
/// Building a `ClientConfig` parses the whole root store, which is expensive
/// enough that doing it per request would be noticeable.
#[derive(Clone)]
pub struct Fetcher {
    _config: Arc<rustls::ClientConfig>,
}

impl Fetcher {
    /// Build a fetcher with the trust anchors ADR 012 specifies.
    pub fn new() -> Result<Self, FetchError> {
        Ok(Self {
            _config: tls::client_config()?,
        })
    }
}
