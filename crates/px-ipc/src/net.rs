//! The network vocabulary (ADR 064): what the window gives to the process that reads
//! TLS and HTTP, and what comes back.
//!
//! [`ToNet`] travels from the window to that process, [`FromNet`] back, each under its own
//! direction tag.
//!
//! # Whose bytes are hostile
//!
//! That process reads what servers write, and may be a server's by now. It has no socket:
//! it says what is to be sent on a connection that the window opened, to whoever the window
//! opened it to, and what it made of the answer. The window holds what it says to be the
//! word of that server and of nobody better.
//!
//! # A line is a connection
//!
//! It has a number that the window chose, and nothing else: which site a connection is
//! for, and for whom two of them are to be kept apart, is not said.
//!
//! # Turns
//!
//! Everything the window says of a line but [`ToNet::Close`] is answered by one
//! [`FromNet::Turn`] or [`FromNet::Failed`], after what there is to send and what there is
//! of a body.
//!
//! # Many answers on one connection
//!
//! A server may take many requests at once ([`Turn::Many`], ADR 088). Each then is a line
//! of its own, made with [`ToNet::Stream`], that is asked, answered and closed as any other.
//! It has nothing to be sent and is never told what came: that is the business of the line
//! it is on, whose turns say no more than that it goes on.

use serde::{Deserialize, Serialize};

use crate::Message;
use crate::gpu::Bounded;
use crate::page::Raw;
use crate::script::BoundedStr;

/// Most bytes in one piece of something longer.
pub const MAX_PIECE_BYTES: usize = 256 << 10;
/// Longest certificate that is trusted.
pub const MAX_ROOT_BYTES: usize = 16 << 10;
/// Most of those in one message.
pub const MAX_ROOTS: usize = 32;
/// Longest name of a server.
pub const MAX_NAME_BYTES: usize = 255;
/// Longest name of a header, and longest value.
pub const MAX_HEADER_BYTES: usize = 64 << 10;
/// Most headers of one answer.
pub const MAX_HEADERS: usize = 256;
/// Most bytes of one answer's head, as it goes between the two. The reader takes a quarter of that
/// from a server, and a letter can be longer here than there.
pub const MAX_HEAD_BYTES: usize = 1 << 20;
/// Most certificates of a server that are asked about.
pub const MAX_CHAIN: usize = 10;
/// Longest reason why TLS failed.
pub const MAX_WHY_BYTES: usize = 512;

/// The number of a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct LineId(pub u32);

/// A piece of something longer.
pub type Piece = Raw<MAX_PIECE_BYTES>;

/// What the window says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToNet {
    /// Certificates to trust. Lines come after the last of them. If there were some already,
    /// these stand in their place from the last of them on.
    Roots {
        ders: Bounded<Raw<MAX_ROOT_BYTES>, MAX_ROOTS>,
        /// And those that were shipped with the browser, for a computer whose own could not
        /// be read.
        built_in: bool,
        last: bool,
    },
    /// A connection is open: over TLS with whoever proves to be `name`, or in the clear.
    Open {
        line: LineId,
        name: Option<BoundedStr<MAX_NAME_BYTES>>,
        /// Many requests may go over it at once, if the server likes.
        many: bool,
    },
    /// A line for one of many answers on the connection `of`. This has no answer.
    Stream { line: LineId, of: LineId },
    /// So much of a body on such a line has been taken. Nor has this.
    Took { line: LineId, bytes: u32 },
    /// The next piece of a request, and whether it is the last.
    Ask {
        line: LineId,
        request: Piece,
        last: bool,
        /// The answer has the headers of a body that it does not send.
        bodiless: bool,
    },
    /// This came from the server.
    Came { line: LineId, bytes: Piece },
    /// Nothing more will.
    Ended { line: LineId },
    /// To go on with the body, and whether its codings are to be undone.
    Body { line: LineId, decode: bool },
    /// The connection is gone. This has no answer.
    Close { line: LineId },
}

/// What it says back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FromNet {
    /// It has shut itself in. The first thing it says, and that once.
    Up,
    /// To be sent to the server.
    Send { line: LineId, bytes: Piece },
    /// The next of a body.
    Body { line: LineId, bytes: Piece },
    /// What the line waits for.
    Turn {
        line: LineId,
        turn: Turn,
        /// Whether any of an answer has come since the last request.
        answered: bool,
    },
    /// The line is of no more use.
    Failed {
        line: LineId,
        why: Why,
        answered: bool,
    },
}

/// What a line waits for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Turn {
    /// A request.
    Ready,
    /// Requests, each on a line of its own.
    Many,
    /// More from the server.
    More,
    /// To be told what to do with the body of this answer.
    Head(Box<Head>),
    /// Nothing: the answer is whole.
    Done { reusable: bool },
}

/// What an answer says before its body.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Head {
    pub status: u16,
    pub headers: Bounded<(BoundedStr<MAX_HEADER_BYTES>, BoundedStr<MAX_HEADER_BYTES>), MAX_HEADERS>,
    pub framing: Framing,
    /// The server leaves the connection open.
    pub persistent: bool,
}

/// How the end of a body is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Framing {
    Length(u64),
    Chunked,
    UntilClose,
    Empty,
}

