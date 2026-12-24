//! Stylesheets and their rules as script has them (CSSOM).
//!
//! A rule is a few texts: what stands before its braces, its declarations, the rules in it.
//! Script changes those, and whoever draws the page is told what the rule at the top of the
//! sheet comes to now ([`Edit`]). A sheet that is only looked at is drawn from its own text.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use boa_engine::native_function::NativeFunction;
use boa_engine::object::builtins::{JsArray, JsPromise};
use boa_engine::object::{JsObject, ObjectInitializer};
use boa_engine::property::PropertyKey;
use boa_engine::{Context, JsNativeError, JsResult, JsValue, js_string};
use px_dom::NodeId;
use px_dom::rule::{Rule, RuleKind};

use super::host::{self, CSSRule, CSSRuleList, CSSStyleDeclaration, CSSStyleSheet, MediaList, rt};
use super::node::length;
use super::things::Thing;
use super::{H, Key, Page, R, boa, dom, from_key, key, on};

/// Which sheet it is: that of an element, or one that script made.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SheetOf {
    Element(NodeId),
    Made(u32),
}

/// The sheet of a `<style>` or a `<link>`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SheetText {
    pub css: String,
    /// What its addresses are relative to.
    pub base: String,
    /// Where it is, if it is not in the page.
    pub address: Option<String>,
    /// Whether script may read it.
    pub open: bool,
}

/// What script did to a sheet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edit {
    /// It is this text now, whose addresses are relative to `base`.
    Text {
        css: String,
        base: String,
    },
    /// These are its rules now.
    Rules(Vec<String>),
    Insert(usize, String),
    Remove(usize),
    Replace(usize, String),
    Media(String),
    Disabled(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum In {
    Sheet(u32),
    Rule(u32),
}

/// An object of script's that is a sheet or part of one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Part {
    Sheet(u32),
    Rule(u32),
    /// `cssRules`.
    Rules(In),
    Media(In),
    /// The declarations of a rule.
    Style(u32),
    /// `styleSheets` of the document or the shadow tree with this root.
    All(NodeId),
}

impl Part {
    pub fn named(&self, say: &mut dyn FnMut(NodeId)) {
        if let Part::All(n) = self {
            say(*n);
        }
    }
}

struct Sheet {
    of: SheetOf,
    text: SheetText,
    media: String,
    disabled: bool,
    /// Its rules, once somebody asked.
    rules: Option<Vec<u32>>,
    /// Whoever draws it has been given its rules.
    told: bool,
}

struct Kept {
    kind: RuleKind,
    head: String,
    style: String,
    text: String,
    rules: Vec<u32>,
    /// What it is in, until it is taken out.
    within: Option<In>,
}

#[derive(Default)]
struct Adopted {
    sheets: Vec<u32>,
    /// The array script has, and the object around it that watches it.
    array: Option<(u64, u64)>,
}

#[derive(Default)]
pub(crate) struct Sheets {
    next: u32,
    sheets: HashMap<u32, Sheet>,
    of_elements: HashMap<NodeId, u32>,
    rules: HashMap<u32, Kept>,
    pub(super) handles: HashMap<Part, Key>,
    adopted: HashMap<NodeId, Adopted>,
}

impl Sheets {
    /// These elements and trees are not there any more. Their sheets stay for whoever has them.
    pub fn forget_nodes(&mut self, gone: &dyn Fn(&NodeId) -> bool) {
        self.of_elements.retain(|n, _| !gone(n));
        self.adopted.retain(|n, _| !gone(n));
    }

    pub fn number(&mut self) -> u32 {
        self.next = self.next.wrapping_add(1);
        self.next
    }

    /// Keep a rule and those in it.
    fn keep(&mut self, rule: Rule, within: In) -> u32 {
        let id = self.number();
        let inner = rule.rules.into_iter();
        let rules = inner.map(|r| self.keep(r, In::Rule(id))).collect();
        let kept = Kept {
            kind: rule.kind,
            head: rule.head,
            style: rule.style,
            text: rule.text,
            rules,
            within: Some(within),
        };
        self.rules.insert(id, kept);
        id
    }

    /// The text of a rule as it is.
    fn write(&self, id: u32) -> String {
        let Some(r) = self.rules.get(&id) else {
            return String::new();
        };
        let inner: Vec<String> = r.rules.iter().map(|r| self.write(*r)).collect();
        let text = r.kind.write(&r.head, &r.style, &inner);
        text.unwrap_or_else(|| r.text.clone())
    }

    /// Whether a rule or anything it is in is of this sort.
    fn is_under(&self, mut at: In, kind: RuleKind) -> bool {
        while let In::Rule(id) = at {
            let Some(r) = self.rules.get(&id) else { break };
            if r.kind == kind {
                return true;
            }
            let Some(up) = r.within else { break };
            at = up;
        }
        false
    }

    fn sheet_of(&self, mut at: In) -> Option<u32> {
        loop {
            match at {
                In::Sheet(id) => return Some(id),
                In::Rule(id) => at = self.rules.get(&id)?.within?,
            }
        }
    }

    /// Forget a rule that was taken out, unless script has it or something in it.
    fn drop_rule(&mut self, id: u32) {
        let Some(r) = self.rules.get(&id) else { return };
        let inner = r.rules.clone();
        for r in &inner {
            self.drop_rule(*r);
        }
        let of = In::Rule(id);
        let parts = [
            Part::Rule(id),
            Part::Style(id),
            Part::Rules(of),
            Part::Media(of),
        ];
        let is_held = parts.iter().any(|p| self.handles.contains_key(p))
            || inner.iter().any(|r| self.rules.contains_key(r));
        if !is_held {
            self.rules.remove(&id);
        }
    }

    /// The arrays script has of what was adopted.
    pub(super) fn held(&self, held: &mut dyn FnMut(u64)) {
        for (array, around) in self.adopted.values().filter_map(|a| a.array) {
            held(array);
            held(around);
        }
    }
}

