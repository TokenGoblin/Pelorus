//! `URL` and `URLSearchParams`, and the parts of an address that links have too.

use url::{Url, form_urlencoded, quirks};

use super::host::{self, URLSearchParams, rt};
use super::node::length;
use super::things::Thing;
use super::{H, Key, Page, R, from_key, key};

/// A `URL`, and its parameters once script has asked for them.
pub(crate) struct Address {
    url: Url,
    params: Option<Key>,
}

pub(crate) struct Params {
    list: Vec<(String, String)>,
    /// The `URL` they are of.
    of: Option<Key>,
}

/// The parts of an address: a getter and a setter for each.
macro_rules! address_parts {
    ($t:ty, $($get:ident $set:ident $read:expr, $write:expr;)*) => {
        $(
            fn $get(&mut self, this: H<$t>) -> R<String> {
                self.read_part(super::url::AddressOf::of(this), $read)
            }

            fn $set(&mut self, this: H<$t>, value: String) -> R<()> {
                let is_hash = stringify!($set) == "set_hash";
                let of = super::url::AddressOf::of(this);
                self.write_part((of, is_hash), |u| $write(u, &value))
            }
        )*
    };
}

/// All of them but `href`, which is not the same everywhere.
macro_rules! all_address_parts {
    ($t:ty) => {
        fn origin(&mut self, this: H<$t>) -> R<String> {
            self.read_part(super::url::AddressOf::of(this), |u| {
                ::url::quirks::origin(u)
            })
        }

        super::url::address_parts! { $t,
            protocol set_protocol |u| ::url::quirks::protocol(u).to_owned(),
                super::url::set_protocol;
            host set_host |u| ::url::quirks::host(u).to_owned(), super::url::set_host;
            hostname set_hostname |u| ::url::quirks::hostname(u).to_owned(),
                super::url::set_hostname;
            port set_port |u| ::url::quirks::port(u).to_owned(), super::url::set_port;
            pathname set_pathname |u| ::url::quirks::pathname(u).to_owned(),
                ::url::quirks::set_pathname;
            search set_search |u| ::url::quirks::search(u).to_owned(),
                ::url::quirks::set_search;
            hash set_hash |u| ::url::quirks::hash(u).to_owned(), ::url::quirks::set_hash;
        }
    };
}

/// And the two that a place to be has not.
macro_rules! address_names {
    ($t:ty) => {
        super::url::address_parts! { $t,
            username set_username |u| ::url::quirks::username(u).to_owned(),
                super::url::set_username;
            password set_password |u| ::url::quirks::password(u).to_owned(),
                super::url::set_password;
        }
    };
}
pub(crate) use {address_names, address_parts, all_address_parts};

// A part that cannot be set stays what it is.
pub(crate) fn set_protocol(u: &mut Url, v: &str) {
    let _ = quirks::set_protocol(u, v);
}
pub(crate) fn set_host(u: &mut Url, v: &str) {
    let _ = quirks::set_host(u, v);
}
pub(crate) fn set_hostname(u: &mut Url, v: &str) {
    let _ = quirks::set_hostname(u, v);
}
pub(crate) fn set_port(u: &mut Url, v: &str) {
    let _ = quirks::set_port(u, v);
}
pub(crate) fn set_username(u: &mut Url, v: &str) {
    let _ = quirks::set_username(u, v);
}
pub(crate) fn set_password(u: &mut Url, v: &str) {
    let _ = quirks::set_password(u, v);
}

/// What an address is the address of.
#[derive(Clone, Copy)]
pub(crate) enum AddressOf {
    Url(Key),
    /// An element with an `href`.
    Link(H<host::Element>),
    /// The page.
    Here,
    /// The page in another window.
    Window(H<host::FramedLocation>),
}

impl From<H<host::URL>> for AddressOf {
    fn from(h: H<host::URL>) -> Self {
        AddressOf::Url(key(h))
    }
}
impl From<H<host::HTMLAnchorElement>> for AddressOf {
    fn from(h: H<host::HTMLAnchorElement>) -> Self {
        AddressOf::Link(super::cast(h))
    }
}
impl From<H<host::HTMLAreaElement>> for AddressOf {
    fn from(h: H<host::HTMLAreaElement>) -> Self {
        AddressOf::Link(super::cast(h))
    }
}
impl From<H<host::Location>> for AddressOf {
    fn from(_: H<host::Location>) -> Self {
        AddressOf::Here
    }
}
impl From<H<host::FramedLocation>> for AddressOf {
    fn from(h: H<host::FramedLocation>) -> Self {
        AddressOf::Window(h)
    }
}
impl AddressOf {
    pub fn of(h: impl Into<AddressOf>) -> Self {
        h.into()
    }
}

impl Page {
    fn address(&self, k: Key) -> R<&Address> {
        match self.things.get(k) {
            Some(Thing::Url(a)) => Ok(a),
            _ => Err(rt::HostError::Stale),
        }
    }

