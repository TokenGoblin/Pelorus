//! `Headers`, and the list a request or an answer has (Fetch, "header list").
//!
//! What script may say in a request's headers is decided again by the network, which takes
//! nobody's word for it; what is done here is what the standard has a page see.

use std::cell::RefCell;
use std::rc::Rc;

use px_websec::cors::{is_forbidden_request_header, is_safelisted_request_header};

use super::host::{self, rt};
use super::things::Thing;
use super::{H, Page, R, from_key, key};

/// What may be done to a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Guard {
    None,
    /// It is as it came.
    Immutable,
    Request,
    /// Of a request that says nothing another site has not agreed to.
    Quiet,
    Response,
}

#[derive(Clone, Debug)]
pub(crate) struct HeaderList {
    pub list: Vec<Header>,
    pub guard: Guard,
}

/// A name and a value, which is bytes.
pub(crate) type Header = (String, Vec<u8>);

pub(crate) type Shared = Rc<RefCell<HeaderList>>;

pub(crate) type Init = host::SequenceOfSequenceOfByteStringOrRecordOfByteString;

/// The text of a token of HTTP, which names and methods are.
pub(crate) fn token(said: &[u8]) -> Option<&str> {
    let odd = |c: &u8| b"!#$%&'*+-.^_`|~".contains(c);
    let is = !said.is_empty() && said.iter().all(|c| c.is_ascii_alphanumeric() || odd(c));
    std::str::from_utf8(said).ok().filter(|_| is)
}

/// Without the white space of HTTP around it.
pub(crate) fn trimmed(mut said: &[u8]) -> &[u8] {
    while let [b'\t' | b'\n' | b'\r' | b' ', rest @ ..]
    | [rest @ .., b'\t' | b'\n' | b'\r' | b' '] = said
    {
        said = rest;
    }
    said
}

fn bad<T>(what: &[u8]) -> R<T> {
    let what = String::from_utf8_lossy(what);
    Err(rt::HostError::Type(format!("{what:?} cannot be a header")))
}

impl HeaderList {
    pub fn new(guard: Guard) -> Shared {
        Self::with(Vec::new(), guard)
    }

    pub fn with(list: Vec<Header>, guard: Guard) -> Shared {
        Rc::new(RefCell::new(HeaderList { list, guard }))
    }

    /// The values of a name, as one.
    pub fn get(&self, name: &str) -> Option<Vec<u8>> {
        let mut all = self.all(name);
        let mut out = all.next()?.to_vec();
        for more in all {
            out.extend_from_slice(b", ");
            out.extend_from_slice(more);
        }
        Some(out)
    }

    fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a [u8]> {
        let found = self.list.iter();
        let found = found.filter(move |h| h.0.eq_ignore_ascii_case(name));
        found.map(|h| h.1.as_slice())
    }

    pub fn has(&self, name: &str) -> bool {
        self.list.iter().any(|h| h.0.eq_ignore_ascii_case(name))
    }

    /// Fetch, "validate". Whether the change goes on: one that is not allowed is mostly
    /// not an error.
    fn may(&self, name: &str, value: &[u8]) -> R<bool> {
        if value.iter().any(|b| matches!(b, 0 | b'\r' | b'\n')) {
            return bad(value);
        }
        Ok(match self.guard {
            Guard::None => true,
            Guard::Immutable => {
                return Err(rt::HostError::Type("these headers stay as they are".into()));
            }
            Guard::Request | Guard::Quiet => !is_forbidden_request_header(name, value),
            Guard::Response => {
                !["set-cookie", "set-cookie2"].contains(&name.to_ascii_lowercase().as_str())
            }
        })
    }

    pub fn append(&mut self, name: &[u8], value: &[u8]) -> R<()> {
        let Some(name) = token(name) else {
            return bad(name);
        };
        let value = trimmed(value);
        if !self.may(name, value)? {
            return Ok(());
        }
        if self.guard == Guard::Quiet {
            let whole = match self.get(name) {
                Some(before) => [before.as_slice(), b", ", value].concat(),
                None => value.to_vec(),
            };
            if !is_quiet(name, &whole) {
                return Ok(());
            }
        }
        // It is called what it was called first.
        let before = self.list.iter().find(|h| h.0.eq_ignore_ascii_case(name));
        let name = before.map_or_else(|| name.to_owned(), |h| h.0.clone());
        self.list.push((name, value.to_vec()));
        if self.guard == Guard::Quiet {
            self.keep_quiet();
        }
        Ok(())
    }

