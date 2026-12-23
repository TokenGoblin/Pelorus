//! How near to the reader an address is (Local Network Access, WICG).
//!
//! A web page is read inside the reader's own network, where a router, a printer or a
//! program on the computer answers whoever asks. A page from the internet does not get to
//! ask them, nor to find out what is there (ADR 061). What decides is the address that a
//! connection goes to and never the name, because whoever owns a name can point it
//! anywhere, and somewhere else the next time.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Where an address is. The later, the nearer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Place {
    /// Anywhere.
    #[default]
    Internet,
    /// The reader's own network.
    Network,
    /// The reader's own computer.
    Computer,
}

impl Place {
    /// Where `ip` is.
    #[must_use]
    pub fn of(ip: IpAddr) -> Place {
        match ip {
            IpAddr::V4(ip) => Self::of_v4(ip),
            IpAddr::V6(ip) => Self::of_v6(ip),
        }
    }

    /// Where a host is that says so itself: an address, or `localhost`.
    #[must_use]
    pub fn of_host(host: &str) -> Place {
        let host = host.trim_start_matches('[').trim_end_matches(']');
        if let Ok(ip) = host.parse() {
            Self::of(ip)
        } else if host == "localhost" || host.ends_with(".localhost") {
            Place::Computer
        } else {
            Place::Internet
        }
    }

    fn of_v4(ip: Ipv4Addr) -> Place {
        let [a, b, ..] = ip.octets();
        match (a, b) {
            // 0.0.0.0 is this computer to a connection on Linux.
            (0 | 127, _) => Place::Computer,
            // Private, link-local, a provider's own, tests of equipment, and all that is
            // not one address on the internet.
            (10 | 224..=255, _)
            | (172, 16..=31)
            | (192, 168)
            | (169, 254)
            | (100, 64..=127)
            | (198, 18 | 19) => Place::Network,
            _ => Place::Internet,
        }
    }

    fn of_v6(ip: Ipv6Addr) -> Place {
        if ip.is_loopback() || ip.is_unspecified() {
            return Place::Computer;
        }
        let [a, b, c, d, e, f, g, h] = ip.segments();
        let v4 = |hi: u16, lo: u16| {
            let [a, b] = hi.to_be_bytes();
            let [c, d] = lo.to_be_bytes();
            Self::of_v4(Ipv4Addr::new(a, b, c, d))
        };
        match (a, b, c, d, e, f) {
            // Those that hold an address of the older kind: mapped, compatible, NAT64.
            (0, 0, 0, 0, 0, 0 | 0xffff) | (0x64, 0xff9b, 0, 0, 0, 0) => v4(g, h),
            // Its own use of NAT64.
            (0x64, 0xff9b, 1, ..) => Place::Network,
            // 6to4.
            (0x2002, ..) => v4(b, c),
            // Unique local, link-local, the old site-local, and groups.
            (0xfc00..=0xfdff | 0xfe80..=0xffff, ..) => Place::Network,
            _ => Place::Internet,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn where_addresses_are() {
        for (host, place) in [
            ("1.1.1.1", Place::Internet),
            ("172.15.0.1", Place::Internet),
            ("172.32.0.1", Place::Internet),
            ("100.63.0.1", Place::Internet),
            ("192.167.1.1", Place::Internet),
            ("[2606:4700::1111]", Place::Internet),
            ("[::ffff:1.1.1.1]", Place::Internet),
            ("router.example", Place::Internet),
            ("notlocalhost", Place::Internet),
            ("10.1.2.3", Place::Network),
            ("172.16.0.1", Place::Network),
            ("172.31.255.255", Place::Network),
            ("192.168.1.1", Place::Network),
            ("169.254.169.254", Place::Network),
            ("100.100.0.1", Place::Network),
            ("255.255.255.255", Place::Network),
            ("239.255.255.250", Place::Network),
            ("[fd00::1]", Place::Network),
            ("[fe80::1]", Place::Network),
            ("[ff02::1]", Place::Network),
            ("[::ffff:192.168.0.1]", Place::Network),
            ("[64:ff9b::c0a8:1]", Place::Network),
            ("[2002:c0a8:0001::1]", Place::Network),
            ("127.0.0.1", Place::Computer),
            ("127.9.9.9", Place::Computer),
            ("0.0.0.0", Place::Computer),
            ("[::1]", Place::Computer),
            ("[::]", Place::Computer),
            ("[::ffff:7f00:1]", Place::Computer),
            ("localhost", Place::Computer),
            ("app.localhost", Place::Computer),
        ] {
            assert_eq!(Place::of_host(host), place, "{host}");
        }
        assert!(Place::Computer > Place::Network && Place::Network > Place::Internet);
    }
}