/// Why a line failed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Why {
    /// The server could not prove who it is, or does not speak TLS as this browser does.
    Tls(BoundedStr<MAX_WHY_BYTES>),
    /// The connection ended with more to come.
    Cut,
    /// The answer is not HTTP.
    Malformed,
    /// Something is larger than this browser holds.
    TooLarge,
    /// The body does not decode as its headers say.
    Encoding,
    /// The server says that it has not looked at the request.
    Untouched,
    /// Anything else that ends a connection.
    Broken,
    /// The server says who it is, and nobody that is trusted here says so. These are the
    /// certificates that it showed, its own first.
    Unknown(Bounded<Raw<MAX_ROOT_BYTES>, MAX_CHAIN>),
}

impl ToNet {
    /// The line it is about, if it is about one.
    #[must_use]
    pub fn line(&self) -> Option<LineId> {
        match self {
            Self::Roots { .. } => None,
            Self::Open { line, .. }
            | Self::Stream { line, .. }
            | Self::Took { line, .. }
            | Self::Ask { line, .. }
            | Self::Came { line, .. }
            | Self::Ended { line }
            | Self::Body { line, .. }
            | Self::Close { line } => Some(*line),
        }
    }
}

impl FromNet {
    /// The line it is about, if it is about one.
    #[must_use]
    pub fn line(&self) -> Option<LineId> {
        match self {
            Self::Up => None,
            Self::Send { line, .. }
            | Self::Body { line, .. }
            | Self::Turn { line, .. }
            | Self::Failed { line, .. } => Some(*line),
        }
    }

    /// About how much memory it takes.
    #[must_use]
    pub fn size(&self) -> usize {
        let held = match self {
            Self::Send { bytes, .. } | Self::Body { bytes, .. } => bytes.as_slice().len(),
            Self::Turn {
                turn: Turn::Head(h),
                ..
            } => {
                let all = h.headers.as_slice().iter();
                all.map(|(n, v)| n.as_str().len() + v.as_str().len() + 48)
                    .sum()
            }
            Self::Failed {
                why: Why::Unknown(chain),
                ..
            } => chain.as_slice().iter().map(|c| c.as_slice().len()).sum(),
            _ => 0,
        };
        held + size_of::<Self>()
    }
}

impl Message for ToNet {
    const TAG: u8 = 0xD1;
    const MAX_BYTES: usize = MAX_ROOTS * (MAX_ROOT_BYTES + 8) + 64;
}

impl Message for FromNet {
    const TAG: u8 = 0xD2;
    const MAX_BYTES: usize = MAX_HEAD_BYTES;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{IpcError, decode_frame, encode_frame};

    fn head(n: usize, len: usize) -> FromNet {
        let one = || BoundedStr::truncated("x".repeat(len));
        FromNet::Turn {
            line: LineId(1),
            turn: Turn::Head(Box::new(Head {
                status: 200,
                headers: Bounded::truncated(vec![(one(), one()); n]),
                framing: Framing::Length(u64::MAX),
                persistent: true,
            })),
            answered: true,
        }
    }

    #[test]
    fn the_largest_of_each_fits() {
        let roots = ToNet::Roots {
            ders: Bounded::truncated(vec![
                Raw::new(vec![7; MAX_ROOT_BYTES]).expect("a root");
                MAX_ROOTS
            ]),
            built_in: true,
            last: true,
        };
        let frame = encode_frame(&roots).expect("encode");
        assert_eq!(decode_frame::<ToNet>(&frame).expect("decode"), roots);
        // As much as a reader takes, each letter as long as can be.
        for (n, len) in [(4, MAX_HEADER_BYTES), (MAX_HEADERS, 1 << 10)] {
            let whole = head(n, len);
            let frame = encode_frame(&whole).expect("encode");
            assert_eq!(decode_frame::<FromNet>(&frame).expect("decode"), whole);
            assert!(whole.size() > 512 << 10);
        }
        let body = FromNet::Body {
            line: LineId(u32::MAX),
            bytes: Raw::new(vec![1; MAX_PIECE_BYTES]).expect("a piece"),
        };
        let frame = encode_frame(&body).expect("encode");
        assert_eq!(decode_frame::<FromNet>(&frame).expect("decode"), body);
    }

    #[test]
    fn more_headers_than_there_may_be_do_not_decode() {
        // The count of headers is the byte after the tag, the variants, the line and the
        // status.
        let mut frame = encode_frame(&head(MAX_HEADERS, 0)).expect("encode");
        let at = frame
            .windows(2)
            .position(|w| w == [0x80, 0x02])
            .expect("the count");
        frame[at] = 0x81;
        frame.splice(at + 2..at + 2, [0, 0]);
        let len = u32::try_from(frame.len() - 4).expect("a length");
        frame[..4].copy_from_slice(&len.to_le_bytes());
        assert!(matches!(
            decode_frame::<FromNet>(&frame),
            Err(IpcError::Malformed)
        ));
    }

    #[test]
    fn each_direction_refuses_the_other() {
        let frame = encode_frame(&FromNet::Up).expect("encode");
        assert!(decode_frame::<ToNet>(&frame).is_err());
        let close = ToNet::Close { line: LineId(0) };
        let frame = encode_frame(&close).expect("encode");
        assert!(decode_frame::<FromNet>(&frame).is_err());
    }
}
