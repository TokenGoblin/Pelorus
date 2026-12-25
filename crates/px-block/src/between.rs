//! Links that go by way of whoever counts them (ADR 117).
//!
//! Search engines and social sites do not link to where a result leads but to an address of
//! their own, which notes who went where and sends them on. That address says where the link
//! leads, so nothing needs to be asked of it to know. This is a pure function from one to the
//! other; it does no I/O.

use std::sync::OnceLock;

use px_websec::origin::Url;

use crate::params::decode_name;

/// The list, as text.
pub const TEXT: &str = include_str!("../lists/between.txt");

/// One of them may lead through another. No more than this.
const MOST: usize = 4;

struct Between {
    host: &'static str,
    /// `*` for whatever it is.
    path: &'static str,
    param: &'static str,
    coded: bool,
}

fn all() -> &'static [Between] {
    static ALL: OnceLock<Vec<Between>> = OnceLock::new();
    ALL.get_or_init(|| TEXT.lines().filter_map(line).collect())
}

fn line(l: &'static str) -> Option<Between> {
    if l.starts_with('!') {
        return None;
    }
    let mut words = l.split_whitespace();
    Some(Between {
        host: words.next()?,
        path: words.next()?,
        param: words.next()?,
        coded: words.next() == Some("coded"),
    })
}

fn is_host(host: &str, of: &str) -> bool {
    let Some(start) = of.strip_suffix('*') else {
        return host == of;
    };
    // `com`, `de`, `co.uk`: not a name that somebody can have.
    let end = host.strip_prefix(start);
    end.is_some_and(|e| {
        e.split('.').count() <= 2 && e.split('.').all(|p| (2..4).contains(&p.len()))
    })
}

/// The address in the letters of Base64, with the two signs that may stand in an address.
fn decoded(value: &str) -> Option<String> {
    let code = value.get(2..)?.replace('-', "+").replace('_', "/");
    let data = format!("data:text/plain;base64,{code}");
    let body = px_websec::data_url::decode(&data, code.len())?.body;
    String::from_utf8(body).ok()
}

fn next(url: &Url) -> Option<Url> {
    if !matches!(url.scheme(), "http" | "https") || url.port().is_some() {
        return None;
    }
    let host = url.host()?.serialize();
    let (path, query) = (url.path(), url.query()?);
    let of_this = |b: &&Between| (b.path == "*" || b.path == path) && is_host(&host, b.host);
    all().iter().filter(of_this).find_map(|b| {
        let value = query.split('&').find_map(|pair| {
            let (name, value) = pair.split_once('=')?;
            (name == b.param).then(|| decode_name(value))
        })?;
        let to = if b.coded { decoded(&value)? } else { value };
        let to = Url::parse(&to)?;
        let is_web = matches!(to.scheme(), "http" | "https");
        (is_web && to.host().is_some() && !to.has_credentials()).then_some(to)
    })
}

/// Where a link to `url` leads in the end, if that is an address that only counts.
#[must_use]
pub fn beyond(url: &Url) -> Option<Url> {
    let mut at = next(url)?;
    for _ in 1..MOST {
        match next(&at) {
            Some(to) => at = to,
            None => break,
        }
    }
    Some(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(s: &str) -> Option<String> {
        beyond(&Url::parse(s).unwrap()).map(|u| u.serialize(false))
    }

    #[test]
    fn every_line_of_the_list_is_one() {
        let lines = TEXT
            .lines()
            .filter(|l| !l.is_empty() && !l.starts_with('!'));
        for l in lines.clone() {
            let words: Vec<_> = l.split(' ').collect();
            assert!(
                matches!(words.as_slice(), [_, _, _] | [_, _, _, "coded"]),
                "{l}"
            );
            assert!(words[1] == "*" || words[1].starts_with('/'), "{l}");
        }
        assert_eq!(all().len(), lines.count());
    }

    #[test]
    fn a_link_leads_where_it_says() {
        for (from, to) in [
            (
                "https://www.google.com/url?sa=t&q=https://a.example/x%3Fy%3D1%26z&usg=1",
                "https://a.example/x?y=1&z",
            ),
            (
                "https://www.google.co.uk/url?q=&url=https%3A%2F%2Fa.example%2F",
                "https://a.example/",
            ),
            (
                "https://l.facebook.com/l.php?u=https%3A%2F%2Fa.example%2F%3Ffbclid%3D1&h=2",
                "https://a.example/?fbclid=1",
            ),
            (
                "https://www.bing.com/ck/a?!&&p=1&u=a1aHR0cHM6Ly9hLmV4YW1wbGUvP3E9fn4_&ntb=1",
                "https://a.example/?q=~~?",
            ),
            (
                "https://out.reddit.com/t3_x?url=http%3A%2F%2Fa.example%2F",
                "http://a.example/",
            ),
            // Through another one.
            (
                "https://duckduckgo.com/l/?uddg=https%3A%2F%2Fexit.sc%2F%3Furl%3Dhttps%253A%252F%252Fa.example%252F",
                "https://a.example/",
            ),
        ] {
            assert_eq!(of(from).as_deref(), Some(to), "{from}");
        }
    }

    #[test]
    fn what_is_not_one_stays_as_it_is() {
        for fine in [
            "https://www.google.com/search?q=https://a.example/",
            "https://www.google.com/url?q=/search",
            "https://www.google.com/url?q=javascript:alert(1)",
            "https://www.google.com/url?q=https://me:word@a.example/",
            "https://www.google.com/url?q",
            "https://www.google.com/url",
            "https://www.google.example/url?q=https://a.example/",
            "https://www.google.com.a.example/url?q=https://a.example/",
            "https://www.google.com:8080/url?q=https://a.example/",
            "https://notduckduckgo.com/l/?uddg=https://a.example/",
            "https://www.bing.com/ck/a?u=https://a.example/",
            "https://www.bing.com/ck/a?u=a",
            "https://www.bing.com/ck/a?u=\u{e9}\u{e9}",
        ] {
            assert_eq!(of(fine), None, "{fine}");
        }
        // One that leads to itself comes to an end.
        let mut long = "https://a.example/".to_string();
        for _ in 0..9 {
            long = format!(
                "https://exit.sc/?url={}",
                long.replace('%', "%25").replace('&', "%26")
            );
        }
        assert!(of(&long).unwrap().starts_with("https://exit.sc/"));
    }
}
