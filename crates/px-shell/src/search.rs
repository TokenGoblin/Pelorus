//! Words in the address bar that are no address, and who can be asked about them (ADR 113).
//!
//! The browser has no search service of its own accord. It says who there is, the reader picks,
//! and until then nothing is sent. With [`Settings::same_search`] the one that was picked last
//! is asked at once.
//!
//! [`Settings::same_search`]: px_store::profile::Settings::same_search

use px_store::profile::Search;

/// Everybody that the reader can pick, by the alphabet, which is the order they are shown in.
const ALL: [(Search, &str, &str); 7] = [
    (Search::Bing, "Bing", "https://www.bing.com/search?q="),
    (
        Search::Brave,
        "Brave Search",
        "https://search.brave.com/search?q=",
    ),
    (
        Search::DuckDuckGo,
        "DuckDuckGo",
        "https://duckduckgo.com/?q=",
    ),
    (Search::Ecosia, "Ecosia", "https://www.ecosia.org/search?q="),
    (Search::Google, "Google", "https://www.google.com/search?q="),
    (Search::Mojeek, "Mojeek", "https://www.mojeek.com/search?q="),
    (
        Search::Startpage,
        "Startpage",
        "https://www.startpage.com/sp/search?query=",
    ),
];

/// Where `who` says what there is about `words`.
#[must_use]
pub fn address(who: Search, words: &str) -> Option<String> {
    let (_, _, before) = ALL.iter().find(|(s, _, _)| *s == who)?;
    Some(format!("{before}{}", as_a_form(words)))
}

/// A value as a form sends it (URL standard, section 5.2).
fn as_a_form(words: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    for b in words.bytes() {
        match b {
            b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'*' | b'-' | b'.' | b'_' => {
                out.push(char::from(b));
            }
            b' ' => out.push('+'),
            _ => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

/// Who is asked by an address that [`address`] made.
#[must_use]
pub fn asked_by(url: &str) -> Option<Search> {
    let found = ALL.iter().find(|(_, _, before)| url.starts_with(before));
    found.map(|(who, _, _)| *who)
}

/// The page that says who can be asked about `words`.
#[must_use]
pub fn page(words: &str) -> String {
    let all: Vec<(String, String)> = ALL
        .iter()
        .filter_map(|(who, name, _)| Some(((*name).to_string(), address(*who, words)?)))
        .collect();
    px_pages::who_to_ask(words, &all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_sent_as_a_form_sends_them() {
        let url = address(Search::DuckDuckGo, "32\" wheels & tyres \u{fc}ber").unwrap();
        assert_eq!(
            url,
            "https://duckduckgo.com/?q=32%22+wheels+%26+tyres+%C3%BCber"
        );
        assert_eq!(asked_by(&url), Some(Search::DuckDuckGo));
        assert_eq!(asked_by("https://duckduckgo.com.a.test/?q=a"), None);
    }

    #[test]
    fn everybody_is_there_once_and_in_order() {
        assert!(ALL.is_sorted_by_key(|(_, name, _)| *name));
        for who in Search::ALL {
            assert_eq!(asked_by(&address(who, "a").unwrap()), Some(who));
        }
        let page = page("<b>");
        assert_eq!(page.matches("<a href=\"https://").count(), ALL.len());
        assert!(!page.contains("<b>"));
    }
}
