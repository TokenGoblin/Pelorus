//! What a response that is to be saved calls itself (RFC 6266), and what a file may be
//! called: `Content-Disposition`, then the address, made into a name that means the same
//! on Windows and Linux and nothing more than a name on either.
//!
//! The name comes from the site, so it is not trusted: it can name no directory, hide no
//! letters, look like nothing it is not by running right to left, and is never empty.

/// Longest name given to a file, in bytes: what file systems take, less room for a
/// number and for what marks one that is still arriving.
pub const MAX_NAME: usize = 200;
/// Longest ending kept when a name is cut.
const MAX_ENDING: usize = 16;

/// A parsed `Content-Disposition`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Disposition {
    /// To be saved, not shown.
    pub attachment: bool,
    /// What it says the file is called, as it says it.
    pub name: Option<String>,
}

impl Disposition {
    /// Read the header. What is wrong with it is passed over, as other browsers do.
    #[must_use]
    pub fn parse(header: &str) -> Disposition {
        let mut parts = Parts { rest: header };
        let kind = parts.next().map(|(k, _)| k).unwrap_or_default();
        let mut out = Disposition {
            // Anything but `inline` is to be saved (RFC 6266, 4.2); a header that begins
            // with the name says no kind.
            attachment: !matches!(kind.as_str(), "inline" | "" | "filename" | "filename*"),
            name: None,
        };
        let mut extended = None;
        let again = Parts { rest: header };
        for (key, value) in again {
            match key.as_str() {
                "filename*" if extended.is_none() => extended = decode_extended(&value),
                "filename" if out.name.is_none() => out.name = Some(value),
                _ => {}
            }
        }
        if extended.is_some() {
            out.name = extended;
        }
        out.name = out.name.filter(|n| !n.trim().is_empty());
        out
    }
}

/// The `;`-separated parts of a header value: `(lowercase name, value)`.
struct Parts<'a> {
    rest: &'a str,
}

impl Iterator for Parts<'_> {
    type Item = (String, String);

    fn next(&mut self) -> Option<Self::Item> {
        self.rest = self.rest.trim_start_matches([' ', '\t', ';']);
        if self.rest.is_empty() {
            return None;
        }
        let end = self.rest.find(['=', ';']).unwrap_or(self.rest.len());
        let (name, rest) = self.rest.split_at(end);
        let name = name.trim().to_ascii_lowercase();
        let Some(rest) = rest.strip_prefix('=') else {
            self.rest = rest;
            return Some((name, String::new()));
        };
        let rest = rest.trim_start_matches([' ', '\t']);
        let Some(quoted) = rest.strip_prefix('"') else {
            let end = rest.find(';').unwrap_or(rest.len());
            let (value, rest) = rest.split_at(end);
            self.rest = rest;
            return Some((name, value.trim().to_string()));
        };
        let mut value = String::new();
        let mut chars = quoted.char_indices();
        while let Some((i, c)) = chars.next() {
            match c {
                '"' => {
                    self.rest = quoted.get(i + 1..).unwrap_or_default();
                    return Some((name, value));
                }
                // Sites write Windows paths here; only a quote or a backslash is one
                // that stands for itself.
                '\\' => match chars.clone().next() {
                    Some((_, n @ ('"' | '\\'))) => {
                        value.push(n);
                        chars.next();
                    }
                    _ => value.push('\\'),
                },
                c => value.push(c),
            }
        }
        // Never closed.
        self.rest = "";
        Some((name, value))
    }
}

/// `charset'language'percent-encoded` (RFC 8187).
fn decode_extended(value: &str) -> Option<String> {
    let mut parts = value.splitn(3, '\'');
    let charset = parts.next()?.trim();
    let _language = parts.next()?;
    let bytes = percent(parts.next()?)?;
    if charset.eq_ignore_ascii_case("utf-8") {
        String::from_utf8(bytes).ok()
    } else if charset.eq_ignore_ascii_case("iso-8859-1") {
        Some(bytes.into_iter().map(char::from).collect())
    } else {
        None
    }
}

fn percent(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len());
    let mut bytes = s.bytes();
    while let Some(b) = bytes.next() {
        if b != b'%' {
            out.push(b);
            continue;
        }
        let hex = |b: u8| char::from(b).to_digit(16);
        let (hi, lo) = (hex(bytes.next()?)?, hex(bytes.next()?)?);
        out.push(u8::try_from(hi * 16 + lo).ok()?);
    }
    Some(out)
}