    fn whole_address(&mut self, of: AddressOf) -> R<Option<Url>> {
        Ok(match of {
            AddressOf::Url(k) => Some(self.address(k)?.url.clone()),
            AddressOf::Link(h) => {
                let id = self.node(h)?;
                let href = self.attribute_of(id, "href");
                href.and_then(|h| self.resolve_url(&h))
            }
            AddressOf::Here => Url::parse(&self.address).ok(),
            AddressOf::Window(h) => Url::parse(&self.address_there(h)?).ok(),
        })
    }

    pub fn read_part(&mut self, of: AddressOf, read: impl Fn(&Url) -> String) -> R<String> {
        if let Some(u) = self.whole_address(of)? {
            return Ok(read(&u));
        }
        // Of a link that goes nowhere there is only the colon after its protocol.
        let nothing = Url::parse("x:").map(|u| read(&u)).unwrap_or_default();
        Ok(if nothing == "x:" {
            ":".to_owned()
        } else {
            String::new()
        })
    }

    pub fn write_part(
        &mut self,
        (of, is_hash): (AddressOf, bool),
        write: impl Fn(&mut Url),
    ) -> R<()> {
        let Some(mut u) = self.whole_address(of)? else {
            return Ok(());
        };
        let old = u.fragment().unwrap_or_default().to_owned();
        write(&mut u);
        if is_hash && matches!(of, AddressOf::Here | AddressOf::Window(_)) {
            // Another place in the page, also when that is its top, and never the page anew.
            let new = u.fragment().unwrap_or_default().to_owned();
            if old == new {
                return Ok(());
            }
            u.set_fragment(Some(&new));
        }
        match of {
            AddressOf::Url(k) => {
                self.set_address(k, u);
                Ok(())
            }
            AddressOf::Link(h) => self.set_plain(h, "href", u.as_str()),
            AddressOf::Here => {
                self.go_to(u, false);
                Ok(())
            }
            AddressOf::Window(h) => host::FramedLocationHost::set_href(self, h, u.into()),
        }
    }

    fn set_address(&mut self, k: Key, url: Url) {
        let list: Vec<(String, String)> = pairs(&url);
        let Some(Thing::Url(a)) = self.things.get_mut(k) else {
            return;
        };
        a.url = url;
        if let Some(p) = a.params
            && let Some(Thing::Params(p)) = self.things.get_mut(p)
        {
            p.list = list;
        }
    }

    fn params(&mut self, this: H<URLSearchParams>) -> R<&mut Params> {
        match self.things.get_mut(key(this)) {
            Some(Thing::Params(p)) => Ok(p),
            _ => Err(rt::HostError::Stale),
        }
    }

    /// The parameters have changed, and with them the address they are of.
    fn params_changed(&mut self, this: H<URLSearchParams>) -> R<()> {
        let p = self.params(this)?;
        let text = written(&p.list);
        if let Some(of) = p.of
            && let Some(Thing::Url(a)) = self.things.get_mut(of)
        {
            a.url
                .set_query(Some(text.as_str()).filter(|t| !t.is_empty()));
        }
        Ok(())
    }

    fn new_url(&mut self, text: &str, base: Option<&str>) -> Option<Key> {
        let url = parse(text, base)?;
        Some(
            self.things
                .add(Thing::Url(Box::new(Address { url, params: None }))),
        )
    }
}

fn parse(text: &str, base: Option<&str>) -> Option<Url> {
    match base {
        Some(b) => Url::parse(b).ok()?.join(text).ok(),
        None => Url::parse(text).ok(),
    }
}

fn pairs(url: &Url) -> Vec<(String, String)> {
    url.query_pairs()
        .map(|(a, b)| (a.into_owned(), b.into_owned()))
        .collect()
}

fn written(list: &[(String, String)]) -> String {
    form_urlencoded::Serializer::new(String::new())
        .extend_pairs(list)
        .finish()
}

fn no_url<T>(text: &str) -> R<T> {
    Err(rt::HostError::Type(format!("'{text}' is not an address")))
}

impl host::URLHost for Page {
    fn create_object_url(&mut self, obj: H<host::Blob>) -> R<String> {
        let blob = self.blob(obj)?.clone();
        // Nothing but this page can use it, so nobody has to be kept from guessing it.
        self.made = self.made.wrapping_add(1);
        let name = format!("00000000-0000-4000-8000-{:012x}", self.made);
        let address = format!("blob:{}/{name}", self.origin_text());
        let kind = blob.kind.split(';').next().unwrap_or_default().trim();
        let what = (kind.to_owned(), blob.bytes);
        self.outside.made(address.clone(), Some(what));
        Ok(address)
    }

    fn revoke_object_url(&mut self, url: String) -> R<()> {
        self.outside.made(url, None);
        Ok(())
    }

    fn construct(&mut self, text: String, base: Option<String>) -> R<H<host::URL>> {
        match self.new_url(&text, base.as_deref()) {
            Some(k) => Ok(from_key(k)),
            None => no_url(&text),
        }
    }

