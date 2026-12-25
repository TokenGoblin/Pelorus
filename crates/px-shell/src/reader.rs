//! What servers write is read in a process of its own ([`px_broker::net`], ADR 064).
//!
//! This is what a connection of [`px_net::transport`] speaks to: it has the socket, and
//! what comes out of that goes to the process and nowhere else. The window makes sense of
//! an answer only once TLS, HTTP and the codings have been taken off it there.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use px_broker::net::{NetLine, NetProcess, Teller, program};
use px_broker::page::Lost;
use px_ipc::gpu::Bounded;
use px_ipc::net::{FromNet, MAX_PIECE_BYTES, MAX_ROOTS, Piece, ToNet};
use px_ipc::page::Raw;
use px_ipc::script::BoundedStr;
use px_net::apart;
use px_net::fetch::FetchError;
use px_net::talk::{Line, Many, Next, Out, Take, Tell, Turn, Wire};
use px_net::transport::Cancel;

/// How often one that waits looks at whether it is still to.
const LOOK_UP: Duration = Duration::from_millis(100);
/// How long the process may take to say something. It has everything it needs.
const PATIENCE: Duration = Duration::from_secs(30);

/// See the module documentation.
pub struct Reader {
    process: NetProcess,
    said: Arc<Said>,
}

/// Whom this computer trusts, for tests that have another.
pub struct Computer {
    /// All of those.
    pub trusted: fn() -> apart::Trusted,
    /// To ask it about the certificates of a server, after which it may trust more.
    pub ask: fn(&[Vec<u8>]),
}

impl Default for Computer {
    fn default() -> Computer {
        Computer {
            trusted: apart::trusted,
            ask: apart::ask,
        }
    }
}

/// What was said of whom this computer trusts.
#[derive(Default)]
struct Said {
    computer: Computer,
    /// What was last said, as a number.
    last: Mutex<u64>,
    /// When that was something else than before.
    changed: Mutex<Option<Instant>>,
    /// The certificates that the computer was asked about, newest last.
    asked: Mutex<Vec<Vec<u8>>>,
}

/// So many of them are remembered.
const ASKED: usize = 64;

impl Reader {
    /// The program that was shipped with this one.
    #[must_use]
    pub fn new() -> Reader {
        Reader::of(program().unwrap_or_default())
    }

    /// `program`, for tests that know where it is.
    #[must_use]
    pub fn of(program: PathBuf) -> Reader {
        Reader::on(program, Computer::default())
    }

    /// `program`, on `computer`.
    #[must_use]
    pub fn on(program: PathBuf, computer: Computer) -> Reader {
        let said = Arc::new(Said {
            computer,
            ..Said::default()
        });
        let here = Arc::clone(&said);
        let begin = move || {
            let trusted = (here.computer.trusted)();
            *held(&here.last) = number(&trusted.ders);
            roots(trusted)
        };
        let process = NetProcess::new(program, Box::new(begin));
        Reader { process, said }
    }

    /// Have the process run before anything needs it.
    pub fn start(&self) {
        // What goes wrong is said by the first who needs it.
        let _ = self.process.start();
    }

    /// The number of the process, for tests.
    #[must_use]
    pub fn process_id(&self) -> Option<u32> {
        self.process.process_id()
    }
}

impl From<NetProcess> for Reader {
    fn from(process: NetProcess) -> Reader {
        let computer = Computer {
            trusted: apart::nobody,
            ask: |_| (),
        };
        let said = Arc::new(Said {
            computer,
            ..Said::default()
        });
        Reader { process, said }
    }
}

impl Default for Reader {
    fn default() -> Self {
        Self::new()
    }
}

fn held<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The same for the same certificates in any order.
fn number(ders: &[Vec<u8>]) -> u64 {
    let each = ders.iter().map(|der| {
        let mut one = DefaultHasher::new();
        der.hash(&mut one);
        one.finish()
    });
    each.fold(0, u64::wrapping_add)
}

