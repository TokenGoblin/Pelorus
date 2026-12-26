//! The headers of HTTP/2, packed and unpacked (RFC 7541).
//!
//! # What a server can do with it
//!
//! It is a compressor with a memory: a few bytes can stand for a header that was sent
//! before, so a small block can unpack to a large one. What it unpacks to is counted as it
//! goes, by the rule that the standard has for it (a name, a value and 32 bytes), and one
//! that goes over the limit ends the connection. The memory is as large as we said it may
//! be, 4 KiB, and never larger.
//!
//! # What is not remembered
//!
//! What we send is packed too, so how long it is says something about what is in it. A page
//! that can choose a part of a request and see its length could guess at the rest, if both
//! went into one memory (that was CRIME). Cookies and the like are therefore written out
//! each time, and marked so that nobody on the way remembers them either.

use std::collections::VecDeque;
use std::sync::OnceLock;

/// The size of the memory of either side, unless it says otherwise.
pub const TABLE: usize = 4096;

/// What a header costs beside its letters.
const OVERHEAD: usize = 32;

/// What cannot be unpacked. There is no going on after it: the memories differ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bad {
    /// It is not made as the standard says.
    Malformed,
    /// It is more than we hold.
    TooLarge,
}

/// The headers that both sides know from the start (Appendix A).
const KNOWN: [(&str, &str); 61] = [
    (":authority", ""),
    (":method", "GET"),
    (":method", "POST"),
    (":path", "/"),
    (":path", "/index.html"),
    (":scheme", "http"),
    (":scheme", "https"),
    (":status", "200"),
    (":status", "204"),
    (":status", "206"),
    (":status", "304"),
    (":status", "400"),
    (":status", "404"),
    (":status", "500"),
    ("accept-charset", ""),
    ("accept-encoding", "gzip, deflate"),
    ("accept-language", ""),
    ("accept-ranges", ""),
    ("accept", ""),
    ("access-control-allow-origin", ""),
    ("age", ""),
    ("allow", ""),
    ("authorization", ""),
    ("cache-control", ""),
    ("content-disposition", ""),
    ("content-encoding", ""),
    ("content-language", ""),
    ("content-length", ""),
    ("content-location", ""),
    ("content-range", ""),
    ("content-type", ""),
    ("cookie", ""),
    ("date", ""),
    ("etag", ""),
    ("expect", ""),
    ("expires", ""),
    ("from", ""),
    ("host", ""),
    ("if-match", ""),
    ("if-modified-since", ""),
    ("if-none-match", ""),
    ("if-range", ""),
    ("if-unmodified-since", ""),
    ("last-modified", ""),
    ("link", ""),
    ("location", ""),
    ("max-forwards", ""),
    ("proxy-authenticate", ""),
    ("proxy-authorization", ""),
    ("range", ""),
    ("referer", ""),
    ("refresh", ""),
    ("retry-after", ""),
    ("server", ""),
    ("set-cookie", ""),
    ("strict-transport-security", ""),
    ("transfer-encoding", ""),
    ("user-agent", ""),
    ("vary", ""),
    ("via", ""),
    ("www-authenticate", ""),
];

/// How many bits the code of each byte has (Appendix B). The codes follow from it: of those
/// with as many bits, each is one more than the one before.
const BITS: [u8; 256] = [
    13, 23, 28, 28, 28, 28, 28, 28, 28, 24, 30, 28, 28, 30, 28, 28, 28, 28, 28, 28, 28, 28, 30, 28,
    28, 28, 28, 28, 28, 28, 28, 28, 6, 10, 10, 12, 13, 6, 8, 11, 10, 10, 8, 11, 8, 6, 6, 6, 5, 5,
    5, 6, 6, 6, 6, 6, 6, 6, 7, 8, 15, 6, 12, 10, 13, 6, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7,
    7, 7, 7, 7, 7, 7, 7, 7, 8, 7, 8, 13, 19, 13, 14, 6, 15, 5, 6, 5, 6, 5, 6, 6, 6, 5, 7, 7, 6, 6,
    6, 5, 6, 7, 6, 5, 5, 6, 7, 7, 7, 7, 7, 15, 11, 14, 13, 28, 20, 22, 20, 20, 22, 22, 22, 23, 22,
    23, 23, 23, 23, 23, 24, 23, 24, 24, 22, 23, 24, 23, 23, 23, 23, 21, 22, 23, 22, 23, 23, 24, 22,
    21, 20, 22, 22, 23, 23, 21, 23, 22, 22, 24, 21, 22, 23, 23, 21, 21, 22, 21, 23, 22, 23, 23, 20,
    22, 22, 22, 23, 22, 22, 23, 26, 26, 20, 19, 22, 23, 22, 25, 26, 26, 26, 27, 27, 26, 24, 25, 19,
    21, 26, 27, 27, 26, 27, 24, 21, 21, 26, 26, 28, 27, 27, 27, 20, 24, 20, 21, 22, 21, 21, 23, 22,
    22, 25, 25, 24, 24, 26, 23, 26, 27, 26, 26, 27, 27, 27, 27, 27, 28, 27, 27, 27, 27, 27, 26,
];

