//! Asking the reader before what they typed into a page goes out unencrypted (ADR 104).
//!
//! A page that came over `https` looks as safe as it is, and nothing in it shows that its form
//! leads to an `http` address. The words are the window's, and doing nothing sends nothing.

use px_ipc::page::Whom;
use px_ui::saying::{Reply, Said, Wanted};

use super::pages::DocId;
use super::{Shell, Trip};
use crate::nav::{Location, is_plain};

/// A form that waits for the reader.
pub(super) struct Unsent {
    number: u64,
    page: DocId,
    into: Whom,
    trip: Trip,
    /// Whom it is for.
    host: String,
}

impl Shell {
    /// Send a form, once the reader has been asked if that is needed.
    pub(super) fn send_form(&mut self, page: DocId, into: Whom, trip: Trip) {
        let safe = self.place_of(page).is_some_and(|at| match at.loc {
            Location::Web(url) => url.starts_with("https:"),
            _ => false,
        });
        let host = match &trip.at.loc {
            Location::Web(url) if safe && is_plain(url) && !self.net.is_always_safe(url) => {
                super::frames::origin_of(url)
            }
            _ => None,
        };
        let Some(host) = host else {
            self.send(into, trip);
            return;
        };
        self.next_saying += 1;
        self.unsent = Some(Unsent {
            number: self.next_saying,
            page,
            into,
            trip,
            host,
        });
        self.sync();
    }

    /// The question, if the page that it is about is in front.
    pub(super) fn unsent_said(&mut self) -> Option<Said> {
        let u = self.unsent.as_ref()?;
        let (number, page) = (u.number, u.page);
        let text =
            px_brand::ui::SEND_PLAIN_WORDS.replace("{}", u.host.trim_start_matches("http://"));
        if !self.docs.contains_key(&page) {
            self.unsent = None;
            return None;
        }
        if !self.is_in_active(page) {
            return None;
        }
        Some(Said {
            number,
            site: self.site_saying(page),
            text,
            wanted: Wanted::Plain,
            again: false,
        })
    }

    /// The reader has answered. Returns whether that was the question.
    pub(super) fn answer_unsent(&mut self, reply: &Reply) -> bool {
        if self.unsent_said().is_none() {
            return false;
        }
        if let Some(u) = self.unsent.take()
            && matches!(reply, Reply::Yes(_))
        {
            self.send(u.into, u.trip);
        }
        true
    }
}