/// What this computer trusts, in messages.
fn roots(trusted: apart::Trusted) -> Vec<ToNet> {
    let ders = trusted.ders.into_iter();
    // One that is longer than any certificate is none.
    let mut ders: Vec<_> = ders.filter_map(|d| Raw::new(d).ok()).collect();
    let mut all = Vec::new();
    loop {
        let rest = ders.split_off(ders.len().min(MAX_ROOTS));
        let last = rest.is_empty();
        all.push(ToNet::Roots {
            ders: Bounded::truncated(std::mem::replace(&mut ders, rest)),
            built_in: trusted.built_in && last,
            last,
        });
        if last {
            return all;
        }
    }
}

impl Wire for Reader {
    fn open(&self, name: Option<&str>, many: bool) -> Result<Box<dyn Line>, FetchError> {
        let name = match name.map(|n| BoundedStr::new(n.to_string())).transpose() {
            Ok(name) => name,
            Err(_) => return Err(FetchError::Tls("the name is too long".to_string())),
        };
        let line = self.process.line().map_err(|e| lost(&e))?;
        Ok(Box::new(Apart {
            line,
            name,
            many,
            answered: false,
        }))
    }

    fn takes_many(&self) -> bool {
        true
    }

    /// Windows has a part of what it trusts at hand and gets the rest once it is asked about
    /// it (ADR 030). On Linux the list may have been renewed since it was read. What is
    /// trusted is still what the computer says and nothing of what the server showed.
    fn ask(&self, chain: &[Vec<u8>]) -> bool {
        let Some(top) = chain.last() else {
            return false;
        };
        // One after the other, so that those who wait for the same find it answered.
        let mut asked = held(&self.said.asked);
        let before = *held(&self.said.last);
        if !asked.contains(top) {
            (self.said.computer.ask)(chain);
            if asked.len() >= ASKED {
                asked.remove(0);
            }
            asked.push(top.clone());
        }
        let mut changed = held(&self.said.changed);
        if number(&(self.said.computer.trusted)().ders) == before {
            // This one may have been refused before another brought what it wants.
            return changed.is_some_and(|c| c.elapsed() < PATIENCE);
        }
        *changed = Some(Instant::now());
        self.process.begin_again().is_ok()
    }
}

fn lost(why: &Lost) -> FetchError {
    FetchError::Reader(match why {
        Lost::Missing => px_brand::ui::NO_READER,
        Lost::Unconfined => px_brand::ui::NO_SANDBOX,
        Lost::Ended | Lost::Protocol => px_brand::ui::READER_LOST,
    })
}

struct Apart {
    line: NetLine,
    name: Option<BoundedStr<{ px_ipc::net::MAX_NAME_BYTES }>>,
    many: bool,
    answered: bool,
}

impl Apart {
    fn say(&mut self, what: Tell<'_>) -> Result<(), Lost> {
        let line = self.line.id();
        match what {
            Tell::Begin => self.line.tell(&ToNet::Open {
                line,
                name: self.name.take(),
                many: self.many,
            }),
            Tell::Ask { request, bodiless } => {
                self.answered = false;
                ask(&self.line, request, bodiless)
            }
            // Each is no more than a socket was read for, and has a turn of its own.
            Tell::Came(bytes) => pieces(bytes, |bytes, last| {
                if !last {
                    return Err(Lost::Protocol);
                }
                self.line.tell(&ToNet::Came { line, bytes })
            }),
            Tell::Ended => self.line.tell(&ToNet::Ended { line }),
            Tell::Body { decode } => self.line.tell(&ToNet::Body { line, decode }),
        }
    }

    fn wait(&self, cancel: &Cancel) -> Result<FromNet, FetchError> {
        let since = Instant::now();
        loop {
            match self.line.hear(LOOK_UP) {
                Ok(Some(message)) => return Ok(message),
                Err(why) => return Err(lost(&why)),
                Ok(None) => cancel.check()?,
            }
            if since.elapsed() > PATIENCE {
                self.line.give_up();
            }
        }
    }
}

