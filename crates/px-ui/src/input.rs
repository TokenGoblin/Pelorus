//! What the platform tells the chrome, and what the chrome asks for back.
//!
//! Everything here is plain data. The chrome never calls the platform; it returns
//! [`Effect`]s and the platform layer (ADR 044, `px-display`) carries them out. That
//! is the whole seam: events in, effects out, a `Canvas` for the window to show.

use crate::downloads::DownloadAct;
use crate::geom::{Point, Rect, Size};
use crate::picker::PickerAct;
use crate::places::PlacesTab;
use crate::settings::Setting;
pub use crate::tabs::TabId;

/// A logical key. The platform maps layout-dependent keys to this; the physical
/// scancode is not the chrome's business (the page gets that).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// A character key, lower-cased by the platform (shift is in [`Modifiers`]).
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
    /// `F(5)` is F5.
    F(u8),
    /// One that is held with others, by itself.
    Shift,
    Control,
    Alt,
    Meta,
    /// The one for a menu, beside the space bar. Shift with F10 is the same.
    Menu,
}

impl Key {
    /// Whether it is one of those that are held with others.
    pub fn is_modifier(self) -> bool {
        matches!(self, Key::Shift | Key::Control | Key::Alt | Key::Meta)
    }
}

/// Held modifiers, as physical keys. Which one is the "primary" shortcut
/// modifier differs per OS; see [`PrimaryModifier`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
    pub meta: bool,
}

/// Which modifier carries shortcuts such as "new tab": Control on Windows and
/// Linux, Command (meta) on macOS. Supplied by the platform.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrimaryModifier {
    Ctrl,
    Meta,
}

impl Modifiers {
    pub const NONE: Modifiers = Modifiers {
        shift: false,
        alt: false,
        ctrl: false,
        meta: false,
    };

    /// Only this one.
    #[must_use]
    pub fn only(which: PrimaryModifier) -> Modifiers {
        let ctrl = which == PrimaryModifier::Ctrl;
        Modifiers {
            ctrl,
            meta: !ctrl,
            ..Modifiers::NONE
        }
    }

    pub fn primary(&self, which: PrimaryModifier) -> bool {
        match which {
            PrimaryModifier::Ctrl => self.ctrl,
            PrimaryModifier::Meta => self.meta,
        }
    }
}

/// What there is to say of a press of a key besides which it is. The window asks for none of
/// it; pages do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stroke {
    /// The letter that it types with what is held with it, also when it is not typed because it
    /// is a shortcut.
    pub types: Option<char>,
    /// Where on the keyboard, by the number that PC keyboards have for each key and Linux
    /// goes on from (`KEY_…`). 0 when nobody knows.
    pub place: u8,
    /// It is held down and comes again.
    pub repeats: bool,
}

/// A key and what was held with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    pub key: Key,
    pub mods: Modifiers,
    pub stroke: Stroke,
}

impl KeyEvent {
    /// Whether it asks for the menu that the second button opens.
    #[must_use]
    pub fn wants_menu(&self) -> bool {
        let bare = !self.mods.ctrl && !self.mods.alt && !self.mods.meta;
        bare && (self.key == Key::Menu || (self.key == Key::F(10) && self.mods.shift))
    }

    pub fn new(key: Key) -> KeyEvent {
        KeyEvent {
            key,
            mods: Modifiers::NONE,
            stroke: Stroke::default(),
        }
    }

    pub fn with(key: Key, mods: Modifiers) -> KeyEvent {
        KeyEvent {
            key,
            mods,
            stroke: Stroke::default(),
        }
    }

    #[must_use]
    pub fn by(self, stroke: Stroke) -> KeyEvent {
        KeyEvent { stroke, ..self }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Primary,
    Secondary,
    Middle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerKind {
    Move,
    Down(Button),
    Up(Button),
    /// The pointer left the window.
    Leave,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PointerEvent {
    pub pos: Point,
    pub kind: PointerKind,
    pub mods: Modifiers,
}

impl PointerEvent {
    pub fn new(x: i32, y: i32, kind: PointerKind) -> PointerEvent {
        PointerEvent {
            pos: Point { x, y },
            kind,
            mods: Modifiers::NONE,
        }
    }
}

/// A scroll gesture. `dx`/`dy` are logical pixels, positive meaning "further
/// along" (right, down): the platform converts wheel notches and touchpad
/// deltas, the chrome never sees lines or pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WheelEvent {
    pub pos: Point,
    pub dx: i32,
    pub dy: i32,
    pub mods: Modifiers,
    /// It was a wheel that goes by notches, and by whole ones.
    pub notch: bool,
}

/// How many logical pixels a notch of a wheel is: what sites reckon with.
pub const NOTCH: i32 = 100;

impl WheelEvent {
    pub fn new(x: i32, y: i32, dx: i32, dy: i32) -> WheelEvent {
        WheelEvent {
            pos: Point { x, y },
            dx,
            dy,
            mods: Modifiers::NONE,
            notch: false,
        }
    }
}

/// Which edge or corner of a frameless window a resize grip is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeEdge {
    North,
    South,
    East,
    West,
    NorthEast,
    NorthWest,
    SouthEast,
    SouthWest,
}

/// An input-method composition in progress (not yet committed text).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preedit {
    pub text: String,
}

