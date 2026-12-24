//! The programs that are connected to the browser, and the process that reads what they
//! say (ADR 078), from the broker's side.
//!
//! There is a [`Guests`] while the reader has it turned on, and with it an end to connect
//! to and one `px-mcp` process, made under the sandbox policy or not at all. When it is
//! dropped, both are gone, and so is everyone who was connected.
//!
//! # What can be done to the broker
//!
//! A program may write as much as it likes and read nothing: it is read as fast as the
//! process takes it, and hung up on when more than [`OWED`] bytes wait for it. The process
//! reads what strangers wrote, so what it says is decoded with limits, a guest that it
//! speaks of has to have been there, and what makes no sense ends it, and everything. The
//! window never waits for it: what it is told is written by a thread of its own, and one
//! that does not read ends too.

use std::collections::HashMap;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use px_ipc::mcp::{Act, ActId, FromMcp, GuestId, Outcome, Piece, ToMcp};
use px_ipc::{Channel, IpcError};
use px_sandbox::local::{Listener, Stream};

use crate::page::Lost;

/// How much may wait for a program, or for the process, to read it.
const OWED: usize = 32 << 20;
/// How many may be connected at once.
const MOST: usize = 8;
/// How much is read of one at a time.
const READ: usize = 64 << 10;
/// How often whoever waits for programs looks whether it is still to.
const LOOK: Duration = Duration::from_millis(200);

/// How long those that talk with guests are waited for when it is over.
const GOES: Duration = Duration::from_secs(1);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What has happened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum News {
    /// A program has connected.
    Came(GuestId),
    /// It says that this is its name.
    Called(GuestId, String),
    /// It asks for something, which is to be answered with [`Guests::did`].
    Asks(GuestId, ActId, Act),
    /// It does not wait for that any more.
    Forget(GuestId, ActId),
    /// It is gone.
    Left(GuestId),
    /// The process has ended, and with it everything.
    Over,
}

/// Why there can be none.
#[derive(Debug)]
pub enum Closed {
    /// The process could not be had.
    Process(Lost),
    /// Another window has the end that programs connect to.
    Elsewhere,
    /// This computer has no place for it that is only this user's.
    NoPlace(std::io::Error),
}

/// Where the program is: next to this one, and nowhere else.
#[must_use]
pub fn program() -> Option<PathBuf> {
    let mut path = std::env::current_exe().ok()?;
    path.set_file_name(if cfg!(windows) {
        "px-mcp.exe"
    } else {
        "px-mcp"
    });
    Some(path)
}

/// See the module documentation.
pub struct Guests {
    all: Arc<All>,
    news: Receiver<News>,
    door: Option<JoinHandle<()>>,
}

struct All {
    child: Mutex<Option<px_sandbox::SandboxedChild>>,
    to: Mutex<Sender<Vec<u8>>>,
    owed: AtomicUsize,
    here: Mutex<Here>,
    news: Mutex<Sender<News>>,
    over: AtomicBool,
    /// The threads that hold an end of a guest.
    talks: Mutex<Vec<JoinHandle<()>>>,
}

#[derive(Default)]
struct Here {
    next: u32,
    guests: HashMap<GuestId, Guest>,
}

struct Guest {
    says: Sender<Vec<u8>>,
    owed: Arc<AtomicUsize>,
    stream: Stream,
}

impl Guests {
    /// Begin: programs of this user can connect to `name` from now on, and `program` reads
    /// what they say.
    pub fn open(program: &std::path::Path, name: &str) -> Result<Guests, Closed> {
        let door = Listener::open(name).map_err(|e| match e.kind() {
            std::io::ErrorKind::AddrInUse => Closed::Elsewhere,
            _ => Closed::NoPlace(e),
        })?;
        let lost = Closed::Process;
        if !program.is_file() {
            return Err(lost(Lost::Missing));
        }
        let mut child = px_sandbox::spawn(program).map_err(|_| lost(Lost::Unconfined))?;
        let (Some(from), Some(to)) = (child.take_stdout(), child.take_stdin()) else {
            let _ = child.kill();
            return Err(lost(Lost::Ended));
        };
        let mut said = Channel::new(BufReader::new(from), std::io::sink());
        let up = said.recv::<FromMcp>();
        // The kernel is asked, not the process, before anything goes in.
        let confined = !cfg!(target_os = "linux") || child.verify_stage_two().is_ok();
        let why = match up {
            Ok(FromMcp::Up) if confined => None,
            Ok(FromMcp::Up) => Some(Lost::Unconfined),
            Ok(_) => Some(Lost::Protocol),
            Err(_) => Some(Lost::Ended),
        };
        if let Some(why) = why {
            let _ = child.kill();
            let _ = child.wait();
            return Err(lost(why));
        }
        let (from, _) = said.into_parts();
        Self::begin(Some(child), from, to, door).ok_or(lost(Lost::Ended))
    }

