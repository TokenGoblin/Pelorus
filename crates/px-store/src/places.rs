//! Bookmarks and history: where the reader has asked to find again, and where they have
//! been (ADR 056).
//!
//! Both are plain lists in memory. [`crate::profile::Profile`] writes bookmarks when the
//! reader makes one, and history only when they have turned that on. The files are text,
//! one entry to a line with tabs between its parts, so that a person can read what is
//! kept of them with anything. A line that is not one is passed over.

use std::collections::HashSet;

/// Longest address that is remembered, in bytes.
const MAX_URL: usize = 4096;
/// Longest title that is remembered, in characters.
const MAX_TITLE: usize = 300;
/// Longest name of a folder, in characters.
const MAX_FOLDER: usize = 100;
/// The most folders in each other that a bookmark is brought in with the names of.
const DEEPEST: usize = 4;
/// The most lists in each other in a file that are kept apart.
const MOST_WITHIN: usize = 32;
/// Most bookmarks.
pub const MAX_BOOKMARKS: usize = 10_000;
/// Most addresses history holds. The one that was left alone longest goes first.
pub const MAX_VISITED: usize = 5_000;

/// Somewhere to find again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bookmark {
    pub url: String,
    pub title: String,
    /// What it is under; empty for nothing.
    pub folder: String,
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
            folder: String::new(),
        });
        true
    }

    /// Call one something else, and put it under `folder`, or under nothing.
    pub fn name(&mut self, url: &str, title: &str, folder: &str) -> bool {
        let Some(b) = self.list.iter_mut().find(|b| b.url == url) else {
            return false;
        };
        b.title = short(title);
        b.folder = cut(folder, MAX_FOLDER);
        true
    }

    /// All of them as they are shown: those under nothing and then folder by folder, the
    /// newest first.
    #[must_use]
    pub fn sorted(&self) -> Vec<&Bookmark> {
        let mut all: Vec<&Bookmark> = self.list.iter().rev().collect();
        if all.iter().any(|b| !b.folder.is_empty()) {
            // One is before another of its folder as it was.
            all.sort_by_cached_key(|b| (b.folder.to_lowercase(), b.folder.as_str()));
        }
        all
    }

    pub fn remove(&mut self, url: &str) {
        self.list.retain(|b| b.url != url);
    }

    pub(crate) fn to_text(&self) -> String {
        self.list
            .iter()
            .map(|b| match b.folder.as_str() {
                "" => line(&[&b.url, &b.title]),
                folder => line(&[&b.url, &b.title, folder]),
            })
            .collect()
    }

    pub(crate) fn parse(text: &str) -> Bookmarks {
        let mut out = Bookmarks::default();
        for l in text.lines() {
            match parts(l).as_slice() {
                [url, title] => _ = out.add(url, title),
                [url, title, folder] if out.add(url, title) => _ = out.name(url, title, folder),
                _ => {}
            }
        }
        out
    }
}

/// What came of bringing bookmarks in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Brought {
    pub new: usize,
    /// Those that were there already, which stay as they are.
    pub known: usize,
    /// Those that are nothing to go to, or that there was no room for.
    pub left: usize,
}

/// The file that browsers write bookmarks to and read them from: a page of links, the way
/// one browser began it in the nineties.
impl Bookmarks {
    /// Put the links of such a page below what is here, in their order.
    pub fn bring(&mut self, page: &str) -> Brought {
        let mut out = Brought::default();
        let mut known: HashSet<String> = self.list.iter().map(|b| b.url.clone()).collect();
        let mut new = Vec::new();
        for (url, title, folder) in links(page) {
            let is_web = ["http://", "https://"].iter().any(|s| {
                let start = url.get(..s.len());
                start.is_some_and(|u| u.eq_ignore_ascii_case(s)) && url.len() > s.len()
            });
            if !is_web || url.len() > MAX_URL {
                out.left += 1;
            } else if known.contains(&url) {
                out.known += 1;
            } else if known.len() >= MAX_BOOKMARKS {
                out.left += 1;
            } else {
                known.insert(url.clone());
                out.new += 1;
                new.push(Bookmark {
                    url,
                    title: short(&title),
                    folder: cut(&folder, MAX_FOLDER),
                });
            }
        }
        // The newest is last here, and shown first.
        new.reverse();
        new.append(&mut self.list);
        self.list = new;
        out
    }

