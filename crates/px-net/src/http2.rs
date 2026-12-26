//! HTTP/2 (RFC 9113) over bytes that somebody else moves: many requests at once on one
//! connection (ADR 088).
//!
//! A [`Session`] is our end of one such connection. It is given what came and has what is
//! to be sent ([`Session::take_out`]) and what has been read, each thing with the number of
//! the request it is about ([`Session::take_events`]). It touches no socket and knows no
//! time.
//!
//! # What a server can do with it
//!
//! It chooses the bytes, so everything that it can make us hold has a limit: a frame, a
//! block of headers and what that unpacks to ([`crate::hpack`]), and what it may send of a
//! body before somebody has taken it. What it can make us do for nothing is counted
//! ([`MAX_CHORES`]). It may not send what nobody asked for: pushing is switched off.
//!
//! What is wrong with one answer ends that one. What leaves the two sides in doubt about
//! where they are ends the connection, and with it everything on it.
//!
//! # Turns of an answer
//!
//! As in [`crate::talk`]: the head comes first ([`Event::Head`]) and waits to be told what
//! to do with the body ([`Session::body`]). What has been taken of one is said
//! ([`Session::took`]), and only then may the server send as much again.

use std::collections::{BTreeMap, HashMap, VecDeque};

use crate::coding::Undo;
use crate::fetch::FetchError;
use crate::hpack::{Bad, Decoder, Encoder};
use crate::http1::{self, Framing, Header, Http1Error, ResponseHead};

/// The number of a request, chosen by whoever asks.
pub type Who = u32;

/// What a client says first.
const PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";

/// Longest frame that is read: as long as one may be when nobody has said otherwise.
const MAX_FRAME: usize = 16 * 1024;
/// Longest block of headers, as it is sent, and what it may unpack to.
const MAX_BLOCK: usize = 256 * 1024;
/// How much of one body may be on its way or waiting.
pub const ROOM: i64 = 2 * 1024 * 1024;
/// The same of all of them. Each is held to its own, so this only has to be enough.
const LINE_ROOM: i64 = 64 * 1024 * 1024;
/// What there is of either before anything is said.
const USUAL_ROOM: i64 = 65_535;
/// The largest there may be.
const MOST_ROOM: i64 = (1 << 31) - 1;
/// How many requests go at once, whatever the server takes.
const MAX_AT_ONCE: usize = 100;
/// The most frames in a row that bring nothing of an answer.
const MAX_CHORES: u32 = 10_000;
/// The most interim (1xx) answers before a real one.
const MAX_INTERIM: u8 = 8;

const DATA: u8 = 0;
const HEADERS: u8 = 1;
const PRIORITY: u8 = 2;
const RST_STREAM: u8 = 3;
const SETTINGS: u8 = 4;
const PUSH_PROMISE: u8 = 5;
const PING: u8 = 6;
const GOAWAY: u8 = 7;
const WINDOW_UPDATE: u8 = 8;
const CONTINUATION: u8 = 9;

const END_STREAM: u8 = 0x1;
const ACK: u8 = 0x1;
const END_HEADERS: u8 = 0x4;
const PADDED: u8 = 0x8;
const HAS_PRIORITY: u8 = 0x20;

/// Why something is ended, for the other side (section 7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
enum Code {
    None = 0,
    Protocol = 1,
    FlowControl = 3,
    FrameSize = 6,
    Refused = 7,
    Cancel = 8,
    Compression = 9,
    Calm = 11,
}

/// What has been read.
#[derive(Debug)]
pub enum Event {
    /// The head of an answer. [`Session::body`] is waited for.
    Head(ResponseHead),
    /// The next of a body.
    Body(Vec<u8>),
    /// The answer is whole, and its number is of no more use.
    Done,
    /// There will be no answer, or no more of it. The second part is whether any came.
    Failed(FetchError, bool),
}

/// What ends the connection.
struct Broken(Code, FetchError);

fn malformed() -> FetchError {
    FetchError::Protocol(Http1Error::BadHeader)
}

fn too_large(what: &'static str) -> FetchError {
    FetchError::Protocol(Http1Error::TooLarge { what })
}

fn cut() -> FetchError {
    FetchError::Protocol(Http1Error::Truncated)
}

impl Broken {
    fn protocol() -> Broken {
        Broken(Code::Protocol, malformed())
    }
}

/// A request, taken apart.
#[derive(Debug, Default)]
struct Request {
    method: String,
    path: String,
    host: String,
    headers: Vec<(String, Vec<u8>)>,
    body: Vec<u8>,
}

impl Request {
    /// One that was written for HTTP/1.1, by us.
    fn of(bytes: &[u8]) -> Option<Request> {
        let end = bytes.windows(4).position(|w| w == b"\r\n\r\n")?;
        // A line ends as we end it, and nothing that we write has a break of its own.
        let mut lines = bytes.get(..end)?.split(|b| *b == b'\n');
        let mut first = std::str::from_utf8(lines.next()?)
            .ok()?
            .trim_end()
            .split(' ');
        let mut out = Request {
            method: first.next()?.to_owned(),
            path: first.next()?.to_owned(),
            body: bytes.get(end + 4..)?.to_vec(),
            ..Request::default()
        };
        for line in lines {
            let colon = line.iter().position(|b| *b == b':')?;
            let name = std::str::from_utf8(line.get(..colon)?).ok()?;
            let value = line.get(colon + 1..)?.trim_ascii();
            let name = name.to_ascii_lowercase();
            match name.as_str() {
                "host" => out.host = std::str::from_utf8(value).ok()?.to_owned(),
                // How the connection is used is not said here.
                "connection" | "keep-alive" | "transfer-encoding" | "upgrade" => {}
                _ => out.headers.push((name, value.to_vec())),
            }
        }
        Some(out)
    }

