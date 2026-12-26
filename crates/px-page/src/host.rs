//! The pages of one process.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use px_ipc::page::{FromPage, Home, Input, News, Opening, PageId, Pages, Pointer, ToPage};
use px_script::Heartbeat;
use px_ui::input::PrimaryModifier;

use crate::ahead::Ahead;
use crate::kin::Kin;
use crate::run::{Asker, Entropy, Means, Waiter};
use crate::view::View;

/// The window said something that makes no sense, so there is no telling what it thinks
/// is here. The process ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Broken;

/// Takes what the window says and answers it. See the crate documentation.
#[derive(Default)]
pub struct Host {
    primary: Option<PrimaryModifier>,
    pages: BTreeMap<PageId, View>,
    /// What the window gave to draw random numbers from, and the time, with when that was.
    begun: Option<(u64, i64, Instant)>,
    heartbeat: Arc<Heartbeat>,
    entropy: Option<Entropy>,
    asker: Option<Asker>,
    waiter: Option<Waiter>,
    ahead: Ahead,
    /// Who made the page that is opened next, which that is, and for which window.
    near: Option<(PageId, PageId, u32)>,
    /// Whether the window is in another process, and what the reader does comes from there.
    apart: bool,
    /// When the pages began with a press that is not over yet.
    pressed: Option<Instant>,
    /// Until when there may be more to hear before the pages go on by themselves.
    listens: Option<Instant>,
    /// Which of the pages are in which.
    kin: Kin,
}

/// A press that a page takes longer to see to than this may have ended meanwhile.
const LONG: Duration = Duration::from_millis(50);
/// How long the window needs to say so.
const ANSWER: Duration = Duration::from_millis(20);