    /// Such a page with all of these on it.
    #[must_use]
    pub fn page(&self) -> String {
        let mut out = String::from(
            "<!DOCTYPE NETSCAPE-Bookmark-file-1>\n\
             <META HTTP-EQUIV=\"Content-Type\" CONTENT=\"text/html; charset=UTF-8\">\n\
             <TITLE>Bookmarks</TITLE>\n<H1>Bookmarks</H1>\n<DL><p>\n",
        );
        let mut within = "";
        for b in self.sorted() {
            if b.folder != within {
                if !within.is_empty() {
                    out.push_str("    </DL><p>\n");
                }
                out.push_str("    <DT><H3>");
                escape(&b.folder, &mut out);
                out.push_str("</H3>\n    <DL><p>\n");
                within = &b.folder;
            }
            let name = if b.title.is_empty() { &b.url } else { &b.title };
            out.push_str(if within.is_empty() {
                "    "
            } else {
                "        "
            });
            out.push_str("<DT><A HREF=\"");
            escape(&b.url, &mut out);
            out.push_str("\">");
            escape(name, &mut out);
            out.push_str("</A>\n");
        }
        if !within.is_empty() {
            out.push_str("    </DL><p>\n");
        }
        out.push_str("</DL><p>\n");
        out
    }
}

fn escape(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
}

/// Whether what comes after a `<` is this tag.
fn is_tag(from: &str, name: &str) -> bool {
    let (start, next) = (from.get(..name.len()), from.as_bytes().get(name.len()));
    start.is_some_and(|s| s.eq_ignore_ascii_case(name))
        && next.is_none_or(|c| c.is_ascii_whitespace() || *c == b'>')
}

/// The addresses of the links on a page, each with the text of its link and the folder it is
/// in: the heading before the list around it. One folder in another has the name of both. What
/// other browsers call the bar and the like is where they keep them, and no name that the
/// reader gave.
fn links(page: &str) -> impl Iterator<Item = (String, String, String)> {
    let mut rest = page;
    let mut named = String::new();
    let mut within: Vec<String> = Vec::new();
    // Those that are in too many others to be counted by name.
    let mut beyond = 0_usize;
    std::iter::from_fn(move || {
        loop {
            let (_, from) = rest.split_once('<')?;
            if is_tag(from, "h3") {
                let (tag, after) = from.split_once('>')?;
                let end = after.find('<').unwrap_or(after.len());
                let (name, next) = after.split_at_checked(end)?;
                let tag = tag.to_ascii_uppercase();
                let theirs = tag.contains("_TOOLBAR_FOLDER") || tag.contains("UNFILED_BOOKMARKS");
                named = if theirs {
                    String::new()
                } else {
                    short(&plain(name))
                };
                rest = next;
                continue;
            }
            if is_tag(from, "dl") {
                let name = std::mem::take(&mut named);
                if within.len() < MOST_WITHIN {
                    within.push(name);
                } else {
                    beyond += 1;
                }
                rest = from;
                continue;
            }
            if is_tag(from, "/dl") {
                if beyond > 0 {
                    beyond -= 1;
                } else {
                    within.pop();
                }
                rest = from;
                continue;
            }
            let is_link = from.starts_with(['a', 'A'])
                && from.chars().nth(1).is_some_and(|c| c.is_ascii_whitespace());
            if !is_link {
                rest = from;
                continue;
            }
            let (address, after) = address(from.get(1..)?);
            let end = after.find('<').unwrap_or(after.len());
            let (name, next) = after.split_at_checked(end)?;
            rest = next;
            if let Some(address) = address {
                // As in any address (URL Standard, "basic URL parser", steps 1 to 3).
                let address = plain(address).replace(['\t', '\n', '\r'], "");
                let folder: Vec<&str> = (within.iter().rev())
                    .map(String::as_str)
                    .filter(|f| !f.is_empty())
                    .take(DEEPEST)
                    .collect();
                let folder: Vec<&str> = folder.into_iter().rev().collect();
                return Some((address.trim().to_string(), plain(name), folder.join(" / ")));
            }
        }
    })
}

/// The `href` among the attributes that a tag begins with, and what comes after the tag.
fn address(tag: &str) -> (Option<&str>, &str) {
    let mut found = None;
    let mut rest = tag;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '/');
        if let Some(after) = rest.strip_prefix('>') {
            return (found, after);
        }
        let end = rest.find(|c: char| c.is_ascii_whitespace() || c == '=' || c == '>');
        let Some((name, after)) = end.and_then(|i| rest.split_at_checked(i)) else {
            return (None, "");
        };
        let Some(value) = after.trim_start().strip_prefix('=') else {
            rest = after;
            continue;
        };
        let value = value.trim_start();
        let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''));
        let split = match quote {
            Some(q) => value.get(1..).and_then(|v| v.split_once(q)),
            None => value
                .find(|c: char| c.is_ascii_whitespace() || c == '>')
                .and_then(|i| value.split_at_checked(i)),
        };
        let Some((value, after)) = split else {
            return (None, "");
        };
        if found.is_none() && name.eq_ignore_ascii_case("href") {
            found = Some(value);
        }
        rest = after;
    }
}

