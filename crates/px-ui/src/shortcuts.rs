//! Keyboard shortcuts of the chrome, as a pure table.
//!
//! Keyboard first (this crate's CLAUDE.md): every chrome action has a key. The
//! table maps a [`KeyEvent`] to a [`Command`]; it knows nothing about focus. The
//! chrome consults it before the address field, so these work while typing, and
//! hands everything else to the field or the page.

use crate::input::{Key, KeyEvent, PrimaryModifier};
use crate::tabs::TabId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    FocusAddress,
    NewTab,
    /// Open the tab again that was closed last.
    ReopenTab,
    /// Open a window beside this one.
    NewWindow,
    /// Open a window that keeps nothing.
    PrivateWindow,
    CloseTab,
    NextTab,
    PrevTab,
    /// 0-based; the ninth shortcut is `LastTab`.
    SelectTab(usize),
    LastTab,
    MoveTabLeft,
    MoveTabRight,
    Back,
    Forward,
    Reload,
    /// Escape while loading and not editing.
    Stop,
    Find,
    FindNext,
    FindPrevious,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    Settings,
    /// Say what is kept, what is sent and what others can see.
    Privacy,
    Downloads,
    /// Put the page on paper, in a file.
    Paper,
    /// Bookmark the page, or take its bookmark away.
    Bookmark,
    Bookmarks,
    History,
    /// Let the site have its trackers, or no longer.
    Trackers,
    /// Cover the whole screen, or no longer.
    FullScreen,
    /// Something with what the reader pressed in the page.
    Here(Here),
    /// Something with the text of the field of our own that is typed in.
    Own(OwnText),
    /// Something with one of the tabs, whichever is in front.
    Tab(TabId, TabAct),
}

/// What the menu of a tab does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabAct {
    Reload,
    /// Have another like it beside it.
    Duplicate,
    Close,
    CloseOthers,
    CloseAfter,
}

/// What the menu in a field of our own does with its text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnText {
    Cut,
    Copy,
    Paste,
    /// Put what was copied in the place of the address and go there.
    PasteAndGo,
    SelectAll,
}

impl OwnText {
    /// The letter that does it with the shortcut key.
    #[must_use]
    pub fn letter(self) -> char {
        match self {
            Self::Cut => 'x',
            Self::Copy => 'c',
            Self::Paste | Self::PasteAndGo => 'v',
            Self::SelectAll => 'a',
        }
    }
}

/// What the menu in a page does with what is there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Here {
    /// Open the link in a tab behind this one.
    OpenLink,
    OpenLinkInWindow,
    CopyLink,
    SaveLink,
    OpenPicture,
    CopyPicture,
    SavePicture,
    Cut,
    Copy,
    Paste,
    SelectAll,
}

/// The command for `ev`, if it is a chrome shortcut. `primary` is the
/// platform's shortcut modifier.
pub fn resolve(ev: KeyEvent, primary: PrimaryModifier) -> Option<Command> {
    let m = ev.mods;
    let cmd = m.primary(primary);
    match ev.key {
        Key::Char('l') | Key::Char('k') if cmd && !m.alt && !m.shift => Some(Command::FocusAddress),
        Key::F(6) if !cmd && !m.alt => Some(Command::FocusAddress),
        Key::Char('t') if cmd && !m.alt && !m.shift => Some(Command::NewTab),
        Key::Char('t') if cmd && !m.alt => Some(Command::ReopenTab),
        Key::Char('n') if cmd && !m.alt && m.shift => Some(Command::PrivateWindow),
        Key::Char('n') if cmd && !m.alt => Some(Command::NewWindow),
        Key::Char('w') | Key::F(4) if cmd && !m.alt && !m.shift => Some(Command::CloseTab),
        // Tab cycling is Control+Tab on every OS, including macOS.
        Key::Tab if m.ctrl && !m.alt => Some(if m.shift {
            Command::PrevTab
        } else {
            Command::NextTab
        }),
        Key::PageDown if m.ctrl && !m.alt && !m.shift => Some(Command::NextTab),
        Key::PageUp if m.ctrl && !m.alt && !m.shift => Some(Command::PrevTab),
        Key::PageDown if m.ctrl && m.shift => Some(Command::MoveTabRight),
        Key::PageUp if m.ctrl && m.shift => Some(Command::MoveTabLeft),
        Key::Char(c @ '1'..='9') if cmd && !m.alt && !m.shift => {
            if c == '9' {
                Some(Command::LastTab)
            } else {
                c.to_digit(10).map(|d| Command::SelectTab(d as usize - 1))
            }
        }
        Key::Left if m.alt && !cmd && !m.shift => Some(Command::Back),
        Key::Right if m.alt && !cmd && !m.shift => Some(Command::Forward),
        Key::F(5) if !m.alt => Some(Command::Reload),
        Key::F(11) if !cmd && !m.alt && !m.shift => Some(Command::FullScreen),
        Key::Char('r') if cmd && !m.alt && !m.shift => Some(Command::Reload),
        Key::Char('f') if cmd && !m.alt && !m.shift => Some(Command::Find),
        Key::Char('g') if cmd && !m.alt => Some(find_step(m.shift)),
        Key::F(3) if !cmd && !m.alt => Some(find_step(m.shift)),
        // Plus is with Shift on some keyboards and without on others.
        Key::Char('+' | '=') if cmd && !m.alt => Some(Command::ZoomIn),
        Key::Char('-' | '_') if cmd && !m.alt => Some(Command::ZoomOut),
        Key::Char(',') if cmd && !m.alt && !m.shift => Some(Command::Settings),
        Key::Char('d') if cmd && !m.alt && !m.shift => Some(Command::Bookmark),
        Key::Char('o') if cmd && !m.alt && m.shift => Some(Command::Bookmarks),
        Key::Char('h') if cmd && !m.alt && !m.shift => Some(Command::History),
        Key::Char('p') if cmd && !m.alt && !m.shift => Some(Command::Paper),
        Key::Char('j') if cmd && !m.alt && !m.shift => Some(Command::Downloads),
        Key::Char('0') if cmd && !m.alt && !m.shift => Some(Command::ZoomReset),
        _ => None,
    }
}

