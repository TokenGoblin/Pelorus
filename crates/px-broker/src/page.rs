//! The processes that hold pages (ADR 057), from the broker's side.
//!
//! A [`PageProcess`] is one sandboxed content process that reads what sites sent and
//! draws it. The broker links nothing that does: it sends [`ToPage`]s and reads
//! [`FromPage`]s.
//!
//! # Before a page goes in
//!
//! The process is spawned under the sandbox policy, or not at all. It opens with the
//! exchange every content process opens with, answered from the capability table. Then
//! the *kernel* is asked whether the process has shut itself in
//! ([`px_sandbox::SandboxedChild::verify_stage_two`]), and only when it says so does
//! anything of a page go down the pipe. On Windows there is no second stage yet, and the
//! process has the profile it was created with (ADR 048).
//!
//! # What it can do to the broker
//!
//! Nothing here waits for it. Two threads own the pipe. What it says is decoded there,
//! bounded by its type, and handed over through a queue of [`DEPTH`]: one that floods
//! ends up waiting for the broker, and not the other way round. A frame that does not
//! decode, or a message about a page that this process was never given, ends it.
//!
//! # Fonts
//!
//! A page needs the fonts of this computer to be laid out, and its process can open no
//! file. It asks for a face by a character or by the number it was given ([`Faces`]), and
//! waits: this is answered on the reading thread, whatever the window is doing.

use std::collections::BTreeSet;
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, TryRecvError, channel, sync_channel};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use px_ipc::page::{Chunk, FaceId, FromPage, GenericFace, MAX_CHUNK_BYTES, PageId, Raw, ToPage};
use px_ipc::{Channel, Request};

use crate::{Broker, ChannelId};

/// How many things a process may have said that nobody has listened to yet.
const DEPTH: usize = 16;
/// Requests every content process begins with.
const OPENING_REQUESTS: usize = 3;
/// How much of what it asked for may wait for it to be read. It waits for one answer
/// before it asks again, so a process that is owed more is not reading.
const OWED: usize = 64 << 20;
/// How long one may take to begin. Generous: a loaded machine, a first start.
const OPENING: Duration = Duration::from_secs(30);

/// The fonts of this computer, as a page may have them.
pub trait Faces: Send + Sync {
    /// Those of the six generic families.
    fn generics(&self) -> Vec<GenericFace>;
    /// One that has this character.
    fn find(&self, c: char, bold: bool, italic: bool) -> Option<FaceId>;
    /// The file of one.
    fn read(&self, face: FaceId) -> Option<Arc<[u8]>>;
}

/// No fonts but those that are built in.
pub struct NoFaces;

impl Faces for NoFaces {
    fn generics(&self) -> Vec<GenericFace> {
        Vec::new()
    }
    fn find(&self, _: char, _: bool, _: bool) -> Option<FaceId> {
        None
    }
    fn read(&self, _: FaceId) -> Option<Arc<[u8]>> {
        None
    }
}

/// Rung when any process has said something, so that one can wait for all of them.
#[derive(Clone, Default)]
pub struct Bell(Arc<(Mutex<bool>, Condvar)>);

impl Bell {
    fn ring(&self) {
        let (rung, heard) = &*self.0;
        *rung.lock().unwrap_or_else(PoisonError::into_inner) = true;
        heard.notify_all();
    }

    /// Wait until it has been rung since the last time, but no longer than this.
    pub fn wait(&self, at_most: Duration) {
        let (rung, heard) = &*self.0;
        let guard = rung.lock().unwrap_or_else(PoisonError::into_inner);
        let (mut guard, _) = heard
            .wait_timeout_while(guard, at_most, |rung| !*rung)
            .unwrap_or_else(PoisonError::into_inner);
        *guard = false;
    }
}

/// Why there is no process, or none any more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lost {
    /// Its program is not where it should be.
    Missing,
    /// It could not be confined, so it was not used.
    Unconfined,
    /// It ended, crashed or was killed.
    Ended,
    /// It said something that makes no sense.
    Protocol,
}

/// What a process does while it starts, and what comes out of that.
struct Shared {
    child: Mutex<Option<px_sandbox::SandboxedChild>>,
    /// The broker has given it up: a child that comes to be now is killed at once.
    over: AtomicBool,
    lost: Mutex<Option<Lost>>,
    begun: AtomicBool,
    /// Bytes of answers that are still to be written.
    owed: AtomicUsize,
}

/// See the module documentation.
pub struct PageProcess {
    shared: Arc<Shared>,
    inbound: Receiver<FromPage>,
    outbound: Sender<Out>,
    /// The pages it was given, closed ones included.
    pages: BTreeSet<PageId>,
    since: Instant,
}

