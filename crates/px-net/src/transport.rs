//! Connections: opening them, keeping them for the next request, and moving one
//! request and response over one.
//!
//! [`Connections`] is what a browsing session holds. It keeps finished connections
//! in the partitioned [`ConnectionPool`], so a page's second picture from a host
//! does not wait for another TCP and TLS handshake, and a different site's never
//! learns that there was a first one. [`Connections::one_shot`] keeps nothing.
//!
//! # When a connection is kept
//!
//! Only when the next response cannot be mistaken for the rest of this one: the
//! server speaks HTTP/1.1 and did not say `close`, the body's end was known from
//! its framing, and not one byte came after it. Anything else is dropped.
//!
//! # A kept connection may already be dead
//!
//! A server may close an idle connection at any moment. When a reused one fails
//! before the first byte of an answer, the request goes again on a new connection,
//! once, and only if it is one a server may see twice (`GET`, `HEAD`, `OPTIONS`).
//! Others never use a kept connection, so there is nothing to retry.
//!
//! # No TLS resumption
//!
//! A TLS session ticket is a name the server gave this browser, and `rustls` files
//! tickets by host alone. One configuration serves every partition here, so it
//! stores none: resuming would tell a host that two sites have the same visitor
//! (invariant 2).

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use rustls::{ClientConfig, ClientConnection, StreamOwned};

use crate::coding;
use crate::fetch::{FetchError, RequestSpec, Response, build_request};
use crate::hsts::PreloadList;
use crate::http1::{self, Framing, Http1Error, ResponseHead};
use crate::partition::PartitionKey;
use crate::place::Place;
use crate::pool::{ConnectionPool, Protocol};
use crate::save;
use crate::tls;

/// How long a server may stay silent before the request is given up, and how long
/// a write or a TLS handshake may take.
const PATIENCE: Duration = Duration::from_secs(30);

/// How long one address of a host may take to answer.
const CONNECT_PATIENCE: Duration = Duration::from_secs(10);

/// How often a waiting read looks at whether it is still wanted.
const LOOK_UP: Duration = Duration::from_millis(100);

/// The most interim (1xx) responses before a real one.
const MAX_INTERIM: usize = 8;

/// Whether a load is still wanted: shared by everything one page load does, so
/// that Stop ends the request it is waiting for and not only the ones after it.
///
/// One made [`Cancel::within`] another ends with it, and may end by itself.
#[derive(Clone, Debug, Default)]
pub struct Cancel(Arc<Given>);

#[derive(Debug, Default)]
struct Given {
    up: AtomicBool,
    of: Option<Cancel>,
}

impl Cancel {
    /// Give the load up.
    pub fn cancel(&self) {
        self.0.up.store(true, Ordering::Relaxed);
    }
    /// Whether it was given up.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        let mut at = Some(self);
        while let Some(c) = at {
            if c.0.up.load(Ordering::Relaxed) {
                return true;
            }
            at = c.0.of.as_ref();
        }
        false
    }
    /// One for a part of what this is for.
    #[must_use]
    pub fn within(&self) -> Cancel {
        Cancel(Arc::new(Given {
            up: AtomicBool::new(false),
            of: Some(self.clone()),
        }))
    }
    fn check(&self) -> Result<(), FetchError> {
        if self.is_cancelled() {
            Err(FetchError::Cancelled)
        } else {
            Ok(())
        }
    }
}

enum Conn {
    Plain(TcpStream),
    Tls(Box<StreamOwned<ClientConnection, TcpStream>>),
}

impl Conn {
    fn socket(&self) -> &TcpStream {
        match self {
            Conn::Plain(s) => s,
            Conn::Tls(s) => &s.sock,
        }
    }
}

impl Read for Conn {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Conn::Plain(s) => s.read(buf),
            Conn::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Conn {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Conn::Plain(s) => s.write(buf),
            Conn::Tls(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Conn::Plain(s) => s.flush(),
            Conn::Tls(s) => s.flush(),
        }
    }
}

/// The connections of one browsing session.
pub struct Connections {
    pool: Mutex<ConnectionPool<Conn>>,
    /// Built on the first secure request: reading the trust store takes longer
    /// than the request does.
    tls: OnceLock<Arc<ClientConfig>>,
    keep: bool,
}

impl std::fmt::Debug for Connections {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connections")
            .field("idle", &self.idle())
            .finish_non_exhaustive()
    }
}

impl Default for Connections {
    fn default() -> Self {
        Self::new()
    }
}

impl Connections {
    /// Connections that are kept for reuse, within their partition.
    #[must_use]
    pub fn new() -> Self {
        Self {
            pool: Mutex::new(ConnectionPool::new()),
            tls: OnceLock::new(),
            keep: true,
        }
    }

