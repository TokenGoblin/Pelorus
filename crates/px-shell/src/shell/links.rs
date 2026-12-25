//! Opening what the browser was started with a second time (ADR 110).

use px_broker::links::Links;
use px_ui::input::WindowAction;

use super::Shell;
use super::pages::Errand;
use super::shared::{What, Word};
use crate::nav::{Location, Target};

impl Shell {
    /// How this window hears what other programs pass on, when it is the one to: the first is,
    /// and when that is closed another.
    pub fn hear_links(&mut self, open: impl Fn() -> Option<Links> + 'static) {
        self.listens = Some(Box::new(open));
    }

    /// Do for all windows what one of them does: hear what other programs pass on, and let
    /// those connect that may use the browser.
    pub fn lead(&mut self) {
        if self.links.is_none() {
            self.links = self.listens.as_ref().and_then(|open| open());
        }
        self.begin_programs();
    }

    /// This window is closing. If it did that, another does from now on.
    pub(super) fn hand_on(&mut self, had_door: bool) {
        // The end is free before the other window takes it.
        if self.links.take().is_some() || had_door {
            self.seat.hand_on();
        }
    }

    /// Open what has come. Whether something has.
    pub(super) fn look_at_links(&mut self) -> bool {
        let came: Vec<_> = self
            .links
            .iter()
            .flat_map(|l| std::iter::from_fn(|| l.came()))
            .collect();
        for addresses in &came {
            // Where the reader was last.
            if let Some(Word::Open(back)) = self.seat.tell_front(Word::Open(addresses.clone())) {
                self.open_passed(&back);
            }
        }
        !came.is_empty()
    }

    /// Open each in a tab, the last in front, and come to the front. With none, whoever started
    /// the browser again gets another window.
    pub(super) fn open_passed(&mut self, addresses: &[String]) {
        if addresses.is_empty() && self.opens.is_some() {
            return self.open_window(What::Nothing);
        }
        let mut all: Vec<Target> = addresses
            .iter()
            .filter_map(|a| Target::from_address(a).ok())
            .collect();
        if all.is_empty() {
            all.push(Location::new_tab().into());
        }
        for at in all {
            self.open_tab(at);
        }
        self.errands.push(Errand::Window(WindowAction::Front));
        self.sync();
    }
}