/// The next number drawn from a seed, which moves on.
fn draw(seed: &mut u64) -> u64 {
    // splitmix64.
    *seed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *seed;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Do something with a page while the others are at hand for its scripts, which may have
/// something of theirs, and have those do what that led to.
fn together(pages: &mut BTreeMap<PageId, View>, page: PageId, f: &mut dyn FnMut(&mut View)) {
    if pages.len() < 2 {
        if let Some(v) = pages.get_mut(&page) {
            f(v);
        }
        return;
    }
    let others = |(id, _): &(&PageId, &mut View)| **id != page;
    pages.iter_mut().filter(others).for_each(|(_, v)| v.lend());
    if let Some(v) = pages.get_mut(&page) {
        f(v);
    }
    let all = pages.iter_mut().filter(others);
    all.for_each(|(_, v)| v.take_back());
}

impl Host {
    fn each(&mut self, mut f: impl FnMut(&mut View)) {
        let all: Vec<PageId> = self.pages.keys().copied().collect();
        for page in all {
            together(&mut self.pages, page, &mut f);
        }
    }

    /// Says whether a script of any page is running, for whoever ends one that does not
    /// stop.
    #[must_use]
    pub fn heartbeat(&self) -> Arc<Heartbeat> {
        Arc::clone(&self.heartbeat)
    }

    /// Have pages that ask for something nobody can guess get it from here.
    pub fn draw_from(&mut self, entropy: Entropy) {
        self.entropy = Some(entropy);
    }

    /// Have pages that say something to the reader and wait do so with this.
    pub fn ask_with(&mut self, asker: Asker) {
        self.asker = Some(asker);
    }

    /// Have scripts that wait for an answer from the network do so with this.
    pub fn wait_with(&mut self, waiter: Waiter) {
        self.waiter = Some(waiter);
    }

    /// Pages that `ahead` shows further down while they are busy.
    #[must_use]
    pub fn with(ahead: Ahead) -> Host {
        Host {
            ahead,
            apart: true,
            ..Host::default()
        }
    }

    /// What a new page gets.
    fn means(&mut self, page: PageId) -> Means {
        let mut means = Means {
            heartbeat: Arc::clone(&self.heartbeat),
            entropy: self.entropy,
            asker: self.asker.clone().map(|a| (page, a)),
            waiter: self.waiter.clone().map(|w| (page, w)),
            ahead: self.ahead.clone(),
            kin: Rc::clone(&self.kin),
            ..Means::default()
        };
        if let Some((seed, then, at)) = &mut self.begun {
            means.seed = draw(seed);
            let since = i64::try_from(at.elapsed().as_millis()).unwrap_or(i64::MAX);
            means.now_ms = then.saturating_add(since);
        }
        means
    }

    /// Do what the window says. What there is to answer goes to `out`.
    ///
    /// # Errors
    ///
    /// When it is out of order. A page that has been closed, or never was, is not: the
    /// two sides pass each other.
    pub fn take(&mut self, message: ToPage, out: &mut Vec<FromPage>) -> Result<(), Broken> {
        if let ToPage::Begin {
            command,
            seed,
            now_ms,
            ..
        } = message
        {
            self.begun = Some((seed, now_ms, Instant::now()));
            let primary = if command {
                PrimaryModifier::Meta
            } else {
                PrimaryModifier::Ctrl
            };
            return match self.primary.replace(primary) {
                None => Ok(()),
                Some(_) => Err(Broken),
            };
        }
        let primary = self.primary.ok_or(Broken)?;
        if let ToPage::Open { page, opening } = message {
            self.ahead.open(page);
            let means = self.means(page);
            let of = opening.within.as_ref().and_then(|w| w.of);
            let made = of.and_then(|of| crate::kin::taken(&self.kin, of));
            let near = self.near.take().filter(|n| n.1 == page);
            let near = near.map(|(by, _, number)| (by, number));
            let made = made.or_else(|| {
                let (by, number) = near?;
                // What is there only until this one comes stays until this one has scripts.
                if crate::kin::is_early(&self.kin, by, number) {
                    return None;
                }
                crate::kin::taken_window(&self.kin, by, number)
            });
            if let Some(of) = of {
                // One that has none needs its scripts now that somebody may ask for them.
                together(&mut self.pages, of.0, &mut View::has_kin);
                crate::kin::has_come(&self.kin, page, of);
            }
            let mut view = View::new(page, opening, primary, means);
            view.is_near(near);
            if let Some(made) = made {
                let mut made = Some(made);
                self.pages.values_mut().for_each(View::lend);
                if let Some(scripts) = made.take() {
                    view.adopt(scripts);
                }
                self.pages.values_mut().for_each(View::take_back);
            }
            return match self.pages.insert(page, view) {
                None => Ok(()),
                Some(_) => Err(Broken),
            };
        }
        if let ToPage::Input {
            input: Input::Pointer(Pointer::Down, ..) | Input::Key(..),
            ..
        } = &message
        {
            self.pressed.get_or_insert_with(Instant::now);
        }
        let mut on = |page: PageId, f: &mut dyn FnMut(&mut View)| {
            together(&mut self.pages, page, f);
        };
        match message {
            // The first two have been seen to. The others are for whoever reads the fonts.
            ToPage::Begin { .. }
            | ToPage::Open { .. }
            | ToPage::Face(_)
            | ToPage::FaceBytes { .. } => return Err(Broken),
            // For whoever asked, who does not wait any more.
            ToPage::Answers { .. } => {}
            ToPage::Body { page, bytes, last } => {
                on(page, &mut |v| v.body(bytes.as_slice(), last));
            }
            ToPage::Part {
                page,
                need,
                bytes,
                last,
            } => on(page, &mut |v| v.part(need, bytes.as_slice(), last)),
            ToPage::Head { page, need, head } => on(page, &mut |v| v.head(need, *head.clone())),
            ToPage::Missing { page, need } => on(page, &mut |v| v.missing(need)),
            ToPage::Framed { page, frame } => on(page, &mut |v| v.frame_came(frame)),
            ToPage::Near {
                page,
                opens,
                number,
            } => self.near = Some((page, opens, number)),
            ToPage::Places { page, at, all } => on(page, &mut |v| v.is_at((at, all))),
            ToPage::Left { page, number } => {
                drop(crate::kin::taken_window(&self.kin, page, number));
            }
            ToPage::Beside { page, around, all } => on(page, &mut |v| {
                v.are_beside(around, all.as_slice());
            }),
            ToPage::Closed { page, whom } => on(page, &mut |v| v.window_closed(whom)),
            ToPage::Posted {
                page,
                reply_to,
                of,
                data,
            } => on(page, &mut |v| {
                v.posted(reply_to, of.as_str(), data.as_slice());
            }),
            ToPage::Sent { page, bytes } => on(page, &mut |v| {
                v.posted.extend_from_slice(bytes.as_slice());
            }),
            ToPage::Stop { page } => on(page, &mut View::stop),
            ToPage::Guest { page, ask } => on(page, &mut |v| v.guest(&ask)),
            ToPage::Show { page, look } => on(page, &mut |v| v.show(look)),
            ToPage::Place {
                page,
                scrolled,
                fragment,
            } => on(page, &mut |v| {
                let fragment = fragment.as_ref().map(|f| f.as_str().to_string());
                v.place(scrolled.clone(), fragment);
            }),
            ToPage::Travel {
                page,
                address,
                mark,
            } => on(page, &mut |v| v.travel(address.as_str().to_owned(), mark)),
            ToPage::Cookies { page, cookies } => {
                on(page, &mut |v| v.set_cookies(cookies.as_str().to_owned()));
            }
            ToPage::Kept {
                page,
                store,
                change,
                by,
            } => on(page, &mut |v| v.kept(store, change.clone(), by.as_str())),
            ToPage::Shelf {
                page,
                name,
                why,
                steps,
                last,
            } => on(page, &mut |v| {
                v.shelf(name.as_str(), why, steps.as_slice(), last);
            }),
            ToPage::Broadcast { page, name, data } => on(page, &mut |v| {
                v.broadcast(name.as_str(), data.as_slice());
            }),
            ToPage::HadItsTurn { page, store } => on(page, &mut |v| v.had_its_turn(store)),
            ToPage::Locked { page, number, got } => on(page, &mut |v| v.locked(number, got)),
            ToPage::Locks { page, all } => on(page, &mut |v| v.locks(all.clone())),
            ToPage::Listen { page, on: is } => on(page, &mut |v| v.listen(is)),
            ToPage::Use { page, key, how } => on(page, &mut |v| v.used(key, how.clone())),
            ToPage::Sleep { page, asleep } => on(page, &mut |v| v.sleep(asleep)),
            ToPage::Leaves { page } => on(page, &mut View::leaves),
            ToPage::Paper { page, asked } => on(page, &mut |v| v.print(asked)),
            ToPage::Offered {
                page,
                point,
                kinds,
                offer,
            } => on(page, &mut |v| v.offered(point, kinds.as_slice(), offer)),
            ToPage::Keys { page, keys } => on(page, &mut |v| v.keys_are(keys)),
            ToPage::Tabbed { page, back, begins } => {
                on(page, &mut |v| v.tabbed(back, begins));
            }
            ToPage::Input { page, input } => on(page, &mut |v| v.input(input.clone())),
            ToPage::Picked {
                page,
                begins,
                bytes,
                last,
            } => on(page, &mut |v| {
                v.picked(begins.clone(), bytes.as_slice(), last);
            }),
            // Whoever scrolls ahead has seen to it.
            ToPage::Ahead { .. } => {}
            ToPage::Find { page, what } => {
                on(page, &mut |v| v.find(what.as_str().to_string()));
            }
            ToPage::FindBeside { page, what } => {
                on(page, &mut |v| v.find_beside(what.as_str().to_string()));
            }
            ToPage::FindAt { page, at } => on(page, &mut |v| v.find_at(at)),
            ToPage::InSight {
                page,
                frame,
                top,
                high,
            } => on(page, &mut |v| v.in_sight(frame, (top, high))),
            ToPage::FindStep { page, back } => on(page, &mut |v| v.find_step(back)),
            ToPage::FindEnd { page, select } => on(page, &mut |v| v.find_end(select)),
            ToPage::Close { page } => {
                self.pages.remove(&page);
                crate::kin::is_gone(&self.kin, page);
                self.ahead.close(page);
            }
            ToPage::Tick(n) => {
                self.hear_first(out);
                out.push(FromPage::Tock(n));
            }
        }
        Ok(())
    }

    /// When something is to be done without the window saying anything.
    #[must_use]
    pub fn wakes(&self) -> Option<Duration> {
        let wakes = self.pages.values().filter_map(View::wakes).min()?;
        let listens = self
            .listens
            .map(|t| t.saturating_duration_since(Instant::now()));
        Some(wakes.max(listens.unwrap_or_default()))
    }

    /// Do what the time has come for.
    pub fn on_time(&mut self, out: &mut Vec<FromPage>) {
        self.each(|v| {
            v.on_time();
            v.run_scripts();
        });
        // What one did to another shows with it.
        self.each(|v| v.settle(false, out));
    }

    /// Settle at the window's word. A page that is slow to see to a press does not go on by
    /// itself before it has heard whether the press is over: a button that counts for as
    /// long as it is held would count on.
    fn hear_first(&mut self, out: &mut Vec<FromPage>) {
        let pressed = self.pressed.take().filter(|_| self.apart);
        let is_long = || pressed.is_some_and(|t| t.elapsed() > LONG);
        let goes_on = !is_long();
        if goes_on {
            self.each(View::run_scripts);
        }
        self.each(|v| v.settle(true, out));
        self.listens = is_long().then(|| Instant::now() + ANSWER);
    }
}

/// Pages in the window's own process, for tests of the window: the same messages, and no
/// process, sandbox or waiting. The browser never uses it. Clones are the same pages, so
/// that a test can look at what it gave away.
#[derive(Clone, Default)]
pub struct Local(Rc<RefCell<Inner>>);

#[derive(Default)]
struct Inner {
    host: Host,
    out: Vec<FromPage>,
}

impl Local {
    /// Have the pages draw what is random from here.
    pub fn draw_from(&self, entropy: Entropy) {
        self.0.borrow_mut().host.draw_from(entropy);
    }

    /// Look at a page.
    ///
    /// # Panics
    ///
    /// When there is none of this number.
    pub fn look<R>(&self, page: PageId, f: impl FnOnce(&View) -> R) -> R {
        let inner = self.0.borrow();
        let view = inner.host.pages.get(&page);
        assert!(view.is_some(), "there is no page {page:?}");
        #[allow(clippy::unwrap_used)]
        f(view.unwrap())
    }

    /// How many there are.
    #[must_use]
    pub fn count(&self) -> usize {
        self.0.borrow().host.pages.len()
    }

    /// Have something said as a page's process might that a site has taken over.
    pub fn pretend(&self, message: FromPage) {
        self.0.borrow_mut().out.push(message);
    }

    fn say(&self, message: ToPage) {
        let Inner { host, out } = &mut *self.0.borrow_mut();
        if !matches!(message, ToPage::Begin { .. }) {
            host.primary.get_or_insert(PrimaryModifier::Ctrl);
        }
        let _ = host.ahead.hear(&message);
        let done = host.take(message, out);
        assert_eq!(done, Ok(()), "the window spoke out of order");
    }
}

impl Pages for Local {
    fn open(&mut self, page: PageId, _: &Home, opening: Opening) {
        self.say(ToPage::Open { page, opening });
    }

    fn tell(&mut self, message: ToPage) {
        self.say(message);
    }

    fn flush(&mut self) {
        self.say(ToPage::Tick(0));
    }

    fn news(&mut self) -> Vec<News> {
        let Inner { host, out } = &mut *self.0.borrow_mut();
        if host.wakes() == Some(Duration::ZERO) {
            host.on_time(out);
        }
        host.ahead.said();
        let said = out.drain(..);
        said.filter(|m| m.page().is_some())
            .map(News::Said)
            .collect()
    }

    fn is_settled(&self, _: PageId) -> bool {
        self.0.borrow().out.is_empty()
    }

    fn wait(&mut self, _: Duration) {}
}