    fn fields(&self) -> impl Iterator<Item = (&str, &[u8])> {
        let own = [
            (":method", self.method.as_str()),
            (":scheme", "https"),
            (":authority", self.host.as_str()),
            (":path", self.path.as_str()),
        ];
        let rest = self.headers.iter().map(|(n, v)| (n.as_str(), &v[..]));
        own.into_iter().map(|(n, v)| (n, v.as_bytes())).chain(rest)
    }
}

/// How far an answer is.
#[derive(Debug)]
enum At {
    /// Nothing has come, but for this many interim ones.
    Asked(u8),
    /// The head is out, and what is to be done with the body has not been said.
    Head,
    /// The body goes on, with what undoes its codings if they are to be undone.
    Body(Option<Undo>),
}

#[derive(Debug)]
struct Stream {
    who: Who,
    bodiless: bool,
    at: At,
    codings: Vec<String>,
    /// How long the body is to be, if that was said, and how long it has been.
    length: Option<u64>,
    got: u64,
    /// What came before anyone wanted it.
    early: Vec<u8>,
    /// The server is done.
    ended: bool,
    /// How much the server may still send, and how much of what it did was taken since we
    /// last said so.
    room: i64,
    taken: i64,
    /// What is still to be sent, and how much of it the server takes now.
    upload: VecDeque<u8>,
    may_send: i64,
}

/// A block of headers that goes on in the next frame.
#[derive(Debug)]
struct Block {
    id: u32,
    last: bool,
    bytes: Vec<u8>,
}

/// See the module documentation.
#[derive(Debug)]
pub struct Session {
    raw: Vec<u8>,
    out: Vec<u8>,
    events: Vec<(Who, Event)>,
    decoder: Decoder,
    encoder: Encoder,
    streams: BTreeMap<u32, Stream>,
    ids: HashMap<Who, u32>,
    /// Those that the server does not take yet.
    waiting: VecDeque<(Who, Request, bool)>,
    next: u32,
    block: Option<Block>,
    /// The first thing that a server says has been said.
    greeted: bool,
    leaving: bool,
    chores: u32,
    room: i64,
    may_send: i64,
    their_room: i64,
    their_frame: usize,
    their_most: usize,
}

impl Default for Session {
    fn default() -> Self {
        Session::new()
    }
}

/// The first four bytes as a number.
fn word(bytes: &[u8]) -> Option<u32> {
    bytes.first_chunk::<4>().map(|b| u32::from_be_bytes(*b))
}

impl Session {
    /// One that has said hello.
    #[must_use]
    pub fn new() -> Session {
        let mut s = Session {
            raw: Vec::new(),
            out: PREFACE.to_vec(),
            events: Vec::new(),
            decoder: Decoder::default(),
            encoder: Encoder::default(),
            streams: BTreeMap::new(),
            ids: HashMap::new(),
            waiting: VecDeque::new(),
            next: 1,
            block: None,
            greeted: false,
            leaving: false,
            chores: 0,
            room: USUAL_ROOM,
            may_send: USUAL_ROOM,
            their_room: USUAL_ROOM,
            their_frame: MAX_FRAME,
            their_most: MAX_AT_ONCE,
        };
        let mut ours = Vec::new();
        for (what, value) in [(2u16, 0u32), (4, ROOM as u32), (6, MAX_BLOCK as u32)] {
            ours.extend_from_slice(&what.to_be_bytes());
            ours.extend_from_slice(&value.to_be_bytes());
        }
        s.frame(SETTINGS, 0, 0, &ours);
        s.give_room();
        s
    }