fn find_step(back: bool) -> Command {
    if back {
        Command::FindPrevious
    } else {
        Command::FindNext
    }
}

/// The shortcut of a command as a menu shows it.
#[must_use]
pub fn keys_of(command: Command, primary: PrimaryModifier) -> String {
    let key = match command {
        Command::NewTab => "T",
        Command::ReopenTab => "Shift+T",
        Command::CloseTab => "W",
        Command::Reload => "R",
        Command::NewWindow => "N",
        Command::PrivateWindow => "Shift+N",
        Command::Find => "F",
        Command::Downloads => "J",
        Command::Paper => "P",
        Command::Bookmark => "D",
        Command::Bookmarks => "Shift+O",
        Command::History => "H",
        Command::Settings => ",",
        Command::Here(Here::Cut) | Command::Own(OwnText::Cut) => "X",
        Command::Here(Here::Copy) | Command::Own(OwnText::Copy) => "C",
        Command::Here(Here::Paste) | Command::Own(OwnText::Paste) => "V",
        Command::Here(Here::SelectAll) | Command::Own(OwnText::SelectAll) => "A",
        Command::FullScreen => return "F11".to_string(),
        _ => return String::new(),
    };
    match primary {
        PrimaryModifier::Ctrl => format!("Ctrl+{key}"),
        PrimaryModifier::Meta => format!("\u{2318}{key}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Modifiers;

    fn m(ctrl: bool, shift: bool, alt: bool, meta: bool) -> Modifiers {
        Modifiers {
            shift,
            alt,
            ctrl,
            meta,
        }
    }

    fn r(key: Key, mods: Modifiers, p: PrimaryModifier) -> Option<Command> {
        resolve(KeyEvent::with(key, mods), p)
    }

    #[test]
    fn the_basic_set_on_windows_and_linux() {
        let p = PrimaryModifier::Ctrl;
        let c = m(true, false, false, false);
        assert_eq!(r(Key::Char('l'), c, p), Some(Command::FocusAddress));
        assert_eq!(r(Key::Char('t'), c, p), Some(Command::NewTab));
        let again = m(true, true, false, false);
        assert_eq!(r(Key::Char('t'), again, p), Some(Command::ReopenTab));
        assert_eq!(r(Key::Char('n'), again, p), Some(Command::PrivateWindow));
        assert_eq!(r(Key::Char('n'), c, p), Some(Command::NewWindow));
        assert_eq!(r(Key::Char('w'), c, p), Some(Command::CloseTab));
        assert_eq!(r(Key::Char('r'), c, p), Some(Command::Reload));
        assert_eq!(r(Key::Char('1'), c, p), Some(Command::SelectTab(0)));
        assert_eq!(r(Key::Char('8'), c, p), Some(Command::SelectTab(7)));
        assert_eq!(r(Key::Char('9'), c, p), Some(Command::LastTab));
        assert_eq!(r(Key::Char('0'), c, p), Some(Command::ZoomReset));
        assert_eq!(r(Key::Char('f'), c, p), Some(Command::Find));
        assert_eq!(
            r(Key::Char('+'), m(true, true, false, false), p),
            Some(Command::ZoomIn)
        );
        assert_eq!(
            r(Key::F(3), m(false, true, false, false), p),
            Some(Command::FindPrevious)
        );
        assert_eq!(r(Key::Tab, c, p), Some(Command::NextTab));
        assert_eq!(
            r(Key::Tab, m(true, true, false, false), p),
            Some(Command::PrevTab)
        );
        assert_eq!(
            r(Key::PageDown, m(true, true, false, false), p),
            Some(Command::MoveTabRight)
        );
        assert_eq!(
            r(Key::Left, m(false, false, true, false), p),
            Some(Command::Back)
        );
        assert_eq!(
            r(Key::Right, m(false, false, true, false), p),
            Some(Command::Forward)
        );
        assert_eq!(r(Key::F(5), Modifiers::NONE, p), Some(Command::Reload));
        assert_eq!(
            r(Key::F(6), Modifiers::NONE, p),
            Some(Command::FocusAddress)
        );
    }

    #[test]
    fn on_macos_command_is_primary_but_tab_cycling_stays_on_control() {
        let p = PrimaryModifier::Meta;
        assert_eq!(
            r(Key::Char('t'), m(false, false, false, true), p),
            Some(Command::NewTab)
        );
        assert_eq!(r(Key::Char('t'), m(true, false, false, false), p), None);
        assert_eq!(
            r(Key::Tab, m(true, false, false, false), p),
            Some(Command::NextTab)
        );
    }

    #[test]
    fn editing_keys_are_not_shortcuts() {
        let p = PrimaryModifier::Ctrl;
        let c = m(true, false, false, false);
        for ch in ['a', 'c', 'x', 'v', 'z'] {
            assert_eq!(r(Key::Char(ch), c, p), None, "{ch}");
        }
        assert_eq!(r(Key::Left, Modifiers::NONE, p), None);
        assert_eq!(r(Key::Char('t'), Modifiers::NONE, p), None);
        assert_eq!(r(Key::Char('t'), m(true, false, true, false), p), None);
    }
}
