//! Pages that lead on by themselves after a while: `<meta http-equiv=refresh>` and the
//! `Refresh` header (HTML, "shared declarative refresh steps").
//!
//! The first that says so counts. The time runs from when the page is whole, and a page that
//! was stopped, or that is set aside for another, leads nowhere.

use std::time::{Duration, Instant};

use px_dom::Arena;
use px_ipc::page::{FromPage, UrlText, Whom};

use crate::load::is_script;
use crate::view::View;

/// Where a page leads by itself, and when.
#[derive(Debug)]
pub(crate) struct Onward {
    since: Instant,
    after: Duration,
    /// As it is written; the page itself again when there is none.
    to: Option<String>,
}

impl Onward {
    fn new((after, to): (u32, Option<String>)) -> Onward {
        Onward {
            since: Instant::now(),
            after: Duration::from_secs(u64::from(after)),
            to,
        }
    }

    pub(crate) fn wakes(&self) -> Duration {
        self.after.saturating_sub(self.since.elapsed())
    }
}

/// So many seconds, and an address.
fn parse(text: &str) -> Option<(u32, Option<String>)> {
    let space = |c: char| c.is_ascii_whitespace();
    let text = text.trim_start_matches(space);
    let digits = text.trim_start_matches(|c: char| c.is_ascii_digit());
    let number = text.strip_suffix(digits)?;
    if number.is_empty() && !text.starts_with('.') {
        return None;
    }
    // More than there is room for is as good as never.
    let after = number.bytes().fold(0u32, |n, b| {
        n.saturating_mul(10)
            .saturating_add(u32::from(b.wrapping_sub(b'0')))
    });
    let rest = digits.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
    if !rest.is_empty() && !rest.starts_with(|c| matches!(c, ';' | ',') || space(c)) {
        return None;
    }
    let rest = rest.trim_start_matches(space);
    let rest = rest.strip_prefix([';', ',']).unwrap_or(rest);
    let rest = rest.trim_start_matches(space);
    if rest.is_empty() {
        return Some((after, None));
    }
    let named = |t: &'_ str| -> Option<usize> {
        let word = t.get(..3).filter(|w| w.eq_ignore_ascii_case("url"))?;
        let after = t.strip_prefix(word)?.trim_start_matches(space);
        let after = after.strip_prefix('=')?.trim_start_matches(space);
        Some(t.len().saturating_sub(after.len()))
    };
    let to = named(rest).and_then(|n| rest.get(n..)).unwrap_or(rest);
    let to = match to.chars().next() {
        Some(q @ ('"' | '\'')) => {
            let inside = to.strip_prefix(q).unwrap_or(to);
            inside.split(q).next().unwrap_or(inside)
        }
        _ => to,
    };
    Some((after, Some(to.to_owned()).filter(|t| !t.trim().is_empty())))
}

/// What the first of the page's elements that can be made sense of says.
fn in_page(arena: &Arena) -> Option<(u32, Option<String>)> {
    arena.descendants(arena.document()).find_map(|id| {
        let node = arena.get(id).filter(|n| n.is_html("meta"))?;
        let attrs = node.attrs()?;
        let said = |name: &str| {
            let own = attrs.iter().find(|a| &*a.name.local == name)?;
            Some(own.value.to_string())
        };
        let is_it = said("http-equiv")?.trim().eq_ignore_ascii_case("refresh");
        parse(&said("content").filter(|_| is_it)?)
    })
}

impl View {
    /// The page is whole: from here on it is looked at for as long as it says.
    pub(crate) fn lead_on(&mut self) {
        let is_page = self.load.is_page();
        let has_place = self.live.res.base.is_some() || self.live.res.file.is_some();
        if !is_page || !has_place || !self.live.res.rules.runs_scripts() {
            return;
        }
        let header = self.load.leads_on.take();
        let said = header.as_deref().and_then(parse).or_else(|| {
            let doc = self.live.doc.as_ref()?;
            in_page(&doc.arena.borrow())
        });
        // An address that is a script runs nowhere else either.
        let said = said.filter(|(_, to)| !to.as_deref().is_some_and(is_script));
        self.onward = said.map(Onward::new);
    }

    /// Go where the page leads, once it is time.
    pub(crate) fn go_onward(&mut self) {
        let due = |o: &mut Onward| o.wakes().is_zero();
        let Some(o) = self.onward.take_if(due) else {
            return;
        };
        let page = self.id;
        let Some(to) = o.to else {
            self.out.push(FromPage::Reload { page });
            return;
        };
        let to = match &self.live.res.base {
            Some(base) => px_websec::reference::resolve(base, &to),
            None => Some(to),
        };
        if let Some(address) = to.and_then(|t| UrlText::new(t).ok()) {
            self.out.push(FromPage::Go {
                page,
                address,
                replace: true,
                whom: Whom::Own,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn it_is_read_as_everywhere() {
        let to = |n, t: &str| Some((n, Some(t.to_owned())));
        for (said, meant) in [
            ("5", Some((5, None))),
            (" 5 ", Some((5, None))),
            ("5;", Some((5, None))),
            ("0;url=/next", to(0, "/next")),
            ("0; URL = '/a b' and more", to(0, "/a b")),
            ("0;url=\"/next", to(0, "/next")),
            (
                "3.7, https://b.example/?url=1",
                to(3, "https://b.example/?url=1"),
            ),
            ("1 /plain", to(1, "/plain")),
            ("1;urls", to(1, "urls")),
            ("1;url", to(1, "url")),
            ("1;é", to(1, "é")),
            (".5;a", to(0, "a")),
            ("0;url=''", Some((0, None))),
            ("99999999999", Some((u32::MAX, None))),
            ("", None),
            ("; url=/x", None),
            ("-1;url=/x", None),
            ("5x;url=/x", None),
        ] {
            assert_eq!(parse(said), meant, "{said:?}");
        }
    }
}
