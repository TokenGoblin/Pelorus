//! The vocabulary of the process that reads what other programs say (ADR 078): what the
//! window gives to it, and what comes back.
//!
//! [`ToMcp`] travels from the window to that process, [`FromMcp`] back, each under its own
//! direction tag.
//!
//! # Whose bytes are hostile
//!
//! That process reads what a program on this computer writes, and what pages say goes
//! through it. It has nothing: it says what a program *asks* for, by one of the few
//! [`Act`]s there are, and the window decides with facts and grants of its own. What a
//! program calls itself is that program's word.
//!
//! # A guest is a connection
//!
//! It has a number that the window chose. A program that comes back is another guest, and
//! what the last one was allowed is not.

use serde::{Deserialize, Serialize};

use crate::Message;
use crate::gpu::Bounded;
use crate::page::Raw;
use crate::script::BoundedStr;

/// Most bytes in one piece of something longer.
pub const MAX_PIECE_BYTES: usize = 256 << 10;
/// Longest thing a program may call itself.
pub const MAX_NAME_BYTES: usize = 128;
/// Longest address that is asked for.
pub const MAX_URL_BYTES: usize = 8 << 10;
/// Longest text that is typed at once.
pub const MAX_TYPED_BYTES: usize = 64 << 10;
/// Longest program that is run in a page.
pub const MAX_CODE_BYTES: usize = 64 << 10;
/// Most tabs that are listed.
pub const MAX_TABS: usize = 256;
/// Longest title that is listed.
pub const MAX_TITLE_BYTES: usize = 512;

/// The number of a connection, chosen by the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct GuestId(pub u32);

/// The number of something a guest asked for, chosen by the process.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ActId(pub u32);

/// The number a tab is listed under. It says which one is meant and gives no right to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TabNo(pub u64);

/// A piece of something longer.
pub type Piece = Raw<MAX_PIECE_BYTES>;
/// An address.
pub type Address = BoundedStr<MAX_URL_BYTES>;

/// Where in a page something is to be done.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Spot {
    /// What the last reading of the page gave this number.
    Element(u32),
    /// So many pixels from the top left of what is seen of it.
    Point(i32, i32),
}

/// A key that is pressed after what is typed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(missing_docs)]
pub enum After {
    Nothing,
    Enter,
    Tab,
    Escape,
}

/// Something a program asks for. There is no other: nothing here reads a file, a cookie or
/// what sites keep, and nothing saves one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Act {
    /// Which tabs there are, and what is in them by title and address.
    ListTabs,
    /// The text of a page and what can be used in it.
    Read(TabNo),
    /// A picture of what is seen of it.
    Picture(TabNo),
    /// Have a tab go to an address.
    Go(TabNo, Address),
    /// A tab of its own.
    Open(Address),
    /// Press there.
    Press(TabNo, Spot),
    /// Type into what has the keyboard.
    Type(TabNo, BoundedStr<MAX_TYPED_BYTES>, After),
    /// Turn the wheel, by so many pixels down.
    Scroll(TabNo, i32),
    /// Run a program in the page, as if it were the page's.
    Run(TabNo, BoundedStr<MAX_CODE_BYTES>),
}

impl Act {
    /// The tab it is about, if it is about one.
    #[must_use]
    pub fn about(&self) -> Option<TabNo> {
        match self {
            Self::ListTabs | Self::Open(_) => None,
            Self::Read(t)
            | Self::Picture(t)
            | Self::Go(t, _)
            | Self::Press(t, _)
            | Self::Type(t, _, _)
            | Self::Scroll(t, _)
            | Self::Run(t, _) => Some(*t),
        }
    }
}

/// A tab, as it is listed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listed {
    /// Its number.
    pub no: TabNo,
    /// What its page is called: the page's word.
    pub title: BoundedStr<MAX_TITLE_BYTES>,
    /// Where it is.
    pub address: Address,
    /// The guest opened it.
    pub own: bool,
}

/// Why something was not done.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum No {
    /// The reader did not allow it.
    NotAllowed,
    /// There is no such tab, or none that this guest may know of.
    NoSuchTab,
    /// There is no such thing in the page, or not any more.
    NoSuchElement,
    /// Only http and https addresses are opened.
    BadAddress,
    /// It could not be done, or not in time.
    Failed,
    /// Too much is being asked for at once.
    TooMany,
}

