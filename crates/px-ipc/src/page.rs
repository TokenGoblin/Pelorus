//! The page vocabulary (ADR 057): what the window asks of the process that holds a
//! page, and what comes back.
//!
//! [`ToPage`] travels broker to content process, [`FromPage`] back, each under its own
//! direction tag.
//!
//! # Whose bytes are hostile
//!
//! Everything in a [`FromPage`] was written by a process that has read a site's markup,
//! styles, pictures and fonts, and may be the site's by now. So it can only ever *ask*
//! (for a subresource, for a link to be followed, for the clipboard's text) or *show*
//! (pixels, a title, a cursor). It names no address it is at, no site and no tab. What
//! is asked for is decided on the other side, with facts that side has: which document
//! the network answered with, and that document's policy.
//!
//! Every variable field checks its declared length against its own cap before a byte of
//! it is stored, like the rest of this crate.
//!
//! # A page number is a reference
//!
//! One process may hold several documents (a tab's history), so messages say which.
//! The number was chosen by the window. The receiver of a [`FromPage`] checks that the
//! channel it came from holds that page, and ends a process that names another's.
//!
//! # In step
//!
//! The window ends what it has to say with a [`ToPage::Tick`]; the process answers with
//! [`FromPage::Tock`] once it has done all of that and shown what came of it. The window
//! has one tick on its way at a time, so a slow page is asked for less, not for more.

use std::fmt;

use serde::de::{SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::Message;
use crate::gpu::Bounded;
use crate::heard::{MAX_GONE, MAX_THINGS, Thing, Use};
use crate::script::BoundedStr;

/// Most bytes in one [`Raw`]: longer things arrive in several.
pub const MAX_CHUNK_BYTES: usize = 1 << 20;
/// Most pixels, along either edge, that a page is asked to draw.
pub const MAX_EDGE: u16 = 16_384;
/// Longest address a page may ask for.
pub const MAX_URL_BYTES: usize = 64 << 10;
/// Longest text that is copied, pasted or typed at once.
pub const MAX_TEXT_BYTES: usize = 1 << 20;
/// Longest body of a form.
pub const MAX_BODY_BYTES: usize = 2 << 20;
/// The most a page sends at once, in all its pieces.
pub const MAX_SENT_BYTES: usize = 60 << 20;
/// Longest title.
pub const MAX_TITLE_BYTES: usize = 4 << 10;
/// Longest cookie a script may set.
pub const MAX_COOKIE_BYTES: usize = 8 << 10;
/// Longest thing that is looked for in a page, and longest selection reported.
pub const MAX_FIND_BYTES: usize = 1 << 10;
/// Longest the headers of a request or an answer are together.
pub const MAX_HEADERS_BYTES: usize = 64 << 10;
/// Most boxes of a page whose scroll positions are remembered.
pub const MAX_BOXES: usize = 1024;

/// Bytes that travel as they are.
///
/// `Bounded<u8, MAX>` means the same and encodes the same; this one is copied whole and
/// not element by element, which matters for the pixels of a window.
#[derive(Default, Clone, PartialEq, Eq)]
pub struct Raw<const MAX: usize>(Vec<u8>);

impl<const MAX: usize> Raw<MAX> {
    /// Wrap bytes, or hand them back if there are more than `MAX`.
    pub fn new(bytes: Vec<u8>) -> Result<Self, Vec<u8>> {
        if bytes.len() > MAX {
            Err(bytes)
        } else {
            Ok(Self(bytes))
        }
    }

    /// The bytes.
    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }

    /// Take them.
    pub fn into_vec(self) -> Vec<u8> {
        self.0
    }
}

impl<const MAX: usize> fmt::Debug for Raw<MAX> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Raw({} bytes)", self.0.len())
    }
}

impl<const MAX: usize> Serialize for Raw<MAX> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.0.len() > MAX {
            return Err(serde::ser::Error::custom("bytes exceed their bound"));
        }
        serializer.serialize_bytes(&self.0)
    }
}

struct RawVisitor<const MAX: usize>;

impl<'de, const MAX: usize> Visitor<'de> for RawVisitor<MAX> {
    type Value = Raw<MAX>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "at most {MAX} bytes")
    }

    fn visit_bytes<E: serde::de::Error>(self, bytes: &[u8]) -> Result<Self::Value, E> {
        if bytes.len() > MAX {
            return Err(E::custom("bytes exceed their bound"));
        }
        Ok(Raw(bytes.to_vec()))
    }

    // A self-describing format may hand them over as a sequence.
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut out = Vec::new();
        while let Some(b) = seq.next_element()? {
            if out.len() >= MAX {
                return Err(serde::de::Error::custom("bytes exceed their bound"));
            }
            out.push(b);
        }
        Ok(Raw(out))
    }
}

impl<'de, const MAX: usize> Deserialize<'de> for Raw<MAX> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_bytes(RawVisitor::<MAX>)
    }
}

/// A piece of something longer.
pub type Chunk = Raw<MAX_CHUNK_BYTES>;
/// An address, a reference to one, or something else a page wrote about that long.
pub type UrlText = BoundedStr<MAX_URL_BYTES>;
/// Text the reader types, copies or pastes.
pub type LongText = BoundedStr<MAX_TEXT_BYTES>;
/// The title of a page.
pub type TitleText = BoundedStr<MAX_TITLE_BYTES>;
/// A cookie, as a script writes it.
pub type CookieText = BoundedStr<MAX_COOKIE_BYTES>;

/// The name or the value of something that a site's scripts keep.
pub type ItemText = BoundedStr<MAX_BODY_BYTES>;

/// Which of the two places that a site's scripts keep things in.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq)]
pub enum Store {
    /// The tab's (`sessionStorage`).
    Tab,
    /// The site's (`localStorage`).
    Site,
}

/// What a script did to what is kept.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Keep {
    /// Keep this.
    Set {
        /// Its name.
        name: ItemText,
        /// The value. Together they fit in [`MAX_BODY_BYTES`].
        value: ItemText,
    },
    /// Not any more.
    Remove {
        /// Its name.
        name: ItemText,
    },
    /// Nothing at all.
    Clear,
}
/// How long what a page says to the reader may be, and the answer.
pub const MAX_WORD_BYTES: usize = 8 << 10;
/// What a page says to the reader in a panel of the window, or the answer.
pub type WordText = BoundedStr<MAX_WORD_BYTES>;

/// What a page wants of the reader before it goes on.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq)]
pub enum Wants {
    /// That they have seen it (`alert`).
    Nothing,
    /// A yes or a no (`confirm`).
    Word,
    /// Some text (`prompt`).
    Text,
}

/// What is looked for, or selected.
pub type ShortText = BoundedStr<MAX_FIND_BYTES>;

/// Why a page is told something of a database.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Shelved {
    /// It asked for all that is in it.
    Whole,
    /// Another page did that.
    Others,
    /// The page's oldest [`FromPage::Shelve`] has had its turn. What it heard of others
    /// before was done before.
    Yours,
}

/// The headers of a request or an answer: `name:value` and a line feed for each. Neither
/// has one of those in it.
pub type HeaderLines = Raw<MAX_HEADERS_BYTES>;

impl HeaderLines {
    /// Nothing when they are too long together, or one of them cannot be a header.
    #[must_use]
    pub fn of(headers: &[(String, Vec<u8>)]) -> Option<HeaderLines> {
        let mut out = Vec::new();
        for (name, value) in headers {
            let odd = |b: &u8| matches!(b, 0 | b'\r' | b'\n');
            if name.contains([':', '\0', '\r', '\n']) || value.iter().any(odd) {
                return None;
            }
            out.extend_from_slice(name.as_bytes());
            out.push(b':');
            out.extend_from_slice(value);
            out.push(b'\n');
        }
        Raw::new(out).ok()
    }

