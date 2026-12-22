//! User-visible strings of the browser chrome (`px-ui`).
//!
//! `crates/px-ui/CLAUDE.md`: every user-visible string comes from px-brand, no
//! literals. Plain words, no exclamation marks (`docs/brand/guide.md`). None of
//! these names the product, so a rename does not touch them.

/// Label of the "this page runs in a sandbox" chip (`ui-direction.md`).
pub const ISOLATED: &str = "Isolated";
/// Address field placeholder.
pub const ADDRESS_PLACEHOLDER: &str = "Enter an address";
/// Title shown for a tab that has none yet.
pub const NEW_TAB_TITLE: &str = "New tab";
/// Typographic ellipsis appended to a truncated title.
pub const ELLIPSIS: &str = "\u{2026}";

/// The find bar and the overflow menu.
pub const FIND: &str = "Find in page";
/// What opens a folded section of a page that does not say itself.
pub const DETAILS: &str = "Details";
pub const NOT_FOUND: &str = "Not found";
pub const PREVIOUS: &str = "Previous";
pub const NEXT: &str = "Next";
pub const ZOOM: &str = "Zoom";

/// The settings panel. What is said about a switch names what it costs as plainly as
/// what it gives, and does not change with how it stands (ADR 055).
pub const SETTINGS: &str = "Settings";
pub const ON: &str = "On";
pub const OFF: &str = "Off";
pub const REMEMBER_SITES: &str = "Remember sites after closing";
pub const REMEMBER_SITES_ABOUT: &str = "Sites you open can keep you signed in, across all of \
     their own pages, and can tell that you have been there before. Their cookies are saved \
     in a file on this computer, which is not encrypted yet. Turning this off deletes the \
     file and signs you out.";
pub const SETTINGS_ELSEWHERE: &str = "Another window is open. Settings can be changed in the \
     one that was opened first.";
pub const SETTINGS_PRIVATE: &str = "This window keeps nothing, so there is nothing to change.";
pub const SETTINGS_UNREADABLE: &str = "The folder for settings cannot be used, so nothing is \
     kept.";
pub const SETTINGS_NOT_SAVED: &str = "This could not be saved. Nothing has changed.";
pub const SETTINGS_NOT_DELETED: &str = "The file is no longer used but could not be deleted. \
     That is tried again the next time you open a window.";

/// Accessible names and tooltips of the controls.
pub const BACK: &str = "Back";
pub const FORWARD: &str = "Forward";
pub const RELOAD: &str = "Reload";
pub const STOP: &str = "Stop loading";
pub const MORE: &str = "More";
pub const NEW_TAB: &str = "New tab";
pub const CLOSE_TAB: &str = "Close tab";
pub const WINDOW_CLOSE: &str = "Close window";
pub const WINDOW_MINIMIZE: &str = "Minimize window";
pub const WINDOW_MAXIMIZE: &str = "Maximize window";
