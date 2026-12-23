//! What a server says, read: TLS, HTTP/1.1 and content codings over bytes that somebody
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

use rustls::{ClientConfig, ClientConnection};

use crate::coding;
use crate::fetch::FetchError;
use crate::http1::{self, ChunkedDecoder, Framing, Http1Error, ResponseHead};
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
}

/// Where lines come from.
pub trait Wire: Send + Sync {
    /// One for a new connection: over TLS with whoever proves to be `name`, or in the
    /// clear.
    fn open(&self, name: Option<&str>) -> Result<Box<dyn Line>, FetchError>;
}

/// Lines in this process.
#[derive(Default)]
pub struct Here {
    /// Built for the first secure connection: reading the trust store takes longer than
    /// a request does.
    tls: OnceLock<Arc<ClientConfig>>,
}

impl Wire for Here {
    fn open(&self, name: Option<&str>) -> Result<Box<dyn Line>, FetchError> {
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
    },
    /// Both sides say what they like, until one of them is done.
    Talk,
    Body {
        rest: Rest,
        /// Held until it is whole, when codings are to be undone.
        held: Option<(Vec<u8>, Vec<String>)>,
        stays: bool,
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
        })
    }

    fn step(&mut self, what: Tell<'_>, out: &mut Take<'_>) -> Result<Turn, FetchError> {
        match what {
            Tell::Begin => {}
            Tell::Ask { request, bodiless } => {
                if matches!(self.at, At::Talk) {
                    self.send(request, out)?;
                    return self.go_on(out);
                }
                if !matches!(self.at, At::Idle) || self.is_handshaking() {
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
                return Err(if handshaking {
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
            // An end that TLS did not announce may be somebody else's doing.
            tls.read_tls(&mut std::io::empty())
                .map_err(FetchError::Io)?;
            read_all(tls, &mut self.raw)?;
        }
        Ok(())
    }

    fn choose(&mut self, decode: bool) -> Result<(), FetchError> {
        let At::Chosen {
            framing,
            codings,
            stays,
            talks,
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
        let undo = decode && codings.iter().any(|c| !c.trim().is_empty());
        self.at = At::Body {
            rest,
            held: undo.then(|| (Vec::new(), codings)),
            stays,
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
        self.at = At::Chosen {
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
        let At::Body { rest, held, stays } = &mut self.at else {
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
        match held {
            Some((body, _)) => {
                if body.len().saturating_add(piece.len()) > http1::MAX_BODY_BYTES {
                    return Err(too_large("body"));
                }
                body.extend_from_slice(&piece);
            }
            None if !piece.is_empty() => out(Out::Body(piece))?,
            None => {}
        }
        if !whole {
            return if self.ended { Err(CUT) } else { Ok(Turn::More) };
        }
        if let Some((body, codings)) = held.take() {
            let fields = codings.iter().map(String::as_str);
            let body = coding::decode(fields, body, http1::MAX_BODY_BYTES)
                .map_err(FetchError::Encoding)?;
            if !body.is_empty() {
                out(Out::Body(body))?;
            }
        }
        // The next response cannot be mistaken for the rest of this one: its end was
        // known, and not one byte came after it.
        let reusable = *stays && !matches!(rest, Rest::All) && self.raw.is_empty() && !self.ended;
        self.at = if reusable { At::Idle } else { At::Over };
        Ok(Turn::Done { reusable })
    }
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