/// The most bits of a code.
const LONGEST: usize = 30;

/// The codes, worked out once.
struct Codes {
    /// Of each byte.
    of: [u32; 256],
    /// For each number of bits: the first code with as many, how many there are, and where
    /// the bytes they stand for begin in `bytes`.
    first: [(u32, u32, usize); LONGEST + 1],
    /// The bytes by their codes.
    bytes: Vec<u8>,
}

fn codes() -> &'static Codes {
    static ONCE: OnceLock<Codes> = OnceLock::new();
    ONCE.get_or_init(|| {
        let mut made = Codes {
            of: [0; 256],
            first: [(0, 0, 0); LONGEST + 1],
            bytes: Vec::with_capacity(256),
        };
        let mut code = 0u32;
        for (bits, first) in made.first.iter_mut().enumerate().skip(1) {
            code <<= 1;
            *first = (code, 0, made.bytes.len());
            let same = (0..=255u8)
                .zip(&BITS)
                .filter(|(_, b)| usize::from(**b) == bits);
            for (byte, _) in same {
                if let Some(of) = made.of.get_mut(usize::from(byte)) {
                    *of = code;
                }
                made.bytes.push(byte);
                first.1 += 1;
                code += 1;
            }
        }
        made
    })
}

/// Unpack letters that were written in the codes.
fn unpack(packed: &[u8], most: usize) -> Result<Vec<u8>, Bad> {
    let codes = codes();
    let mut out = Vec::with_capacity(packed.len() * 8 / 5);
    // What has been read of a code, and how long that is.
    let (mut code, mut bits) = (0u32, 0usize);
    for at in 0..packed.len() * 8 {
        let byte = packed.get(at / 8).copied().unwrap_or_default();
        code = code << 1 | u32::from(byte >> (7 - at % 8) & 1);
        bits += 1;
        let Some((first, many, from)) = codes.first.get(bits) else {
            // Only the end of a text is as long, and that is not to be written.
            return Err(Bad::Malformed);
        };
        if let Some(nth) = code.checked_sub(*first).filter(|n| n < many) {
            let byte = codes.bytes.get(from + nth as usize);
            out.push(*byte.ok_or(Bad::Malformed)?);
            if out.len() > most {
                return Err(Bad::TooLarge);
            }
            (code, bits) = (0, 0);
        }
    }
    // What is left over is less than a byte, and all ones.
    if bits > 7 || code != (1 << bits) - 1 {
        return Err(Bad::Malformed);
    }
    Ok(out)
}

/// Write letters in the codes.
fn pack(plain: &[u8], out: &mut Vec<u8>) {
    let codes = codes();
    let (mut held, mut bits) = (0u64, 0u32);
    for byte in plain {
        let at = usize::from(*byte);
        let of = codes.of.get(at).copied().unwrap_or_default();
        let long = u32::from(BITS.get(at).copied().unwrap_or_default());
        held = held << long | u64::from(of);
        bits += long;
        while bits >= 8 {
            bits -= 8;
            out.push((held >> bits & 0xff) as u8);
        }
        held &= (1 << bits) - 1;
    }
    if bits > 0 {
        let rest = 8 - bits;
        out.push(((held << rest | ((1 << rest) - 1)) & 0xff) as u8);
    }
}

/// How many bytes letters take in the codes.
fn packed_len(plain: &[u8]) -> usize {
    let of = |b: &u8| usize::from(BITS.get(usize::from(*b)).copied().unwrap_or_default());
    plain.iter().map(of).sum::<usize>().div_ceil(8)
}

/// What one side remembers of what was sent, the last first.
#[derive(Debug)]
struct Table {
    entries: VecDeque<(String, String)>,
    size: usize,
    most: usize,
}

impl Table {
    fn new() -> Table {
        Table {
            entries: VecDeque::new(),
            size: 0,
            most: TABLE,
        }
    }

