//! Connections: opening them, keeping them for the next request, and moving one
//! request and response over one. What comes is only moved here, and read by whoever is
//! at the other end of its [`Line`] ([`crate::talk`]).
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
//! # One for many requests
//!
//! A server that speaks HTTP/2 takes them all at once over one connection (ADR 088), which
//! is not in the pool but in [`crate::shared`], by partition as there.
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
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::dial;
use crate::fetch::{FetchError, RequestSpec, Response, build_request};
use crate::hsts::PreloadList;
use crate::http1::{self, Framing, Http1Error, ResponseHead};
use crate::live::Ear;
use crate::partition::PartitionKey;
use crate::place::Place;
use crate::pool::{ConnectionPool, Protocol};
use crate::save;
use crate::shared::{Found, Shared, Ways};
use crate::sock::Mouth;
use crate::talk::{Here, Line, Out, Tell, Turn, Wire};

/// How long a server may stay silent before the request is given up, and how long
/// a write or a TLS handshake may take.
const PATIENCE: Duration = Duration::from_secs(30);

/// How long a server that has begun to say something bit by bit may be quiet.
const LONG_PATIENCE: Duration = Duration::from_secs(15 * 60);

/// How often a talk looks whether the page has something to say.
const LISTEN: Duration = Duration::from_millis(15);

/// How long nobody may say anything in one.
const LONGEST_TALK: Duration = Duration::from_secs(24 * 60 * 60);

/// How long a server may take to close it once the page has said that it is done.
const GOODBYE: Duration = Duration::from_secs(5);

/// How often a waiting read looks at whether it is still wanted.
const LOOK_UP: Duration = Duration::from_millis(100);

/// The most that is read at once.
const PIECE: usize = 64 * 1024;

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
    /// An error once it was.
    pub fn check(&self) -> Result<(), FetchError> {
        if self.is_cancelled() {
            Err(FetchError::Cancelled)
        } else {
            Ok(())
        }
    }
}

/// A socket, and whoever reads what comes out of it. One of many requests on a connection
/// has no socket: its bytes are moved for all of them ([`crate::shared`]).
struct Conn {
    socket: Option<TcpStream>,
    line: Box<dyn Line>,
}

impl Conn {
    /// Tell the line something and move bytes until its turn is over for good: it has a
    /// request to be given, an answer to be looked at, or is done.
    fn tell(
        &mut self,
        what: Tell<'_>,
        cancel: &Cancel,
        body: &mut dyn FnMut(Vec<u8>) -> Result<(), FetchError>,
    ) -> Result<Turn, FetchError> {
        self.tell_for(PATIENCE, what, cancel, body)
    }

    /// The same, with this much patience for the next piece.
    fn tell_for(
        &mut self,
        patience: Duration,
        what: Tell<'_>,
        cancel: &Cancel,
        body: &mut dyn FnMut(Vec<u8>) -> Result<(), FetchError>,
    ) -> Result<Turn, FetchError> {
        let Some(socket) = &self.socket else {
            self.line.patience(patience);
            return self.line.tell(what, cancel, &mut |out| match out {
                Out::Body(bytes) => body(bytes),
                Out::Send(_) => Err(strange()),
            });
        };
        let mut out = |out| match out {
            Out::Send(bytes) => (&mut &*socket).write_all(&bytes).map_err(FetchError::Io),
            Out::Body(bytes) => body(bytes),
        };
        let mut turn = self.line.tell(what, cancel, &mut out)?;
        let mut buffer = vec![0u8; PIECE];
        while turn == Turn::More {
            let read = read_some(socket, patience, cancel, &mut buffer, &|| false)?;
            let what = match buffer.get(..read) {
                Some(bytes) if read > 0 => Tell::Came(bytes),
                _ => Tell::Ended,
            };
            turn = self.line.tell(what, cancel, &mut out)?;
        }
        Ok(turn)
    }
}

