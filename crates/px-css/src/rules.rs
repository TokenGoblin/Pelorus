//! The rules of a stylesheet as text, for the objects script has of them (CSSOM).
//!
//! Script changes a sheet by changing texts, and the engine reads the sheet they come to.
//! So there is one reader of CSS, and no second copy of what it read to keep in step.

use cssparser::ToCss as _;
use px_dom::rule::{Rule, RuleKind};
use style::context::QuirksMode;
use style::media_queries::MediaList;
use style::parser::ParserContext;
use style::shared_lock::{SharedRwLock, SharedRwLockReadGuard, ToCssWithGuard};
use style::stylesheets::{CssRule, CssRuleType, CssRules, Origin, StylesheetInDocument};
use style_traits::{ParsingMode, ToCss as _};

/// The rules in a text, whose addresses are relative to `url`. What cannot be read is left
/// out, and no import is followed.
#[must_use]
pub fn rules_of(css: &str, url: &str) -> Vec<Rule> {
    crate::engine::enable_the_css_this_engine_claims_to_support();
    let lock = SharedRwLock::new();
    let sheet = crate::import::parse(css, url, "", Origin::Author, &lock, &|_| {
        // For its media. There is nothing in it.
        Some(String::new())
    });
    let guard = lock.read();
    let rules = sheet.contents(&guard).rules.read_with(&guard);
    let mut rules = read(rules, &guard);
    names_as_written(&mut rules);
    rules
}

/// With the names of the properties that stylo lacks as the page has them.
fn names_as_written(rules: &mut [Rule]) {
    // As deep as stylo lets rules nest, which is bounded.
    for r in rules {
        for text in [&mut r.head, &mut r.style, &mut r.text] {
            *text = crate::lacking::written(std::mem::take(text));
        }
        names_as_written(&mut r.rules);
    }
}

fn read(rules: &CssRules, guard: &SharedRwLockReadGuard<'_>) -> Vec<Rule> {
    rules.0.iter().map(|r| read_one(r, guard)).collect()
}

