//! The reader's bookmarks and history, as the window has them (ADR 056).
//!
//! History is of this window, in memory, and goes on top of what was kept if the reader
//! has any kept. Everything offered while an address is typed comes from these two lists.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use px_brand::ui as say;
use px_store::places::{Bookmarks, History};
use px_ui::places::{OFFERED, Place, PlacesTab, PlacesView};
use px_ui::text::sanitize;

use crate::web::Net;

/// How long visits may wait to be written. The last ones are when the window closes.
const WRITE_EVERY: Duration = Duration::from_secs(30);

/// Both lists.
#[derive(Default)]
pub(crate) struct Library {
    marks: Bookmarks,
    /// Why bookmarks are not to be had or changed here.
    trouble: Option<&'static str>,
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
        // What could not be read must not be written over.
        if self.trouble.is_some_and(|t| t != say::BOOKMARKS_NOT_SAVED) {
            return;
        }
        if self.marks.has(url) {
            self.marks.remove(url);
        } else {
            self.marks.add(url, title);
        }
        self.save_marks(net);
    }

    fn save_marks(&mut self, net: &Net) {
        self.trouble = net.save_bookmarks(&self.marks).err();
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

    pub(crate) fn forget_history(&mut self, net: &Net) {
        self.load(net);
        self.history.clear();
        self.unwritten = None;
        net.save_history(&self.history);
    }

    /// One of the lists as the panel shows it.
    pub(crate) fn view(&mut self, net: &Net, tab: PlacesTab) -> PlacesView {
        self.load(net);
        let (list, about) = match tab {
            PlacesTab::Bookmarks => {
                let list: Vec<Place> = self
                    .marks
                    .list()
                    .iter()
                    .rev()
                    .map(|b| place(&b.url, &b.title))
                    .collect();
                let usual = if list.is_empty() {
                    say::NO_BOOKMARKS
                } else {
                    say::BOOKMARKS_KEPT
                };
                (list, self.trouble.unwrap_or(usual))
            }
            PlacesTab::History => {
                let all = self.history.list().iter().rev();
                let kept = net.settings().is_ok_and(|s| s.keep_history);
                let about = if kept {
                    say::HISTORY_KEPT
                } else {
                    say::HISTORY_PASSING
                };
                (all.map(|v| place(&v.url, &v.title)).collect(), about)
            }
        };
        PlacesView {
            tab,
            list,
            about: about.to_string(),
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