impl Page {
    fn handle_of_part<T>(&mut self, part: Part) -> H<T> {
        if let Some(k) = self.sheets.handles.get(&part) {
            return from_key(*k);
        }
        let k = self.things.add(Thing::Css(part));
        self.sheets.handles.insert(part, k);
        from_key(k)
    }

    fn sheet_part<T>(&self, this: H<T>) -> R<Part> {
        match self.things.get(key(this)) {
            Some(Thing::Css(part)) => Ok(*part),
            _ => Err(rt::HostError::Stale),
        }
    }

    /// The interface of a part of a sheet.
    pub(super) fn interface_of_part(&self, part: Part) -> Option<&'static str> {
        Some(match part {
            Part::Sheet(_) => "CSSStyleSheet",
            Part::Rules(_) => "CSSRuleList",
            Part::Media(_) => "MediaList",
            Part::Style(_) => "CSSStyleDeclaration",
            Part::All(_) => "StyleSheetList",
            Part::Rule(id) => match self.sheets.rules.get(&id)?.kind {
                RuleKind::Style => "CSSStyleRule",
                RuleKind::Import => "CSSImportRule",
                RuleKind::Namespace => "CSSNamespaceRule",
                RuleKind::Media => "CSSMediaRule",
                RuleKind::Supports => "CSSSupportsRule",
                RuleKind::Container => "CSSContainerRule",
                RuleKind::Layer => "CSSLayerBlockRule",
                RuleKind::StartingStyle => "CSSStartingStyleRule",
                RuleKind::FontFace => "CSSFontFaceRule",
                RuleKind::Keyframes => "CSSKeyframesRule",
                RuleKind::Keyframe => "CSSKeyframeRule",
                RuleKind::Nested => "CSSNestedDeclarations",
                RuleKind::Page | RuleKind::CounterStyle | RuleKind::Other => "CSSRule",
            },
        })
    }

    /// Script has let go of its object for a part.
    pub(super) fn let_go_of_part(&mut self, part: Part) {
        self.sheets.handles.remove(&part);
    }

    /// The sheet of a `<style>` or a `<link>`, if it has one now.
    pub(super) fn sheet_of_element<T>(&mut self, this: H<T>) -> R<Option<H<CSSStyleSheet>>> {
        let id = self.node(this)?;
        Ok(self
            .sheet_at(id)
            .map(|s| self.handle_of_part(Part::Sheet(s))))
    }

    fn sheet_at(&mut self, id: NodeId) -> Option<u32> {
        let text = if self.is_shown(id) {
            self.outside.sheet(id)
        } else {
            None
        };
        let had = self.sheets.of_elements.get(&id).copied();
        let Some(text) = text else {
            self.sheets.of_elements.remove(&id);
            return None;
        };
        if let Some(had) = had
            && self.sheets.sheets.get(&had).is_some_and(|s| s.text == text)
        {
            return Some(had);
        }
        let number = self.sheets.number();
        let sheet = Sheet {
            of: SheetOf::Element(id),
            text,
            media: self.attribute_of(id, "media").unwrap_or_default(),
            disabled: false,
            rules: None,
            told: false,
        };
        self.sheets.sheets.insert(number, sheet);
        self.sheets.of_elements.insert(id, number);
        Some(number)
    }

    fn sheet<T>(&self, this: H<T>) -> R<u32> {
        match self.sheet_part(this)? {
            Part::Sheet(id) if self.sheets.sheets.contains_key(&id) => Ok(id),
            _ => Err(rt::HostError::Stale),
        }
    }

    fn with_sheet<A>(&mut self, id: u32, f: impl FnOnce(&mut Sheet) -> A) -> R<A> {
        let sheet = self.sheets.sheets.get_mut(&id);
        sheet.map(f).ok_or(rt::HostError::Stale)
    }

    /// Tell whoever draws the page, if it is a sheet that is there.
    fn say(&mut self, id: u32, edit: Edit) {
        let Some(sheet) = self.sheets.sheets.get(&id) else {
            return;
        };
        let of = sheet.of;
        let is_now = match of {
            SheetOf::Element(e) => self.sheets.of_elements.get(&e) == Some(&id),
            SheetOf::Made(_) => true,
        };
        if is_now {
            self.outside.edit_sheet(of, edit);
            self.version = self.version.wrapping_add(1);
        }
    }

    /// The rules of a sheet or a rule.
    fn rules_in(&mut self, at: In) -> R<Vec<u32>> {
        match at {
            In::Rule(id) => {
                let rule = self.sheets.rules.get(&id);
                rule.map(|r| r.rules.clone()).ok_or(rt::HostError::Stale)
            }
            In::Sheet(id) => {
                self.read_sheet(id)?;
                self.with_sheet(id, |s| s.rules.clone().unwrap_or_default())
            }
        }
    }

    /// See to it that the rules of a sheet are known.
    fn read_sheet(&mut self, id: u32) -> R<()> {
        let (known, open) = self.with_sheet(id, |s| (s.rules.is_some(), s.text.open))?;
        if !open {
            return dom("SecurityError", "the stylesheet is another site's");
        }
        if known {
            return Ok(());
        }
        let (css, base, made) = self.with_sheet(id, |s| {
            let made = matches!(s.of, SheetOf::Made(_));
            (s.text.css.clone(), s.text.base.clone(), made)
        })?;
        let mut rules = self.outside.rules(&css, &base);
        rules.retain(|r| !made || r.kind != RuleKind::Import);
        let rules = rules.into_iter();
        let rules = rules.map(|r| self.sheets.keep(r, In::Sheet(id))).collect();
        self.with_sheet(id, |s| s.rules = Some(rules))
    }

    /// A rule is another than it was: say so of the one at the top that it is in.
    fn rule_changed(&mut self, id: u32) {
        let mut top = id;
        let sheet = loop {
            match self.sheets.rules.get(&top).and_then(|r| r.within) {
                Some(In::Rule(up)) => top = up,
                Some(In::Sheet(sheet)) => break sheet,
                None => return,
            }
        };
        let rules = self
            .sheets
            .sheets
            .get(&sheet)
            .and_then(|s| s.rules.as_ref());
        if let Some(at) = rules.and_then(|r| r.iter().position(|r| *r == top)) {
            let text = self.sheets.write(top);
            self.rules_changed(sheet, Edit::Replace(at, text));
        }
    }

    /// The rules of a sheet are others: say how, or say them all if none was said yet.
    fn rules_changed(&mut self, id: u32, how: Edit) {
        let Some(sheet) = self.sheets.sheets.get_mut(&id) else {
            return;
        };
        if std::mem::replace(&mut sheet.told, true) {
            return self.say(id, how);
        }
        let rules = sheet.rules.clone().unwrap_or_default();
        let all = rules.iter().map(|r| self.sheets.write(*r)).collect();
        self.say(id, Edit::Rules(all));
    }

    /// The one rule in a text, as it would be read here.
    fn read_rule(&mut self, text: &str, at: In) -> R<Rule> {
        let sheet = self.sheets.sheet_of(at);
        let sheet = sheet.and_then(|s| self.sheets.sheets.get(&s));
        let base = sheet.map(|s| s.text.base.clone()).unwrap_or_default();
        let made = sheet.is_some_and(|s| matches!(s.of, SheetOf::Made(_)));
        let nested = self.sheets.is_under(at, RuleKind::Style);
        let mut all = if nested {
            let mut around = self.outside.rules(&format!("a {{ {text} }}"), &base);
            match around.pop() {
                Some(r) if around.is_empty() && r.style.is_empty() => r.rules,
                _ => Vec::new(),
            }
        } else {
            self.outside.rules(text, &base)
        };
        let rule = all.pop().filter(|_| all.is_empty());
        let Some(rule) = rule.filter(|r| r.kind != RuleKind::Import || !made) else {
            return dom("SyntaxError", "this is not one rule");
        };
        Ok(rule)
    }

    fn insert_in(&mut self, at: In, text: &str, index: u32) -> R<u32> {
        let mut rules = self.rules_in(at)?;
        let rule = self.read_rule(text, at)?;
        let to = usize::try_from(index).unwrap_or(usize::MAX);
        if to > rules.len() {
            return dom("IndexSizeError", "there are not so many rules");
        }
        // Imports come first, then namespaces, then everything else.
        let order = |k: RuleKind| match k {
            RuleKind::Import => 0,
            RuleKind::Namespace => 1,
            _ => 2,
        };
        let new = order(rule.kind);
        let kind_of = |r: Option<&u32>| Some(self.sheets.rules.get(r?)?.kind);
        let before = to.checked_sub(1).and_then(|i| kind_of(rules.get(i)));
        let after = kind_of(rules.get(to));
        // A layer may be named before an import.
        let bad = before.is_some_and(|k| order(k) > new && k != RuleKind::Other)
            || after.is_some_and(|k| order(k) < new && rule.kind != RuleKind::Other)
            || (new < 2 && matches!(at, In::Rule(_)));
        if bad {
            return dom("HierarchyRequestError", "the rule cannot be there");
        }
        let id = self.sheets.keep(rule, at);
        rules.insert(to, id);
        self.put_rules(at, rules);
        match at {
            In::Sheet(sheet) => {
                let text = self.sheets.write(id);
                self.rules_changed(sheet, Edit::Insert(to, text));
            }
            In::Rule(rule) => self.rule_changed(rule),
        }
        Ok(index)
    }

    fn put_rules(&mut self, at: In, rules: Vec<u32>) {
        match at {
            In::Sheet(id) => {
                if let Some(s) = self.sheets.sheets.get_mut(&id) {
                    s.rules = Some(rules);
                }
            }
            In::Rule(id) => {
                if let Some(r) = self.sheets.rules.get_mut(&id) {
                    r.rules = rules;
                }
            }
        }
    }

    fn delete_in(&mut self, at: In, index: u32) -> R<()> {
        let mut rules = self.rules_in(at)?;
        let from = usize::try_from(index).unwrap_or(usize::MAX);
        if from >= rules.len() {
            return dom("IndexSizeError", "there are not so many rules");
        }
        let gone = rules.remove(from);
        self.put_rules(at, rules);
        if let Some(r) = self.sheets.rules.get_mut(&gone) {
            r.within = None;
        }
        self.sheets.drop_rule(gone);
        match at {
            In::Sheet(sheet) => self.rules_changed(sheet, Edit::Remove(from)),
            In::Rule(rule) => self.rule_changed(rule),
        }
        Ok(())
    }

    /// Have another text in a sheet that script made.
    fn replace_text(&mut self, id: u32, text: String) -> R<()> {
        let of = self.with_sheet(id, |s| s.of)?;
        if !matches!(of, SheetOf::Made(_)) {
            return dom(
                "NotAllowedError",
                "only a sheet that script made can be replaced",
            );
        }
        let had = self.with_sheet(id, |s| {
            s.text.css.clone_from(&text);
            s.told = false;
            s.rules.take()
        })?;
        for r in had.unwrap_or_default() {
            if let Some(r) = self.sheets.rules.get_mut(&r) {
                r.within = None;
            }
            self.sheets.drop_rule(r);
        }
        let base = self.with_sheet(id, |s| s.text.base.clone())?;
        self.say(id, Edit::Text { css: text, base });
        Ok(())
    }

    fn rule<T>(&self, this: H<T>) -> R<(u32, &Kept)> {
        let Part::Rule(id) = self.sheet_part(this)? else {
            return Err(rt::HostError::Stale);
        };
        let rule = self.sheets.rules.get(&id).ok_or(rt::HostError::Stale)?;
        Ok((id, rule))
    }

    fn rule_handle<T>(&mut self, id: u32) -> H<T> {
        self.handle_of_part(Part::Rule(id))
    }

    fn change_rule(&mut self, id: u32, f: impl FnOnce(&mut Kept)) {
        if let Some(r) = self.sheets.rules.get_mut(&id) {
            f(r);
            self.rule_changed(id);
        }
    }

    /// The declarations of a rule, for its `style`.
    pub(super) fn rule_style(&self, id: u32) -> (String, bool) {
        let rule = self.sheets.rules.get(&id);
        rule.map_or_else(Default::default, |r| {
            let plain = matches!(
                r.kind,
                RuleKind::Style | RuleKind::Keyframe | RuleKind::Nested
            );
            (r.style.clone(), plain)
        })
    }

    pub(super) fn put_rule_style(&mut self, id: u32, text: &str) {
        if self.rule_style(id).1 {
            self.change_rule(id, |r| r.style = text.to_owned());
        }
    }

    fn style_part<T>(&mut self, this: H<T>) -> R<H<CSSStyleDeclaration>> {
        let id = self.rule(this)?.0;
        Ok(self.handle_of_part(Part::Style(id)))
    }

    fn list_part<T>(&mut self, this: H<T>) -> R<H<CSSRuleList>> {
        let id = self.rule(this)?.0;
        Ok(self.handle_of_part(Part::Rules(In::Rule(id))))
    }

    fn media_part<T>(&mut self, this: H<T>) -> R<H<MediaList>> {
        let id = self.rule(this)?.0;
        Ok(self.handle_of_part(Part::Media(In::Rule(id))))
    }

    fn media_in<T>(&mut self, this: H<T>) -> R<(In, Vec<String>)> {
        let Part::Media(at) = self.sheet_part(this)? else {
            return Err(rt::HostError::Stale);
        };
        let text = match at {
            In::Sheet(id) => self.with_sheet(id, |s| s.media.clone())?,
            In::Rule(id) => {
                let r = self.sheets.rules.get(&id).ok_or(rt::HostError::Stale)?;
                match r.kind {
                    RuleKind::Import => r.style.clone(),
                    _ => r.head.clone(),
                }
            }
        };
        Ok((at, self.outside.media_queries(&text)))
    }

    fn put_media(&mut self, at: In, all: &[String]) -> R<()> {
        let text = all.join(", ");
        match at {
            In::Sheet(id) => {
                self.with_sheet(id, |s| s.media.clone_from(&text))?;
                self.say(id, Edit::Media(text));
            }
            In::Rule(id) => {
                let kind = self.sheets.rules.get(&id).map(|r| r.kind);
                if kind == Some(RuleKind::Media) {
                    self.change_rule(id, |r| r.head = text);
                }
            }
        }
        Ok(())
    }

    fn list_in<T>(&self, this: H<T>) -> R<In> {
        match self.sheet_part(this)? {
            Part::Rules(at) => Ok(at),
            _ => Err(rt::HostError::Stale),
        }
    }

    pub(super) fn sheets_in(&mut self, root: NodeId) -> H<host::StyleSheetList> {
        self.handle_of_part(Part::All(root))
    }

    fn elements_with_sheets(&mut self, this: H<host::StyleSheetList>) -> R<Vec<NodeId>> {
        match self.sheet_part(this)? {
            Part::All(root) => Ok(self.outside.sheets_in(root)),
            _ => Err(rt::HostError::Stale),
        }
    }
}