    fn cost(name: &str, value: &str) -> usize {
        name.len() + value.len() + OVERHEAD
    }

    fn shrink_to(&mut self, room: usize) {
        while self.size > room {
            let Some((n, v)) = self.entries.pop_back() else {
                self.size = 0;
                return;
            };
            self.size = self.size.saturating_sub(Self::cost(&n, &v));
        }
    }

    /// One that is larger than all of it empties it, and that is no mistake.
    fn add(&mut self, name: String, value: String) {
        let cost = Self::cost(&name, &value);
        self.shrink_to(self.most.saturating_sub(cost));
        if cost <= self.most {
            self.size += cost;
            self.entries.push_front((name, value));
        }
    }

    fn get(&self, index: usize) -> Option<(&str, &str)> {
        let index = index.checked_sub(1)?;
        match KNOWN.get(index) {
            Some(known) => Some(*known),
            None => {
                let (n, v) = self.entries.get(index - KNOWN.len())?;
                Some((n, v))
            }
        }
    }

    /// The number of a header, and whether it has the value too.
    fn find(&self, name: &str, value: Option<&str>) -> Option<(usize, bool)> {
        let own = self.entries.iter().map(|(n, v)| (n.as_str(), v.as_str()));
        let mut named = None;
        for (i, (n, v)) in KNOWN.iter().copied().chain(own).enumerate() {
            if n == name {
                if Some(v) == value {
                    return Some((i + 1, true));
                }
                named = named.or(Some((i + 1, false)));
            }
        }
        named
    }
}

/// Reads what a server sends.
#[derive(Debug)]
pub struct Decoder(Table);

/// A piece that is being read.
struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn next(&mut self) -> Option<u8> {
        let (first, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(*first)
    }

    /// A number whose first bits are in `first` (section 5.1).
    fn number(&mut self, first: u8, bits: u32) -> Result<usize, Bad> {
        let most = (1u32 << bits) - 1;
        let start = u32::from(first) & most;
        if start < most {
            return Ok(start as usize);
        }
        let mut n = u64::from(most);
        // Nothing here is as large as four of these can say.
        for shift in [0, 7, 14, 21] {
            let byte = self.next().ok_or(Bad::Malformed)?;
            n += u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return usize::try_from(n).map_err(|_| Bad::TooLarge);
            }
        }
        Err(Bad::TooLarge)
    }

    fn text(&mut self, most: usize) -> Result<String, Bad> {
        let first = self.next().ok_or(Bad::Malformed)?;
        let len = self.number(first, 7)?;
        let (now, rest) = self.0.split_at_checked(len).ok_or(Bad::Malformed)?;
        self.0 = rest;
        if first & 0x80 == 0 && now.len() > most {
            return Err(Bad::TooLarge);
        }
        let bytes = if first & 0x80 == 0 {
            now.to_vec()
        } else {
            unpack(now, most)?
        };
        // A value in another writing than ours is kept as well as can be, as elsewhere here.
        Ok(crate::http1::text_of(bytes))
    }
}

impl Default for Decoder {
    fn default() -> Self {
        Decoder(Table::new())
    }
}

impl Decoder {
    /// The headers of one block, in order. All of them together may be `most` large.
    pub fn read(&mut self, block: &[u8], most: usize) -> Result<Vec<(String, String)>, Bad> {
        let mut bytes = Bytes(block);
        let mut out: Vec<(String, String)> = Vec::new();
        let mut size = 0;
        let mut resized = 0;
        while let Some(first) = bytes.next() {
            let (name, value) = if first & 0x80 != 0 {
                let index = bytes.number(first, 7)?;
                let (n, v) = self.0.get(index).ok_or(Bad::Malformed)?;
                (n.to_owned(), v.to_owned())
            } else if first & 0xe0 == 0x20 {
                // How large the memory is from here on: at the beginning only, twice at most.
                let to = bytes.number(first, 5)?;
                resized += 1;
                if to > TABLE || !out.is_empty() || resized > 2 {
                    return Err(Bad::Malformed);
                }
                self.0.most = to;
                self.0.shrink_to(to);
                continue;
            } else {
                let keeps = first & 0x40 != 0;
                let index = bytes.number(first, if keeps { 6 } else { 4 })?;
                let name = match index {
                    0 => bytes.text(most)?,
                    i => self.0.get(i).ok_or(Bad::Malformed)?.0.to_owned(),
                };
                let value = bytes.text(most)?;
                if keeps {
                    self.0.add(name.clone(), value.clone());
                }
                (name, value)
            };
            size += Table::cost(&name, &value);
            if size > most {
                return Err(Bad::TooLarge);
            }
            out.push((name, value));
        }
        Ok(out)
    }
}