fn read_one(rule: &CssRule, guard: &SharedRwLockReadGuard<'_>) -> Rule {
    let mut out = Rule {
        kind: RuleKind::Other,
        head: String::new(),
        style: String::new(),
        rules: Vec::new(),
        text: String::new(),
    };
    // Writing to a string does not fail.
    match rule {
        CssRule::Style(r) => {
            let r = r.read_with(guard);
            out.kind = RuleKind::Style;
            out.head = r.selectors.to_css_string();
            let _ = r.block.read_with(guard).to_css(&mut out.style);
            if let Some(inner) = &r.rules {
                out.rules = read(inner.read_with(guard), guard);
            }
        }
        CssRule::NestedDeclarations(r) => {
            out.kind = RuleKind::Nested;
            let block = &r.read_with(guard).block;
            let _ = block.read_with(guard).to_css(&mut out.style);
        }
        CssRule::Media(r) => {
            out.kind = RuleKind::Media;
            out.head = r.media_queries.read_with(guard).to_css_string();
            out.rules = read(r.rules.read_with(guard), guard);
        }
        CssRule::Supports(r) => {
            out.kind = RuleKind::Supports;
            out.head = r.condition.to_css_string();
            out.rules = read(r.rules.read_with(guard), guard);
        }
        CssRule::Container(r) => {
            out.kind = RuleKind::Container;
            out.head = r.conditions.to_css_string();
            out.rules = read(r.rules.read_with(guard), guard);
        }
        CssRule::LayerBlock(r) => {
            out.kind = RuleKind::Layer;
            out.head = r
                .name
                .as_ref()
                .map(|n| n.to_css_string())
                .unwrap_or_default();
            out.rules = read(r.rules.read_with(guard), guard);
        }
        CssRule::StartingStyle(r) => {
            out.kind = RuleKind::StartingStyle;
            out.rules = read(r.rules.read_with(guard), guard);
        }
        CssRule::Keyframes(r) => {
            let r = r.read_with(guard);
            out.kind = RuleKind::Keyframes;
            out.head = r.name.to_css_string();
            let one = |k: &style::servo_arc::Arc<style::shared_lock::Locked<_>>| {
                let k: &style::stylesheets::keyframes_rule::Keyframe = k.read_with(guard);
                let mut style = String::new();
                let _ = k.block.read_with(guard).to_css(&mut style);
                Rule {
                    kind: RuleKind::Keyframe,
                    head: k.selector.to_css_string(),
                    style,
                    rules: Vec::new(),
                    text: String::new(),
                }
            };
            out.rules = r.keyframes.iter().map(one).collect();
        }
        CssRule::Import(r) => {
            let r = r.read_with(guard);
            out.kind = RuleKind::Import;
            out.text = rule.to_css_string(guard);
            // As it is written there, which is not what it comes to.
            let written = out.text.split_once("url(\"").map(|(_, u)| u);
            let written = written.and_then(|u| u.split_once("\")"));
            out.head = written.map(|(u, _)| u.to_owned()).unwrap_or_default();
            let queries = r.stylesheet.media(guard);
            out.style = queries.map(|m| m.to_css_string()).unwrap_or_default();
        }
        CssRule::Namespace(r) => {
            out.kind = RuleKind::Namespace;
            out.head = r.prefix.as_ref().map(|p| p.to_string()).unwrap_or_default();
            out.style = r.url.to_string();
            out.text = rule.to_css_string(guard);
        }
        _ => {
            out.text = rule.to_css_string(guard);
            out.kind = match rule {
                CssRule::FontFace(_) => RuleKind::FontFace,
                CssRule::Page(_) => RuleKind::Page,
                CssRule::CounterStyle(_) => RuleKind::CounterStyle,
                _ => RuleKind::Other,
            };
            let inside = out.text.split_once('{').map(|(_, i)| i);
            let inside = inside.and_then(|i| i.rsplit_once('}'));
            out.style = inside.map(|(i, _)| i.trim().to_owned()).unwrap_or_default();
        }
    }
    out
}

/// The media queries in a list, as they are written out: one that cannot be read is
/// `not all`.
#[must_use]
pub fn media_of(text: &str) -> Vec<String> {
    let url = crate::script::nowhere();
    let mut context = ParserContext::new(
        Origin::Author,
        &url,
        Some(CssRuleType::Media),
        ParsingMode::DEFAULT,
        QuirksMode::NoQuirks,
        Default::default(),
        None,
        None,
        Default::default(),
    );
    let mut input = cssparser::ParserInput::new(text);
    let list = MediaList::parse(&mut context, &mut cssparser::Parser::new(&mut input));
    // One that does not end would take what comes after it in the sheet along.
    let is_whole = |q: &String| q.matches('(').count() == q.matches(')').count();
    let all = list.media_queries.iter();
    all.map(style_traits::ToCss::to_css_string)
        .map(|q| Some(q).filter(is_whole).unwrap_or("not all".to_owned()))
        .collect()
}

/// The declarations of an `@font-face` or another rule of descriptors, name and value.
#[must_use]
pub fn descriptors(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some((name, after)) = rest.split_once(':') {
        let (mut quoted, mut deep, mut end) = (None, 0u32, after.len());
        for (i, c) in after.char_indices() {
            match (c, quoted) {
                (_, Some(q)) if c == q => quoted = None,
                (_, Some(_)) => {}
                ('"' | '\'', None) => quoted = Some(c),
                ('(', None) => deep += 1,
                (')', None) => deep = deep.saturating_sub(1),
                (';', None) if deep == 0 => {
                    end = i;
                    break;
                }
                _ => {}
            }
        }
        let value = after.get(..end).unwrap_or(after);
        out.push((name.trim().to_owned(), value.trim().to_owned()));
        rest = after.get(end + 1..).unwrap_or("");
    }
    out
}
