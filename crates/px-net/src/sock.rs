//! `WebSocket`: what is said to open one, and how what a page says is put on the wire
//! (RFC 6455, WebSockets).
//!
//! What a server says on one is not read here. It goes to the process of the page that it
//! is for, which is where it would do its harm in any case, and which has nothing else.
//! What a page says is put together here and not there: the mask that every piece has keeps a
//! page from writing bytes of its own choice on a connection, and a page that has got out
//! of its place could leave it away.

use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};

use crate::fetch::FetchError;
use crate::http1::ResponseHead;
use crate::transport::Cancel;

/// What the key is put together with, so that no other kind of server answers by chance.
const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// The most that waits to be sent. A page that says more than the server reads is cut off.
const MOST_WAITING: usize = 32 << 20;

/// What a piece is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// More of the message that the last one began.
    More,
    Text,
    Binary,
    Close,
    /// The answer to a server that asks whether anybody is there.
    Pong,
}

impl Kind {
    fn code(self) -> u8 {
        match self {
            Kind::More => 0,
            Kind::Text => 1,
            Kind::Binary => 2,
            Kind::Close => 8,
            Kind::Pong => 10,
        }
    }
}

/// What a page has said and is still to be sent.
#[derive(Debug, Default)]
pub struct Mouth {
    waiting: Mutex<Waiting>,
}

#[derive(Debug, Default)]
struct Waiting {
    all: VecDeque<(Vec<u8>, bool)>,
    size: usize,
    /// It has said that it is done.
    closed: bool,
}

impl Mouth {
    /// Send this after what was said before. A connection whose server does not listen is
    /// given up, and so is one without a mask to be had.
    pub fn say(&self, kind: Kind, last: bool, bytes: &[u8], connection: &Cancel) {
        let mut w = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        if w.closed {
            return;
        }
        let Some(mask) = random::<4>().filter(|_| w.size + bytes.len() <= MOST_WAITING) else {
            connection.cancel();
            return;
        };
        w.size += bytes.len();
        w.closed = kind == Kind::Close;
        let closed = w.closed;
        w.all.push_back((piece(kind, last, bytes, mask), closed));
    }

    /// The next to go, and whether it is the last.
    pub(crate) fn next(&self) -> Option<(Vec<u8>, bool)> {
        let mut w = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        let next = w.all.pop_front()?;
        w.size = w.size.saturating_sub(next.0.len());
        Some(next)
    }

    pub(crate) fn is_empty(&self) -> bool {
        let w = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        w.all.is_empty()
    }
}

pub(crate) fn random<const N: usize>() -> Option<[u8; N]> {
    let mut bytes = [0; N];
    let from = rustls::crypto::ring::default_provider().secure_random;
    from.fill(&mut bytes).ok()?;
    Some(bytes)
}

/// One piece as it goes over the wire (RFC 6455 5.2).
fn piece(kind: Kind, last: bool, bytes: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut all = Vec::with_capacity(bytes.len() + 14);
    all.push(kind.code() | if last { 0x80 } else { 0 });
    match (u8::try_from(bytes.len()), u16::try_from(bytes.len())) {
        (Ok(short), _) if short < 126 => all.push(0x80 | short),
        (_, Ok(middle)) => {
            all.push(0x80 | 126);
            all.extend_from_slice(&middle.to_be_bytes());
        }
        _ => {
            all.push(0x80 | 127);
            all.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
        }
    }
    all.extend_from_slice(&mask);
    all.extend(bytes.iter().zip(mask.iter().cycle()).map(|(b, m)| b ^ m));
    all
}

/// What opens one: a question that only a server that knows of them can answer.
#[derive(Clone, Debug)]
pub(crate) struct Knock {
    key: String,
    /// What the page would talk about, in its own order.
    protocols: Vec<String>,
}