    /// Each of them. What is no header is left out.
    #[must_use]
    pub fn headers(&self) -> Vec<(String, Vec<u8>)> {
        let lines = self.as_slice().split(|b| *b == b'\n');
        lines
            .filter_map(|line| {
                let at = line.iter().position(|b| *b == b':')?;
                let (name, value) = line.split_at_checked(at)?;
                let name = String::from_utf8(name.to_vec()).ok()?;
                Some((name, value.get(1..)?.to_vec()))
            })
            .collect()
    }
}

/// The number of a page, chosen by the window.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PageId(pub u64);

/// The number of something a page needs, chosen by the page.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NeedId(pub u32);

/// How the bytes of a document are shown.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq)]
pub enum Shown {
    /// HTML.
    Page,
    /// Text in lines, as it is.
    Text,
    /// A picture and nothing else.
    Picture,
    /// Nothing: it is the script of a worker, which runs with no document.
    Work {
        /// It is a module.
        module: bool,
        /// The bytes are it. Otherwise it is to be fetched from where the page is.
        here: bool,
    },
}

/// What references in a document are relative to, and who is asked for them.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Base {
    /// Nothing: a page of ours, whole as it is.
    None,
    /// An http(s) address. The document has a policy, which it asks for
    /// ([`Need::Policy`]) before it uses anything of its own.
    Web(UrlText),
    /// The path of a file on this computer.
    File(UrlText),
}

/// The beginning of a document. Its bytes follow as [`ToPage::Body`].
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Opening {
    /// How it is shown.
    pub shown: Shown,
    /// The `Content-Type` it came with, for its character set.
    pub content_type: Option<ShortText>,
    /// What it is relative to.
    pub base: Base,
    /// What it is called if it does not say.
    pub name: TitleText,
    /// The origin of its scripts; `None` when that is nobody's but its own.
    pub scripts_of: Option<UrlText>,
    /// When it is in a frame of another page: what its scripts may know of that.
    pub within: Option<Within>,
    /// A script of another page opened its window, and the two may still reach each other:
    /// the name that was given to the window.
    pub opened: Option<ShortText>,
    /// Its `Refresh` header: where it leads by itself after a while.
    pub leads_on: Option<ShortText>,
}

/// The most frames of one page that have a page in them.
pub const MAX_FRAMES: usize = 256;
/// The most places in front of a frame that are told one by one.
pub const MAX_COVERS: usize = 64;

/// What a page in a frame is told of the page around it: nearly nothing.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Within {
    /// The name of the frame (`window.name`).
    pub name: ShortText,
    /// How many pages there are around it.
    pub depth: u8,
    /// All of them came over a connection that nobody on the way could change.
    pub safe: bool,
    /// Its text was in the page around it, so it has no address.
    pub written: bool,
    /// The page around it, and the frame there, when that is of its own origin and in its
    /// process: the two may do with each other what they like.
    pub of: Option<(PageId, FrameNo)>,
    /// It is not to scroll (`scrolling=no`).
    pub still: bool,
}

/// A frame of a page, by the number its process gave it.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FrameNo(pub u32);

/// One of the windows a page can reach, as the page sees it.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Whom {
    /// Its own.
    Own,
    /// So many around it: the first is the one it is in.
    Around(u8),
    /// One in it.
    Frame(FrameNo),
    /// One that has sent it a message ([`ToPage::Posted`]).
    Known(u32),
    /// A new one, for the reader.
    Beside,
    /// One that a script of the page opened ([`FromPage::Open`]), by the number it gave it.
    Opened(u32),
    /// The one with the script that opened this one ([`Opening::opened`]).
    Opener,
    /// The one among all in the tab that has the name of the last [`FromPage::Calls`], or a new
    /// one.
    Called,
}

/// What a frame is to have in it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Inside {
    /// Nothing.
    Nothing,
    /// The page at this address, which is whole.
    Address(UrlText),
    /// This page, relative to what the page around it is (`srcdoc`).
    Written(LongText),
    /// A worker, which nobody sees.
    Work(Box<Work>),
    /// An empty page, which the process of the page around it has made already, because a
    /// script there looked into it.
    Own,
}

/// A worker that a page wants.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Work {
    /// Where its script is, which is of the page's own origin.
    pub url: UrlText,
    /// The script, when the page has it already; it is then relative to `url`.
    pub text: Option<ItemText>,
    /// It is a module.
    pub module: bool,
}

/// A frame, as the markup has it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct FrameSaid {
    /// What is in it.
    pub inside: Inside,
    /// `sandbox`.
    pub sandbox: Option<ShortText>,
    /// `referrerpolicy`.
    pub policy: ShortText,
    /// `name`.
    pub name: ShortText,
    /// `scrolling=no`.
    pub still: bool,
}

/// Whole pixels of a page area: x, y, width and height.
pub type Pixels = (i32, i32, u16, u16);

/// Where a frame is in the picture of its page.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Placed {
    /// Which.
    pub frame: FrameNo,
    /// All of it.
    pub area: Pixels,
    /// The part that shows.
    pub seen: Pixels,
    /// How solid it is.
    pub alpha: u8,
    /// Something is drawn over it: [`FromPage::Over`].
    pub over: bool,
    /// What the pointer meets in front of it, or that it goes through all of it.
    pub covers: Option<Bounded<Pixels, MAX_COVERS>>,
}

/// How far everything in a page is scrolled: the page, and each box in it by the number
/// of its element.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Scrolled {
    /// The page, across and down.
    pub document: (i32, i32),
    /// The boxes that were scrolled.
    pub boxes: Bounded<(u32, i32, i32), MAX_BOXES>,
}

impl Default for Scrolled {
    fn default() -> Self {
        Self {
            document: (0, 0),
            boxes: Bounded::truncated(Vec::new()),
        }
    }
}

/// Held modifiers.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    /// Shift.
    pub shift: bool,
    /// Alt.
    pub alt: bool,
    /// Control.
    pub ctrl: bool,
    /// The Windows or Command key.
    pub meta: bool,
}

/// What there is to say of a press of a key besides which it is.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Stroke {
    /// The letter that it types with what is held with it.
    pub types: Option<char>,
    /// Where on the keyboard, by the number that PC keyboards have for each key and Linux
    /// goes on from. 0 when nobody knows.
    pub place: u8,
    /// It is held down and comes again.
    pub repeats: bool,
}

/// A key.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Key {
    Char(char),
    Enter,
    Escape,
    Backspace,
    Delete,
    Tab,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    F(u8),
    /// One that is held with others, by itself.
    Shift,
    Control,
    Alt,
    Meta,
    /// The one for a menu.
    Menu,
}

/// What the pointer did.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq)]
pub enum Pointer {
    /// It moved.
    Move,
    /// The first button was pressed.
    Down,
    /// It was let go.
    Up,
    /// The pointer left the page.
    Leave,
}

/// A button of the pointer other than the first.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq)]
pub enum Other {
    /// The one in the middle: a link is opened in a tab behind.
    Middle,
    /// The one for a menu.
    Second,
}

/// What the reader has done with the text of a page from the window's menu.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq)]
pub enum Edit {
    /// Put what is selected on the clipboard, and take it out of the field.
    Cut,
    /// Put what is selected on the clipboard.
    Copy,
    /// Put what is on the clipboard into the field.
    Paste,
    /// Select all.
    All,
}

/// What is where the reader pressed the second button. Whatever a page says is there, the
/// reader sees the menu that it makes, and where they pressed is the window's to know.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct Beneath {
    /// Where the link there goes.
    pub link: Option<UrlText>,
    /// Where the picture there is from.
    pub picture: Option<UrlText>,
    /// Some text is selected, there or elsewhere.
    pub chosen: bool,
    /// It is a field for text, and this is whether it can be changed.
    pub field: Option<bool>,
}

