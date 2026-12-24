//! User-visible strings of the browser chrome (`px-ui`).
//!
//! `crates/px-ui/CLAUDE.md`: every user-visible string comes from px-brand, no
//! literals. Plain words, no exclamation marks (`docs/brand/guide.md`). None of
//! these names the product, so a rename does not touch them.

/// Label of the "this page runs in a sandbox" chip (`ui-direction.md`).
pub const ISOLATED: &str = "Isolated";
/// Address field placeholder.
pub const ADDRESS_PLACEHOLDER: &str = "Search or enter an address";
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
/// Puts the page on sheets of paper, in a file.
pub const SAVE_AS_PDF: &str = "Save as PDF";
/// A page would have that done, and the reader has not pressed anything in it.
pub const WANTS_PDF: &str = "This page wants to be printed. Save as PDF is in the menu.";
/// When there is no such file to be had.
pub const NO_PDF: &str = "This page can't be saved as a PDF";
pub const FULL_SCREEN: &str = "Full screen";
pub const LEAVE_FULL_SCREEN: &str = "Leave full screen";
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
/// After the site that files were let go of over.
pub const HAS_FILES: &str = " has the files now, with their names and dates. A photo can say \
     where it was taken.";
pub const NOT_FOR_FILES: &str = "This page does not take files there. It was not given any.";

/// What a page's button put on the clipboard: the start of it, on one line, and how much more
/// there is.
#[must_use]
pub fn clipped(who: &str, text: &str) -> String {
    const SHOWN: usize = 60;
    let mut words = text.split_whitespace();
    let mut start = words.next().unwrap_or_default().to_owned();
    for w in words {
        start.push(' ');
        start.push_str(w);
        if start.len() > 4 * SHOWN {
            break;
        }
    }
    let cut: String = start.chars().take(SHOWN).collect();
    let lines = text.trim().lines().count();
    if lines > 1 {
        format!("{who} put {lines} lines on your clipboard: {cut}\u{2026}")
    } else if cut.len() < start.len() {
        format!("{who} put this on your clipboard: {cut}\u{2026}")
    } else {
        format!("{who} put this on your clipboard: {cut}")
    }
}

pub const FOLDER_ABOVE: &str = "Up";
pub const EVERY_KIND: &str = "Show every kind of file";
pub const ONLY_THESE_KINDS: &str = "Show only what it asks for";
pub const PICK: &str = "Choose";

/// Programs that use the browser (ADR 078). A name that a program gave itself stands
/// before what it asks for, between quotation marks and after [`A_PROGRAM`].
pub const DOOR_CLOSED: &str = "The browser is not open, or does not let programs use it. That \
     can be turned on in its settings.";
pub const A_PROGRAM: &str = "A program that calls itself";
pub const NAMELESS: &str = "A program with no name";
/// The button that is there while they may.
pub const PROGRAMS: &str = "Programs may use this browser";
/// What each asks for, after who it is. A yes says what goes with it (ADR 055).
pub const ASKS_FOR_TABS: &str = "wants to see which pages you have open.";
pub const ASKS_FOR_TABS_ABOUT: &str = "It gets the title and address of every tab. You are \
     asked once for as long as the program is connected.";
pub const ASKS_TO_OPEN: &str = "wants to open tabs of its own.";
pub const ASKS_TO_OPEN_ABOUT: &str = "They are beside yours, with a plug in front of the \
     title. You are not signed in anywhere in them, and the program can do there what it \
     likes without asking again. Sites see them come from this computer.";
pub const IN_ANOTHER_TAB: &str = " (in another tab)";
/// Over the words of a page that waits for the reader. Who says it stands under it.
pub const PAGE_SAYS: &str = "A page from this site says:";
pub const PAGE_ASKS: &str = "A page from this site asks:";
pub const PAGE_WANTS_TEXT: &str = "A page from this site wants an answer:";
pub const A_FILE_HERE: &str = "a file on this computer";
pub const OK: &str = "OK";
pub const CANCEL: &str = "Cancel";
/// Before the reader leaves a page that says there is something in it to lose.
pub const LEAVE_PAGE: &str = "Leave this page?";
pub const LEAVE_WORDS: &str =
    "The page wants you to be asked first. What you entered here may not be saved.";
