//! Saying who one is without saying the password (`Digest`, RFC 7616), as cameras and older
//! routers want it (ADR 114).
//!
//! What goes out is a number made of the password, of what is asked for, and of something that
//! the server made up for the occasion. Who listens does not read the password in it. They can
//! try passwords until one gives that number, and a short one is found that way.

use rustls::CipherSuite;

use crate::doors::Challenge;
use crate::sock::random;

/// How the number is made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sum {
    Md5,
    Sha256,
}

impl Sum {
    fn of(self, text: &str) -> Option<String> {
        Some(match self {
            Sum::Md5 => hex(&md5(text.as_bytes())),
            Sum::Sha256 => {
                let all = rustls::crypto::ring::default_provider().cipher_suites;
                let mut all = all.iter().filter_map(rustls::SupportedCipherSuite::tls13);
                let one = CipherSuite::TLS13_AES_128_GCM_SHA256;
                let suite = all.find(|s| s.common.suite == one)?;
                hex(suite.common.hash_provider.hash(text.as_bytes()).as_ref())
            }
        })
    }
}

/// What a server wants to be told, and how often it has been.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Digest {
    realm: String,
    /// What it made up.
    pub nonce: String,
    opaque: Option<String>,
    sum: Sum,
    /// What it calls that, if it said.
    algorithm: Option<String>,
    /// The password counts once for all that is asked, and not for each.
    once: bool,
    /// It wants to be told how often.
    counts: bool,
    times: u32,
    /// What we made up.
    ours: String,
}

impl Digest {
    /// What a server says there, if it can be answered here.
    pub(crate) fn of(said: &Challenge<'_>) -> Option<Self> {
        let algorithm = said.get("algorithm");
        let (sum, once) = match algorithm.as_deref().map(str::to_ascii_lowercase).as_deref() {
            None | Some("md5") => (Sum::Md5, false),
            Some("md5-sess") => (Sum::Md5, true),
            Some("sha-256") => (Sum::Sha256, false),
            Some("sha-256-sess") => (Sum::Sha256, true),
            Some(_) => return None,
        };
        let counts = match said.get("qop") {
            None => false,
            Some(ways) => {
                let mut ways = ways.split(',').map(str::trim);
                ways.any(|w| w.eq_ignore_ascii_case("auth")).then_some(())?;
                true
            }
        };
        Some(Self {
            realm: said.get("realm")?,
            nonce: said.get("nonce")?,
            opaque: said.get("opaque"),
            sum,
            algorithm,
            once,
            counts,
            times: 0,
            ours: hex(&random::<16>()?),
        })
    }

    /// The value of `Authorization` for the next question, which is `method` of `path`.
    pub(crate) fn answer(
        &mut self,
        (name, password): (&str, &str),
        method: &str,
        path: &str,
    ) -> Option<String> {
        self.times = self.times.checked_add(1)?;
        let Self {
            realm, nonce, ours, ..
        } = &*self;
        let times = format!("{:08x}", self.times);
        let mut who = self.sum.of(&format!("{name}:{realm}:{password}"))?;
        if self.once {
            who = self.sum.of(&format!("{who}:{nonce}:{ours}"))?;
        }
        let what = self.sum.of(&format!("{method}:{path}"))?;
        let number = self.sum.of(&if self.counts {
            format!("{who}:{nonce}:{times}:{ours}:auth:{what}")
        } else {
            format!("{who}:{nonce}:{what}")
        })?;
        let mut out = String::from("Digest ");
        // A name with other letters goes in a way of its own (RFC 7616, 3.4).
        if name.chars().all(|c| c == ' ' || c.is_ascii_graphic()) {
            out += &format!("username={}", quoted(name));
        } else {
            out += &format!("username*=UTF-8''{}", escaped(name));
        }
        let (realm, nonce) = (quoted(realm), quoted(nonce));
        out += &format!(", realm={realm}, nonce={nonce}, uri={}", quoted(path));
        if let Some(a) = &self.algorithm {
            out += &format!(", algorithm={a}");
        }
        out += &format!(", response=\"{number}\"");
        if let Some(o) = &self.opaque {
            out += &format!(", opaque={}", quoted(o));
        }
        if self.counts {
            out += &format!(", qop=auth, nc={times}, cnonce=\"{ours}\"");
        }
        Some(out)
    }
}