/// What a page is told of a file that the reader picked for it. Where it is, is not.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct FileFacts {
    /// Its name.
    pub name: TitleText,
    /// Its media type, by its name; empty when nobody knows.
    pub kind: ShortText,
    /// When it was changed, in milliseconds since 1970.
    pub modified_ms: i64,
}

/// Something the reader did in the page. Points are pixels from its top left.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Input {
    /// A key was pressed.
    Key(Key, Mods, Stroke),
    /// It was let go.
    KeyUp(Key, Mods, Stroke),
    /// Text was typed.
    Text(LongText),
    /// An input method is composing, or has stopped.
    Compose(Option<ShortText>),
    /// The clipboard's text, which the page asked for.
    Paste(LongText),
    /// The pointer.
    Pointer(Pointer, (i32, i32), Mods),
    /// Another button than the first was pressed and let go at a point.
    Press(Other, (i32, i32), Mods),
    /// The reader took this from the window's menu.
    Edit(Edit),
    /// The wheel, at a point, by so many pixels across and down.
    Wheel((i32, i32), (i32, i32), Mods),
    /// The reader pressed somewhere outside of the page.
    Elsewhere,
    /// As [`Input::Wheel`], of a wheel that goes by notches: the page comes there in a moment
    /// and not at once.
    Notch((i32, i32), (i32, i32), Mods),
    /// As [`Input::Wheel`], of a page that goes on by itself: no wheel was turned, and the page
    /// hears of none.
    Drift((i32, i32), (i32, i32)),
}

/// Where the wheel was turned, how far, and what was held down.
pub type Turn = ((i32, i32), (i32, i32), Mods);

impl Input {
    /// Where the wheel was turned, how far, and what was held down, if this is about that.
    #[must_use]
    pub fn turn(&self) -> Option<Turn> {
        match self {
            Self::Wheel(at, by, mods) | Self::Notch(at, by, mods) => Some((*at, *by, *mods)),
            Self::Drift(at, by) => Some((*at, *by, Mods::default())),
            _ => None,
        }
    }
}

/// What the window would have a page do for a program that the reader lets use it
/// (ADR 078). The page is not told whom it is for.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum GuestAsk {
    /// Say what is in it, in words, and give what can be used in it a number.
    Read,
    /// Have what had this number the last time pressed.
    Press(u32),
    /// Run this program, and say what it comes to.
    Run(LongText),
}

/// How a page is to be drawn.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq)]
pub struct Look {
    /// The size of the page area.
    pub size: (u16, u16),
    /// How large the page is shown, in percent.
    pub zoom: u16,
    /// What the reader types goes to it.
    pub active: bool,
}

/// One of the fonts of this computer, by the number the broker gave it.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct FaceId(pub u32);

/// A face a generic family has on this computer.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq)]
pub struct GenericFace {
    /// Which of the six generic families, in the order of `px_layout::fontset`.
    pub family: u8,
    /// Thousandths of the CSS weight.
    pub weight: i32,
    /// Whether it slants.
    pub italic: bool,
    /// The face.
    pub face: FaceId,
}

/// The most files that a page is told of at once.
pub const MAX_OFFERED: usize = 256;

/// What the reader does with files that they hold over a page.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq)]
pub enum Offer {
    /// They are there.
    Over,
    /// They are elsewhere now.
    Gone,
    /// They are let go of.
    LetGo,
}

