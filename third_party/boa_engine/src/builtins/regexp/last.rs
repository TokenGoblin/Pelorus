//! What was found last: `RegExp.$1` and its like. No specification has them yet, every engine
//! does, and what is written for pages reads them: a function that writes dates the way a
//! format says is copied from page to page and does so.
//!
//! More information:
//!  - [Proposal](https://github.com/tc39/proposal-regexp-legacy-features)

use boa_macros::js_str;
use regress::Match;

use super::RegExp;
use crate::builtins::BuiltInBuilder;
use crate::builtins::builder::BuiltInConstructorWithPrototype;
use crate::property::Attribute;
use crate::realm::Realm;
use crate::{Context, JsResult, JsString, JsValue, js_string};

type At = Option<(usize, usize)>;

/// The last match, by where it and the first nine groups are.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Places {
    groups: [At; 10],
    last_group: At,
}

impl Places {
    pub(super) fn of(found: &Match) -> Self {
        let at = |i| found.group(i).map(|r| (r.start, r.end));
        Self {
            groups: std::array::from_fn(at),
            last_group: match found.captures.len() {
                0 => None,
                last => at(last),
            },
        }
    }
}

/// The last match and the text that it is in.
#[derive(Debug, Clone, Default)]
pub(crate) struct LastMatch {
    text: JsString,
    places: Places,
}

impl RegExp {
    /// This was found, by whatever looks for it.
    pub(super) fn remember(text: &JsString, places: Places, context: &mut Context) {
        let last = context.last_match();
        last.text = text.clone();
        last.places = places;
    }

    fn part(at: At, context: &mut Context) -> JsResult<JsValue> {
        let last = context.last_match();
        Ok(at
            .map_or_else(|| js_string!(), |(start, end)| last.text.get_expect(start..end))
            .into())
    }

    fn group<const N: usize>(_: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
        Self::part(context.last_match().places.groups[N], context)
    }

    fn last_paren(_: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
        Self::part(context.last_match().places.last_group, context)
    }

    fn input(_: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
        Ok(context.last_match().text.clone().into())
    }

    fn left_context(_: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
        let before = context.last_match().places.groups[0].map(|(start, _)| (0, start));
        Self::part(before, context)
    }

    fn right_context(_: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
        let last = context.last_match();
        let after = last.places.groups[0].map(|(_, end)| (end, last.text.len()));
        Self::part(after, context)
    }

    /// Writing one of them does nothing, and does not throw.
    fn stays(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
        Ok(JsValue::undefined())
    }

    /// Puts them on `RegExp`.
    pub(super) fn with_last_match<'a>(
        realm: &Realm,
        mut regexp: BuiltInConstructorWithPrototype<'a>,
    ) -> BuiltInConstructorWithPrototype<'a> {
        type Get = fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>;
        let all: [(JsString, Get); 19] = [
            (js_string!("$1"), Self::group::<1>),
            (js_string!("$2"), Self::group::<2>),
            (js_string!("$3"), Self::group::<3>),
            (js_string!("$4"), Self::group::<4>),
            (js_string!("$5"), Self::group::<5>),
            (js_string!("$6"), Self::group::<6>),
            (js_string!("$7"), Self::group::<7>),
            (js_string!("$8"), Self::group::<8>),
            (js_string!("$9"), Self::group::<9>),
            (js_string!("input"), Self::input),
            (js_string!("$_"), Self::input),
            (js_string!("lastMatch"), Self::group::<0>),
            (js_string!("$&"), Self::group::<0>),
            (js_string!("lastParen"), Self::last_paren),
            (js_string!("$+"), Self::last_paren),
            (js_string!("leftContext"), Self::left_context),
            (js_string!("$`"), Self::left_context),
            (js_string!("rightContext"), Self::right_context),
            (js_string!("$'"), Self::right_context),
        ];
        for (name, get) in all {
            let get = BuiltInBuilder::callable(realm, get)
                .name(js_string!(js_str!("get "), &name))
                .build();
            let set = BuiltInBuilder::callable(realm, Self::stays)
                .name(js_string!(js_str!("set "), &name))
                .length(1)
                .build();
            regexp = regexp.static_accessor(name, Some(get), Some(set), Attribute::CONFIGURABLE);
        }
        regexp
    }
}
