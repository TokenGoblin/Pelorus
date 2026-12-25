//! Getting through to a host that has more than one address (RFC 8305, "Happy Eyeballs").
//!
//! Most sites have an address of the old kind and one of the new, and many a house has a router
//! that says it can do the new kind and cannot. Who waits for one before trying the other waits
//! ten seconds for every site. So they are tried a moment apart and the first that answers is
//! taken.

use std::io::{Error, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::thread;
use std::time::{Duration, Instant};

use crate::fetch::{FetchError, RequestSpec};
use crate::place::Place;
use crate::transport::Cancel;

/// How long one address of a host may take to answer.
const PATIENCE: Duration = Duration::from_secs(10);

/// How much later the next address is tried while the one before says nothing (RFC 8305, 5).
const APART: Duration = Duration::from_millis(250);

/// How often a wait looks at whether it is still wanted.
const LOOK_UP: Duration = Duration::from_millis(50);

/// How many addresses of a host are tried.
const MOST: usize = 8;

/// The addresses of `host`. `localhost`, and what ends in it, is this computer whatever anybody
/// says of it, and nobody is asked (RFC 6761, 6.3).
fn addresses(host: &str, port: u16) -> Result<Vec<SocketAddr>, FetchError> {
    let name = host.strip_suffix('.').unwrap_or(host);
    if name == "localhost" || name.ends_with(".localhost") {
        let here = [
            IpAddr::from(Ipv4Addr::LOCALHOST),
            Ipv6Addr::LOCALHOST.into(),
        ];
        return Ok(here.map(|ip| SocketAddr::new(ip, port)).to_vec());
    }
    let found = format!("{host}:{port}").to_socket_addrs();
    Ok(found.map_err(FetchError::Connect)?.collect())
}

/// One of each kind in turn, the kind that the system put first first.
fn in_turn(all: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let first = all.first().is_some_and(SocketAddr::is_ipv6);
    let (one, other): (Vec<_>, Vec<_>) = all.into_iter().partition(|a| a.is_ipv6() == first);
    let (mut one, mut other) = (one.into_iter(), other.into_iter());
    let mut out = Vec::new();
    loop {
        match (one.next(), other.next()) {
            (None, None) => return out,
            (a, b) => out.extend(a.into_iter().chain(b)),
        }
    }
}

/// Connect to the first address of `host` that answers, of those that are not nearer than
/// the request may go.
pub(crate) fn dial(host: &str, port: u16, spec: &RequestSpec) -> Result<TcpStream, FetchError> {
    let mut all = in_turn(addresses(host, port)?);
    let any = !all.is_empty();
    all.retain(|a| Place::of(a.ip()) <= spec.nearest);
    if any && all.is_empty() {
        return Err(FetchError::TooNear);
    }
    all.truncate(MOST);
    let patience = spec.hurry.unwrap_or(PATIENCE);
    first_of(all, &spec.cancel, move |a| {
        TcpStream::connect_timeout(&a, patience)
    })
}

/// What `connect` gives for the first of these that it gives anything for. Each has a thread, so
/// that whoever waits can stop waiting; one that is late ends by itself.
fn first_of<T: Send + 'static>(
    all: Vec<SocketAddr>,
    cancel: &Cancel,
    connect: impl Fn(SocketAddr) -> std::io::Result<T> + Clone + Send + 'static,
) -> Result<T, FetchError> {
    let (tell, hear) = channel();
    let mut last = Error::new(ErrorKind::NotFound, "the name has no address");
    let mut next = all.into_iter();
    let mut out = 0usize;
    let mut since = Instant::now();
    loop {
        cancel.check()?;
        if (out == 0 || since.elapsed() >= APART)
            && let Some(address) = next.next()
        {
            let (tell, connect) = (tell.clone(), connect.clone());
            let run = move || {
                // Nobody hears it when another one was first.
                let _ = tell.send(connect(address));
            };
            thread::Builder::new()
                .name("dial".to_owned())
                .spawn(run)
                .map_err(FetchError::Connect)?;
            out += 1;
            since = Instant::now();
        }
        if out == 0 {
            return Err(FetchError::Connect(last));
        }
        match hear.recv_timeout(LOOK_UP) {
            Ok(Ok(got)) => return Ok(got),
            Ok(Err(e)) => {
                out -= 1;
                last = e;
                // The next one now: there is nothing to wait for.
                since = since.checked_sub(APART).unwrap_or(since);
            }
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {}
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn at(ip: &str) -> SocketAddr {
        SocketAddr::new(ip.parse().unwrap(), 80)
    }

    #[test]
    fn localhost_is_this_computer_and_nobody_is_asked() {
        for host in ["localhost", "app.localhost", "a.b.localhost."] {
            let all = addresses(host, 81).unwrap();
            assert!(all.len() == 2 && all.iter().all(|a| a.ip().is_loopback() && a.port() == 81));
        }
        assert_eq!(addresses("[::1]", 80).unwrap(), [at("::1")]);
    }

    #[test]
    fn the_two_kinds_take_turns() {
        let given = ["2001:db8::1", "2001:db8::2", "2001:db8::3", "192.0.2.1"].map(at);
        let turns = ["2001:db8::1", "192.0.2.1", "2001:db8::2", "2001:db8::3"].map(at);
        assert_eq!(in_turn(given.to_vec()), turns);
        assert!(in_turn(Vec::new()).is_empty());
    }

    /// The first says nothing for long, the second turns away, and the third is there.
    #[test]
    fn one_that_says_nothing_is_not_waited_for() {
        let all = ["192.0.2.1", "192.0.2.2", "192.0.2.3"].map(at).to_vec();
        let connect = |a: SocketAddr| match a.to_string().as_str() {
            "192.0.2.1:80" => {
                thread::sleep(Duration::from_secs(5));
                Ok(1)
            }
            "192.0.2.2:80" => Err(Error::from(ErrorKind::ConnectionRefused)),
            _ => Ok(3),
        };
        let begun = Instant::now();
        assert_eq!(first_of(all, &Cancel::default(), connect).unwrap(), 3);
        assert!(begun.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn what_went_wrong_last_is_said_and_who_gives_up_does_so_at_once() {
        let all = ["192.0.2.1", "192.0.2.2"].map(at).to_vec();
        let refused = |_| Err::<(), _>(Error::from(ErrorKind::ConnectionRefused));
        let came = first_of(all.clone(), &Cancel::default(), refused);
        let Err(FetchError::Connect(e)) = came else {
            panic!("{came:?}");
        };
        assert_eq!(e.kind(), ErrorKind::ConnectionRefused);
        let none = first_of(Vec::new(), &Cancel::default(), refused);
        assert!(matches!(none, Err(FetchError::Connect(_))));

        let cancel = Cancel::default();
        let by = cancel.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            by.cancel();
        });
        let begun = Instant::now();
        let never = |_| {
            thread::sleep(Duration::from_secs(5));
            Ok(())
        };
        let came = first_of(all, &cancel, never);
        assert!(matches!(came, Err(FetchError::Cancelled)), "{came:?}");
        assert!(begun.elapsed() < Duration::from_secs(3));
    }
}
