//! The process that reads what servers write (ADR 064), from the broker's side.
//!
//! A [`NetProcess`] is one `px-net` process, made under the sandbox policy or not at all.
//! The broker links nothing that reads TLS or HTTP: it sends [`ToNet`]s and hands each
//! [`FromNet`] to whoever has the [`NetLine`] that it is about.
//!
//! # What it can do to the broker
//!
//! One thread reads what it says. What does not decode, a line that was never opened or
//! more than [`OWED`] bytes that nobody has taken ends it, and with it every connection it
//! was reading. The next line starts another. One that is asked something and says nothing
//! is ended by whoever waits ([`NetLine::give_up`]).

use std::collections::HashMap;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use px_ipc::net::{FromNet, LineId, ToNet};
use px_ipc::{Channel, IpcError};

use crate::page::Lost;

/// How much of what it said may wait for somebody to take it.
const OWED: usize = 256 << 20;

/// What it is told before it is asked anything.
pub type Begin = Box<dyn Fn() -> Vec<ToNet> + Send + Sync>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// See the module documentation.
pub struct NetProcess {
    program: PathBuf,
    begin: Begin,
    live: Mutex<Option<Arc<Live>>>,
}

/// Where the program is: next to this one, and nowhere else. Not a search path: the broker
/// starts the one it was shipped with.
#[must_use]
pub fn program() -> Option<PathBuf> {
    let mut path = std::env::current_exe().ok()?;
    path.pop();
    path.push(if cfg!(windows) {
        "px-net.exe"
    } else {
        "px-net"
    });
    Some(path)
}

impl NetProcess {
    /// One that runs `program` once there is a line for it, and is told what `begin` says
    /// first.
    #[must_use]
    pub fn new(program: PathBuf, begin: Begin) -> NetProcess {
        NetProcess {
            program,
            begin,
            live: Mutex::new(None),
        }
    }

    /// Have it run, if it does not. This waits until it does.
    pub fn start(&self) -> Result<(), Lost> {
        self.live().map(|_| ())
    }

    /// A new line.
    pub fn line(&self) -> Result<NetLine, Lost> {
        self.live()?.line()
    }

    /// Tell it once more what it is told first, for something of that has changed. One that
    /// does not run hears it when it does.
    pub fn begin_again(&self) -> Result<(), Lost> {
        let live = lock(&self.live).as_ref().map(Arc::clone);
        let Some(live) = live.filter(|l| !l.is_over()) else {
            return Ok(());
        };
        (self.begin)().iter().try_for_each(|m| live.tell(m))
    }

    /// The operating system's number for it, for tests that ask the kernel about it.
    #[must_use]
    pub fn process_id(&self) -> Option<u32> {
        let live = lock(&self.live);
        let child = lock(&live.as_ref()?.child);
        child.as_ref().map(px_sandbox::SandboxedChild::id)
    }

    fn live(&self) -> Result<Arc<Live>, Lost> {
        // Whoever comes second waits for the first to have started it.
        let mut live = lock(&self.live);
        if let Some(l) = live.as_ref().filter(|l| !l.is_over()) {
            return Ok(Arc::clone(l));
        }
        let new = self.spawn()?;
        *live = Some(Arc::clone(&new));
        Ok(new)
    }

    fn spawn(&self) -> Result<Arc<Live>, Lost> {
        if !self.program.is_file() {
            return Err(Lost::Missing);
        }
        let mut child = px_sandbox::spawn(&self.program).map_err(|_| Lost::Unconfined)?;
        let (Some(from), Some(to)) = (child.take_stdout(), child.take_stdin()) else {
            let _ = child.kill();
            return Err(Lost::Ended);
        };
        let mut said = Channel::new(BufReader::new(from), std::io::sink());
        let up = said.recv::<FromNet>();
        // The kernel is asked, not the process, before anything goes in.
        let confined = !cfg!(target_os = "linux") || child.verify_stage_two().is_ok();
        let why = match up {
            Ok(FromNet::Up) if confined => None,
            Ok(FromNet::Up) => Some(Lost::Unconfined),
            Ok(_) => Some(Lost::Protocol),
            Err(_) => Some(Lost::Ended),
        };
        if let Some(why) = why {
            let _ = child.kill();
            let _ = child.wait();
            return Err(why);
        }
        let (from, _) = said.into_parts();
        Live::begin(Some(child), from, to, &(self.begin)())
    }
}

impl Drop for NetProcess {
    fn drop(&mut self) {
        if let Some(live) = lock(&self.live).take() {
            live.end();
        }
    }
}

/// One that runs.
struct Live {
    child: Mutex<Option<px_sandbox::SandboxedChild>>,
    to: Mutex<Box<dyn Write + Send>>,
    lines: Mutex<Lines>,
    owed: AtomicUsize,
    over: AtomicBool,
}

#[derive(Default)]
struct Lines {
    next: u32,
    open: HashMap<LineId, Sender<FromNet>>,
}

