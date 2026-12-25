//! What there is in a page, for programs that use the window for the reader (ADR 100): the
//! words of [`crate::page::FromPage::Heard`].
//!
//! It is what the page says of itself, so whoever has it takes it for that: names may be
//! anything, a parent may not be there, and places may be anywhere. Keys are the page's own and
//! mean nothing outside of it.

use serde::{Deserialize, Serialize};

use crate::page::{ShortText, WordText};

/// The most things in one message. Of a longer page there are several.
pub const MAX_THINGS: usize = 1024;
/// The most that are said to be gone in one message.
pub const MAX_GONE: usize = 4096;

/// What something is.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Kind {
    Document,
    Dialog,
    Group,
    Main,
    Navigation,
    Search,
    Form,
    Region,
    /// Of this level.
    Heading(u8),
    Text,
    Picture,
    Link,
    Button,
    Field,
    Check,
    Radio,
    Choice,
    List,
    Item,
    Table,
    Row,
    Cell,
    Head,
    Tabs,
    Tab,
    Bar,
    Menu,
    MenuItem,
    Slider,
    Stepper,
    Progress,
    Tree,
    TreeItem,
    Line,
    Status,
}

/// How something stands that is on, off, or neither.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Tri {
    Off,
    On,
    Partly,
}

/// How much something says, of how much, in thousandths.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, PartialEq, Eq)]
pub struct Amount {
    /// It says this.
    pub now: i64,
    /// It could say this little,
    pub least: i64,
    /// and this much.
    pub most: i64,
}

/// What is so of a thing: one bit for each.
#[derive(Serialize, Deserialize, Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Marks(pub u32);

impl Marks {
    /// A press on it does something.
    pub const PRESSED: u32 = 1;
    /// It can have the keyboard.
    pub const STOP: u32 = 1 << 1;
    /// It cannot be used now.
    pub const OFF: u32 = 1 << 2;
    /// What is in it cannot be changed.
    pub const FIXED: u32 = 1 << 3;
    /// What is typed in it is not for others, and not said.
    pub const SECRET: u32 = 1 << 4;
    /// It has to be filled in.
    pub const NEEDED: u32 = 1 << 5;
    /// What is in it is not what is asked for.
    pub const WRONG: u32 = 1 << 6;
    /// What changes in it is worth saying.
    pub const LIVE: u32 = 1 << 7;
    /// And at once.
    pub const URGENT: u32 = 1 << 8;

    /// Whether this one is there.
    #[must_use]
    pub fn has(self, one: u32) -> bool {
        self.0 & one == one
    }
}

/// One thing in the page.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Thing {
    /// Which, for as long as it is there. Not 0.
    pub key: u64,
    /// What it is in: 0 for the document.
    pub parent: u64,
    /// Which of what is in that, from 0.
    pub at: u32,
    /// What it is.
    pub kind: Kind,
    /// What it is called, or its words.
    pub name: WordText,
    /// What else there is to say of it.
    pub about: ShortText,
    /// What is in a field, or what is chosen.
    pub value: Option<WordText>,
    /// Where, in pixels from the top left of the page area: x, y, width and height. Nothing
    /// for what takes up no room.
    pub place: Option<[i32; 4]>,
    /// For what can be on.
    pub check: Option<Tri>,
    /// For what opens.
    pub open: Option<bool>,
    /// For one of several.
    pub chosen: Option<bool>,
    /// For what says how much.
    pub amount: Option<Amount>,
    /// For the field that is typed in: what is chosen of its value, from where it began to where
    /// the caret is, in characters.
    pub caret: Option<[u32; 2]>,
    /// What else is so.
    pub is: Marks,
}

/// What somebody has something in a page do, for the reader.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Use {
    /// A press on it.
    Press,
    /// Have the keyboard.
    Focus,
    /// Come into sight.
    Show,
    /// Have this in it.
    Fill(WordText),
    /// Be this much, in thousandths.
    Amount(i64),
}
