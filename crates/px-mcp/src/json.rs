//! JSON (RFC 8259), as much of it as a line of the protocol needs.
//!
//! Written here because it is short and reads what a stranger wrote. How deep it goes is
//! limited, and how long it is by whoever hands it a line.

/// How deep lists and objects may be in one another.
const DEEPEST: usize = 64;

/// A value.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    /// As it was written, so that a number that is only handed back stays what it was.
    Number(String),
    Text(String),
    List(Vec<Value>),
    Map(Vec<(String, Value)>),
}

impl Value {
    /// The whole of `text`, or nothing when that is not one value.
    #[must_use]
    pub fn parse(text: &[u8]) -> Option<Value> {
        let text = std::str::from_utf8(text).ok()?;
        let mut reader = Reader { rest: text };
        let value = reader.value(DEEPEST)?;
        reader.space();
        reader.rest.is_empty().then_some(value)
    }

    /// What an object has by this name; the last one, when there are several.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Value> {
        match self {
            Value::Map(all) => all.iter().rev().find(|(n, _)| n == name).map(|(_, v)| v),
            _ => None,
        }
    }

    #[must_use]
    pub fn text(&self) -> Option<&str> {
        match self {
            Value::Text(t) => Some(t),
            _ => None,
        }
    }

    /// A whole number.
    #[must_use]
    pub fn whole(&self) -> Option<i64> {
        let Value::Number(n) = self else { return None };
        if let Ok(whole) = n.parse() {
            return Some(whole);
        }
        // `3.0` and `3e2` are whole too.
        let n: f64 = n.parse().ok()?;
        let fits = n.trunc() == n && n.abs() < 9e15;
        fits.then(|| format!("{n:.0}").parse().ok()).flatten()
    }

    /// Write it on one line.
    #[must_use]
    pub fn write(&self) -> String {
        let mut out = String::new();
        self.write_to(&mut out);
        out
    }

    fn write_to(&self, out: &mut String) {
        match self {
            Value::Null => out.push_str("null"),
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Number(n) => out.push_str(n),
            Value::Text(t) => quote(t, out),
            Value::List(all) => {
                out.push('[');
                for (i, v) in all.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    v.write_to(out);
                }
                out.push(']');
            }
            Value::Map(all) => {
                out.push('{');
                for (i, (n, v)) in all.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    quote(n, out);
                    out.push(':');
                    v.write_to(out);
                }
                out.push('}');
            }
        }
    }
}

impl From<&str> for Value {
    fn from(t: &str) -> Value {
        Value::Text(t.to_string())
    }
}

impl From<String> for Value {
    fn from(t: String) -> Value {
        Value::Text(t)
    }
}

impl From<bool> for Value {
    fn from(b: bool) -> Value {
        Value::Bool(b)
    }
}

impl From<i64> for Value {
    fn from(n: i64) -> Value {
        Value::Number(n.to_string())
    }
}

/// An object with these in it.
pub fn map<const N: usize>(all: [(&str, Value); N]) -> Value {
    Value::Map(all.map(|(n, v)| (n.to_string(), v)).into())
}