/// Broker to content process.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum ToPage {
    /// The first message, and only the first.
    Begin {
        /// The generic families of this computer. None in tests, which draw with the
        /// fonts that are built in.
        generics: Bounded<GenericFace, 64>,
        /// There are other fonts to ask for ([`FromPage::FindFace`]).
        others: bool,
        /// The key that carries shortcuts is Command and not Control.
        command: bool,
        /// What the process draws its random numbers from.
        seed: u64,
        /// The time now, in milliseconds since 1970: the process has no clock of its own
        /// but one that counts.
        now_ms: i64,
    },
    /// A new page. Nothing of it is shown until it can be read.
    Open {
        /// Its number.
        page: PageId,
        /// What it is.
        opening: Opening,
    },
    /// More of its bytes.
    Body {
        /// The page.
        page: PageId,
        /// The bytes.
        bytes: Chunk,
        /// They are the last.
        last: bool,
    },
    /// More of something it needed.
    Part {
        /// The page.
        page: PageId,
        /// What it asked for.
        need: NeedId,
        /// The bytes.
        bytes: Chunk,
        /// They are the last. For a question (see [`Need`]) an answer without bytes is a
        /// yes.
        last: bool,
    },
    /// The beginning of what a script of it asked for ([`Need::Fetch`]). The body follows
    /// as [`ToPage::Part`], even when there is none.
    Head {
        /// The page.
        page: PageId,
        /// What it asked for.
        need: NeedId,
        /// What there is to say of it.
        head: Box<Head>,
    },
    /// It cannot have that.
    Missing {
        /// The page.
        page: PageId,
        /// What it asked for.
        need: NeedId,
    },
    /// The page in one of its frames is there, or there will be none.
    Framed {
        /// The page.
        page: PageId,
        /// The frame.
        frame: FrameNo,
    },
    /// This window is not there any more, or never was, or is none that the page may reach
    /// now: one that it opened, or that opened it.
    Closed {
        /// The page.
        page: PageId,
        /// Which.
        whom: Whom,
    },
    /// A script of another page has sent it a message.
    Posted {
        /// The page.
        page: PageId,
        /// How to answer.
        reply_to: Whom,
        /// The origin of the other page, which the window knows; empty for one that has
        /// none.
        of: UrlText,
        /// The message (`px_script`'s copy of a value), or the end of it: what does not fit
        /// was said before ([`ToPage::Sent`]).
        data: Raw<MAX_BODY_BYTES>,
    },
    /// Make do with what is here: the reader stopped it.
    Stop {
        /// The page.
        page: PageId,
    },
    /// Draw it like this from now on, or, with `None`, not at all until told.
    Show {
        /// The page.
        page: PageId,
        /// How.
        look: Option<Look>,
    },
    /// Put it at this place, and then where `fragment` points, if anywhere.
    Place {
        /// The page.
        page: PageId,
        /// How far things are scrolled; `None` leaves them.
        scrolled: Option<Scrolled>,
        /// The part of an address after `#`.
        fragment: Option<UrlText>,
    },
    /// The reader went back or forward to another place in the history that is this same
    /// page.
    Travel {
        /// The page.
        page: PageId,
        /// The address of that place.
        address: UrlText,
        /// The number it had in [`FromPage::Moved`], if the page made it.
        mark: Option<u32>,
    },
    /// The reader left it, and may come back to it as it is: nothing in it goes on until
    /// then.
    Sleep {
        /// The page.
        page: PageId,
        /// They left; otherwise they are back.
        asleep: bool,
    },
    /// The site's cookies as a script of the page may see them now.
    Cookies {
        /// The page.
        page: PageId,
        /// All of them, `name=value` with `; ` between.
        cookies: LongText,
    },
    /// Another page of the site changed what they keep.
    Kept {
        /// The page.
        page: PageId,
        /// Where.
        store: Store,
        /// What it did.
        change: Keep,
        /// The address of the other.
        by: UrlText,
    },
    /// Something of a database that the scripts of the site keep, and that the page asked
    /// for with [`FromPage::Shelf`].
    Shelf {
        /// The page.
        page: PageId,
        /// The database.
        name: ShortText,
        /// Why it is told.
        why: Shelved,
        /// What is done to it, in the form that pages gave it.
        steps: Raw<MAX_BODY_BYTES>,
        /// Nothing more of this comes.
        last: bool,
    },
    /// Another page of the site said this on a channel.
    Broadcast {
        /// The page.
        page: PageId,
        /// The channel.
        name: ShortText,
        /// What.
        data: Raw<MAX_BODY_BYTES>,
    },
    /// The page's oldest [`FromPage::Keep`] for this place has had its turn. What it heard
    /// of others before was done before.
    HadItsTurn {
        /// The page.
        page: PageId,
        /// Where.
        store: Store,
    },
    /// The reader did something in it.
    Input {
        /// The page.
        page: PageId,
        /// What.
        input: Input,
    },
    /// Something for a program, answered with [`FromPage::Told`].
    Guest {
        /// The page.
        page: PageId,
        /// What.
        ask: GuestAsk,
    },
    /// The files the reader picked after [`FromPage::Choose`], one after the other.
    Picked {
        /// The page.
        page: PageId,
        /// Another file begins with this.
        begins: Option<FileFacts>,
        /// What comes next of it.
        bytes: Chunk,
        /// That is all. Nothing was picked when nothing began.
        last: bool,
    },
    /// The reader turned the wheel by so many pixels across and down, at a point, while the
    /// page keeps the window waiting. It is said again as [`Input::Wheel`] in its turn: this
    /// is so that the page can be shown further down while its script goes on.
    Ahead {
        /// The page.
        page: PageId,
        /// Where the pointer is.
        point: (i32, i32),
        /// How far.
        by: (i32, i32),
    },
    /// Look for this in it.
    Find {
        /// The page.
        page: PageId,
        /// What; empty for nothing.
        what: ShortText,
    },
    /// Go to the next place, or the one before.
    FindStep {
        /// The page.
        page: PageId,
        /// The one before.
        back: bool,
    },
    /// Stop looking.
    FindEnd {
        /// The page.
        page: PageId,
        /// Leave the place that was shown selected.
        select: bool,
    },
    /// The answer to [`FromPage::Asks`], ahead of its turn: the process waits for it and
    /// does nothing else.
    Answers {
        /// The page.
        page: PageId,
        /// The number of the question.
        number: u32,
        /// What the reader wrote, or nothing much with a yes. `None` is a no.
        answer: Option<WordText>,
    },
    /// The page is not coming back.
    Close {
        /// The page.
        page: PageId,
    },
    /// That is all for now. See the module documentation.
    Tick(u32),
    /// The answer to [`FromPage::FindFace`].
    Face(Option<FaceId>),
    /// The answer to [`FromPage::ReadFace`]: more of the file, and whether it is the end.
    FaceBytes {
        /// The bytes; none at all for a face there is not.
        bytes: Chunk,
        /// They are the last.
        last: bool,
    },
    /// The reader is about to leave it for good, as it is. It says with
    /// [`FromPage::Stays`] whether they are to be asked first.
    Leaves {
        /// The page.
        page: PageId,
    },
    /// The reader holds files of another program over it. The page hears how many and of what
    /// kind, and says whether it would take them ([`FromPage::Takes`]). They come with
    /// [`ToPage::Picked`], if it does and the reader has let go of them.
    Offered {
        /// The page.
        page: PageId,
        /// Where.
        point: (i32, i32),
        /// What kind each is of, as its name says it.
        kinds: Bounded<ShortText, MAX_OFFERED>,
        /// What the reader does with them.
        offer: Offer,
    },
    /// Put it on paper and say it with [`FromPage::Printed`].
    Paper {
        /// The page.
        page: PageId,
        /// As it was when it asked ([`FromPage::Print`]); otherwise as it is.
        asked: bool,
    },
    /// A part of what is posted to it next ([`ToPage::Posted`]), which has the rest.
    Sent {
        /// The page.
        page: PageId,
        /// What.
        bytes: Chunk,
    },
    /// It has the lock that it asked for ([`FromPage::Lock`]), or it has it not: none was
    /// free, or another page took it.
    Locked {
        /// The page.
        page: PageId,
        /// What the page calls it.
        number: u32,
        /// It has it.
        got: bool,
    },
    /// The answer to [`FromPage::Locks`].
    Locks {
        /// The page.
        page: PageId,
        /// Those that there are, or the first of them.
        all: Vec<LockThere>,
    },
    /// Somebody wants to hear what is in it, and what changes, or not any more (ADR 100). The
    /// answers are [`FromPage::Heard`].
    Listen {
        /// The page.
        page: PageId,
        /// Whether.
        on: bool,
    },
    /// They have something of what they heard used.
    Use {
        /// The page.
        page: PageId,
        /// Which.
        key: u64,
        /// How.
        how: Use,
    },
    /// Where the keyboard is now, of the pages that are in each other in a tab (ADR 103).
    /// Whether the window has it is not told.
    Keys {
        /// The page.
        page: PageId,
        /// Where.
        keys: Keys,
    },
    /// The reader has pressed Tab, and this page is where it goes on: the answer to
    /// [`FromPage::Tabbed`] of another.
    Tabbed {
        /// The page.
        page: PageId,
        /// Backwards.
        back: bool,
        /// It comes into the page. Otherwise it goes on from the frame that has the keyboard.
        begins: bool,
    },
    /// Look for this in it, which is in a frame of the page that the reader looks at, and show
    /// none of the places as the one to go on from.
    FindBeside {
        /// The page.
        page: PageId,
        /// What.
        what: ShortText,
    },
    /// Show this one of the places.
    FindAt {
        /// The page.
        page: PageId,
        at: FindAt,
    },
    /// Have what is so far down in a frame in sight: [`FromPage::Shows`] of the page in it.
    InSight {
        /// The page.
        page: PageId,
        frame: FrameNo,
        top: i32,
        high: i32,
    },
    /// The page that is opened next with the number `opens` goes into the window that this page
    /// opened ([`FromPage::Open`]), by the number it gave that, and is of its origin: the two may
    /// do with each other what they like. The first is the empty one that this page has made.
    Near {
        /// The page.
        page: PageId,
        opens: PageId,
        number: u32,
    },
    /// Which frames are in the page so many around this one, of those that have a page of this
    /// one's origin. The others are not told of.
    Beside {
        /// The page, which is in a frame.
        page: PageId,
        around: u8,
        all: Bounded<Beside, MAX_FRAMES>,
    },
    /// Something has come into the window that this page opened by this number, and it is none of
    /// this process: the empty page that this one has made for it is not in it any more.
    Left {
        /// The page.
        page: PageId,
        number: u32,
    },
    /// Where in the history of its tab the page is, as far as it may know: how many places are
    /// before this one, and how many there are. However many of others there are one after
    /// another, they are one.
    Places {
        /// The page.
        page: PageId,
        at: u32,
        all: u32,
    },
}

/// A page beside another in the same tab, of its origin and in its process.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Beside {
    /// Which.
    pub page: PageId,
    /// How the other knows it ([`Whom::Known`]); `None` for the other itself.
    pub known: Option<u32>,
    /// The name of its frame.
    pub name: ShortText,
}

/// How much of an answer a script may see. The other side has taken the rest away.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq)]
pub enum Seen {
    /// Its own site's.
    Own,
    /// What another site lets it see.
    Shared,
    /// That there was one.
    Nothing,
    /// That it leads elsewhere, which it asked not to be taken to.
    Elsewhere,
}

/// What a script is told of an answer.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Head {
    /// How much of it that is.
    pub seen: Seen,
    /// The status.
    pub status: u16,
    /// The address it came from in the end.
    pub url: UrlText,
    /// It is not the one that was asked.
    pub redirected: bool,
    /// The headers.
    pub headers: HeaderLines,
    /// Its body comes bit by bit, and nobody waits for the end of it.
    pub goes_on: bool,
}

/// Whom a script asks (Fetch, "request mode").
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum FetchMode {
    SameOrigin,
    NoCors,
    Cors,
}

/// Whether cookies go with it.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum FetchCredentials {
    Omit,
    SameOrigin,
    Include,
}

