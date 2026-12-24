//! JSON text straight into values: no program is made of it, and nothing recurses.

use boa_string::{JsStr, JsStrVariant};
use rustc_hash::FxHashMap;
use thin_vec::ThinVec;

use super::JsonNode;
use crate::builtins::Array;
use crate::object::JsObject;
use crate::property::PropertyKey;
use crate::{Context, JsNativeError, JsResult, JsString, JsValue};

/// A unit of either way a string is held.
trait Unit: Copy + Eq + std::hash::Hash {
    fn code(self) -> u16;
    fn string(text: &[Self]) -> JsString;
}

impl Unit for u8 {
    #[inline]
    fn code(self) -> u16 {
        u16::from(self)
    }
    fn string(text: &[Self]) -> JsString {
        JsString::from(JsStr::latin1(text))
    }
}

impl Unit for u16 {
    #[inline]
    fn code(self) -> u16 {
        self
    }
    fn string(text: &[Self]) -> JsString {
        narrow(text)
    }
}

/// A string of these units, in half the room where each of them fits in a byte.
fn narrow(text: &[u16]) -> JsString {
    let bytes: Option<Vec<u8>> = text.iter().map(|u| u8::try_from(*u).ok()).collect();
    match bytes {
        Some(b) => JsString::from(JsStr::latin1(&b)),
        None => JsString::from(JsStr::utf16(text)),
    }
}

/// Something whose end is still to come.
enum Open {
    Array(ThinVec<JsValue>, Vec<JsonNode>),
    Object(JsObject, PropertyKey, Vec<(String, JsonNode)>),
}

struct Reader<'a, U> {
    text: &'a [U],
    at: usize,
    /// Names of properties, which come again and again.
    names: FxHashMap<&'a [U], PropertyKey>,
}

/// The value that `text` stands for, and how each part of it is written where that is
/// asked for.
pub(super) fn read(
    text: &JsString,
    noted: bool,
    context: &mut Context,
) -> JsResult<(JsValue, Option<JsonNode>)> {
    match text.as_str().variant() {
        JsStrVariant::Latin1(t) => Reader::new(t).whole(noted, context),
        JsStrVariant::Utf16(t) => Reader::new(t).whole(noted, context),
    }
}

impl<'a, U: Unit> Reader<'a, U> {
    fn new(text: &'a [U]) -> Self {
        Self {
            text,
            at: 0,
            names: FxHashMap::default(),
        }
    }

    #[inline]
    fn peek(&self) -> Option<u16> {
        self.text.get(self.at).map(|u| u.code())
    }

    /// What comes after any white space.
    #[inline]
    fn next_token(&mut self) -> Option<u16> {
        loop {
            match self.peek() {
                Some(0x20 | 0x09 | 0x0a | 0x0d) => self.at += 1,
                other => return other,
            }
        }
    }

    fn wrong<T>(&self) -> JsResult<T> {
        let said = match self.text.get(self.at) {
            None => "Unexpected end of JSON input".to_owned(),
            Some(u) => {
                let c = char::from_u32(u32::from(u.code())).unwrap_or('\u{fffd}');
                format!(
                    "Unexpected token {c:?} at position {} is not valid JSON",
                    self.at
                )
            }
        };
        Err(JsNativeError::syntax().with_message(said).into())
    }

