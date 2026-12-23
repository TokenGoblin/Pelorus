//! Language tags (BCP 47), and which English is meant by one.

/// The kinds of English there are formats for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum English {
    Us,
    Canada,
    Britain,
    Australia,
}

impl English {
    /// Whose bare `$` or `£` is its own.
    pub fn currency(self) -> Option<&'static str> {
        Some(match self {
            English::Us => "USD",
            English::Canada => "CAD",
            English::Britain => "GBP",
            English::Australia => "AUD",
        })
    }
}

/// A language tag, taken apart.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Tag {
    pub language: String,
    pub script: Option<String>,
    pub region: Option<String>,
    pub variants: Vec<String>,
    /// What is after `-u-`: names and values.
    pub words: Vec<(String, String)>,
    /// Other extensions, as they were written.
    pub rest: Vec<String>,
}

fn all(s: &str, f: impl Fn(&char) -> bool) -> bool {
    s.chars().all(|c| f(&c))
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    let first = c.next().map(|c| c.to_ascii_uppercase());
    let rest = c.as_str().to_ascii_lowercase();
    first.into_iter().chain(rest.chars()).collect()
}

impl Tag {
    /// `None` when it is no tag (UTS 35, `unicode_locale_id`).
    pub fn read(text: &str) -> Option<Tag> {
        let mut parts = text.split('-').peekable();
        let first = parts.next()?.to_ascii_lowercase();
        let alphabetic = all(&first, char::is_ascii_alphabetic);
        if !alphabetic || !matches!(first.len(), 2 | 3 | 5..=8) {
            return None;
        }
        // Old names of a few.
        let language = match first.as_str() {
            "iw" => "he",
            "in" => "id",
            "ji" => "yi",
            "mo" => "ro",
            other => other,
        };
        let mut tag = Tag {
            language: language.to_owned(),
            ..Tag::default()
        };
        if let Some(s) = parts.next_if(|p| p.len() == 4 && all(p, char::is_ascii_alphabetic)) {
            tag.script = Some(capital(s));
        }
        let region = |p: &&str| {
            p.len() == 2 && all(p, char::is_ascii_alphabetic)
                || p.len() == 3 && all(p, char::is_ascii_digit)
        };
        if let Some(r) = parts.next_if(region) {
            tag.region = Some(r.to_ascii_uppercase());
        }
        let variant = |p: &&str| {
            all(p, char::is_ascii_alphanumeric)
                && (matches!(p.len(), 5..=8)
                    || p.len() == 4 && p.starts_with(|c: char| c.is_ascii_digit()))
        };
        while let Some(v) = parts.next_if(variant) {
            let v = v.to_ascii_lowercase();
            if tag.variants.contains(&v) {
                return None;
            }
            tag.variants.push(v);
        }
        tag.variants.sort();
        let mut seen = Vec::new();
        while let Some(kind) = parts.next() {
            let kind = kind.to_ascii_lowercase();
            if kind.len() != 1 || !all(&kind, char::is_ascii_alphanumeric) || seen.contains(&kind) {
                return None;
            }
            let mut words = Vec::new();
            let private = kind == "x";
            let fits = |p: &&str| {
                let least = if private { 1 } else { 2 };
                (least..=8).contains(&p.len()) && all(p, char::is_ascii_alphanumeric)
            };
            while let Some(w) = parts.next_if(fits) {
                words.push(w.to_ascii_lowercase());
            }
            if words.is_empty() {
                return None;
            }
            if kind == "u" {
                tag.take_words(&words);
            } else {
                tag.rest.push(format!("{kind}-{}", words.join("-")));
            }
            seen.push(kind);
        }
        tag.rest.sort();
        Some(tag)
    }

    fn take_words(&mut self, words: &[String]) {
        let mut name: Option<String> = None;
        let mut value: Vec<&str> = Vec::new();
        let mut put = |name: Option<String>, value: &[&str]| {
            if let Some(n) = name
                && !self.words.iter().any(|w| w.0 == n)
            {
                let v = value.join("-");
                self.words
                    .push((n, if v == "true" { String::new() } else { v }));
            }
        };
        for w in words {
            if w.len() == 2 {
                put(name.take(), &value);
                name = Some(w.clone());
                value.clear();
            } else {
                value.push(w);
            }
        }
        put(name, &value);
        self.words.sort();
    }

    /// The value of one of the words after `-u-`.
    pub fn word(&self, name: &str) -> Option<&str> {
        let found = self.words.iter().find(|w| w.0 == name);
        found.map(|w| w.1.as_str())
    }

    pub fn set_word(&mut self, name: &str, value: String) {
        self.words.retain(|w| w.0 != name);
        self.words.push((name.to_owned(), value));
        self.words.sort();
    }

    /// Without what is after its variants.
    pub fn base(&self) -> String {
        let mut out = self.language.clone();
        let more = self.script.iter().chain(&self.region).chain(&self.variants);
        for part in more {
            out.push('-');
            out.push_str(part);
        }
        out
    }