/// Wait for something to come, as long as it is still wanted. One that is interrupted fails
/// as one that has waited too long.
fn read_some(
    mut socket: &TcpStream,
    patience: Duration,
    cancel: &Cancel,
    buffer: &mut [u8],
    interrupted: &dyn Fn() -> bool,
) -> Result<usize, FetchError> {
    let since = Instant::now();
    loop {
        cancel.check()?;
        match socket.read(buffer) {
            Ok(n) => return Ok(n),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e)
                if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
                    && since.elapsed() < patience
                    && !interrupted() => {}
            Err(e) => return Err(FetchError::Io(e)),
        }
    }
}

/// The connections of one browsing session.
pub struct Connections {
    pool: Mutex<ConnectionPool<Conn>>,
    /// Those that take many requests at once.
    ways: Ways,
    /// Who reads what comes.
    wire: Arc<dyn Wire>,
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
    /// Connections that are kept for reuse, within their partition, and read here.
    #[must_use]
    pub fn new() -> Self {
        Self::over(Arc::new(Here::default()))
    }

    /// Those that `wire` reads.
    #[must_use]
    pub fn over(wire: Arc<dyn Wire>) -> Self {
        Self {
            pool: Mutex::new(ConnectionPool::new()),
            ways: Ways::default(),
            wire,
            keep: true,
        }
    }

    /// These, but with one connection per request, closed after it.
    #[must_use]
    pub fn one_shot(self) -> Self {
        Self {
            keep: false,
            ..self
        }
    }

    /// How many connections are being kept.
    #[must_use]
    pub fn idle(&self) -> usize {
        self.pool().len()
    }

    /// How many there are that take many requests at once.
    #[must_use]
    pub fn shared(&self) -> usize {
        self.ways.len()
    }

    /// Whether requests of this partition go over one connection all at once.
    #[must_use]
    pub fn takes_many(&self, key: &PartitionKey) -> bool {
        self.ways.takes_many(key)
    }

    /// Close every kept connection of one partition.
    pub fn forget(&self, key: &PartitionKey) {
        self.pool().forget(key);
        self.ways.forget(key);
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
        self.request_early(key, spec, preload, None)
    }

    /// The same, and `early` may have the body of the answer as it comes.
    pub fn request_early(
        &self,
        key: &PartitionKey,
        spec: &RequestSpec,
        preload: Option<&PreloadList>,
        early: Option<&Early<'_>>,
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
        let mut opened = None;
        if self.keep && origin.is_secure() && spec.talk.is_none() && self.wire.takes_many() {
            match self.over_shared(key, spec, &request, repeatable, early)? {
                Over::Answered(response) => return Ok(*response),
                Over::Alone(conn) => opened = conn,
            }
        }
        if self.keep && repeatable && spec.talk.is_none() && opened.is_none() {
            // Every kept connection may be dead, but a second dead one in a row
            // means the server is closing them, and the new one below is next.
            let kept = self.pool().take(key, Protocol::Http11);
            if let Some(mut conn) = kept {
                // Another page of the site may have been nearer than this one.
                if self.place(&conn, key, spec) > spec.nearest {
                    return Err(FetchError::TooNear);
                }
                let place = self.place(&conn, key, spec);
                match exchange(&mut conn, &request, spec, (early, place)) {
                    Ok((mut response, reusable)) => {
                        response.place = place;
                        self.put_back(key, conn, reusable);
                        return Ok(response);
                    }
                    Err(
                        FetchError::Io(_)
                        | FetchError::Reader(_)
                        | FetchError::Protocol(Http1Error::Truncated),
                    ) if !conn.line.answered() => {}
                    Err(e) => return Err(e),
                }
            }
        }
        let mut conn = match opened {
            Some(conn) => conn,
            None => self.open(key, spec)?,
        };
        let mut place = self.place(&conn, key, spec);
        let (mut response, reusable) = match exchange(&mut conn, &request, spec, (early, place)) {
            // What reads for us ended before the server said a thing, so it was not this
            // server that ended it: what was read for another page can have. There is
            // another by now, and it is asked once.
            Err(FetchError::Reader(_)) if repeatable && !conn.line.answered() => {
                conn = self.open(key, spec)?;
                place = self.place(&conn, key, spec);
                exchange(&mut conn, &request, spec, (early, place))?
            }
            other => other?,
        };
        response.place = place;
        self.put_back(key, conn, reusable);
        Ok(response)
    }