impl Knock {
    pub(crate) fn new(protocols: &str) -> Result<Knock, FetchError> {
        let key = random::<16>().ok_or(FetchError::BadRequest("no random numbers"))?;
        let protocols = protocols.split(',').map(str::trim);
        Ok(Knock {
            key: base64(&key),
            protocols: protocols
                .filter(|p| !p.is_empty())
                .map(str::to_owned)
                .collect(),
        })
    }

    pub(crate) fn headers(&self) -> Vec<(String, Vec<u8>)> {
        let mut all = vec![
            ("Upgrade".to_owned(), b"websocket".to_vec()),
            (
                "Sec-WebSocket-Key".to_owned(),
                self.key.clone().into_bytes(),
            ),
            ("Sec-WebSocket-Version".to_owned(), b"13".to_vec()),
        ];
        if !self.protocols.is_empty() {
            let said = self.protocols.join(", ");
            all.push(("Sec-WebSocket-Protocol".to_owned(), said.into_bytes()));
        }
        all
    }

    /// Whether the server knows what it was asked, and what it would talk about.
    pub(crate) fn answered(&self, head: &ResponseHead) -> Option<String> {
        let one = |name: &str| {
            let mut all = head.headers.iter().filter(|h| h.name == name);
            all.next()
                .filter(|_| all.next().is_none())
                .map(|h| h.value.trim())
        };
        let upgrade = one("upgrade")?.eq_ignore_ascii_case("websocket");
        let all = head.headers.iter().filter(|h| h.name == "connection");
        let mut words = all.flat_map(|h| h.value.split(','));
        let connection = words.any(|w| w.trim().eq_ignore_ascii_case("upgrade"));
        let accept = one("sec-websocket-accept")? == accept(&self.key);
        // None was offered.
        let extended = head.header("sec-websocket-extensions").is_some();
        let about = match head.header("sec-websocket-protocol") {
            None => String::new(),
            Some(_) => {
                let one = one("sec-websocket-protocol")?;
                self.protocols.iter().find(|p| *p == one)?.clone()
            }
        };
        (head.status == 101 && upgrade && connection && accept && !extended).then_some(about)
    }
}

/// The answer to a key, as a server gives it.
pub fn accept(key: &str) -> String {
    base64(&sha1(format!("{key}{GUID}").as_bytes()))
}

pub(crate) fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for three in bytes.chunks(3) {
        let at = |i: usize| u32::from(three.get(i).copied().unwrap_or(0));
        let all = at(0) << 16 | at(1) << 8 | at(2);
        for i in 0..4usize {
            let letter = LETTERS.get((all >> (18 - 6 * i) & 63) as usize);
            out.push(match letter {
                Some(l) if i <= three.len() => char::from(*l),
                _ => '=',
            });
        }
    }
    out
}

