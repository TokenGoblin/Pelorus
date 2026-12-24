//! Connections that many requests go over at once (ADR 088), and which way to a server
//! there is.
//!
//! [`Shared`] is one such connection: two threads move its bytes, one in each direction, and
//! each request has a line of its own on it ([`Many`]). [`Ways`] knows for each partition
//! and server whether there is one. As everywhere here there is no asking for a server
//! alone: two sites have two connections to it, and it does not learn from them that it was
//! one visitor (invariant 2).
//!
//! # Who opens it
//!
//! Whether a server takes many at once is known when TLS is up, and a page asks a server for
//! ten things in one go. The first opens a connection and the others wait for that: then
//! they go over the same one, or each over its own.

use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::fetch::FetchError;
use crate::partition::PartitionKey;
use crate::place::Place;
use crate::talk::{Line, Many, Next, Take, Tell, Turn};
use crate::transport::Cancel;

/// How long one that nobody uses is kept, as in [`crate::pool`].
const IDLE: Duration = Duration::from_secs(45);

/// A request that a server may not see twice does not go over one that has been quiet for
/// this long: it may be dead, and that would be known too late.
const FRESH: Duration = Duration::from_secs(10);

/// How often the threads of one look whether it is still wanted.
const LOOK_UP: Duration = Duration::from_secs(1);

/// How often a request that waits for another to open one looks at whether it is wanted.
const WAIT: Duration = Duration::from_millis(100);

/// How long it counts that a server could not be reached: those that waited for it try by
/// themselves, all at once.
const NOT_REACHED: Duration = Duration::from_secs(5);

/// How many servers are remembered.
const MOST: usize = 256;

/// The most that is read at once.
const PIECE: usize = 64 * 1024;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// See the module documentation.
pub(crate) struct Shared {
    many: Arc<dyn Many>,
    socket: TcpStream,
    pub place: Place,
    use_of: Mutex<Use>,
    /// No more requests go over it.
    leaving: AtomicBool,
    over: AtomicBool,
}

struct Use {
    /// When the server last said something, and when a request last began or ended.
    heard: Instant,
    used: Instant,
    /// How many requests are on it.
    now: usize,
}

impl Shared {
    /// Have the two threads begin.
    pub fn begin(
        socket: TcpStream,
        many: Arc<dyn Many>,
        place: Place,
    ) -> Result<Arc<Shared>, FetchError> {
        socket
            .set_read_timeout(Some(LOOK_UP))
            .map_err(FetchError::Io)?;
        let now = Instant::now();
        let new = Arc::new(Shared {
            many,
            socket,
            place,
            use_of: Mutex::new(Use {
                heard: now,
                used: now,
                now: 0,
            }),
            leaving: AtomicBool::new(false),
            over: AtomicBool::new(false),
        });
        for (name, run) in [
            ("net-in", Shared::listen as fn(&Shared)),
            ("net-out", Shared::speak),
        ] {
            let shared = Arc::clone(&new);
            let begun = std::thread::Builder::new()
                .name(name.to_string())
                .spawn(move || {
                    run(&shared);
                    shared.end();
                });
            if let Err(e) = begun {
                new.end();
                return Err(FetchError::Io(e));
            }
        }
        Ok(new)
    }

    /// Give what comes to whoever reads it.
    fn listen(&self) {
        let mut buffer = vec![0u8; PIECE];
        while !self.over.load(Ordering::Acquire) {
            match (&self.socket).read(&mut buffer) {
                Ok(n) if n > 0 => {
                    lock(&self.use_of).heard = Instant::now();
                    let bytes = buffer.get(..n).unwrap_or_default();
                    if self.many.came(Some(bytes)).is_err() {
                        return;
                    }
                }
                Ok(_) => return,
                Err(e) => match e.kind() {
                    ErrorKind::Interrupted => {}
                    ErrorKind::WouldBlock | ErrorKind::TimedOut => {
                        let u = lock(&self.use_of);
                        let unused = u.now == 0 && u.used.elapsed() > IDLE;
                        let left = u.now == 0 && self.leaving.load(Ordering::Relaxed);
                        if unused || left {
                            return;
                        }
                    }
                    _ => return,
                },
            }
        }
    }

    /// Send what is to be sent.
    fn speak(&self) {
        while !self.over.load(Ordering::Acquire) {
            match self.many.next(LOOK_UP) {
                Ok(Next::Wait) => {}
                Ok(Next::Send(bytes)) => {
                    if (&self.socket).write_all(&bytes).is_err() {
                        return;
                    }
                }
                Ok(Next::Leave) => self.leave(),
                Err(_) => return,
            }
        }
    }

    /// Nothing goes over it any more, and whoever waits for an answer hears so.
    fn end(&self) {
        if !self.over.swap(true, Ordering::AcqRel) {
            let _ = self.many.came(None);
            let _ = self.socket.shutdown(Shutdown::Both);
        }
    }

    /// Ask no more on it. What is on it goes on.
    pub fn leave(&self) {
        self.leaving.store(true, Ordering::Relaxed);
    }

