//! What a server says, read: TLS, HTTP and content codings over bytes that somebody
//! else moves.
//!
//! [`Talk`] is one connection's worth of that and touches no socket. It is given what
//! came and hands back what is to be sent, so that it can be where nothing else is: in
//! `px-shell` it runs in a process of its own that has no network, no files and no other
//! way out (ADR 064). [`Line`] is one end of such a conversation, wherever the other is,
//! and [`crate::transport`] the one that holds the socket.
//!
//! # Turns
//!
//! Each [`Tell`] is answered by a [`Turn`], which says what it waits for now. What there
//! is to send and what has been read of a body come before it, in order.

use std::io::{Error, ErrorKind, Read, Write};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use rustls::{ClientConfig, ClientConnection};

use crate::coding::Undo;
use crate::fetch::FetchError;
use crate::http1::{self, ChunkedDecoder, Framing, Http1Error, ResponseHead};
use crate::http2::{Event, Session, Who};
use crate::tls;
use crate::transport::Cancel;

/// The most interim (1xx) responses before a real one.
const MAX_INTERIM: usize = 8;

/// What a line is told.
#[derive(Clone, Copy, Debug)]
pub enum Tell<'a> {
    /// The connection is there.
    Begin,
    /// To send this, a whole request, or the next thing in a talk that both sides agreed
    /// to with a 101.
    Ask {
        request: &'a [u8],
        /// The answer has the headers of a body that it does not send (`HEAD`).
        bodiless: bool,
    },
    /// This came from the server.
    Came(&'a [u8]),
    /// Nothing more will.
    Ended,
    /// To go on with the body, and whether its codings are to be undone.
    Body { decode: bool },
}

/// What a line hands over before a turn ends.
#[derive(Debug, PartialEq, Eq)]
pub enum Out {
    /// To be sent to the server.
    Send(Vec<u8>),
    /// The next of the body.
    Body(Vec<u8>),
}

/// Takes them.
pub type Take<'a> = dyn FnMut(Out) -> Result<(), FetchError> + 'a;

/// What a line waits for.
#[derive(Debug, PartialEq, Eq)]
pub enum Turn {
    /// A request.
    Ready,
    /// Many requests, each on a line of its own ([`Line::share`]).
    Many,
    /// More from the server.
    More,
    /// To be told what to do with the body of this answer.
    Head(ResponseHead),
    /// Nothing: the answer is whole. Whether another request can follow it.
    Done { reusable: bool },
}

/// One connection's conversation.
pub trait Line: Send {
    /// Tell it something, and wait for its turn to end or for `cancel`.
    fn tell(
        &mut self,
        what: Tell<'_>,
        cancel: &Cancel,
        out: &mut Take<'_>,
    ) -> Result<Turn, FetchError>;

    /// Whether any of an answer has come since the last request.
    fn answered(&self) -> bool;

    /// How long the server may say nothing, for a line that waits for it itself.
    fn patience(&mut self, _: Duration) {}

    /// The connection as one for many requests, once a turn has said that it is.
    fn share(self: Box<Self>) -> Option<Arc<dyn Many>> {
        None
    }
}

/// A connection that many requests go over at once (ADR 088).
pub trait Many: Send + Sync {
    /// This came from the server, or nothing more will.
    fn came(&self, bytes: Option<&[u8]>) -> Result<(), FetchError>;

    /// What is to be done, if that is known in time. An error is the end of it.
    fn next(&self, at_most: Duration) -> Result<Next, FetchError>;

    /// A line for one more request. It says by itself what the server says to it, and its
    /// turn is never [`Turn::More`].
    fn stream(&self) -> Result<Box<dyn Line>, FetchError>;
}

/// See [`Many::next`].
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    /// Nothing yet.
    Wait,
    /// To send this to the server.
    Send(Vec<u8>),
    /// To ask no more on it.
    Leave,
}

/// Where lines come from.
pub trait Wire: Send + Sync {
    /// One for a new connection: over TLS with whoever proves to be `name`, or in the
    /// clear. With `many` the server may choose to take many requests at once.
    fn open(&self, name: Option<&str>, many: bool) -> Result<Box<dyn Line>, FetchError>;

    /// Whether it can read more than one answer at once.
    fn takes_many(&self) -> bool {
        false
    }

