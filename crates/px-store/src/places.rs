//! Bookmarks and history: where the reader has asked to find again, and where they have
//! been (ADR 056).
//!
//! Both are plain lists in memory. [`crate::profile::Profile`] writes bookmarks when the
//! reader makes one, and history only when they have turned that on. The files are text,
//! one entry to a line with tabs between its parts, so that a person can read what is
//! kept of them with anything. A line that is not one is passed over.

/// Longest address that is remembered, in bytes.
const MAX_URL: usize = 4096;
/// Longest title that is remembered, in characters.
const MAX_TITLE: usize = 300;
/// Most bookmarks.
pub const MAX_BOOKMARKS: usize = 10_000;
/// Most addresses history holds. The one that was left alone longest goes first.
pub const MAX_VISITED: usize = 5_000;

/// Somewhere to find again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bookmark {
    pub url: String,
    pub title: String,
}

/// The reader's bookmarks, the newest last.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bookmarks {
    list: Vec<Bookmark>,
}

impl Bookmarks {
    #[must_use]
    pub fn list(&self) -> &[Bookmark] {
        &self.list
    }

    #[must_use]
    pub fn has(&self, url: &str) -> bool {
        self.list.iter().any(|b| b.url == url)
    }

    /// Add one, if there is room and it can be kept. One that is there gets the new title.
    pub fn add(&mut self, url: &str, title: &str) -> bool {
        if url.is_empty() || url.len() > MAX_URL {
            return false;
        }
        let title = short(title);
        if let Some(b) = self.list.iter_mut().find(|b| b.url == url) {
            b.title = title;
            return true;
        }
        if self.list.len() >= MAX_BOOKMARKS {
            return false;
        }
        self.list.push(Bookmark {
            url: url.to_string(),
            title,
        });
        true
    }

    pub fn remove(&mut self, url: &str) {
        self.list.retain(|b| b.url != url);
    }

    pub(crate) fn to_text(&self) -> String {
        self.list
            .iter()
            .map(|b| line(&[&b.url, &b.title]))
            .collect()
    }

    pub(crate) fn parse(text: &str) -> Bookmarks {
        let mut out = Bookmarks::default();
        for l in text.lines() {
            if let [url, title] = parts(l).as_slice() {
                out.add(url, title);
            }
        }
        out
    }
}

/// An address the reader has been to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Visited {
    pub url: String,
    pub title: String,
    /// When last, in seconds since 1970.
    pub last: u64,
    /// How often.
    pub times: u32,
}

/// Where the reader has been, the latest last.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct History {
    list: Vec<Visited>,
}

impl History {
    #[must_use]
    pub fn list(&self) -> &[Visited] {
        &self.list
    }

    /// Note a visit to `url` at `now`.
    pub fn visit(&mut self, url: &str, title: &str, now: u64) {
        self.put(Visited {
            url: url.to_string(),
            title: short(title),
            last: now,
            times: 1,
        });
    }

    fn put(&mut self, mut new: Visited) {
        if new.url.is_empty() || new.url.len() > MAX_URL {
            return;
        }
        if let Some(i) = self.list.iter().position(|v| v.url == new.url) {
            let old = self.list.remove(i);
            new.times = new.times.saturating_add(old.times);
        }
        self.list.push(new);
        let over = self.list.len().saturating_sub(MAX_VISITED);
        self.list.drain(..over);
    }

    pub fn forget(&mut self, url: &str) {
        self.list.retain(|v| v.url != url);
    }

    pub fn clear(&mut self) {
        self.list.clear();
    }

    /// `older`, which was kept, with what this one has on top of it.
    #[must_use]
    pub fn after(self, older: History) -> History {
        let mut out = older;
        for v in self.list {
            out.put(v);
        }
        out
    }

    pub(crate) fn to_text(&self) -> String {
        self.list
            .iter()
            .map(|v| line(&[&v.last.to_string(), &v.times.to_string(), &v.url, &v.title]))
            .collect()
    }

