//! What the programs that use the browser may do (build-spec §7.3, ADR 078).
//!
//! Nothing, until the reader allows it. What they allow is one kind of thing, for one
//! program as long as it is connected, and where it is about a page, for that tab and as
//! long as it is on that site. A no is kept as long, so that nobody is asked again for
//! what they have said no to.
//!
//! This decides and remembers. Asking is the window's.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use px_ipc::mcp::{Act, GuestId, TabNo};

/// How long pressing and typing in the reader's own tab stay allowed.
pub const USE_LASTS: Duration = Duration::from_secs(15 * 60);

/// A kind of thing that is allowed or not.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Right {
    /// See which tabs are open.
    SeeTabs,
    /// Open tabs of its own, and do in them what there is to do.
    OwnTabs,
    /// Read a page.
    Read,
    /// Take pictures of it.
    Picture,
    /// Have a tab go to addresses.
    Go,
    /// Press, type and scroll in a page.
    Use,
    /// Run a program in a page. This is asked each time.
    Run,
}

impl Right {
    /// The one that `act` needs.
    #[must_use]
    pub fn of(act: &Act) -> Right {
        match act {
            Act::ListTabs => Right::SeeTabs,
            Act::Open(_) => Right::OwnTabs,
            Act::Read(_) => Right::Read,
            Act::Picture(_) => Right::Picture,
            Act::Go(..) => Right::Go,
            Act::Press(..) | Act::Type(..) | Act::Scroll(..) => Right::Use,
            Act::Run(..) => Right::Run,
        }
    }

    fn lasts(self) -> Option<Duration> {
        (self == Right::Use).then_some(USE_LASTS)
    }
}

/// What it is about: nothing in particular, or a tab as it is now.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    pub tab: TabNo,
    /// The site that is in it (scheme, host and port, or what else tells it apart).
    pub site: String,
    /// The program opened the tab itself.
    pub own: bool,
}

/// Whether something may be done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Word {
    Yes,
    No,
    /// The reader has not said.
    Ask,
}

type Key = (GuestId, Right, Option<(TabNo, String)>);

#[derive(Debug)]
struct Given {
    key: Key,
    until: Option<Instant>,
}

/// See the module documentation. A new one has nothing in it, and there is a new one
/// whenever the process that speaks with the programs is new.
#[derive(Debug, Default)]
pub struct Grants {
    given: Vec<Given>,
    refused: BTreeSet<Key>,
}

fn key(guest: GuestId, right: Right, place: Option<&Place>) -> Key {
    // What is about the program and not about a page is not remembered for one.
    let place = match right {
        Right::SeeTabs | Right::OwnTabs => None,
        _ => place.map(|p| (p.tab, p.site.clone())),
    };
    (guest, right, place)
}

impl Grants {
    /// Whether `guest` may do what needs `right`, there and now.
    #[must_use]
    pub fn word(&self, guest: GuestId, right: Right, place: Option<&Place>, now: Instant) -> Word {
        let about_a_page = !matches!(right, Right::SeeTabs | Right::OwnTabs);
        match place {
            // Nothing is allowed in no place in particular.
            None if about_a_page => return Word::No,
            Some(p) if p.own && right != Right::Run => return Word::Yes,
            _ => {}
        }
        let key = key(guest, right, place);
        let is_given = |g: &Given| g.key == key && g.until.is_none_or(|u| now < u);
        if self.given.iter().any(is_given) {
            Word::Yes
        } else if self.refused.contains(&key) {
            Word::No
        } else {
            Word::Ask
        }
    }

    /// The reader has answered. A yes to running a program is for that one and is not kept.
    pub fn answer(
        &mut self,
        guest: GuestId,
        right: Right,
        place: Option<&Place>,
        yes: bool,
        now: Instant,
    ) {
        let key = key(guest, right, place);
        self.given
            .retain(|g| g.key != key && g.until.is_none_or(|u| now < u));
        if !yes {
            self.refused.insert(key);
        } else if right != Right::Run {
            self.refused.remove(&key);
            let until = right.lasts().and_then(|l| now.checked_add(l));
            self.given.push(Given { key, until });
        }
    }