/// Where the program is that holds pages: next to this one, and nowhere else. Not a
/// search path: the broker starts the one it was shipped with.
#[must_use]
pub fn program() -> Option<PathBuf> {
    let mut path = std::env::current_exe().ok()?;
    path.pop();
    path.push(if cfg!(windows) {
        "px-content.exe"
    } else {
        "px-content"
    });
    Some(path)
}

impl PageProcess {
    /// Begin to start one. This returns at once; what goes wrong is said by
    /// [`PageProcess::hear`].
    #[must_use]
    pub fn spawn(
        broker: &Arc<Mutex<Broker>>,
        program: &Path,
        faces: &Arc<dyn Faces>,
        bell: &Bell,
    ) -> PageProcess {
        let shared = Arc::new(Shared {
            child: Mutex::new(None),
            over: AtomicBool::new(false),
            lost: Mutex::new(None),
            begun: AtomicBool::new(false),
            owed: AtomicUsize::new(0),
        });
        let (said, inbound) = sync_channel(DEPTH);
        let (outbound, frames) = channel();
        let life = Life {
            shared: Arc::clone(&shared),
            broker: Arc::clone(broker),
            program: program.to_path_buf(),
            faces: Arc::clone(faces),
            bell: bell.clone(),
            said,
            out: outbound.clone(),
        };
        let started = std::thread::Builder::new()
            .name("page".to_string())
            .spawn(move || life.run(frames));
        if started.is_err() {
            shared.lose(Lost::Ended);
        }
        PageProcess {
            shared,
            inbound,
            outbound,
            pages: BTreeSet::new(),
            since: Instant::now(),
        }
    }

    /// Send it something. That it did not arrive is for [`PageProcess::hear`] to say.
    pub fn tell(&mut self, message: &ToPage) {
        if let ToPage::Open { page, .. } = message {
            self.pages.insert(*page);
        }
        match px_ipc::encode_frame(message) {
            Ok(frame) => {
                let _ = self.outbound.send(Out { frame, owed: 0 });
            }
            // A fault on this side. It is out of step now, which cannot be mended.
            Err(_) => self.shared.lose(Lost::Protocol),
        }
    }

    /// The next thing it said, if it has said anything.
    pub fn hear(&mut self) -> Result<Option<FromPage>, Lost> {
        match self.inbound.try_recv() {
            Ok(message) => {
                // Which process this came from is a fact about the pipe. Which page it is
                // about is only what it says.
                if message.page().is_some_and(|p| !self.pages.contains(&p)) {
                    self.shared.lose(Lost::Protocol);
                    return Err(Lost::Protocol);
                }
                Ok(Some(message))
            }
            Err(TryRecvError::Empty) => {
                let begun = self.shared.begun.load(Ordering::Acquire);
                if !begun && self.since.elapsed() > OPENING {
                    self.shared.lose(Lost::Ended);
                }
                match self.shared.lost() {
                    Some(why) => Err(why),
                    None => Ok(None),
                }
            }
            Err(TryRecvError::Disconnected) => Err(self.shared.lost().unwrap_or(Lost::Ended)),
        }
    }

    /// The operating system's number for it, for tests that ask the kernel about it.
    #[must_use]
    pub fn process_id(&self) -> Option<u32> {
        let child = self.shared.child.lock();
        let child = child.unwrap_or_else(PoisonError::into_inner);
        child.as_ref().map(px_sandbox::SandboxedChild::id)
    }
}

impl Drop for PageProcess {
    fn drop(&mut self) {
        self.shared.lose(Lost::Ended);
    }
}

