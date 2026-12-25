//! Names and passwords that a server asks for by itself (HTTP authentication, RFC 9110, 11, and
//! RFC 7617), and not by a form in a page: routers, network drives, cameras, a shop before it
//! opens (ADR 109).
//!
//! They are had from the reader, for one origin on pages of one site, and forgotten with the
//! session.

use std::collections::BTreeMap;

use crate::digest::Digest;
use crate::partition::PartitionKey;
use crate::sock::base64;

/// How many origins there are at most.
const MOST: usize = 200;

/// A server that asks who the reader is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Asks {
    /// It was told and did not take it.
    pub again: bool,
    /// The password is not in what it wants to be told, only a number made of it (`Digest`).
    pub hidden: bool,
}

/// How a server wants to be told.
#[derive(Debug)]
enum Way {
    /// The name and the password as they are (`Basic`, RFC 7617).
    Plain,
    Digest(Digest),
}

struct Door {
    way: Way,
    /// The name and the password, once the reader has given them.
    who: Option<(String, String)>,
}

/// It does not say what they are when it is printed.
impl std::fmt::Debug for Door {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Door")
            .field("way", &self.way)
            .field("open", &self.who.is_some())
            .finish()
    }
}

/// What goes along with a question.
pub(crate) struct Pass {
    /// The value of `Authorization`.
    pub value: String,
    /// What the server made up that is in it (`Digest`).
    pub nonce: Option<String>,
}

/// What goes with each request, by whose page it is for and whom it is to.
#[derive(Debug, Default)]
pub(crate) struct Doors(BTreeMap<String, Door>);

impl Doors {
    /// A server does not let a page in that says no more than this, and has said how it wants to
    /// be told in `said`. `None` when that is no way that is known here. Whatever it was told
    /// before is forgotten.
    pub(crate) fn shut(&mut self, key: &PartitionKey, said: &[&str]) -> Option<Asks> {
        let key = key.to_string();
        let old = self.0.remove(&key);
        let way = way(said)?;
        let asks = Asks {
            again: old.is_some_and(|d| d.who.is_some()),
            hidden: matches!(way, Way::Digest(_)),
        };
        if self.0.len() >= MOST {
            self.0.retain(|_, d| d.who.is_some());
        }
        if self.0.len() >= MOST {
            self.0.clear();
        }
        self.0.insert(key, Door { way, who: None });
        Some(asks)
    }

    /// Have these go with what is asked of `key` from now on, in the way that it wanted.
    pub(crate) fn open(&mut self, key: &PartitionKey, name: &str, password: &str) {
        if let Some(d) = self.0.get_mut(&key.to_string()) {
            // A name ends at the first colon, so it has none (RFC 7617, 2; RFC 7616, 3.4.2).
            d.who = Some((name.replace(':', ""), password.to_owned()));
        }
    }

    /// What says who asks for `method` of `path`.
    pub(crate) fn pass(&mut self, key: &PartitionKey, method: &str, path: &str) -> Option<Pass> {
        let door = self.0.get_mut(&key.to_string())?;
        let (name, password) = door.who.as_ref()?;
        Some(match &mut door.way {
            Way::Plain => Pass {
                value: format!("Basic {}", base64(format!("{name}:{password}").as_bytes())),
                nonce: None,
            },
            Way::Digest(d) => Pass {
                value: d.answer((name, password), method, path)?,
                nonce: Some(d.nonce.clone()),
            },
        })
    }

    /// Whether to ask once more what was asked with `used` and not answered: the server has made
    /// up something new since, as it does now and then. What it says does not have it told more
    /// than before.
    pub(crate) fn renew(&mut self, key: &PartitionKey, used: &str, said: &[&str]) -> bool {
        let Some(Door {
            way: Way::Digest(now),
            who: Some(_),
        }) = self.0.get_mut(&key.to_string())
        else {
            return false;
        };
        if now.nonce != used {
            return true;
        }
        match way(said) {
            Some(Way::Digest(new)) if new.nonce != used => {
                *now = new;
                true
            }
            _ => false,
        }
    }
}

/// The way in which a server is told that says this with `WWW-Authenticate`: one in which the
/// password is not to be read, if it takes one.
fn way(said: &[&str]) -> Option<Way> {
    let all: Vec<Challenge<'_>> = said.iter().flat_map(|s| challenges(s)).collect();
    let named = |name: &'static str| {
        let all = all.iter();
        all.filter(move |c| c.way.eq_ignore_ascii_case(name))
    };
    let digest = named("digest").find_map(Digest::of);
    let plain = || named("basic").next().map(|_| Way::Plain);
    digest.map(Way::Digest).or_else(plain)
}

/// One way of being told that a server names, and what it says about it.
pub(crate) struct Challenge<'a> {
    way: &'a str,
    about: Vec<(&'a str, &'a str)>,
}

impl Challenge<'_> {
    pub(crate) fn get(&self, name: &str) -> Option<String> {
        let mut all = self.about.iter();
        let (_, value) = all.find(|(n, _)| n.eq_ignore_ascii_case(name))?;
        let Some(inside) = value.strip_prefix('"') else {
            return Some((*value).to_owned());
        };
        let mut out = String::new();
        let mut inside = inside.chars();
        while let Some(c) = inside.next() {
            match c {
                '"' => break,
                '\\' => out.extend(inside.next()),
                c => out.push(c),
            }
        }
        Some(out)
    }
}