    /// One connection per request, closed after it.
    #[must_use]
    pub fn one_shot() -> Self {
        Self {
            keep: false,
            ..Self::new()
        }
    }

    /// How many connections are being kept.
    #[must_use]
    pub fn idle(&self) -> usize {
        self.pool().len()
    }

    /// Close every kept connection of one partition.
    pub fn forget(&self, key: &PartitionKey) {
        self.pool().forget(key);
    }

    fn pool(&self) -> std::sync::MutexGuard<'_, ConnectionPool<Conn>> {
        // The pool is only ever changed by whole operations, so one that a
        // panicking thread held is still a pool.
        self.pool.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Send `spec` to the origin named by `key` and read the answer.
    pub fn request(
        &self,
        key: &PartitionKey,
        spec: &RequestSpec,
        preload: Option<&PreloadList>,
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

        // The port belongs in `Host` unless it is the scheme's own (RFC 9110
        // section 7.2): a server with two sites on two ports picks by it.
        let usual = if origin.is_secure() { 443 } else { 80 };
        let host = if origin.port() == usual {
            origin.host().to_string()
        } else {
            format!("{}:{}", origin.host(), origin.port())
        };
        let request = build_request(&host, spec, self.keep)?;

        let repeatable = matches!(spec.method.as_str(), "GET" | "HEAD" | "OPTIONS");
        if self.keep && repeatable {
            // Every kept connection may be dead, but a second dead one in a row
            // means the server is closing them, and the new one below is next.
            let kept = self.pool().take(key, Protocol::Http11);
            if let Some(mut conn) = kept {
                // Another page of the site may have been nearer than this one.
                if self.place(&conn, key, spec) > spec.nearest {
                    return Err(FetchError::TooNear);
                }
                let mut answered = false;
                match exchange(&mut conn, &request, spec, &mut answered) {
                    Ok((mut response, reusable)) => {
                        response.place = self.place(&conn, key, spec);
                        self.put_back(key, conn, reusable);
                        return Ok(response);
                    }
                    Err(FetchError::Io(_) | FetchError::Protocol(Http1Error::Truncated))
                        if !answered => {}
                    Err(e) => return Err(e),
                }
            }
        }
        let mut conn = self.open(key, spec)?;
        let (mut response, reusable) = exchange(&mut conn, &request, spec, &mut false)?;
        response.place = self.place(&conn, key, spec);
        self.put_back(key, conn, reusable);
        Ok(response)
    }

    /// Where the other end of a connection is; as near as can be if it does not say.
    #[cfg_attr(
        not(feature = "testing"),
        expect(
            clippy::unused_self,
            unused_variables,
            reason = "tests stand in for the internet"
        )
    )]
    fn place(&self, conn: &Conn, key: &PartitionKey, spec: &RequestSpec) -> Place {
        #[cfg(feature = "testing")]
        if spec.connect_to.is_some() || crate::testing_proxy::applies_to(key.origin().host()) {
            return Place::Internet;
        }
        conn.socket()
            .peer_addr()
            .map_or(Place::Computer, |a| Place::of(a.ip()))
    }

    fn put_back(&self, key: &PartitionKey, conn: Conn, reusable: bool) {
        if self.keep && reusable {
            self.pool().put(key.clone(), Protocol::Http11, conn);
        }
    }

    fn open(&self, key: &PartitionKey, spec: &RequestSpec) -> Result<Conn, FetchError> {
        let origin = key.origin();
        #[cfg(feature = "testing")]
        let stream = match spec.connect_to {
            Some(addr) => TcpStream::connect(addr).map_err(FetchError::Connect)?,
            None => match crate::testing_proxy::connect(origin.host(), origin.port()) {
                Some(tunnel) => tunnel.map_err(FetchError::Connect)?,
                None => dial(origin.host(), origin.port(), spec)?,
            },
        };
        #[cfg(not(feature = "testing"))]
        let stream = dial(origin.host(), origin.port(), spec)?;
        stream
            .set_read_timeout(Some(PATIENCE))
            .and_then(|()| stream.set_write_timeout(Some(PATIENCE)))
            // A request is one write; waiting to fill a packet only delays it.
            .and_then(|()| stream.set_nodelay(true))
            .map_err(FetchError::Io)?;

        let conn = if origin.is_secure() {
            #[cfg(feature = "testing")]
            let config =
                if spec.connect_to.is_none() && crate::testing_proxy::applies_to(origin.host()) {
                    crate::testing_proxy::config()?
                } else {
                    self.tls_config()?
                };
            #[cfg(not(feature = "testing"))]
            let config = self.tls_config()?;
            let mut session = tls::connect_with(origin.host(), stream, config)?;
            // The handshake, here rather than inside the first write, so that a
            // certificate this browser does not accept is a TLS failure and says so.
            while session.conn.is_handshaking() {
                spec.cancel.check()?;
                session.conn.complete_io(&mut session.sock).map_err(|e| {
                    let refused = e.get_ref().is_some_and(|inner| inner.is::<rustls::Error>());
                    if refused {
                        FetchError::Tls(e.to_string())
                    } else {
                        FetchError::Io(e)
                    }
                })?;
            }
            Conn::Tls(Box::new(session))
        } else {
            // Plaintext is reachable only for an `http` origin, which
            // `Origin::new` allows and higher layers restrict. There is no path
            // from `https` to here: a TLS failure is an error, never a fallback
            // (invariant 8).
            Conn::Plain(stream)
        };
        conn.socket()
            .set_read_timeout(Some(LOOK_UP))
            .map_err(FetchError::Io)?;
        Ok(conn)
    }

    fn tls_config(&self) -> Result<Arc<ClientConfig>, FetchError> {
        if let Some(c) = self.tls.get() {
            return Ok(Arc::clone(c));
        }
        // Two threads may both build one; either is as good.
        let built = tls::client_config()?;
        Ok(Arc::clone(self.tls.get_or_init(|| built)))
    }
}

