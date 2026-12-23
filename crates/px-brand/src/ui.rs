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

/// Said where a page was, when the process that held it is gone.
pub const PAGE_LOST: &str = "This page stopped working, so it was closed. Reload to open it \
     again.";
/// Why no page can be shown at all.
pub const NO_READER: &str = "Pages cannot be shown, because a part of the browser is missing. \
     Installing it again brings that back.";
pub const NO_SANDBOX: &str = "Pages are not opened, because this computer does not let them be \
     kept away from your files.";
/// Why a page did not come, when what reads for the window is gone.
pub const READER_LOST: &str = "The part of the browser that reads what sites send stopped \
     working. Reload to try again.";
pub const TOO_MANY_PAGES: &str = "Too many pages are open to show another. Closing a tab makes \
     room.";

/// The find bar and the overflow menu.
pub const FIND: &str = "Find in page";
/// What opens a folded section of a page that does not say itself.
pub const DETAILS: &str = "Details";
pub const NOT_FOUND: &str = "Not found";
pub const PREVIOUS: &str = "Previous";
pub const NEXT: &str = "Next";
pub const ZOOM: &str = "Zoom";

/// Picking files for a page.
pub const WANTS_FILE: &str = " asks for a file";
pub const WANTS_FILES: &str = " asks for files";
pub const THIS_PAGE: &str = "This page";
pub const FILES_ABOUT: &str = "It gets the files you choose, with their names and dates, and nothing \
     else from this computer. A photo can say where it was taken.";
pub const NO_FILES: &str = "There is nothing here that it can use.";
pub const FOLDER_UNREADABLE: &str = "This folder cannot be opened.";
pub const TOO_LARGE_TO_SEND: &str = "This is too large to send, so nothing was sent.";
pub const FILES_TOO_LARGE: &str = "Together those are too large to give to a page.";
pub const FILE_UNREADABLE: &str = "A file could not be read, so nothing was given to the page.";
pub const FOLDER_ABOVE: &str = "Up";
pub const EVERY_KIND: &str = "Show every kind of file";
pub const ONLY_THESE_KINDS: &str = "Show only what it asks for";
pub const PICK: &str = "Choose";

/// Bookmarks and history.
pub const BOOKMARKS: &str = "Bookmarks";
pub const HISTORY: &str = "History";
pub const ADD_BOOKMARK: &str = "Bookmark this page";
pub const REMOVE_BOOKMARK: &str = "Remove bookmark";
pub const FORGET_ALL: &str = "Forget all";
/// Where each is kept, which is said in the list itself.
pub const BOOKMARKS_KEPT: &str = "Saved in a file on this computer, which is not encrypted \
     yet.";
pub const NO_BOOKMARKS: &str = "None yet. The ones you make are saved in a file on this \
     computer, which is not encrypted yet.";
pub const HISTORY_PASSING: &str = "Kept only until you close this window.";
pub const HISTORY_KEPT: &str = "Kept in a file on this computer after you close the window. \
     You can turn that off in Settings.";
pub const BOOKMARKS_PRIVATE: &str = "This window keeps nothing, so it has no bookmarks.";
pub const BOOKMARKS_ELSEWHERE: &str = "Another window is open. Bookmarks can be seen and \
     changed in the one that was opened first.";
pub const BOOKMARKS_UNREADABLE: &str = "The bookmarks could not be read. They have been left \
     as they are.";
pub const BOOKMARKS_NOT_SAVED: &str = "The last change could not be saved, so it will be gone \
     when you close this window.";

/// The settings panel. What is said about a switch names what it costs as plainly as
/// what it gives, and does not change with how it stands (ADR 055).
pub const SETTINGS: &str = "Settings";
pub const ON: &str = "On";
pub const OFF: &str = "Off";
pub const REMEMBER_SITES: &str = "Remember sites after closing";
pub const REMEMBER_SITES_ABOUT: &str = "Sites you open can keep you signed in after you \
     close the window, and can tell that you have been there before. Their cookies are saved \
     in a file on this computer, which is not encrypted yet. While this is off, sites forget \
     you when you close the window. Turning it off deletes the file and signs you out now.";