pub const LEAVE: &str = "Leave";
pub const STAY: &str = "Stay";
/// Before the reader closes a window that is still saving files.
pub const CLOSE_WINDOW: &str = "Close this window?";
/// Under its name.
pub const LOSES_FILE: &str = "This file is not saved yet. It is lost if the window closes now.";
pub const LOSES_FILES: &str =
    "These files are not saved yet. They are lost if the window closes now.";
/// Between the name of the first file and how many more there are.
pub const AND_MORE: &str = " and ";
pub const MORE_FILES: &str = " more";
/// Before the address of a page that came unencrypted.
pub const NOT_ENCRYPTED: &str = "Not encrypted";
/// Before a form of a page that came encrypted goes to an address that is not.
pub const SEND_PLAIN: &str = "Send this without encryption?";
pub const SEND_PLAIN_WORDS: &str = "This page came encrypted, but what you entered would go to {} \
     as plain text. Whoever runs a network on the way can read it.";
pub const SEND: &str = "Send";
pub const DO_NOT_SEND: &str = "Don't send";
pub const STOP_SAYING: &str = "Don't let this page ask or say anything more";
/// What a program is told in place of the title of a tab that has no web page in it.
pub const NOT_ON_THE_WEB: &str = "(not a web page)";
pub const ASKS_TO_READ: &str = "wants to read this page.";
pub const ASKS_TO_READ_ABOUT: &str = "It gets the words on it as you see them, which can \
     include private things such as your messages or orders. What it does with them, and \
     whether it sends them on, is up to the program. This holds for this site in this tab.";
pub const ASKS_FOR_PICTURE: &str = "wants pictures of this page.";
pub const ASKS_TO_GO: &str = "wants to open other addresses in this tab.";
pub const ASKS_TO_GO_ABOUT: &str = "It can take this tab to other pages. Sites you are \
     signed in to see you there, as if you had gone yourself.";
pub const ASKS_TO_USE: &str = "wants to press and type on this page.";
pub const ASKS_TO_USE_ABOUT: &str = "It can do there what you can do yourself, which can \
     include sending, buying or deleting. This holds for this site in this tab for 15 \
     minutes.";
pub const ASKS_TO_RUN: &str = "wants to run this on the page:";
pub const ASKS_TO_RUN_ABOUT: &str = "It can read and change everything on the page and act \
     as you there. You are asked each time.";
pub const DO_NOT_ALLOW: &str = "Don't allow";
pub const ALLOW: &str = "Allow";
pub const ALLOW_ONCE: &str = "Allow this once";
pub const ALLOW_A_WHILE: &str = "Allow for 15 minutes";

/// Bookmarks and history.
pub const BOOKMARKS: &str = "Bookmarks";
pub const HISTORY: &str = "History";
pub const ADD_BOOKMARK: &str = "Bookmark this page";
pub const REMOVE_BOOKMARK: &str = "Remove bookmark";
/// Calling one something else, and putting it in a folder (ADR 116).
pub const CHANGE_BOOKMARK: &str = "Rename or move";
pub const BOOKMARK_NAME: &str = "Name";
pub const BOOKMARK_FOLDER: &str = "Folder, or empty for none";
pub const SAVE: &str = "Save";
/// What a server asks for by itself, before it shows anything (ADR 109).
pub const WANTS_NAME: &str = "This site asks for a name";
pub const WANTS_PASSWORD: &str = "This site asks for a password";
pub const SIGN_IN: &str = "Sign in";
pub const NOT_LET_IN: &str = "It did not accept the last name and password.";
pub const TOLD_PLAIN: &str = "This address is not encrypted, so others on the network can read \
     what you enter.";
pub const TOLD_HIDDEN: &str = "This address is not encrypted. Others on the network can read the \
     name and the page. The password is not sent as it is, but a short one could be worked out.";
pub const FORGET_ALL: &str = "Forget all";
/// How far back a button goes, and how long ago a visit was (ADR 107).
pub const FORGET_HOUR: &str = "Forget last hour";
pub const FORGET_DAY: &str = "Forget last 24 hours";
pub const FORGET_WEEK: &str = "Forget last 7 days";
pub const WITHIN_AN_HOUR: &str = "In the last hour";
pub const WITHIN_A_DAY: &str = "In the last 24 hours";
pub const WITHIN_A_WEEK: &str = "In the last 7 days";
pub const LONGER_AGO: &str = "Longer ago";
/// Bookmarks from and for another browser (ADR 106).
pub const IMPORT_BOOKMARKS: &str = "Bring in from a file";
pub const UNDO_IMPORT: &str = "Take them out again";
pub const EXPORT_BOOKMARKS: &str = "Save to a file";
pub const PICK_BOOKMARKS: &str = "Choose a file with bookmarks";
pub const PICK_BOOKMARKS_ABOUT: &str = "In your other browser, save (or \u{201c}export\u{201d}) \
     the bookmarks to a file first. Only web addresses, their names and \
     the folders they are in are taken from it. The file itself stays as it is.";
