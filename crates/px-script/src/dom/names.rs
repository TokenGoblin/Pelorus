//! What a document has by the names of its elements (HTML, "named properties of a document"):
//! `document.login` is the form with that name. Old pages do much by this.
//!
//! A document has such a property from when the element comes, and asks for the element each time.
//! That is not quite what the standard has: there, a name in the page comes before what the
//! document has itself, so that `<img name=cookie>` takes `document.cookie` away from a script.
//! Here it does not.

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::object::FunctionObjectBuilder;
use boa_engine::property::PropertyDescriptor;
use boa_engine::{Context, JsArgs, JsResult, JsString, JsValue, NativeFunction};
use px_dom::{By, Node, NodeId};

use super::collections::Named;
use super::host::{self, Document, HTMLCollection};
use super::things::Which;
use super::{Due, Page, R, boa, on};

/// The kinds of element that are there by their `name`.
pub(super) const KINDS: [&str; 5] = ["embed", "form", "iframe", "img", "object"];

/// The most names that a page's document gets.
const MOST: usize = 10_000;

impl Page {
    /// An element has come into the page, or has another name.
    pub(super) fn note_name(&mut self, id: NodeId) {
        let is = self.look(id, |n| {
            is_kind(n) && (n.attribute("name").is_some() || n.is_html("object"))
        });
        if is.unwrap_or(false) {
            if self.new_names.is_empty() {
                self.later(Due::Names);
            }
            self.new_names.push(id);
        }
    }

    /// The names that the document is to have which it does not have yet.
    fn names_to_give(&mut self) -> Vec<String> {
        let mut all = std::mem::take(&mut self.new_names);
        all.extend(self.arena.borrow_mut().take_named());
        let mut names = Vec::new();
        for id in all {
            let own = [self.attribute_of(id, "name"), self.attribute_of(id, "id")];
            for name in own.into_iter().flatten().filter(|n| !n.is_empty()) {
                let few = self.names_given.len() < MOST;
                if few && self.names_given.insert(name.clone()) {
                    names.push(name);
                }
            }
        }
        names
    }

    /// What `document[name]` is.
    fn named_on_document(&mut self, name: &str) -> R<Option<Named>> {
        let all = by_name(&mut self.arena.borrow_mut(), name);
        Ok(match all.as_slice() {
            [] => None,
            [one] if self.is_html(*one, "iframe") => {
                self.reach(*one, false);
                self.window_in(*one).map(Named::FramedWindow)
            }
            [one] => Some(Named::Element(on(*one))),
            _ => {
                let which = Which::OnDocument(name.to_owned());
                let list = self.live(self.document_node(), which, false);
                Some(Named::HTMLCollection(list))
            }
        })
    }
}

fn is_kind(n: &Node) -> bool {
    KINDS.iter().any(|k| n.is_html(k))
}

/// Whether a document has this element by this name.
pub(super) fn has_name(n: &Node, name: &str) -> bool {
    let own = n.attribute("name").filter(|n| !n.is_empty());
    let by_id = n.is_html("object") || n.is_html("img") && own.is_some();
    is_kind(n) && own == Some(name) || by_id && n.attribute("id") == Some(name)
}

/// The elements that a document has by this name, in order.
pub(super) fn by_name(arena: &mut px_dom::Arena, name: &str) -> Vec<NodeId> {
    let mut all = arena.named(By::Name, name);
    all.retain(|n| arena.get(*n).is_some_and(is_kind));
    let mut ids = arena.named(By::Id, name);
    ids.retain(|n| arena.get(*n).is_some_and(|n| has_name(n, name)));
    ids.retain(|n| !all.contains(n));
    if all.is_empty() || ids.is_empty() {
        all.extend(ids);
        return all;
    }
    all.extend(ids);
    let in_order = arena.descendants(arena.document());
    in_order.filter(|n| all.contains(n)).collect()
}

/// Give the document of a page the names of what has come into it.
pub(super) fn give(ctx: &mut Context, page: &Rc<RefCell<Page>>) -> JsResult<()> {
    let names = page.borrow_mut().names_to_give();
    if names.is_empty() {
        return Ok(());
    }
    let document = page.borrow().document_node();
    let document = boa::wrap::<Page, Document>(ctx, "Document", on(document))?;
    let Some(document) = document.as_object() else {
        return Ok(());
    };
    for name in names {
        let key = JsString::from(name);
        if document.has_property(key.clone(), ctx)? {
            continue;
        }
        let get = NativeFunction::from_copy_closure_with_captures(
            |_, _, name: &JsString, ctx| {
                let page = boa::host_of::<Page>(ctx)?;
                let found = page
                    .borrow_mut()
                    .named_on_document(&name.to_std_string_lossy());
                super::settle(ctx, &page)?;
                match found.map_err(|e| boa::host_error(ctx, e))? {
                    Some(Named::FramedWindow(w)) => boa::wrap::<Page, _>(ctx, "FramedWindow", w),
                    Some(Named::Element(e)) => boa::wrap::<Page, host::Element>(ctx, "Element", e),
                    Some(Named::HTMLCollection(c)) => {
                        boa::wrap::<Page, HTMLCollection>(ctx, "HTMLCollection", c)
                    }
                    None => Ok(JsValue::undefined()),
                }
            },
            key.clone(),
        );
        // What a script puts there instead stays.
        let set = NativeFunction::from_copy_closure_with_captures(
            |this, args, name: &JsString, ctx| {
                if let Some(this) = this.as_object() {
                    let own = PropertyDescriptor::builder()
                        .value(args.get_or_undefined(0).clone())
                        .writable(true)
                        .enumerable(true)
                        .configurable(true);
                    this.define_property_or_throw(name.clone(), own, ctx)?;
                }
                Ok(JsValue::undefined())
            },
            key.clone(),
        );
        let get = FunctionObjectBuilder::new(ctx.realm(), get).build();
        let set = FunctionObjectBuilder::new(ctx.realm(), set).build();
        let own = PropertyDescriptor::builder()
            .get(get)
            .set(set)
            .enumerable(false)
            .configurable(true);
        document.define_property_or_throw(key, own, ctx)?;
    }
    Ok(())
}