/// A request, in pieces.
fn ask(line: &NetLine, request: &[u8], bodiless: bool) -> Result<(), Lost> {
    let id = line.id();
    pieces(request, |request, last| {
        line.tell(&ToNet::Ask {
            line: id,
            request,
            last,
            bodiless,
        })
    })
}

/// `bytes` in pieces, one at least.
fn pieces(bytes: &[u8], mut each: impl FnMut(Piece, bool) -> Result<(), Lost>) -> Result<(), Lost> {
    let mut rest = bytes;
    loop {
        let (now, after) = rest.split_at(rest.len().min(MAX_PIECE_BYTES));
        let piece = Piece::new(now.to_vec()).map_err(|_| Lost::Protocol)?;
        each(piece, after.is_empty())?;
        if after.is_empty() {
            return Ok(());
        }
        rest = after;
    }
}

impl Line for Apart {
    fn tell(
        &mut self,
        what: Tell<'_>,
        cancel: &Cancel,
        out: &mut Take<'_>,
    ) -> Result<Turn, FetchError> {
        self.say(what).map_err(|e| lost(&e))?;
        loop {
            match self.wait(cancel)? {
                FromNet::Send { bytes, .. } => out(Out::Send(bytes.into_vec()))?,
                FromNet::Body { bytes, .. } => out(Out::Body(bytes.into_vec()))?,
                FromNet::Turn { turn, answered, .. } => {
                    self.answered = answered;
                    let Some(turn) = apart::turn_of(turn) else {
                        self.line.give_up();
                        return Err(lost(&Lost::Protocol));
                    };
                    return Ok(turn);
                }
                FromNet::Failed { why, answered, .. } => {
                    self.answered = answered;
                    return Err(apart::error_of(why));
                }
                FromNet::Up => {
                    self.line.give_up();
                    return Err(lost(&Lost::Protocol));
                }
            }
        }
    }

    fn answered(&self) -> bool {
        self.answered
    }

    fn share(self: Box<Self>) -> Option<Arc<dyn Many>> {
        Some(Arc::new(Together {
            teller: self.line.teller(),
            line: Mutex::new(self.line),
        }))
    }
}

/// A connection that many requests go over at once (ADR 088). One thread says what came,
/// and another hears what is to be sent; neither waits for the other.
struct Together {
    teller: Teller,
    line: Mutex<NetLine>,
}

impl Many for Together {
    fn came(&self, bytes: Option<&[u8]>) -> Result<(), FetchError> {
        let line = self.teller.id();
        let told = match bytes {
            Some(bytes) => pieces(bytes, |bytes, _| {
                self.teller.tell(&ToNet::Came { line, bytes })
            }),
            None => self.teller.tell(&ToNet::Ended { line }),
        };
        told.map_err(|e| lost(&e))
    }

    fn next(&self, at_most: Duration) -> Result<Next, FetchError> {
        let line = self.line.lock().unwrap_or_else(PoisonError::into_inner);
        let said = line.hear(at_most).map_err(|e| lost(&e))?;
        Ok(match said {
            None => Next::Wait,
            Some(FromNet::Send { bytes, .. }) => Next::Send(bytes.into_vec()),
            Some(FromNet::Turn { turn, .. }) => match apart::turn_of(turn) {
                Some(Turn::More) => Next::Wait,
                Some(Turn::Done { .. }) => Next::Leave,
                _ => return Err(self.nonsense()),
            },
            Some(FromNet::Failed { why, .. }) => return Err(apart::error_of(why)),
            Some(FromNet::Body { .. } | FromNet::Up) => return Err(self.nonsense()),
        })
    }

