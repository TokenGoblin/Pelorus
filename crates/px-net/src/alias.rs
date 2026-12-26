//! Hosts of a site that are only another name for somebody else's (ADR 133).
//!
//! `metrics.shop.example` can be a host of a company that follows people from shop to shop. The
//! address says that it is the shop's, so the shop's cookies go there and no list of companies
//! has it. Only the name service knows, and the system is asked for that.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use px_sandbox::names::{Answer, ask};

use crate::dns::{DnsError, parse_aliases};

/// How long an answer is waited for, which is as long as the way to the host would be.
const PATIENCE: Duration = Duration::from_secs(10);

/// How long an answer is gone by.
const KEPT: Duration = Duration::from_secs(600);

/// How long nothing is asked again after there was no answer.
const PAUSE: Duration = Duration::from_secs(10);

/// How many hosts of a site are remembered, and of how many sites.
const MOST_HOSTS: usize = 200;
const MOST_SITES: usize = 200;

/// How many questions of a site, and of all, may be without an answer at a time. The system
/// cannot be told to stop.
const MOST_OPEN: usize = 16;
const MOST_OPEN_IN_ALL: usize = 256;

/// How often a question that waits for its turn looks whether it has come.
const LOOK_UP: Duration = Duration::from_millis(20);

/// What is behind a host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Behind {
    /// These names, or none.
    Names(Arc<[String]>),
    /// The system knows no such name, or gets no answer. Whether there is a way to the host all
    /// the same is for connecting to find out: it may be in a file on this computer.
    NoAnswer,
    /// There was an answer that says nothing sensible, or none came in all this time. Whoever
    /// runs the name server chooses both, so this is no reason to let anything through.
    Unclear,
}

/// Questions without an answer: one is counted for as long as this is there.
struct Turn(Arc<AtomicUsize>);

static IN_ALL: AtomicUsize = AtomicUsize::new(0);

