//! Back and Forward in the frames of a page (HTML, "joint session history").
//!
//! A reader who has pressed a link in a frame and goes back means the frame. So a place in the
//! history of a tab says where the frames of its page were, of those that have been somewhere
//! else than at first. A frame that goes on by itself, as advertisements do, makes no such
//! place, and one that shows the answer to a form neither, since that cannot be had again
//! without sending it.

use std::collections::BTreeMap;

use px_ipc::page::FrameNo;

use super::pages::DocId;
use super::{Goal, Shell, TabState, Trip};
use crate::nav::Target;

/// Where frames are: each by its page and its number there.
pub(super) type Frames = BTreeMap<(DocId, FrameNo), Target>;

impl TabState {
    /// Forget where frames were that `lives` does not know any more, and the places that
    /// differed from others by nothing else.
    fn settle(&mut self, lives: impl Fn(&(DocId, FrameNo)) -> bool) {
        if self.history.iter().all(|e| e.frames.is_empty()) {
            return;
        }
        for e in &mut self.history {
            e.frames.retain(|k, _| lives(k));
        }
        let mut at = 1;
        while let [a, b, ..] = self.history.get(at - 1..).unwrap_or_default() {
            let same = a.doc == b.doc && a.at == b.at && a.mark == b.mark && a.frames == b.frames;
            if !same {
                at += 1;
                continue;
            }
            self.history.remove(at);
            if self.pos >= at {
                self.pos -= 1;
            }
            if let Some(Goal::Return { to }) = self.loading.as_mut().map(|l| &mut l.goal)
                && *to >= at
            {
                *to -= 1;
            }
        }
    }
}

impl Shell {
    /// See to it that every place in the history of a tab is one to go to.
    pub(super) fn settle(&mut self, tab: usize) {
        let docs = &self.docs;
        let lives = |(page, frame): &(DocId, FrameNo)| {
            docs.get(page).is_some_and(|d| d.frames.contains_key(frame))
        };
        if let Some(t) = self.tabs.get_mut(tab) {
            t.settle(lives);
        }
    }

    /// What is in a frame has changed because the reader wanted something else there.
    pub(super) fn stepped(&mut self, key: (DocId, FrameNo), from: Target, to: Target) {
        let top = self.root_of(key.0);
        let Some(t) = self.tabs.iter_mut().find(|t| t.doc == Some(top)) else {
            return;
        };
        for e in t.history.iter_mut().filter(|e| e.doc == top) {
            e.frames.entry(key).or_insert_with(|| from.clone());
        }
        let here = t.history.get(t.pos).filter(|e| e.doc == top);
        let Some(mut entry) = here.cloned() else {
            return;
        };
        entry.frames.insert(key, to);
        t.put(entry, false);
        self.sync();
    }

    /// A page in a frame is at another address without having been left.
    pub(super) fn stays_at(&mut self, key: (DocId, FrameNo), at: &Target) {
        let top = self.root_of(key.0);
        if let Some(t) = self.tabs.iter_mut().find(|t| t.doc == Some(top))
            && let Some(e) = t.history.get_mut(t.pos).filter(|e| e.doc == top)
            && let Some(was) = e.frames.get_mut(&key)
        {
            *was = at.clone();
        }
    }

    /// Have the frames where they were at the place in the history that a tab is at.
    pub(super) fn frames_go_back(&mut self, tab: usize) {
        let here = self.tabs.get(tab).and_then(|t| t.history.get(t.pos));
        let all = here.map(|e| e.frames.clone()).unwrap_or_default();
        for ((page, frame), at) in all {
            let nest = self.docs.get(&page).and_then(|d| d.frames.get(&frame));
            let Some(nest) = nest else { continue };
            let shown = nest.running();
            let is_at = shown.and_then(|d| self.docs.get(&d)?.at.as_ref());
            if is_at != Some(&at) {
                let trip = Trip {
                    replace: true,
                    ..Trip::from_page(at, shown.unwrap_or(page))
                };
                self.send_frame((page, frame), shown.unwrap_or(page), trip);
            }
        }
    }
}