fn quoted(text: &str) -> String {
    let text = text.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{text}\"")
}

/// As RFC 8187, 3.2.1 has it.
fn escaped(text: &str) -> String {
    let one = |b: u8| {
        if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b) {
            char::from(b).to_string()
        } else {
            format!("%{b:02X}")
        }
    };
    text.bytes().map(one).collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The first digits of the sines of 1 to 64 (RFC 1321, 3.4).
const SINES: [u32; 64] = [
    0xd76a_a478,
    0xe8c7_b756,
    0x2420_70db,
    0xc1bd_ceee,
    0xf57c_0faf,
    0x4787_c62a,
    0xa830_4613,
    0xfd46_9501,
    0x6980_98d8,
    0x8b44_f7af,
    0xffff_5bb1,
    0x895c_d7be,
    0x6b90_1122,
    0xfd98_7193,
    0xa679_438e,
    0x49b4_0821,
    0xf61e_2562,
    0xc040_b340,
    0x265e_5a51,
    0xe9b6_c7aa,
    0xd62f_105d,
    0x0244_1453,
    0xd8a1_e681,
    0xe7d3_fbc8,
    0x21e1_cde6,
    0xc337_07d6,
    0xf4d5_0d87,
    0x455a_14ed,
    0xa9e3_e905,
    0xfcef_a3f8,
    0x676f_02d9,
    0x8d2a_4c8a,
    0xfffa_3942,
    0x8771_f681,
    0x6d9d_6122,
    0xfde5_380c,
    0xa4be_ea44,
    0x4bde_cfa9,
    0xf6bb_4b60,
    0xbebf_bc70,
    0x289b_7ec6,
    0xeaa1_27fa,
    0xd4ef_3085,
    0x0488_1d05,
    0xd9d4_d039,
    0xe6db_99e5,
    0x1fa2_7cf8,
    0xc4ac_5665,
    0xf429_2244,
    0x432a_ff97,
    0xab94_23a7,
    0xfc93_a039,
    0x655b_59c3,
    0x8f0c_cc92,
    0xffef_f47d,
    0x8584_5dd1,
    0x6fa8_7e4f,
    0xfe2c_e6e0,
    0xa301_4314,
    0x4e08_11a1,
    0xf753_7e82,
    0xbd3a_f235,
    0x2ad7_d2bb,
    0xeb86_d391,
];