impl host::HTMLLinkElementHost for Page {
    fn sheet(&mut self, this: H<host::HTMLLinkElement>) -> R<Option<H<CSSStyleSheet>>> {
        self.sheet_of_element(this)
    }

    super::html::cross_origin!(host::HTMLLinkElement);
    super::html::said!(
        host::HTMLLinkElement,
        r#as,
        set_as,
        "as",
        DESTINATIONS,
        "",
        ""
    );
    super::html::referrer_policy!(host::HTMLLinkElement);
    super::html::fetch_priority!(host::HTMLLinkElement);
}

/// What a link can be asked for as.
const DESTINATIONS: &[&str] = &[
    "fetch",
    "audio",
    "audioworklet",
    "document",
    "embed",
    "font",
    "frame",
    "iframe",
    "image",
    "json",
    "manifest",
    "object",
    "paintworklet",
    "report",
    "script",
    "serviceworker",
    "sharedworker",
    "style",
    "track",
    "video",
    "webidentity",
    "worker",
    "xslt",
];

impl host::HTMLStyleElementHost for Page {
    fn disabled(&mut self, this: H<host::HTMLStyleElement>) -> R<bool> {
        match self.sheet_of_element(this)? {
            Some(s) => host::StyleSheetHost::disabled(self, s.upcast()),
            None => Ok(false),
        }
    }