    fn stream(&self) -> Result<Box<dyn Line>, FetchError> {
        let line = self.teller.line().map_err(|e| lost(&e))?;
        let (id, of) = (line.id(), self.teller.id());
        let told = line.tell(&ToNet::Stream { line: id, of });
        told.map_err(|e| lost(&e))?;
        Ok(Box::new(One {
            line,
            patience: PATIENCE,
            answered: false,
        }))
    }
}

impl Together {
    fn nonsense(&self) -> FetchError {
        self.teller.give_up();
        lost(&Lost::Protocol)
    }
}

/// One of the many. Closing it says that nobody wants its answer any more.
struct One {
    line: NetLine,
    patience: Duration,
    answered: bool,
}

impl Line for One {
    fn tell(
        &mut self,
        what: Tell<'_>,
        cancel: &Cancel,
        out: &mut Take<'_>,
    ) -> Result<Turn, FetchError> {
        let line = self.line.id();
        let told = match what {
            Tell::Ask { request, bodiless } => ask(&self.line, request, bodiless),
            Tell::Body { decode } => self.line.tell(&ToNet::Body { line, decode }),
            // It has no connection of its own to say anything of.
            Tell::Begin | Tell::Came(_) | Tell::Ended => Err(Lost::Protocol),
        };
        told.map_err(|e| lost(&e))?;
        let mut since = Instant::now();
        loop {
            let Some(said) = self.line.hear(LOOK_UP).map_err(|e| lost(&e))? else {
                cancel.check()?;
                if since.elapsed() > self.patience {
                    return Err(FetchError::Io(std::io::ErrorKind::TimedOut.into()));
                }
                continue;
            };
            since = Instant::now();
            match said {
                FromNet::Body { bytes, .. } => {
                    let bytes = bytes.into_vec();
                    let taken = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
                    out(Out::Body(bytes))?;
                    let took = ToNet::Took { line, bytes: taken };
                    self.line.tell(&took).map_err(|e| lost(&e))?;
                }
                FromNet::Turn { turn, answered, .. } => {
                    self.answered = answered;
                    let turn = apart::turn_of(turn);
                    let turn = turn.filter(|t| matches!(t, Turn::Head(_) | Turn::Done { .. }));
                    return turn.ok_or_else(|| self.nonsense());
                }
                FromNet::Failed { why, answered, .. } => {
                    self.answered = answered;
                    return Err(apart::error_of(why));
                }
                FromNet::Send { .. } | FromNet::Up => return Err(self.nonsense()),
            }
        }
    }

    fn answered(&self) -> bool {
        self.answered
    }

    fn patience(&mut self, patience: Duration) {
        self.patience = patience;
    }
}

impl One {
    fn nonsense(&self) -> FetchError {
        self.line.give_up();
        lost(&Lost::Protocol)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_trusted_goes_over_whole() {
        let want = apart::trusted().ders.len();
        let all = roots(apart::trusted());
        let mut got = 0;
        for (i, m) in all.iter().enumerate() {
            let ToNet::Roots { ders, last, .. } = m else {
                panic!("a certificate");
            };
            assert_eq!(*last, i + 1 == all.len());
            got += ders.as_slice().len();
            assert_eq!(m.line(), None);
        }
        assert_eq!(got, want);
    }

    #[test]
    fn a_long_request_is_cut_and_an_empty_one_is_still_sent() {
        for (len, want) in [
            (0, 1),
            (1, 1),
            (MAX_PIECE_BYTES, 1),
            (MAX_PIECE_BYTES + 1, 2),
        ] {
            let bytes = vec![7; len];
            let (mut got, mut ends) = (Vec::new(), Vec::new());
            pieces(&bytes, |p, last| {
                got.extend_from_slice(p.as_slice());
                ends.push(last);
                Ok(())
            })
            .unwrap();
            assert_eq!(got, bytes);
            assert_eq!(ends.len(), want);
            assert_eq!(ends.iter().filter(|e| **e).count(), 1);
        }
    }
}
