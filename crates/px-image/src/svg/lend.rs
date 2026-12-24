//! What a document gives to another: `<use href="icons.svg#cart">` in a page shows an
//! element of a file of icons, and with it goes what that element names in its file.

use std::collections::BTreeSet;

use super::Document;
use super::doc::{Builder, El};
use crate::DecodeError;

/// Most elements that one document gives another at once.
pub const MAX_LENT: usize = 10_000;

/// What a name in a file is called where it is lent to.
fn renamed(name: &str, value: &str, before: &str) -> String {
    match name {
        "id" => format!("{before}{value}"),
        "href" => match value.trim().strip_prefix('#') {
            Some(id) => format!("#{before}{id}"),
            None => value.to_owned(),
        },
        _ => in_text(value, before),
    }
}

/// Each `url(#name)` in a declaration or a sheet of them.
fn in_text(text: &str, before: &str) -> String {
    let mut out = text.to_owned();
    for open in ["url(#", "url(\"#", "url('#"] {
        if out.contains(open) {
            out = out.replace(open, &format!("{open}{before}"));
        }
    }
    out
}

/// The names of others that are in a value.
fn named<'a>(name: &str, value: &'a str) -> Vec<&'a str> {
    if name == "href" {
        return value.trim().strip_prefix('#').into_iter().collect();
    }
    let after = value.split("url(").skip(1);
    let ids = after.filter_map(|rest| {
        let rest = rest.trim_start().trim_start_matches(['"', '\'']);
        rest.strip_prefix('#')?.split(['"', '\'', ')']).next()
    });
    ids.collect()
}

impl Document {
    /// Put the element with this id into another document, in a `<defs>`, with what it
    /// names and with the rules of this one. Each name gets `before` in front of it. No id
    /// is the whole of it, which is then named `before` alone. `false` if there is none.
    pub fn lend(&self, id: &str, before: &str, to: &mut Builder) -> Result<bool, DecodeError> {
        let doc = &self.doc;
        let whole = id.is_empty();
        let first = if whole { Some(0) } else { doc.by_id(id) };
        let Some(first) = first.filter(|f| doc.get(*f).is_some()) else {
            return Ok(false);
        };
        to.open("defs", false, Vec::new())?;
        for style in doc.els.iter().filter(|e| e.name == "style") {
            let kind = style.attrs.iter().filter(|(n, _)| n == "type").cloned();
            to.open("style", false, kind.collect())?;
            to.text(&in_text(&style.text, before));
            to.close();
        }
        let mut wanted = vec![first];
        let mut had: BTreeSet<u32> = BTreeSet::new();
        while let Some(at) = wanted.pop() {
            if had.contains(&at) {
                continue;
            }
            // Which element, and how much of what is in it is there already.
            let mut way: Vec<(&El, usize)> = Vec::new();
            let mut next = Some(at);
            loop {
                if let Some(here) = next.take() {
                    let Some(el) = doc.get(here) else { break };
                    had.insert(here);
                    if had.len() > MAX_LENT {
                        return Err(DecodeError::LimitExceeded("svg elements lent"));
                    }
                    let ids = el.attrs.iter().flat_map(|(n, v)| named(n, v));
                    wanted.extend(ids.filter_map(|i| doc.by_id(i)));
                    let all_of_it = whole && here == 0;
                    let attrs = el.attrs.iter().filter(|(n, _)| !(all_of_it && n == "id"));
                    let mut attrs: Vec<(String, String)> = attrs
                        .map(|(n, v)| (n.clone(), renamed(n, v, before)))
                        .collect();
                    if all_of_it {
                        attrs.insert(0, ("id".to_owned(), before.to_owned()));
                    }
                    to.open(&el.name, false, attrs)?;
                    way.push((el, 0));
                }
                let Some((el, done)) = way.last_mut() else {
                    break;
                };
                for (_, words) in el.words.iter().filter(|(i, _)| i == done) {
                    to.text(words);
                }
                next = el.kids.get(*done).copied();
                *done += 1;
                if next.is_none() {
                    to.close();
                    way.pop();
                }
            }
        }
        to.close();
        Ok(true)
    }
}