    /// Send a request over the connection that the site has to this server for all of them, if
    /// the server takes many at once. Whoever asks it first finds that out.
    fn over_shared(
        &self,
        key: &PartitionKey,
        spec: &RequestSpec,
        request: &[u8],
        repeatable: bool,
        early: Option<&Early<'_>>,
    ) -> Result<Over, FetchError> {
        let mut tries = 0;
        loop {
            tries += 1;
            let (shared, new) = match self.ways.find(key, repeatable, &spec.cancel)? {
                Found::One => return Ok(Over::Alone(None)),
                Found::Many(shared) => (shared, false),
                Found::First(opening) => match self.open_as(key, spec, true)? {
                    Opened::One(conn) => {
                        opening.one();
                        return Ok(Over::Alone(Some(conn)));
                    }
                    Opened::Many(shared) => {
                        opening.many(&shared);
                        (shared, true)
                    }
                },
            };
            // Another page of the site may have been nearer than this one.
            if shared.place > spec.nearest {
                return Err(FetchError::TooNear);
            }
            let line = match shared.line() {
                Ok(line) => line,
                // What reads for us has ended, and there is another by now.
                Err(_) if tries < MAX_TRIES => {
                    shared.leave();
                    continue;
                }
                Err(e) => return Err(e),
            };
            let mut conn = Conn { socket: None, line };
            let error = match exchange(&mut conn, request, spec, (early, shared.place)) {
                Ok((mut response, _)) => {
                    response.place = shared.place;
                    return Ok(Over::Answered(Box::new(response)));
                }
                Err(e) => e,
            };
            let unseen = !conn.line.answered();
            let again = match error {
                // The server says that it did nothing with it.
                FetchError::Untouched => true,
                // It may have been dead for a while, or what reads for us has ended.
                FetchError::Io(_) | FetchError::Protocol(Http1Error::Truncated) => {
                    repeatable && unseen && !new
                }
                FetchError::Reader(_) => repeatable && unseen,
                _ => false,
            };
            if !again || tries >= MAX_TRIES {
                return Err(error);
            }
            // One that only had too many at once takes the next.
            if tries > 1 || !matches!(error, FetchError::Untouched) {
                shared.leave();
            }
        }
    }

    /// Where the other end of a connection is; as near as can be if it does not say.
    fn place(&self, conn: &Conn, key: &PartitionKey, spec: &RequestSpec) -> Place {
        let socket = conn.socket.as_ref();
        socket.map_or(Place::Computer, |s| self.place_of(s, key, spec))
    }