    pub fn text(&self) -> String {
        let mut out = self.base();
        let before = |r: &&String| r.as_str() < "u";
        for r in self.rest.iter().filter(before) {
            out.push('-');
            out.push_str(r);
        }
        if !self.words.is_empty() {
            out.push_str("-u");
            for (n, v) in &self.words {
                out.push('-');
                out.push_str(n);
                if !v.is_empty() {
                    out.push('-');
                    out.push_str(v);
                }
            }
        }
        for r in self.rest.iter().filter(|r| !before(r)) {
            out.push('-');
            out.push_str(r);
        }
        out
    }

    /// The English it asks for, if it asks for English.
    pub fn english(&self) -> Option<English> {
        if self.language != "en" {
            return None;
        }
        Some(match self.region.as_deref() {
            None | Some("US") => English::Us,
            Some("CA") => English::Canada,
            Some("AU" | "NZ") => English::Australia,
            // The day comes first nearly everywhere else.
            Some(
                "GB" | "IE" | "ZA" | "IN" | "SG" | "HK" | "150" | "001" | "DE" | "FR" | "NL" | "BE"
                | "SE" | "DK" | "FI" | "AT" | "CH" | "MT" | "CY" | "KE" | "NG" | "PK" | "MY",
            ) => English::Britain,
            Some(_) => English::Us,
        })
    }

    /// The script and region most likely meant by a language (UTS 35, "Likely subtags"),
    /// for those a shop has pages in.
    pub fn likely(&self) -> Tag {
        const LIKELY: &[(&str, &str, &str)] = &[
            ("ar", "Arab", "EG"),
            ("bg", "Cyrl", "BG"),
            ("cs", "Latn", "CZ"),
            ("da", "Latn", "DK"),
            ("de", "Latn", "DE"),
            ("el", "Grek", "GR"),
            ("en", "Latn", "US"),
            ("es", "Latn", "ES"),
            ("fi", "Latn", "FI"),
            ("fr", "Latn", "FR"),
            ("he", "Hebr", "IL"),
            ("hi", "Deva", "IN"),
            ("hu", "Latn", "HU"),
            ("id", "Latn", "ID"),
            ("it", "Latn", "IT"),
            ("ja", "Jpan", "JP"),
            ("ko", "Kore", "KR"),
            ("nl", "Latn", "NL"),
            ("no", "Latn", "NO"),
            ("pl", "Latn", "PL"),
            ("pt", "Latn", "BR"),
            ("ro", "Latn", "RO"),
            ("ru", "Cyrl", "RU"),
            ("sv", "Latn", "SE"),
            ("th", "Thai", "TH"),
            ("tr", "Latn", "TR"),
            ("uk", "Cyrl", "UA"),
            ("vi", "Latn", "VN"),
            ("zh", "Hans", "CN"),
        ];
        let mut out = self.clone();
        let own = LIKELY.iter().find(|l| l.0 == self.language);
        if let Some((_, script, region)) = own {
            let (script, region) = match (*script, self.region.as_deref(), self.script.as_deref()) {
                ("Hans", Some("TW" | "HK" | "MO"), _) => ("Hant", *region),
                ("Hans", _, Some("Hant")) => ("Hant", "TW"),
                (s, _, _) => (s, *region),
            };
            out.script.get_or_insert_with(|| script.to_owned());
            out.region.get_or_insert_with(|| region.to_owned());
        }
        out
    }

    /// The shortest that is likely to mean the same.
    pub fn least(&self) -> Tag {
        let full = self.likely();
        let mut tries = Vec::new();
        for (script, region) in [(false, false), (false, true), (true, false)] {
            let mut t = full.clone();
            if !script {
                t.script = None;
            }
            if !region {
                t.region = None;
            }
            tries.push(t);
        }
        let same = |t: &Tag| t.likely() == full;
        tries.into_iter().find(same).unwrap_or(full)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn a_tag_is_read_and_written_in_order() {
        for (text, says) in [
            ("EN-us", "en-US"),
            ("zh-hant-tw", "zh-Hant-TW"),
            ("de-1996", "de-1996"),
            ("en-u-nu-latn-ca-gregory", "en-u-ca-gregory-nu-latn"),
            ("en-x-Own", "en-x-own"),
            ("en-t-de-u-hc-h12", "en-t-de-u-hc-h12"),
            ("en-u-kn-true", "en-u-kn"),
            ("iw", "he"),
            ("es-419", "es-419"),
        ] {
            assert_eq!(Tag::read(text).unwrap().text(), says, "{text}");
        }
        for bad in [
            "", "e", "en_US", "en-", "en-a", "en-u", "1a", "en-us-us", "root-x",
        ] {
            assert_eq!(Tag::read(bad), None, "{bad}");
        }
    }

    #[test]
    fn what_is_left_out_is_likely() {
        let tag = |t: &str| Tag::read(t).unwrap();
        assert_eq!(tag("en").likely().text(), "en-Latn-US");
        assert_eq!(tag("zh-TW").likely().text(), "zh-Hant-TW");
        assert_eq!(tag("en-Latn-US").least().text(), "en");
        assert_eq!(tag("en-Latn-GB").least().text(), "en-GB");
        assert_eq!(tag("xx").likely().text(), "xx");
    }
}
