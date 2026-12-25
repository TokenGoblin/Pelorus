//! Opening what the browser was started with a second time (ADR 110).

use px_broker::links::Links;
use px_ui::input::WindowAction;

use super::Shell;
use super::pages::Errand;
use crate::nav::{Location, Target};

impl Shell {
    /// Open from now on what other programs pass on.
    pub fn hear_links(&mut self, links: Links) {
        self.links = Some(links);
    }

    /// Open what has come. Whether something has.
    pub(super) fn look_at_links(&mut self) -> bool {
        let came: Vec<_> = self
            .links
            .iter()
            .flat_map(|l| std::iter::from_fn(|| l.came()))
            .collect();
        for addresses in &came {
            self.open_passed(addresses);
        }
        !came.is_empty()
    }

    /// Open each in a tab, the last in front, and come to the front. With none, whoever started
    /// the browser again gets a new tab, as they would have got a window.
    pub(super) fn open_passed(&mut self, addresses: &[String]) {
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
