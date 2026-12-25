//! Asking the reader for the name and the password that a server wants by itself (ADR 109).
//!
//! The words are the window's, over the page that the server answered with, and only for a page
//! that a tab shows: what is in one, or a picture from elsewhere, never brings this up. First the
//! name and then the password, in the panel that pages ask with (ADR 083).

use px_net::doors::Asks;
use px_ui::saying::{Reply, Said, Wanted};

use super::Shell;
use super::pages::DocId;
use crate::nav::{Location, is_plain};

/// A page whose server asks who the reader is.
pub(super) struct Door {
    number: u64,
    asks: Asks,
    /// Once the reader has given it.
    name: Option<String>,
}

impl Shell {
    /// The server of `page` asks.
    pub(super) fn asks_who(&mut self, page: DocId, asks: Asks) {
        self.next_saying += 1;
        let door = Door {
            number: self.next_saying,
            asks,
            name: None,
        };
        if let Some(d) = self.docs.get_mut(&page) {
            d.door = Some(door);
        }
    }

    /// The question, if the page that it is about is in front and the reader is the one who
    /// went there.
    pub(super) fn door_said(&mut self) -> Option<Said> {
        let tab = self.tabs.get(self.active).filter(|t| !t.apart)?;
        let page = tab.doc?;
        let site = self.site_saying(page);
        let Location::Web(url) = self.place_of(page)?.loc else {
            return None;
        };
        let door = self.docs.get(&page)?.door.as_ref()?;
        let wanted = match door.name {
            Some(_) => Wanted::Password,
            None => Wanted::Name,
        };
        let mut text = String::new();
        if door.asks.again {
            text += px_brand::ui::NOT_LET_IN;
            text += "\n";
        }
        if is_plain(&url) {
            text += if door.asks.hidden {
                px_brand::ui::TOLD_HIDDEN
            } else {
                px_brand::ui::TOLD_PLAIN
            };
        }
        Some(Said {
            number: door.number,
            site,
            text: text.trim_end().to_owned(),
            wanted,
            again: false,
        })
    }

    /// The reader has answered. Returns whether that was the question.
    pub(super) fn answer_door(&mut self, reply: &Reply) -> bool {
        if self.door_said().is_none() {
            return false;
        }
        let Some(page) = self.active_doc_id() else {
            return false;
        };
        let door = self.docs.get_mut(&page).and_then(|d| d.door.take());
        let (Some(door), Reply::Yes(said)) = (door, reply) else {
            return true;
        };
        let Some(name) = door.name else {
            self.next_saying += 1;
            let door = Door {
                number: self.next_saying,
                asks: Asks {
                    again: false,
                    ..door.asks
                },
                name: Some(said.clone()),
            };
            if let Some(d) = self.docs.get_mut(&page) {
                d.door = Some(door);
            }
            self.show_saying();
            return true;
        };
        if let Some(Location::Web(url)) = self.place_of(page).map(|p| p.loc) {
            self.net.let_in(&url, &name, said);
        }
        // What was sent and turned away goes out again: that is what they answered for.
        if let Some(e) = self.entry_of(page) {
            e.warned = true;
        }
        if let Some(to) = self.tabs.get(self.active).map(|t| t.pos) {
            self.show(self.active, to);
        }
        true
    }
}