/// Connect to the first address of `host` that answers, of those that are not nearer than
/// the request may go.
fn dial(host: &str, port: u16, spec: &RequestSpec) -> Result<TcpStream, FetchError> {
    let addresses = format!("{host}:{port}")
        .to_socket_addrs()
        .map_err(FetchError::Connect)?;
    let mut last = None;
    let mut near = false;
    for address in addresses {
        spec.cancel.check()?;
        if Place::of(address.ip()) > spec.nearest {
            near = true;
            continue;
        }
        match TcpStream::connect_timeout(&address, CONNECT_PATIENCE) {
            Ok(stream) => return Ok(stream),
            Err(e) => last = Some(e),
        }
    }
    if near && last.is_none() {
        return Err(FetchError::TooNear);
    }
    Err(FetchError::Connect(last.unwrap_or_else(|| {
        std::io::Error::new(ErrorKind::NotFound, "the name has no address")
    })))
}

/// What has arrived and not been used yet.
struct Incoming<'a> {
    conn: &'a mut Conn,
    cancel: &'a Cancel,
    raw: Vec<u8>,
}

impl Incoming<'_> {
    /// Read some more; `false` when the server has closed the connection.
    fn fill(&mut self, what: &'static str) -> Result<bool, FetchError> {
        let mut buffer = [0u8; 16 * 1024];
        let since = Instant::now();
        let read = loop {
            self.cancel.check()?;
            match self.conn.read(&mut buffer) {
                Ok(n) => break n,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e)
                    if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
                        && since.elapsed() < PATIENCE => {}
                Err(e) => return Err(FetchError::Io(e)),
            }
        };
        if self.raw.len().saturating_add(read) > http1::MAX_BODY_BYTES {
            return Err(FetchError::Protocol(Http1Error::TooLarge { what }));
        }
        self.raw
            .extend_from_slice(buffer.get(..read).unwrap_or_default());
        Ok(read > 0)
    }

    /// The next response head, taken out of what has arrived. The head has to
    /// arrive before its own limits can be applied, so until it parses the read is
    /// bounded by the body's.
    fn head(&mut self) -> Result<ResponseHead, FetchError> {
        loop {
            match http1::parse_response_head(&self.raw) {
                Ok((head, len)) => {
                    self.raw.drain(..len);
                    return Ok(head);
                }
                Err(Http1Error::Truncated) => {}
                Err(error) => return Err(FetchError::Protocol(error)),
            }
            if !self.fill("response head")? {
                return Err(FetchError::Protocol(Http1Error::Truncated));
            }
        }
    }

    /// The body, by the framing its head declared, and whether its end was certain
    /// and nothing followed it.
    fn body(mut self, framing: Framing) -> Result<(Vec<u8>, bool), FetchError> {
        match framing {
            Framing::Empty => Ok((Vec::new(), self.raw.is_empty())),
            Framing::Length(length) => {
                let length = usize::try_from(length)
                    .ok()
                    .filter(|l| *l <= http1::MAX_BODY_BYTES)
                    .ok_or(FetchError::Protocol(Http1Error::TooLarge {
                        what: "content-length",
                    }))?;
                while self.raw.len() < length {
                    if !self.fill("body")? {
                        return Err(CUT);
                    }
                }
                let clean = self.raw.len() == length;
                self.raw.truncate(length);
                Ok((self.raw, clean))
            }
            Framing::Chunked => {
                // Incremental, and that is a correctness property rather than a
                // performance one: decoding the whole buffer again on every read is
                // quadratic in the body's length, which the server chooses. See
                // `http1::ChunkedDecoder`.
                let mut decoder = http1::ChunkedDecoder::new();
                loop {
                    match decoder.push(&self.raw) {
                        Ok(true) => {
                            let clean = decoder.consumed() == self.raw.len();
                            return Ok((decoder.into_body(), clean));
                        }
                        Ok(false) => {
                            if !self.fill("body")? {
                                return Err(CUT);
                            }
                        }
                        Err(error) => return Err(FetchError::Protocol(error)),
                    }
                }
            }
            Framing::UntilClose => {
                while self.fill("body")? {}
                Ok((self.raw, false))
            }
        }
    }
}