/// Everything the platform can tell the chrome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// A key was pressed, or repeats.
    Key(KeyEvent),
    /// It was let go. Only pages care.
    KeyUp(KeyEvent),
    /// Committed text (typed characters, or an IME commit), UTF-8.
    Text(String),
    /// The IME's composition changed; `None` ends it without committing.
    Preedit(Option<Preedit>),
    Pointer(PointerEvent),
    /// The answer to [`PlatformEffect::ClipboardRead`].
    Clipboard(String),
    /// Window gained (`true`) or lost (`false`) keyboard focus.
    WindowFocus(bool),
    /// Client area resized, logical pixels.
    Resize(Size),
    /// The dots per inch that the reader has set the screen to have changed (96 is one
    /// logical pixel to one of the screen). Every other event stays in logical pixels.
    Scale(u32),
    /// Wheel or touchpad scroll.
    Wheel(WheelEvent),
    /// Files that the reader brings from another program.
    Files(Brought),
    /// Somebody is there who wants to be told what is in the window
    /// ([`crate::platform::PlatformWindow::tell`]).
    Listened,
    /// They have something in it used.
    Used(crate::tell::Id, crate::tell::Use),
}

/// What the reader does with files that they drag over the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Brought {
    /// They are held over this point. Not every system says so.
    Over(Point, Vec<std::path::PathBuf>),
    /// They are not over the window any more.
    Gone,
    /// They are let go of here.
    LetGo(Point, Vec<std::path::PathBuf>),
}

/// What the chrome did with an event. An unconsumed event belongs to the page
/// (the broker decides which frame, never the page: invariant 1).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub consumed: bool,
    pub effects: Vec<Effect>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorShape {
    Default,
    Text,
    Pointer,
    Busy,
    Cross,
    Move,
    Forbidden,
    /// Over a resize grip of a frameless window, or of something in a page.
    Resize(ResizeEdge),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowAction {
    Close,
    Minimize,
    Maximize,
    /// Come before the others and have the keyboard, as far as the system lets it.
    Front,
    /// Cover the whole screen, or be a window again.
    FullScreen(bool),
}

/// Requests for the platform layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlatformEffect {
    /// Something changed; draw a new frame.
    Redraw,
    SetCursor(CursorShape),
    SetImeAllowed(bool),
    /// Caret rectangle, window coordinates, for IME candidate placement.
    SetImeCursorArea(Rect),
    ClipboardWrite(String),
    /// Asynchronous: the answer arrives as [`Event::Clipboard`].
    ClipboardRead,
    Window(WindowAction),
    /// A frameless window's bar was pressed: hand the pointer to the window
    /// manager to move the window (`_NET_WM_MOVERESIZE`, `WM_NCLBUTTONDOWN`).
    BeginMove,
    /// A resize grip was pressed: the same, to resize from `edge`.
    BeginResize(ResizeEdge),
}

/// Requests for the browser: the chrome states what the user asked for; it does
/// not navigate, close or open anything itself, and it never sends an identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppRequest {
    /// Raw text the user submitted in the address field. The browser decides
    /// whether it is a URL or a search; the chrome does not guess.
    Navigate(String),
    Back,
    Forward,
    Reload,
    Stop,
    NewTab,
    /// The tab that was closed last, again.
    ReopenTab,
    /// Open a window beside this one.
    NewWindow,
    /// Open one that keeps nothing.
    PrivateWindow,
    /// Show the page that says what is kept and what is sent.
    Privacy,
    CloseTab(TabId),
    ActivateTab(TabId),
    /// The strip already shows the new order; the browser should record it.
    MoveTab {
        tab: TabId,
        to: usize,
    },
    /// The overflow button: answer with what is in the menu ([`crate::Chrome::open_menu`]).
    OpenMenu(Rect),
    /// Do this with what the page has where the reader opened the menu
    /// ([`crate::Chrome::open_menu_at`]).
    Here(crate::shortcuts::Here),
    /// Look for this in the page, as it is typed. Empty looks for nothing.
    Find(String),
    /// Go to the next place, or the one before.
    FindStep {
        back: bool,
    },
    FindClosed,
    /// Make the page larger or smaller, or its own size again.
    Zoom(ZoomStep),
    /// Show the settings panel: answer with [`crate::Chrome::set_settings`].
    OpenSettings,
    /// The reader moved a switch in it.
    Set {
        setting: Setting,
        on: bool,
    },
    /// Show this list: answer with [`crate::Chrome::set_places`].
    OpenPlaces(PlacesTab),
    /// Take an address out of a list.
    ForgetPlace {
        tab: PlacesTab,
        url: String,
    },
    /// Call a bookmark this, and put it in this folder; in none when it is empty.
    NameBookmark {
        url: String,
        title: String,
        folder: String,
    },
    /// Forget what is no longer ago than this.
    ForgetHistory(crate::places::Past),
    /// Let the reader pick a file with bookmarks in it.
    ImportBookmarks,
    /// Have the bookmarks as they were before the last import.
    UndoImport,
    /// Put the bookmarks in a file in the downloads folder.
    ExportBookmarks,
    /// Something with a tab that may not be the one in front.
    Tab {
        tab: crate::tabs::TabId,
        act: crate::shortcuts::TabAct,
    },
    /// Bookmark the page, or take its bookmark away.
    ToggleBookmark,
    /// Put the page on paper, in a file.
    Paper,
    /// Let the site of the page have its trackers, or no longer.
    ToggleTrackers,
    /// This is typed in the address field so far: answer with what the reader's own
    /// lists have for it ([`crate::Chrome::set_offers`]).
    Offer(String),
    /// The reader's answer to the question that is there
    /// ([`crate::Chrome::set_question`]).
    Answer(bool),
    /// The reader's answer to what a page says
    /// ([`crate::Chrome::set_saying`]).
    Reply(crate::saying::Reply),
    /// The reader did this in the panel where files are picked
    /// ([`crate::Chrome::set_picker`]).
    Files(PickerAct),
    /// Do this with the file of this number in the downloads panel.
    Download {
        id: u64,
        act: DownloadAct,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZoomStep {
    In,
    Out,
    Reset,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    Platform(PlatformEffect),
    App(AppRequest),
}