    pub(crate) fn parse(text: &str) -> History {
        let mut out = History::default();
        for l in text.lines() {
            if let [last, times, url, title] = parts(l).as_slice()
                && let (Ok(last), Ok(times)) = (last.parse(), times.parse())
            {
                out.put(Visited {
                    url: url.clone(),
                    title: short(title),
                    last,
                    times,
                });
            }
        }
        out
    }
}

/// A title in one line, cut where it is too long.
fn short(title: &str) -> String {
    let words: Vec<&str> = title.split_whitespace().collect();
    words.join(" ").chars().take(MAX_TITLE).collect()
}

fn line(parts: &[&str]) -> String {
    let mut out = String::new();
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            out.push('\t');
        }
        for c in part.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '\t' => out.push_str("\\t"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                c => out.push(c),
            }
        }
    }
    out.push('\n');
    out
}

fn parts(line: &str) -> Vec<String> {
    line.split('\t')
        .map(|part| {
            let mut out = String::with_capacity(part.len());
            let mut chars = part.chars();
            while let Some(c) = chars.next() {
                out.push(match c {
                    '\\' => match chars.next() {
                        Some('t') => '\t',
                        Some('n') => '\n',
                        Some('r') => '\r',
                        Some(c) => c,
                        None => break,
                    },
                    c => c,
                });
            }
            out
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bookmarks_come_back_as_they_went() {
        let mut b = Bookmarks::default();
        assert!(b.add("https://a.example/?q=1\t2", "One\n  two \\ three"));
        assert!(b.add("https://b.example/", ""));
        assert!(b.add("https://a.example/?q=1\t2", "New"));
        assert!(!b.add("", "nowhere"));
        assert!(!b.add(&"x".repeat(MAX_URL + 1), "too long"));
        assert_eq!(b.list().len(), 2);
        assert_eq!(b.list()[0].title, "New");
        assert_eq!(Bookmarks::parse(&b.to_text()), b);
        b.add("https://c.example/", "a\\tb \\ c");
        assert_eq!(Bookmarks::parse(&b.to_text()), b);
        b.remove("https://b.example/");
        assert!(!b.has("https://b.example/") && b.has("https://c.example/"));
    }

    #[test]
    fn a_line_that_is_none_is_passed_over() {
        let b = Bookmarks::parse("x\n\nhttps://a.example/\tA\nmore\tthan\ttwo\n\\");
        assert_eq!(b.list().len(), 1);
        let h = History::parse("9\t2\thttps://a.example/\tA\nnine\t1\tu\tt\n9\t-1\tu\tt\n");
        assert_eq!(h.list().len(), 1);
        assert_eq!((h.list()[0].last, h.list()[0].times), (9, 2));
    }

    #[test]
    fn history_holds_each_address_once_and_so_many() {
        let mut h = History::default();
        h.visit("a", "A", 1);
        h.visit("b", "B", 2);
        h.visit("a", "A2", 3);
        let seen: Vec<_> = h.list().iter().map(|v| (v.url.as_str(), v.times)).collect();
        assert_eq!(seen, [("b", 1), ("a", 2)]);
        assert_eq!(History::parse(&h.to_text()), h);
        // What the window has goes on top of what was kept.
        let mut kept = History::default();
        kept.visit("a", "old", 0);
        kept.visit("z", "Z", 0);
        let all = h.clone().after(kept);
        let seen: Vec<_> = all
            .list()
            .iter()
            .map(|v| (v.url.as_str(), v.times))
            .collect();
        assert_eq!(seen, [("z", 1), ("b", 1), ("a", 3)]);
        for i in 0..MAX_VISITED {
            h.visit(&format!("n{i}"), "", 4);
        }
        assert_eq!(h.list().len(), MAX_VISITED);
        assert_eq!(h.list()[0].url, "n0");
    }
}
