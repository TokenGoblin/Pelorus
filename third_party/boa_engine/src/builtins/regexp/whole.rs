//! Every match in a text at once, for the methods that want them all. The specification has
//! those call `exec` again and again and read what it returned. Where `exec` is its own and
//! nobody can see any of that, looking through the text once finds the same.

use std::borrow::Cow;

use boa_string::{JsStr, JsStrVariant};
use regress::Match;
use thin_vec::ThinVec;

use super::RegExp;
use super::last::Places;
use crate::builtins::iterable::{getter_of, is_native};
use crate::builtins::string;
use crate::object::JsObject;
use crate::property::PropertyKey;
use crate::{Context, JsResult, JsString, JsSymbol, JsValue, js_string};

/// A text, ready to be looked through.
enum Text<'a> {
    Ascii(&'a str),
    /// Units that stand for themselves.
    Units(Cow<'a, [u16]>),
    /// Units that may stand for something in pairs.
    Pairs(&'a [u16]),
}

impl RegExp {
    /// This pattern, if what the methods of the specification do with it runs no program: its
    /// `exec` is the one of the specification, and `flags`, which was read, are those it was
    /// made with. One that is held to where it last was is left to them.
    pub(super) fn plain(object: &JsObject, flags: &JsString, context: &mut Context) -> JsResult<Option<Self>> {
        let Some(own) = object.downcast_ref::<Self>().map(|r| r.clone()) else {
            return Ok(None);
        };
        if own.original_flags != *flags || flags.contains(b'y') || flags.contains(b'd') {
            return Ok(None);
        }
        let name: PropertyKey = js_string!("exec").into();
        let prototype = context.intrinsics().constructors().regexp().prototype();
        let usual = object.prototype().is_some_and(|p| JsObject::equals(&p, &prototype));
        // `split` asks for the second of these when it makes a pattern of this one.
        let asked = [&name, &JsSymbol::r#match().into()];
        let seen = |name: &&PropertyKey| {
            object.borrow().shape().lookup(name).is_some() || getter_of(&prototype, name).is_some()
        };
        if !usual || asked.iter().any(seen) {
            return Ok(None);
        }
        let exec = prototype.get(name, context)?;
        Ok(is_native(&exec, Self::exec, context).then_some(own))
    }

    /// Whether the `lastIndex` of an object is a number, which nothing runs for.
    pub(super) fn has_plain_index(object: &JsObject, context: &mut Context) -> JsResult<bool> {
        Ok(object.get(js_string!("lastIndex"), context)?.is_number())
    }

    /// Calls `f` with each match from the start of `text` on, until it says that it has
    /// enough. The last of them is what `RegExp.$1` is about.
    fn each(&self, text: &JsString, context: &mut Context, mut f: impl FnMut(Match) -> bool) {
        let whole = text;
        let pairs = self.original_flags.contains(b'u') || self.original_flags.contains(b'v');
        let text = match whole.as_str().variant() {
            JsStrVariant::Latin1(letters) => match std::str::from_utf8(letters) {
                Ok(text) if letters.is_ascii() => Text::Ascii(text),
                _ => Text::Units(letters.iter().map(|b| u16::from(*b)).collect()),
            },
            JsStrVariant::Utf16(units) if pairs => Text::Pairs(units),
            JsStrVariant::Utf16(units) => Text::Units(Cow::Borrowed(units)),
        };
        let mut last = None;
        let mut f = |m: Match| {
            last = Some(Places::of(&m));
            f(m)
        };
        // `any` stops at the first that is enough.
        let _ = match &text {
            Text::Ascii(t) => self.matcher.find_from(t, 0).any(&mut f),
            Text::Units(t) => self.matcher.find_from_ucs2(t, 0).any(&mut f),
            Text::Pairs(t) => self.matcher.find_from_utf16(t, 0).any(&mut f),
        };
        if let Some(last) = last {
            Self::remember(whole, last, context);
        }
    }

    /// The matches in `text`: all of them, or the first. `None` when the pattern has names,
    /// which make objects.
    fn found(&self, text: &JsString, all: bool, context: &mut Context) -> Option<Vec<Match>> {
        let mut out = Vec::new();
        self.each(text, context, |m| {
            out.push(m);
            !all
        });
        let named = out.first().is_some_and(|m| m.named_groups().next().is_some());
        (!named).then_some(out)
    }

    /// What every match in `text` says.
    pub(super) fn all_in(&self, text: &JsString, context: &mut Context) -> ThinVec<JsValue> {
        let mut out = ThinVec::new();
        self.each(text, context, |m| {
            out.push(text.get_expect(m.range()).into());
            false
        });
        out
    }

    /// `text` with `with` in the place of all matches, or of the first.
    pub(super) fn replaced(
        &self,
        text: &JsString,
        all: bool,
        with: With<'_>,
        context: &mut Context,
    ) -> JsResult<Option<JsString>> {
        let Some(found) = self.found(text, all, context) else {
            return Ok(None);
        };
        if found.is_empty() {
            return Ok(Some(text.clone()));
        }
        let mut out = Built::default();
        let mut from = 0;
        let whole = text.as_str();
        for m in found {
            let part = |r: std::ops::Range<usize>| JsValue::from(text.get_expect(r));
            out.push(whole.get_expect(from..m.start()));
            from = m.end();
            match with {
                With::Text(with, true) => out.push(with.as_str()),
                With::Text(with, false) => {
                    let captures: Vec<_> = m
                        .groups()
                        .skip(1)
                        .map(|g| g.map_or_else(JsValue::undefined, part))
                        .collect();
                    let says = string::get_substitution(
                        &text.get_expect(m.range()),
                        text,
                        m.start(),
                        &captures,
                        &JsValue::undefined(),
                        with,
                        context,
                    )?;
                    out.push(says.as_str());
                }
                With::Function(f) => {
                    let mut args: Vec<_> = m
                        .groups()
                        .map(|g| g.map_or_else(JsValue::undefined, part))
                        .collect();
                    args.push(m.start().into());
                    args.push(text.clone().into());
                    let says = f.call(&JsValue::undefined(), &args, context)?;
                    out.push(says.to_string(context)?.as_str());
                }
            }
        }
        out.push(whole.get_expect(from..));
        Ok(Some(out.done()))
    }

    /// The parts of `text` between matches, up to `most` of them, with what each match
    /// captured in between. `text` is not empty.
    pub(super) fn parts(&self, text: &JsString, most: u32, context: &mut Context) -> ThinVec<JsValue> {
        let (size, most) = (text.len(), most as usize);
        let mut out = ThinVec::new();
        let mut from = 0;
        self.each(text, context, |m| {
            // One that is empty parts nothing where a part begins, or at the end.
            if m.start() >= size {
                return true;
            }
            if m.end() == from {
                return false;
            }
            out.push(text.get_expect(from..m.start()).into());
            from = m.end();
            for g in m.groups().skip(1) {
                if out.len() == most {
                    break;
                }
                out.push(g.map_or_else(JsValue::undefined, |g| text.get_expect(g).into()));
            }
            out.len() == most
        });
        if out.len() < most {
            out.push(text.get_expect(from..).into());
        }
        out
    }

    /// Whether there is a match in a text of nothing.
    pub(super) fn is_in_nothing(&self) -> bool {
        self.matcher.find("").is_some()
    }
}

/// What is put in the place of a match.
#[derive(Clone, Copy)]
pub(super) enum With<'a> {
    /// A text, and whether it is taken as it is.
    Text(&'a JsString, bool),
    Function(&'a JsObject),
}

/// A text that is put together, a byte to a unit as long as every part has that.
#[derive(Default)]
struct Built {
    bytes: Vec<u8>,
    units: Option<Vec<u16>>,
}

impl Built {
    fn push(&mut self, part: JsStr<'_>) {
        match (part.variant(), &mut self.units) {
            (JsStrVariant::Latin1(p), None) => self.bytes.extend_from_slice(p),
            (JsStrVariant::Latin1(p), Some(units)) => units.extend(p.iter().map(|b| u16::from(*b))),
            (JsStrVariant::Utf16(p), Some(units)) => units.extend_from_slice(p),
            (JsStrVariant::Utf16(p), None) => {
                let mut units: Vec<u16> = self.bytes.iter().map(|b| u16::from(*b)).collect();
                units.extend_from_slice(p);
                self.units = Some(units);
            }
        }
    }

    fn done(self) -> JsString {
        match self.units {
            None => JsString::from(JsStr::latin1(&self.bytes)),
            Some(units) => JsString::from(JsStr::utf16(&units)),
        }
    }
}
