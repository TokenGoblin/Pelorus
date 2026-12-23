//! Text from bytes, and the names that ways of writing it have (the Encoding Standard, in
//! part): UTF-8, UTF-16 and the Western single-byte set that `latin1` and `ascii` are
//! names for as well. Reading never fails: what is no text comes out as U+FFFD.

/// How text is written.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Encoding {
    Utf8,
    Utf16Le,
    Utf16Be,
    Windows1252,
}

/// windows-1252 for 0x80..=0x9F (the rest of the range maps to itself).
const CP1252: [char; 32] = [
    '\u{20AC}', '\u{81}', '\u{201A}', '\u{192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{2C6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{8D}', '\u{17D}', '\u{8F}',
    '\u{90}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{2DC}', '\u{2122}', '\u{161}', '\u{203A}', '\u{153}', '\u{9D}', '\u{17E}', '\u{178}',
];

const LABELS: &[(Encoding, &[&str])] = &[
    (
        Encoding::Utf8,
        &[
            "unicode-1-1-utf-8",
            "unicode11utf8",
            "unicode20utf8",
            "utf-8",
            "utf8",
            "x-unicode20utf8",
        ],
    ),
    (
        Encoding::Windows1252,
        &[
            "ansi_x3.4-1968",
            "ascii",
            "cp1252",
            "cp819",
            "csisolatin1",
            "ibm819",
            "iso-8859-1",
            "iso-ir-100",
            "iso8859-1",
            "iso88591",
            "iso_8859-1",
            "iso_8859-1:1987",
            "l1",
            "latin1",
            "us-ascii",
            "windows-1252",
            "x-cp1252",
        ],
    ),
    (Encoding::Utf16Be, &["unicodefffe", "utf-16be"]),
    (
        Encoding::Utf16Le,
        &[
            "csunicode",
            "iso-10646-ucs-2",
            "ucs-2",
            "unicode",
            "unicodefeff",
            "utf-16",
            "utf-16le",
        ],
    ),
];

impl Encoding {
    /// The one with this label.
    #[must_use]
    pub fn of_label(label: &str) -> Option<Encoding> {
        let blank = ['\t', '\n', '\u{c}', '\r', ' '];
        let label = label.trim_matches(blank).to_ascii_lowercase();
        let all = LABELS.iter();
        let mut known = all.filter(|(_, l)| l.contains(&label.as_str()));
        known.next().map(|(e, _)| *e)
    }

    /// Its name, as scripts are told it.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Encoding::Utf8 => "utf-8",
            Encoding::Utf16Le => "utf-16le",
            Encoding::Utf16Be => "utf-16be",
            Encoding::Windows1252 => "windows-1252",
        }
    }

    /// What a byte order mark at the beginning says, and how long that is.
    #[must_use]
    pub fn of_mark(bytes: &[u8]) -> Option<(Encoding, usize)> {
        match bytes {
            [0xEF, 0xBB, 0xBF, ..] => Some((Encoding::Utf8, 3)),
            [0xFF, 0xFE, ..] => Some((Encoding::Utf16Le, 2)),
            [0xFE, 0xFF, ..] => Some((Encoding::Utf16Be, 2)),
            _ => None,
        }
    }

    /// The text of all of `bytes`, without a mark that they begin with; one of those
    /// decides over `self` (Encoding, "decode").
    #[must_use]
    pub fn decode(self, bytes: &[u8]) -> String {
        let (encoding, skip) = Encoding::of_mark(bytes).unwrap_or((self, 0));
        let bytes = bytes.get(skip..).unwrap_or_default();
        Decoder::new(encoding).decode(bytes, true).0
    }
}

/// The text of bytes that can only be UTF-8 (Encoding, "UTF-8 decode").
#[must_use]
pub fn utf8(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    String::from_utf8_lossy(bytes).into_owned()
}

/// Reads text that arrives in pieces.
#[derive(Clone, Debug)]
pub struct Decoder {
    encoding: Encoding,
    /// The beginning of a character whose end has not come.
    left: Vec<u8>,
}

/// How many bytes at the end of `bytes` may be the beginning of a UTF-8 character.
fn unfinished(bytes: &[u8]) -> usize {
    match std::str::from_utf8(bytes) {
        Ok(_) => 0,
        Err(_) => {
            // No beginning is longer than three.
            let tails = (1..=bytes.len().min(3)).rev();
            let mut tails = tails.filter_map(|n| bytes.get(bytes.len() - n..));
            let begun = |t: &&[u8]| {
                std::str::from_utf8(t)
                    .is_err_and(|e| e.valid_up_to() == 0 && e.error_len().is_none())
            };
            tails.find(begun).map_or(0, <[u8]>::len)
        }
    }
}