/// Text without the references that such files have in it.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('&') {
        out.push_str(before);
        // The longest there is: "&#x10ffff;".
        let named = after
            .char_indices()
            .take(10)
            .find(|(_, c)| *c == ';')
            .and_then(|(i, _)| Some((after.get(..i)?, after.get(i + 1..)?)));
        let meant = named.and_then(|(name, next)| {
            let c = match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => ' ',
                _ => {
                    let number = name.strip_prefix('#')?;
                    let code = match number.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16),
                        None => number.parse(),
                    };
                    char::from_u32(code.ok()?).filter(|c| *c != '\0')?
                }
            };
            Some((c, next))
        });
        rest = match meant {
            Some((c, next)) => {
                out.push(c);
                next
            }
            None => {
                out.push('&');
                after
            }
        };
    }
    out.push_str(rest);
    out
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

    /// Forget those last seen at `since` or later, and say which they were.
    pub fn forget_since(&mut self, since: u64) -> Vec<String> {
        let gone = self.list.extract_if(.., |v| v.last >= since);
        gone.map(|v| v.url).collect()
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

/// The most tabs that are kept.
const MAX_TABS: usize = 500;

/// A tab as it is to be there again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeptTab {
    pub url: String,
    pub title: String,
}

/// The tabs of a window, and which of them was in front.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tabs {
    pub list: Vec<KeptTab>,
    pub active: usize,
}

/// What stands on a line of its own before the tabs of each window but the first.
const WINDOW: &str = "window";

impl Tabs {
    /// Those of every window, one after the other.
    pub(crate) fn to_text(all: &[Tabs]) -> String {
        let mut out = String::new();
        let mut left = MAX_TABS;
        for of_one in all.iter().filter(|w| !w.list.is_empty()) {
            if !out.is_empty() {
                out.push_str(&line(&[WINDOW]));
            }
            let tabs = of_one.list.iter().take(left).enumerate();
            for (i, t) in tabs.filter(|(_, t)| t.url.len() <= MAX_URL) {
                let front = if i == of_one.active { "front" } else { "" };
                out.push_str(&line(&[front, &t.url, &short(&t.title)]));
            }
            left = left.saturating_sub(of_one.list.len());
        }
        out
    }

    pub(crate) fn parse(text: &str) -> Vec<Tabs> {
        let mut out = vec![Tabs::default()];
        for l in text.lines().take(2 * MAX_TABS) {
            let Some(here) = out.last_mut() else { break };
            match parts(l).as_slice() {
                [only] if only == WINDOW => out.push(Tabs::default()),
                [front, url, title] if !url.is_empty() => {
                    if front == "front" {
                        here.active = here.list.len();
                    }
                    here.list.push(KeptTab {
                        url: url.clone(),
                        title: short(title),
                    });
                }
                _ => {}
            }
        }
        out.retain(|w| !w.list.is_empty());
        out
    }
}

/// A title in one line, cut where it is too long.
fn short(title: &str) -> String {
    cut(title, MAX_TITLE)
}

fn cut(text: &str, most: usize) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let cut: String = words.join(" ").chars().take(most).collect();
    cut.trim_end().to_string()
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

    const FILE: &str = r##"<!DOCTYPE NETSCAPE-Bookmark-file-1>
<!-- This is an automatically generated file. -->
<META HTTP-EQUIV="Content-Type" CONTENT="text/html; charset=UTF-8">
<TITLE>Bookmarks</TITLE>
<H1>Bookmarks</H1>
<DL><p>
    <DT><H3 ADD_DATE="1" PERSONAL_TOOLBAR_FOLDER="true">Bar &gt; one</H3>
    <DL><p>
        <DT><A HREF="https://one.example/?a=1&amp;b=2" ADD_DATE="1" ICON="data:image/png;base64,AA==">One &amp; only</A>
        <DT><A ADD_DATE='2' href = 'http://two.example/'>L&#39;&#xe9;t&eacute; &</A>
        <DT><A HREF="javascript:alert(1)">A little program</A>
        <DT><A HREF="place:sort=8">Most visited</A>
        <DD>What somebody wrote about it
    </DL><p>
    <DT><a href=HTTPS://Three.example/x>
      Three
    </a><DT><A NAME="none">No address</A><address>
    <DT><A HREF="https://one.example/?a=1&amp;b=2">Again</A>