    fn set_disabled(&mut self, this: H<host::HTMLStyleElement>, value: bool) -> R<()> {
        match self.sheet_of_element(this)? {
            Some(s) => host::StyleSheetHost::set_disabled(self, s.upcast(), value),
            None => Ok(()),
        }
    }

    fn sheet(&mut self, this: H<host::HTMLStyleElement>) -> R<Option<H<CSSStyleSheet>>> {
        self.sheet_of_element(this)
    }
}

impl host::ProcessingInstructionHost for Page {
    // Only XML has any that name a sheet.
    fn sheet(&mut self, _: H<host::ProcessingInstruction>) -> R<Option<H<CSSStyleSheet>>> {
        Ok(None)
    }

    fn target(&mut self, this: H<host::ProcessingInstruction>) -> R<String> {
        self.target_of_instruction(this)
    }
}

impl host::StyleSheetHost for Page {
    fn r#type(&mut self, _: H<host::StyleSheet>) -> R<String> {
        Ok("text/css".to_owned())
    }

    fn href(&mut self, this: H<host::StyleSheet>) -> R<Option<String>> {
        let id = self.sheet(this)?;
        self.with_sheet(id, |s| s.text.address.clone())
    }

    fn owner_node(&mut self, this: H<host::StyleSheet>) -> R<Option<H<host::Element>>> {
        let id = self.sheet(this)?;
        let of = self.with_sheet(id, |s| s.of)?;
        Ok(match of {
            SheetOf::Element(e) if self.sheet_at(e) == Some(id) => Some(on(e)),
            _ => None,
        })
    }

    fn parent_style_sheet(&mut self, _: H<host::StyleSheet>) -> R<Option<H<CSSStyleSheet>>> {
        Ok(None)
    }

    fn title(&mut self, this: H<host::StyleSheet>) -> R<Option<String>> {
        let id = self.sheet(this)?;
        let of = self.with_sheet(id, |s| s.of)?;
        Ok(match of {
            SheetOf::Element(e) => self.attribute_of(e, "title").filter(|t| !t.is_empty()),
            SheetOf::Made(_) => None,
        })
    }

    fn media(&mut self, this: H<host::StyleSheet>) -> R<H<MediaList>> {
        let id = self.sheet(this)?;
        Ok(self.handle_of_part(Part::Media(In::Sheet(id))))
    }

    fn disabled(&mut self, this: H<host::StyleSheet>) -> R<bool> {
        let id = self.sheet(this)?;
        self.with_sheet(id, |s| s.disabled)
    }

    fn set_disabled(&mut self, this: H<host::StyleSheet>, value: bool) -> R<()> {
        let id = self.sheet(this)?;
        if self.with_sheet(id, |s| std::mem::replace(&mut s.disabled, value))? != value {
            self.say(id, Edit::Disabled(value));
        }
        Ok(())
    }
}