    /// A tab is closed.
    pub fn forget_tab(&mut self, tab: TabNo) {
        let is_of = |k: &Key| k.2.as_ref().is_some_and(|(t, _)| *t == tab);
        self.given.retain(|g| !is_of(&g.key));
        self.refused.retain(|k| !is_of(k));
    }

    /// A program is gone.
    pub fn forget(&mut self, guest: GuestId) {
        self.given.retain(|g| g.key.0 != guest);
        self.refused.retain(|k| k.0 != guest);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: GuestId = GuestId(1);
    const B: GuestId = GuestId(2);

    fn place(tab: u64, site: &str, own: bool) -> Place {
        Place {
            tab: TabNo(tab),
            site: site.into(),
            own,
        }
    }

    #[test]
    fn mcp_grants_nothing_is_allowed_until_it_is() {
        let g = Grants::default();
        let now = Instant::now();
        let p = place(1, "https://a.example", false);
        for right in [
            Right::Read,
            Right::Picture,
            Right::Go,
            Right::Use,
            Right::Run,
        ] {
            assert_eq!(g.word(A, right, Some(&p), now), Word::Ask);
            assert_eq!(g.word(A, right, None, now), Word::No, "in no place");
        }
        for right in [Right::SeeTabs, Right::OwnTabs] {
            assert_eq!(g.word(A, right, None, now), Word::Ask);
        }
    }

    #[test]
    fn mcp_grants_a_yes_is_for_that_and_nothing_else() {
        let mut g = Grants::default();
        let now = Instant::now();
        let p = place(1, "https://a.example", false);
        g.answer(A, Right::Read, Some(&p), true, now);
        assert_eq!(g.word(A, Right::Read, Some(&p), now), Word::Yes);
        assert_eq!(g.word(B, Right::Read, Some(&p), now), Word::Ask);
        assert_eq!(g.word(A, Right::Use, Some(&p), now), Word::Ask);
        for other in [
            place(2, "https://a.example", false),
            place(1, "https://bank.example", false),
        ] {
            assert_eq!(g.word(A, Right::Read, Some(&other), now), Word::Ask);
        }
        g.forget_tab(TabNo(1));
        assert_eq!(g.word(A, Right::Read, Some(&p), now), Word::Ask);
        g.answer(A, Right::Read, Some(&p), true, now);
        g.answer(A, Right::SeeTabs, None, true, now);
        assert_eq!(g.word(A, Right::SeeTabs, None, now), Word::Yes);
        g.forget(A);
        assert_eq!(g.word(A, Right::Read, Some(&p), now), Word::Ask);
        assert_eq!(g.word(A, Right::SeeTabs, None, now), Word::Ask);
    }

    #[test]
    fn mcp_grants_using_a_page_runs_out_and_programs_are_asked_each_time() {
        let mut g = Grants::default();
        let now = Instant::now();
        let p = place(1, "https://a.example", false);
        g.answer(A, Right::Use, Some(&p), true, now);
        assert_eq!(g.word(A, Right::Use, Some(&p), now), Word::Yes);
        let later = now + USE_LASTS;
        assert_eq!(g.word(A, Right::Use, Some(&p), later), Word::Ask);
        g.answer(A, Right::Run, Some(&p), true, now);
        assert_eq!(g.word(A, Right::Run, Some(&p), now), Word::Ask);
        // Also in a tab of its own, where everything else goes.
        let own = place(5, "https://b.example", true);
        assert_eq!(g.word(A, Right::Run, Some(&own), now), Word::Ask);
        assert_eq!(g.word(A, Right::Use, Some(&own), now), Word::Yes);
    }

    #[test]
    fn mcp_grants_a_no_stays() {
        let mut g = Grants::default();
        let now = Instant::now();
        let p = place(1, "https://a.example", false);
        for right in [Right::Read, Right::Run] {
            g.answer(A, right, Some(&p), false, now);
            assert_eq!(g.word(A, right, Some(&p), now), Word::No);
        }
        g.answer(A, Right::Read, Some(&p), true, now);
        assert_eq!(g.word(A, Right::Read, Some(&p), now), Word::Yes);
    }
}
