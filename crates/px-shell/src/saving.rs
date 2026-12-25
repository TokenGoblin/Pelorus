//! What is saved to disk and not shown: which answers are, and how each one that is
//! being saved is getting on.
//!
//! [`Basket`] is asked by `px-net` when an answer begins ([`px_net::save`]). One that the
//! engine cannot show, or whose site says that it is to be saved, goes to a
//! [`px_store::downloads::Part`] in the downloads folder as it arrives. [`Saves`] is the
//! list behind the downloads panel.
//!
//! A file has its own name only once all of it is there. One that can run programs, or
//! that anyone on the way could have changed when the page it is from came safely, waits
//! for the reader to say that it is to be kept.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use px_brand::ui as say;
use px_broker::outside::Way;
use px_ipc::page::Shown;
use px_net::browse::LoadError;
use px_net::disposition::{Disposition, can_run, file_name};
use px_net::fetch::FetchError;
use px_net::save::{Answer, Taker};
use px_net::transport::Cancel;
use px_store::downloads::Part;
use px_ui::downloads::{DownloadAct, DownloadRow, DownloadState};

/// How many files that are over stay in the list.
const LISTED: usize = 50;

/// A file that has begun to arrive.
#[derive(Debug)]
pub struct Saving {
    pub name: String,
    /// How long it will be, if its site said.
    pub length: Option<u64>,
    /// Why the reader is to be asked before it is kept.
    pub doubt: Option<&'static str>,
    done: AtomicU64,
}

impl Saving {
    /// One that a page made, which calls it this.
    pub(crate) fn made(name: &str, kind: &str, length: u64) -> Saving {
        let called = Disposition {
            name: Some(name.to_string()),
            ..Disposition::default()
        };
        let name = file_name(&called, "", Some(kind));
        Saving {
            doubt: can_run(&name).then_some(say::CAN_RUN),
            name,
            length: Some(length),
            done: AtomicU64::new(0),
        }
    }

    /// Write it, for the reader to keep.
    pub(crate) fn write(
        &self,
        folder: &Path,
        bytes: &[u8],
        stop: &Cancel,
    ) -> Result<Part, &'static str> {
        let failed = |e: io::Error| disk(&e);
        let mut part = Part::begin(folder, &self.name).map_err(failed)?;
        for piece in bytes.chunks(1 << 20) {
            if stop.is_cancelled() {
                return Err(say::SAVE_STOPPED);
            }
            part.write_all(piece).map_err(failed)?;
            self.done.fetch_add(piece.len() as u64, Ordering::Relaxed);
        }
        Ok(part)
    }

    /// How much of it is here.
    pub fn done(&self) -> u64 {
        self.done.load(Ordering::Relaxed)
    }
}

/// How the engine shows what is sent as `content_type`, if it can. What says nothing is
/// taken for a page, as pages without a type are older than types.
#[must_use]
pub fn shown_as(content_type: Option<&str>) -> Option<Shown> {
    let essence = content_type
        .and_then(|c| c.split(';').next())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match essence.as_str() {
        // What is no type says nothing (MIME Sniffing, "parse a MIME type").
        t if !t.contains('/') => Some(Shown::Page),
        "text/html" | "application/xhtml+xml" => Some(Shown::Page),
        // Lists for a program that is not this one.
        "text/csv" | "text/calendar" | "text/vcard" | "text/x-vcard" => None,
        "application/json"
        | "application/ld+json"
        | "application/manifest+json"
        | "application/javascript"
        | "application/x-javascript"
        | "application/xml" => Some(Shown::Text),
        "image/png"
        | "image/jpeg"
        | "image/jpg"
        | "image/gif"
        | "image/webp"
        | "image/bmp"
        | "image/svg+xml"
        | "image/x-icon"
        | "image/vnd.microsoft.icon" => Some(Shown::Picture),
        t if t.starts_with("text/") => Some(Shown::Text),
        _ => None,
    }
}

/// Takes the answers that are to be saved, for one load.
pub(crate) struct Basket {
    folder: PathBuf,
    /// The page that asked came over a connection nobody could change.
    from_safe: bool,
    tell: Box<dyn Fn(Arc<Saving>) + Send + Sync>,
    part: Arc<Mutex<Option<Part>>>,
}