/// What to do when the answer is elsewhere.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum FetchRedirect {
    Follow,
    Error,
    Manual,
}

/// What a page says to a server that it talks with.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Word {
    Text,
    Binary,
    /// More of the message that the last one began.
    More,
    /// That it is done.
    Close,
    /// That it is there, to a server that has asked.
    Pong,
}

/// Whether what the site was answered before will do.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum FetchCache {
    Default,
    NoStore,
    Reload,
    NoCache,
    ForceCache,
    OnlyIfCached,
}

/// Where a request says it comes from. The other side has the last word.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum FetchReferrer {
    /// The page, as its policy has it.
    Page,
    /// Nowhere.
    Nobody,
    /// Another address of its site.
    Address(UrlText),
}

/// What a script asks for.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Fetch {
    /// `GET` and the like.
    pub method: ShortText,
    /// The address.
    pub url: UrlText,
    /// The headers the script gave it.
    pub headers: HeaderLines,
    /// The body.
    pub body: Raw<MAX_BODY_BYTES>,
    /// Whom it asks.
    pub mode: FetchMode,
    /// Whether with cookies.
    pub credentials: FetchCredentials,
    /// What a redirect does.
    pub redirect: FetchRedirect,
    /// Where it says it comes from.
    pub referrer: FetchReferrer,
    /// A referrer policy of its own; empty for the page's.
    pub policy: ShortText,
    /// What the body has to add up to; empty for anything.
    pub integrity: ShortText,
    /// The script is told how the sending goes, which a site of its own may let it know
    /// only when it says so first.
    pub watched: bool,
    /// Whether an answer from before will do.
    pub cache: FetchCache,
    /// The script can use an answer while it comes ([`Head::goes_on`]).
    pub live: bool,
}

/// What a script that is fetched is to be.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq)]
pub enum ReadAs {
    /// A classic script.
    Script,
    /// A module. Its server has to call it a script, and the answer comes with a
    /// [`ToPage::Head`] that says where it was in the end.
    Module,
    /// A module that is data. The same holds, but that it is JSON.
    Json,
    /// The script of a worker. Its server has to call it a script.
    Work,
}

/// What a page may need.
///
/// The first five are fetched. The others are questions about the document, which whoever
/// loaded it answers.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Need {
    /// The stylesheet at this address. Answered with a [`ToPage::Head`] first, that says
    /// where it was in the end and whether the page's scripts may read it. With it whether it
    /// is asked for as another site may refuse it, and then whether with cookies
    /// (`crossorigin`).
    Sheet(UrlText, Option<bool>),
    /// The picture. Asked for and answered as a sheet is.
    Picture(UrlText, Option<bool>),
    /// The font.
    Font(UrlText),
    /// The script, or a module of one.
    Script {
        /// Where it is.
        url: UrlText,
        /// What its element says to be known by.
        nonce: Option<ShortText>,
        /// What its element says it adds up to; empty for nothing.
        integrity: ShortText,
        /// It is asked for as another site may refuse it, and then whether with cookies
        /// (`crossorigin`).
        cors: Option<bool>,
        /// It was in the markup, not put there by another script.
        parsed: bool,
        /// What it is to be.
        read_as: ReadAs,
    },
    /// What a script of the page asked for. Answered with a [`ToPage::Head`] first.
    Fetch(Box<Fetch>),
    /// To talk with the server at this `ws` or `wss` address, about one of these, which have
    /// commas between them. Answered with a [`ToPage::Head`] once it agrees, that names the
    /// one it chose. What it says from then on follows as [`ToPage::Part`] as it comes, and
    /// what the page says is a [`FromPage::Say`].
    Talk {
        /// Where it is.
        url: UrlText,
        /// What about.
        protocols: ShortText,
    },
    /// What the site lets this document use: its `Content-Security-Policy`, one policy
    /// to a line. The process follows it for what it has in itself already (an inline
    /// style, a `data:` picture). What it asks for is checked again on the other side,
    /// whatever it makes of this.
    Policy,
    /// The site's cookies, as a script may see them.
    Cookies,
    /// What its scripts have kept, for the tab and for the site
    /// (`px_websec::storage::Area::to_bytes`, one after the other). A page that is of no
    /// site cannot have it, nor keep anything.
    Kept,
    /// What are its references relative to, if its `<base>` says this? The answer is the
    /// address.
    Base(UrlText),
}

/// The shape of the pointer.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Cursor {
    Default,
    Text,
    Hand,
    /// It has to be waited for.
    Busy,
    Cross,
    /// Something can be moved about.
    Move,
    /// This cannot be pressed.
    Forbidden,
    /// Something can be made wider.
    Across,
    /// Something can be made higher.
    UpDown,
    /// Both, towards the bottom right.
    Falling,
    /// Both, towards the top right.
    Rising,
}

/// Where a form's content goes.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum SendAs {
    /// In the address.
    Query(LongText),
    /// In the body.
    Body {
        /// Its type.
        content_type: ShortText,
        /// The body.
        bytes: Raw<MAX_BODY_BYTES>,
    },
}

/// One of the places where something was found in a page.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq)]
pub enum FindAt {
    /// None: it is in another page.
    Nothing,
    First,
    Last,
}

/// What the find bar says.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// Which one is shown, from 1; 0 for none.
    pub at: u32,
    /// How many there are.
    pub of: u32,
    /// There are more than were counted.
    pub more: bool,
}

