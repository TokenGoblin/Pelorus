//! Loads that run beside the window.
//!
//! A web page is fetched on a thread of its own, so the window keeps drawing, scrolling
//! and answering while a site thinks. [`Loads::start`] begins one and returns the number
//! its results will carry; [`Loads::finished`] hands over what has arrived since it was
//! last asked, on the window's thread. Once the page is here the thread stays to fetch
//! what that needs ([`Loads::want`]) for as long as the page is there ([`Loads::end`]).
//! Nothing here touches a tab: what a result means is `crate::shell`'s decision.
//!
//! Giving a load up is [`px_net::transport::Cancel`]: the thread stops at its next
//! look, and whatever it still says is about a number nobody is waiting for.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use px_ipc::page::{Head, Need, NeedId, Word};
use px_net::browse::{Ask, Source};
use px_net::transport::Cancel;
use px_store::downloads::Part;
use px_websec::referrer::ReferrerPolicy;

use crate::arrive::Arrived;
use crate::saving::Saving;
use crate::web::{Net, Want, Wants};

/// Something a load has to say.
pub enum Step {
    /// The page, or one that says why there is none.
    Page(Box<Arrived>),
    /// More of it, where that said that there is more to come, and whether that is the end.
    Body(Vec<u8>, bool),
    /// What the references of the page are relative to, when it says that itself.
    Base(String),
    /// Something the page needed, or that it cannot have it.
    Got {
        need: NeedId,
        /// What there is to say of it, when a script asked for it.
        head: Option<Box<Head>>,
        bytes: Option<Vec<u8>>,
    },
    /// An answer that goes on has begun, or there is more of it. [`Step::Got`] ends it.
    Goes {
        need: NeedId,
        head: Option<Box<Head>>,
        bytes: Vec<u8>,
    },
    /// The cookies its scripts may see now.
    Cookies(String),
    /// Something the page asked for was there to follow the reader, so it was not fetched.
    Tracker,
    /// It is a file, and is being saved: the tab need not wait for it.
    Saving(Arc<Saving>),
    /// The file is here, or why it is not. The load is over.
    Saved(Result<Part, &'static str>),
    /// The site has nothing to show (204): the page that is there stays. The load is
    /// over.
    Nothing,
}

/// Told of what a load has.
pub type Tell = Arc<dyn Fn(Step) + Send + Sync>;

/// For whom something is loaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct How {
    /// With cookies and connections of their own, which are those of the tabs that programs
    /// open (ADR 078).
    pub apart: bool,
    /// What is not a page may be saved.
    pub saves: bool,
}

impl Default for How {
    fn default() -> How {
        How {
            apart: false,
            saves: true,
        }
    }
}

/// The loads of one window.
pub struct Loads {
    net: Arc<Net>,
    out: Sender<(u64, Step)>,
    back: Receiver<(u64, Step)>,
    next: u64,
    /// Those that go on.
    open: HashMap<u64, Open>,
    /// Loads whose pages have set cookies that may not be in the jar yet.
    setting: Vec<u64>,
}

/// How long a new load waits for a cookie that was set before it.
const TURN: Duration = Duration::from_millis(200);

/// The most things that are on their way to one page.
const MOST: usize = 4096;

/// A load whose page may still need something.
struct Open {
    wants: Sender<Want>,
    cancel: Cancel,
    /// How many things are on their way to its page.
    fetching: usize,
    /// Those of them that go on, which nobody waits for.
    live: HashSet<NeedId>,
}

impl Loads {
    #[must_use]
    pub fn new(net: Arc<Net>) -> Loads {
        let (out, back) = channel();
        Loads {
            net,
            out,
            back,
            next: 1,
            open: HashMap::new(),
            setting: Vec::new(),
        }
    }

    /// Fetch what `ask` asks for on a thread of its own. The number returned names the
    /// load in [`Loads::finished`].
    pub fn start(&mut self, ask: Ask, how: How, cancel: &Cancel) -> u64 {
        let url = ask.url.clone();
        let work = move |net: &Net, stop: &Cancel, tell: &Tell, asked: &Wants| {
            net.serve(&ask, how, stop, tell, asked);
        };
        self.begin(&url, cancel, work)
    }

    /// Answer for the document `source`, whose page is here already.
    pub fn stand_in(&mut self, source: Arc<Source>, how: How, cancel: &Cancel) -> u64 {
        let work = move |net: &Net, stop: &Cancel, tell: &Tell, asked: &Wants| {
            net.stand_in(&source, how, stop, tell, asked);
        };
        self.begin("", cancel, work)
    }