    /// What is to be sent now.
    pub fn take_out(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.out)
    }

    /// What has been read, in order.
    pub fn take_events(&mut self) -> Vec<(Who, Event)> {
        std::mem::take(&mut self.events)
    }

    /// Whether the server takes no more requests on it.
    #[must_use]
    pub fn is_leaving(&self) -> bool {
        self.leaving
    }

    // -- what we say ----------------------------------------------------------------

    fn frame(&mut self, kind: u8, flags: u8, id: u32, payload: &[u8]) {
        let len = u32::try_from(payload.len())
            .unwrap_or(u32::MAX)
            .to_be_bytes();
        self.out.extend_from_slice(len.get(1..).unwrap_or_default());
        self.out.extend_from_slice(&[kind, flags]);
        self.out.extend_from_slice(&id.to_be_bytes());
        self.out.extend_from_slice(payload);
    }

    fn reset(&mut self, id: u32, code: Code) {
        self.frame(RST_STREAM, 0, id, &(code as u32).to_be_bytes());
    }

    /// The connection as a whole may always send more: each answer is held to its own.
    fn give_room(&mut self) {
        if self.room < LINE_ROOM / 2 {
            let more = LINE_ROOM - self.room;
            self.room = LINE_ROOM;
            self.frame(WINDOW_UPDATE, 0, 0, &(more as u32).to_be_bytes());
        }
    }

    /// Send `request`, written as it would be for HTTP/1.1, as soon as the server takes it.
    /// `bodiless` is one whose answer has the headers of a body that it does not have.
    pub fn ask(&mut self, who: Who, request: &[u8], bodiless: bool) {
        let Some(request) = Request::of(request) else {
            let bad = FetchError::BadRequest("it cannot be taken apart");
            self.events.push((who, Event::Failed(bad, false)));
            return;
        };
        if self.leaving {
            let not = Event::Failed(FetchError::Untouched, false);
            self.events.push((who, not));
            return;
        }
        self.waiting.push_back((who, request, bodiless));
        self.begin();
    }

    /// Send what waits, as far as the server takes it.
    fn begin(&mut self) {
        while self.streams.len() < self.their_most.min(MAX_AT_ONCE)
            && !self.leaving
            && let Some((who, request, bodiless)) = self.waiting.pop_front()
        {
            let id = self.next;
            // The numbers run out after a thousand million of them.
            match id.checked_add(2).filter(|n| *n < 1 << 31) {
                Some(n) => self.next = n,
                None => self.leaving = true,
            }
            let block = self.encoder.write(request.fields());
            let mut rest = block.as_slice();
            let mut kind = HEADERS;
            loop {
                let (now, after) = rest.split_at(rest.len().min(self.their_frame));
                let mut flags = if after.is_empty() { END_HEADERS } else { 0 };
                if kind == HEADERS && request.body.is_empty() {
                    flags |= END_STREAM;
                }
                self.frame(kind, flags, id, now);
                if after.is_empty() {
                    break;
                }
                (rest, kind) = (after, CONTINUATION);
            }
            self.ids.insert(who, id);
            self.streams.insert(
                id,
                Stream {
                    who,
                    bodiless,
                    at: At::Asked(0),
                    codings: Vec::new(),
                    length: None,
                    got: 0,
                    early: Vec::new(),
                    ended: false,
                    room: ROOM,
                    taken: 0,
                    upload: request.body.into(),
                    may_send: self.their_room,
                },
            );
            self.upload(id);
        }
    }

    /// Send of a body what the server takes.
    fn upload(&mut self, id: u32) {
        while let Some(s) = self.streams.get_mut(&id) {
            let room = s.may_send.min(self.may_send);
            let now = usize::try_from(room).unwrap_or(0).min(self.their_frame);
            let now = now.min(s.upload.len());
            if now == 0 {
                return;
            }
            let piece: Vec<u8> = s.upload.drain(..now).collect();
            s.may_send -= now as i64;
            self.may_send -= now as i64;
            let last = s.upload.is_empty();
            self.frame(DATA, if last { END_STREAM } else { 0 }, id, &piece);
        }
    }

    /// Go on with the body of an answer, and undo its codings if `decode`.
    pub fn body(&mut self, who: Who, decode: bool) {
        let Some(id) = self.ids.get(&who).copied() else {
            return;
        };
        let Some(s) = self
            .streams
            .get_mut(&id)
            .filter(|s| matches!(s.at, At::Head))
        else {
            return;
        };
        let codings = s.codings.iter().map(String::as_str);
        let undo = decode.then(|| Undo::of(codings, http1::MAX_BODY_BYTES));
        s.at = At::Body(undo.flatten());
        let early = std::mem::take(&mut s.early);
        self.piece(id, early);
        self.finish(id);
    }

    /// This much of a body has been taken.
    pub fn took(&mut self, who: Who, bytes: usize) {
        if let Some(id) = self.ids.get(&who).copied() {
            self.took_of(id, bytes);
        }
    }

    fn took_of(&mut self, id: u32, bytes: usize) {
        let Some(s) = self.streams.get_mut(&id) else {
            return;
        };
        // Whoever says that it took more than came gains nothing by it.
        let bytes = i64::try_from(bytes).unwrap_or(ROOM);
        s.taken = (s.taken + bytes).min(ROOM - s.room);
        if s.taken >= ROOM / 4 && !s.ended {
            let more = std::mem::take(&mut s.taken);
            s.room += more;
            self.frame(WINDOW_UPDATE, 0, id, &(more as u32).to_be_bytes());
        }
    }

    /// Nobody wants this answer any more.
    pub fn close(&mut self, who: Who) {
        self.waiting.retain(|(w, ..)| *w != who);
        if let Some(id) = self.ids.get(&who).copied() {
            self.drop_stream(id, Code::Cancel);
        }
    }

    /// Forget a stream, and tell the server if it does not know.
    fn drop_stream(&mut self, id: u32, code: Code) {
        if let Some(s) = self.streams.remove(&id) {
            self.ids.remove(&s.who);
            if !s.ended || !s.upload.is_empty() {
                self.reset(id, code);
            }
        }
        self.begin();
    }

    fn fail(&mut self, id: u32, error: FetchError, code: Code) {
        if let Some(s) = self.streams.get(&id) {
            let answered = !matches!(s.at, At::Asked(0));
            self.events.push((s.who, Event::Failed(error, answered)));
        }
        self.drop_stream(id, code);
    }

    // -- what they say --------------------------------------------------------------

    /// This came. After an error the connection is over, and everybody on it has been told.
    pub fn came(&mut self, bytes: &[u8]) -> Result<(), FetchError> {
        self.raw.extend_from_slice(bytes);
        let mut at = 0;
        let result = loop {
            let rest = self.raw.get(at..).unwrap_or_default();
            let Some((head, rest)) = rest.split_first_chunk::<9>() else {
                break Ok(());
            };
            let [a, b, c, kind, flags, id @ ..] = *head;
            let len = u32::from_be_bytes([0, a, b, c]) as usize;
            if len > MAX_FRAME {
                break Err(Broken(Code::FrameSize, too_large("frame")));
            }
            let Some(payload) = rest.get(..len).map(<[u8]>::to_vec) else {
                break Ok(());
            };
            at += 9 + len;
            let id = u32::from_be_bytes(id) & 0x7fff_ffff;
            if let Err(broken) = self.heard(kind, flags, id, &payload) {
                break Err(broken);
            }
        };
        self.raw.drain(..at);
        result.map_err(|Broken(code, error)| {
            let mut why = Vec::from(0u32.to_be_bytes());
            why.extend_from_slice(&(code as u32).to_be_bytes());
            self.frame(GOAWAY, 0, 0, &why);
            self.over(&error);
            error
        })
    }

    /// Nothing more will come.
    pub fn end(&mut self) {
        self.over(&cut());
    }

    fn over(&mut self, why: &FetchError) {
        self.leaving = true;
        for (_, s) in std::mem::take(&mut self.streams) {
            let answered = !matches!(s.at, At::Asked(0));
            let why = match why {
                FetchError::Protocol(e) if answered => FetchError::Protocol(e.clone()),
                _ => cut(),
            };
            self.events.push((s.who, Event::Failed(why, answered)));
        }
        self.ids.clear();
        self.refuse_waiting();
    }

    fn refuse_waiting(&mut self) {
        for (who, ..) in std::mem::take(&mut self.waiting) {
            let not = Event::Failed(FetchError::Untouched, false);
            self.events.push((who, not));
        }
    }

    fn heard(&mut self, kind: u8, flags: u8, id: u32, payload: &[u8]) -> Result<(), Broken> {
        if !self.greeted {
            if kind != SETTINGS || flags & ACK != 0 {
                return Err(Broken::protocol());
            }
            self.greeted = true;
        }
        // Nothing comes between the parts of a block.
        if self.block.is_some() != (kind == CONTINUATION) {
            return Err(Broken::protocol());
        }
        self.chores += 1;
        if self.chores > MAX_CHORES {
            return Err(Broken(Code::Calm, malformed()));
        }
        // Only what we asked for has a number that we know.
        let about_one = matches!(
            kind,
            DATA | HEADERS | PRIORITY | RST_STREAM | CONTINUATION | PUSH_PROMISE
        );
        let about_all = matches!(kind, SETTINGS | PING | GOAWAY);
        if about_one && id == 0
            || about_all && id != 0
            || matches!(kind, DATA | HEADERS | RST_STREAM | WINDOW_UPDATE)
                && id != 0
                && (id.is_multiple_of(2) || id >= self.next)
        {
            return Err(Broken::protocol());
        }
        match kind {
            DATA => self.data(flags, id, payload),
            HEADERS => {
                let mut bytes = unpadded(flags, payload)?;
                if flags & HAS_PRIORITY != 0 {
                    bytes = bytes.get(5..).ok_or_else(Broken::protocol)?;
                }
                self.block(id, flags & END_STREAM != 0, bytes, flags & END_HEADERS != 0)
            }
            CONTINUATION => {
                let block = self.block.take().filter(|b| b.id == id);
                let mut block = block.ok_or_else(Broken::protocol)?;
                if block.bytes.len() + payload.len() > MAX_BLOCK {
                    return Err(Broken(Code::Calm, too_large("header block")));
                }
                block.bytes.extend_from_slice(payload);
                self.block(id, block.last, &block.bytes, flags & END_HEADERS != 0)
            }
            RST_STREAM => {
                let code = word(payload).filter(|_| payload.len() == 4);
                let code = code.ok_or(Broken(Code::FrameSize, malformed()))?;
                let why = if code == Code::Refused as u32 {
                    FetchError::Untouched
                } else {
                    cut()
                };
                if let Some(s) = self.streams.get_mut(&id) {
                    // It has ended it, and is not to be told.
                    s.upload.clear();
                    // One that has said all and only does not want the rest of ours is done.
                    if s.ended && code == Code::None as u32 {
                        return Ok(());
                    }
                    s.ended = true;
                    self.fail(id, why, Code::Cancel);
                }
                Ok(())
            }
            SETTINGS => self.settings(flags, payload),
            PUSH_PROMISE => Err(Broken::protocol()),
            PING => {
                if payload.len() != 8 {
                    return Err(Broken(Code::FrameSize, malformed()));
                }
                if flags & ACK == 0 {
                    self.frame(PING, ACK, 0, payload);
                }
                Ok(())
            }
            GOAWAY => {
                let last = word(payload).ok_or(Broken(Code::FrameSize, malformed()))?;
                self.leaving = true;
                let last = last & 0x7fff_ffff;
                let after: Vec<u32> = self.streams.keys().copied().filter(|i| *i > last).collect();
                for id in after {
                    if let Some(s) = self.streams.get_mut(&id) {
                        s.ended = true;
                        s.upload.clear();
                    }
                    self.fail(id, FetchError::Untouched, Code::Cancel);
                }
                self.refuse_waiting();
                Ok(())
            }
            WINDOW_UPDATE => self.more_room(id, payload),
            // What we do not know we are to leave alone. A priority is only a wish.
            _ => Ok(()),
        }
    }

    fn settings(&mut self, flags: u8, payload: &[u8]) -> Result<(), Broken> {
        let all = payload.as_chunks::<6>();
        if !all.1.is_empty() || flags & ACK != 0 && !payload.is_empty() {
            return Err(Broken(Code::FrameSize, malformed()));
        }
        if flags & ACK != 0 {
            return Ok(());
        }
        for [a, b, rest @ ..] in all.0 {
            let value = u32::from_be_bytes(*rest);
            match u16::from_be_bytes([*a, *b]) {
                1 => self.encoder.resize(value as usize),
                3 => self.their_most = value as usize,
                4 => {
                    let room = i64::from(value);
                    if room > MOST_ROOM {
                        return Err(Broken(Code::FlowControl, malformed()));
                    }
                    let more = room - self.their_room;
                    self.their_room = room;
                    for s in self.streams.values_mut() {
                        s.may_send += more;
                        if s.may_send > MOST_ROOM {
                            return Err(Broken(Code::FlowControl, malformed()));
                        }
                    }
                }
                5 => {
                    let most = value as usize;
                    if !(MAX_FRAME..1 << 24).contains(&most) {
                        return Err(Broken::protocol());
                    }
                    // It may be larger, and longer frames would only hold others up.
                }
                _ => {}
            }
        }
        self.frame(SETTINGS, ACK, 0, &[]);
        self.upload_all();
        self.begin();
        Ok(())
    }

    fn upload_all(&mut self) {
        let ids = self.streams.iter().filter(|(_, s)| !s.upload.is_empty());
        for id in ids.map(|(id, _)| *id).collect::<Vec<_>>() {
            self.upload(id);
        }
    }

    fn more_room(&mut self, id: u32, payload: &[u8]) -> Result<(), Broken> {
        let more = word(payload).filter(|_| payload.len() == 4);
        let more = more.ok_or(Broken(Code::FrameSize, malformed()))? & 0x7fff_ffff;
        let more = i64::from(more);
        if id == 0 {
            self.may_send += more;
            if more == 0 || self.may_send > MOST_ROOM {
                return Err(Broken(Code::FlowControl, malformed()));
            }
            self.upload_all();
        } else if let Some(s) = self.streams.get_mut(&id) {
            s.may_send += more;
            if more == 0 || s.may_send > MOST_ROOM {
                self.fail(id, malformed(), Code::FlowControl);
            } else {
                self.upload(id);
            }
        }
        Ok(())
    }

    fn data(&mut self, flags: u8, id: u32, payload: &[u8]) -> Result<(), Broken> {
        let whole = payload.len() as i64;
        self.room -= whole;
        if self.room < 0 {
            return Err(Broken(Code::FlowControl, malformed()));
        }
        self.give_room();
        let piece = unpadded(flags, payload)?;
        let Some(s) = self.streams.get_mut(&id) else {
            // It may not have heard yet that nobody wants it.
            return Ok(());
        };
        if !piece.is_empty() {
            self.chores = 0;
        }
        s.room -= whole;
        if s.room < 0 {
            return Err(Broken(Code::FlowControl, malformed()));
        }
        s.got += piece.len() as u64;
        let wrong = s.ended
            || matches!(s.at, At::Asked(_))
            || s.length.is_some_and(|l| s.got > l)
            || s.bodiless && !piece.is_empty();
        if wrong {
            self.fail(id, malformed(), Code::Protocol);
            return Ok(());
        }
        // What was only there to fill the frame needs no taking.
        let filler = payload.len() - piece.len();
        s.ended = flags & END_STREAM != 0;
        if matches!(s.at, At::Head) {
            s.early.extend_from_slice(piece);
        } else {
            let piece = piece.to_vec();
            self.piece(id, piece);
        }
        self.took_of(id, filler);
        self.finish(id);
        Ok(())
    }

    /// Hand a piece of a body over, or what it comes to.
    fn piece(&mut self, id: u32, piece: Vec<u8>) {
        let Some(s) = self.streams.get_mut(&id).filter(|_| !piece.is_empty()) else {
            return;
        };
        let At::Body(undo) = &mut s.at else { return };
        let Some(undo) = undo else {
            self.events.push((s.who, Event::Body(piece)));
            return;
        };
        match undo.feed(&piece) {
            Ok(body) if body.is_empty() => {}
            Ok(body) => self.events.push((s.who, Event::Body(body))),
            Err(e) => {
                self.fail(id, FetchError::Encoding(e), Code::Cancel);
                return;
            }
        }
        // Whoever has it takes another number of bytes than came.
        self.took_of(id, piece.len());
    }

    /// An answer that has ended and that somebody has a place for is done.
    fn finish(&mut self, id: u32) {
        let Some(s) = self.streams.get_mut(&id).filter(|s| s.ended) else {
            return;
        };
        if s.length.is_some_and(|l| l != s.got) {
            self.fail(id, cut(), Code::Protocol);
            return;
        }
        let At::Body(undo) = &mut s.at else { return };
        if let Some(mut undo) = undo.take() {
            match undo.end() {
                Ok(body) if body.is_empty() => {}
                Ok(body) => self.events.push((s.who, Event::Body(body))),
                Err(e) => {
                    self.fail(id, FetchError::Encoding(e), Code::Cancel);
                    return;
                }
            }
        }
        self.events.push((s.who, Event::Done));
        self.drop_stream(id, Code::Cancel);
    }

    /// A part of a block of headers, and all of it with the last.
    fn block(&mut self, id: u32, last: bool, bytes: &[u8], whole: bool) -> Result<(), Broken> {
        if !whole {
            let bytes = bytes.to_vec();
            self.block = Some(Block { id, last, bytes });
            return Ok(());
        }
        // Also one that nobody wants any more: what comes after it may lean on it.
        let read = self.decoder.read(bytes, MAX_BLOCK);
        let fields = read.map_err(|bad| {
            let why = match bad {
                Bad::Malformed => malformed(),
                Bad::TooLarge => too_large("header block"),
            };
            Broken(Code::Compression, why)
        })?;
        let Some(s) = self.streams.get_mut(&id) else {
            return Ok(());
        };
        self.chores = 0;
        let At::Asked(interim) = &mut s.at else {
            // What comes after a body says nothing that anybody here asks for.
            if !last || s.ended {
                self.fail(id, malformed(), Code::Protocol);
                return Ok(());
            }
            s.ended = true;
            self.finish(id);
            return Ok(());
        };
        let mut head = match head_of(fields) {
            Ok(head) => head,
            Err(why) => {
                self.fail(id, why, Code::Protocol);
                return Ok(());
            }
        };
        if (100..200).contains(&head.status) {
            *interim += 1;
            // There is no other protocol to go over to.
            if last || head.status == 101 || *interim > MAX_INTERIM {
                self.fail(id, malformed(), Code::Protocol);
            }
            return Ok(());
        }
        if s.bodiless {
            head.framing = Framing::Empty;
        }
        s.length = match head.framing {
            Framing::Length(n) => Some(n),
            Framing::Empty => Some(0),
            _ => None,
        };
        s.codings = head.codings().map(str::to_owned).collect();
        s.ended = last;
        s.at = At::Head;
        self.events.push((s.who, Event::Head(head)));
        Ok(())
    }
}