pub const NO_BOOKMARKS_THERE: &str = "There are no files here that could have bookmarks in \
     them.";
pub const NOT_BOOKMARKS: &str = "There are no bookmarks in that file.";
pub const BOOKMARKS_FILE_UNREADABLE: &str = "That file could not be read.";
/// Name of the file they are saved to.
pub const BOOKMARKS_FILE: &str = "bookmarks.html";
/// How many came, before what else is to be said.
pub fn brought(new: usize, known: usize, left: usize) -> String {
    let mut out = match new {
        0 => "No new bookmarks.".to_string(),
        1 => "1 new bookmark.".to_string(),
        n => format!("{n} new bookmarks."),
    };
    if known > 0 {
        out += &format!(" {known} you had already.");
    }
    if left > 0 {
        out += &format!(" {left} could not be kept: not a web address, or no room for more.");
    }
    out
}
/// Where each is kept, which is said in the list itself.
pub const BOOKMARKS_KEPT: &str = "Saved in a file on this computer, which is not encrypted \
     yet.";
pub const NO_BOOKMARKS: &str = "None yet. The ones you make are saved in a file on this \
     computer, which is not encrypted yet.";
pub const HISTORY_PASSING: &str = "Kept only until you close the last window.";
pub const HISTORY_KEPT: &str = "Kept in a file on this computer after you close the window. \
     You can turn that off in Settings.";
pub const BOOKMARKS_PRIVATE: &str = "This window keeps nothing, so it has no bookmarks.";
pub const BOOKMARKS_ELSEWHERE: &str = "Another window is open. Bookmarks can be seen and \
     changed in the one that was opened first.";
pub const BOOKMARKS_UNREADABLE: &str = "The bookmarks could not be read. They have been left \
     as they are.";
pub const BOOKMARKS_NOT_SAVED: &str = "The last change could not be saved, so it will be gone \
     when you close the last window.";

/// The settings panel. What is said about a switch names what it costs as plainly as
/// what it gives, and does not change with how it stands (ADR 055).
pub const SETTINGS: &str = "Settings";
pub const ON: &str = "On";
pub const OFF: &str = "Off";
pub const REMEMBER_SITES: &str = "Remember sites after closing";
pub const REMEMBER_SITES_ABOUT: &str = "Sites you do something on can keep you signed in after you \
     close the window, and can tell that you have been there before. Their cookies are saved \
     in a file on this computer, which is not encrypted yet. While this is off, sites forget \
     you when you close the window. Turning it off deletes the file and signs you out now.";
pub const KEEP_HISTORY: &str = "Keep history after closing";
pub const KEEP_HISTORY_ABOUT: &str = "Pages you have been to can be found again from the \
     address bar next time. They are saved in a file on this computer, which is not \
     encrypted yet, so whoever can use your account here can read it. Turning this off \
     deletes the file and empties the list.";
pub const KEEP_TABS: &str = "Open the same tabs next time";
pub const KEEP_TABS_ABOUT: &str = "The pages that are open when you close the window are \
     there again when you start. Each loads once you look at it. Their addresses and names are \
     saved in a file on this computer, which is not encrypted yet, so whoever can use your \
     account here can read it. Turning this off deletes the file.";
pub const LIGHT: &str = "Light window";
pub const LIGHT_ABOUT: &str = "The window and the browser's own pages are light instead of \
     dark. Sites look the way they always do: they are never told which one you use, because \
     that would help them recognize you.";
pub const SAME_SEARCH: &str = "Always ask the same search service";
pub const SAME_SEARCH_ABOUT: &str = "Words in the address bar that are not an address go straight \
     to the search service you pick next. It sees the words and where you connect from. While \
     this is off, you pick one each time, and nothing is sent until you do. Turning it off \
     forgets which one you picked.";