    fn begin(
        child: Option<px_sandbox::SandboxedChild>,
        from: impl Read + Send + 'static,
        to: impl Write + Send + 'static,
        door: Listener,
    ) -> Option<Guests> {
        let (out, news) = channel();
        let (tells, told) = channel::<Vec<u8>>();
        let all = Arc::new(All {
            child: Mutex::new(child),
            to: Mutex::new(tells),
            owed: AtomicUsize::new(0),
            here: Mutex::default(),
            news: Mutex::new(out),
            over: AtomicBool::new(false),
            talks: Mutex::default(),
        });
        let mut guests = Guests {
            all: Arc::clone(&all),
            news,
            door: None,
        };
        let hears = Arc::clone(&all);
        thread("mcp out", move || {
            let _ = hears.listen(from);
            hears.end();
        })?;
        let tells = Arc::clone(&all);
        let mut to = BufWriter::new(to);
        thread("mcp in", move || {
            while !tells.is_over() {
                let frame = match told.recv_timeout(LOOK) {
                    Ok(frame) => frame,
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                };
                if px_ipc::write_frame(&mut to, &frame).is_err() {
                    break;
                }
                tells.owed.fetch_sub(frame.len(), Ordering::Relaxed);
            }
            tells.end();
        })?;
        guests.door = Some(thread("door", move || all.open_to(door))?);
        Some(guests)
    }

    /// What has happened since the last time.
    pub fn news(&self) -> Vec<News> {
        self.news.try_iter().collect()
    }

    /// Say what came of something that a program asked for.
    pub fn did(&self, guest: GuestId, act: ActId, outcome: Outcome) {
        let did = ToMcp::Did {
            guest,
            act,
            outcome,
        };
        self.all.tell(&did);
    }

    /// The same for words or a picture, which may take several messages. `piece` makes the
    /// outcome of each.
    pub fn did_in_pieces(
        &self,
        guest: GuestId,
        act: ActId,
        bytes: &[u8],
        piece: impl Fn(Piece, bool) -> Outcome,
    ) {
        let most = px_ipc::mcp::MAX_PIECE_BYTES;
        let mut rest = bytes;
        loop {
            let (now, after) = rest.split_at(rest.len().min(most));
            rest = after;
            let Ok(now) = Piece::new(now.to_vec()) else {
                return;
            };
            self.did(guest, act, piece(now, rest.is_empty()));
            if rest.is_empty() {
                return;
            }
        }
    }

    /// The operating system's number for the process, for tests that ask the kernel.
    #[must_use]
    pub fn process_id(&self) -> Option<u32> {
        let child = lock(&self.all.child);
        child.as_ref().map(px_sandbox::SandboxedChild::id)
    }
}