    fn set(&mut self, name: &[u8], value: &[u8]) -> R<()> {
        let Some(name) = token(name) else {
            return bad(name);
        };
        let value = trimmed(value);
        if !self.may(name, value)? || self.guard == Guard::Quiet && !is_quiet(name, value) {
            return Ok(());
        }
        let first = self
            .list
            .iter()
            .position(|h| h.0.eq_ignore_ascii_case(name));
        match first {
            Some(at) => {
                if let Some(h) = self.list.get_mut(at) {
                    h.1 = value.to_vec();
                }
                let mut i = 0;
                self.list.retain(|h| {
                    i += 1;
                    i - 1 == at || !h.0.eq_ignore_ascii_case(name)
                });
            }
            None => self.list.push((name.to_owned(), value.to_vec())),
        }
        if self.guard == Guard::Quiet {
            self.keep_quiet();
        }
        Ok(())
    }

    fn delete(&mut self, name: &[u8]) -> R<()> {
        let Some(name) = token(name) else {
            return bad(name);
        };
        if !self.may(name, b"")? {
            return Ok(());
        }
        let quiet = [
            "accept",
            "accept-language",
            "content-language",
            "content-type",
        ];
        if self.guard == Guard::Quiet
            && !quiet.contains(&name.to_ascii_lowercase().as_str())
            && !name.eq_ignore_ascii_case("range")
        {
            return Ok(());
        }
        self.list.retain(|h| !h.0.eq_ignore_ascii_case(name));
        if self.guard == Guard::Quiet {
            self.keep_quiet();
        }
        Ok(())
    }

    /// Fetch, "remove privileged no-CORS request-headers".
    fn keep_quiet(&mut self) {
        self.list.retain(|h| !h.0.eq_ignore_ascii_case("range"));
    }

    /// Fetch, "fill".
    pub fn fill(&mut self, init: Init) -> R<()> {
        match init {
            Init::RecordOfByteString(all) => all
                .iter()
                .try_for_each(|(name, value)| self.append(name, value)),
            Init::SequenceOfSequenceOfByteString(all) => {
                all.into_iter()
                    .try_for_each(|pair| match <[Vec<u8>; 2]>::try_from(pair) {
                        Ok([name, value]) => self.append(&name, &value),
                        Err(_) => Err(rt::HostError::Type("a header has two parts".to_owned())),
                    })
            }
        }
    }

    /// What a server is sent: each name once, as it was first written, since many read
    /// no more than one of a name.
    pub fn sent(&self) -> Vec<Header> {
        let mut out: Vec<Header> = Vec::new();
        for (name, _) in &self.list {
            if !out.iter().any(|h| h.0.eq_ignore_ascii_case(name)) {
                out.extend(self.get(name).map(|value| (name.clone(), value)));
            }
        }
        out
    }

    /// Fetch, "sort and combine".
    pub fn sorted(&self) -> Vec<Header> {
        let mut names: Vec<String> = self.list.iter().map(|h| h.0.to_ascii_lowercase()).collect();
        names.sort_unstable();
        names.dedup();
        let mut out = Vec::new();
        for name in names {
            if name == "set-cookie" {
                let each = self.all(&name).map(|v| (name.clone(), v.to_vec()));
                out.extend(each);
            } else if let Some(value) = self.get(&name) {
                out.push((name, value));
            }
        }
        out
    }
}

/// Fetch, "no-CORS-safelisted request-header".
fn is_quiet(name: &str, value: &[u8]) -> bool {
    !name.eq_ignore_ascii_case("range") && is_safelisted_request_header(name, value)
}

impl Page {
    fn headers(&self, this: H<host::Headers>) -> R<Shared> {
        match self.things.get(key(this)) {
            Some(Thing::Headers(list)) => Ok(Rc::clone(list)),
            _ => Err(rt::HostError::Stale),
        }
    }
}

impl host::HeadersHost for Page {
    fn construct(&mut self, init: Option<Init>) -> R<H<host::Headers>> {
        let list = HeaderList::new(Guard::None);
        if let Some(init) = init {
            list.borrow_mut().fill(init)?;
        }
        Ok(from_key(self.things.add(Thing::Headers(list))))
    }

    fn append(&mut self, this: H<host::Headers>, name: Vec<u8>, value: Vec<u8>) -> R<()> {
        self.headers(this)?.borrow_mut().append(&name, &value)
    }