pub const BLOCK_TRACKERS: &str = "Block trackers and ads";
pub const BLOCK_TRACKERS_ABOUT: &str = "What a page wants from companies known for following \
     people from site to site is not loaded, links lose the marks that say who sent you, and \
     those that go by way of a page that counts them go straight there. Now and then a page \
     misses something it needs. The menu can then allow one site everything until you close \
     the last window.";
pub const LET_PROGRAMS: &str = "Let programs use this browser";
pub const LET_PROGRAMS_ABOUT: &str = "Programs you run on this computer, such as an AI \
     assistant, can then connect and ask to use it. You are asked before one opens tabs, and \
     before it sees, reads or uses yours. What it sees, it may send to whoever makes it. What \
     each asks for is written in the file programs.log beside your settings, which stays \
     until you delete it. While this is off, no program can connect.";
pub const COPY_CONNECTOR: &str = "Copy the path to give your assistant";
pub const PROGRAMS_FAILED: &str = "This could not be started, so no program can connect.";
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
/// What can be done with a file that has been saved (ADR 119).
pub const OPEN_FILE: &str = "Open";
pub const SHOW_IN_FOLDER: &str = "Show in folder";
pub const FILE_GONE: &str = "It is not where it was saved any more";
pub const NOT_OPENED: &str = "Your system could not open that";
/// Why the reader is asked before a file is kept.
pub const CAN_RUN: &str = "It can run programs on this computer";
pub const COULD_BE_CHANGED: &str = "It came unprotected and could be altered";
/// How a file that is not saved ended.
pub const SAVE_STOPPED: &str = "Stopped";
pub const SAVE_CUT_OFF: &str = "The connection ended before all of it came";
pub const SAVE_REFUSED: &str = "The site did not send it";
pub const SAVE_DISK_FULL: &str = "There is no room for it on the disk";
pub const SAVE_NOT_ALLOWED: &str = "The downloads folder cannot be written to";
/// A page made a file that is larger than this browser takes from one.
pub const TOO_LARGE_TO_SAVE: &str = "This file is too large to save from a page.";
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

/// The menu about what is in a page where it is pressed.
pub const OPEN_LINK: &str = "Open link in new tab";
pub const OPEN_LINK_IN_WINDOW: &str = "Open link in new window";
pub const COPY_LINK: &str = "Copy link address";
pub const SAVE_LINK: &str = "Save link";
pub const OPEN_PICTURE: &str = "Open picture in new tab";
pub const COPY_PICTURE: &str = "Copy picture address";
pub const SAVE_PICTURE: &str = "Save picture";
pub const CUT: &str = "Cut";
pub const COPY: &str = "Copy";
pub const PASTE: &str = "Paste";
pub const PASTE_AND_GO: &str = "Paste and go";
pub const SELECT_ALL: &str = "Select all";

/// Accessible names and tooltips of the controls.
pub const BACK: &str = "Back";
pub const FORWARD: &str = "Forward";
pub const RELOAD: &str = "Reload";
pub const STOP: &str = "Stop loading";
pub const MORE: &str = "More";
pub const NEW_TAB: &str = "New tab";
/// The menu of a tab (ADR 120).
pub const DUPLICATE_TAB: &str = "Duplicate";
pub const CLOSE_OTHER_TABS: &str = "Close the other tabs";
pub const CLOSE_TABS_AFTER: &str = "Close the tabs after it";
pub const REOPEN_TAB: &str = "Reopen closed tab";
/// Another window with the same bookmarks, history and sign-ins.
pub const NEW_WINDOW: &str = "New window";
/// Another window, which keeps nothing once it is closed, whatever is chosen in Settings.
pub const PRIVATE_WINDOW: &str = "New private window";
/// The page that says what is kept, what is sent and what others can see (ADR 123).
pub const PRIVACY: &str = "Privacy";
pub const NO_WINDOW: &str = "Another window could not be opened";
pub const CLOSE_TAB: &str = "Close tab";
// What is only a sign on the screen, for those who hear it.
pub const CLOSE: &str = "Close";
pub const ADDRESS: &str = "Address";
pub const REMOVE: &str = "Remove from the list";
pub const STOP_SAVING: &str = "Stop saving";
pub const LESS: &str = "Smaller";
pub const LARGER: &str = "Larger";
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