/// The connection closed with more to come.
const CUT: FetchError = FetchError::Protocol(Http1Error::Truncated);

impl Incoming<'_> {
    /// As [`Incoming::body`], given to `sink` as it comes and never held whole.
    fn stream(mut self, framing: Framing, sink: &mut dyn Write) -> Result<bool, FetchError> {
        let clean = match framing {
            Framing::Empty => self.raw.is_empty(),
            Framing::Length(length) => {
                let mut left = length;
                loop {
                    let now =
                        usize::try_from(left).map_or(self.raw.len(), |l| l.min(self.raw.len()));
                    sink.write_all(self.raw.get(..now).unwrap_or_default())
                        .map_err(FetchError::Save)?;
                    self.raw.drain(..now);
                    left -= now as u64;
                    if left == 0 {
                        break self.raw.is_empty();
                    }
                    if !self.fill("body")? {
                        return Err(CUT);
                    }
                }
            }
            Framing::Chunked => {
                let mut decoder = http1::ChunkedDecoder::new();
                loop {
                    let over = decoder.push(&self.raw).map_err(FetchError::Protocol)?;
                    let (body, used) = decoder.take();
                    sink.write_all(&body).map_err(FetchError::Save)?;
                    self.raw.drain(..used);
                    if over {
                        break self.raw.is_empty();
                    }
                    if !self.fill("body")? {
                        return Err(CUT);
                    }
                }
            }
            Framing::UntilClose => loop {
                sink.write_all(&self.raw).map_err(FetchError::Save)?;
                self.raw.clear();
                if !self.fill("body")? {
                    break false;
                }
            },
        };
        sink.flush().map_err(FetchError::Save)?;
        Ok(clean)
    }
}

/// Write the request, read until the message is complete, parse it. The second
/// part of the answer is whether the connection can carry another. `answered`
/// becomes true with the first byte that arrives.
fn exchange(
    conn: &mut Conn,
    request: &[u8],
    spec: &RequestSpec,
    answered: &mut bool,
) -> Result<(Response, bool), FetchError> {
    spec.cancel.check()?;
    conn.write_all(request).map_err(FetchError::Io)?;
    conn.flush().map_err(FetchError::Io)?;

    let mut incoming = Incoming {
        conn,
        cancel: &spec.cancel,
        raw: Vec::new(),
    };
    *answered = incoming.fill("response head")?;
    let mut head = incoming.head()?;
    // 100 Continue, 103 Early Hints: a head with no body, and the answer after it.
    let mut interim = 0usize;
    while (100..200).contains(&head.status) && head.status != 101 {
        interim += 1;
        if interim > MAX_INTERIM {
            return Err(FetchError::Protocol(Http1Error::TooLarge {
                what: "interim responses",
            }));
        }
        head = incoming.head()?;
    }
    // The answer to HEAD has the headers of the body it does not send.
    let framing = if spec.method == "HEAD" {
        Framing::Empty
    } else {
        head.framing
    };
    let sink = spec
        .take
        .as_ref()
        .filter(|_| framing != Framing::Empty)
        .and_then(|take| take.offer(&head));
    let taken = sink.is_some();
    let (body, clean) = match sink {
        None => incoming.body(framing)?,
        Some(mut sink) if save::is_coded(&head) => {
            // Its end is needed to undo the coding, so this one is held, and bounded.
            let (body, clean) = incoming.body(framing)?;
            let body = coding::decode(head.codings(), body, http1::MAX_BODY_BYTES)
                .map_err(FetchError::Encoding)?;
            sink.write_all(&body)
                .and_then(|()| sink.flush())
                .map_err(FetchError::Save)?;
            (Vec::new(), clean)
        }
        Some(mut sink) => (Vec::new(), incoming.stream(framing, &mut *sink)?),
    };
    let reusable = clean && head.persistent && head.status != 101;
    let place = Place::default();
    Ok((
        Response {
            head,
            body,
            taken,
            place,
        },
        reusable,
    ))
}