</DL><p>"##;

    #[test]
    fn bookmarks_come_from_another_browser_and_go_to_one() {
        let mut b = Bookmarks::default();
        b.add("http://two.example/", "Mine");
        let came = b.bring(FILE);
        let (new, known, left) = (came.new, came.known, came.left);
        assert_eq!((new, known, left), (2, 2, 2));
        let all: Vec<_> = b.list().iter().map(|b| (&*b.url, &*b.title)).collect();
        assert_eq!(
            all,
            [
                ("HTTPS://Three.example/x", "Three"),
                ("https://one.example/?a=1&b=2", "One & only"),
                ("http://two.example/", "Mine"),
            ]
        );
        assert_eq!(
            plain("L&#39;&#xe9;t&eacute; &#0; &"),
            "L'\u{e9}t&eacute; &#0; &"
        );
        b.add("https://q.example/\"><b>", "<i>&lt;</i> \"");
        b.add("https://none.example/", "");
        let mut other = Bookmarks::default();
        assert_eq!(other.bring(&b.page()).new, 5);
        b.list[4].title = "https://none.example/".into();
        assert_eq!(other, b);
    }

    #[test]
    fn bookmarks_are_in_folders() {
        let mut b = Bookmarks::default();
        for n in ["one", "two", "three", "four"] {
            b.add(&format!("https://{n}.example/"), n);
        }
        assert!(b.name("https://one.example/", " First\n one ", "Shops"));
        assert!(b.name("https://two.example/", "two", "bikes\tand more"));
        assert!(b.name("https://four.example/", "", "Shops"));
        assert!(!b.name("https://none.example/", "", "Shops"));
        let order: Vec<_> = b.sorted().iter().map(|b| b.title.as_str()).collect();
        assert_eq!(order, ["three", "two", "", "First one"]);
        assert_eq!(Bookmarks::parse(&b.to_text()), b);
        // A page visited again keeps its folder.
        b.add("https://four.example/", "four");
        assert_eq!(b.list()[3].folder, "Shops");

        let mut other = Bookmarks::default();
        assert_eq!(other.bring(&b.page()).new, 4);
        let all = |b: &Bookmarks| -> Vec<_> { b.sorted().into_iter().cloned().collect() };
        assert_eq!(all(&other), all(&b));
        b.name("https://one.example/", "one", "");
        assert_eq!(b.sorted()[0].title, "three");
    }

    #[test]
    fn folders_come_from_another_browser_too() {
        let mut b = Bookmarks::default();
        b.bring(
            "<DL><p><DT><H3 PERSONAL_TOOLBAR_FOLDER=\"true\">Bookmarks bar</H3><DL><p>\
             <DT><A HREF=http://a.test/>a</A><DT><H3 ADD_DATE=1>Bikes &amp; co</H3><DL><p>\
             <DT><H3>Steel</H3><DL><p><DT><A HREF=http://b.test/>b</A></DL><p>\
             <DT><A HREF=http://c.test/>c</A></DL><p></DL><p>\
             <DT><H3>Empty</H3><DL><p></DL><p><DT><A HREF=http://d.test/>d</A></DL>",
        );
        let folder = |url: &str| {
            let of = b.list().iter().find(|b| b.url == url);
            of.map(|b| b.folder.as_str())
        };
        assert_eq!(folder("http://a.test/"), Some(""));
        assert_eq!(folder("http://b.test/"), Some("Bikes & co / Steel"));
        assert_eq!(folder("http://c.test/"), Some("Bikes & co"));
        assert_eq!(folder("http://d.test/"), Some(""));
        // Lists without end.
        let many = "<DL>".repeat(100) + "<A HREF=http://e.test/>e</A>" + &"</DL>".repeat(200);
        assert_eq!(b.bring(&many).new, 1);
    }

    #[test]
    fn there_is_room_for_so_many() {
        let line = |i| format!("<A HREF='https://{i}.example/'>{i}</A>");
        let page: String = (0..MAX_BOOKMARKS + 3).map(line).collect();
        let mut b = Bookmarks::default();
        b.add("https://mine.example/", "");
        let came = b.bring(&page);
        assert_eq!((came.new, came.left), (MAX_BOOKMARKS - 1, 4));
        assert!(b.has("https://mine.example/") && b.has("https://0.example/"));
    }

    #[test]
    fn any_file_can_be_looked_through() {
        let whole: Vec<char> = FILE.chars().collect();
        for end in 0..whole.len() {
            let cut: String = whole[..end].iter().collect();
            Bookmarks::default().bring(&cut);
            let rest: String = whole[end..].iter().collect();
            Bookmarks::default().bring(&rest);
        }
        for odd in [
            "<a",
            "<a ",
            "<a =",
            "<a href",
            "<a href=",
            "<a href='",
            "<a >",
            "<a><a <a &#;",
        ] {
            assert_eq!(Bookmarks::default().bring(odd).new, 0);
        }
    }

    #[test]
    fn a_line_that_is_none_is_passed_over() {
        let b = Bookmarks::parse("x\n\nhttps://a.example/\tA\nmany\tmore\tthan\ttwo\n\\");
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