impl host::CSSStyleSheetHost for Page {
    fn construct(&mut self, options: host::CSSStyleSheetInit) -> R<H<CSSStyleSheet>> {
        let own = self.base().map(String::from).unwrap_or_default();
        let base = match options.base_url {
            Some(said) => match self.base().and_then(|b| b.join(&said).ok()) {
                Some(url) => url.into(),
                None => return dom("NotAllowedError", "the base address cannot be read"),
            },
            None => own,
        };
        let media = match options.media {
            host::MediaListOrDomString::MediaList(m) => self.media_in(m)?.1,
            host::MediaListOrDomString::DomString(text) => self.outside.media_queries(&text),
        };
        let id = self.sheets.number();
        let sheet = Sheet {
            of: SheetOf::Made(id),
            text: SheetText {
                base,
                open: true,
                ..SheetText::default()
            },
            media: media.join(", "),
            disabled: options.disabled,
            rules: None,
            told: false,
        };
        let media = sheet.media.clone();
        self.sheets.sheets.insert(id, sheet);
        if !media.is_empty() {
            self.say(id, Edit::Media(media));
        }
        if options.disabled {
            self.say(id, Edit::Disabled(true));
        }
        Ok(self.handle_of_part(Part::Sheet(id)))
    }

    fn owner_rule(&mut self, _: H<CSSStyleSheet>) -> R<Option<H<CSSRule>>> {
        Ok(None)
    }

    fn css_rules(&mut self, this: H<CSSStyleSheet>) -> R<H<CSSRuleList>> {
        let id = self.sheet(this)?;
        self.read_sheet(id)?;
        Ok(self.handle_of_part(Part::Rules(In::Sheet(id))))
    }

    fn rules(&mut self, this: H<CSSStyleSheet>) -> R<H<CSSRuleList>> {
        self.css_rules(this)
    }

    fn insert_rule(&mut self, this: H<CSSStyleSheet>, rule: String, index: u32) -> R<u32> {
        let id = self.sheet(this)?;
        self.insert_in(In::Sheet(id), &rule, index)
    }

    fn delete_rule(&mut self, this: H<CSSStyleSheet>, index: u32) -> R<()> {
        let id = self.sheet(this)?;
        self.delete_in(In::Sheet(id), index)
    }

    fn replace_sync(&mut self, this: H<CSSStyleSheet>, text: String) -> R<()> {
        let id = self.sheet(this)?;
        self.replace_text(id, text)
    }

    fn add_rule(
        &mut self,
        this: H<CSSStyleSheet>,
        selector: String,
        style: String,
        index: Option<u32>,
    ) -> R<i32> {
        let id = self.sheet(this)?;
        let last = length(self.rules_in(In::Sheet(id))?.len());
        let rule = format!("{selector} {{ {style} }}");
        self.insert_in(In::Sheet(id), &rule, index.unwrap_or(last))?;
        Ok(-1)
    }

    fn remove_rule(&mut self, this: H<CSSStyleSheet>, index: u32) -> R<()> {
        self.delete_rule(this, index)
    }
}

impl host::StyleSheetListHost for Page {
    fn length(&mut self, this: H<host::StyleSheetList>) -> R<u32> {
        Ok(length(self.elements_with_sheets(this)?.len()))
    }

    fn item(&mut self, this: H<host::StyleSheetList>, index: u32) -> R<Option<H<CSSStyleSheet>>> {
        let all = self.elements_with_sheets(this)?;
        let at = usize::try_from(index)
            .ok()
            .and_then(|i| all.get(i).copied());
        let sheet = at.and_then(|n| self.sheet_at(n));
        Ok(sheet.map(|s| self.handle_of_part(Part::Sheet(s))))
    }
}

impl host::MediaListHost for Page {
    fn media_text(&mut self, this: H<MediaList>) -> R<String> {
        Ok(self.media_in(this)?.1.join(", "))
    }

    fn set_media_text(&mut self, this: H<MediaList>, value: String) -> R<()> {
        let at = self.media_in(this)?.0;
        let all = self.outside.media_queries(&value);
        self.put_media(at, &all)
    }

    fn length(&mut self, this: H<MediaList>) -> R<u32> {
        Ok(length(self.media_in(this)?.1.len()))
    }

    fn item(&mut self, this: H<MediaList>, index: u32) -> R<Option<String>> {
        let all = self.media_in(this)?.1;
        Ok(usize::try_from(index)
            .ok()
            .and_then(|i| all.into_iter().nth(i)))
    }

    fn append_medium(&mut self, this: H<MediaList>, medium: String) -> R<()> {
        let (at, mut all) = self.media_in(this)?;
        let new = self.outside.media_queries(&medium);
        if new.len() != 1 || new.iter().any(|n| all.contains(n)) {
            return Ok(());
        }
        all.extend(new);
        self.put_media(at, &all)
    }