    /// A server showed these certificates and nobody that is trusted here says that it is
    /// who it says. `true` if this computer trusts others by now than it did, so that it is
    /// worth trying again.
    fn ask(&self, chain: &[Vec<u8>]) -> bool {
        let _ = chain;
        false
    }
}

/// Lines in this process.
#[derive(Default)]
pub struct Here {
    /// Built for the first secure connection: reading the trust store takes longer than
    /// a request does.
    tls: OnceLock<Arc<ClientConfig>>,
}

impl Wire for Here {
    fn open(&self, name: Option<&str>, _: bool) -> Result<Box<dyn Line>, FetchError> {
        let Some(name) = name else {
            return Ok(Box::new(Talk::new(None)?));
        };
        #[cfg(feature = "testing")]
        if crate::testing_proxy::applies_to(name) {
            let config = crate::testing_proxy::config()?;
            return Ok(Box::new(Talk::new(Some((name, config)))?));
        }
        let config = match self.tls.get() {
            Some(c) => Arc::clone(c),
            None => {
                // Two threads may both build one; either is as good.
                let built = tls::client_config()?;
                Arc::clone(self.tls.get_or_init(|| built))
            }
        };
        Ok(Box::new(Talk::new(Some((name, config)))?))
    }
}

/// Where a conversation is.
enum At {
    /// Before the first request, or between two.
    Idle,
    Head {
        bodiless: bool,
        interim: usize,
    },
    /// The head is out, and what is to be done with the body has not been said.
    Chosen {
        framing: Framing,
        codings: Vec<String>,
        /// Whether the server leaves the connection open.
        stays: bool,
        /// It is no answer but the beginning of a talk (101).
        talks: bool,
        /// It is a page or a picture, and nothing runs that is in it but what a page says.
        seen: bool,
    },
    /// Both sides say what they like, until one of them is done.
    Talk,
    Body {
        rest: Rest,
        /// What undoes its codings, if they are to be undone.
        undo: Option<Undo>,
        stays: bool,
        /// The end of what has come, of something that is only looked at (`Chosen::seen`): it
        /// may end otherwise than was said.
        tail: Option<Vec<u8>>,
    },
    /// Not to be used any more.
    Over,
}

/// What is still to come of a body.
enum Rest {
    Bytes(u64),
    Chunks(ChunkedDecoder),
    All,
}

/// See the module documentation.
pub struct Talk {
    tls: Option<Box<ClientConnection>>,
    at: At,
    /// What came and has not been used.
    raw: Vec<u8>,
    ended: bool,
    answered: bool,
    /// The server has chosen to take many at once.
    many: Option<Box<Session>>,
}

/// What is said of one of many answers.
#[derive(Clone, Copy, Debug)]
pub enum Say<'a> {
    /// See [`Tell::Ask`].
    Ask { request: &'a [u8], bodiless: bool },
    /// See [`Tell::Body`].
    Body { decode: bool },
    /// This much of its body has been taken.
    Took(usize),
    /// Nobody wants it any more.
    Close,
}

/// The connection closed with more to come.
const CUT: FetchError = FetchError::Protocol(Http1Error::Truncated);

fn too_large(what: &'static str) -> FetchError {
    FetchError::Protocol(Http1Error::TooLarge { what })
}

/// It was told something out of turn.
fn out_of_turn() -> FetchError {
    FetchError::Io(Error::new(ErrorKind::InvalidInput, "out of turn"))
}

impl Talk {
    /// Over TLS with whoever proves to be the name, or in the clear. There is no path from
    /// one to the other: a TLS failure is an error, never a fallback (invariant 8).
    pub fn new(name: Option<(&str, Arc<ClientConfig>)>) -> Result<Talk, FetchError> {
        let tls = match name {
            Some((name, config)) => Some(Box::new(tls::session(name, config)?)),
            None => None,
        };
        Ok(Talk {
            tls,
            at: At::Idle,
            raw: Vec::new(),
            ended: false,
            answered: false,
            many: None,
        })
    }

    /// Say something of the answer with this number, on a connection that takes many.
    pub fn say(&mut self, who: Who, what: Say<'_>, out: &mut Take<'_>) -> Result<(), FetchError> {
        let many = self.many.as_mut().ok_or_else(out_of_turn)?;
        match what {
            Say::Ask { request, bodiless } => many.ask(who, request, bodiless),
            Say::Body { decode } => many.body(who, decode),
            Say::Took(bytes) => many.took(who, bytes),
            Say::Close => many.close(who),
        }
        self.pass_on(out)
    }