/// Content process to broker.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum FromPage {
    /// It needs something.
    Needs {
        /// The page.
        page: PageId,
        /// The number the answer is to carry.
        id: NeedId,
        /// What.
        need: Need,
    },
    /// It does not need that any more.
    Forget {
        /// The page.
        page: PageId,
        /// What it asked for.
        need: NeedId,
    },
    /// Say this to the server that it talks with ([`Need::Talk`]).
    Say {
        /// The page.
        page: PageId,
        /// Which talk.
        need: NeedId,
        /// What it is.
        word: Word,
        /// The message ends with it.
        last: bool,
        /// What is said.
        bytes: Chunk,
    },
    /// It can be read now, and has been drawn if it is shown.
    Ready {
        /// The page.
        page: PageId,
    },
    /// It has everything it asked for, or knows that it will not get it.
    Whole {
        /// The page.
        page: PageId,
        /// How many pictures it has.
        pictures: u32,
    },
    /// What it is called.
    Title {
        /// The page.
        page: PageId,
        /// The title; empty for none.
        title: TitleText,
    },
    /// Rows of the picture of it, top to bottom, four bytes a pixel.
    Rows {
        /// The page.
        page: PageId,
        /// The first row.
        y: u16,
        /// The pixels, whole rows of [`Look::size`]'s width.
        pixels: Chunk,
    },
    /// The rows sent since the last of these are a picture of this size. Those that were
    /// not sent are as they were; after a change of size all are.
    Drawn {
        /// The page.
        page: PageId,
        /// Its width and height.
        size: (u16, u16),
    },
    /// How far things are scrolled.
    At {
        /// The page.
        page: PageId,
        /// How far.
        scrolled: Scrolled,
    },
    /// The pointer looks like this over it.
    Cursor {
        /// The page.
        page: PageId,
        /// The shape.
        cursor: Cursor,
    },
    /// Whether text is typed in it, and where the caret is: x, y and height.
    Typing {
        /// The page.
        page: PageId,
        /// The caret.
        caret: Option<(i32, i32, i32)>,
    },
    /// Whether any of its text is selected, and what, if that is short.
    Selected {
        /// The page.
        page: PageId,
        /// Something is.
        any: bool,
        /// What.
        text: Option<ShortText>,
    },
    /// What came of looking; `None` when nothing is looked for.
    Found {
        /// The page.
        page: PageId,
        /// How many.
        found: Option<Found>,
    },
    /// The reader copied this.
    Copy {
        /// The page.
        page: PageId,
        /// The text.
        text: LongText,
    },
    /// A script opens a window and goes on having to do with it.
    Open {
        /// The page.
        page: PageId,
        /// What it calls that window from now on ([`Whom::Opened`]).
        number: u32,
        /// Where it goes.
        address: UrlText,
        /// The name it gets (`window.name`).
        name: ShortText,
    },
    /// A script has a window closed: its own, or one that it opened.
    Close {
        /// The page.
        page: PageId,
        /// Which.
        whom: Whom,
    },
    /// The reader pressed the second button in it ([`Input::Press`]), and the page leaves the
    /// menu to the window: this is what there is to offer.
    Menu {
        /// The page.
        page: PageId,
        /// What is there.
        what: Box<Beneath>,
    },
    /// The reader pasted: the page would have the clipboard's text.
    Paste {
        /// The page.
        page: PageId,
    },
    /// What came of a [`ToPage::Guest`], in the order that they were asked.
    Told {
        /// The page.
        page: PageId,
        /// The next piece of what there is to say (UTF-8, cut anywhere).
        bytes: Chunk,
        /// It is the last.
        last: bool,
        /// It could be done.
        fine: bool,
    },
    /// The reader pressed on a field for files: the page would have some of them.
    Choose {
        /// The page.
        page: PageId,
        /// More than one will do.
        many: bool,
        /// What kinds, as `accept` says it.
        accept: ShortText,
    },
    /// A part of what the page sends next, whose own message has the rest.
    Sends {
        /// The page.
        page: PageId,
        /// What.
        bytes: Chunk,
    },
    /// The reader followed a link.
    Follow {
        /// The page.
        page: PageId,
        /// The link as it is written.
        href: UrlText,
        /// The window it is for.
        into: Whom,
        /// What is there is to be saved, under this name if it is not empty.
        save: Option<ShortText>,
    },
    /// The reader would have a file that the page made itself. What does not fit was said
    /// before, with [`FromPage::Sends`].
    Save {
        /// The page.
        page: PageId,
        /// What it is to be called, as the page says it; empty for no name.
        name: ShortText,
        /// What kind of file it is.
        kind: ShortText,
        /// The end of it.
        bytes: Raw<MAX_BODY_BYTES>,
    },
    /// The reader sent a form.
    Submit {
        /// The page.
        page: PageId,
        /// Where to, as it is written; empty for the page itself.
        action: UrlText,
        /// What.
        send: SendAs,
        /// The window the answer is for.
        into: Whom,
    },
    /// A script of the page goes somewhere else. The reader may have done nothing.
    Go {
        /// The page.
        page: PageId,
        /// Where to, whole.
        address: UrlText,
        /// In place of this page in the history, and not after it.
        replace: bool,
        /// Which window goes there.
        whom: Whom,
    },
    /// A frame is there, or is to have something else in it.
    Frame {
        /// The page.
        page: PageId,
        /// The frame.
        frame: FrameNo,
        /// What the markup says of it.
        said: Box<FrameSaid>,
    },
    /// A frame is gone, and what was in it.
    Unframe {
        /// The page.
        page: PageId,
        /// The frame.
        frame: FrameNo,
    },
    /// Where the frames are in the next picture, bottom first. Those that are not among
    /// them are not to be seen.
    Frames {
        /// The page.
        page: PageId,
        /// Where.
        places: Bounded<Placed, MAX_FRAMES>,
    },
    /// Rows of what the page draws over a frame, from the first that shows: four bytes a
    /// pixel, the colours times the last. They are of the next picture.
    Over {
        /// The page.
        page: PageId,
        /// The frame.
        frame: FrameNo,
        /// The first row.
        y: u16,
        /// The pixels, whole rows of [`Placed::seen`]'s width.
        pixels: Chunk,
    },
    /// The wheel was turned over a page in a frame, which cannot be scrolled further: this
    /// much is left of it.
    Unscrolled {
        /// The page.
        page: PageId,
        /// How far.
        by: (i32, i32),
    },
    /// A script sends another window a message.
    Post {
        /// The page.
        page: PageId,
        /// Which.
        whom: Whom,
        /// The origin it is meant for, `*` for any, `/` for the page's own.
        meant_for: ShortText,
        /// The message, or the end of it: what does not fit was said before
        /// ([`FromPage::Sends`]).
        data: Raw<MAX_BODY_BYTES>,
    },
    /// A script would have the page loaded again.
    Reload {
        /// The page.
        page: PageId,
    },
    /// A script goes back or forward in the history.
    Travel {
        /// The page.
        page: PageId,
        /// How far; back when it is less than nothing.
        by: i32,
    },
    /// The page says that it is at another address of its own site now, without having
    /// been left.
    Moved {
        /// The page.
        page: PageId,
        /// The address, whole.
        address: UrlText,
        /// In place of the one it was at.
        replace: bool,
        /// What it will know this place by when the reader comes back to it
        /// ([`ToPage::Travel`]).
        mark: u32,
    },
    /// Whether anything is going on in it that may lead to a new picture, or to
    /// anything else it has to say, with nothing being done to it.
    Astir {
        /// The page.
        page: PageId,
        /// It is; otherwise it is still until then.
        astir: bool,
    },
    /// A script set a cookie.
    SetCookie {
        /// The page.
        page: PageId,
        /// The cookie, as `Set-Cookie` has it.
        cookie: CookieText,
    },
    /// A script keeps something, or does not any more.
    Keep {
        /// The page.
        page: PageId,
        /// Where.
        store: Store,
        /// What.
        change: Keep,
    },
    /// The page wants all that is in a database, and to hear what other pages do to it.
    Shelf {
        /// The page.
        page: PageId,
        /// The database.
        name: ShortText,
    },
    /// A script of the page did this to a database that the page has.
    Shelve {
        /// The page.
        page: PageId,
        /// The database.
        name: ShortText,
        /// What.
        steps: Raw<MAX_BODY_BYTES>,
        /// Nothing more comes of what was done at once.
        last: bool,
    },
    /// Tell the other open pages of the site this, on a channel. The window knows which
    /// those are.
    Broadcast {
        /// The page.
        page: PageId,
        /// The channel.
        name: ShortText,
        /// What.
        data: Raw<MAX_BODY_BYTES>,
    },
    /// Say this to the reader. The process waits for [`ToPage::Answers`].
    Asks {
        /// The page.
        page: PageId,
        /// Which question of the process this is.
        number: u32,
        /// What of the reader it wants.
        wants: Wants,
        /// What it says.
        text: WordText,
        /// The answer that is there already.
        given: WordText,
    },
    /// The answer to [`ToPage::Tick`].
    Tock(u32),
    /// Which face has this character? The process waits for [`ToPage::Face`].
    FindFace {
        /// The character.
        c: char,
        /// It is to be bold.
        bold: bool,
        /// It is to slant.
        italic: bool,
    },
    /// The file of a face. The process waits for [`ToPage::FaceBytes`].
    ReadFace(FaceId),
    /// It wants to be heard before the reader leaves it, or no more.
    Holds {
        /// The page.
        page: PageId,
        /// It does.
        holds: bool,
    },
    /// The answer to [`ToPage::Leaves`].
    Stays {
        /// The page.
        page: PageId,
        /// The reader is to be asked first.
        stays: bool,
    },
    /// Whether it would take the files that are held over it, when that is another answer than
    /// before; and always once the reader has let go of them.
    Takes {
        /// The page.
        page: PageId,
        /// It would, or does.
        takes: bool,
        /// They have been let go of.
        last: bool,
    },
    /// A script says where what is typed is to go, which counts only among pages that may do
    /// with each other what they like, and in the frames of the one that has it.
    Focus {
        /// The page.
        page: PageId,
        /// Where.
        to: Focus,
    },
    /// A script would have it put on paper. Whether that is done is for the window to say,
    /// with [`ToPage::Paper`].
    Print {
        /// The page.
        page: PageId,
    },
    /// It is on paper: the answer to [`ToPage::Paper`]. What does not fit was said before,
    /// with [`FromPage::Sends`].
    Printed {
        /// The page.
        page: PageId,
        /// What the file is to be called; empty for no name.
        name: ShortText,
        /// The end of a PDF file; nothing when there is none to be had.
        bytes: Raw<MAX_BODY_BYTES>,
    },
    /// A script would have one of the locks of the site, which the window answers with
    /// [`ToPage::Locked`].
    Lock {
        /// The page.
        page: PageId,
        /// What the page calls it.
        number: u32,
        /// The lock.
        name: ShortText,
        /// Others may have it too that say so.
        shared: bool,
        /// How.
        wish: LockWish,
    },
    /// It is done with that one, or does not wait for it any more.
    Unlock {
        /// The page.
        page: PageId,
        /// Which.
        number: u32,
    },
    /// Which locks are there in the site? The answer is [`ToPage::Locks`].
    Locks {
        /// The page.
        page: PageId,
    },
    /// What there is in it, or what has changed since it last said so ([`ToPage::Listen`]).
    Heard {
        /// The page.
        page: PageId,
        /// All that was said before does not count any more.
        begins: bool,
        /// What there is, or is another now.
        things: Bounded<Thing, MAX_THINGS>,
        /// The keys of what is not there any more.
        gone: Bounded<u64, MAX_GONE>,
        /// What has the keyboard; 0 is nothing.
        focus: u64,
        /// No more of this follows.
        last: bool,
    },
    /// Tab leads out of the page (ADR 103).
    Tabbed {
        /// The page.
        page: PageId,
        /// Into what is in this frame, or to the page around.
        to: Option<FrameNo>,
        /// Backwards.
        back: bool,
    },
    /// Rows of the picture of it are as others were in the last one, further up or down: of a
    /// page that is scrolled these are most. Before the [`FromPage::Rows`] of the same picture,
    /// one after the other.
    Slid {
        /// The page.
        page: PageId,
        /// The first of them.
        y: u16,
        /// How many there are.
        rows: u16,
        /// How much further down they were.
        by: i16,
    },
    /// The name that it means with [`Whom::Called`], which is of no frame of its own.
    Calls {
        /// The page.
        page: PageId,
        /// What it says.
        name: ShortText,
    },
    /// How much of its address goes along with a request (Referrer Policy).
    Refers {
        /// The page.
        page: PageId,
        /// The policy's name.
        policy: ShortText,
        /// With all that it asks for from here on, and not only with what it says next.
        all: bool,
    },
    /// What the find bar shows in it is this far down in what is seen of it, and this high.
    Shows {
        /// The page.
        page: PageId,
        top: i32,
        high: i32,
    },
    /// The reader pressed the middle button in it where there is no link, and it can be
    /// scrolled from there.
    Adrift {
        /// The page.
        page: PageId,
    },
    /// As [`FromPage::Menu`], when the reader asked for the menu with the keyboard: only the
    /// page knows where that is.
    MenuAt {
        /// The page.
        page: PageId,
        /// Where in the page area what has the keyboard is.
        at: (i32, i32),
        /// What is there.
        what: Box<Beneath>,
    },
    /// The pointer or the keyboard is on another link than before, or on none: this is where it
    /// leads, for the reader to see before they go.
    Leads {
        /// The page.
        page: PageId,
        /// As a page writes it, or nothing.
        to: Option<UrlText>,
    },
    /// The process waits for what comes of this need, which is said next, and hears nothing
    /// else until then.
    Waits {
        /// The page.
        page: PageId,
        /// Which.
        need: NeedId,
    },
    /// What comes into a window from now on is not to know who opened it (`opener = null`): the
    /// one that this page opened by this number, or the page's own.
    Apart {
        /// The page.
        page: PageId,
        number: Option<u32>,
    },
}

