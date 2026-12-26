//! What a page says to the reader before it goes on (ADR 083).
//!
//! The process of the page waits for the answer and does nothing else, so each question is
//! answered, whatever becomes of the tab: with a no where nobody can be asked. The window
//! never waits.

use px_ipc::page::{ToPage, Wants, WordText};
use px_ui::input::{Effect, PlatformEffect};
use px_ui::saying::{Reply, Said, Wanted};
use px_ui::text::sanitize;

use super::Shell;
use super::pages::{DocId, Errand};
use crate::nav::Location;

/// What waits for the reader.
pub(super) struct Waiting {
    /// By which the page knows it, and by which the panel does.
    number: u32,
    turn: u64,
    wants: Wants,
    text: String,
    given: String,
}

/// What the pages of a tab have said so far; the page at the top has it.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Sayings {
    count: u32,
    /// The reader wants no more of it.
    enough: bool,
}

impl Shell {
    /// A page says something, or asks.
    pub(super) fn says(&mut self, doc: DocId, wants: Wants, number: u32, words: [WordText; 2]) {
        let [text, given] = words.map(WordText::into_string);
        self.next_saying += 1;
        let waiting = Waiting {
            number,
            turn: self.next_saying,
            wants,
            text,
            given,
        };
        if let Some(d) = self.docs.get_mut(&doc) {
            d.waiting = Some(waiting);
        }
        if !self.may_say(doc) {
            self.reply(doc, None);
            return;
        }
        let top = self.root_of(doc);
        if let Some(d) = self.docs.get_mut(&top) {
            d.sayings.count = d.sayings.count.saturating_add(1);
        }
        // One that says something on its way in is shown under what it says, as far as it
        // has come, and not the page before it.
        self.commit(top);
    }

    /// Whether the reader is there for a page to say something to, and it is one whose
    /// address they see.
    fn may_say(&mut self, doc: DocId) -> bool {
        let top = self.root_of(doc);
        let Some(tab) = self.tab_of(top) else {
            return false;
        };
        if self.is_leaving(tab) {
            return false;
        }
        let enough = self.docs.get(&top).is_none_or(|d| d.sayings.enough);
        let alone = tab != self.active
            && self
                .tabs
                .get(tab)
                .is_none_or(|t| t.apart || self.programs.is_driven(t.id));
        !enough && !alone && (doc == top || self.site_saying(doc) == self.site_saying(top))
    }

    /// Who a page belongs to, as the panel names them.
    pub(super) fn site_saying(&mut self, doc: DocId) -> String {
        let at = self.place_of(doc).map(|t| t.loc);
        match at {
            Some(Location::Web(url)) => {
                let origin = super::frames::origin_of(&url).unwrap_or_default();
                let bare = origin.strip_prefix("https://");
                bare.unwrap_or(&origin).to_string()
            }
            Some(Location::File(_)) => px_brand::ui::A_FILE_HERE.to_string(),
            _ => String::new(),
        }
    }

    /// Let a page go on.
    fn reply(&mut self, doc: DocId, answer: Option<String>) {
        let Some(waiting) = self.docs.get_mut(&doc).and_then(|d| d.waiting.take()) else {
            return;
        };
        self.pages.tell(ToPage::Answers {
            page: doc.page(),
            number: waiting.number,
            answer: answer.map(WordText::truncated),
        });
    }

    /// The reader is on the way elsewhere in this tab, or wants its page to stop.
    pub(super) fn let_go_on(&mut self, tab: usize) {
        let Some(t) = self.tabs.get(tab) else { return };
        let coming = t.loading.as_ref().and_then(|l| l.doc);
        for top in t.doc.into_iter().chain(coming) {
            for doc in self.tree_of(top) {
                self.reply(doc, None);
            }
        }
    }

    /// Show what the page of the active tab says, if it says something.
    pub(super) fn show_saying(&mut self) {
        let tree = self.active_doc_id().map(|d| self.tree_of(d));
        let says = tree
            .unwrap_or_default()
            .into_iter()
            .find(|d| self.docs.get(d).is_some_and(|d| d.waiting.is_some()));
        let said = says.and_then(|doc| {
            let site = self.site_saying(doc);
            let top = self.root_of(doc);
            let again = self.docs.get(&top)?.sayings.count > 1;
            let w = self.docs.get(&doc)?.waiting.as_ref()?;
            Some(Said {
                number: w.turn,
                site,
                text: w.text.lines().map(sanitize).collect::<Vec<_>>().join("\n"),
                wanted: match w.wants {
                    Wants::Nothing => Wanted::Nothing,
                    Wants::Word => Wanted::Word,
                    Wants::Text => Wanted::Text(w.given.clone()),
                },
                again,
            })
        });
        self.saying = says.filter(|_| said.is_some());
        let said = said
            .or_else(|| self.leaving_said())
            .or_else(|| self.closing_said())
            .or_else(|| self.unsent_said())
            .or_else(|| self.door_said());
        if self.chrome.saying().said() != said.as_ref() {
            let effects = self.chrome.set_saying(said, &self.font);
            for e in effects {
                if let Effect::Platform(PlatformEffect::SetImeAllowed(on)) = e {
                    self.errands.push(Errand::Ime(on));
                }
            }
            self.errands.push(Errand::Redraw);
        }
    }

    /// The reader has answered what is there.
    pub(super) fn answer_page(&mut self, reply: Reply) {
        if self.saying.is_none()
            && (self.answer_leaving(&reply)
                || self.answer_closing(&reply)
                || self.answer_unsent(&reply)
                || self.answer_door(&reply))
        {
            return;
        }
        let Some(doc) = self.saying.take() else {
            return;
        };
        let answer = match reply {
            Reply::Yes(text) => Some(text),
            Reply::No => None,
            Reply::Stop => {
                let top = self.root_of(doc);
                if let Some(d) = self.docs.get_mut(&top) {
                    d.sayings.enough = true;
                }
                None
            }
        };
        self.reply(doc, answer);
    }
}