    /// What has been read of many answers.
    pub fn events(&mut self) -> Vec<(Who, Event)> {
        self.many
            .as_mut()
            .map(|m| m.take_events())
            .unwrap_or_default()
    }

    /// The connection is gone. What that means for the answers on it.
    pub fn hang_up(&mut self) -> Vec<(Who, Event)> {
        if let Some(many) = &mut self.many {
            many.end();
        }
        self.events()
    }

    /// Send what those have to say.
    fn pass_on(&mut self, out: &mut Take<'_>) -> Result<(), FetchError> {
        let bytes = self.many.as_mut().map(|m| m.take_out());
        match bytes {
            Some(bytes) if !bytes.is_empty() => self.send(&bytes, out),
            _ => Ok(()),
        }
    }

    /// A connection that takes many, as far as what has come goes.
    fn go_on_with_many(&mut self, out: &mut Take<'_>) -> Result<Turn, FetchError> {
        let Some(many) = &mut self.many else {
            return Err(out_of_turn());
        };
        let raw = std::mem::take(&mut self.raw);
        let came = many.came(&raw);
        if self.ended {
            many.end();
        }
        let leaving = many.is_leaving();
        // What is wrong is said to the server too.
        self.pass_on(out)?;
        came?;
        Ok(if leaving {
            Turn::Done { reusable: false }
        } else {
            Turn::More
        })
    }

    /// Whether the server, now that it can be spoken to, has chosen to take many.
    fn takes_many(&self) -> bool {
        let tls = self.tls.as_ref();
        tls.is_some_and(|t| !t.is_handshaking() && t.alpn_protocol() == Some(tls::H2))
    }

    fn step(&mut self, what: Tell<'_>, out: &mut Take<'_>) -> Result<Turn, FetchError> {
        match what {
            Tell::Begin => {}
            Tell::Ask { request, bodiless } => {
                if matches!(self.at, At::Talk) {
                    self.send(request, out)?;
                    return self.go_on(out);
                }
                if !matches!(self.at, At::Idle) || self.is_handshaking() || self.many.is_some() {
                    return Err(out_of_turn());
                }
                self.at = At::Head {
                    bodiless,
                    interim: 0,
                };
                self.answered = false;
                self.send(request, out)?;
            }
            Tell::Came(bytes) => self.came(bytes, out)?,
            Tell::Ended => self.end()?,
            Tell::Body { decode } => self.choose(decode)?,
        }
        self.flush(out)?;
        if self.many.is_some() {
            return self.go_on_with_many(out);
        }
        if matches!(self.at, At::Idle) && self.takes_many() {
            self.many = Some(Box::default());
            self.go_on_with_many(out)?;
            return Ok(Turn::Many);
        }
        self.go_on(out)
    }

    fn is_handshaking(&self) -> bool {
        self.tls.as_ref().is_some_and(|t| t.is_handshaking())
    }

    fn send(&mut self, mut bytes: &[u8], out: &mut Take<'_>) -> Result<(), FetchError> {
        let Some(tls) = &mut self.tls else {
            return out(Out::Send(bytes.to_vec()));
        };
        while !bytes.is_empty() {
            let n = tls.writer().write(bytes).map_err(FetchError::Io)?;
            bytes = bytes.get(n..).unwrap_or_default();
            let mut sealed = Vec::new();
            while tls.wants_write() {
                tls.write_tls(&mut sealed).map_err(FetchError::Io)?;
            }
            if n == 0 && sealed.is_empty() {
                return Err(FetchError::Io(ErrorKind::WriteZero.into()));
            }
            out(Out::Send(sealed))?;
        }
        Ok(())
    }

    /// What TLS itself has to say.
    fn flush(&mut self, out: &mut Take<'_>) -> Result<(), FetchError> {
        let Some(tls) = &mut self.tls else {
            return Ok(());
        };
        let mut sealed = Vec::new();
        while tls.wants_write() {
            tls.write_tls(&mut sealed).map_err(FetchError::Io)?;
        }
        if sealed.is_empty() {
            return Ok(());
        }
        out(Out::Send(sealed))
    }