impl Drop for Guests {
    fn drop(&mut self) {
        self.all.end();
        // Afterwards there is nothing to connect to.
        if let Some(door) = self.door.take() {
            let _ = door.join();
        }
        // On Windows the name is taken for as long as one end of it is open anywhere, and who
        // switches this off and on again would be told that another window has it. All of them
        // were hung up on, so this is short.
        let began = Instant::now();
        while lock(&self.all.talks).iter().any(|t| !t.is_finished()) && began.elapsed() < GOES {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

fn thread(name: &str, work: impl FnOnce() + Send + 'static) -> Option<JoinHandle<()>> {
    std::thread::Builder::new()
        .name(name.to_string())
        .spawn(work)
        .ok()
}

impl All {
    fn say(&self, news: News) {
        // Nobody listens any more when the window is going.
        let _ = lock(&self.news).send(news);
    }

    fn tell(&self, message: &ToMcp) {
        let Ok(frame) = px_ipc::encode_frame(message) else {
            return;
        };
        let n = frame.len();
        let owed = self.owed.fetch_add(n, Ordering::Relaxed) + n;
        if owed > OWED || lock(&self.to).send(frame).is_err() {
            self.end();
        }
    }

    fn is_over(&self) -> bool {
        self.over.load(Ordering::Acquire)
    }

    fn end(&self) {
        if self.over.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Some(mut child) = lock(&self.child).take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        for (_, g) in lock(&self.here).guests.drain() {
            g.stream.hang_up();
        }
        self.say(News::Over);
    }

    /// Let programs in until it is over.
    fn open_to(self: &Arc<Self>, mut door: Listener) {
        while !self.is_over() {
            match door.accept(LOOK) {
                Ok(Some(stream)) => {
                    let _ = self.welcome(stream);
                }
                Ok(None) => {}
                // It may be that too much is open in this process; that passes.
                Err(_) => std::thread::sleep(LOOK),
            }
        }
    }

    fn welcome(self: &Arc<Self>, stream: Stream) -> std::io::Result<()> {
        let (mut reads, mut writes) = (stream.another()?, stream.another()?);
        let (says, said) = channel::<Vec<u8>>();
        let owed = Arc::new(AtomicUsize::new(0));
        let guest = {
            let mut here = lock(&self.here);
            if here.guests.len() >= MOST || self.is_over() {
                stream.hang_up();
                return Ok(());
            }
            let id = GuestId(here.next);
            // Numbers are not used again.
            let next = here.next.checked_add(1);
            here.next = next.ok_or(std::io::ErrorKind::OutOfMemory)?;
            let guest = Guest {
                says,
                owed: Arc::clone(&owed),
                stream,
            };
            here.guests.insert(id, guest);
            id
        };
        self.tell(&ToMcp::Comes { guest });
        self.say(News::Came(guest));
        let all = Arc::clone(self);
        let reading = thread("guest in", move || {
            let mut bytes = vec![0; READ];
            while let Ok(n @ 1..) = reads.read(&mut bytes) {
                let bytes = bytes.get(..n).unwrap_or_default().to_vec();
                let Ok(bytes) = Piece::new(bytes) else { break };
                all.tell(&ToMcp::Came { guest, bytes });
            }
            all.leaves(guest);
        });
        let all = Arc::clone(self);
        let writing = thread("guest out", move || {
            while let Ok(bytes) = said.recv() {
                if writes.write_all(&bytes).is_err() {
                    break;
                }
                owed.fetch_sub(bytes.len(), Ordering::Relaxed);
            }
            all.leaves(guest);
        });
        if reading.is_none() || writing.is_none() {
            self.leaves(guest);
        }
        let mut talks = lock(&self.talks);
        talks.retain(|t| !t.is_finished());
        talks.extend(reading.into_iter().chain(writing));
        Ok(())
    }

    /// A guest is gone, or is to go. This is heard once.
    fn leaves(&self, guest: GuestId) {
        let gone = lock(&self.here).guests.remove(&guest);
        if let Some(g) = gone {
            g.stream.hang_up();
            self.tell(&ToMcp::Left { guest });
            self.say(News::Left(guest));
        }
    }

    fn listen(&self, from: impl Read) -> Result<(), IpcError> {
        let mut channel = Channel::new(from, std::io::sink());
        loop {
            let message = channel.recv::<FromMcp>()?;
            let guest = message.guest().ok_or(IpcError::Malformed)?;
            {
                let here = lock(&self.here);
                if !here.guests.contains_key(&guest) {
                    // It may not have heard yet that one has left. One that never came is
                    // another matter.
                    if guest.0 < here.next {
                        continue;
                    }
                    return Err(IpcError::Malformed);
                }
            }
            match message {
                FromMcp::Up => return Err(IpcError::Malformed),
                FromMcp::Says { bytes, .. } => self.hand(guest, bytes.into_vec()),
                FromMcp::Called { name, .. } => {
                    self.say(News::Called(guest, name.into_string()));
                }
                FromMcp::Asks { act, what, .. } => self.say(News::Asks(guest, act, what)),
                FromMcp::Forget { act, .. } => self.say(News::Forget(guest, act)),
                FromMcp::HangUp { .. } => self.leaves(guest),
            }
        }
    }

    /// Something to be written to a guest.
    fn hand(&self, guest: GuestId, bytes: Vec<u8>) {
        let taken = lock(&self.here).guests.get(&guest).is_some_and(|g| {
            let n = bytes.len();
            g.owed.fetch_add(n, Ordering::Relaxed) + n <= OWED && g.says.send(bytes).is_ok()
        });
        if !taken {
            self.leaves(guest);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use px_ipc::mcp::TabNo;
    use std::io::{PipeReader, PipeWriter, pipe};

    const SOON: Duration = Duration::from_secs(20);

    /// A process that is this test, and the name that programs connect to.
    fn stand_in(what: &str) -> Option<(Guests, Channel<PipeReader, PipeWriter>, String)> {
        let name = format!("px-guests-{what}-{}", std::process::id());
        let door = match Listener::open(&name) {
            Ok(d) => d,
            Err(_) if cfg!(unix) && std::env::var_os("XDG_RUNTIME_DIR").is_none() => {
                eprintln!("no XDG_RUNTIME_DIR here");
                return None;
            }
            Err(e) => panic!("{e}"),
        };
        let (from, their_out) = pipe().expect("a pipe");
        let (their_in, to) = pipe().expect("a pipe");
        let guests = Guests::begin(None, from, to, door).expect("guests");
        Some((guests, Channel::new(their_in, their_out), name))
    }

    fn next(g: &Guests) -> News {
        g.news.recv_timeout(SOON).expect("news")
    }

    #[test]
    fn mcp_guests_what_they_say_goes_in_and_answers_come_back() {
        let Some((g, mut them, name)) = stand_in("both") else {
            return;
        };
        let mut a = px_sandbox::local::connect(&name).expect("connect");
        a.write_all(b"hello\n").expect("write");
        let id = GuestId(0);
        assert_eq!(next(&g), News::Came(id));
        assert_eq!(
            them.recv::<ToMcp>().expect("said"),
            ToMcp::Comes { guest: id }
        );
        let ToMcp::Came { bytes, .. } = them.recv().expect("said") else {
            panic!()
        };
        assert_eq!(bytes.as_slice(), b"hello\n");
        let what = Act::Read(TabNo(4));
        let asks = FromMcp::Asks {
            guest: id,
            act: ActId(9),
            what: what.clone(),
        };
        them.send(&asks).expect("send");
        assert_eq!(next(&g), News::Asks(id, ActId(9), what));
        g.did_in_pieces(
            id,
            ActId(9),
            &vec![b'x'; px_ipc::mcp::MAX_PIECE_BYTES + 1],
            |bytes, last| Outcome::Words { bytes, last },
        );
        for size in [px_ipc::mcp::MAX_PIECE_BYTES, 1] {
            let ToMcp::Did {
                outcome: Outcome::Words { bytes, last },
                ..
            } = them.recv().expect("said")
            else {
                panic!()
            };
            assert_eq!((bytes.as_slice().len(), last), (size, size == 1));
        }
        let says = FromMcp::Says {
            guest: id,
            bytes: Piece::new(b"yes\n".to_vec()).expect("a piece"),
        };
        them.send(&says).expect("send");
        let mut four = [0; 4];
        a.read_exact(&mut four).expect("read");
        assert_eq!(&four, b"yes\n");
        drop(a);
        assert_eq!(next(&g), News::Left(id));
        assert_eq!(
            them.recv::<ToMcp>().expect("said"),
            ToMcp::Left { guest: id }
        );
    }

    #[test]
    fn mcp_guests_all_are_gone_when_it_is_turned_off() {
        let Some((g, them, name)) = stand_in("off") else {
            return;
        };
        let mut a = px_sandbox::local::connect(&name).expect("connect");
        assert_eq!(next(&g), News::Came(GuestId(0)));
        drop(g);
        assert_eq!(a.read(&mut [0; 4]).unwrap_or(0), 0);
        assert!(px_sandbox::local::connect(&name).is_err());
        drop(them);
    }

    #[test]
    fn mcp_guests_the_name_is_free_as_soon_as_it_is_over() {
        for _ in 0..3 {
            let Some((g, _them, name)) = stand_in("again") else {
                return;
            };
            let a = px_sandbox::local::connect(&name).expect("connect");
            assert_eq!(next(&g), News::Came(GuestId(0)));
            drop(g);
            drop(a);
        }
    }

    #[test]
    fn mcp_guests_what_makes_no_sense_ends_everything() {
        for wrong in [FromMcp::Up, FromMcp::HangUp { guest: GuestId(3) }] {
            let Some((g, mut them, name)) = stand_in("sense") else {
                return;
            };
            let _a = px_sandbox::local::connect(&name).expect("connect");
            assert_eq!(next(&g), News::Came(GuestId(0)));
            them.send(&wrong).expect("send");
            let more: Vec<News> = std::iter::from_fn(|| g.news.recv_timeout(SOON).ok())
                .take_while(|n| *n != News::Over)
                .collect();
            assert_eq!(more, []);
        }
    }

    #[test]
    fn mcp_guests_a_process_that_does_not_listen_is_not_waited_for() {
        let Some((g, them, name)) = stand_in("deaf") else {
            return;
        };
        let _a = px_sandbox::local::connect(&name).expect("connect");
        assert_eq!(next(&g), News::Came(GuestId(0)));
        let much = vec![b'x'; 1 << 20];
        for _ in 0..OWED >> 20 {
            g.did_in_pieces(GuestId(0), ActId(1), &much, |bytes, last| Outcome::Words {
                bytes,
                last,
            });
        }
        assert_eq!(next(&g), News::Over);
        drop(them);
    }

    #[test]
    fn mcp_guests_there_are_only_so_many() {
        let Some((g, _them, name)) = stand_in("many") else {
            return;
        };
        let all: Vec<Stream> = (0..MOST)
            .map(|_| px_sandbox::local::connect(&name).expect("connect"))
            .collect();
        for _ in &all {
            assert!(matches!(next(&g), News::Came(_)));
        }
        let mut more = px_sandbox::local::connect(&name).expect("connect");
        assert_eq!(more.read(&mut [0; 4]).unwrap_or(0), 0, "it is hung up on");
    }
}