/// What came of something that was asked for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    /// It was done.
    Done,
    /// It was not.
    No(No),
    /// These are the tabs.
    Tabs(Bounded<Listed, MAX_TABS>),
    /// The tab it opened.
    Opened(TabNo),
    /// The next piece of a page's own words, or of what a program in it answered, and
    /// whether it is the last. A page may write anything there.
    Words {
        /// UTF-8, cut anywhere.
        bytes: Piece,
        /// They are the last.
        last: bool,
    },
    /// The next piece of a picture (PNG), and whether it is the last.
    Picture {
        /// The bytes.
        bytes: Piece,
        /// They are the last.
        last: bool,
    },
}

/// What the window says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToMcp {
    /// A program has connected.
    Comes {
        /// The number it has from now on.
        guest: GuestId,
    },
    /// It wrote this.
    Came {
        /// Who.
        guest: GuestId,
        /// What.
        bytes: Piece,
    },
    /// It is gone.
    Left {
        /// Who.
        guest: GuestId,
    },
    /// What came of something it asked for.
    Did {
        /// Who.
        guest: GuestId,
        /// Which.
        act: ActId,
        /// What.
        outcome: Outcome,
    },
}

/// What the process says back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FromMcp {
    /// It has shut itself in. The first thing it says, and that once.
    Up,
    /// To be written to a program.
    Says {
        /// Whom.
        guest: GuestId,
        /// What.
        bytes: Piece,
    },
    /// What a program calls itself, once.
    Called {
        /// Who.
        guest: GuestId,
        /// The name it gave.
        name: BoundedStr<MAX_NAME_BYTES>,
    },
    /// It asks for something. This is answered with [`ToMcp::Did`].
    Asks {
        /// Who.
        guest: GuestId,
        /// The number the answer is to carry.
        act: ActId,
        /// What.
        what: Act,
    },
    /// It does not wait for that any more.
    Forget {
        /// Who.
        guest: GuestId,
        /// Which.
        act: ActId,
    },
    /// What it says makes no sense: hang up.
    HangUp {
        /// On whom.
        guest: GuestId,
    },
}

impl FromMcp {
    /// The guest it is about, if it is about one.
    #[must_use]
    pub fn guest(&self) -> Option<GuestId> {
        match self {
            Self::Up => None,
            Self::Says { guest, .. }
            | Self::Called { guest, .. }
            | Self::Asks { guest, .. }
            | Self::Forget { guest, .. }
            | Self::HangUp { guest } => Some(*guest),
        }
    }
}

impl Message for ToMcp {
    const TAG: u8 = 0xF1;
    const MAX_BYTES: usize = MAX_TABS * (MAX_TITLE_BYTES + MAX_URL_BYTES + 32) + 64;
}

impl Message for FromMcp {
    const TAG: u8 = 0xF2;
    const MAX_BYTES: usize = MAX_PIECE_BYTES + 64;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{decode_frame, encode_frame};

    #[test]
    fn the_largest_of_each_fits() {
        let one = Listed {
            no: TabNo(u64::MAX),
            title: BoundedStr::truncated("t".repeat(MAX_TITLE_BYTES)),
            address: BoundedStr::truncated("a".repeat(MAX_URL_BYTES)),
            own: true,
        };
        let all = ToMcp::Did {
            guest: GuestId(u32::MAX),
            act: ActId(u32::MAX),
            outcome: Outcome::Tabs(Bounded::truncated(vec![one; MAX_TABS])),
        };
        let frame = encode_frame(&all).expect("encode");
        assert_eq!(decode_frame::<ToMcp>(&frame).expect("decode"), all);
        let says = FromMcp::Says {
            guest: GuestId(u32::MAX),
            bytes: Raw::new(vec![1; MAX_PIECE_BYTES]).expect("a piece"),
        };
        let frame = encode_frame(&says).expect("encode");
        assert_eq!(decode_frame::<FromMcp>(&frame).expect("decode"), says);
        let code = FromMcp::Asks {
            guest: GuestId(u32::MAX),
            act: ActId(u32::MAX),
            what: Act::Run(
                TabNo(u64::MAX),
                BoundedStr::truncated("x".repeat(MAX_CODE_BYTES)),
            ),
        };
        let frame = encode_frame(&code).expect("encode");
        assert_eq!(decode_frame::<FromMcp>(&frame).expect("decode"), code);
    }

    #[test]
    fn each_direction_refuses_the_other() {
        let frame = encode_frame(&FromMcp::Up).expect("encode");
        assert!(decode_frame::<ToMcp>(&frame).is_err());
        let left = ToMcp::Left { guest: GuestId(0) };
        let frame = encode_frame(&left).expect("encode");
        assert!(decode_frame::<FromMcp>(&frame).is_err());
    }
}