fn quote(t: &str, out: &mut String) {
    out.push('"');
    for c in t.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            // Some readers of lines take the last two for the end of one.
            c if c < ' ' || matches!(c, '\u{7f}' | '\u{85}' | '\u{2028}' | '\u{2029}') => {
                out.push_str(&format!("\\u{:04x}", u32::from(c)));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

struct Reader<'a> {
    rest: &'a str,
}

impl Reader<'_> {
    fn space(&mut self) {
        self.rest = self.rest.trim_start_matches([' ', '\t', '\n', '\r']);
    }

    fn take(&mut self, what: &str) -> Option<()> {
        self.rest = self.rest.strip_prefix(what)?;
        Some(())
    }

    fn next(&mut self) -> Option<char> {
        let c = self.rest.chars().next()?;
        self.rest = self.rest.get(c.len_utf8()..)?;
        Some(c)
    }

    fn value(&mut self, deeper: usize) -> Option<Value> {
        self.space();
        match self.rest.chars().next()? {
            '{' => self.map(deeper.checked_sub(1)?),
            '[' => self.list(deeper.checked_sub(1)?),
            '"' => self.string().map(Value::Text),
            't' => self.take("true").map(|()| Value::Bool(true)),
            'f' => self.take("false").map(|()| Value::Bool(false)),
            'n' => self.take("null").map(|()| Value::Null),
            _ => self.number(),
        }
    }

    fn list(&mut self, deeper: usize) -> Option<Value> {
        self.take("[")?;
        let mut all = Vec::new();
        self.space();
        if self.take("]").is_some() {
            return Some(Value::List(all));
        }
        loop {
            all.push(self.value(deeper)?);
            self.space();
            if self.take("]").is_some() {
                return Some(Value::List(all));
            }
            self.take(",")?;
        }
    }

    fn map(&mut self, deeper: usize) -> Option<Value> {
        self.take("{")?;
        let mut all = Vec::new();
        self.space();
        if self.take("}").is_some() {
            return Some(Value::Map(all));
        }
        loop {
            self.space();
            let name = self.string()?;
            self.space();
            self.take(":")?;
            all.push((name, self.value(deeper)?));
            self.space();
            if self.take("}").is_some() {
                return Some(Value::Map(all));
            }
            self.take(",")?;
        }
    }

    fn string(&mut self) -> Option<String> {
        self.take("\"")?;
        let mut out = String::new();
        loop {
            let plain = self.rest.find(|c| c == '"' || c == '\\' || c < ' ')?;
            let (before, after) = self.rest.split_at_checked(plain)?;
            out.push_str(before);
            self.rest = after;
            match self.next()? {
                '"' => return Some(out),
                '\\' => out.push(self.escape()?),
                _ => return None,
            }
        }
    }

    fn escape(&mut self) -> Option<char> {
        Some(match self.next()? {
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'b' => '\u{8}',
            'f' => '\u{c}',
            c @ ('"' | '\\' | '/') => c,
            'u' => {
                let first = self.unit()?;
                if !(0xD800..0xDC00).contains(&first) {
                    // Half of a pair without the other stands for nothing.
                    return Some(char::from_u32(first).unwrap_or(char::REPLACEMENT_CHARACTER));
                }
                let before = self.rest;
                let second = self.take("\\u").and_then(|()| self.unit());
                match second.filter(|s| (0xDC00..0xE000).contains(s)) {
                    Some(s) => char::from_u32(0x1_0000 + ((first - 0xD800) << 10) + (s - 0xDC00))?,
                    None => {
                        self.rest = before;
                        char::REPLACEMENT_CHARACTER
                    }
                }
            }
            _ => return None,
        })
    }

    fn unit(&mut self) -> Option<u32> {
        let (four, rest) = self.rest.split_at_checked(4)?;
        if !four.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        self.rest = rest;
        u32::from_str_radix(four, 16).ok()
    }

    fn digits(&mut self) -> Option<()> {
        let rest = self.rest.trim_start_matches(|c: char| c.is_ascii_digit());
        let any = rest.len() < self.rest.len();
        self.rest = rest;
        any.then_some(())
    }

    fn number(&mut self) -> Option<Value> {
        let whole = self.rest;
        let _ = self.take("-");
        if self.take("0").is_none() {
            self.digits()?;
        }
        if self.take(".").is_some() {
            self.digits()?;
        }
        if self.take("e").or_else(|| self.take("E")).is_some() {
            let _ = self.take("+").or_else(|| self.take("-"));
            self.digits()?;
        }
        let used = whole.get(..whole.len() - self.rest.len())?;
        Some(Value::Number(used.to_string()))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn what_is_read_is_written_the_same() {
        for same in [
            "null",
            "[true,false,-0.5e+10,12345678901234567890]",
            r#"{"a":[{},[]],"b\"\\\n":"\u0000ä😀"}"#,
        ] {
            assert_eq!(Value::parse(same.as_bytes()).unwrap().write(), same);
        }
        let v = Value::parse(br#" { "a" : "\ud83d\ude00\u00e4\/" , "a" : [ 1 , 2.0 , 3e1 ] } "#);
        let v = v.unwrap();
        let Some(Value::List(all)) = v.get("a") else {
            panic!("{v:?}")
        };
        assert_eq!(
            all.iter().map(Value::whole).collect::<Vec<_>>(),
            [Some(1), Some(2), Some(30)]
        );
        assert_eq!(
            Value::parse(br#""\ud83d\ude00 \ud83dx""#).unwrap().text(),
            Some("😀 \u{fffd}x")
        );
    }

    #[test]
    fn what_is_no_json_is_nothing() {
        for bad in [
            "",
            " ",
            "nul",
            "[1,]",
            "[1",
            "{\"a\"}",
            "{a:1}",
            "01",
            "1.",
            ".5",
            "+1",
            "1e",
            "\"a",
            "\"\n\"",
            "\"\\x\"",
            "\"\\u12g4\"",
            "1 2",
            "[1]]",
            "NaN",
            "\u{feff}1",
        ] {
            assert_eq!(Value::parse(bad.as_bytes()), None, "{bad}");
        }
        assert_eq!(Value::parse(&[b'"', 0xff, b'"']), None);
    }

    #[test]
    fn how_deep_it_goes_is_limited() {
        let of = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
        assert!(Value::parse(of(DEEPEST).as_bytes()).is_some());
        assert!(Value::parse(of(DEEPEST + 1).as_bytes()).is_none());
        assert!(Value::parse("[".repeat(1 << 20).as_bytes()).is_none());
    }

    #[test]
    fn whole_numbers_are_whole() {
        let whole = |t: &str| Value::parse(t.as_bytes()).unwrap().whole();
        assert_eq!(whole("9007199254740993"), Some(9_007_199_254_740_993));
        assert_eq!(whole("-7"), Some(-7));
        assert_eq!(whole("1.5"), None);
        assert_eq!(whole("1e300"), None);
        assert_eq!(whole("\"1\""), None);
    }
}