impl Basket {
    pub(crate) fn new(
        folder: &Path,
        from_safe: bool,
        tell: impl Fn(Arc<Saving>) + Send + Sync + 'static,
    ) -> Basket {
        Basket {
            folder: folder.to_path_buf(),
            from_safe,
            tell: Box::new(tell),
            part: Arc::default(),
        }
    }

    /// The file, when all of it has been written.
    pub(crate) fn part(&self) -> Option<Part> {
        self.part
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

impl Taker for Basket {
    fn take(&self, answer: &Answer<'_>) -> Option<Box<dyn Write + Send>> {
        if !answer.attachment && shown_as(answer.content_type).is_some() {
            return None;
        }
        let doubt = if can_run(&answer.name) {
            Some(say::CAN_RUN)
        } else if answer.plaintext && self.from_safe {
            Some(say::COULD_BE_CHANGED)
        } else {
            None
        };
        let saving = Arc::new(Saving {
            name: answer.name.clone(),
            length: answer.length,
            doubt,
            done: AtomicU64::new(0),
        });
        (self.tell)(Arc::clone(&saving));
        // A folder that cannot be written to is said once, as the reason the file is not
        // there, and not by showing what cannot be shown.
        let part = match Part::begin(&self.folder, &answer.name) {
            Ok(part) => {
                *self.part.lock().unwrap_or_else(PoisonError::into_inner) = Some(part);
                Ok(Arc::clone(&self.part))
            }
            Err(e) => Err(e.kind()),
        };
        Some(Box::new(Sink { part, saving }))
    }
}

struct Sink {
    part: Result<Arc<Mutex<Option<Part>>>, io::ErrorKind>,
    saving: Arc<Saving>,
}

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let part = self.part.as_ref().map_err(|kind| io::Error::from(*kind))?;
        let n = match &mut *part.lock().unwrap_or_else(PoisonError::into_inner) {
            Some(p) => p.write(buf)?,
            None => return Err(io::ErrorKind::BrokenPipe.into()),
        };
        self.saving.done.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.part
            .as_ref()
            .map(|_| ())
            .map_err(|kind| io::Error::from(*kind))
    }
}

/// Why a file is not there, in words.
pub(crate) fn why_not(e: &LoadError) -> &'static str {
    match e {
        LoadError::Network(FetchError::Cancelled) => say::SAVE_STOPPED,
        LoadError::Network(FetchError::Save(e)) => disk(e),
        LoadError::Network(_) => say::SAVE_CUT_OFF,
        _ => say::SAVE_REFUSED,
    }
}

fn disk(e: &io::Error) -> &'static str {
    match e.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => say::SAVE_DISK_FULL,
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
            say::SAVE_NOT_ALLOWED
        }
        _ => say::SAVE_FAILED,
    }
}

