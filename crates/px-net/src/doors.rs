//! Names and passwords that a server asks for by itself (HTTP authentication, RFC 9110, 11, and
//! RFC 7617), and not by a form in a page: routers, network drives, cameras, a shop before it
//! opens (ADR 109).
//!
//! They are had from the reader, for one origin on pages of one site, and forgotten with the
//! session.

use std::collections::BTreeMap;

use crate::partition::PartitionKey;
use crate::sock::base64;

/// How many origins there are at most.
const MOST: usize = 200;

/// What goes with each request, by whose page it is for and whom it is to.
#[derive(Debug, Default)]
pub(crate) struct Doors(BTreeMap<String, Pass>);

/// The value of `Authorization`. It does not say what it is when it is printed.
struct Pass(String);

impl std::fmt::Debug for Pass {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Pass")
    }
}

impl Doors {
    /// Have these go with what is asked of `key` from now on.
    pub(crate) fn open(&mut self, key: &PartitionKey, name: &str, password: &str) {
        if self.0.len() >= MOST {
            self.0.clear();
        }
        // A name ends at the first colon, so it has none (RFC 7617, 2).
        let name = name.replace(':', "");
        let both = base64(format!("{name}:{password}").as_bytes());
        self.0
            .insert(key.to_string(), Pass(format!("Basic {both}")));
    }

    pub(crate) fn pass(&self, key: &PartitionKey) -> Option<String> {
        self.0.get(&key.to_string()).map(|p| p.0.clone())
    }

    /// They were not taken. Whether there were any.
    pub(crate) fn shut(&mut self, key: &PartitionKey) -> bool {
        self.0.remove(&key.to_string()).is_some()
    }
}

/// Whether a server that answers with this `WWW-Authenticate` takes a name and a password in the
/// one way that is known here. It may name several ways, with commas between them and in them.
pub(crate) fn takes_a_password(said: &str) -> bool {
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
    let mut first = parts.filter_map(|p| p.split_whitespace().next());
    first.any(|word| word.eq_ignore_ascii_case("basic"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::partition::Origin;
    use crate::psl::PublicSuffixList;

    #[test]
    fn a_password_is_for_one_origin_on_the_pages_of_one_site() {
        let psl = PublicSuffixList::parse("example\n").unwrap();
        let key = |top: &str, host: &str| {
            PartitionKey::new(&psl, top, Origin::new("https", host, 443).unwrap()).unwrap()
        };
        let mut d = Doors::default();
        let here = key("nas.example", "nas.example");
        d.open(&here, "Ala:ddin", "open: sesame");
        assert_eq!(
            d.pass(&here).as_deref(),
            Some("Basic QWxhZGRpbjpvcGVuOiBzZXNhbWU=")
        );
        assert_eq!(d.pass(&key("other.example", "nas.example")), None);
        assert_eq!(d.pass(&key("nas.example", "a.nas.example")), None);
        assert!(!format!("{d:?}").contains("QWxh"));
        assert!(d.shut(&here) && !d.shut(&here));
    }

    #[test]
    fn a_server_may_name_several_ways() {
        for said in [
            "Basic realm=\"x\"",
            "basic",
            "Digest realm=\"a, b\", nonce=\"1\", Basic realm=\"c\"",
            "Negotiate, Basic",
        ] {
            assert!(takes_a_password(said), "{said}");
        }
        for said in [
            "",
            "Digest realm=\"x, Basic\"",
            "Digest realm=\"x\\\", Basic y\"",
            "Bearer basic",
        ] {
            assert!(!takes_a_password(said), "{said}");
        }
    }
}