    fn whole(
        mut self,
        noted: bool,
        context: &mut Context,
    ) -> JsResult<(JsValue, Option<JsonNode>)> {
        let mut open: Vec<Open> = Vec::new();
        'value: loop {
            // A value is to come.
            let from = {
                let first = self.next_token();
                if first.is_none() {
                    return self.wrong();
                }
                self.at
            };
            let mut value = match self.peek() {
                Some(0x7b) => {
                    self.at += 1;
                    let object = JsObject::with_object_proto(context.intrinsics());
                    if self.next_token() != Some(0x7d) {
                        let name = self.name()?;
                        open.push(Open::Object(object, name, Vec::new()));
                        continue 'value;
                    }
                    self.at += 1;
                    object.into()
                }
                Some(0x5b) => {
                    self.at += 1;
                    if self.next_token() != Some(0x5d) {
                        open.push(Open::Array(ThinVec::new(), Vec::new()));
                        continue 'value;
                    }
                    self.at += 1;
                    Array::create_array_from_list([], context).into()
                }
                Some(0x22) => self.string()?.into(),
                Some(0x74) => self.word("true", true.into())?,
                Some(0x66) => self.word("false", false.into())?,
                Some(0x6e) => self.word("null", JsValue::null())?,
                _ => self.number()?,
            };
            let mut node = noted.then(|| {
                if let Some(object) = value.as_object() {
                    return if object.is_array() {
                        JsonNode::Array(Vec::new())
                    } else {
                        JsonNode::Object(Vec::new())
                    };
                }
                let units: Vec<u16> = self.text[from..self.at].iter().map(|u| u.code()).collect();
                JsonNode::Primitive(String::from_utf16_lossy(&units))
            });
            // It is there. What it is in may be at its end with it.
            loop {
                let after = self.next_token();
                match open.last_mut() {
                    None => {
                        if after.is_some() {
                            return self.wrong();
                        }
                        return Ok((value, node));
                    }
                    Some(Open::Array(all, nodes)) => {
                        all.push(value);
                        nodes.extend(node.take());
                        match after {
                            Some(0x2c) => {
                                self.at += 1;
                                continue 'value;
                            }
                            Some(0x5d) => self.at += 1,
                            _ => return self.wrong(),
                        }
                    }
                    Some(Open::Object(object, name, nodes)) => {
                        if let Some(node) = node.take() {
                            let name = match &*name {
                                PropertyKey::String(s) => s.to_std_string_escaped(),
                                other => other.to_string(),
                            };
                            nodes.push((name, node));
                        }
                        object
                            .borrow_mut()
                            .properties_mut()
                            .put_plain(name, value);
                        match after {
                            Some(0x2c) => {
                                self.at += 1;
                                *name = self.name()?;
                                continue 'value;
                            }
                            Some(0x7d) => self.at += 1,
                            _ => return self.wrong(),
                        }
                    }
                }
                let (done, nodes) = match open.pop() {
                    Some(Open::Array(all, nodes)) => (
                        Array::create_array_from_list(all, context).into(),
                        JsonNode::Array(nodes),
                    ),
                    Some(Open::Object(object, _, nodes)) => (object.into(), JsonNode::Object(nodes)),
                    None => return self.wrong(),
                };
                value = done;
                node = noted.then_some(nodes);
            }
        }
    }

    /// The name of a property, and the colon after it.
    fn name(&mut self) -> JsResult<PropertyKey> {
        if self.next_token() != Some(0x22) {
            return self.wrong();
        }
        let from = self.at + 1;
        let text = self.string_or_plain()?;
        if self.next_token() != Some(0x3a) {
            return self.wrong();
        }
        self.at += 1;
        Ok(match text {
            Text::Plain(to) => {
                let units = &self.text[from..to];
                let make = || PropertyKey::from(U::string(units));
                self.names.entry(units).or_insert_with(make).clone()
            }
            Text::Made(s) => PropertyKey::from(s),
        })
    }

    fn string(&mut self) -> JsResult<JsString> {
        let from = self.at + 1;
        Ok(match self.string_or_plain()? {
            Text::Plain(to) => U::string(&self.text[from..to]),
            Text::Made(s) => s,
        })
    }

    /// Read on past the string that begins here.
    fn string_or_plain(&mut self) -> JsResult<Text> {
        self.at += 1;
        let from = self.at;
        loop {
            match self.peek() {
                Some(0x22) => {
                    self.at += 1;
                    return Ok(Text::Plain(self.at - 1));
                }
                Some(0x5c) => break,
                None | Some(0..=0x1f) => return self.wrong(),
                Some(_) => self.at += 1,
            }
        }
        let mut out: Vec<u16> = self.text[from..self.at].iter().map(|u| u.code()).collect();
        loop {
            match self.peek() {
                Some(0x22) => {
                    self.at += 1;
                    return Ok(Text::Made(narrow(&out)));
                }
                Some(0x5c) => {
                    self.at += 1;
                    let c = match self.peek() {
                        Some(c @ (0x22 | 0x5c | 0x2f)) => c,
                        Some(0x62) => 0x08,
                        Some(0x66) => 0x0c,
                        Some(0x6e) => 0x0a,
                        Some(0x72) => 0x0d,
                        Some(0x74) => 0x09,
                        Some(0x75) => {
                            let mut c = 0;
                            for _ in 0..4 {
                                self.at += 1;
                                let digit = self
                                    .peek()
                                    .and_then(|u| char::from_u32(u32::from(u)))
                                    .and_then(|c| c.to_digit(16));
                                match digit {
                                    Some(d) => c = c << 4 | d as u16,
                                    None => return self.wrong(),
                                }
                            }
                            c
                        }
                        _ => return self.wrong(),
                    };
                    out.push(c);
                    self.at += 1;
                }
                None | Some(0..=0x1f) => return self.wrong(),
                Some(c) => {
                    out.push(c);
                    self.at += 1;
                }
            }
        }
    }

    fn word(&mut self, word: &str, value: JsValue) -> JsResult<JsValue> {
        for c in word.bytes() {
            if self.peek() != Some(u16::from(c)) {
                return self.wrong();
            }
            self.at += 1;
        }
        Ok(value)
    }

    fn digits(&mut self) -> JsResult<()> {
        if !matches!(self.peek(), Some(0x30..=0x39)) {
            return self.wrong();
        }
        while matches!(self.peek(), Some(0x30..=0x39)) {
            self.at += 1;
        }
        Ok(())
    }

    fn number(&mut self) -> JsResult<JsValue> {
        let from = self.at;
        let minus = self.peek() == Some(0x2d);
        if minus {
            self.at += 1;
        }
        let first = self.at;
        if self.peek() == Some(0x30) {
            self.at += 1;
        } else {
            self.digits()?;
        }
        let whole = !matches!(self.peek(), Some(0x2e | 0x65 | 0x45));
        if whole && self.at - first <= 9 {
            let n = self.text[first..self.at]
                .iter()
                .fold(0_i32, |n, u| n * 10 + i32::from(u.code()) - 0x30);
            // There is a zero below nothing, and it is no integer.
            return Ok(match (minus, n) {
                (true, 0) => JsValue::new(-0.0),
                (true, n) => JsValue::new(-n),
                (false, n) => JsValue::new(n),
            });
        }
        if self.peek() == Some(0x2e) {
            self.at += 1;
            self.digits()?;
        }
        if matches!(self.peek(), Some(0x65 | 0x45)) {
            self.at += 1;
            if matches!(self.peek(), Some(0x2b | 0x2d)) {
                self.at += 1;
            }
            self.digits()?;
        }
        let text: String = self.text[from..self.at]
            .iter()
            .filter_map(|u| char::from_u32(u32::from(u.code())))
            .collect();
        match text.parse::<f64>() {
            Ok(n) => Ok(JsValue::new(n)),
            Err(_) => self.wrong(),
        }
    }
}

/// A string that was read.
enum Text {
    /// As it is written, up to here.
    Plain(usize),
    Made(JsString),
}