impl Decoder {
    #[must_use]
    pub fn new(encoding: Encoding) -> Decoder {
        Decoder {
            encoding,
            left: Vec::new(),
        }
    }

    /// The text of the next piece, and whether all of it was text.
    pub fn decode(&mut self, bytes: &[u8], last: bool) -> (String, bool) {
        let mut all = std::mem::take(&mut self.left);
        all.extend_from_slice(bytes);
        let keep = match self.encoding {
            _ if last => 0,
            Encoding::Utf8 => unfinished(&all),
            Encoding::Windows1252 => 0,
            Encoding::Utf16Le | Encoding::Utf16Be => {
                let odd = all.len() % 2;
                let whole = all.len() - odd;
                // Half a pair waits for the other half.
                let high = whole
                    .checked_sub(2)
                    .and_then(|at| all.get(at..whole))
                    .and_then(|pair| self.unit(pair))
                    .is_some_and(|u| (0xD800..0xDC00).contains(&u));
                odd + if high { 2 } else { 0 }
            }
        };
        self.left = all.split_off(all.len() - keep);
        match self.encoding {
            Encoding::Utf8 => match String::from_utf8(all) {
                Ok(text) => (text, true),
                Err(e) => (String::from_utf8_lossy(e.as_bytes()).into_owned(), false),
            },
            Encoding::Windows1252 => {
                let one = |b: &u8| match b {
                    0x80..=0x9F => CP1252.get(usize::from(*b) - 0x80).copied(),
                    _ => Some(char::from(*b)),
                };
                (all.iter().filter_map(one).collect(), true)
            }
            Encoding::Utf16Le | Encoding::Utf16Be => {
                let mut good = true;
                let units: Vec<u16> = all.chunks(2).filter_map(|p| self.unit(p)).collect();
                let mut text: String = char::decode_utf16(units)
                    .map(|c| {
                        c.unwrap_or_else(|_| {
                            good = false;
                            char::REPLACEMENT_CHARACTER
                        })
                    })
                    .collect();
                if all.len() % 2 == 1 {
                    good = false;
                    text.push(char::REPLACEMENT_CHARACTER);
                }
                (text, good)
            }
        }
    }

    fn unit(&self, pair: &[u8]) -> Option<u16> {
        let pair = <[u8; 2]>::try_from(pair).ok()?;
        Some(match self.encoding {
            Encoding::Utf16Be => u16::from_be_bytes(pair),
            _ => u16::from_le_bytes(pair),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_say_which() {
        assert_eq!(Encoding::of_label(" UTF8\n"), Some(Encoding::Utf8));
        assert_eq!(Encoding::of_label("latin1"), Some(Encoding::Windows1252));
        assert_eq!(Encoding::of_label("utf-16"), Some(Encoding::Utf16Le));
        assert_eq!(Encoding::of_label("utf-7"), None);
    }

    #[test]
    fn text_in_pieces_is_the_text_as_one() {
        let text = "a\u{e9}\u{20ac}\u{1f600}z";
        let le: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        for (encoding, bytes) in [
            (Encoding::Utf8, text.as_bytes().to_vec()),
            (Encoding::Utf16Le, le),
        ] {
            let mut d = Decoder::new(encoding);
            let mut out = String::new();
            for b in &bytes {
                let (more, good) = d.decode(&[*b], false);
                assert!(good);
                out.push_str(&more);
            }
            assert_eq!(d.decode(&[], true), (String::new(), true));
            assert_eq!(out, text);
        }
    }

    #[test]
    fn what_is_no_text_is_said_to_be_none() {
        let mut d = Decoder::new(Encoding::Utf8);
        assert_eq!(d.decode(b"a\xFFb", false), ("a\u{fffd}b".to_owned(), false));
        assert_eq!(d.decode(b"\xE2\x82", false), (String::new(), true));
        assert_eq!(d.decode(b"", true), ("\u{fffd}".to_owned(), false));
        assert_eq!(Encoding::Utf16Be.decode(b"\0a\0"), "a\u{fffd}");
    }

    #[test]
    fn a_mark_decides() {
        assert_eq!(
            Encoding::Windows1252.decode(b"\xEF\xBB\xBF\xC3\xA9"),
            "\u{e9}"
        );
        assert_eq!(Encoding::Windows1252.decode(b"\x80\xE9"), "\u{20ac}\u{e9}");
    }
}