impl Live {
    fn begin(
        child: Option<px_sandbox::SandboxedChild>,
        from: impl Read + Send + 'static,
        to: impl Write + Send + 'static,
        first: &[ToNet],
    ) -> Result<Arc<Live>, Lost> {
        let live = Arc::new(Live {
            child: Mutex::new(child),
            to: Mutex::new(Box::new(BufWriter::new(to))),
            lines: Mutex::default(),
            owed: AtomicUsize::new(0),
            over: AtomicBool::new(false),
        });
        let listening = Arc::clone(&live);
        let started = std::thread::Builder::new()
            .name("net".to_string())
            .spawn(move || {
                let _ = listening.listen(from);
                listening.end();
            });
        if started.is_err() || first.iter().any(|m| live.tell(m).is_err()) {
            live.end();
            return Err(Lost::Ended);
        }
        Ok(live)
    }

    fn listen(&self, from: impl Read) -> Result<(), IpcError> {
        let mut channel = Channel::new(from, std::io::sink());
        loop {
            let message = channel.recv::<FromNet>()?;
            let line = message.line().ok_or(IpcError::Malformed)?;
            let lines = lock(&self.lines);
            let Some(to) = lines.open.get(&line) else {
                // It may not have heard yet that a line is closed. One that never was is
                // another matter.
                if line.0 < lines.next {
                    continue;
                }
                return Err(IpcError::Malformed);
            };
            let size = message.size();
            if self.owed.fetch_add(size, Ordering::Relaxed) + size > OWED {
                return Err(IpcError::Malformed);
            }
            if to.send(message).is_err() {
                self.owed.fetch_sub(size, Ordering::Relaxed);
            }
        }
    }

    fn tell(&self, message: &ToNet) -> Result<(), Lost> {
        let frame = px_ipc::encode_frame(message).map_err(|_| Lost::Protocol)?;
        if self.is_over() {
            return Err(Lost::Ended);
        }
        let told = px_ipc::write_frame(&mut *lock(&self.to), &frame);
        told.map_err(|_| {
            // Whoever listens hears of it too, but later, and the next line would be
            // opened with it until then.
            self.end();
            Lost::Ended
        })
    }

    fn line(self: &Arc<Self>) -> Result<NetLine, Lost> {
        let (to, said) = channel();
        let mut lines = lock(&self.lines);
        let id = LineId(lines.next);
        // Numbers are not used again.
        lines.next = lines.next.checked_add(1).ok_or(Lost::Ended)?;
        lines.open.insert(id, to);
        drop(lines);
        // It may have ended in between, and then nobody else hangs up.
        if self.is_over() {
            return Err(Lost::Ended);
        }
        Ok(NetLine {
            live: Arc::clone(self),
            id,
            said,
        })
    }

    fn is_over(&self) -> bool {
        self.over.load(Ordering::Acquire)
    }

    fn end(&self) {
        self.over.store(true, Ordering::Release);
        if let Some(mut child) = lock(&self.child).take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        // Whoever waits hears that nothing more will come.
        lock(&self.lines).open.clear();
    }
}

/// One connection's end of the conversation.
pub struct NetLine {
    live: Arc<Live>,
    id: LineId,
    said: Receiver<FromNet>,
}

/// Speaks for a line while somebody else listens to it.
#[derive(Clone)]
pub struct Teller {
    live: Arc<Live>,
    id: LineId,
}

impl Teller {
    /// The number of the line.
    #[must_use]
    pub fn id(&self) -> LineId {
        self.id
    }

    pub fn tell(&self, message: &ToNet) -> Result<(), Lost> {
        self.live.tell(message)
    }

    /// One more line in the same process, which reads this one too.
    pub fn line(&self) -> Result<NetLine, Lost> {
        self.live.line()
    }

    /// See [`NetLine::give_up`].
    pub fn give_up(&self) {
        self.live.end();
    }
}

impl NetLine {
    /// Whoever speaks for it from another thread.
    #[must_use]
    pub fn teller(&self) -> Teller {
        Teller {
            live: Arc::clone(&self.live),
            id: self.id,
        }
    }

    /// The number messages about it are to have.
    #[must_use]
    pub fn id(&self) -> LineId {
        self.id
    }

    pub fn tell(&self, message: &ToNet) -> Result<(), Lost> {
        self.live.tell(message)
    }

    /// The next thing that was said of it, if that comes in time.
    pub fn hear(&self, at_most: Duration) -> Result<Option<FromNet>, Lost> {
        match self.said.recv_timeout(at_most) {
            Ok(message) => {
                let size = message.size();
                self.live.owed.fetch_sub(size, Ordering::Relaxed);
                Ok(Some(message))
            }
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(Lost::Ended),
        }
    }

    /// End the process: it has not answered, or not with sense.
    pub fn give_up(&self) {
        self.live.end();
    }
}