/// What is in a frame without what fills it up.
fn unpadded(flags: u8, payload: &[u8]) -> Result<&[u8], Broken> {
    if flags & PADDED == 0 {
        return Ok(payload);
    }
    let (fill, rest) = payload.split_first().ok_or_else(Broken::protocol)?;
    let len = rest.len().checked_sub(usize::from(*fill));
    len.and_then(|l| rest.get(..l)).ok_or_else(Broken::protocol)
}

/// The head of an answer. What the reader of HTTP/1.1 promises of one holds for it too.
fn head_of(fields: Vec<(String, String)>) -> Result<ResponseHead, FetchError> {
    let mut status = None;
    let mut headers = Vec::new();
    for (name, value) in fields {
        if name == ":status" {
            let digits = value.len() == 3 && value.bytes().all(|b| b.is_ascii_digit());
            let known = value.parse::<u16>().ok().filter(|s| digits && *s >= 100);
            if status.is_some() || !headers.is_empty() {
                return Err(malformed());
            }
            status = Some(known.ok_or_else(malformed)?);
            continue;
        }
        let named = !name.is_empty()
            && name
                .bytes()
                .all(|b| http1::is_token_byte(b) && !b.is_ascii_uppercase());
        // What there is of these is how one header is put into another (RFC 9113, 8.2.1).
        let split = value.bytes().any(|b| matches!(b, b'\0' | b'\r' | b'\n'));
        if !named || split {
            return Err(malformed());
        }
        // How the connection is used is not said here, but some say it. It counts for
        // nothing.
        if matches!(
            name.as_str(),
            "connection" | "keep-alive" | "proxy-connection" | "transfer-encoding" | "upgrade"
        ) {
            continue;
        }
        if name.len() > http1::MAX_HEADER_LINE || value.len() > http1::MAX_HEADER_LINE {
            return Err(too_large("header line"));
        }
        if headers.len() >= http1::MAX_HEADERS {
            return Err(too_large("header count"));
        }
        let value = value.trim().to_owned();
        headers.push(Header { name, value });
    }
    let status = status.ok_or_else(malformed)?;
    let framing = match http1::determine_framing(status, &headers) {
        // Where it ends is said by the frames.
        Ok(Framing::UntilClose) => Framing::Chunked,
        other => other.map_err(FetchError::Protocol)?,
    };
    Ok(ResponseHead {
        status,
        headers,
        framing,
        persistent: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(kind: u8, flags: u8, id: u32, payload: &[u8]) -> Vec<u8> {
        let mut s = Session::new();
        s.out.clear();
        s.frame(kind, flags, id, payload);
        s.out
    }

    /// The frames of what was sent: kind, flags, number, and what is in them.
    fn frames(mut out: &[u8]) -> Vec<(u8, u8, u32, Vec<u8>)> {
        out = out.strip_prefix(PREFACE).unwrap_or(out);
        let mut all = Vec::new();
        while !out.is_empty() {
            let len = word(&[0, out[0], out[1], out[2]]).unwrap() as usize;
            let id = word(&out[5..]).unwrap();
            all.push((out[3], out[4], id, out[9..9 + len].to_vec()));
            out = &out[9 + len..];
        }
        all
    }

    /// The kinds of frames that are sent, and the numbers they are about.
    fn sent(s: &mut Session) -> Vec<(u8, u32)> {
        let all = frames(&s.take_out());
        all.into_iter().map(|(kind, _, id, _)| (kind, id)).collect()
    }

    /// A server, as far as it takes one to say something.
    #[derive(Default)]
    struct Server(Encoder);

    impl Server {
        fn head(&mut self, id: u32, last: bool, fields: &[(&str, &str)]) -> Vec<u8> {
            let block = self.0.write(fields.iter().copied());
            frame(HEADERS, END_HEADERS | u8::from(last), id, &block)
        }
    }

    const GET: &[u8] = b"GET /a?b HTTP/1.1\r\nHost: a.example\r\nCookie: c=d\r\nX-One: 1\r\n\r\n";

    /// One that has been greeted, with this many requests out.
    fn session(asked: u32) -> Session {
        let mut s = Session::new();
        s.came(&frame(SETTINGS, 0, 0, &[])).unwrap();
        for who in 0..asked {
            s.ask(100 + who, GET, false);
        }
        s.take_out();
        s
    }

    /// What was read, in words.
    fn said(s: &mut Session) -> Vec<String> {
        let words = |(who, e)| match e {
            Event::Head(h) => format!("{who} {}", h.status),
            Event::Body(b) => format!("{who} {}", String::from_utf8_lossy(&b)),
            Event::Done => format!("{who} done"),
            Event::Failed(FetchError::Untouched, _) => format!("{who} untouched"),
            Event::Failed(_, answered) => format!("{who} failed {answered}"),
        };
        s.take_events().into_iter().map(words).collect()
    }

    #[test]
    fn it_says_hello_and_asks() {
        let mut s = Session::new();
        s.ask(7, GET, false);
        let post = b"POST /p HTTP/1.1\r\nHost: a.example\r\nContent-Length: 3\r\n\r\nabc";
        s.ask(8, post, false);
        let out = s.take_out();
        assert!(out.starts_with(PREFACE));
        let all = frames(&out);
        let kinds: Vec<_> = all.iter().map(|(k, f, id, _)| (*k, *f, *id)).collect();
        assert_eq!(
            kinds,
            [
                (SETTINGS, 0, 0),
                (WINDOW_UPDATE, 0, 0),
                (HEADERS, END_HEADERS | END_STREAM, 1),
                (HEADERS, END_HEADERS, 3),
                (DATA, END_STREAM, 3)
            ]
        );
        let mut d = Decoder::default();
        let fields = d.read(&all[2].3, 1 << 16).unwrap();
        let fields: Vec<_> = fields.iter().map(|(n, v)| format!("{n}={v}")).collect();
        assert_eq!(
            fields,
            [
                ":method=GET",
                ":scheme=https",
                ":authority=a.example",
                ":path=/a?b",
                "cookie=c=d",
                "x-one=1"
            ]
        );
        assert_eq!(all[4].3, b"abc");
    }

    #[test]
    fn answers_come_all_at_once() {
        let (mut s, mut them) = (session(3), Server::default());
        let mut bytes = them.head(5, false, &[(":status", "200"), ("content-length", "6")]);
        bytes.extend(them.head(1, true, &[(":status", "404")]));
        bytes.extend(frame(DATA, 0, 5, b"one"));
        bytes.extend(them.head(3, false, &[(":status", "103"), ("link", "x")]));
        // However it is cut.
        for b in bytes.chunks(1) {
            s.came(b).unwrap();
        }
        assert_eq!(said(&mut s), ["102 200", "100 404"]);
        s.body(100, true);
        s.body(102, true);
        s.came(&frame(DATA, END_STREAM, 5, b"two")).unwrap();
        assert_eq!(said(&mut s), ["100 done", "102 one", "102 two", "102 done"]);
        // Filled up, with a priority, and in two frames; and something after the body.
        let block = them.0.write([(":status", "200"), ("a", "b")].into_iter());
        let mut head = vec![2, 0, 0, 0, 0, 9];
        head.extend_from_slice(&block[..1]);
        head.extend([0, 0]);
        s.came(&frame(HEADERS, PADDED | HAS_PRIORITY, 3, &head))
            .unwrap();
        s.came(&frame(CONTINUATION, END_HEADERS, 3, &block[1..]))
            .unwrap();
        s.came(&frame(DATA, PADDED, 3, &[1, b'x', 0])).unwrap();
        s.came(&them.head(3, true, &[("checksum", "1")])).unwrap();
        s.body(101, false);
        assert_eq!(said(&mut s), ["101 200", "101 x", "101 done"]);
        assert!(s.streams.is_empty() && s.ids.is_empty());
        assert_eq!(sent(&mut s), []);
        s.came(&frame(PING, 0, 0, b"12345678")).unwrap();
        assert_eq!(
            frames(&s.take_out())[0],
            (PING, ACK, 0, b"12345678".to_vec())
        );
    }

    #[test]
    fn a_body_is_unpacked_when_it_is_whole() {
        let (mut s, mut them) = (session(2), Server::default());
        // "hi", stored.
        let zipped = b"\x78\x01\x01\x02\x00\xfd\xffhi\x01\x3b\x00\xd2";
        let head = [(":status", "200"), ("content-encoding", "deflate")];
        for id in [1, 3] {
            s.came(&them.head(id, false, &head)).unwrap();
            s.came(&frame(DATA, 0, id, &zipped[..5])).unwrap();
        }
        s.body(100, true);
        s.body(101, false);
        assert_eq!(said(&mut s).len(), 3, "two heads and what is as it came");
        s.came(&frame(DATA, END_STREAM, 1, &zipped[5..])).unwrap();
        assert_eq!(said(&mut s), ["100 hi", "100 done"]);
    }

    #[test]
    fn only_as_much_as_somebody_takes() {
        let (mut s, mut them) = (session(1), Server::default());
        s.came(&them.head(1, false, &[(":status", "200")])).unwrap();
        let piece = frame(DATA, 0, 1, &[0; MAX_FRAME]);
        for _ in 0..ROOM as usize / MAX_FRAME {
            s.came(&piece).unwrap();
        }
        assert_eq!(sent(&mut s), [], "nobody has taken anything");
        s.body(100, false);
        let came: usize = s
            .take_events()
            .iter()
            .map(|(_, e)| if let Event::Body(b) = e { b.len() } else { 0 })
            .sum();
        assert_eq!(came, ROOM as usize);
        s.took(100, came / 2);
        assert_eq!(sent(&mut s), [(WINDOW_UPDATE, 1)]);
        s.took(100, came * 9);
        for _ in 0..ROOM as usize / MAX_FRAME {
            s.came(&piece).unwrap();
        }
        // One more than there is room for, and the connection is over.
        assert!(s.came(&piece).is_err());
        assert_eq!(said(&mut s).last().unwrap(), "100 failed true");
        assert_eq!(sent(&mut s).last().unwrap().0, GOAWAY);
        assert!(s.is_leaving());
    }

    #[test]
    fn a_long_upload_goes_as_far_as_the_server_takes_it() {
        let mut s = session(0);
        let mut post = b"POST / HTTP/1.1\r\nHost: a\r\n\r\n".to_vec();
        post.resize(post.len() + 100_000, 7);
        s.ask(1, &post, false);
        let lens = |s: &mut Session| -> usize {
            let all = frames(&s.take_out());
            all.iter().filter(|f| f.0 == DATA).map(|f| f.3.len()).sum()
        };
        assert_eq!(lens(&mut s), 65_535);
        s.came(&frame(WINDOW_UPDATE, 0, 0, &100_000u32.to_be_bytes()))
            .unwrap();
        assert_eq!(lens(&mut s), 0, "this one may not send more");
        s.came(&frame(WINDOW_UPDATE, 0, 1, &1_000u32.to_be_bytes()))
            .unwrap();
        assert_eq!(lens(&mut s), 1_000);
        // More room for all that are there.
        s.came(&frame(SETTINGS, 0, 0, &[0, 4, 0, 1, 0xff, 0xff]))
            .unwrap();
        assert_eq!(lens(&mut s), 100_000 - 66_535);
        // Answered and done before it has said all: the rest is not wanted.
        let mut s = session(0);
        s.ask(1, &post, false);
        s.take_out();
        s.came(&Server::default().head(1, true, &[(":status", "413")]))
            .unwrap();
        s.came(&frame(RST_STREAM, 0, 1, &[0; 4])).unwrap();
        s.body(1, true);
        assert_eq!(said(&mut s), ["1 413", "1 done"]);
        assert_eq!(sent(&mut s), []);
    }

    #[test]
    fn what_is_too_many_waits_and_what_nobody_wants_is_given_up() {
        let mut s = session(1);
        s.came(&frame(SETTINGS, 0, 0, &[0, 3, 0, 0, 0, 2])).unwrap();
        for who in 1..5 {
            s.ask(100 + who, GET, false);
        }
        assert_eq!(sent(&mut s), [(SETTINGS, 0), (HEADERS, 3)]);
        s.close(100);
        s.close(103);
        assert_eq!(sent(&mut s), [(RST_STREAM, 1), (HEADERS, 5)]);
        // It had not heard yet. What the headers leave behind counts all the same.
        let mut them = Server::default();
        s.came(&them.head(1, false, &[(":status", "200"), ("x-y", "z")]))
            .unwrap();
        s.came(&frame(DATA, END_STREAM, 1, b"late")).unwrap();
        s.came(&them.head(3, true, &[(":status", "200"), ("x-y", "z")]))
            .unwrap();
        let Some((101, Event::Head(h))) = s.take_events().pop() else {
            panic!("an answer");
        };
        assert_eq!(h.header("x-y"), Some("z"));
        s.body(101, true);
        assert_eq!(sent(&mut s), [(HEADERS, 7)]);
        // It takes no more. The one that it had not begun with may be asked elsewhere.
        s.came(&frame(GOAWAY, 0, 0, &[0, 0, 0, 5, 0, 0, 0, 0]))
            .unwrap();
        assert_eq!(said(&mut s), ["101 done", "104 untouched"]);
        s.ask(9, GET, false);
        s.came(&frame(RST_STREAM, 0, 5, &[0, 0, 0, 7])).unwrap();
        assert_eq!(said(&mut s), ["9 untouched", "102 untouched"]);
        assert_eq!(sent(&mut s), []);
    }

    #[test]
    fn what_is_wrong_with_one_ends_that_one() {
        let ok = (":status", "200");
        type Said<'a> = (&'a [(&'a str, &'a str)], &'a [u8]);
        let wrong: [Said<'_>; 10] = [
            (&[("a", "b")], b""),
            (&[("a", "b"), ok], b""),
            (&[ok, ok], b""),
            (&[(":status", "20")], b""),
            (&[(":status", "+20")], b""),
            (&[(":status", "101")], b""),
            (&[ok, ("Upper", "b")], b""),
            (&[ok, ("a", "b\r\nc: d")], b""),
            (&[ok, ("content-length", "3")], b"four"),
            (&[ok, ("content-length", "30")], b"cut"),
        ];
        for (fields, body) in wrong {
            let (mut s, mut them) = (session(2), Server::default());
            s.came(&them.head(1, false, fields)).unwrap();
            s.body(100, false);
            s.came(&frame(DATA, END_STREAM, 1, body)).unwrap();
            let all = said(&mut s);
            assert!(
                all.last().unwrap().starts_with("100 failed"),
                "{fields:?} {all:?}"
            );
            assert_eq!(all.iter().filter(|w| w.contains("failed")).count(), 1);
            s.came(&them.head(3, true, &[ok, ("connection", "close")]))
                .unwrap();
            assert_eq!(said(&mut s), ["101 200"], "{fields:?}");
        }
        // The headers of a body that is not there.
        let mut s = session(0);
        s.ask(1, GET, true);
        let head = [ok, ("content-length", "30")];
        s.came(&Server::default().head(1, true, &head)).unwrap();
        s.body(1, true);
        assert_eq!(said(&mut s), ["1 200", "1 done"]);
    }

    #[test]
    fn what_leaves_it_in_doubt_ends_all() {
        let ends = |bytes: &[u8]| {
            let mut s = session(2);
            let over = s.came(bytes).is_err();
            assert_eq!(over, s.streams.is_empty());
            over && sent(&mut s).last().is_some_and(|f| f.0 == GOAWAY)
        };
        let one = |kind, flags, id, payload: &[u8]| ends(&frame(kind, flags, id, payload));
        assert!(
            ends(&[0, 0x40, 1, 0, 0, 0, 0, 0, 1]),
            "a frame that is too long"
        );
        assert!(one(DATA, 0, 0, b"x"), "for nobody");
        assert!(one(DATA, 0, 5, b"x"), "for one that never was");
        assert!(one(HEADERS, END_HEADERS, 2, b""), "one of its own");
        assert!(one(PUSH_PROMISE, END_HEADERS, 1, &[0, 0, 0, 2]));
        assert!(
            one(HEADERS, END_HEADERS, 1, &[0xff]),
            "headers that are none"
        );
        assert!(one(DATA, PADDED, 1, &[4, 1, 2]), "more filling than frame");
        assert!(one(CONTINUATION, 0, 1, b""), "of nothing");
        assert!(one(SETTINGS, 0, 0, &[1]));
        assert!(one(SETTINGS, 0, 1, &[]));
        assert!(one(SETTINGS, 0, 0, &[0, 4, 0xff, 0, 0, 0]));
        assert!(one(SETTINGS, 0, 0, &[0, 5, 0, 0, 0, 1]));
        assert!(one(WINDOW_UPDATE, 0, 0, &[0; 4]));
        assert!(one(WINDOW_UPDATE, 0, 0, &[0x7f, 0xff, 0xff, 0xff]));
        assert!(one(PING, 0, 0, &[1]));
        assert!(one(RST_STREAM, 0, 1, &[1]));
        assert!(!one(77, 0xff, 9, b"we know of nothing like it"));
        assert!(!one(PRIORITY, 0, 1, &[0; 5]));
        // Between the parts of a block.
        let mut open = frame(HEADERS, 0, 1, &[]);
        open.extend(frame(PING, 0, 0, &[0; 8]));
        assert!(ends(&open));
        // Headers without an end, and chores without one.
        let mut endless = frame(HEADERS, 0, 1, &[]);
        for _ in 0..MAX_BLOCK / MAX_FRAME + 1 {
            endless.extend(frame(CONTINUATION, 0, 1, &[0; MAX_FRAME]));
        }
        assert!(ends(&endless));
        assert!(ends(&frame(PING, ACK, 0, &[0; 8]).repeat(10_001)));
        // Not HTTP/2 at all.
        let mut s = Session::new();
        s.ask(1, GET, false);
        assert!(s.came(b"HTTP/1.1 400 Bad Request\r\n\r\n").is_err());
        assert_eq!(said(&mut s), ["1 failed false"]);
        // And one that just goes.
        let mut s = session(1);
        s.end();
        assert_eq!(said(&mut s), ["100 failed false"]);
    }
}
