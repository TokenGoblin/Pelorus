//! Loads that run beside the window.
//!
//! A web page is fetched on a thread of its own, so the window keeps drawing, scrolling
//! and answering while a site thinks. [`Loads::start`] begins one and returns the number
//! its results will carry; [`Loads::finished`] hands over what has arrived since it was
//! last asked, on the window's thread. Once the page is here the thread stays to fetch
//! what that needs ([`Loads::want`]) until it needs nothing more ([`Loads::end`]).
//! Nothing here touches a tab: what a result means is `crate::shell`'s decision.
//!
//! Giving a load up is [`px_net::transport::Cancel`]: the thread stops at its next
//! look, and whatever it still says is about a number nobody is waiting for.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use px_ipc::page::{Need, NeedId};
use px_net::browse::Ask;
use px_net::transport::Cancel;
use px_store::downloads::Part;

use crate::arrive::Arrived;
use crate::saving::Saving;
use crate::web::Net;

/// Something a load has to say.
pub enum Step {
    /// The page, or one that says why there is none.
    Page(Arrived),
    /// What the references of the page are relative to, when it says that itself.
    Base(String),
    /// Something the page needed, or that it cannot have it.
    Got {
        need: NeedId,
        bytes: Option<Vec<u8>>,
    },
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

/// The loads of one window.
pub struct Loads {
    net: Arc<Net>,
    out: Sender<(u64, Step)>,
    back: Receiver<(u64, Step)>,
    next: u64,
    /// Where each takes what its page needs.
    wants: HashMap<u64, Sender<(NeedId, Need)>>,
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
            wants: HashMap::new(),
        }
    }

    /// Fetch what `ask` asks for on a thread of its own. The number returned names the
    /// load in [`Loads::finished`].
    pub fn start(&mut self, ask: Ask, cancel: &Cancel) -> u64 {
        let id = self.next;
        self.next += 1;
        let (wants, asked) = channel();
        self.wants.insert(id, wants);
        let (net, out) = (Arc::clone(&self.net), self.out.clone());
        let stop = cancel.clone();
        let url = ask.url.clone();
        let work = move || {
            let tell: Tell = Arc::new(move |step| {
                // An error here means that the window is gone.
                let _ = out.send((id, step));
            });
            net.serve(&ask, &stop, &tell, &asked);
        };
        let started = std::thread::Builder::new()
            .name("load".to_string())
            .spawn(work);
        if started.is_err() {
            let page = crate::web::failed(&url, "The computer has no room for another page.");
            let _ = self.out.send((id, Step::Page(page)));
        }
        id
    }

    /// Have the page of load `id` get something. Whether there is anyone to ask.
    pub fn want(&mut self, id: u64, need: NeedId, what: Need) -> bool {
        let to = self.wants.get(&id);
        to.is_some_and(|w| w.send((need, what)).is_ok())
    }

    /// The page of load `id` needs nothing more, or is gone.
    pub fn end(&mut self, id: u64) {
        self.wants.remove(&id);
    }

    /// What has arrived, oldest first.
    pub fn finished(&mut self) -> Vec<(u64, Step)> {
        self.back.try_iter().collect()
    }
}