/// MD5, which is broken for telling two texts apart, and is what most of these servers know.
fn md5(message: &[u8]) -> [u8; 16] {
    let mut all = message.to_vec();
    all.push(0x80);
    while all.len() % 64 != 56 {
        all.push(0);
    }
    all.extend_from_slice(&(message.len() as u64).wrapping_mul(8).to_le_bytes());
    let mut h: [u32; 4] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];
    for block in all.as_chunks::<64>().0 {
        let words = block.as_chunks().0;
        let [mut a, mut b, mut c, mut d] = h;
        for (i, k) in SINES.iter().enumerate() {
            let (f, at, turns) = match i {
                0..16 => ((b & c) | (!b & d), i, [7, 12, 17, 22]),
                16..32 => ((d & b) | (!d & c), 5 * i + 1, [5, 9, 14, 20]),
                32..48 => (b ^ c ^ d, 3 * i + 5, [4, 11, 16, 23]),
                _ => (c ^ (b | !d), 7 * i, [6, 10, 15, 21]),
            };
            let word = words.get(at % 16).map_or(0, |w| u32::from_le_bytes(*w));
            let turn = turns.get(i % 4).copied().unwrap_or(0);
            let sum = a.wrapping_add(f).wrapping_add(*k).wrapping_add(word);
            (a, b, c, d) = (d, b.wrapping_add(sum.rotate_left(turn)), b, c);
        }
        for (h, x) in h.iter_mut().zip([a, b, c, d]) {
            *h = h.wrapping_add(x);
        }
    }
    let mut out = [0; 16];
    for (to, from) in out.iter_mut().zip(h.iter().flat_map(|h| h.to_le_bytes())) {
        *to = from;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doors::challenges;

    #[test]
    fn the_sums_are_those_of_their_standards() {
        for (text, sum) in [
            ("", "d41d8cd98f00b204e9800998ecf8427e"),
            ("abc", "900150983cd24fb0d6963f7d28e17f72"),
            ("message digest", "f96b697d7cb7938d525a2f31aaf161d0"),
            (
                "12345678901234567890123456789012345678901234567890123456789012345678901234567890",
                "57edf4a22be3c955ac49da2e2107b67a",
            ),
        ] {
            assert_eq!(Sum::Md5.of(text).as_deref(), Some(sum));
        }
        assert_eq!(
            Sum::Sha256.of("abc").as_deref(),
            Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );
    }

    fn told(said: &str) -> Option<Digest> {
        Digest::of(challenges(said).first()?)
    }

    /// The examples of RFC 7616, 3.9.1, with what is made up there.
    #[test]
    fn the_answer_is_the_one_in_the_standard() {
        for (algorithm, number) in [
            ("MD5", "8ca523f5e9506fed4657c9700eebdbec"),
            (
                "SHA-256",
                "753927fa0e85d155564e2e272a28d1802ca10daf4496794697cf8db5856cb6c1",
            ),
        ] {
            let said = format!(
                "Digest realm=\"http-auth@example.org\", qop=\"auth, auth-int\", \
                 algorithm={algorithm}, nonce=\"7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v\", \
                 opaque=\"FQhe/qaU925kfnzjCev0ciny7QMkPqMAFRtzCUYo5tdS\""
            );
            let mut d = told(&said).unwrap();
            d.ours = "f2/wE4q74E6zIJEtWaHKaf5wv/H5QzzpXusqGemxURZJ".into();
            let who = ("Mufasa", "Circle of Life");
            let out = d.answer(who, "GET", "/dir/index.html").unwrap();
            assert!(out.contains(&format!("response=\"{number}\"")), "{out}");
            assert!(out.contains("qop=auth, nc=00000001, cnonce=\"f2/"), "{out}");
            assert!(out.contains(&format!(", algorithm={algorithm}, ")), "{out}");
            assert!(!out.contains("Life"));
            let next = d.answer(who, "GET", "/dir/index.html").unwrap();
            assert!(next.contains("nc=00000002") && !next.contains(number));
        }
    }

    /// The example of RFC 2069 with the number that its errata give.
    #[test]
    fn one_that_does_not_count_is_told_without() {
        let said = "Digest realm=\"testrealm@host.com\", \
                    nonce=\"dcd98b7102dd2f0e8b11d0f600bfb0c093\"";
        let mut d = told(said).unwrap();
        let who = ("Mufasa", "CircleOfLife");
        let out = d.answer(who, "GET", "/dir/index.html").unwrap();
        assert!(out.contains("response=\"1949323746fe6a43ef61f9606e7febea\""));
        assert!(!out.contains("qop") && !out.contains("algorithm") && !out.contains("nc="));
    }

    #[test]
    fn what_cannot_be_answered_is_not() {
        for said in [
            "Digest realm=\"x\"",
            "Digest nonce=\"x\"",
            "Digest realm=\"x\", nonce=\"y\", algorithm=SHA-512-256",
            "Digest realm=\"x\", nonce=\"y\", qop=\"auth-int\"",
        ] {
            assert_eq!(told(said), None, "{said}");
        }
    }

    #[test]
    fn names_of_all_kinds_stay_in_their_place() {
        let mut d = told("digest realm=\"a \\\"b\", nonce=c").unwrap();
        let out = d.answer(("x\", uri=\"/", "p"), "GET", "/").unwrap();
        assert!(out.starts_with("Digest username=\"x\\\", uri=\\\"/\", realm=\"a \\\"b\""));
        let out = d.answer(("J\u{e4}s\r\n", "p"), "GET", "/").unwrap();
        assert!(out.starts_with("Digest username*=UTF-8''J%C3%A4s%0D%0A, realm="));
    }
}