/// Writes what we send.
#[derive(Debug)]
pub struct Encoder {
    table: Table,
    /// The server has said how much it remembers, and has not been told that we heard.
    resized: bool,
}

impl Default for Encoder {
    fn default() -> Self {
        Encoder {
            table: Table::new(),
            resized: false,
        }
    }
}

/// Whether a header is one that nobody is to remember.
fn is_secret(name: &str) -> bool {
    matches!(name, "cookie" | "authorization" | "proxy-authorization")
}

/// Whether the next request may well have the same.
fn comes_again(name: &str) -> bool {
    !matches!(
        name,
        ":path" | "content-length" | "range" | "if-none-match" | "if-modified-since"
    )
}

impl Encoder {
    /// The server remembers this much. No more than usual is used.
    pub fn resize(&mut self, to: usize) {
        let to = to.min(TABLE);
        if to != self.table.most {
            self.table.most = to;
            self.table.shrink_to(to);
            self.resized = true;
        }
    }

    pub fn write<'a, V: AsRef<[u8]>>(
        &mut self,
        headers: impl Iterator<Item = (&'a str, V)>,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        if std::mem::take(&mut self.resized) {
            number(self.table.most, 5, 0x20, &mut out);
        }
        for (name, value) in headers {
            let value = value.as_ref();
            // One in an old writing is not remembered, since what is kept here is text.
            let known = std::str::from_utf8(value).ok();
            let found = self.table.find(name, known);
            if let Some((index, true)) = found.filter(|_| !is_secret(name)) {
                number(index, 7, 0x80, &mut out);
                continue;
            }
            let index = found.map_or(0, |(i, _)| i);
            if is_secret(name) {
                number(index, 4, 0x10, &mut out);
            } else if let Some(known) = known.filter(|_| comes_again(name)) {
                number(index, 6, 0x40, &mut out);
                self.table.add(name.to_owned(), known.to_owned());
            } else {
                number(index, 4, 0, &mut out);
            }
            if index == 0 {
                text(name.as_bytes(), &mut out);
            }
            text(value, &mut out);
        }
        out
    }
}

fn number(n: usize, bits: u32, first: u8, out: &mut Vec<u8>) {
    let most = (1usize << bits) - 1;
    if n < most {
        out.push(first | (n & 0xff) as u8);
        return;
    }
    out.push(first | (most & 0xff) as u8);
    let mut rest = n - most;
    while rest >= 0x80 {
        out.push((rest & 0x7f) as u8 | 0x80);
        rest >>= 7;
    }
    out.push(rest as u8);
}