enum State {
    Running,
    /// All here, and not kept yet.
    Asking(Part, &'static str),
    /// The name it got, which is another one when its own was taken.
    Saved(PathBuf),
    Failed(&'static str),
}

struct Save {
    /// The number of its load.
    id: u64,
    what: Arc<Saving>,
    cancel: Cancel,
    state: State,
}

/// Has the system open a file, or show it in its folder.
pub(crate) type Hand = Box<dyn Fn(&Path, Way) -> io::Result<()>>;

/// The files of one window, the newest last.
#[derive(Default)]
pub(crate) struct Saves {
    list: Vec<Save>,
    /// Nothing leads out of the window without it.
    pub(crate) hand: Option<Hand>,
}

impl Saves {
    pub(crate) fn begin(&mut self, id: u64, what: Arc<Saving>, cancel: Cancel) {
        let over = |s: &Save| matches!(s.state, State::Saved(_) | State::Failed(_));
        while self.list.iter().filter(|s| over(s)).count() >= LISTED {
            let Some(i) = self.list.iter().position(over) else {
                break;
            };
            self.list.remove(i);
        }
        self.list.push(Save {
            id,
            what,
            cancel,
            state: State::Running,
        });
    }

    /// Load `id` is over: with the file, or why there is none.
    pub(crate) fn end(&mut self, id: u64, end: Result<Part, &'static str>) {
        // With nobody waiting for it the part is dropped here, and deleted with that.
        let Some(s) = self.list.iter_mut().find(|s| s.id == id) else {
            return;
        };
        s.state = match (end, s.what.doubt) {
            (Err(why), _) => State::Failed(why),
            (Ok(part), Some(doubt)) => State::Asking(part, doubt),
            (Ok(part), None) => keep(part),
        };
    }

    /// Do what the reader wants with a file. What it answers is for them, if anything is.
    pub(crate) fn act(&mut self, id: u64, act: DownloadAct) -> Option<&'static str> {
        let i = self.list.iter().position(|s| s.id == id)?;
        match act {
            DownloadAct::Open | DownloadAct::Folder => return self.hand_over(i, act),
            DownloadAct::Stop => {
                if let Some(s) = self.list.get(i) {
                    s.cancel.cancel();
                }
            }
            DownloadAct::Remove | DownloadAct::Discard => {
                self.list.remove(i);
            }
            DownloadAct::Keep => {
                let s = self.list.get_mut(i)?;
                s.state = match std::mem::replace(&mut s.state, State::Running) {
                    State::Asking(part, _) => keep(part),
                    other => other,
                };
            }
        }
        None
    }

    fn hand_over(&mut self, i: usize, act: DownloadAct) -> Option<&'static str> {
        let (hand, s) = (self.hand.as_ref()?, self.list.get_mut(i)?);
        let State::Saved(path) = &s.state else {
            return None;
        };
        let way = match act {
            DownloadAct::Open if can_run(&name_of(path)) => return None,
            DownloadAct::Open => Way::Open,
            _ => Way::Folder,
        };
        match hand(path, way) {
            Ok(()) => None,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                s.state = State::Failed(say::FILE_GONE);
                None
            }
            Err(_) => Some(say::NOT_OPENED),
        }
    }

    /// Whether any is still arriving.
    pub(crate) fn is_running(&self) -> bool {
        self.list.iter().any(|s| matches!(s.state, State::Running))
    }

    /// The names of those that the reader does not have yet: they are arriving, or wait for
    /// them to say that they want them.
    pub(crate) fn not_yet(&self) -> Vec<&str> {
        let open = |s: &&Save| matches!(s.state, State::Running | State::Asking(..));
        let all = self.list.iter().filter(open);
        all.map(|s| s.what.name.as_str()).collect()
    }

    /// Give up on all that are.
    pub(crate) fn stop(&mut self) {
        for s in &self.list {
            s.cancel.cancel();
        }
    }

    pub(crate) fn rows(&self) -> Vec<DownloadRow> {
        let hands = self.hand.is_some();
        self.list.iter().rev().map(|s| s.row(hands)).collect()
    }
}

fn keep(part: Part) -> State {
    match part.keep() {
        Ok(path) => State::Saved(path),
        Err(e) => State::Failed(disk(&e)),
    }
}

fn name_of(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

impl Save {
    fn row(&self, hands: bool) -> DownloadRow {
        let mut outside = None;
        let part_of = |path: Option<&std::ffi::OsStr>| {
            path.map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        let mut name = self.what.name.clone();
        let (state, words) = match &self.state {
            State::Running => {
                let (done, of) = (self.what.done(), self.what.length);
                let share = of.filter(|n| *n > 0).map(|n| {
                    let share = u128::from(done) * 1000 / u128::from(n);
                    u16::try_from(share.min(1000)).unwrap_or(1000)
                });
                (DownloadState::Running(share), say::so_far(done, of))
            }
            State::Asking(_, doubt) => (DownloadState::Asking, (*doubt).to_string()),
            State::Saved(path) => {
                name = part_of(path.file_name());
                // What can do harm is not one press away from doing it.
                outside = hands.then(|| !can_run(&name));
                let folder = part_of(path.parent().and_then(Path::file_name));
                (DownloadState::Saved, say::saved_in(&folder))
            }
            State::Failed(why) => (DownloadState::Failed, (*why).to_string()),
        };
        DownloadRow {
            id: self.id,
            name,
            words,
            state,
            outside,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_shown_and_what_is_saved() {
        for (t, shown) in [
            (None, Some(Shown::Page)),
            (Some("text/html; charset=utf-8"), Some(Shown::Page)),
            (Some("Text/Plain"), Some(Shown::Text)),
            (Some("application/json"), Some(Shown::Text)),
            (Some("image/png"), Some(Shown::Picture)),
            (Some("text/csv"), None),
            (Some("application/pdf"), None),
            (Some("application/octet-stream"), None),
            (Some("image/tiff"), None),
        ] {
            assert_eq!(shown_as(t), shown, "{t:?}");
        }
    }
}