/// The name to save a response under: what it calls itself, or the last part of its
/// address; with the ending its type has if the name has none.
#[must_use]
pub fn file_name(disposition: &Disposition, url: &str, content_type: Option<&str>) -> String {
    let from_url = || {
        let path = url.split(['?', '#']).next().unwrap_or_default();
        let after = path.split_once("://").map_or("", |(_, r)| r);
        let path = after.split_once('/').map_or("", |(_, p)| p);
        let last = path.rsplit('/').find(|p| !p.is_empty()).unwrap_or_default();
        percent(last)
            .and_then(|b| String::from_utf8(b).ok())
            .unwrap_or_else(|| last.to_string())
    };
    let named = disposition.name.as_deref().map(safe_name);
    let mut name = named
        .filter(|n| !n.is_empty())
        .or_else(|| Some(safe_name(&from_url())).filter(|n| !n.is_empty()))
        .unwrap_or_else(|| "download".to_string());
    let essence = content_type
        .and_then(|c| c.split(';').next())
        .map(|c| c.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if ending(&name).is_none()
        && let Some(e) = ending_of_type(&essence)
    {
        name.push('.');
        name.push_str(e);
    }
    name
}

/// The part after the last dot, if it looks like one that says what the file is.
fn ending(name: &str) -> Option<&str> {
    let (stem, e) = name.rsplit_once('.')?;
    let ok = !stem.is_empty()
        && (1..=MAX_ENDING).contains(&e.len())
        && e.bytes().all(|b| b.is_ascii_alphanumeric());
    ok.then_some(e)
}

fn ending_of_type(essence: &str) -> Option<&'static str> {
    Some(match essence {
        "application/pdf" => "pdf",
        "application/zip" => "zip",
        "application/gzip" | "application/x-gzip" => "gz",
        "application/json" => "json",
        "application/xml" | "text/xml" => "xml",
        "text/csv" => "csv",
        "text/plain" => "txt",
        "text/html" => "html",
        "text/css" => "css",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        "audio/mpeg" => "mp3",
        "video/mp4" => "mp4",
        _ => return None,
    })
}

/// Names Windows keeps for devices, with any ending.
fn is_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    let numbered = |p: &str| {
        stem.get(..3).is_some_and(|s| s.eq_ignore_ascii_case(p))
            && stem.get(3..).is_some_and(|n| {
                let mut c = n.chars();
                matches!(
                    (c.next(), c.next()),
                    (Some('0'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}'), None)
                )
            })
    };
    ["con", "prn", "aux", "nul", "conin$", "conout$"]
        .iter()
        .any(|d| stem.eq_ignore_ascii_case(d))
        || numbered("com")
        || numbered("lpt")
}

/// `name` as something a file can be called on every system, or nothing if there is
/// nothing left of it.
#[must_use]
pub fn safe_name(name: &str) -> String {
    // A path names its last part. Then every character that is not one to read, or that
    // some system gives a meaning, is taken out or replaced.
    let last = name
        .rsplit(['/', '\\'])
        .find(|p| !p.trim().is_empty())
        .unwrap_or_default();
    let mut out = String::with_capacity(last.len());
    for c in last.chars() {
        let hidden = c.is_control()
            || matches!(u32::from(c),
                0xAD | 0x61C | 0x180E | 0x200B..=0x200F | 0x2028..=0x202E | 0x2060..=0x206F
                | 0xFEFF | 0xFFF9..=0xFFFB | 0xE_0000..=0xE_007F);
        match c {
            _ if hidden => {}
            '<' | '>' | ':' | '"' | '|' | '?' | '*' => out.push('_'),
            c if c.is_whitespace() => out.push(' '),
            c => out.push(c),
        }
    }
    // Hidden on Linux with a dot in front, and Windows drops dots and spaces at the end.
    let mut out = out
        .trim_start_matches(['.', ' '])
        .trim_end_matches(['.', ' '])
        .to_string();
    if out.len() > MAX_NAME {
        let e = ending(&out).map(|e| format!(".{e}")).unwrap_or_default();
        let room = MAX_NAME - e.len();
        let mut cut = room;
        while !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
        let kept = out.trim_end_matches(['.', ' ']).len();
        out.truncate(kept);
        out.push_str(&e);
    }
    if is_device(&out) {
        out.insert(0, '_');
    }
    out
}

