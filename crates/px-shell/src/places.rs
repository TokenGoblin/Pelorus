//! The reader's bookmarks and history, as the window has them (ADR 056).
//!
//! History is of this window, in memory, and goes on top of what was kept if the reader
//! has any kept. Everything offered while an address is typed comes from these two lists.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use px_brand::ui as say;
use px_store::places::{Bookmarks, Brought, History};
use px_ui::places::{FootAct, Head, OFFERED, Past, Place, PlacesTab, PlacesView};
use px_ui::text::sanitize;

use crate::web::Net;

/// How long visits may wait to be written. The last ones are when the window closes.
const WRITE_EVERY: Duration = Duration::from_secs(30);

const HOUR: u64 = 60 * 60;

/// Both lists.
#[derive(Default)]
pub(crate) struct Library {
    marks: Bookmarks,
    /// Why bookmarks are not to be had or changed here.
    trouble: Option<&'static str>,
    /// What came of bringing bookmarks in, until something else is done with them.
    news: Option<String>,
    /// The bookmarks before that.
    before: Option<Bookmarks>,
    history: History,
    loaded: bool,
    /// Visits that are not written, since when.
    unwritten: Option<Instant>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Library {
    /// Read what is kept, once.
    pub(crate) fn load(&mut self, net: &Net) {
        if std::mem::replace(&mut self.loaded, true) {
            return;
        }
        match net.bookmarks() {
            Ok(b) => self.marks = b,
            Err(why) => self.trouble = Some(why),
        }
        self.history = std::mem::take(&mut self.history).after(net.history());
    }

    pub(crate) fn visit(&mut self, net: &Net, url: &str, title: &str) {
        self.load(net);
        self.history.visit(url, title, now());
        let since = *self.unwritten.get_or_insert_with(Instant::now);
        if since.elapsed() > WRITE_EVERY {
            self.write(net);
        }
    }

    /// Have what is to be kept of history kept.
    pub(crate) fn write(&mut self, net: &Net) {
        if self.unwritten.take().is_some() {
            net.save_history(&self.history);
        }
    }

    /// The reader has turned keeping history on or off.
    pub(crate) fn keeps_changed(&mut self, net: &Net, keep: bool) {
        self.load(net);
        if keep {
            net.save_history(&self.history);
        } else {
            self.history.clear();
        }
        self.unwritten = None;
    }

    pub(crate) fn is_marked(&self, url: &str) -> bool {
        self.marks.has(url)
    }

    /// Bookmark `url`, or take its bookmark away.
    pub(crate) fn toggle(&mut self, net: &Net, url: &str, title: &str) {
        self.load(net);
        if !self.can_change() {
            return;
        }
        if self.marks.has(url) {
            self.marks.remove(url);
        } else {
            self.marks.add(url, title);
        }
        self.save_marks(net);
    }

    /// What could not be read must not be written over.
    fn can_change(&self) -> bool {
        self.trouble.is_none_or(|t| t == say::BOOKMARKS_NOT_SAVED)
    }

    /// Put the bookmarks of a file below those that are here (ADR 106).
    pub(crate) fn bring(&mut self, net: &Net, file: Option<&[u8]>) {
        self.load(net);
        if !self.can_change() {
            return;
        }
        let Some(file) = file else {
            self.news = Some(say::BOOKMARKS_FILE_UNREADABLE.to_string());
            return;
        };
        let before = self.marks.clone();
        let came = self.marks.bring(&String::from_utf8_lossy(file));
        if came.new > 0 {
            self.save_marks(net);
            self.before = Some(before);
        }
        self.news = Some(if came == Brought::default() {
            say::NOT_BOOKMARKS.to_string()
        } else {
            say::brought(came.new, came.known, came.left)
        });
    }

    /// Have them as they were before [`Library::bring`].
    pub(crate) fn take_out_again(&mut self, net: &Net) {
        if let Some(before) = self.before.take() {
            self.marks = before;
            self.save_marks(net);
        }
    }

    /// The bookmarks as other browsers read them.
    pub(crate) fn page(&mut self, net: &Net) -> String {
        self.load(net);
        self.marks.page()
    }

    fn save_marks(&mut self, net: &Net) {
        // What is changed after bringing some in is not lost by taking those out again.
        (self.news, self.before) = (None, None);
        self.trouble = net.save_bookmarks(&self.marks).err();
    }

    /// Call a bookmark `title`, and put it in `folder`, or in none when that is empty.
    pub(crate) fn name(&mut self, net: &Net, url: &str, title: &str, folder: &str) {
        self.load(net);
        if self.can_change() && self.marks.name(url, title, folder) {
            self.save_marks(net);
        }
    }

    pub(crate) fn forget(&mut self, net: &Net, tab: PlacesTab, url: &str) {
        self.load(net);
        match tab {
            PlacesTab::Bookmarks if self.marks.has(url) => {
                self.marks.remove(url);
                self.save_marks(net);
            }
            PlacesTab::Bookmarks => {}
            // At once: what is to be forgotten does not wait for its turn.
            PlacesTab::History => {
                self.history.forget(url);
                net.save_history(&self.history);
            }
        }
    }

    /// Forget every address that the reader was at no longer ago than this, and say which.
    pub(crate) fn forget_history(&mut self, net: &Net, past: Past) -> Vec<String> {
        self.load(net);
        let since = match past {
            Past::Hour => now().saturating_sub(HOUR),
            Past::Day => now().saturating_sub(24 * HOUR),
            Past::Week => now().saturating_sub(7 * 24 * HOUR),
            Past::All => 0,
        };
        let gone = self.history.forget_since(since);
        self.unwritten = None;
        net.save_history(&self.history);
        gone
    }

    /// One of the lists as the panel shows it.
    pub(crate) fn view(&mut self, net: &Net, tab: PlacesTab) -> PlacesView {
        self.load(net);
        let mut heads: Vec<(usize, Head)> = Vec::new();
        let (list, about, foot) = match tab {
            PlacesTab::Bookmarks => {
                let list: Vec<Place> = self
                    .marks
                    .sorted()
                    .into_iter()
                    .map(|b| Place {
                        folder: sanitize(&b.folder),
                        ..place(&b.url, &b.title)
                    })
                    .collect();
                let mut last = "";
                for (i, p) in list.iter().enumerate() {
                    if p.folder != last {
                        heads.push((i, Head::Folder(p.folder.clone())));
                    }
                    last = &p.folder;
                }
                let usual = if list.is_empty() {
                    say::NO_BOOKMARKS
                } else {
                    say::BOOKMARKS_KEPT
                };
                let mut foot = Vec::new();
                if self.can_change() {
                    foot.push(match self.before {
                        Some(_) => FootAct::Undo,
                        None => FootAct::Import,
                    });
                }
                if !list.is_empty() {
                    foot.push(FootAct::Export);
                }
                let about = self.trouble.unwrap_or(usual);
                let news = self.news.as_deref().filter(|_| self.trouble.is_none());
                (list, news.unwrap_or(about), foot)
            }
            PlacesTab::History => {
                let all = self.history.list().iter().rev();
                let kept = net.settings().is_ok_and(|s| s.keep_history);
                let about = if kept {
                    say::HISTORY_KEPT
                } else {
                    say::HISTORY_PASSING
                };
                let list: Vec<Place> = all.map(|v| place(&v.url, &v.title)).collect();
                let now = now();
                let mut newest = None;
                for (i, v) in self.history.list().iter().rev().enumerate() {
                    // A clock that was put right does not make what is under a line newer.
                    let age = Past::of(now.saturating_sub(v.last));
                    if newest.is_none_or(|last| age > last) {
                        heads.push((i, Head::Past(age)));
                        newest = Some(age);
                    }
                }
                let foot = [Past::All, Past::Day, Past::Hour].map(FootAct::Forget);
                let foot = if list.is_empty() {
                    Vec::new()
                } else {
                    foot.to_vec()
                };
                (list, about, foot)
            }
        };
        PlacesView {
            tab,
            list,
            heads,
            about: about.to_string(),
            foot,
        }
    }

    /// What there is for `typed`: every word of it in the address or the title, the
    /// likeliest first.
    pub(crate) fn offers(&mut self, net: &Net, typed: &str) -> Vec<Place> {
        self.load(net);
        let typed = typed.to_lowercase();
        let words: Vec<&str> = typed.split_whitespace().map(bare).collect();
        if words.is_empty() {
            return Vec::new();
        }
        let score = |url: &str, title: &str| -> Option<u64> {
            let url = bare(url).to_lowercase();
            let title = title.to_lowercase();
            if !words.iter().all(|w| url.contains(w) || title.contains(w)) {
                return None;
            }
            // Whoever types the start of an address means that address.
            let start = url.starts_with(bare(&typed));
            let word = title
                .split_whitespace()
                .any(|t| words.first().is_some_and(|w| t.starts_with(w)));
            Some(u64::from(start) * 1000 + u64::from(word) * 100)
        };
        let mut found: Vec<(u64, Place)> = Vec::new();
        let visited = self.history.list();
        for (i, v) in visited.iter().enumerate() {
            if let Some(s) = score(&v.url, &v.title) {
                // Often counts, up to a point, and lately decides between equals.
                let lately = (i as u64 + 1) * 40 / visited.len() as u64;
                let often = u64::from(v.times.min(12)) * 5;
                found.push((s + often + lately, place(&v.url, &v.title)));
            }
        }
        for b in self.marks.list() {
            let Some(s) = score(&b.url, &b.title) else {
                continue;
            };
            match found.iter_mut().find(|(_, p)| p.url == b.url) {
                Some((there, _)) => *there += 200,
                None => found.push((s + 200, place(&b.url, &b.title))),
            }
        }
        found.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
        found.truncate(OFFERED);
        found.into_iter().map(|(_, p)| p).collect()
    }
}

fn place(url: &str, title: &str) -> Place {
    Place {
        url: url.to_string(),
        title: sanitize(title),
        folder: String::new(),
    }
}

/// An address without what nobody types.
fn bare(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.strip_prefix("www.").unwrap_or(rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_typed_finds_what_is_meant() {
        let net = Net::default();
        let mut l = Library::default();
        for (url, title) in [
            ("https://news.example/rust", "Rust in the news"),
            (
                "https://www.rust-lang.example/",
                "Rust Programming Language",
            ),
            ("https://docs.example/", "Documentation"),
            ("https://old.example/", "Trust"),
        ] {
            l.visit(&net, url, title);
        }
        let mut find = |typed: &str| -> Vec<String> {
            l.offers(&net, typed).into_iter().map(|p| p.url).collect()
        };
        assert_eq!(
            find("rust"),
            [
                "https://www.rust-lang.example/",
                "https://news.example/rust",
                "https://old.example/"
            ]
        );
        assert_eq!(find("www.rust-l"), ["https://www.rust-lang.example/"]);
        assert_eq!(find("NEWS rust"), ["https://news.example/rust"]);
        assert!(find("nothing").is_empty() && find("  ").is_empty());
    }

    #[test]
    fn history_is_shown_and_forgotten_by_how_long_ago() {
        const DAY: u64 = 24 * HOUR;
        let net = Net::default();
        let mut l = Library::default();
        for (url, ago) in [
            ("https://a.example/", 30 * DAY),
            ("https://b.example/", 3 * DAY),
            // The clock was wrong for this one.
            ("https://c.example/", 20 * DAY),
            ("https://d.example/", 5 * HOUR),
            ("https://e.example/", 60),
            // And here it was ahead.
            ("https://f.example/", 0),
        ] {
            l.history
                .visit(url, "", now() + u64::from(ago == 0) * 900 - ago);
        }
        let v = l.view(&net, PlacesTab::History);
        assert_eq!(
            v.heads,
            [(0, Past::Hour), (2, Past::Day), (3, Past::All)].map(|(i, p)| (i, Head::Past(p))),
            "what stands under one is never newer than it says"
        );
        assert_eq!(
            l.forget_history(&net, Past::Hour),
            ["https://e.example/", "https://f.example/"]
        );
        assert_eq!(l.forget_history(&net, Past::Day), ["https://d.example/"]);
        assert_eq!(l.view(&net, PlacesTab::History).list.len(), 3);
        assert_eq!(l.forget_history(&net, Past::All).len(), 3);
        let v = l.view(&net, PlacesTab::History);
        assert!(v.list.is_empty() && v.heads.is_empty() && v.foot.is_empty());
    }

    #[test]
    fn with_nowhere_to_keep_them_there_are_no_bookmarks() {
        let net = Net::default();
        let mut l = Library::default();
        l.toggle(&net, "https://a.example/", "A");
        assert!(!l.is_marked("https://a.example/"));
        let v = l.view(&net, PlacesTab::Bookmarks);
        assert_eq!(
            (v.list.len(), v.about.as_str()),
            (0, say::BOOKMARKS_PRIVATE)
        );
    }
}
