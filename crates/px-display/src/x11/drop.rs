//! Files that the reader drags here from another program (XDND, version 5).
//!
//! The other program is on the other side of the server and may say anything. Only files on
//! this computer are taken from it, no more than [`MAX_FILES`], and what it says that makes no
//! sense is as if it had not been said.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

use px_ui::geom::Point;
use px_ui::input::Brought;

/// The names of its atoms, in the order of [`Names`].
pub(super) const ATOM_NAMES: [&str; 12] = [
    "XdndAware",
    "XdndEnter",
    "XdndPosition",
    "XdndStatus",
    "XdndLeave",
    "XdndDrop",
    "XdndFinished",
    "XdndSelection",
    "XdndActionCopy",
    "XdndTypeList",
    "text/uri-list",
    "PX_DROP",
];

/// The version of the protocol that we speak.
pub(super) const VERSION: u32 = 5;
const MAX_FILES: usize = 256;

#[derive(Clone, Copy, Debug)]
pub(super) struct Names {
    pub aware: u32,
    enter: u32,
    position: u32,
    pub status: u32,
    leave: u32,
    drop: u32,
    pub finished: u32,
    pub selection: u32,
    pub copy: u32,
    pub list: u32,
    pub prop: u32,
}

impl Names {
    pub fn is_position(&self, kind: u32) -> bool {
        kind != 0 && kind == self.position
    }

    pub fn of(ids: &[u32]) -> Names {
        let g = |i: usize| ids.get(i).copied().unwrap_or(0);
        Names {
            aware: g(0),
            enter: g(1),
            position: g(2),
            status: g(3),
            leave: g(4),
            drop: g(5),
            finished: g(6),
            selection: g(7),
            copy: g(8),
            list: g(10),
            prop: g(11),
        }
    }
}

/// What is held over the window.
#[derive(Debug, Default)]
pub(super) struct Held {
    /// The window of the program that it comes from.
    source: u32,
    at: Point,
    files: Option<Vec<PathBuf>>,
    asked: bool,
    /// Whether it would be taken where it is.
    takes: bool,
}

/// What is to be said to the other program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Say {
    /// To it: whether it would be taken here.
    Status { to: u32, takes: bool },
    /// To it: that we are done.
    Finished { to: u32, takes: bool },
    /// To have the list of files.
    Ask,
}

/// Paths of files on this computer, from a list of addresses (RFC 2483).
fn files_of(list: &[u8]) -> Vec<PathBuf> {
    let one = |line: &[u8]| {
        let rest = line.strip_prefix(b"file://")?;
        // A name of a computer may come first, and is this one's.
        let path = rest.get(rest.iter().position(|b| *b == b'/')?..)?;
        let mut out = Vec::with_capacity(path.len());
        let mut left = path.iter().copied();
        while let Some(b) = left.next() {
            if b != b'%' {
                out.push(b);
                continue;
            }
            let digit = |b: u8| char::from(b).to_digit(16);
            let (a, b) = (digit(left.next()?)?, digit(left.next()?)?);
            out.push(u8::try_from(a * 16 + b).ok()?);
        }
        (!out.contains(&0)).then(|| PathBuf::from(OsStr::from_bytes(&out)))
    };
    let lines = list.split(|b| matches!(b, b'\n' | b'\r'));
    lines.filter_map(one).take(MAX_FILES).collect()
}