    fn came(&mut self, mut bytes: &[u8], out: &mut Take<'_>) -> Result<(), FetchError> {
        let before = self.raw.len();
        let Some(tls) = &mut self.tls else {
            self.raw.extend_from_slice(bytes);
            self.answered |= !bytes.is_empty();
            return Ok(());
        };
        while !bytes.is_empty() && !self.ended {
            tls.read_tls(&mut bytes).map_err(FetchError::Io)?;
            let handshaking = tls.is_handshaking();
            if let Err(e) = tls.process_new_packets() {
                // The server is told why, if it still listens. A certificate that this
                // browser does not accept is a TLS failure and says so.
                let _ = self.flush(out);
                return Err(if let Some(chain) = tls::unknown(&e) {
                    FetchError::Unknown(chain)
                } else if handshaking {
                    FetchError::Tls(e.to_string())
                } else {
                    FetchError::Io(Error::new(ErrorKind::InvalidData, e))
                });
            }
            self.ended = read_all(tls, &mut self.raw)?;
        }
        self.answered |= self.raw.len() > before;
        Ok(())
    }

    fn end(&mut self) -> Result<(), FetchError> {
        if self.ended {
            return Ok(());
        }
        self.ended = true;
        let handshaking = self.is_handshaking();
        if let Some(tls) = &mut self.tls {
            if handshaking {
                return Err(FetchError::Io(ErrorKind::UnexpectedEof.into()));
            }
            tls.read_tls(&mut std::io::empty())
                .map_err(FetchError::Io)?;
            // An end that TLS did not announce may be somebody else's doing. Many servers just
            // never do, and what is only looked at is shown then, as everywhere (ADR 115).
            let seen = matches!(&self.at, At::Body { tail: Some(_), .. });
            match read_all(tls, &mut self.raw) {
                Err(FetchError::Io(e)) if seen && e.kind() == ErrorKind::UnexpectedEof => {}
                other => {
                    other?;
                }
            }
        }
        Ok(())
    }

    fn choose(&mut self, decode: bool) -> Result<(), FetchError> {
        let At::Chosen {
            framing,
            codings,
            stays,
            talks,
            seen,
        } = std::mem::replace(&mut self.at, At::Over)
        else {
            return Err(out_of_turn());
        };
        if talks {
            self.at = At::Talk;
            return Ok(());
        }
        let rest = match framing {
            Framing::Empty => Rest::Bytes(0),
            Framing::Length(n) => Rest::Bytes(n),
            Framing::Chunked => Rest::Chunks(ChunkedDecoder::new()),
            Framing::UntilClose => Rest::All,
        };
        let undo = || Undo::of(codings.iter().map(String::as_str), http1::MAX_BODY_BYTES);
        self.at = At::Body {
            rest,
            undo: decode.then(undo).flatten(),
            stays,
            tail: (decode && seen).then(Vec::new),
        };
        Ok(())
    }

    /// As far as what has come goes.
    fn go_on(&mut self, out: &mut Take<'_>) -> Result<Turn, FetchError> {
        match &mut self.at {
            At::Idle if self.tls.as_ref().is_some_and(|t| t.is_handshaking()) => Ok(Turn::More),
            At::Idle => Ok(Turn::Ready),
            At::Head { .. } => self.head(),
            At::Body { .. } => self.body(out),
            At::Talk => self.talk(out),
            At::Chosen { .. } | At::Over => Err(out_of_turn()),
        }
    }

    fn head(&mut self) -> Result<Turn, FetchError> {
        let At::Head { bodiless, interim } = &mut self.at else {
            return Err(out_of_turn());
        };
        let head = loop {
            let (head, len) = match http1::parse_response_head(&self.raw) {
                Ok(found) => found,
                Err(Http1Error::Truncated) if self.ended => return Err(CUT),
                // It has to arrive before its own limits can be applied.
                Err(Http1Error::Truncated) if self.raw.len() > http1::MAX_BODY_BYTES => {
                    return Err(too_large("response head"));
                }
                Err(Http1Error::Truncated) => return Ok(Turn::More),
                Err(error) => return Err(FetchError::Protocol(error)),
            };
            self.raw.drain(..len);
            // 100 Continue, 103 Early Hints: a head with no body, and the answer after it.
            if !(100..200).contains(&head.status) || head.status == 101 {
                break head;
            }
            *interim += 1;
            if *interim > MAX_INTERIM {
                return Err(too_large("interim responses"));
            }
        };
        let kind = head.header("content-type").unwrap_or_default();
        let kind = kind.trim_start().to_ascii_lowercase();
        self.at = At::Chosen {
            seen: ["text/html", "image/"].iter().any(|k| kind.starts_with(k)),
            framing: if *bodiless {
                Framing::Empty
            } else {
                head.framing
            },
            codings: head.codings().map(str::to_string).collect(),
            stays: head.persistent,
            talks: head.status == 101,
        };
        Ok(Turn::Head(head))
    }