pub const KEEP_HISTORY: &str = "Keep history after closing";
pub const KEEP_HISTORY_ABOUT: &str = "Pages you have been to can be found again from the \
     address bar next time. They are saved in a file on this computer, which is not \
     encrypted yet, so whoever can use your account here can read it. Turning this off \
     deletes the file and empties the list.";
pub const BLOCK_TRACKERS: &str = "Block trackers and ads";
pub const BLOCK_TRACKERS_ABOUT: &str = "What a page wants from companies known for following \
     people from site to site is not loaded, and links lose the marks that say who sent you. \
     Now and then a page misses something it needs. The menu can then allow one site \
     everything until you close this window.";
/// The same for one site, in the menu.
pub const ALLOW_TRACKERS: &str = "Allow trackers on this site";
pub const STOP_TRACKERS: &str = "Block trackers on this site";
pub const SETTINGS_ELSEWHERE: &str = "Another window is open. Settings can be changed in the \
     one that was opened first.";
pub const SETTINGS_PRIVATE: &str = "This window keeps nothing, so there is nothing to change.";
pub const SETTINGS_UNREADABLE: &str = "The folder for settings cannot be used, so nothing is \
     kept.";
pub const SETTINGS_NOT_SAVED: &str = "This could not be saved. Nothing has changed.";
pub const SETTINGS_NOT_DELETED: &str = "The file is no longer used but could not be deleted. \
     That is tried again the next time you open a window.";

/// The downloads panel.
pub const DOWNLOADS: &str = "Downloads";
pub const NO_DOWNLOADS: &str = "Nothing saved yet";
pub const KEEP: &str = "Keep";
pub const DISCARD: &str = "Discard";
/// Why the reader is asked before a file is kept.
pub const CAN_RUN: &str = "It can run programs on this computer";
pub const COULD_BE_CHANGED: &str = "It came unprotected and could be altered";
/// How a file that is not saved ended.
pub const SAVE_STOPPED: &str = "Stopped";
pub const SAVE_CUT_OFF: &str = "The connection ended before all of it came";
pub const SAVE_REFUSED: &str = "The site did not send it";
pub const SAVE_DISK_FULL: &str = "There is no room for it on the disk";
pub const SAVE_NOT_ALLOWED: &str = "The downloads folder cannot be written to";
pub const SAVE_FAILED: &str = "It could not be written to the disk";

/// Where a file that was saved is.
#[must_use]
pub fn saved_in(folder: &str) -> String {
    format!("Saved in {folder}")
}

/// How much of a file has come, of how much if that is known.
#[must_use]
pub fn so_far(done: u64, of: Option<u64>) -> String {
    match of {
        Some(n) => format!("{} of {}", size(done), size(n)),
        None => size(done),
    }
}

/// A size in the units files are sold in, with one digit after the point up to ten.
#[must_use]
pub fn size(bytes: u64) -> String {
    if bytes < 1000 {
        return format!("{bytes} bytes");
    }
    let mut unit = 1000u64;
    let mut names = ["KB", "MB", "GB", "TB"].iter();
    let mut name = names.next().unwrap_or(&"");
    // Up to where the next unit would show as 1.0, and no further than the last.
    while bytes / unit >= 1000 {
        let Some(n) = names.next() else { break };
        unit *= 1000;
        name = n;
    }
    let tenths = bytes / (unit / 10);
    if tenths < 100 {
        format!("{}.{} {name}", tenths / 10, tenths % 10)
    } else {
        format!("{} {name}", bytes / unit)
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_short() {
        for (n, words) in [
            (0, "0 bytes"),
            (999, "999 bytes"),
            (1000, "1.0 KB"),
            (9_960, "9.9 KB"),
            (45_300, "45 KB"),
            (999_999, "999 KB"),
            (3_250_000, "3.2 MB"),
            (12_000_000_000, "12 GB"),
            (u64::MAX, "18446744 TB"),
        ] {
            assert_eq!(size(n), words);
        }
        assert_eq!(so_far(5_000_000, Some(40_000_000)), "5.0 MB of 40 MB");
    }
}