impl Drop for NetLine {
    fn drop(&mut self) {
        lock(&self.live.lines).open.remove(&self.id);
        for message in self.said.try_iter() {
            self.live.owed.fetch_sub(message.size(), Ordering::Relaxed);
        }
        if !self.live.is_over() {
            let _ = self.live.tell(&ToNet::Close { line: self.id });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use px_ipc::net::{Piece, Turn};
    use std::io::{PipeReader, PipeWriter, pipe};

    /// A process that is this test.
    fn stand_in() -> (Arc<Live>, Channel<PipeReader, PipeWriter>) {
        let (from, their_out) = pipe().expect("a pipe");
        let (their_in, to) = pipe().expect("a pipe");
        let live = Live::begin(None, from, to, &[]).expect("a process");
        (live, Channel::new(their_in, their_out))
    }

    fn turn(line: LineId) -> FromNet {
        FromNet::Turn {
            line,
            turn: Turn::Ready,
            answered: false,
        }
    }

    const SOON: Duration = Duration::from_secs(20);

    #[test]
    fn each_line_hears_what_is_said_of_it() {
        let (live, mut them) = stand_in();
        let (a, b) = (live.line().unwrap(), live.line().unwrap());
        b.tell(&ToNet::Ended { line: b.id() }).unwrap();
        assert_eq!(them.recv::<ToNet>().unwrap(), ToNet::Ended { line: b.id() });
        them.send(&turn(b.id())).unwrap();
        them.send(&turn(a.id())).unwrap();
        assert_eq!(a.hear(SOON), Ok(Some(turn(a.id()))));
        assert_eq!(b.hear(SOON), Ok(Some(turn(b.id()))));
        assert_eq!(a.hear(Duration::ZERO), Ok(None));
        // One that is closed says so, and what is still said of it is nobody's fault.
        let id = a.id();
        drop(a);
        assert_eq!(them.recv::<ToNet>().unwrap(), ToNet::Close { line: id });
        them.send(&turn(id)).unwrap();
        them.send(&turn(b.id())).unwrap();
        assert_eq!(b.hear(SOON), Ok(Some(turn(b.id()))));
        assert_eq!(live.owed.load(Ordering::Relaxed), 0);
        drop(them);
        assert_eq!(b.hear(SOON), Err(Lost::Ended));
        assert_eq!(live.line().err(), Some(Lost::Ended));
    }

    /// It may be seen that nobody reads before it is seen that nobody writes.
    #[test]
    fn one_that_cannot_be_told_anything_is_over() {
        let (live, them) = stand_in();
        let a = live.line().unwrap();
        let (theirs, _to) = them.into_parts();
        drop(theirs);
        let said = a.tell(&ToNet::Ended { line: a.id() });
        assert_eq!(said, Err(Lost::Ended));
        assert!(live.is_over());
        assert_eq!(live.line().err(), Some(Lost::Ended));
    }

    #[test]
    fn a_line_that_never_was_ends_it() {
        for wrong in [turn(LineId(7)), FromNet::Up] {
            let (live, mut them) = stand_in();
            let a = live.line().unwrap();
            them.send(&wrong).unwrap();
            assert_eq!(a.hear(SOON), Err(Lost::Ended), "{wrong:?}");
        }
    }

    #[test]
    fn what_does_not_decode_ends_it() {
        let (live, them) = stand_in();
        let a = live.line().unwrap();
        let (_theirs, mut to) = them.into_parts();
        to.write_all(&[1, 0, 0, 0, 0xD1]).unwrap();
        assert_eq!(a.hear(SOON), Err(Lost::Ended));
    }

    #[test]
    fn more_than_anyone_takes_ends_it() {
        let (live, mut them) = stand_in();
        let a = live.line().unwrap();
        let flood = FromNet::Body {
            line: a.id(),
            bytes: Piece::new(vec![0; px_ipc::net::MAX_PIECE_BYTES]).unwrap(),
        };
        let most = OWED / flood.size() + 2;
        let sent = (0..10 * most).take_while(|_| them.send(&flood).is_ok());
        // The pipe holds less than one of them.
        assert!(sent.count() <= most + 2);
        // What was said before that is still there.
        while a.hear(SOON).is_ok() {}
        assert!(live.is_over());
        assert!(live.owed.load(Ordering::Relaxed) <= OWED + flood.size());
    }

    #[test]
    fn giving_up_is_heard_by_everybody() {
        let (live, _them) = stand_in();
        let (a, b) = (live.line().unwrap(), live.line().unwrap());
        a.give_up();
        assert_eq!(b.hear(SOON), Err(Lost::Ended));
    }

    #[test]
    fn a_program_that_is_not_there_is_missing() {
        let p = NetProcess::new(PathBuf::from("no/such/program"), Box::new(Vec::new));
        assert_eq!(p.line().err(), Some(Lost::Missing));
    }
}