    fn delete_medium(&mut self, this: H<MediaList>, medium: String) -> R<()> {
        let (at, mut all) = self.media_in(this)?;
        let gone = self.outside.media_queries(&medium);
        let had = all.len();
        all.retain(|m| !gone.contains(m));
        if all.len() == had {
            return dom("NotFoundError", "it is not in the list");
        }
        self.put_media(at, &all)
    }
}

impl host::CSSRuleListHost for Page {
    fn length(&mut self, this: H<CSSRuleList>) -> R<u32> {
        let at = self.list_in(this)?;
        Ok(length(self.rules_in(at)?.len()))
    }

    fn item(&mut self, this: H<CSSRuleList>, index: u32) -> R<Option<H<CSSRule>>> {
        let at = self.list_in(this)?;
        // Asked for one after the other: no copy of the list for each.
        let rules = match at {
            In::Sheet(id) => self.sheets.sheets.get(&id).and_then(|s| s.rules.as_ref()),
            In::Rule(id) => self.sheets.rules.get(&id).map(|r| &r.rules),
        };
        let index = usize::try_from(index).unwrap_or(usize::MAX);
        let id = rules.and_then(|r| r.get(index).copied());
        Ok(id.map(|id| self.rule_handle(id)))
    }
}

impl host::CSSRuleHost for Page {
    fn css_text(&mut self, this: H<CSSRule>) -> R<String> {
        let id = self.rule(this)?.0;
        Ok(self.sheets.write(id))
    }

    fn set_css_text(&mut self, _: H<CSSRule>, _: String) -> R<()> {
        // CSSOM: it does nothing.
        Ok(())
    }

    fn parent_rule(&mut self, this: H<CSSRule>) -> R<Option<H<CSSRule>>> {
        Ok(match self.rule(this)?.1.within {
            Some(In::Rule(id)) => Some(self.rule_handle(id)),
            _ => None,
        })
    }

    fn parent_style_sheet(&mut self, this: H<CSSRule>) -> R<Option<H<CSSStyleSheet>>> {
        let id = self.rule(this)?.0;
        let sheet = self.sheets.sheet_of(In::Rule(id));
        Ok(sheet.map(|s| self.handle_of_part(Part::Sheet(s))))
    }

    fn r#type(&mut self, this: H<CSSRule>) -> R<u16> {
        Ok(match self.rule(this)?.1.kind {
            RuleKind::Style => host::CSSRule::STYLE_RULE,
            RuleKind::Import => host::CSSRule::IMPORT_RULE,
            RuleKind::Namespace => host::CSSRule::NAMESPACE_RULE,
            RuleKind::Media => host::CSSRule::MEDIA_RULE,
            RuleKind::Supports => host::CSSRule::SUPPORTS_RULE,
            RuleKind::FontFace => host::CSSRule::FONT_FACE_RULE,
            RuleKind::Keyframes => host::CSSRule::KEYFRAMES_RULE,
            RuleKind::Keyframe => host::CSSRule::KEYFRAME_RULE,
            RuleKind::Page => host::CSSRule::PAGE_RULE,
            RuleKind::CounterStyle => host::CSSRule::COUNTER_STYLE_RULE,
            RuleKind::Container
            | RuleKind::Layer
            | RuleKind::StartingStyle
            | RuleKind::Nested
            | RuleKind::Other => 0,
        })
    }
}

impl host::CSSGroupingRuleHost for Page {
    fn css_rules(&mut self, this: H<host::CSSGroupingRule>) -> R<H<CSSRuleList>> {
        self.list_part(this)
    }

    fn insert_rule(&mut self, this: H<host::CSSGroupingRule>, rule: String, index: u32) -> R<u32> {
        let id = self.rule(this)?.0;
        self.insert_in(In::Rule(id), &rule, index)
    }

    fn delete_rule(&mut self, this: H<host::CSSGroupingRule>, index: u32) -> R<()> {
        let id = self.rule(this)?.0;
        self.delete_in(In::Rule(id), index)
    }
}

impl host::CSSStyleRuleHost for Page {
    fn selector_text(&mut self, this: H<host::CSSStyleRule>) -> R<String> {
        Ok(self.rule(this)?.1.head.clone())
    }

    fn set_selector_text(&mut self, this: H<host::CSSStyleRule>, value: String) -> R<()> {
        let (id, rule) = self.rule(this)?;
        let at = rule.within.unwrap_or(In::Sheet(0));
        // One that cannot be read changes nothing.
        if let Ok(new) = self.read_rule(&format!("{value} {{}}"), at)
            && new.kind == RuleKind::Style
        {
            self.change_rule(id, |r| r.head = new.head);
        }
        Ok(())
    }

    fn style(&mut self, this: H<host::CSSStyleRule>) -> R<H<CSSStyleDeclaration>> {
        self.style_part(this)
    }
}

impl host::CSSImportRuleHost for Page {
    fn href(&mut self, this: H<host::CSSImportRule>) -> R<String> {
        Ok(self.rule(this)?.1.head.clone())
    }

    fn media(&mut self, this: H<host::CSSImportRule>) -> R<H<MediaList>> {
        self.media_part(this)
    }

    fn layer_name(&mut self, this: H<host::CSSImportRule>) -> R<Option<String>> {
        let text = &self.rule(this)?.1.text;
        let Some((_, after)) = text.split_once("\") layer") else {
            return Ok(None);
        };
        let name = after.strip_prefix('(').and_then(|a| a.split_once(')'));
        Ok(Some(name.map(|(n, _)| n.to_owned()).unwrap_or_default()))
    }

    fn supports_text(&mut self, this: H<host::CSSImportRule>) -> R<Option<String>> {
        let text = &self.rule(this)?.1.text;
        let Some((_, after)) = text.split_once(" supports(") else {
            return Ok(None);
        };
        let mut deep = 1u32;
        let inside = after.chars().take_while(|c| {
            match c {
                '(' => deep = deep.saturating_add(1),
                ')' => deep = deep.saturating_sub(1),
                _ => {}
            }
            deep > 0
        });
        Ok(Some(inside.collect()))
    }
}