/// What is named in a `WWW-Authenticate`. There are commas between the ways, between what is said
/// about one, and in that (RFC 9110, 11.6.1).
pub(crate) fn challenges(said: &str) -> Vec<Challenge<'_>> {
    let mut quoted = false;
    let mut escaped = false;
    let parts = said.split(|c: char| {
        let was = std::mem::take(&mut escaped);
        match c {
            '\\' if quoted => escaped = !was,
            '"' if !was => quoted = !quoted,
            _ => {}
        }
        c == ',' && !quoted
    });
    let mut out: Vec<Challenge<'_>> = Vec::new();
    for part in parts {
        let part = part.trim();
        let end = part.find(|c: char| c == '=' || c.is_ascii_whitespace());
        let (first, rest) = part
            .split_at_checked(end.unwrap_or(part.len()))
            .unwrap_or_default();
        let rest = rest.trim_start();
        let about = if rest.starts_with('=') {
            part
        } else if first.is_empty() {
            continue;
        } else {
            out.push(Challenge {
                way: first,
                about: Vec::new(),
            });
            rest
        };
        if let Some((name, value)) = about.split_once('=')
            && let Some(last) = out.last_mut()
        {
            last.about.push((name.trim(), value.trim()));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::partition::Origin;
    use crate::psl::PublicSuffixList;

    fn key(top: &str, host: &str) -> PartitionKey {
        let psl = PublicSuffixList::parse("example\n").unwrap();
        PartitionKey::new(&psl, top, Origin::new("https", host, 443).unwrap()).unwrap()
    }

    #[test]
    fn a_password_is_for_one_origin_on_the_pages_of_one_site() {
        let mut d = Doors::default();
        let here = key("nas.example", "nas.example");
        // Nobody is told who did not ask.
        d.open(&here, "Aladdin", "open: sesame");
        assert!(d.pass(&here, "GET", "/").is_none());
        let asks = |again| {
            Some(Asks {
                again,
                hidden: false,
            })
        };
        assert_eq!(d.shut(&here, &["Basic realm=\"x\""]), asks(false));
        d.open(&here, "Ala:ddin", "open: sesame");
        assert_eq!(
            d.pass(&here, "GET", "/").unwrap().value,
            "Basic QWxhZGRpbjpvcGVuOiBzZXNhbWU="
        );
        assert!(
            d.pass(&key("other.example", "nas.example"), "GET", "/")
                .is_none()
        );
        assert!(
            d.pass(&key("nas.example", "a.nas.example"), "GET", "/")
                .is_none()
        );
        let printed = format!("{d:?}");
        assert!(!printed.contains("sesame") && !printed.contains("Aladdin"));
        assert_eq!(d.shut(&here, &["Basic"]), asks(true));
        assert_eq!(d.shut(&here, &["Basic"]), asks(false));
        assert_eq!(d.shut(&here, &["Bearer"]), None);
    }

    #[test]
    fn a_server_that_has_made_up_something_new_is_told_again_and_no_more_than_before() {
        let mut d = Doors::default();
        let cam = key("cam.example", "cam.example");
        let said = |n: &str| format!("Digest realm=\"cam\", nonce=\"{n}\", qop=\"auth\"");
        let asks = d.shut(&cam, &["Basic realm=\"cam\"", &said("one")]);
        assert!(asks.is_some_and(|a| a.hidden && !a.again));
        assert!(!d.renew(&cam, "one", &[&said("two")]));
        d.open(&cam, "me", "secret");
        let used = d.pass(&cam, "GET", "/a").unwrap().nonce.unwrap();
        assert_eq!(used, "one");
        // The same again is a no. So is a way in which the password could be read.
        assert!(!d.renew(&cam, "one", &[&said("one")]));
        assert!(!d.renew(&cam, "one", &["Basic realm=\"cam\""]));
        assert!(d.renew(&cam, "one", &[&said("two")]));
        assert_eq!(d.pass(&cam, "GET", "/a").unwrap().nonce.unwrap(), "two");
        // One that was asked at the same time goes by what is known now.
        assert!(d.renew(&cam, "one", &[&said("three")]));
        assert_eq!(d.pass(&cam, "GET", "/a").unwrap().nonce.unwrap(), "two");
    }

    #[test]
    fn a_server_may_name_several_ways() {
        let kind = |said: &str| {
            way(&[said]).map(|w| match w {
                Way::Plain => "plain",
                Way::Digest(_) => "digest",
            })
        };
        for (said, takes) in [
            ("Basic realm=\"x\"", Some("plain")),
            ("basic", Some("plain")),
            (
                "Digest realm=\"a, b\", qop=\"auth-int\", Basic realm=\"c\"",
                Some("plain"),
            ),
            (
                "Basic realm=\"c\", Digest realm=\"a, b\", nonce=\"1\"",
                Some("digest"),
            ),
            (
                "Negotiate abc==, Digest nonce = 1 ,realm = x",
                Some("digest"),
            ),
            ("Negotiate, Basic", Some("plain")),
            ("", None),
            (", ,=,\"", None),
            ("Digest realm=\"x, Basic\"", None),
            ("Digest realm=\"x\\\", Basic y\"", None),
            ("Bearer basic", None),
        ] {
            assert_eq!(kind(said), takes, "{said}");
        }
        let all = challenges("A b=\"c, \\\"d\" , e=f, G");
        let ways: Vec<&str> = all.iter().map(|c| c.way).collect();
        assert_eq!(ways, ["A", "G"]);
        assert_eq!(all[0].get("B").as_deref(), Some("c, \"d"));
        assert_eq!(all[0].get("e").as_deref(), Some("f"));
    }
}