/// How a page would have a lock ([`FromPage::Lock`]).
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq)]
pub enum LockWish {
    /// When it is its turn.
    Wait,
    /// Now or not at all.
    IfFree,
    /// Now, whoever has it.
    Take,
}

/// One of the locks of a site ([`ToPage::Locks`]).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct LockThere {
    /// The lock.
    pub name: ShortText,
    /// Others may have it too that say so.
    pub shared: bool,
    /// Somebody has it; else they wait.
    pub held: bool,
    /// Which of the pages of the site that are open, from 0.
    pub whose: u32,
}

/// Where the keyboard is, as a page is told ([`ToPage::Keys`]).
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq)]
pub enum Keys {
    /// In the page itself.
    Own,
    /// In what is in this frame.
    In(FrameNo),
    /// In a page that is not in it.
    Away,
}

/// Where a page would have the keyboard ([`FromPage::Focus`]).
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq)]
pub enum Focus {
    /// To itself.
    Own,
    /// To what is in this frame.
    Frame(FrameNo),
    /// It stays where it was before the reader pressed something in the page: what they
    /// pressed does not take it.
    Before,
}

impl FromPage {
    /// The page it is about, if it is about one.
    #[must_use]
    pub fn page(&self) -> Option<PageId> {
        match self {
            Self::Needs { page, .. }
            | Self::Forget { page, .. }
            | Self::Say { page, .. }
            | Self::Save { page, .. }
            | Self::Ready { page }
            | Self::Whole { page, .. }
            | Self::Title { page, .. }
            | Self::Slid { page, .. }
            | Self::Rows { page, .. }
            | Self::Drawn { page, .. }
            | Self::At { page, .. }
            | Self::Cursor { page, .. }
            | Self::Typing { page, .. }
            | Self::Selected { page, .. }
            | Self::Found { page, .. }
            | Self::Copy { page, .. }
            | Self::Paste { page }
            | Self::Menu { page, .. }
            | Self::Open { page, .. }
            | Self::Close { page, .. }
            | Self::Choose { page, .. }
            | Self::Told { page, .. }
            | Self::Sends { page, .. }
            | Self::Follow { page, .. }
            | Self::Submit { page, .. }
            | Self::Go { page, .. }
            | Self::Frame { page, .. }
            | Self::Unframe { page, .. }
            | Self::Calls { page, .. }
            | Self::Refers { page, .. }
            | Self::Frames { page, .. }
            | Self::Over { page, .. }
            | Self::Unscrolled { page, .. }
            | Self::Post { page, .. }
            | Self::Reload { page }
            | Self::Travel { page, .. }
            | Self::Moved { page, .. }
            | Self::Astir { page, .. }
            | Self::Broadcast { page, .. }
            | Self::Lock { page, .. }
            | Self::Unlock { page, .. }
            | Self::Locks { page }
            | Self::Heard { page, .. }
            | Self::Shelf { page, .. }
            | Self::Shelve { page, .. }
            | Self::Asks { page, .. }
            | Self::Shows { page, .. }
            | Self::Adrift { page }
            | Self::MenuAt { page, .. }
            | Self::Leads { page, .. }
            | Self::Waits { page, .. }
            | Self::Apart { page, .. }
            | Self::Holds { page, .. }
            | Self::Stays { page, .. }
            | Self::Takes { page, .. }
            | Self::Focus { page, .. }
            | Self::Tabbed { page, .. }
            | Self::Print { page }
            | Self::Printed { page, .. }
            | Self::Keep { page, .. }
            | Self::SetCookie { page, .. } => Some(*page),
            Self::Tock(_) | Self::FindFace { .. } | Self::ReadFace(_) => None,
        }
    }
}

