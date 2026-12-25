//! Finding the reader's bus. Like `x11::discover` this is the broker's to do, and is kept apart
//! from what is said on it. The parser is pure; only [`open`] and [`session`] touch the OS.

use std::os::unix::net::UnixStream;

/// Where a bus may be, one of those that an address names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    Path(String),
    /// A name that is not in any folder, which Linux has.
    Abstract(String),
}

/// `%2f` and the like, as the specification has them in addresses.
fn unescaped(text: &str) -> Option<String> {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text.bytes();
    while let Some(b) = rest.next() {
        if b != b'%' {
            out.push(b);
            continue;
        }
        let mut digit = || char::from(rest.next()?).to_digit(16);
        let (high, low) = (digit()?, digit()?);
        out.push(u8::try_from(high * 16 + low).ok()?);
    }
    String::from_utf8(out)
        .ok()
        .filter(|t| !t.is_empty() && !t.contains('\0'))
}

/// The places that an address names on this machine. A bus of another machine is none.
#[must_use]
pub fn places(address: &str) -> Vec<Place> {
    let one = |address: &str| {
        let keys = address.strip_prefix("unix:")?;
        keys.split(',').find_map(|pair| {
            let (key, value) = pair.split_once('=')?;
            match key {
                "path" => Some(Place::Path(unescaped(value)?)),
                "abstract" => Some(Place::Abstract(unescaped(value)?)),
                _ => None,
            }
        })
    };
    address.split(';').filter_map(one).collect()
}

fn connect(place: &Place) -> Option<UnixStream> {
    match place {
        Place::Path(path) => UnixStream::connect(path).ok(),
        #[cfg(target_os = "linux")]
        Place::Abstract(name) => {
            use std::os::linux::net::SocketAddrExt;
            let address = std::os::unix::net::SocketAddr::from_abstract_name(name).ok()?;
            UnixStream::connect_addr(&address).ok()
        }
        #[cfg(not(target_os = "linux"))]
        Place::Abstract(_) => None,
    }
}

#[must_use]
pub fn open(address: &str) -> Option<UnixStream> {
    places(address).iter().find_map(connect)
}

/// The bus of the reader's session: the one in `$DBUS_SESSION_BUS_ADDRESS`, or where it always
/// is. A desktop without one is no error.
#[must_use]
pub fn session() -> Option<UnixStream> {
    if let Ok(address) = std::env::var("DBUS_SESSION_BUS_ADDRESS") {
        return open(&address);
    }
    let folder = std::env::var("XDG_RUNTIME_DIR").ok()?;
    connect(&Place::Path(format!("{folder}/bus")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_places_of_an_address() {
        let path = |p: &str| Place::Path(p.into());
        assert_eq!(
            places("unix:path=/run/user/1000/bus"),
            [path("/run/user/1000/bus")]
        );
        assert_eq!(
            places("tcp:host=a,port=1;unix:guid=00,abstract=/tmp/dbus-X;unix:path=/a%20b%2f"),
            [Place::Abstract("/tmp/dbus-X".into()), path("/a b/")]
        );
        for none in [
            "",
            "unix:",
            "unix:path=",
            "unix:path=%2",
            "unix:path=%zz",
            "path=/a",
            "unix:path=%00",
        ] {
            assert_eq!(places(none), [], "{none}");
        }
    }
}
