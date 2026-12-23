//! The stylesheets of a page as its scripts have left them.
//!
//! A sheet is its own text until a script changes it, and then the text of the rules the
//! script has made of it. That holds only for as long as the element says what it said: a
//! `<style>` with another text is another sheet.

use std::collections::HashMap;

use px_css::shadow::Sheet;
use px_dom::{Arena, NodeId};
use px_script::{Edit, SheetOf, SheetText};

use crate::page::{Resources, attr, inline_style, stylesheet_href};

/// A sheet that a script has done something to.
#[derive(Clone, Debug, Default)]
struct Written {
    /// What the element said then. Nothing for one that script made.
    of: Option<SheetText>,
    /// Its text, for one that script made, and what the addresses in it are relative to.
    css: String,
    base: String,
    /// Its rules, once it has others than in its text.
    rules: Option<Vec<String>>,
    media: Option<String>,
    disabled: bool,
}

/// What the scripts of a page have done to its sheets.
#[derive(Clone, Debug, Default)]
pub(crate) struct Sheets {
    /// Another one after each change.
    pub version: u64,
    written: HashMap<SheetOf, Written>,
    adopted: HashMap<NodeId, Vec<u32>>,
}

/// An element that holds a stylesheet. One in an `<svg>` is for the whole page too.
fn is_style(node: &px_dom::Node) -> bool {
    let svg = |q: &px_dom::QualName| &*q.ns == "http://www.w3.org/2000/svg" && &*q.local == "style";
    node.is_html("style") || node.element_name().is_some_and(svg)
}

/// The sheet of an element, as it is in the page or came from its address.
pub(crate) fn sheet_of(res: &Resources, arena: &Arena, id: NodeId) -> Option<SheetText> {
    let node = arena.get(id)?;
    if is_style(node) {
        return Some(SheetText {
            css: inline_style(res, arena, id)?,
            base: res.sheet_base(),
            address: None,
            open: true,
        });
    }
    if !node.is_html("link") {
        return None;
    }
    let key = res.sheet_key(stylesheet_href(node)?)?;
    let (css, base) = res.sheet(&key)?;
    Some(SheetText {
        css,
        base,
        open: px_websec::data_url::is_data_url(&key) || res.is_own(&key),
        address: Some(key),
    })
}

/// The elements in the tree with this root that have a sheet.
pub(crate) fn sheets_in(res: &Resources, arena: &Arena, root: NodeId) -> Vec<NodeId> {
    let has = |id: &NodeId| {
        let Some(node) = arena.get(*id) else {
            return false;
        };
        if is_style(node) {
            return inline_style(res, arena, *id).is_some();
        }
        let key = Some(node).filter(|n| n.is_html("link"));
        let key = key.and_then(|n| res.sheet_key(stylesheet_href(n)?));
        key.is_some_and(|k| res.fetched.contains_key(&k))
    };
    arena.descendants(root).filter(has).collect()
}

impl Sheets {
    pub fn edit(&mut self, res: &Resources, arena: &Arena, of: SheetOf, edit: Edit) {
        self.version = self.version.wrapping_add(1);
        let sheet = self.written.entry(of).or_default();
        if let SheetOf::Element(id) = of {
            let now = sheet_of(res, arena, id);
            if sheet.of != now {
                *sheet = Written {
                    of: now,
                    ..Written::default()
                };
            }
        }
        match edit {
            Edit::Text { css, base } => {
                (sheet.css, sheet.base, sheet.rules) = (css, base, None);
            }
            Edit::Rules(rules) => sheet.rules = Some(rules),
            Edit::Insert(at, rule) => {
                let rules = sheet.rules.get_or_insert_default();
                rules.insert(at.min(rules.len()), rule);
            }
            Edit::Remove(at) => {
                if let Some(rules) = sheet.rules.as_mut().filter(|r| at < r.len()) {
                    rules.remove(at);
                }
            }
            Edit::Replace(at, rule) => {
                if let Some(r) = sheet.rules.as_mut().and_then(|r| r.get_mut(at)) {
                    *r = rule;
                }
            }
            Edit::Media(media) => sheet.media = Some(media),
            Edit::Disabled(yes) => sheet.disabled = yes,
        }
    }

    pub fn adopt(&mut self, root: NodeId, sheets: Vec<u32>) {
        self.version = self.version.wrapping_add(1);
        self.adopted.insert(root, sheets);
    }

    /// What of `sheet` is left, if a script has done something to it.
    fn as_written(&self, of: SheetOf, mut sheet: Sheet, now: &SheetText) -> Option<Sheet> {
        let written = self.written.get(&of);
        let Some(w) = written.filter(|w| w.of.as_ref() == Some(now)) else {
            return Some(sheet);
        };
        if w.disabled {
            return None;
        }
        if let Some(rules) = &w.rules {
            sheet.css = rules.join("\n");
        }
        if let Some(media) = &w.media {
            sheet.media.clone_from(media);
        }
        Some(sheet)
    }

    /// The sheets of the document, or of the shadow tree with this root, in their order.
    pub fn all(&self, res: &Resources, arena: &Arena, root: NodeId) -> Vec<Sheet> {
        let mut out = Vec::new();
        for id in arena.descendants(root) {
            out.extend(self.of_element(res, arena, id));
        }
        for number in self.adopted.get(&root).into_iter().flatten() {
            // One that nothing was said of has nothing in it.
            let Some(w) = self.written.get(&SheetOf::Made(*number)) else {
                continue;
            };
            if !w.disabled {
                out.push(Sheet {
                    css: w
                        .rules
                        .as_ref()
                        .map_or_else(|| w.css.clone(), |r| r.join("\n")),
                    url: w.base.clone(),
                    media: w.media.clone().unwrap_or_default(),
                });
            }
        }
        out
    }

    /// The sheet of one element as it goes for the page.
    pub fn of_element(&self, res: &Resources, arena: &Arena, id: NodeId) -> Option<Sheet> {
        let text = sheet_of(res, arena, id)?;
        let sheet = Sheet {
            css: text.css.clone(),
            url: text.base.clone(),
            media: attr(arena.get(id)?, "media").unwrap_or("").to_string(),
        };
        self.as_written(SheetOf::Element(id), sheet, &text)
    }
}