    fn talk(&mut self, out: &mut Take<'_>) -> Result<Turn, FetchError> {
        if !self.raw.is_empty() {
            out(Out::Body(std::mem::take(&mut self.raw)))?;
        }
        if !self.ended {
            return Ok(Turn::More);
        }
        self.at = At::Over;
        Ok(Turn::Done { reusable: false })
    }

    fn body(&mut self, out: &mut Take<'_>) -> Result<Turn, FetchError> {
        let At::Body {
            rest,
            undo,
            stays,
            tail,
        } = &mut self.at
        else {
            return Err(out_of_turn());
        };
        let (piece, whole) = match rest {
            Rest::Bytes(left) => {
                let now = usize::try_from(*left).map_or(self.raw.len(), |l| l.min(self.raw.len()));
                let after = self.raw.split_off(now);
                *left -= now as u64;
                (std::mem::replace(&mut self.raw, after), *left == 0)
            }
            Rest::Chunks(decoder) => {
                let whole = decoder.push(&self.raw).map_err(FetchError::Protocol)?;
                let (piece, used) = decoder.take();
                self.raw.drain(..used);
                (piece, whole)
            }
            Rest::All => (std::mem::take(&mut self.raw), self.ended),
        };
        let piece = match undo {
            Some(undo) => undo.feed(&piece).map_err(FetchError::Encoding)?,
            None => piece,
        };
        if let Some(tail) = tail {
            tail.extend_from_slice(&piece);
            let from = tail.len().saturating_sub(LAST_TAG.len() + 16);
            tail.drain(..from);
        }
        if !piece.is_empty() {
            out(Out::Body(piece))?;
        }
        if !whole && !self.ended {
            return Ok(Turn::More);
        }
        // A page is whole when its last tag is there, however long it was said to be.
        if !whole && !tail.as_deref().is_some_and(ends_a_page) {
            return Err(CUT);
        }
        if let Some(mut undo) = undo.take().filter(|_| whole) {
            let left = undo.end().map_err(FetchError::Encoding)?;
            if !left.is_empty() {
                out(Out::Body(left))?;
            }
        }
        // The next response cannot be mistaken for the rest of this one: its end was
        // known, and not one byte came after it.
        let reusable = *stays && !matches!(rest, Rest::All) && self.raw.is_empty() && !self.ended;
        self.at = if reusable { At::Idle } else { At::Over };
        Ok(Turn::Done { reusable })
    }
}

const LAST_TAG: &[u8] = b"</html>";

fn ends_a_page(tail: &[u8]) -> bool {
    let tail = tail.trim_ascii_end();
    let from = tail.len().saturating_sub(LAST_TAG.len());
    let last = tail.get(from..).unwrap_or_default();
    last.eq_ignore_ascii_case(LAST_TAG)
}

/// Everything that has been unsealed. Whether that is all there will be.
fn read_all(tls: &mut ClientConnection, into: &mut Vec<u8>) -> Result<bool, FetchError> {
    let mut buffer = [0u8; 16 * 1024];
    loop {
        match tls.reader().read(&mut buffer) {
            Ok(0) => return Ok(true),
            Ok(n) => into.extend_from_slice(buffer.get(..n).unwrap_or_default()),
            Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(false),
            Err(e) => return Err(FetchError::Io(e)),
        }
    }
}

impl Line for Talk {
    fn tell(&mut self, what: Tell<'_>, _: &Cancel, out: &mut Take<'_>) -> Result<Turn, FetchError> {
        let turn = self.step(what, out);
        if turn.is_err() {
            self.at = At::Over;
        }
        turn
    }

    fn answered(&self) -> bool {
        self.answered
    }
}