    /// Whether another request can go over it: one that may be sent twice, or one that may
    /// not.
    fn takes(&self, repeatable: bool) -> bool {
        !self.leaving.load(Ordering::Relaxed)
            && !self.over.load(Ordering::Acquire)
            && (repeatable || lock(&self.use_of).heard.elapsed() < FRESH)
    }

    /// A line for a request.
    pub fn line(self: &Arc<Self>) -> Result<Box<dyn Line>, FetchError> {
        let line = self.many.stream()?;
        let mut u = lock(&self.use_of);
        u.now += 1;
        u.used = Instant::now();
        drop(u);
        Ok(Box::new(On {
            line,
            on: Arc::clone(self),
        }))
    }
}

/// A line, and the connection it is on, which is in use for as long.
struct On {
    line: Box<dyn Line>,
    on: Arc<Shared>,
}

impl Drop for On {
    fn drop(&mut self) {
        let mut u = lock(&self.on.use_of);
        u.now = u.now.saturating_sub(1);
        u.used = Instant::now();
    }
}

impl Line for On {
    fn tell(
        &mut self,
        what: Tell<'_>,
        cancel: &Cancel,
        out: &mut Take<'_>,
    ) -> Result<Turn, FetchError> {
        self.line.tell(what, cancel, out)
    }

    fn answered(&self) -> bool {
        self.line.answered()
    }

    fn patience(&mut self, patience: Duration) {
        self.line.patience(patience);
    }
}

/// How a server is spoken to.
enum Way {
    /// Somebody is finding out.
    Opening,
    /// One request after another, each on a connection of its own; until then, if that is
    /// only because it could not be reached.
    One(Option<Instant>),
    Many(Arc<Shared>),
}

/// See the module documentation.
#[derive(Default)]
pub(crate) struct Ways {
    all: Mutex<HashMap<PartitionKey, Way>>,
    changed: Condvar,
}

/// What there is for a request.
pub(crate) enum Found<'a> {
    /// Nothing: it is to open one, and say what became of it.
    First(Opening<'a>),
    One,
    Many(Arc<Shared>),
}

/// Whoever finds out how a server is spoken to. The others hear of it, whatever happens.
pub(crate) struct Opening<'a> {
    ways: &'a Ways,
    key: PartitionKey,
    way: Way,
}

impl Opening<'_> {
    /// It takes one after another.
    pub fn one(mut self) {
        self.way = Way::One(None);
    }

    pub fn many(mut self, shared: &Arc<Shared>) {
        self.way = Way::Many(Arc::clone(shared));
    }
}

impl Drop for Opening<'_> {
    fn drop(&mut self) {
        let way = match std::mem::replace(&mut self.way, Way::Opening) {
            Way::Opening => Way::One(Some(Instant::now() + NOT_REACHED)),
            way => way,
        };
        let mut all = lock(&self.ways.all);
        if all.len() >= MOST {
            // Those that take one at a time are found out again; the others are in use.
            all.retain(|_, w| match w {
                Way::Opening => true,
                Way::One(_) => false,
                Way::Many(s) => s.takes(true),
            });
        }
        all.insert(self.key.clone(), way);
        drop(all);
        self.ways.changed.notify_all();
    }
}

impl Ways {
    /// The way there is for a request, waiting for whoever is finding out.
    pub fn find(
        &self,
        key: &PartitionKey,
        repeatable: bool,
        cancel: &Cancel,
    ) -> Result<Found<'_>, FetchError> {
        let mut all = lock(&self.all);
        loop {
            match all.get(key) {
                Some(Way::Opening) => {
                    let waited = self.changed.wait_timeout(all, WAIT);
                    all = waited.unwrap_or_else(PoisonError::into_inner).0;
                    cancel.check()?;
                    continue;
                }
                Some(Way::One(until)) if until.is_none_or(|t| t > Instant::now()) => {
                    return Ok(Found::One);
                }
                Some(Way::Many(shared)) if shared.takes(repeatable) => {
                    return Ok(Found::Many(Arc::clone(shared)));
                }
                // What is on it goes on, and it ends by itself.
                Some(Way::Many(shared)) => shared.leave(),
                Some(Way::One(_)) | None => {}
            }
            all.insert(key.clone(), Way::Opening);
            return Ok(Found::First(Opening {
                ways: self,
                key: key.clone(),
                way: Way::Opening,
            }));
        }
    }

    /// Whether the server of a partition is known to take many requests at once.
    pub fn takes_many(&self, key: &PartitionKey) -> bool {
        matches!(lock(&self.all).get(key), Some(Way::Many(s)) if s.takes(true))
    }

    /// Nothing more goes over the connection of a partition.
    pub fn forget(&self, key: &PartitionKey) {
        let mut all = lock(&self.all);
        if let Some(Way::Many(shared)) = all.get(key) {
            shared.leave();
            all.remove(key);
        }
    }

    /// How many connections there are that take more.
    pub fn len(&self) -> usize {
        let all = lock(&self.all);
        let many = |w: &&Way| matches!(w, Way::Many(s) if s.takes(true));
        all.values().filter(many).count()
    }
}

impl Drop for Ways {
    fn drop(&mut self) {
        for way in lock(&self.all).values() {
            if let Way::Many(shared) = way {
                shared.end();
            }
        }
    }
}