impl Held {
    /// A message of the protocol. `local` makes a point of the window of one of the screen.
    pub fn hear(
        &mut self,
        names: &Names,
        kind: u32,
        words: [u32; 5],
        local: impl FnOnce(i32, i32) -> Point,
    ) -> (Vec<Say>, Option<Brought>) {
        if kind == 0 {
            return (Vec::new(), None);
        }
        let [from, second, third, ..] = words;
        if kind == names.enter {
            // It may say in a list of its own what it has; asking for files tells.
            *self = Held {
                source: from,
                ..Held::default()
            };
        }
        if from == 0 || from != self.source {
            return (Vec::new(), None);
        }
        if kind == names.position {
            let (x, y) = (third >> 16, third & 0xffff);
            let sign = |v: u32| i32::from(u16::try_from(v).unwrap_or(0).cast_signed());
            self.at = local(sign(x), sign(y));
            let mut out = Vec::new();
            if !std::mem::replace(&mut self.asked, true) {
                out.push(Say::Ask);
            }
            out.push(self.status());
            return (out, self.over());
        }
        if kind == names.leave {
            let had = self.files.is_some();
            *self = Held::default();
            return (Vec::new(), had.then_some(Brought::Gone));
        }
        if kind == names.drop {
            let was = std::mem::take(self);
            let takes = was.takes && was.files.is_some();
            let done = Say::Finished { to: from, takes };
            let what = match was.files {
                Some(files) if !files.is_empty() => Brought::LetGo(was.at, files),
                _ => Brought::Gone,
            };
            return (vec![done], Some(what));
        }
        let _ = second;
        (Vec::new(), None)
    }

    fn status(&self) -> Say {
        Say::Status {
            to: self.source,
            takes: self.takes,
        }
    }

    fn over(&self) -> Option<Brought> {
        let files = self.files.as_ref().filter(|f| !f.is_empty())?;
        Some(Brought::Over(self.at, files.clone()))
    }

    /// The list of files has come, or nothing where there is none.
    pub fn listed(&mut self, list: &[u8]) -> Option<Brought> {
        if self.source == 0 {
            return None;
        }
        self.files = Some(files_of(list));
        self.over()
    }

    /// The page says whether it would take it.
    pub fn takes(&mut self, takes: bool) -> Option<Say> {
        let other = std::mem::replace(&mut self.takes, takes) != takes;
        (other && self.source != 0).then(|| self.status())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_files_of_this_computer_are_taken() {
        let list = b"# a comment\r\nfile:///home/a%20b/x.jpg\r\nhttps://example.com/y\r\n\
            file://here/z\nfile:///bad%2\nfile:///nul%00\nfile:relative\n";
        let all = files_of(list);
        assert_eq!(all, ["/home/a b/x.jpg", "/z"].map(PathBuf::from));
        assert_eq!(files_of(&b"file:///a\n".repeat(1000)).len(), MAX_FILES);
    }

    #[test]
    fn one_program_brings_files_and_another_cannot_speak_for_it() {
        let n = Names::of(&(1..13).collect::<Vec<u32>>());
        let mut h = Held::default();
        let at = |x: i32, y: i32| Point {
            x: x - 10,
            y: y - 20,
        };
        // Nothing has come in yet.
        assert_eq!(h.hear(&n, n.position, [7, 0, 0, 0, 0], at), (vec![], None));
        assert_eq!(
            h.hear(&n, n.enter, [7, 5 << 24, 0, 0, 0], at),
            (vec![], None)
        );
        let place = 100 << 16 | 50;
        let status = |takes| Say::Status { to: 7, takes };
        let (say, what) = h.hear(&n, n.position, [7, 0, place, 0, 0], at);
        assert_eq!((say, what), (vec![Say::Ask, status(false)], None));
        assert_eq!(h.hear(&n, n.drop, [8, 0, 0, 0, 0], at), (vec![], None));
        let files = vec![PathBuf::from("/a")];
        let here = Point { x: 90, y: 30 };
        let over = Brought::Over(here, files.clone());
        assert_eq!(h.listed(b"file:///a\r\n"), Some(over.clone()));
        assert_eq!(h.takes(true), Some(status(true)));
        assert_eq!(h.takes(true), None);
        let (say, what) = h.hear(&n, n.position, [7, 0, place, 0, 0], at);
        assert_eq!((say, what), (vec![status(true)], Some(over)));
        let (say, what) = h.hear(&n, n.drop, [7, 0, 0, 0, 0], at);
        assert_eq!(say, vec![Say::Finished { to: 7, takes: true }]);
        assert_eq!(what, Some(Brought::LetGo(here, files)));
        assert_eq!(h.hear(&n, n.leave, [7, 0, 0, 0, 0], at), (vec![], None));
    }
}