fn text(s: &[u8], out: &mut Vec<u8>) {
    let packed = packed_len(s);
    if packed < s.len() {
        number(packed, 7, 0x80, out);
        pack(s, out);
    } else {
        number(s.len(), 7, 0, out);
        out.extend_from_slice(s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        let digits: Vec<u8> = s
            .bytes()
            .filter(u8::is_ascii_hexdigit)
            .map(|b| char::from(b).to_digit(16).unwrap() as u8)
            .collect();
        digits.chunks(2).map(|p| p[0] << 4 | p[1]).collect()
    }

    fn read(d: &mut Decoder, block: &str) -> Vec<String> {
        let all = d.read(&hex(block), 1 << 16).unwrap();
        all.into_iter().map(|(n, v)| format!("{n}: {v}")).collect()
    }

    /// Appendix C.4 and C.6: three requests, and three answers in a memory of 256 bytes.
    #[test]
    fn the_examples_of_the_standard() {
        let mut d = Decoder::default();
        let first = "828684418cf1e3c2e5f23a6ba0ab90f4ff";
        assert_eq!(
            read(&mut d, first),
            [
                ":method: GET",
                ":scheme: http",
                ":path: /",
                ":authority: www.example.com"
            ]
        );
        assert_eq!(
            read(&mut d, "828684be5886a8eb10649cbf").last().unwrap(),
            "cache-control: no-cache"
        );
        assert_eq!(
            read(&mut d, "828785bf408825a849e95ba97d7f8925a849e95bb8e8b4bf"),
            [
                ":method: GET",
                ":scheme: https",
                ":path: /index.html",
                ":authority: www.example.com",
                "custom-key: custom-value"
            ]
        );
        assert_eq!(d.0.size, 164);

        let mut d = Decoder::default();
        d.0.most = 256;
        let first = "488264025885aec3771a4b6196d07abe941054d444a8200595040b8166e082a62d1bff6e919d29\
                     ad171863c78f0b97c8e9ae82ae43d3";
        assert_eq!(
            read(&mut d, first),
            [
                ":status: 302",
                "cache-control: private",
                "date: Mon, 21 Oct 2013 20:13:21 GMT",
                "location: https://www.example.com"
            ]
        );
        assert_eq!(d.0.size, 222);
        assert_eq!(read(&mut d, "4883640effc1c0bf")[0], ":status: 307");
        let third = "88c16196d07abe941054d444a8200595040b8166e084a62d1bffc05a839bd9ab77ad94e7821dd7f\
                     2e6c7b335dfdfcd5b3960d5af27087f3672c1ab270fb5291f9587316065c003ed4ee5b1063d5007";
        assert_eq!(
            read(&mut d, third).last().unwrap(),
            "set-cookie: foo=ASDJKHQKBZXOQWEOPIUAXQWEOIU; max-age=3600; version=1"
        );
        assert_eq!(d.0.size, 215);
    }

    #[test]
    fn what_we_write_is_read_and_gets_shorter() {
        let (mut e, mut d) = (Encoder::default(), Decoder::default());
        let all = [
            (":method", "GET"),
            (":path", "/a/b?c=\u{e9}\u{1f6b2}"),
            ("user-agent", "Somebody/1.0 (of no importance)"),
            ("cookie", "a=b; secret=1234"),
            ("x-odd", "\"~{|}<>\\^`\u{7f}"),
        ];
        let mut sizes = Vec::new();
        for _ in 0..3 {
            let block = e.write(all.into_iter());
            let back = d.read(&block, 1 << 16).unwrap();
            let back: Vec<_> = back.iter().map(|(n, v)| (n.as_str(), v.as_str())).collect();
            assert_eq!(back, all);
            sizes.push(block.len());
        }
        assert!(sizes[1] < sizes[0] / 2 && sizes[1] == sizes[2], "{sizes:?}");
        assert!(d.0.entries.iter().all(|(n, _)| !is_secret(n)));
        // What is no text is said each time, and remembered by nobody.
        let odd = [("x-odd", &b"Z\xfcrich"[..])];
        let before = e.table.entries.len();
        for _ in 0..2 {
            let block = e.write(odd.into_iter());
            let back = d.read(&block, 1 << 16).unwrap();
            assert_eq!(back, [("x-odd".to_owned(), "Z\u{fc}rich".to_owned())]);
        }
        assert_eq!(e.table.entries.len(), before);
        // The server wants to remember nothing: it is told, and nothing is counted on.
        e.resize(0);
        let block = e.write(all.into_iter());
        assert_eq!(block[0], 0x20);
        assert_eq!(d.read(&block, 1 << 16).unwrap().len(), all.len());
        assert_eq!((d.0.size, e.table.size), (0, 0));
        // Every byte there is.
        let every: Vec<u8> = (0..=255).collect();
        let mut packed = Vec::new();
        pack(&every, &mut packed);
        assert_eq!(packed.len(), packed_len(&every));
        assert_eq!(unpack(&packed, 256), Ok(every));
    }

    #[test]
    fn what_no_server_should_send_ends_it() {
        let bad = |block: &str| Decoder::default().read(&hex(block), 1 << 12);
        for block in [
            "80",                 // number nothing
            "be",                 // one that is not there
            "40",                 // cut short
            "0085aa",             // so is this
            "8220",               // a resize that comes late
            "3fe21f",             // and one to more than we said
            "202020",             // three of them
            "0001618100",         // letters that end in noughts
            "00016185ffffffffff", // and in too many ones
        ] {
            assert_eq!(bad(block), Err(Bad::Malformed), "{block}");
        }
        assert_eq!(bad("ffffffffffffffffff"), Err(Bad::TooLarge));
        // No writing that we know is taken for the one that it was before there was one for all.
        assert_eq!(bad("00016101ff"), Ok(vec![("a".into(), "\u{ff}".into())]));
        // A few bytes that would unpack to very many.
        let mut bomb = Encoder::default().write([("x", "y".repeat(3000).as_str())].into_iter());
        bomb.extend([0xbe; 100]);
        assert_eq!(Decoder::default().read(&bomb, 1 << 16), Err(Bad::TooLarge));
    }
}