impl host::CSSNamespaceRuleHost for Page {
    fn namespace_uri(&mut self, this: H<host::CSSNamespaceRule>) -> R<String> {
        Ok(self.rule(this)?.1.style.clone())
    }

    fn prefix(&mut self, this: H<host::CSSNamespaceRule>) -> R<String> {
        Ok(self.rule(this)?.1.head.clone())
    }
}

impl host::CSSConditionRuleHost for Page {
    fn condition_text(&mut self, this: H<host::CSSConditionRule>) -> R<String> {
        Ok(self.rule(this)?.1.head.clone())
    }
}

impl host::CSSMediaRuleHost for Page {
    fn media(&mut self, this: H<host::CSSMediaRule>) -> R<H<MediaList>> {
        self.media_part(this)
    }
}

impl host::CSSLayerBlockRuleHost for Page {
    fn name(&mut self, this: H<host::CSSLayerBlockRule>) -> R<String> {
        Ok(self.rule(this)?.1.head.clone())
    }
}

impl host::CSSFontFaceRuleHost for Page {
    fn style(&mut self, this: H<host::CSSFontFaceRule>) -> R<H<CSSStyleDeclaration>> {
        self.style_part(this)
    }
}

impl host::CSSNestedDeclarationsHost for Page {
    fn style(&mut self, this: H<host::CSSNestedDeclarations>) -> R<H<CSSStyleDeclaration>> {
        self.style_part(this)
    }
}

impl Page {
    /// A keyframe out of its text, or out of what it is for.
    fn read_frame(&mut self, text: &str) -> Option<Rule> {
        let mut all = self
            .outside
            .rules(&format!("@keyframes a {{ {text} }}"), "");
        let mut frames = all.pop().filter(|_| all.is_empty())?.rules;
        frames.pop().filter(|_| frames.is_empty())
    }

    fn find_frame(&mut self, this: H<host::CSSKeyframesRule>, select: &str) -> R<Option<usize>> {
        let Some(wanted) = self.read_frame(&format!("{select} {{}}")) else {
            return Ok(None);
        };
        let frames = &self.rule(this)?.1.rules;
        let is = |r: &u32| {
            let r = self.sheets.rules.get(r);
            r.is_some_and(|r| r.head == wanted.head)
        };
        Ok(frames.iter().rposition(is))
    }
}

impl host::CSSKeyframesRuleHost for Page {
    fn name(&mut self, this: H<host::CSSKeyframesRule>) -> R<String> {
        Ok(self.rule(this)?.1.head.clone())
    }

    fn set_name(&mut self, this: H<host::CSSKeyframesRule>, value: String) -> R<()> {
        let id = self.rule(this)?.0;
        let read = self.outside.rules(&format!("@keyframes {value} {{}}"), "");
        if let [
            Rule {
                kind: RuleKind::Keyframes,
                head,
                ..
            },
        ] = &*read
        {
            self.change_rule(id, |r| r.head.clone_from(head));
        }
        Ok(())
    }

    fn css_rules(&mut self, this: H<host::CSSKeyframesRule>) -> R<H<CSSRuleList>> {
        self.list_part(this)
    }

    fn length(&mut self, this: H<host::CSSKeyframesRule>) -> R<u32> {
        Ok(length(self.rule(this)?.1.rules.len()))
    }

    fn anonymous_getter(
        &mut self,
        this: H<host::CSSKeyframesRule>,
        index: u32,
    ) -> R<Option<H<CSSRule>>> {
        let list = self.css_rules(this)?;
        host::CSSRuleListHost::item(self, list, index)
    }

    fn append_rule(&mut self, this: H<host::CSSKeyframesRule>, rule: String) -> R<()> {
        let id = self.rule(this)?.0;
        if let Some(frame) = self.read_frame(&rule) {
            let new = self.sheets.keep(frame, In::Rule(id));
            self.change_rule(id, |r| r.rules.push(new));
        }
        Ok(())
    }

    fn delete_rule(&mut self, this: H<host::CSSKeyframesRule>, select: String) -> R<()> {
        let id = self.rule(this)?.0;
        match self.find_frame(this, &select)? {
            Some(at) => self.delete_in(In::Rule(id), length(at)),
            None => Ok(()),
        }
    }

    fn find_rule(
        &mut self,
        this: H<host::CSSKeyframesRule>,
        select: String,
    ) -> R<Option<H<CSSRule>>> {
        match self.find_frame(this, &select)? {
            Some(at) => self.anonymous_getter(this, length(at)),
            None => Ok(None),
        }
    }
}

impl host::CSSKeyframeRuleHost for Page {
    fn key_text(&mut self, this: H<host::CSSKeyframeRule>) -> R<String> {
        Ok(self.rule(this)?.1.head.clone())
    }

    fn set_key_text(&mut self, this: H<host::CSSKeyframeRule>, value: String) -> R<()> {
        let id = self.rule(this)?.0;
        let Some(frame) = self.read_frame(&format!("{value} {{}}")) else {
            return dom("SyntaxError", "this is no place in an animation");
        };
        self.change_rule(id, |r| r.head = frame.head);
        Ok(())
    }

    fn style(&mut self, this: H<host::CSSKeyframeRule>) -> R<H<CSSStyleDeclaration>> {
        self.style_part(this)
    }
}

// ---- what a document or a shadow tree adopts ---------------------------------------

/// `replace`: as `replaceSync`, and then a promise.
pub(super) fn replace(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<CSSStyleSheet>,
    text: String,
) -> JsResult<JsValue> {
    let done = host::CSSStyleSheetHost::replace_sync(&mut *page.borrow_mut(), this, text);
    Ok(match done {
        Ok(()) => {
            let sheet = boa::wrap::<Page, CSSStyleSheet>(ctx, "CSSStyleSheet", this)?;
            JsPromise::resolve(sheet, ctx)?.into()
        }
        Err(e) => JsPromise::reject(boa::host_error(ctx, e), ctx)?.into(),
    })
}