impl Turn {
    fn take(open: &Arc<AtomicUsize>) -> Option<Turn> {
        // From here on it is given back, whatever happens.
        let turn = Turn(Arc::clone(open));
        let all = IN_ALL.fetch_add(1, Ordering::Relaxed);
        let own = open.fetch_add(1, Ordering::Relaxed);
        (own < MOST_OPEN && all < MOST_OPEN_IN_ALL).then_some(turn)
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        IN_ALL.fetch_sub(1, Ordering::Relaxed);
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// What is known of one host.
#[derive(Debug)]
struct Said {
    since: Instant,
    behind: OnceLock<Behind>,
}

impl Said {
    fn is_good(&self) -> bool {
        let long = match self.behind.get() {
            // Somebody is asking this moment.
            None => return true,
            Some(Behind::Names(_)) => KEPT,
            Some(_) => PAUSE,
        };
        self.since.elapsed() < long
    }
}

/// What is known of the hosts of one site.
#[derive(Debug)]
struct Site {
    since: Instant,
    hosts: HashMap<String, Arc<Said>>,
    open: Arc<AtomicUsize>,
}

/// The names behind hosts, by the site that they are of. Only its own pages ask for them, so
/// that none learns anything of another (invariant 2).
#[derive(Debug, Default)]
pub(crate) struct Aliases(Mutex<HashMap<String, Site>>);

impl Aliases {
    fn all(&self) -> MutexGuard<'_, HashMap<String, Site>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What is behind `host`, which is one of `site`, by way of `ask` when it is not known.
    pub fn of(
        &self,
        site: &str,
        host: &str,
        ask: impl FnOnce(&Arc<AtomicUsize>) -> Behind,
    ) -> Behind {
        let (said, open) = {
            let mut all = self.all();
            if all.len() >= MOST_SITES && !all.contains_key(site) {
                let first = all.iter().min_by_key(|(_, s)| s.since);
                if let Some(name) = first.map(|(n, _)| n.clone()) {
                    all.remove(&name);
                }
            }
            let of = all.entry(site.to_string()).or_insert_with(|| Site {
                since: Instant::now(),
                hosts: HashMap::new(),
                open: Arc::default(),
            });
            of.hosts.retain(|h, s| h != host || s.is_good());
            if of.hosts.len() >= MOST_HOSTS && !of.hosts.contains_key(host) {
                of.hosts.clear();
            }
            let new = || {
                Arc::new(Said {
                    since: Instant::now(),
                    behind: OnceLock::new(),
                })
            };
            let said = of.hosts.entry(host.to_string()).or_insert_with(new);
            (Arc::clone(said), Arc::clone(&of.open))
        };
        // A page asks for ten things of a host at once. One of them asks, the others wait.
        said.behind.get_or_init(|| ask(&open)).clone()
    }

    /// Forget all.
    pub fn clear(&self) {
        self.all().clear();
    }
}

/// Ask the system, for as long as [`PATIENCE`] lasts. `open` are the questions of the site that
/// have no answer yet.
pub(crate) fn from_the_system(host: &str, open: &Arc<AtomicUsize>) -> Behind {
    let until = Instant::now() + PATIENCE;
    let turn = loop {
        if let Some(turn) = Turn::take(open) {
            break turn;
        }
        if Instant::now() >= until {
            return Behind::Unclear;
        }
        thread::sleep(LOOK_UP);
    };
    let (tell, hear) = channel();
    let name = host.to_string();
    let run = move || {
        let _turn = turn;
        // Nobody hears it when it is late.
        let _ = tell.send(ask(&name).map_or(Behind::NoAnswer, |a| read(a, &name)));
    };
    let started = thread::Builder::new().name("names".into()).spawn(run);
    if started.is_err() {
        return Behind::Unclear;
    }
    let left = until.saturating_duration_since(Instant::now());
    hear.recv_timeout(left).unwrap_or(Behind::Unclear)
}

fn read(answer: Answer, host: &str) -> Behind {
    let names = match answer {
        Answer::Names(n) => Ok(n),
        Answer::Message(m) => parse_aliases(&m, host),
    };
    match names {
        Ok(n) => Behind::Names(n.into()),
        Err(DnsError::ServerFailure(_)) => Behind::NoAnswer,
        Err(_) => Behind::Unclear,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(of: &[&str]) -> Behind {
        let all: Vec<String> = of.iter().map(|n| (*n).to_string()).collect();
        Behind::Names(all.into())
    }

    #[test]
    fn a_host_is_asked_about_once() {
        let all = Aliases::default();
        let asked = AtomicUsize::new(0);
        let ask = |_: &Arc<AtomicUsize>| {
            asked.fetch_add(1, Ordering::Relaxed);
            thread::sleep(Duration::from_millis(20));
            names(&["a.example"])
        };
        let of = |ask| all.of("shop.example", "m.shop.example", ask);
        thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| assert_eq!(of(&ask as &dyn Fn(&_) -> _), names(&["a.example"])));
            }
        });
        assert_eq!(asked.load(Ordering::Relaxed), 1);
        all.clear();
        of(&ask);
        assert_eq!(asked.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn what_is_remembered_does_not_pile_up_and_no_site_forgets_for_another() {
        let all = Aliases::default();
        all.of("quiet.example", "a.quiet.example", |_| {
            names(&["x.example"])
        });
        for i in 0..MOST_HOSTS * 3 {
            all.of(
                "loud.example",
                &format!("h{i}.loud.example"),
                |_| names(&[]),
            );
        }
        assert!(all.all()["loud.example"].hosts.len() <= MOST_HOSTS);
        let again = all.of("quiet.example", "a.quiet.example", |_| names(&[]));
        assert_eq!(again, names(&["x.example"]));
        for i in 0..MOST_SITES * 2 {
            all.of(&format!("s{i}.example"), "h", |_| names(&[]));
        }
        assert!(all.all().len() <= MOST_SITES);
    }

    #[test]
    fn a_site_that_asks_too_much_has_no_turn_and_leaves_the_others_theirs() {
        let (one, other) = (Arc::default(), Arc::default());
        let turns: Vec<Turn> = (0..MOST_OPEN).filter_map(|_| Turn::take(&one)).collect();
        assert_eq!(turns.len(), MOST_OPEN);
        assert!(Turn::take(&one).is_none());
        assert!(Turn::take(&other).is_some());
        drop(turns);
        assert!(Turn::take(&one).is_some());
        assert_eq!(one.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn an_answer_that_cannot_be_read_is_not_taken_for_none() {
        let broken = Answer::Message(vec![0; 5]);
        assert_eq!(read(broken, "m.shop.example"), Behind::Unclear);
        let good = Answer::Names(vec!["a.example".into()]);
        assert_eq!(read(good, "m.shop.example"), names(&["a.example"]));
    }
}
