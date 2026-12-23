//! Loads that run beside the window.
//!
//! A web page is fetched on a thread of its own, so the window keeps drawing,
//! scrolling and answering while a site thinks. [`Loads::start`] begins one and
//! returns the number its results will carry; [`Loads::finished`] hands over what
//! has arrived since it was last asked, on the window's thread. Nothing here touches
//! a tab: what a result means is `crate::shell`'s decision.
//!
//! Giving a load up is [`px_net::transport::Cancel`]: the thread stops at its next
//! look, and whatever it still says is about a number nobody is waiting for.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use px_net::browse::Ask;
use px_net::transport::Cancel;
use px_store::downloads::Part;

use crate::nav::Loaded;
use crate::saving::Saving;
use crate::web::Net;

/// Something a load has to say.
pub enum Step {
    /// The page, without its pictures and fonts, which are still coming.
    Page(Loaded),
    /// The page with everything. The load is over.
    Done(Loaded),
    /// It is a file, and is being saved: the tab need not wait for it.
    Saving(Arc<Saving>),
    /// The file is here, or why it is not. The load is over.
    Saved(Result<Part, &'static str>),
    /// The site has nothing to show (204): the page that is there stays. The load is
    /// over.
    Nothing,
}

/// Told of what a load has before it is over.
pub type Tell = Arc<dyn Fn(Step) + Send + Sync>;

/// The loads of one window.
pub struct Loads {
    net: Arc<Net>,
    out: Sender<(u64, Step)>,
    back: Receiver<(u64, Step)>,
    next: u64,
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
        }
    }

    /// Fetch what `ask` asks for on a thread of its own. The number returned names the load in
    /// [`Loads::finished`], which reports a last step for every load, however it ends.
    pub fn start(&mut self, ask: Ask, cancel: &Cancel) -> u64 {
        let id = self.next;
        self.next += 1;
        let (net, out) = (Arc::clone(&self.net), self.out.clone());
        let stop = cancel.clone();
        let url = ask.url.clone();
        let work = move || {
            // The engine reads the page to find its pictures. A page it panics on is
            // a page that failed, not a load that never ends.
            let early = out.clone();
            let tell: Tell = Arc::new(move |step| {
                let _ = early.send((id, step));
            });
            let last = catch_unwind(AssertUnwindSafe(|| net.ask_in_steps(&ask, &stop, &tell)))
                .unwrap_or_else(|_| {
                    let why = "This page could not be read.";
                    Step::Done(crate::web::failed(&ask.url, why))
                });
            // An error here means that the window is gone.
            let _ = out.send((id, last));
        };
        let started = std::thread::Builder::new()
            .name("load".to_string())
            // Deep pages are parsed and styled here as they are on the main thread.
            .stack_size(8 << 20)
            .spawn(work);
        if started.is_err() {
            let page = crate::web::failed(&url, "The computer has no room for another page.");
            let _ = self.out.send((id, Step::Done(page)));
        }
        id
    }

    /// What has arrived, oldest first.
    pub fn finished(&mut self) -> Vec<(u64, Step)> {
        self.back.try_iter().collect()
    }
}