/// The number of a sheet that may be adopted.
fn adoptable(ctx: &mut Context, page: &Rc<RefCell<Page>>, v: &JsValue) -> JsResult<u32> {
    let sheet = boa::handle_of::<Page>(ctx, v, "CSSStyleSheet")?;
    let sheet = sheet.and_then(|h| page.borrow().sheet::<CSSStyleSheet>(from_key(h)).ok());
    let Some(id) = sheet else {
        let e = JsNativeError::typ().with_message("this is no CSSStyleSheet");
        return Err(e.into());
    };
    let made = page
        .borrow_mut()
        .with_sheet(id, |s| matches!(s.of, SheetOf::Made(_)));
    if !made.unwrap_or(false) {
        let says = "only a sheet that script made can be adopted";
        return Err(boa::dom_exception(ctx, "NotAllowedError", says));
    }
    Ok(id)
}

fn adopt(page: &Rc<RefCell<Page>>, root: NodeId, sheets: Vec<u32>) {
    let p = &mut *page.borrow_mut();
    let had = p.sheets.adopted.entry(root).or_default();
    if had.sheets != sheets {
        had.sheets.clone_from(&sheets);
        p.adopt_all(root, sheets);
        p.version = p.version.wrapping_add(1);
    }
}

impl Page {
    /// Have the page take these, and the sheet with the fonts of script after them.
    fn adopt_all(&mut self, root: NodeId, mut sheets: Vec<u32>) {
        if root == self.document_node() {
            sheets.extend(self.fonts.sheet);
        }
        self.outside.adopt(root, sheets);
    }

    /// There is a sheet with fonts now.
    pub(super) fn adopt_again(&mut self) {
        let root = self.document_node();
        let had = self.sheets.adopted.get(&root).map(|a| a.sheets.clone());
        self.adopt_all(root, had.unwrap_or_default());
    }
}

/// Something was done to the array: adopt what is in it now.
fn array_changed(ctx: &mut Context, page: &Rc<RefCell<Page>>, array: &JsObject) -> JsResult<()> {
    let all: Vec<(NodeId, u64)> = {
        let p = page.borrow();
        let all = p.sheets.adopted.iter();
        all.filter_map(|(root, a)| Some((*root, a.array?.0)))
            .collect()
    };
    for (root, kept) in all {
        if boa::kept_value(ctx, kept)?.as_object().as_ref() != Some(array) {
            continue;
        }
        let mut sheets = Vec::new();
        for v in boa::iterate(ctx, &array.clone().into())? {
            // A hole is nothing to adopt.
            if !v.is_undefined() {
                sheets.push(adoptable(ctx, page, &v)?);
            }
        }
        adopt(page, root, sheets);
        break;
    }
    Ok(())
}

fn array_set(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let [array, name, value, ..] = args else {
        return Ok(false.into());
    };
    let Some(array) = array.as_object() else {
        return Ok(false.into());
    };
    let page = boa::host_of::<Page>(ctx)?;
    let name = name.to_property_key(ctx)?;
    if matches!(name, PropertyKey::Index(_)) {
        adoptable(ctx, &page, value)?;
    }
    array.set(name, value.clone(), true, ctx)?;
    array_changed(ctx, &page, &array)?;
    Ok(true.into())
}

fn array_delete(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let [array, name, ..] = args else {
        return Ok(false.into());
    };
    let Some(array) = array.as_object() else {
        return Ok(false.into());
    };
    let page = boa::host_of::<Page>(ctx)?;
    let name = name.to_property_key(ctx)?;
    array.delete_property_or_throw(name, ctx)?;
    array_changed(ctx, &page, &array)?;
    Ok(true.into())
}

/// `adoptedStyleSheets` of a document or a shadow root.
pub(super) fn adopted(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    root: NodeId,
) -> JsResult<JsValue> {
    let (had, sheets) = {
        let p = page.borrow();
        let a = p.sheets.adopted.get(&root);
        a.map_or_else(Default::default, |a| (a.array, a.sheets.clone()))
    };
    if let Some((_, around)) = had {
        return boa::kept_value(ctx, around);
    }
    let mut all = Vec::new();
    for s in sheets {
        let handle = page.borrow_mut().handle_of_part(Part::Sheet(s));
        all.push(boa::wrap::<Page, CSSStyleSheet>(
            ctx,
            "CSSStyleSheet",
            handle,
        )?);
    }
    let array: JsValue = JsArray::from_iter(all, ctx).into();
    let watch = ObjectInitializer::new(ctx)
        .function(NativeFunction::from_fn_ptr(array_set), js_string!("set"), 4)
        .function(
            NativeFunction::from_fn_ptr(array_delete),
            js_string!("deleteProperty"),
            2,
        )
        .build();
    let proxy = ctx.intrinsics().constructors().proxy().constructor();
    let around = proxy.construct(&[array.clone(), watch.into()], None, ctx)?;
    let around: JsValue = around.into();
    let kept = (boa::keep(ctx, &array)?, boa::keep(ctx, &around)?);
    let p = &mut *page.borrow_mut();
    p.sheets.adopted.entry(root).or_default().array = Some(kept);
    Ok(around)
}

pub(super) fn set_adopted(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    root: NodeId,
    value: &JsValue,
) -> JsResult<()> {
    let all = boa::iterate(ctx, value)?;
    let mut sheets = Vec::new();
    for v in &all {
        sheets.push(adoptable(ctx, page, v)?);
    }
    let array = page
        .borrow()
        .sheets
        .adopted
        .get(&root)
        .and_then(|a| a.array);
    if let Some((array, _)) = array
        && let Some(array) = boa::kept_value(ctx, array)?.as_object()
    {
        array.set(js_string!("length"), 0, true, ctx)?;
        for (i, v) in (0u32..).zip(all) {
            array.set(i, v, true, ctx)?;
        }
    }
    adopt(page, root, sheets);
    Ok(())
}