    fn begin(
        &mut self,
        url: &str,
        cancel: &Cancel,
        work: impl FnOnce(&Net, &Cancel, &Tell, &Wants) + Send + 'static,
    ) -> u64 {
        // A page that sets a cookie and then goes somewhere goes there with it.
        for id in self.setting.clone() {
            self.finish_setting(id);
        }
        let id = self.next;
        self.next += 1;
        let (wants, asked) = channel();
        let open = Open {
            wants,
            cancel: cancel.clone(),
            fetching: 0,
            live: HashSet::new(),
        };
        self.open.insert(id, open);
        let (net, out) = (Arc::clone(&self.net), self.out.clone());
        let stop = cancel.clone();
        let work = move || {
            let tell: Tell = Arc::new(move |step| {
                // An error here means that the window is gone.
                let _ = out.send((id, step));
            });
            work(&net, &stop, &tell, &asked);
        };
        let started = std::thread::Builder::new()
            .name("load".to_string())
            .spawn(work);
        if started.is_err() {
            let page = crate::web::failed(url, "The computer has no room for another page.");
            let _ = self.out.send((id, Step::Page(Box::new(page))));
        }
        id
    }

    /// Put a file that a page made in the downloads folder, on a thread of its own:
    /// [`Step::Saved`] says when it is there. `None` when there is no such folder.
    pub fn save(
        &mut self,
        name: &str,
        kind: &str,
        bytes: Vec<u8>,
        cancel: &Cancel,
    ) -> Option<(u64, Arc<Saving>)> {
        let folder = self.net.downloads()?.to_path_buf();
        let id = self.next;
        self.next += 1;
        let what = Arc::new(Saving::made(name, kind, bytes.len() as u64));
        let (out, stop) = (self.out.clone(), cancel.clone());
        let file = Arc::clone(&what);
        let work = move || {
            let end = file.write(&folder, &bytes, &stop);
            let _ = out.send((id, Step::Saved(end)));
        };
        let started = std::thread::Builder::new()
            .name("save".to_string())
            .spawn(work);
        started.is_ok().then_some((id, what))
    }

    /// Wait until the cookies that the page of load `id` has set are in the jar.
    fn finish_setting(&mut self, id: u64) {
        let Some(i) = self.setting.iter().position(|s| *s == id) else {
            return;
        };
        self.setting.swap_remove(i);
        let (done, wait) = channel();
        let to = self.open.get(&id);
        if to.is_some_and(|l| l.wants.send(Want::Turn(done)).is_ok()) {
            let _ = wait.recv_timeout(TURN);
        }
    }

    /// Have the page of load `id` get something. Whether there is anyone to ask.
    pub fn want(
        &mut self,
        id: u64,
        need: NeedId,
        what: Need,
        body: Vec<u8>,
        refers: Option<ReferrerPolicy>,
    ) -> bool {
        let Some(l) = self.open.get_mut(&id).filter(|l| l.fetching < MOST) else {
            return false;
        };
        l.fetching += 1;
        l.wants.send(Want::Need(need, what, body, refers)).is_ok()
    }

    /// The page of load `id` does without something it asked for.
    pub fn forget(&mut self, id: u64, need: NeedId) {
        if let Some(l) = self.open.get(&id) {
            // An error here means that the load is over.
            let _ = l.wants.send(Want::Forget(need));
        }
    }

    /// The page of load `id` says something to a server that it talks with.
    pub fn say(&mut self, id: u64, need: NeedId, said: (Word, bool, Vec<u8>)) {
        if let Some(l) = self.open.get(&id) {
            // An error here means that the load is over.
            let _ = l.wants.send(Want::Say(need, said));
        }
    }

    /// Set a cookie as a script of the page of load `id` did.
    pub fn set_cookie(&mut self, id: u64, cookie: String) {
        if let Some(l) = self.open.get(&id) {
            // An error here means that the load is over, and the page with it.
            let _ = l.wants.send(Want::Cookie(cookie));
            if !self.setting.contains(&id) {
                self.setting.push(id);
            }
        }
    }

    /// The page of load `id` is gone, or is to have nothing more.
    pub fn end(&mut self, id: u64) {
        self.finish_setting(id);
        if let Some(l) = self.open.remove(&id) {
            l.cancel.cancel();
        }
    }

    /// All of them.
    pub fn end_all(&mut self) {
        for (_, l) in self.open.drain() {
            l.cancel.cancel();
        }
    }

    /// Whether something is on its way to a page.
    #[must_use]
    pub fn is_fetching(&self) -> bool {
        self.open.values().any(|l| l.fetching > 0)
    }

    /// Whether a page listens to something that goes on.
    #[must_use]
    pub fn is_listening(&self) -> bool {
        self.open.values().any(|l| !l.live.is_empty())
    }

    /// What has arrived, oldest first.
    pub fn finished(&mut self) -> Vec<(u64, Step)> {
        let all: Vec<_> = self.back.try_iter().collect();
        for (id, step) in &all {
            let Some(l) = self.open.get_mut(id) else {
                continue;
            };
            let less = match step {
                Step::Got { need, .. } => !l.live.remove(need),
                Step::Goes { need, head, .. } => head.is_some() && l.live.insert(*need),
                _ => false,
            };
            l.fetching = l.fetching.saturating_sub(usize::from(less));
        }
        all
    }
}