    #[cfg_attr(
        not(feature = "testing"),
        expect(
            clippy::unused_self,
            unused_variables,
            reason = "tests stand in for the internet"
        )
    )]
    fn place_of(&self, socket: &TcpStream, key: &PartitionKey, spec: &RequestSpec) -> Place {
        #[cfg(feature = "testing")]
        if spec.connect_to.is_some() || crate::testing_proxy::applies_to(key.origin().host()) {
            return Place::Internet;
        }
        socket
            .peer_addr()
            .map_or(Place::Computer, |a| Place::of(a.ip()))
    }

    fn put_back(&self, key: &PartitionKey, conn: Conn, reusable: bool) {
        if self.keep && reusable {
            self.pool().put(key.clone(), Protocol::Http11, conn);
        }
    }

    fn open(&self, key: &PartitionKey, spec: &RequestSpec) -> Result<Conn, FetchError> {
        match self.open_as(key, spec, false)? {
            Opened::One(conn) => Ok(conn),
            Opened::Many(_) => Err(strange()),
        }
    }

    /// Open a connection; with `many` the server may choose to take many requests at once.
    fn open_as(
        &self,
        key: &PartitionKey,
        spec: &RequestSpec,
        many: bool,
    ) -> Result<Opened, FetchError> {
        let mut opened = self.open_once(key, spec, many);
        // The computer may not have shown all that it trusts (ADR 030).
        if let Err(FetchError::Unknown(chain)) = &opened
            && self.wire.ask(chain)
        {
            spec.cancel.check()?;
            opened = self.open_once(key, spec, many);
        }
        opened.map_err(|e| match e {
            FetchError::Unknown(_) => FetchError::Tls(crate::tls::UNKNOWN.to_string()),
            e => e,
        })
    }

    fn open_once(
        &self,
        key: &PartitionKey,
        spec: &RequestSpec,
        many: bool,
    ) -> Result<Opened, FetchError> {
        let origin = key.origin();
        #[cfg(feature = "testing")]
        let stream = match spec.connect_to {
            Some(addr) => TcpStream::connect(addr).map_err(FetchError::Connect)?,
            None => match crate::testing_proxy::connect(origin.host(), origin.port()) {
                Some(tunnel) => tunnel.map_err(FetchError::Connect)?,
                None => dial::dial(origin.host(), origin.port(), spec)?,
            },
        };
        #[cfg(not(feature = "testing"))]
        let stream = dial::dial(origin.host(), origin.port(), spec)?;
        stream
            .set_read_timeout(Some(LOOK_UP))
            .and_then(|()| stream.set_write_timeout(Some(PATIENCE)))
            // A request is one write; waiting to fill a packet only delays it.
            .and_then(|()| stream.set_nodelay(true))
            .map_err(FetchError::Io)?;
        // Plaintext is reachable only for an `http` origin, which `Origin::new` allows and
        // higher layers restrict.
        let name = origin.is_secure().then(|| origin.host());
        let mut conn = Conn {
            socket: Some(stream),
            line: self.wire.open(name, many)?,
        };
        // The handshake, here rather than with the first request.
        let patience = spec.hurry.unwrap_or(PATIENCE);
        let nothing = &mut |_| Err(strange());
        match conn.tell_for(patience, Tell::Begin, &spec.cancel, nothing)? {
            Turn::Ready => Ok(Opened::One(conn)),
            Turn::Many if many => {
                let Conn { socket, line } = conn;
                let socket = socket.ok_or_else(strange)?;
                let place = self.place_of(&socket, key, spec);
                let line = line.share().ok_or_else(strange)?;
                Ok(Opened::Many(Shared::begin(socket, line, place)?))
            }
            _ => Err(strange()),
        }
    }
}

/// A connection that has just been opened.
enum Opened {
    One(Conn),
    Many(Arc<Shared>),
}

/// What came of asking over a connection for many.
enum Over {
    Answered(Box<Response>),
    /// The server takes one request after another: over this connection, if it was opened to
    /// find that out.
    Alone(Option<Conn>),
}

/// How often a request goes out that no server has looked at.
const MAX_TRIES: usize = 4;

/// The other end of a line said something that makes no sense where it was said.
fn strange() -> FetchError {
    FetchError::Io(std::io::Error::other("the reader is out of step"))
}

fn too_large(what: &'static str) -> FetchError {
    FetchError::Protocol(Http1Error::TooLarge { what })
}

/// Asked of an answer that has begun, at a server that is there: where its body is to go piece
/// by piece, if not only into memory.
pub type Early<'a> = dyn Fn(&ResponseHead, Place) -> Option<Ear> + 'a;