/// SHA-1, which nothing is kept safe with here: it is how a server shows that it has read
/// the key.
fn sha1(message: &[u8]) -> [u8; 20] {
    let mut all = message.to_vec();
    all.push(0x80);
    while all.len() % 64 != 56 {
        all.push(0);
    }
    all.extend_from_slice(&(message.len() as u64 * 8).to_be_bytes());
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xefcd_ab89,
        0x98ba_dcfe,
        0x1032_5476,
        0xc3d2_e1f0,
    ];
    for block in all.as_chunks::<64>().0 {
        // The last sixteen words, and the next one from them.
        let mut words: VecDeque<u32> = block
            .as_chunks()
            .0
            .iter()
            .map(|w| u32::from_be_bytes(*w))
            .collect();
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for i in 0..80 {
            let (f, k) = match i {
                0..20 => ((b & c) | (!b & d), 0x5a82_7999),
                20..40 => (b ^ c ^ d, 0x6ed9_eba1),
                40..60 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
                _ => (b ^ c ^ d, 0xca62_c1d6_u32),
            };
            let word = |n: usize| words.get(n).copied().unwrap_or(0);
            let next = (word(13) ^ word(8) ^ word(2) ^ word(0)).rotate_left(1);
            let now = words.pop_front().unwrap_or(0);
            words.push_back(next);
            let sum = a.rotate_left(5).wrapping_add(f).wrapping_add(e);
            let sum = sum.wrapping_add(k).wrapping_add(now);
            (a, b, c, d, e) = (sum, a, b.rotate_left(30), c, d);
        }
        for (h, x) in h.iter_mut().zip([a, b, c, d, e]) {
            *h = h.wrapping_add(x);
        }
    }
    let mut out = [0; 20];
    for (to, from) in out.iter_mut().zip(h.iter().flat_map(|h| h.to_be_bytes())) {
        *to = from;
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::http1::parse_response_head;

    #[test]
    fn the_answer_to_a_key_is_the_one_in_the_standard() {
        assert_eq!(
            accept("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
        let hex = |b: [u8; 20]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(hex(sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(
            hex(sha1(&[b'a'; 200])),
            "e61cfffe0d9195a525fc6cf06ca2d77119c24a40"
        );
        for (bytes, text) in [
            (&b""[..], ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
        ] {
            assert_eq!(base64(bytes), text);
        }
    }

    #[test]
    fn a_piece_is_as_in_the_standard() {
        let mask = [0x37, 0xfa, 0x21, 0x3d];
        assert_eq!(
            piece(Kind::Text, true, b"Hello", mask),
            [
                0x81, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58
            ]
        );
        let head = |n: usize| piece(Kind::Binary, false, &vec![0; n], [0; 4])[..10].to_vec();
        assert_eq!(head(125)[..2], [2, 0x80 | 125]);
        assert_eq!(head(126)[..4], [2, 0x80 | 126, 0, 126]);
        assert_eq!(head(65536), [2, 0x80 | 127, 0, 0, 0, 0, 0, 1, 0, 0]);
    }

    #[test]
    fn only_a_server_that_read_the_question_is_talked_to() {
        let knock = Knock::new("chat, news").unwrap();
        let good = format!("Sec-WebSocket-Accept: {}\r\n", accept(&knock.key));
        let ask = |status: u16, more: &str| {
            let head = format!("HTTP/1.1 {status} X\r\n{more}\r\n");
            knock.answered(&parse_response_head(head.as_bytes()).unwrap().0)
        };
        let all = format!("Upgrade: WebSocket\r\nConnection: keep-alive, Upgrade\r\n{good}");
        assert_eq!(ask(101, &all).as_deref(), Some(""));
        let about = format!("{all}Sec-WebSocket-Protocol: news\r\n");
        assert_eq!(ask(101, &about).as_deref(), Some("news"));
        for (status, bad) in [
            (200, all.clone()),
            (101, good.clone()),
            (101, all.replace("Upgrade: WebSocket", "Upgrade: h2c")),
            (101, all.replace("keep-alive, Upgrade", "close")),
            (101, all.replace("Accept: ", "Accept: x")),
            (101, format!("{all}{good}")),
            (101, format!("{all}Sec-WebSocket-Extensions: x\r\n")),
            (101, format!("{all}Sec-WebSocket-Protocol: other\r\n")),
        ] {
            assert_eq!(ask(status, &bad), None, "{bad}");
        }
    }

    #[test]
    fn who_does_not_listen_is_not_waited_for() {
        let (mouth, line) = (Mouth::default(), Cancel::default());
        for _ in 0..4 {
            mouth.say(Kind::Binary, true, &vec![1; 8 << 20], &line);
        }
        assert!(!line.is_cancelled());
        mouth.say(Kind::Binary, true, &vec![1; 8 << 20], &line);
        assert!(line.is_cancelled());

        let (mouth, line) = (Mouth::default(), Cancel::default());
        mouth.say(Kind::Close, true, &[], &line);
        mouth.say(Kind::Text, true, b"late", &line);
        assert!(mouth.next().is_some_and(|(_, last)| last) && mouth.is_empty());
    }
}