impl Shared {
    fn lost(&self) -> Option<Lost> {
        *self.lost.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// End it. The first reason is the one that is kept.
    fn lose(&self, why: Lost) {
        self.over.store(true, Ordering::Release);
        self.lost
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert(why);
        let child = self
            .child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(mut child) = child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// A frame to be written, and how much less is owed once it is.
struct Out {
    frame: Vec<u8>,
    owed: usize,
}

/// What the thread has that starts a process and then listens to it.
struct Life {
    shared: Arc<Shared>,
    broker: Arc<Mutex<Broker>>,
    program: PathBuf,
    faces: Arc<dyn Faces>,
    bell: Bell,
    said: SyncSender<FromPage>,
    out: Sender<Out>,
}

impl Life {
    fn run(self, frames: Receiver<Out>) {
        let mut channel = None;
        let why = self.live(frames, &mut channel);
        self.shared.lose(why);
        if let Some(id) = channel {
            self.broker().close_channel(id);
        }
        self.bell.ring();
    }

    fn broker(&self) -> std::sync::MutexGuard<'_, Broker> {
        self.broker.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn live(&self, frames: Receiver<Out>, open: &mut Option<ChannelId>) -> Lost {
        if !self.program.is_file() {
            return Lost::Missing;
        }
        let Ok(mut child) = px_sandbox::spawn(&self.program) else {
            return Lost::Unconfined;
        };
        let (Some(from), Some(to)) = (child.take_stdout(), child.take_stdin()) else {
            let _ = child.kill();
            return Lost::Ended;
        };
        *self
            .shared
            .child
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(child);
        // Given up while it was being made.
        if self.shared.over.load(Ordering::Acquire) {
            return Lost::Ended;
        }
        let Some(id) = self.broker().open_channel() else {
            return Lost::Ended;
        };
        *open = Some(id);

        // The opening, before which nothing else is said.
        let mut channel = Channel::new(BufReader::new(from), BufWriter::new(to));
        for _ in 0..OPENING_REQUESTS {
            let Ok(request) = channel.recv::<Request>() else {
                return Lost::Protocol;
            };
            let decision = self.broker().dispatch_guarded(id, request);
            if !self.broker().is_open(id) || channel.send(&decision.response).is_err() {
                return Lost::Protocol;
            }
        }
        if cfg!(target_os = "linux") && !self.is_confined() {
            return Lost::Unconfined;
        }
        let generics = px_ipc::gpu::Bounded::truncated(self.faces.generics());
        let begin = ToPage::Begin {
            others: true,
            generics,
            command: cfg!(target_os = "macos"),
            seed: crate::fresh_seed(),
            now_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .ok()
                .and_then(|d| i64::try_from(d.as_millis()).ok())
                .unwrap_or(0),
        };
        if channel.send(&begin).is_err() {
            return Lost::Ended;
        }
        self.shared.begun.store(true, Ordering::Release);

        let (from, mut to) = channel.into_parts();
        let shared = Arc::clone(&self.shared);
        let writer = std::thread::Builder::new()
            .name("page-out".to_string())
            .spawn(move || {
                while let Ok(out) = frames.recv() {
                    if px_ipc::write_frame(&mut to, &out.frame).is_err() {
                        return;
                    }
                    shared.owed.fetch_sub(out.owed, Ordering::Relaxed);
                }
            });
        if writer.is_err() {
            return Lost::Ended;
        }
        let mut channel = Channel::new(from, std::io::sink());
        loop {
            if self.shared.owed.load(Ordering::Relaxed) > OWED {
                return Lost::Protocol;
            }
            match channel.recv::<FromPage>() {
                Ok(FromPage::FindFace { c, bold, italic }) => {
                    let face = self.faces.find(c, bold, italic);
                    self.answer(&ToPage::Face(face));
                }
                Ok(FromPage::ReadFace(face)) => self.send_face(face),
                Ok(message) => {
                    if self.said.send(message).is_err() {
                        return Lost::Ended;
                    }
                    self.bell.ring();
                }
                Err(px_ipc::IpcError::PeerClosed) => return Lost::Ended,
                Err(_) => return Lost::Protocol,
            }
        }
    }

    /// Whether the kernel says that the process has shut itself in.
    fn is_confined(&self) -> bool {
        let child = self.shared.child.lock();
        let child = child.unwrap_or_else(PoisonError::into_inner);
        child.as_ref().is_some_and(|c| c.verify_stage_two().is_ok())
    }

    fn answer(&self, message: &ToPage) {
        if let Ok(frame) = px_ipc::encode_frame(message) {
            let owed = frame.len();
            self.shared.owed.fetch_add(owed, Ordering::Relaxed);
            let _ = self.out.send(Out { frame, owed });
        }
    }

    fn send_face(&self, face: FaceId) {
        let bytes = self.faces.read(face);
        let bytes = bytes.as_deref().unwrap_or_default();
        let count = bytes.len().div_ceil(MAX_CHUNK_BYTES).max(1);
        for i in 0..count {
            let from = i * MAX_CHUNK_BYTES;
            let to = bytes.len().min(from + MAX_CHUNK_BYTES);
            let piece = bytes.get(from..to).unwrap_or_default().to_vec();
            let Ok(bytes) = Raw::new(piece) as Result<Chunk, _> else {
                return;
            };
            let last = i + 1 == count;
            self.answer(&ToPage::FaceBytes { bytes, last });
        }
    }
}