    fn parse(&mut self, text: String, base: Option<String>) -> R<Option<H<host::URL>>> {
        Ok(self.new_url(&text, base.as_deref()).map(from_key))
    }

    fn can_parse(&mut self, text: String, base: Option<String>) -> R<bool> {
        Ok(parse(&text, base.as_deref()).is_some())
    }

    fn href(&mut self, this: H<host::URL>) -> R<String> {
        Ok(self.address(key(this))?.url.to_string())
    }

    fn set_href(&mut self, this: H<host::URL>, value: String) -> R<()> {
        match Url::parse(&value) {
            Ok(u) => {
                self.set_address(key(this), u);
                Ok(())
            }
            Err(_) => no_url(&value),
        }
    }

    fn search_params(&mut self, this: H<host::URL>) -> R<H<URLSearchParams>> {
        let k = key(this);
        let a = self.address(k)?;
        if let Some(p) = a.params
            && self.things.get(p).is_some()
        {
            return Ok(from_key(p));
        }
        let list = pairs(&a.url);
        let p = self.things.add(Thing::Params(Params { list, of: Some(k) }));
        if let Some(Thing::Url(a)) = self.things.get_mut(k) {
            a.params = Some(p);
        }
        Ok(from_key(p))
    }

    fn to_json(&mut self, this: H<host::URL>) -> R<String> {
        host::URLHost::href(self, this)
    }

    all_address_parts!(host::URL);
    address_names!(host::URL);
}

type Init = host::SequenceOfSequenceOfUsvStringOrRecordOfUsvStringOrUsvString;

impl host::URLSearchParamsHost for Page {
    fn construct(&mut self, init: Init) -> R<H<URLSearchParams>> {
        let list = match init {
            Init::RecordOfUsvString(r) => r,
            Init::UsvString(s) => {
                let s = s.strip_prefix('?').unwrap_or(&s);
                form_urlencoded::parse(s.as_bytes())
                    .map(|(a, b)| (a.into_owned(), b.into_owned()))
                    .collect()
            }
            Init::SequenceOfSequenceOfUsvString(all) => {
                let mut out = Vec::new();
                for pair in all {
                    let Ok([name, value]) = <[String; 2]>::try_from(pair) else {
                        return Err(rt::HostError::Type("a pair has two parts".to_owned()));
                    };
                    out.push((name, value));
                }
                out
            }
        };
        Ok(from_key(
            self.things.add(Thing::Params(Params { list, of: None })),
        ))
    }

    fn size(&mut self, this: H<URLSearchParams>) -> R<u32> {
        Ok(length(self.params(this)?.list.len()))
    }

    fn stringifier(&mut self, this: H<URLSearchParams>) -> R<String> {
        Ok(written(&self.params(this)?.list))
    }

    fn append(&mut self, this: H<URLSearchParams>, name: String, value: String) -> R<()> {
        self.params(this)?.list.push((name, value));
        self.params_changed(this)
    }

    fn delete(&mut self, this: H<URLSearchParams>, name: String, value: Option<String>) -> R<()> {
        let list = &mut self.params(this)?.list;
        list.retain(|p| p.0 != name || value.as_ref().is_some_and(|v| *v != p.1));
        self.params_changed(this)
    }

    fn get(&mut self, this: H<URLSearchParams>, name: String) -> R<Option<String>> {
        let list = &self.params(this)?.list;
        Ok(list.iter().find(|p| p.0 == name).map(|p| p.1.clone()))
    }

    fn get_all(&mut self, this: H<URLSearchParams>, name: String) -> R<Vec<String>> {
        let list = self.params(this)?.list.iter();
        Ok(list.filter(|p| p.0 == name).map(|p| p.1.clone()).collect())
    }

    fn has(&mut self, this: H<URLSearchParams>, name: String, value: Option<String>) -> R<bool> {
        let mut list = self.params(this)?.list.iter();
        Ok(list.any(|p| p.0 == name && value.as_ref().is_none_or(|v| *v == p.1)))
    }

    fn set(&mut self, this: H<URLSearchParams>, name: String, value: String) -> R<()> {
        let list = &mut self.params(this)?.list;
        match list.iter_mut().find(|p| p.0 == name) {
            Some(first) => {
                first.1.clone_from(&value);
                let mut seen = false;
                list.retain(|p| p.0 != name || !std::mem::replace(&mut seen, true));
            }
            None => list.push((name, value)),
        }
        self.params_changed(this)
    }

    fn sort(&mut self, this: H<URLSearchParams>) -> R<()> {
        // By UTF-16 units, as script compares text.
        let list = &mut self.params(this)?.list;
        list.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
        self.params_changed(this)
    }

    fn iterable_entry(
        &mut self,
        this: H<URLSearchParams>,
        index: u32,
    ) -> R<Option<(String, String)>> {
        Ok(self.params(this)?.list.get(index as usize).cloned())
    }
}