/// Files that run when they are opened, or hold ones that do, by their ending. The
/// reader is told before one is kept.
#[must_use]
pub fn can_run(name: &str) -> bool {
    const RUN: &[&str] = &[
        "appimage",
        "application",
        "appref-ms",
        "bat",
        "chm",
        "cmd",
        "com",
        "cpl",
        "deb",
        "desktop",
        "dll",
        "exe",
        "flatpak",
        "flatpakref",
        "gadget",
        "hta",
        "inf",
        "ins",
        "iso",
        "img",
        "jar",
        "js",
        "jse",
        "lnk",
        "msc",
        "msi",
        "msix",
        "msp",
        "mst",
        "ocx",
        "pif",
        "ps1",
        "psm1",
        "py",
        "reg",
        "rpm",
        "run",
        "scf",
        "scr",
        "sct",
        "settingcontent-ms",
        "sh",
        "shb",
        "sys",
        "url",
        "vb",
        "vbe",
        "vbs",
        "vhd",
        "vhdx",
        "vxd",
        "wsc",
        "wsf",
        "wsh",
        "xll",
        "snap",
    ];
    name.rsplit_once('.')
        .is_some_and(|(_, e)| RUN.iter().any(|r| e.eq_ignore_ascii_case(r)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(header: &str) -> Option<String> {
        Disposition::parse(header).name
    }

    #[test]
    fn headers_as_sites_write_them() {
        let d = Disposition::parse("attachment; filename=\"a b.pdf\"");
        assert_eq!((d.attachment, d.name.as_deref()), (true, Some("a b.pdf")));
        assert_eq!(
            name("ATTACHMENT; FileName=plain.txt ; size=3").as_deref(),
            Some("plain.txt")
        );
        assert_eq!(
            name("attachment; filename=\"q\\\"uote;d.txt\"").as_deref(),
            Some("q\"uote;d.txt")
        );
        assert_eq!(
            name("attachment; filename=\"C:\\dir\\f.txt\"").as_deref(),
            Some("C:\\dir\\f.txt")
        );
        // The one that says its characters wins, wherever it stands.
        let both = "attachment; filename*=UTF-8''%e2%82%ac%20rates.txt; filename=\"EURO.txt\"";
        assert_eq!(name(both).as_deref(), Some("\u{20ac} rates.txt"));
        assert_eq!(
            name("attachment; filename*=iso-8859-1'en'%A3.txt").as_deref(),
            Some("\u{a3}.txt")
        );
        // Not one that cannot be read.
        assert_eq!(
            name("attachment; filename*=UTF-8''%ff; filename=b.txt").as_deref(),
            Some("b.txt")
        );
        assert_eq!(name("attachment; filename*=utf-7''x; filename=\"\""), None);
        assert!(!Disposition::parse("inline; filename=a.pdf").attachment);
        assert!(!Disposition::parse("").attachment);
        assert!(!Disposition::parse("filename=a.pdf").attachment);
        assert!(Disposition::parse("form-data; name=x").attachment);
        assert_eq!(name("attachment; filename=\"open").as_deref(), Some("open"));
    }

    #[test]
    fn a_name_is_only_a_name() {
        for (from, to) in [
            ("../../etc/passwd", "passwd"),
            ("..\\..\\Startup\\x.exe", "x.exe"),
            ("/", ""),
            ("..", ""),
            (".bashrc", "bashrc"),
            ("a\u{202e}gpj.exe", "agpj.exe"),
            ("a\u{0}b\nc", "abc"),
            ("a:b*?.txt", "a_b__.txt"),
            ("x.txt. . ", "x.txt"),
            ("CON", "_CON"),
            ("nul.tar.gz", "_nul.tar.gz"),
            ("com1.txt", "_com1.txt"),
            ("LPT\u{b2}", "_LPT\u{b2}"),
            ("com10.txt", "com10.txt"),
            ("console.txt", "console.txt"),
            ("\u{65e5}\u{672c}.pdf", "\u{65e5}\u{672c}.pdf"),
        ] {
            assert_eq!(safe_name(from), to, "{from:?}");
        }
        let long = format!("{}.pdf", "\u{65e5}".repeat(300));
        let cut = safe_name(&long);
        assert!(
            cut.len() <= MAX_NAME && cut.ends_with("\u{65e5}.pdf"),
            "{cut}"
        );
    }

    #[test]
    fn a_file_is_named_by_the_header_or_the_address() {
        let none = Disposition::default();
        let of = |url: &str, ct: Option<&str>| file_name(&none, url, ct);
        assert_eq!(
            of("https://a.example/x/report%20final.pdf?v=2#p", None),
            "report final.pdf"
        );
        assert_eq!(
            of("https://a.example/get/", Some("application/pdf; q=1")),
            "get.pdf"
        );
        assert_eq!(
            of("https://a.example:8080/", Some("application/zip")),
            "download.zip"
        );
        assert_eq!(of("https://a.example/..%2f..%2fx", None), "x");
        assert_eq!(
            of("https://a.example/%2e%2e", Some("text/csv")),
            "download.csv"
        );
        let d = Disposition::parse("attachment; filename=\"/\"");
        assert_eq!(file_name(&d, "https://a.example/b.bin", None), "b.bin");
    }

    #[test]
    fn what_runs_is_told_from_what_does_not() {
        assert!(can_run("Setup.EXE") && can_run("a.pdf.scr") && can_run("x.sh"));
        assert!(!can_run("a.pdf") && !can_run("exe") && !can_run("a.exe.txt"));
    }
}