/// Which process a page goes to: pages of one site opened from one tab share one, and
/// no others do. The window works it out from the address that answered.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Home {
    /// The tab.
    pub group: u64,
    /// The site; empty for pages of ours.
    pub site: String,
}

/// What became of the pages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum News {
    /// A page said this. It is about a page that its process holds.
    Said(FromPage),
    /// The process of this page is gone, and the page with it.
    Gone(PageId),
}

/// The window's end of the processes that hold its pages.
///
/// Nothing here waits for a page but [`Pages::wait`], which has a limit.
pub trait Pages {
    /// Begin a page. Its bytes are to follow.
    fn open(&mut self, page: PageId, home: &Home, opening: Opening);
    /// Say something about a page to the process that has it.
    fn tell(&mut self, message: ToPage);
    /// That is all for now: have it done.
    fn flush(&mut self);
    /// What came back since the last time.
    fn news(&mut self) -> Vec<News>;
    /// Whether a page has done everything it was told, and that has been handed over.
    fn is_settled(&self, page: PageId) -> bool;
    /// Wait until something comes back, but no longer than this.
    fn wait(&mut self, at_most: std::time::Duration);
    /// Why no page can be shown on this computer, if that is so.
    fn trouble(&self) -> Option<String> {
        None
    }
}

impl Message for ToPage {
    const TAG: u8 = 0xE1;
    const MAX_BYTES: usize = MAX_BODY_BYTES + (256 << 10);
}

impl ToPage {
    /// The page it is about, if it is about one.
    #[must_use]
    pub fn page(&self) -> Option<PageId> {
        match self {
            Self::Open { page, .. }
            | Self::Body { page, .. }
            | Self::Part { page, .. }
            | Self::Head { page, .. }
            | Self::Missing { page, .. }
            | Self::Framed { page, .. }
            | Self::Posted { page, .. }
            | Self::Closed { page, .. }
            | Self::Near { page, .. }
            | Self::Left { page, .. }
            | Self::Places { page, .. }
            | Self::Beside { page, .. }
            | Self::Stop { page }
            | Self::Show { page, .. }
            | Self::Place { page, .. }
            | Self::Travel { page, .. }
            | Self::Cookies { page, .. }
            | Self::Broadcast { page, .. }
            | Self::Locked { page, .. }
            | Self::Locks { page, .. }
            | Self::Listen { page, .. }
            | Self::Use { page, .. }
            | Self::Keys { page, .. }
            | Self::Tabbed { page, .. }
            | Self::Shelf { page, .. }
            | Self::Kept { page, .. }
            | Self::HadItsTurn { page, .. }
            | Self::Answers { page, .. }
            | Self::Sleep { page, .. }
            | Self::Leaves { page }
            | Self::Paper { page, .. }
            | Self::Sent { page, .. }
            | Self::Offered { page, .. }
            | Self::Input { page, .. }
            | Self::Guest { page, .. }
            | Self::Picked { page, .. }
            | Self::Ahead { page, .. }
            | Self::Find { page, .. }
            | Self::FindStep { page, .. }
            | Self::FindEnd { page, .. }
            | Self::FindBeside { page, .. }
            | Self::FindAt { page, .. }
            | Self::InSight { page, .. }
            | Self::Close { page } => Some(*page),
            Self::Begin { .. } | Self::Tick(_) | Self::Face(_) | Self::FaceBytes { .. } => None,
        }
    }
}

impl Message for FromPage {
    const TAG: u8 = 0xE2;
    const MAX_BYTES: usize = MAX_BODY_BYTES + (256 << 10);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{IpcError, decode_frame, encode_frame};

    #[test]
    fn raw_bytes_encode_as_a_bounded_sequence_does() {
        let bytes = vec![0, 1, 200, 255];
        let raw = postcard::to_allocvec(&Raw::<8>::new(bytes.clone()).unwrap()).unwrap();
        let seq = postcard::to_allocvec(&Bounded::<u8, 8>::new(bytes).unwrap()).unwrap();
        assert_eq!(raw, seq);
        assert!(postcard::from_bytes::<Raw<3>>(&raw).is_err());
        assert!(Raw::<3>::new(vec![0; 4]).is_err());
    }

    #[test]
    fn the_largest_pieces_fit_in_a_message() {
        let page = PageId(u64::MAX);
        let full = ToPage::Part {
            page,
            need: NeedId(u32::MAX),
            bytes: Raw::new(vec![255; MAX_CHUNK_BYTES]).unwrap(),
            last: true,
        };
        let frame = encode_frame(&full).unwrap();
        assert_eq!(decode_frame::<ToPage>(&frame).unwrap(), full);
        let form = FromPage::Submit {
            page,
            action: UrlText::new("x".repeat(MAX_URL_BYTES)).unwrap(),
            send: SendAs::Body {
                content_type: ShortText::new("t".repeat(MAX_FIND_BYTES)).unwrap(),
                bytes: Raw::new(vec![1; MAX_BODY_BYTES]).unwrap(),
            },
            into: Whom::Frame(FrameNo(u32::MAX)),
        };
        let frame = encode_frame(&form).unwrap();
        assert_eq!(decode_frame::<FromPage>(&frame).unwrap(), form);
        let url = UrlText::new("x".repeat(MAX_URL_BYTES)).unwrap();
        let short = ShortText::new("t".repeat(MAX_FIND_BYTES)).unwrap();
        let headers = HeaderLines::new(vec![b'h'; MAX_HEADERS_BYTES]).unwrap();
        let fetch = FromPage::Needs {
            page,
            id: NeedId(u32::MAX),
            need: Need::Fetch(Box::new(Fetch {
                method: short.clone(),
                url: url.clone(),
                headers,
                body: Raw::new(vec![1; MAX_BODY_BYTES]).unwrap(),
                mode: FetchMode::Cors,
                credentials: FetchCredentials::Include,
                redirect: FetchRedirect::Manual,
                referrer: FetchReferrer::Address(url),
                policy: short.clone(),
                integrity: short,
                watched: true,
                cache: FetchCache::NoCache,
                live: true,
            })),
        };
        let say = FromPage::Say {
            page,
            need: NeedId(u32::MAX),
            word: Word::More,
            last: true,
            bytes: Chunk::new(vec![1; MAX_CHUNK_BYTES]).unwrap(),
        };
        let frame = encode_frame(&say).unwrap();
        assert_eq!(decode_frame::<FromPage>(&frame).unwrap(), say);
        let frame = encode_frame(&fetch).unwrap();
        assert_eq!(decode_frame::<FromPage>(&frame).unwrap(), fetch);
    }

    #[test]
    fn headers_come_out_as_they_went_in() {
        let all = vec![
            ("X-Own".to_owned(), b"a: b\xFF".to_vec()),
            ("Empty".to_owned(), Vec::new()),
        ];
        assert_eq!(HeaderLines::of(&all).unwrap().headers(), all);
        for (name, value) in [
            ("a:b", &b"c"[..]),
            ("a\n", b""),
            ("a", b"b\nc: d"),
            ("a", b"\r"),
        ] {
            let all = [(name.to_owned(), value.to_vec())];
            assert_eq!(HeaderLines::of(&all), None, "{name:?}");
        }
        let long = [("a".to_owned(), vec![b'x'; MAX_HEADERS_BYTES])];
        assert_eq!(HeaderLines::of(&long), None);
        // What nobody would write is nothing.
        let odd = HeaderLines::new(b"none\n\xFF:x\n:y\n".to_vec()).unwrap();
        assert_eq!(odd.headers(), [(String::new(), b"y".to_vec())]);
    }

    #[test]
    fn neither_direction_is_taken_for_the_other() {
        let frame = encode_frame(&ToPage::Tick(1)).unwrap();
        assert!(matches!(
            decode_frame::<FromPage>(&frame),
            Err(IpcError::Malformed)
        ));
    }
}