/// Send the request and read the answer. The second part is whether the connection can
/// carry another.
fn exchange(
    conn: &mut Conn,
    request: &[u8],
    spec: &RequestSpec,
    (early, place): (Option<&Early<'_>>, Place),
) -> Result<(Response, bool), FetchError> {
    let cancel = &spec.cancel;
    cancel.check()?;
    let ask = Tell::Ask {
        request,
        bodiless: spec.method == "HEAD",
    };
    let Turn::Head(head) = conn.tell(ask, cancel, &mut |_| Err(strange()))? else {
        return Err(strange());
    };
    match (&spec.talk, head.status) {
        (None, 101) => return Err(strange()),
        (None, _) => {}
        (Some(mouth), _) => {
            let Some(Ear::All(mut ear)) = early.and_then(|e| e(&head, place)) else {
                return Err(strange());
            };
            converse(conn, mouth, cancel, &mut *ear)?;
            let response = Response {
                head,
                body: Vec::new(),
                taken: true,
                place: Place::default(),
            };
            return Ok((response, false));
        }
    }
    let empty = spec.method == "HEAD" || head.framing == Framing::Empty;
    let mut sink = spec
        .take
        .as_ref()
        .filter(|_| !empty)
        .and_then(|take| take.offer(&head));
    let live = early.filter(|_| !empty && sink.is_none());
    let mut patience = PATIENCE;
    let mut also = None;
    match live.and_then(|early| early(&head, place)) {
        Some(Ear::All(to)) => {
            sink = Some(to);
            patience = LONG_PATIENCE;
        }
        Some(Ear::Also(to)) => also = Some(to),
        None => {}
    }
    let decode = match &sink {
        Some(_) => save::is_coded(&head),
        // Nobody reads what comes with these, so it need not make sense.
        None => spec.method != "OPTIONS" && !is_redirect(&head),
    };
    if let Framing::Length(n) = head.framing
        && sink.is_none()
        && !empty
        && n > http1::MAX_BODY_BYTES as u64
    {
        return Err(too_large("content-length"));
    }
    let mut body = Vec::new();
    let mut take = |piece: Vec<u8>| {
        if let Some(sink) = &mut sink {
            return sink.write_all(&piece).map_err(FetchError::Save);
        }
        if body.len().saturating_add(piece.len()) > http1::MAX_BODY_BYTES {
            return Err(too_large("body"));
        }
        // Whoever does not want more of it is not asked again.
        also = also
            .take()
            .and_then(|mut to| to.write_all(&piece).ok().map(|()| to));
        if body.is_empty() {
            body = piece;
        } else {
            body.extend_from_slice(&piece);
        }
        Ok(())
    };
    let Turn::Done { reusable } =
        conn.tell_for(patience, Tell::Body { decode }, cancel, &mut take)?
    else {
        return Err(strange());
    };
    let taken = sink.is_some();
    if let Some(sink) = &mut sink {
        sink.flush().map_err(FetchError::Save)?;
    }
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

/// Both sides say what they like, until the server closes the connection or nobody wants
/// it any more.
fn converse(
    conn: &mut Conn,
    mouth: &Mouth,
    cancel: &Cancel,
    ear: &mut dyn Write,
) -> Result<(), FetchError> {
    let socket = conn.socket.as_ref().ok_or_else(strange)?;
    let socket = socket.try_clone().map_err(FetchError::Io)?;
    socket
        .set_read_timeout(Some(LISTEN))
        .map_err(FetchError::Io)?;
    let mut out = |out| match out {
        Out::Send(bytes) => (&mut &socket).write_all(&bytes).map_err(FetchError::Io),
        Out::Body(bytes) => ear.write_all(&bytes).map_err(FetchError::Save),
    };
    let decode = false;
    let mut turn = conn.line.tell(Tell::Body { decode }, cancel, &mut out)?;
    let mut buffer = vec![0u8; PIECE];
    let mut patience = LONGEST_TALK;
    while turn == Turn::More {
        if let Some((request, last)) = mouth.next() {
            let ask = Tell::Ask {
                request: &request,
                bodiless: false,
            };
            turn = conn.line.tell(ask, cancel, &mut out)?;
            if last {
                patience = GOODBYE;
            }
            continue;
        }
        let what = match read_some(&socket, patience, cancel, &mut buffer, &|| {
            !mouth.is_empty()
        }) {
            Ok(0) => Tell::Ended,
            Ok(read) => Tell::Came(buffer.get(..read).unwrap_or_default()),
            Err(FetchError::Io(_)) if !mouth.is_empty() => continue,
            Err(e) => return Err(e),
        };
        turn = conn.line.tell(what, cancel, &mut out)?;
    }
    Ok(())
}

fn is_redirect(head: &ResponseHead) -> bool {
    matches!(head.status, 301 | 302 | 303 | 307 | 308) && head.header("location").is_some()
}