    fn delete(&mut self, this: H<host::Headers>, name: Vec<u8>) -> R<()> {
        self.headers(this)?.borrow_mut().delete(&name)
    }

    fn get(&mut self, this: H<host::Headers>, name: Vec<u8>) -> R<Option<Vec<u8>>> {
        let Some(name) = token(&name) else {
            return bad(&name);
        };
        Ok(self.headers(this)?.borrow().get(name))
    }

    fn get_set_cookie(&mut self, this: H<host::Headers>) -> R<Vec<Vec<u8>>> {
        let list = self.headers(this)?;
        let list = list.borrow();
        Ok(list.all("set-cookie").map(<[u8]>::to_vec).collect())
    }

    fn has(&mut self, this: H<host::Headers>, name: Vec<u8>) -> R<bool> {
        let Some(name) = token(&name) else {
            return bad(&name);
        };
        Ok(self.headers(this)?.borrow().has(name))
    }

    fn set(&mut self, this: H<host::Headers>, name: Vec<u8>, value: Vec<u8>) -> R<()> {
        self.headers(this)?.borrow_mut().set(&name, &value)
    }

    fn iterable_entry(
        &mut self,
        this: H<host::Headers>,
        index: u32,
    ) -> R<Option<(Vec<u8>, Vec<u8>)>> {
        let list = self.headers(this)?;
        let mut all = list.borrow().sorted();
        let at = index as usize;
        let one = (at < all.len()).then(|| all.swap_remove(at));
        Ok(one.map(|(name, value)| (name.into_bytes(), value)))
    }
}

/// The type a `Content-Type` says, without what follows it, and its character set.
pub(crate) fn kind_and_charset(value: &[u8]) -> Option<(String, Option<String>)> {
    let value = String::from_utf8_lossy(value);
    let is_token = |t: &str| token(t.as_bytes()).is_some();
    let mut parts = value.split(';').map(str::trim);
    let essence = parts.next()?;
    let (a, b) = essence.split_once('/')?;
    if !is_token(a) || !is_token(b) {
        return None;
    }
    let charset = parts.find_map(|p| {
        let (name, value) = p.split_once('=')?;
        let named = name.trim().eq_ignore_ascii_case("charset");
        named.then(|| value.trim().trim_matches('"').to_owned())
    });
    Some((essence.to_ascii_lowercase(), charset))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_says_each_name_once_and_in_order() {
        let list = HeaderList::new(Guard::None);
        let mut list = list.borrow_mut();
        let all: [(&[u8], &[u8]); 5] = [
            (b"X-B", b" 1 "),
            (b"a", b"x"),
            (b"x-b", b"2"),
            (b"Set-Cookie", b"c=1"),
            (b"set-cookie", b"d=2"),
        ];
        for (name, value) in all {
            list.append(name, value).unwrap();
        }
        let all: Vec<String> = list
            .sorted()
            .iter()
            .map(|(n, v)| format!("{n}: {}", String::from_utf8_lossy(v)))
            .collect();
        let want = ["a: x", "set-cookie: c=1", "set-cookie: d=2", "x-b: 1, 2"];
        assert_eq!(all, want);
        assert!(list.append(b"a b", b"x").is_err());
        assert!(list.append(b"a", b"x\ny").is_err());
    }

    #[test]
    fn a_request_cannot_be_given_what_the_browser_says() {
        let list = HeaderList::new(Guard::Request);
        let mut list = list.borrow_mut();
        for name in [
            "Cookie",
            "Host",
            "Origin",
            "Sec-Fetch-Site",
            "Proxy-X",
            "Referer",
        ] {
            list.append(name.as_bytes(), b"x").unwrap();
        }
        assert!(list.list.is_empty());
        list.guard = Guard::Quiet;
        list.append(b"X-Own", b"1").unwrap();
        list.append(b"Content-Type", b"application/json").unwrap();
        assert!(list.list.is_empty());
        list.append(b"Content-Type", b"text/plain").unwrap();
        assert_eq!(list.list.len(), 1);
        list.guard = Guard::Immutable;
        assert!(list.delete(b"content-type").is_err());
    }

    #[test]
    fn a_content_type_has_a_kind_and_a_charset() {
        let said = kind_and_charset(b" Text/HTML; charset=\"UTF-8\"");
        assert_eq!(
            said,
            Some(("text/html".to_owned(), Some("UTF-8".to_owned())))
        );
        assert_eq!(kind_and_charset(b"nothing"), None);
    }
}
