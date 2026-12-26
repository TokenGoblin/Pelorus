//! Elements and their attributes.

use px_dom::{Node, QualName};

use super::capture::POINTER;
use super::character::child_node;
use super::host::{self, Attr, Element, NodeOrDomString, rt};
use super::node::length;
use super::observe::Change;
use super::things::{Thing, Which};
use super::{Boxed, H, Key, Kind, Pace, Page, R, Stand, dom, key, on, refused};
use px_dom::{HTML, NodeId, StrTendril};

const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";
const XMLNS_NS: &str = "http://www.w3.org/2000/xmlns/";

/// The name an element goes by: in capitals when it is HTML's.
pub(crate) fn tag_name(name: &QualName) -> String {
    let q = px_dom::qualified(name);
    if &*name.ns == HTML {
        q.to_ascii_uppercase()
    } else {
        q
    }
}

/// The members every node that can have elements in it has.
macro_rules! parent_node {
    ($t:ty) => {
        fn children(&mut self, this: H<$t>) -> R<H<host::HTMLCollection>> {
            Ok(Kind::Children.on(self.node(this)?))
        }

        fn first_element_child(&mut self, this: H<$t>) -> R<Option<H<host::Element>>> {
            let id = self.node(this)?;
            Ok(self.first_element(id).map(on))
        }

        fn last_element_child(&mut self, this: H<$t>) -> R<Option<H<host::Element>>> {
            let id = self.node(this)?;
            Ok(self.last_element(id).map(on))
        }

        fn child_element_count(&mut self, this: H<$t>) -> R<u32> {
            let id = self.node(this)?;
            Ok(super::node::length(self.element_children(id).len()))
        }

        fn prepend(&mut self, this: H<$t>, nodes: Vec<NodeOrDomString>) -> R<()> {
            let id = self.node(this)?;
            self.prepend_nodes(id, nodes)
        }

        fn append(&mut self, this: H<$t>, nodes: Vec<NodeOrDomString>) -> R<()> {
            let id = self.node(this)?;
            self.append_nodes(id, nodes)
        }

        fn replace_children(&mut self, this: H<$t>, nodes: Vec<NodeOrDomString>) -> R<()> {
            let id = self.node(this)?;
            self.replace_nodes(id, nodes)
        }

        fn query_selector(
            &mut self,
            this: H<$t>,
            selectors: String,
        ) -> R<Option<H<host::Element>>> {
            let id = self.node(this)?;
            let found = self.select(id, &selectors, true)?;
            Ok(found.first().copied().map(on))
        }

        fn query_selector_all(&mut self, this: H<$t>, selectors: String) -> R<H<host::NodeList>> {
            let id = self.node(this)?;
            let found = self.select(id, &selectors, false)?;
            let (i, g) = self.things.add(Thing::List(found));
            Ok(rt::Handle::new(i, g))
        }
    };
}
pub(crate) use parent_node;

fn no_selector<T>(selector: &str) -> R<T> {
    dom("SyntaxError", &format!("'{selector}' is not a selector"))
}

/// Whether a name can be written as an attribute or an element.
pub(crate) fn is_name(name: &str) -> bool {
    !name.is_empty()
        && !name.chars().any(|c| {
            matches!(
                c,
                '\t' | '\n' | '\x0C' | '\r' | ' ' | '/' | '>' | '\0' | '='
            )
        })
}

pub(crate) fn is_element_name(name: &str) -> bool {
    let first = name.chars().next();
    let plain = |c: char| c.is_ascii_alphabetic();
    let others = |c: char| matches!(c, ':' | '_') || c >= '\u{80}';
    first.is_some_and(|c| plain(c) || others(c))
        && !name
            .chars()
            .any(|c| matches!(c, '\t' | '\n' | '\x0C' | '\r' | ' ' | '/' | '>' | '\0'))
}

/// DOM, "validate and extract".
pub(crate) fn extract(
    namespace: Option<String>,
    name: &str,
    valid: impl Fn(&str) -> bool,
) -> R<QualName> {
    let ns = namespace.unwrap_or_default();
    let (prefix, local) = match name.split_once(':') {
        Some((p, l)) => (Some(p), l),
        None => (None, name),
    };
    if !valid(local) || prefix.is_some_and(|p| !is_name(p)) {
        return dom("InvalidCharacterError", &format!("'{name}' is not a name"));
    }
    let wrong = (prefix.is_some() && ns.is_empty())
        || (prefix == Some("xml") && ns != XML_NS)
        || ((name == "xmlns" || prefix == Some("xmlns")) != (ns == XMLNS_NS));
    if wrong {
        return dom("NamespaceError", "the name is not one of that namespace");
    }
    Ok(px_dom::name_of(&ns, prefix, local))
}

impl Page {
    pub fn select(&mut self, root: NodeId, selector: &str, first: bool) -> R<Vec<NodeId>> {
        match self.outside.select(root, selector, first) {
            Some(found) => Ok(found),
            None => no_selector(selector),
        }
    }

    /// Set an attribute, and what follows from it.
    pub fn put_attribute(&mut self, id: NodeId, name: QualName, value: &str) -> R<()> {
        let old = self.attribute_named(id, &name);
        let typed = self.typed_before(id, &name);
        self.arena
            .borrow_mut()
            .set_attribute(id, name.clone(), StrTendril::from(value))
            .map_err(refused)?;
        self.attribute_changed(id, &name, old);
        typed.map_or(Ok(()), |t| self.another_type(id, t))
    }

    pub fn drop_attribute(&mut self, id: NodeId, name: &QualName) -> R<()> {
        let Some(old) = self.attribute_named(id, name) else {
            return Ok(());
        };
        // The attribute, where script has it, goes on by itself.
        if let Some(k) = self.attrs.remove(&(id, px_dom::qualified(name)))
            && let Some(Thing::Attr { owner, value, .. }) = self.things.get_mut(k)
        {
            *owner = None;
            value.clone_from(&old);
        }
        let typed = self.typed_before(id, name);
        self.arena
            .borrow_mut()
            .remove_attribute(id, name)
            .map_err(refused)?;
        self.attribute_changed(id, name, Some(old));
        typed.map_or(Ok(()), |t| self.another_type(id, t))
    }

    fn attribute_changed(&mut self, id: NodeId, name: &QualName, old: Option<String>) {
        self.changed();
        if name.ns.is_empty() {
            self.handler_attribute(id, &name.local);
            if &*name.local == "src" && self.is_html(id, "script") && self.is_shown(id) {
                self.later(super::Due::Script(id));
            }
            if matches!(&*name.local, "src" | "srcset") && self.is_html(id, "img") {
                self.ask(super::Ask::Picture { node: id });
            }
            let fills = name.local == *"srcdoc"
                || name.local == *"src" && self.attribute_of(id, "srcdoc").is_none();
            if fills && self.is_html(id, "iframe") {
                self.outside.fills(id);
            }
            if matches!(&*name.local, "width" | "height") {
                self.canvas_resized(id);
            }
            if matches!(&*name.local, "name" | "id") && self.is_shown(id) {
                self.note_name(id);
            }
            if &*name.local == "disabled"
                && self.attribute_of(id, "disabled").is_none()
                && self.is_html(id, "link")
            {
                self.arena.borrow_mut().turn_on(id);
            }
            if &*name.local == "open" && self.is_html(id, "details") {
                self.fold_changed(id, old.is_some());
            }
            if &*name.local == "popover" {
                self.popover_kind_changed(id, old.as_deref());
            }
        }
        self.tell_of_attribute(id, name, old.as_ref());
        self.slot_attribute_changed(id, name);
        if !self.is_watched() {
            return;
        }
        self.record(
            id,
            Change::Attribute {
                name: name.local.to_string(),
                namespace: Some(name.ns.to_string()).filter(|n| !n.is_empty()),
                old,
            },
        );
    }

    pub fn attribute_named(&self, id: NodeId, name: &QualName) -> Option<String> {
        let arena = self.arena.borrow();
        let mut attrs = arena.get(id)?.attrs()?.iter();
        attrs.find(|a| a.name == *name).map(|a| a.value.to_string())
    }

    /// The full names of an element's attributes, in order.
    pub fn attribute_names_of(&self, id: NodeId) -> Vec<QualName> {
        let arena = self.arena.borrow();
        let attrs = arena.get(id).and_then(Node::attrs).unwrap_or_default();
        attrs.iter().map(|a| a.name.clone()).collect()
    }

    /// The attribute script means by a name: in small letters on an HTML element.
    pub(super) fn find_attribute(&self, id: NodeId, qualified: &str) -> Option<QualName> {
        let name = self.asked_name(id, qualified);
        let arena = self.arena.borrow();
        let mut attrs = arena.get(id)?.attrs()?.iter();
        let found = attrs.find(|a| px_dom::is_named(a, &name));
        found.map(|a| a.name.clone())
    }

    fn asked_name(&self, id: NodeId, name: &str) -> String {
        let html = self
            .look(id, |n| n.element_name().is_some_and(|e| &*e.ns == HTML))
            .unwrap_or(false);
        if html {
            name.to_ascii_lowercase()
        } else {
            name.to_owned()
        }
    }

    fn find_attribute_ns(
        &self,
        id: NodeId,
        namespace: Option<&str>,
        local: &str,
    ) -> Option<QualName> {
        let arena = self.arena.borrow();
        let mut attrs = arena.get(id)?.attrs()?.iter().map(|a| &a.name);
        let found = attrs.find(|n| *n.ns == *namespace.unwrap_or_default() && *n.local == *local);
        found.cloned()
    }

    /// The owner, name and value of an attribute script has.
    pub fn attr_parts(&self, k: Key) -> Option<(Option<NodeId>, QualName, String)> {
        let Some(Thing::Attr { owner, name, value }) = self.things.get(k) else {
            return None;
        };
        let now = owner.and_then(|o| self.attribute_named(o, name));
        Some((*owner, name.clone(), now.unwrap_or_else(|| value.clone())))
    }

    /// The attribute of an element as an object, the same one every time.
    pub(super) fn attr_of(&mut self, id: NodeId, name: QualName) -> H<Attr> {
        let slot = (id, px_dom::qualified(&name));
        if let Some(k) = self.attrs.get(&slot).copied()
            && self.things.get(k).is_some()
        {
            return rt::Handle::new(k.0, k.1);
        }
        let k = self.things.add(Thing::Attr {
            owner: Some(id),
            name,
            value: String::new(),
        });
        self.attrs.insert(slot, k);
        rt::Handle::new(k.0, k.1)
    }

    /// DOM, "set an attribute".
    fn put_attr(&mut self, id: NodeId, attr: H<Attr>) -> R<Option<H<Attr>>> {
        let (owner, name, value) = self.attr_parts(key(attr)).ok_or(rt::HostError::Stale)?;
        if owner.is_some_and(|o| o != id) {
            return dom("InUseAttributeError", "the attribute is another element's");
        }
        let old = self.find_attribute_ns(id, Some(&name.ns), &name.local);
        let old = match old {
            Some(o) => {
                let had = self.attr_of(id, o.clone());
                if had == attr {
                    return Ok(Some(attr));
                }
                self.drop_attribute(id, &o)?;
                Some(had)
            }
            None => None,
        };
        self.attrs.insert((id, px_dom::qualified(&name)), key(attr));
        if let Some(Thing::Attr { owner, .. }) = self.things.get_mut(key(attr)) {
            *owner = Some(id);
        }
        self.put_attribute(id, name, &value)?;
        Ok(old)
    }

    /// Text of markup as a fragment, in the context of an element.
    pub fn fragment_of(&mut self, context: NodeId, html: &str) -> R<NodeId> {
        self.fragment_with(context, html, false)
    }

    /// The same, where templates in it can stand for shadow trees.
    pub fn fragment_with(&mut self, context: NodeId, html: &str, shadows: bool) -> R<NodeId> {
        let (name, attrs) = self.look(context, |n| {
            let name = n.element_name().cloned();
            (name, n.attrs().unwrap_or_default().to_vec())
        })?;
        let name = name.unwrap_or_else(|| px_dom::name_of(HTML, None, "body"));
        let made = px_dom::parse_fragment(
            html,
            name,
            attrs,
            px_dom::ParseOptions {
                scripting: true,
                shadows,
            },
        );
        let root = made.arena.children(made.document()).unwrap_or_default();
        let into = self.new_fragment()?;
        let Some(root) = root.first() else {
            return Ok(into);
        };
        for c in made.arena.children(*root).unwrap_or_default() {
            let mut arena = self.arena.borrow_mut();
            let c = arena.take_from(&made.arena, c).map_err(refused)?;
            arena.append_child(into, c).map_err(refused)?;
        }
        self.spent_scripts(into);
        Ok(into)
    }

    /// Scripts that came as text into a page that was there already do not run.
    pub fn spent_scripts(&mut self, top: NodeId) {
        let all: Vec<NodeId> = self.arena.borrow().descendants(top).collect();
        for id in all {
            self.arena.borrow_mut().start_script(id);
        }
    }

    /// Whether an element is shown as itself. What is in one that shows something else, as
    /// the words for browsers that know no `<video>`, is not.
    pub fn is_displayed(&mut self, id: NodeId) -> bool {
        const OTHERS: [&str; 8] = [
            "select", "video", "audio", "canvas", "iframe", "object", "textarea", "datalist",
        ];
        let within = {
            let arena = self.arena.borrow();
            let other = |n: NodeId| {
                let node = arena.get(n);
                node.is_some_and(|n| OTHERS.iter().any(|name| n.is_html(name)))
            };
            { arena.ancestors(id) }.any(other)
        };
        if within {
            return self.boxed(id).is_some();
        }
        self.is_shown(id) && self.outside.is_displayed(id)
    }

    /// Every piece of an element that is somewhere.
    pub(super) fn rects_of(&mut self, id: NodeId) -> Vec<[f64; 4]> {
        if !self.is_shown(id) {
            return Vec::new();
        }
        let mut all = self.outside.rects(id);
        if all.is_empty() {
            all.extend(self.around_shape(id));
        }
        all
    }

    pub fn boxed(&mut self, id: NodeId) -> Option<Boxed> {
        if !self.is_shown(id) {
            return None;
        }
        // The shapes of a drawing have no boxes, but there is something around each.
        self.outside.boxed(id).or_else(|| {
            let placed = self.around_shape(id)?;
            Some(Boxed {
                border: placed,
                placed,
                ..Boxed::default()
            })
        })
    }

    fn is_root(&self, id: NodeId) -> bool {
        self.first_element(self.document_node()) == Some(id)
    }

    /// How far a box is scrolled and how much of it there is: the page's own for the root.
    fn scrolled(&mut self, id: NodeId) -> (f64, f64) {
        if self.is_root(id) {
            return self.outside.scrolled();
        }
        if let Some([_, at]) = self.overflow(id) {
            return at;
        }
        self.boxed(id).unwrap_or_default().scrolled
    }

    /// See [`super::Outside::overflow`].
    fn overflow(&mut self, id: NodeId) -> Option<[(f64, f64); 2]> {
        let control = ["textarea", "input", "select"];
        (self.is_shown(id) && control.iter().any(|n| self.is_html(id, n)))
            .then(|| self.outside.overflow(id))
            .flatten()
    }

    /// How large what is in a box is, what is not seen of it included.
    fn how_large(&mut self, id: NodeId) -> (f64, f64) {
        let of = self.boxed(id).unwrap_or_default();
        match self.overflow(id) {
            Some([(x, y), _]) => {
                let [.., wide, high] = of.client;
                (wide + x, high + y)
            }
            None => of.contents,
        }
    }

    fn scroll_box(&mut self, id: NodeId, x: Option<f64>, y: Option<f64>, by: bool, pace: Pace) {
        let at = self.scrolled(id);
        let to = |given: Option<f64>, now: f64| match given.filter(|g| g.is_finite()) {
            Some(g) if by => now + g,
            Some(g) => g,
            None => now,
        };
        let which = (!self.is_root(id)).then_some(id);
        if self.is_shown(id) {
            self.outside.scroll(which, to(x, at.0), to(y, at.1), pace);
        }
    }

    pub fn rect(&mut self, r: [f64; 4]) -> H<host::DOMRect> {
        let (i, g) = self.things.add(Thing::Rect(r));
        rt::Handle::new(i, g)
    }

    /// Where markup goes that is put next to an element: the parent, and what it is before.
    fn next_to(&mut self, id: NodeId, place: &str) -> R<Option<(NodeId, Option<NodeId>)>> {
        let sides = self.look(id, |n| (n.parent(), n.first_child(), n.next_sibling()))?;
        let (parent, first, next) = sides;
        Ok(match place.to_ascii_lowercase().as_str() {
            "beforebegin" => parent.map(|p| (p, Some(id))),
            "afterbegin" => Some((id, first)),
            "beforeend" => Some((id, None)),
            "afterend" => parent.map(|p| (p, next)),
            _ => return dom("SyntaxError", &format!("'{place}' is not a place")),
        })
    }
}

fn whole(n: f64) -> i32 {
    n.round() as i32
}

impl host::ElementHost for Page {
    fn get_animations(
        &mut self,
        this: H<Element>,
        options: Option<rt::ScriptValue>,
    ) -> R<Vec<H<host::Animation>>> {
        let id = self.node(this)?;
        // `{subtree: true}` is the only thing that they can say.
        Ok(self.animations_of(Some(id), options.is_some()))
    }

    fn get_html(&mut self, this: H<Element>, _: Option<rt::ScriptValue>) -> R<String> {
        self.inner_html(this)
    }

    fn current_css_zoom(&mut self, _: H<Element>) -> R<f64> {
        // The `zoom` property is not followed, so nothing is larger by it.
        Ok(1.0)
    }

    fn set_html_unsafe(&mut self, this: H<Element>, html: String) -> R<()> {
        let id = self.node(this)?;
        let made = self.fragment_with(id, &html, true)?;
        let into = self.arena.borrow().template_contents(id).unwrap_or(id);
        self.replace_all(into, Some(made))
    }

    fn attach_shadow(
        &mut self,
        this: H<Element>,
        init: host::ShadowRootInit,
    ) -> R<H<host::ShadowRoot>> {
        self.hang_shadow(this, &init)
    }

    fn shadow_root(&mut self, this: H<Element>) -> R<Option<H<host::ShadowRoot>>> {
        self.open_shadow(this)
    }

    fn assigned_slot(&mut self, this: H<Element>) -> R<Option<H<host::HTMLSlotElement>>> {
        self.slot_of_element(this)
    }

    fn namespace_uri(&mut self, this: H<Element>) -> R<Option<String>> {
        let id = self.node(this)?;
        let ns = self.look(id, |n| n.element_name().map(|e| e.ns.to_string()))?;
        Ok(ns.filter(|n| !n.is_empty()))
    }

    fn prefix(&mut self, this: H<Element>) -> R<Option<String>> {
        let id = self.node(this)?;
        self.look(id, |n| Some(n.element_name()?.prefix.as_ref()?.to_string()))
    }

    fn local_name(&mut self, this: H<Element>) -> R<String> {
        let id = self.node(this)?;
        let name = self.look(id, |n| n.element_name().map(|e| e.local.to_string()))?;
        Ok(name.unwrap_or_default())
    }

    fn tag_name(&mut self, this: H<Element>) -> R<String> {
        let id = self.node(this)?;
        let name = self.look(id, |n| n.element_name().map(tag_name))?;
        Ok(name.unwrap_or_default())
    }

    fn id(&mut self, this: H<Element>) -> R<String> {
        self.plain(this, "id")
    }

    fn set_id(&mut self, this: H<Element>, value: String) -> R<()> {
        self.set_plain(this, "id", &value)
    }

    fn class_name(&mut self, this: H<Element>) -> R<String> {
        self.plain(this, "class")
    }

    fn set_class_name(&mut self, this: H<Element>, value: String) -> R<()> {
        self.set_plain(this, "class", &value)
    }

    fn class_list(&mut self, this: H<Element>) -> R<H<host::DOMTokenList>> {
        Ok(Kind::Classes.on(self.node(this)?))
    }

    fn slot(&mut self, this: H<Element>) -> R<String> {
        self.plain(this, "slot")
    }

    fn set_slot(&mut self, this: H<Element>, value: String) -> R<()> {
        self.set_plain(this, "slot", &value)
    }

    fn attributes(&mut self, this: H<Element>) -> R<H<host::NamedNodeMap>> {
        Ok(Kind::Attributes.on(self.node(this)?))
    }

    fn scroll_top(&mut self, this: H<Element>) -> R<f64> {
        let id = self.node(this)?;
        Ok(self.scrolled(id).1)
    }

    fn set_scroll_top(&mut self, this: H<Element>, value: f64) -> R<()> {
        let id = self.node(this)?;
        self.scroll_box(id, None, Some(value), false, Pace::Auto);
        Ok(())
    }

    fn scroll_left(&mut self, this: H<Element>) -> R<f64> {
        let id = self.node(this)?;
        Ok(self.scrolled(id).0)
    }

    fn set_scroll_left(&mut self, this: H<Element>, value: f64) -> R<()> {
        let id = self.node(this)?;
        self.scroll_box(id, Some(value), None, false, Pace::Auto);
        Ok(())
    }

    fn scroll_width(&mut self, this: H<Element>) -> R<i32> {
        let id = self.node(this)?;
        let wide = self.how_large(id).0;
        let seen = if self.is_root(id) {
            self.outside.sight().width
        } else {
            0.0
        };
        Ok(whole(wide.max(seen)))
    }

    fn scroll_height(&mut self, this: H<Element>) -> R<i32> {
        let id = self.node(this)?;
        let high = self.how_large(id).1;
        let seen = if self.is_root(id) {
            self.outside.sight().height
        } else {
            0.0
        };
        Ok(whole(high.max(seen)))
    }

    fn client_top(&mut self, this: H<Element>) -> R<i32> {
        let id = self.node(this)?;
        Ok(whole(self.boxed(id).unwrap_or_default().client[1]))
    }

    fn client_left(&mut self, this: H<Element>) -> R<i32> {
        let id = self.node(this)?;
        Ok(whole(self.boxed(id).unwrap_or_default().client[0]))
    }

    fn client_width(&mut self, this: H<Element>) -> R<i32> {
        let id = self.node(this)?;
        if self.is_root(id) {
            return Ok(whole(self.outside.sight().width));
        }
        Ok(whole(self.boxed(id).unwrap_or_default().client[2]))
    }

    fn client_height(&mut self, this: H<Element>) -> R<i32> {
        let id = self.node(this)?;
        if self.is_root(id) {
            return Ok(whole(self.outside.sight().height));
        }
        Ok(whole(self.boxed(id).unwrap_or_default().client[3]))
    }

    fn inner_html(&mut self, this: H<Element>) -> R<String> {
        let id = self.node(this)?;
        Ok(px_dom::html_of(&self.arena.borrow(), id))
    }

    fn set_inner_html(&mut self, this: H<Element>, value: String) -> R<()> {
        let id = self.node(this)?;
        let made = self.fragment_of(id, &value)?;
        let into = self.arena.borrow().template_contents(id).unwrap_or(id);
        self.replace_all(into, Some(made))
    }

    fn outer_html(&mut self, this: H<Element>) -> R<String> {
        let id = self.node(this)?;
        Ok(px_dom::outer_html_of(&self.arena.borrow(), id))
    }

    fn set_outer_html(&mut self, this: H<Element>, value: String) -> R<()> {
        let id = self.node(this)?;
        let Some(parent) = self.parent_of(id) else {
            return Ok(());
        };
        if self.is_document(parent) {
            return dom(
                "NoModificationAllowedError",
                "the root element cannot be replaced",
            );
        }
        let made = self.fragment_of(parent, &value)?;
        self.replace(parent, made, id)
    }

    fn previous_element_sibling(&mut self, this: H<Element>) -> R<Option<H<Element>>> {
        let id = self.node(this)?;
        let first = self.look(id, Node::prev_sibling)?;
        Ok(self.element_from(first, Node::prev_sibling).map(on))
    }

    fn next_element_sibling(&mut self, this: H<Element>) -> R<Option<H<Element>>> {
        let id = self.node(this)?;
        let first = self.look(id, Node::next_sibling)?;
        Ok(self.element_from(first, Node::next_sibling).map(on))
    }

    fn has_attributes(&mut self, this: H<Element>) -> R<bool> {
        let id = self.node(this)?;
        Ok(!self.attribute_names_of(id).is_empty())
    }

    fn get_attribute_names(&mut self, this: H<Element>) -> R<Vec<String>> {
        let id = self.node(this)?;
        let names = self.attribute_names_of(id);
        Ok(names.iter().map(px_dom::qualified).collect())
    }

    fn get_attribute(&mut self, this: H<Element>, name: String) -> R<Option<String>> {
        let id = self.node(this)?;
        let name = self.asked_name(id, &name);
        Ok(self.attribute_of(id, &name))
    }

    fn get_attribute_ns(
        &mut self,
        this: H<Element>,
        namespace: Option<String>,
        local: String,
    ) -> R<Option<String>> {
        let id = self.node(this)?;
        let name = self.find_attribute_ns(id, namespace.as_deref(), &local);
        Ok(name.and_then(|n| self.attribute_named(id, &n)))
    }

    fn set_attribute(&mut self, this: H<Element>, name: String, value: String) -> R<()> {
        let id = self.node(this)?;
        if !is_name(&name) {
            return dom("InvalidCharacterError", &format!("'{name}' is not a name"));
        }
        let full = match self.find_attribute(id, &name) {
            Some(n) => n,
            None => px_dom::name_of("", None, &self.asked_name(id, &name)),
        };
        self.put_attribute(id, full, &value)
    }

    fn set_attribute_ns(
        &mut self,
        this: H<Element>,
        namespace: Option<String>,
        name: String,
        value: String,
    ) -> R<()> {
        let id = self.node(this)?;
        let name = extract(namespace, &name, is_name)?;
        let had = self.find_attribute_ns(id, Some(&name.ns), &name.local);
        self.put_attribute(id, had.unwrap_or(name), &value)
    }

    fn remove_attribute(&mut self, this: H<Element>, name: String) -> R<()> {
        let id = self.node(this)?;
        match self.find_attribute(id, &name) {
            Some(n) => self.drop_attribute(id, &n),
            None => Ok(()),
        }
    }

    fn remove_attribute_ns(
        &mut self,
        this: H<Element>,
        namespace: Option<String>,
        local: String,
    ) -> R<()> {
        let id = self.node(this)?;
        match self.find_attribute_ns(id, namespace.as_deref(), &local) {
            Some(n) => self.drop_attribute(id, &n),
            None => Ok(()),
        }
    }

    fn toggle_attribute(&mut self, this: H<Element>, name: String, force: Option<bool>) -> R<bool> {
        let id = self.node(this)?;
        if !is_name(&name) {
            return dom("InvalidCharacterError", &format!("'{name}' is not a name"));
        }
        let had = self.find_attribute(id, &name);
        let on = force.unwrap_or(had.is_none());
        match (had, on) {
            (Some(n), false) => self.drop_attribute(id, &n)?,
            (None, true) => {
                let name = self.asked_name(id, &name);
                self.put_attribute(id, px_dom::name_of("", None, &name), "")?;
            }
            _ => {}
        }
        Ok(on)
    }

    fn has_attribute(&mut self, this: H<Element>, name: String) -> R<bool> {
        Ok(self.get_attribute(this, name)?.is_some())
    }

    fn has_attribute_ns(
        &mut self,
        this: H<Element>,
        namespace: Option<String>,
        local: String,
    ) -> R<bool> {
        Ok(self.get_attribute_ns(this, namespace, local)?.is_some())
    }

    fn get_attribute_node(&mut self, this: H<Element>, name: String) -> R<Option<H<Attr>>> {
        let id = self.node(this)?;
        let name = self.find_attribute(id, &name);
        Ok(name.map(|n| self.attr_of(id, n)))
    }

    fn get_attribute_node_ns(
        &mut self,
        this: H<Element>,
        namespace: Option<String>,
        local: String,
    ) -> R<Option<H<Attr>>> {
        let id = self.node(this)?;
        let name = self.find_attribute_ns(id, namespace.as_deref(), &local);
        Ok(name.map(|n| self.attr_of(id, n)))
    }

    fn set_attribute_node(&mut self, this: H<Element>, attr: H<Attr>) -> R<Option<H<Attr>>> {
        let id = self.node(this)?;
        self.put_attr(id, attr)
    }

    fn set_attribute_node_ns(&mut self, this: H<Element>, attr: H<Attr>) -> R<Option<H<Attr>>> {
        self.set_attribute_node(this, attr)
    }

    fn remove_attribute_node(&mut self, this: H<Element>, attr: H<Attr>) -> R<H<Attr>> {
        let id = self.node(this)?;
        match self.attr_parts(key(attr)) {
            Some((Some(owner), name, _)) if owner == id => {
                self.drop_attribute(id, &name)?;
                Ok(attr)
            }
            _ => dom("NotFoundError", "the attribute is not this element's"),
        }
    }

    fn closest(&mut self, this: H<Element>, selectors: String) -> R<Option<H<Element>>> {
        let mut at = Some(self.node(this)?);
        while let Some(id) = at {
            match self.outside.matches(id, &selectors) {
                None => return no_selector(&selectors),
                Some(true) => return Ok(Some(on(id))),
                Some(false) => at = self.element_from(self.parent_of(id), |_| None),
            }
        }
        Ok(None)
    }

    fn matches(&mut self, this: H<Element>, selectors: String) -> R<bool> {
        let id = self.node(this)?;
        match self.outside.matches(id, &selectors) {
            Some(m) => Ok(m),
            None => no_selector(&selectors),
        }
    }

    fn webkit_matches_selector(&mut self, this: H<Element>, selectors: String) -> R<bool> {
        self.matches(this, selectors)
    }

    fn get_elements_by_tag_name(
        &mut self,
        this: H<Element>,
        name: String,
    ) -> R<H<host::HTMLCollection>> {
        let id = self.node(this)?;
        Ok(self.live(id, Which::Tag(name), false))
    }

    fn get_elements_by_tag_name_ns(
        &mut self,
        this: H<Element>,
        namespace: Option<String>,
        local: String,
    ) -> R<H<host::HTMLCollection>> {
        let id = self.node(this)?;
        Ok(self.live(id, Which::Name(namespace, local), false))
    }

    fn get_elements_by_class_name(
        &mut self,
        this: H<Element>,
        names: String,
    ) -> R<H<host::HTMLCollection>> {
        let id = self.node(this)?;
        Ok(self.live(id, Which::classes(&names), false))
    }

    fn insert_adjacent_element(
        &mut self,
        this: H<Element>,
        place: String,
        element: H<Element>,
    ) -> R<Option<H<Element>>> {
        let id = self.node(this)?;
        let new = self.node(element)?;
        let Some((parent, before)) = self.next_to(id, &place)? else {
            return Ok(None);
        };
        self.insert(parent, new, before)?;
        Ok(Some(element))
    }

    fn insert_adjacent_text(&mut self, this: H<Element>, place: String, data: String) -> R<()> {
        let id = self.node(this)?;
        if let Some((parent, before)) = self.next_to(id, &place)? {
            let new = self.new_text(&data)?;
            self.insert(parent, new, before)?;
        }
        Ok(())
    }

    fn insert_adjacent_html(&mut self, this: H<Element>, place: String, text: String) -> R<()> {
        let id = self.node(this)?;
        let Some((parent, before)) = self.next_to(id, &place)? else {
            return dom("NoModificationAllowedError", "the element is in nothing");
        };
        if self.is_document(parent) {
            return dom("NoModificationAllowedError", "the element is the root");
        }
        let made = self.fragment_of(parent, &text)?;
        self.insert(parent, made, before)
    }

    fn get_client_rects(&mut self, this: H<Element>) -> R<H<host::DOMRectList>> {
        let id = self.node(this)?;
        let rects = self.rects_of(id);
        let (i, g) = self.things.add(Thing::Rects(rects));
        Ok(rt::Handle::new(i, g))
    }

    fn get_bounding_client_rect(&mut self, this: H<Element>) -> R<H<host::DOMRect>> {
        let id = self.node(this)?;
        let r = self.boxed(id).unwrap_or_default().placed;
        Ok(self.rect(r))
    }

    fn check_visibility(&mut self, this: H<Element>, o: host::CheckVisibilityOptions) -> R<bool> {
        let id = self.node(this)?;
        if !self.is_displayed(id) || self.outside.computed(id, None, "display") == "contents" {
            return Ok(false);
        }
        if (o.check_visibility_css || o.visibility_property)
            && self.outside.computed(id, None, "visibility") != "visible"
        {
            return Ok(false);
        }
        if o.check_opacity || o.opacity_property {
            let mut at = Some(id);
            while let Some(e) = at {
                if self.outside.computed(e, None, "opacity") == "0" {
                    return Ok(false);
                }
                at = self.element_from(self.parent_of(e), |_| None);
            }
        }
        Ok(true)
    }

    fn scroll_into_view(
        &mut self,
        this: H<Element>,
        o: host::BooleanOrScrollIntoViewOptions,
    ) -> R<()> {
        use host::{BooleanOrScrollIntoViewOptions as Given, ScrollLogicalPosition as At};
        let stand = |at: At| match at {
            At::Start => Stand::Start,
            At::Center => Stand::Center,
            At::End => Stand::End,
            At::Nearest => Stand::Nearest,
        };
        let (how, pace) = match o {
            Given::Boolean(true) => ([Stand::Start, Stand::Nearest], Pace::Auto),
            Given::Boolean(false) => ([Stand::End, Stand::Nearest], Pace::Auto),
            Given::ScrollIntoViewOptions(o) => {
                ([stand(o.block), stand(o.inline)], o.parent.behavior.into())
            }
        };
        let id = self.node(this)?;
        if self.is_shown(id) {
            self.outside.scroll_to_show(id, how, pace);
        }
        Ok(())
    }

    fn scroll(&mut self, this: H<Element>, o: host::ScrollToOptions) -> R<()> {
        let id = self.node(this)?;
        self.scroll_box(id, o.left, o.top, false, o.parent.behavior.into());
        Ok(())
    }

    fn scroll_1(&mut self, this: H<Element>, x: f64, y: f64) -> R<()> {
        let id = self.node(this)?;
        self.scroll_box(id, Some(x), Some(y), false, Pace::Auto);
        Ok(())
    }

    fn scroll_to(&mut self, this: H<Element>, o: host::ScrollToOptions) -> R<()> {
        host::ElementHost::scroll(self, this, o)
    }

    fn scroll_to_1(&mut self, this: H<Element>, x: f64, y: f64) -> R<()> {
        host::ElementHost::scroll_1(self, this, x, y)
    }

    fn scroll_by(&mut self, this: H<Element>, o: host::ScrollToOptions) -> R<()> {
        let id = self.node(this)?;
        self.scroll_box(id, o.left, o.top, true, o.parent.behavior.into());
        Ok(())
    }

    fn scroll_by_1(&mut self, this: H<Element>, x: f64, y: f64) -> R<()> {
        let id = self.node(this)?;
        self.scroll_box(id, Some(x), Some(y), true, Pace::Auto);
        Ok(())
    }

    fn set_pointer_capture(&mut self, this: H<Element>, pointer_id: i32) -> R<()> {
        let id = self.node(this)?;
        if pointer_id != POINTER {
            return dom("NotFoundError", "there is no such pointer");
        }
        if !self.is_connected_node(id) {
            return dom("InvalidStateError", "it is not in the page");
        }
        self.capture.take(id);
        Ok(())
    }

    fn release_pointer_capture(&mut self, this: H<Element>, pointer_id: i32) -> R<()> {
        let id = self.node(this)?;
        if pointer_id != POINTER {
            return dom("NotFoundError", "there is no such pointer");
        }
        self.capture.leave(id);
        Ok(())
    }

    fn has_pointer_capture(&mut self, this: H<Element>, pointer_id: i32) -> R<bool> {
        let id = self.node(this)?;
        Ok(pointer_id == POINTER && self.capture.is_for(id))
    }

    parent_node!(Element);
    child_node!(Element);
}

impl Page {
    /// The value of an attribute, or nothing.
    pub fn plain<T>(&self, this: H<T>, name: &str) -> R<String> {
        let id = self.node(this)?;
        Ok(self.attribute_of(id, name).unwrap_or_default())
    }

    pub fn set_plain<T>(&mut self, this: H<T>, name: &str, value: &str) -> R<()> {
        let id = self.node(this)?;
        self.put_attribute(id, px_dom::name_of("", None, name), value)
    }

    pub fn drop_plain<T>(&mut self, this: H<T>, name: &str) -> R<()> {
        let id = self.node(this)?;
        self.drop_attribute(id, &px_dom::name_of("", None, name))
    }

    /// Set an attribute that is there or not.
    pub fn set_flag<T>(&mut self, this: H<T>, name: &str, on: bool) -> R<()> {
        if on {
            self.set_plain(this, name, "")
        } else {
            self.drop_plain(this, name)
        }
    }
}

impl host::NamedNodeMapHost for Page {
    fn length(&mut self, this: H<host::NamedNodeMap>) -> R<u32> {
        let id = self.node(this)?;
        Ok(length(self.attribute_names_of(id).len()))
    }

    fn item(&mut self, this: H<host::NamedNodeMap>, index: u32) -> R<Option<H<Attr>>> {
        let id = self.node(this)?;
        let name = self.attribute_names_of(id).into_iter().nth(index as usize);
        Ok(name.map(|n| self.attr_of(id, n)))
    }

    fn get_named_item(&mut self, this: H<host::NamedNodeMap>, name: String) -> R<Option<H<Attr>>> {
        let id = self.node(this)?;
        host::ElementHost::get_attribute_node(self, on(id), name)
    }

    fn get_named_item_ns(
        &mut self,
        this: H<host::NamedNodeMap>,
        namespace: Option<String>,
        local: String,
    ) -> R<Option<H<Attr>>> {
        let id = self.node(this)?;
        host::ElementHost::get_attribute_node_ns(self, on(id), namespace, local)
    }

    fn set_named_item(&mut self, this: H<host::NamedNodeMap>, attr: H<Attr>) -> R<Option<H<Attr>>> {
        let id = self.node(this)?;
        self.put_attr(id, attr)
    }

    fn set_named_item_ns(
        &mut self,
        this: H<host::NamedNodeMap>,
        attr: H<Attr>,
    ) -> R<Option<H<Attr>>> {
        self.set_named_item(this, attr)
    }

    fn remove_named_item(&mut self, this: H<host::NamedNodeMap>, name: String) -> R<H<Attr>> {
        let found = self.get_named_item(this, name)?;
        self.remove_found(this, found)
    }

    fn remove_named_item_ns(
        &mut self,
        this: H<host::NamedNodeMap>,
        namespace: Option<String>,
        local: String,
    ) -> R<H<Attr>> {
        let found = self.get_named_item_ns(this, namespace, local)?;
        self.remove_found(this, found)
    }
}

impl Page {
    fn remove_found(&mut self, this: H<host::NamedNodeMap>, found: Option<H<Attr>>) -> R<H<Attr>> {
        let id = self.node(this)?;
        match found {
            Some(a) => host::ElementHost::remove_attribute_node(self, on(id), a),
            None => dom("NotFoundError", "there is no such attribute"),
        }
    }

    fn attr_name(&self, this: H<Attr>) -> R<QualName> {
        let parts = self.attr_parts(key(this));
        parts.map(|p| p.1).ok_or(rt::HostError::Stale)
    }
}

pub(crate) fn attribute_names(p: &mut Page, this: H<host::NamedNodeMap>) -> R<Vec<String>> {
    let id = p.node(this)?;
    host::ElementHost::get_attribute_names(p, on(id))
}

impl host::AttrHost for Page {
    fn namespace_uri(&mut self, this: H<Attr>) -> R<Option<String>> {
        let ns = self.attr_name(this)?.ns.to_string();
        Ok(Some(ns).filter(|n| !n.is_empty()))
    }

    fn prefix(&mut self, this: H<Attr>) -> R<Option<String>> {
        Ok(self.attr_name(this)?.prefix.map(|p| p.to_string()))
    }

    fn local_name(&mut self, this: H<Attr>) -> R<String> {
        Ok(self.attr_name(this)?.local.to_string())
    }

    fn name(&mut self, this: H<Attr>) -> R<String> {
        Ok(px_dom::qualified(&self.attr_name(this)?))
    }

    fn value(&mut self, this: H<Attr>) -> R<String> {
        let parts = self.attr_parts(key(this));
        parts.map(|p| p.2).ok_or(rt::HostError::Stale)
    }

    fn set_value(&mut self, this: H<Attr>, new: String) -> R<()> {
        match self.attr_parts(key(this)) {
            Some((Some(owner), name, _)) => self.put_attribute(owner, name, &new),
            Some(_) => {
                if let Some(Thing::Attr { value, .. }) = self.things.get_mut(key(this)) {
                    *value = new;
                }
                Ok(())
            }
            None => Err(rt::HostError::Stale),
        }
    }

    fn owner_element(&mut self, this: H<Attr>) -> R<Option<H<Element>>> {
        Ok(self.attr_parts(key(this)).and_then(|p| p.0).map(on))
    }

    fn specified(&mut self, _: H<Attr>) -> R<bool> {
        Ok(true)
    }
}

// ---- lists of words ---------------------------------------------------------

/// The words of a list, each once.
pub(crate) fn words(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in text.split([' ', '\t', '\n', '\x0C', '\r']) {
        if !w.is_empty() && !out.iter().any(|o| o == w) {
            out.push(w.to_owned());
        }
    }
    out
}

fn check_token(token: &str) -> R<()> {
    if token.is_empty() {
        return dom("SyntaxError", "the word is empty");
    }
    if token.contains([' ', '\t', '\n', '\x0C', '\r']) {
        return dom("InvalidCharacterError", "the word has a space in it");
    }
    Ok(())
}

impl Page {
    fn token_attribute(&self, this: H<host::DOMTokenList>) -> R<(NodeId, &'static str)> {
        let kind = Kind::of(this.index());
        let name = super::TOKENS.iter().find(|t| Some(t.0) == kind);
        match name {
            Some((_, name)) => Ok((self.node(this)?, name)),
            None => Err(rt::HostError::Stale),
        }
    }

    fn tokens(&self, this: H<host::DOMTokenList>) -> R<Vec<String>> {
        let (id, name) = self.token_attribute(this)?;
        Ok(words(&self.attribute_of(id, name).unwrap_or_default()))
    }

    fn set_tokens(&mut self, this: H<host::DOMTokenList>, tokens: &[String]) -> R<()> {
        let (id, name) = self.token_attribute(this)?;
        if tokens.is_empty() && self.attribute_of(id, name).is_none() {
            return Ok(());
        }
        self.put_attribute(id, px_dom::name_of("", None, name), &tokens.join(" "))
    }
}

impl host::DOMTokenListHost for Page {
    fn length(&mut self, this: H<host::DOMTokenList>) -> R<u32> {
        Ok(length(self.tokens(this)?.len()))
    }

    fn value(&mut self, this: H<host::DOMTokenList>) -> R<String> {
        let (id, name) = self.token_attribute(this)?;
        Ok(self.attribute_of(id, name).unwrap_or_default())
    }

    fn set_value(&mut self, this: H<host::DOMTokenList>, value: String) -> R<()> {
        let (id, name) = self.token_attribute(this)?;
        self.put_attribute(id, px_dom::name_of("", None, name), &value)
    }

    fn item(&mut self, this: H<host::DOMTokenList>, index: u32) -> R<Option<String>> {
        Ok(self.tokens(this)?.into_iter().nth(index as usize))
    }

    fn contains(&mut self, this: H<host::DOMTokenList>, token: String) -> R<bool> {
        Ok(self.tokens(this)?.contains(&token))
    }

    fn add(&mut self, this: H<host::DOMTokenList>, tokens: Vec<String>) -> R<()> {
        tokens.iter().try_for_each(|t| check_token(t))?;
        let mut all = self.tokens(this)?;
        for t in tokens {
            if !all.contains(&t) {
                all.push(t);
            }
        }
        self.set_tokens(this, &all)
    }

    fn remove(&mut self, this: H<host::DOMTokenList>, tokens: Vec<String>) -> R<()> {
        tokens.iter().try_for_each(|t| check_token(t))?;
        let mut all = self.tokens(this)?;
        all.retain(|t| !tokens.contains(t));
        self.set_tokens(this, &all)
    }

    fn toggle(
        &mut self,
        this: H<host::DOMTokenList>,
        token: String,
        force: Option<bool>,
    ) -> R<bool> {
        check_token(&token)?;
        let had = self.tokens(this)?.contains(&token);
        let on = force.unwrap_or(!had);
        match (had, on) {
            (true, false) => host::DOMTokenListHost::remove(self, this, vec![token])?,
            (false, true) => self.add(this, vec![token])?,
            _ => {}
        }
        Ok(on)
    }

    fn replace(&mut self, this: H<host::DOMTokenList>, token: String, new: String) -> R<bool> {
        check_token(&token)?;
        check_token(&new)?;
        let mut all = self.tokens(this)?;
        let Some(at) = all.iter().position(|t| *t == token) else {
            return Ok(false);
        };
        if let Some(slot) = all.get_mut(at) {
            *slot = new;
        }
        self.set_tokens(this, &words(&all.join(" ")))?;
        Ok(true)
    }

    fn supports(&mut self, this: H<host::DOMTokenList>, token: String) -> R<bool> {
        let known: &[&str] = match self.token_attribute(this)?.1 {
            "rel" => &["noreferrer", "noopener", "stylesheet", "icon"],
            "sandbox" => &[
                "allow-downloads",
                "allow-forms",
                "allow-modals",
                "allow-popups",
                "allow-popups-to-escape-sandbox",
                "allow-same-origin",
                "allow-scripts",
                "allow-top-navigation",
                "allow-top-navigation-by-user-activation",
            ],
            _ => {
                return Err(rt::HostError::Type(
                    "the list does not say which words it knows".to_owned(),
                ));
            }
        };
        Ok(known.contains(&token.to_ascii_lowercase().as_str()))
    }

    fn iterable_entry(&mut self, this: H<host::DOMTokenList>, index: u32) -> R<Option<String>> {
        host::DOMTokenListHost::item(self, this, index)
    }
}

// ---- dataset ----------------------------------------------------------------

/// `data-one-two` for `oneTwo`.
fn data_attribute(name: &str) -> R<String> {
    let mut out = String::from("data-");
    let mut chars = name.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '-' && chars.peek().is_some_and(char::is_ascii_lowercase) {
            return dom("SyntaxError", "a hyphen cannot come before a small letter");
        }
        if c.is_ascii_uppercase() {
            out.push('-');
        }
        out.push(c.to_ascii_lowercase());
    }
    if !is_name(&out) {
        return dom("InvalidCharacterError", &format!("'{name}' is not a name"));
    }
    Ok(out)
}

/// `oneTwo` for `data-one-two`, when it is one.
fn data_name(attribute: &str) -> Option<String> {
    let rest = attribute.strip_prefix("data-")?;
    if rest.contains(|c: char| c.is_ascii_uppercase()) {
        return None;
    }
    let mut out = String::new();
    let mut chars = rest.chars().peekable();
    while let Some(c) = chars.next() {
        match chars.peek() {
            Some(n) if c == '-' && n.is_ascii_lowercase() => {
                out.push(n.to_ascii_uppercase());
                chars.next();
            }
            _ => out.push(c),
        }
    }
    Some(out)
}

pub(crate) fn data_names(p: &mut Page, this: H<host::DOMStringMap>) -> R<Vec<String>> {
    let id = p.node(this)?;
    let names = p.attribute_names_of(id);
    Ok(names
        .iter()
        .filter_map(|n| data_name(&px_dom::qualified(n)))
        .collect())
}

impl host::DOMStringMapHost for Page {
    fn anonymous_getter(&mut self, this: H<host::DOMStringMap>, name: String) -> R<String> {
        // What can be no name of any is none.
        data_attribute(&name).map_or(Ok(String::new()), |a| self.plain(this, &a))
    }

    fn anonymous_setter(
        &mut self,
        this: H<host::DOMStringMap>,
        name: String,
        value: String,
    ) -> R<()> {
        self.set_plain(this, &data_attribute(&name)?, &value)
    }

    fn anonymous_deleter(&mut self, this: H<host::DOMStringMap>, name: String) -> R<()> {
        data_attribute(&name).map_or(Ok(()), |a| self.drop_plain(this, &a))
    }
}

// ---- rectangles -------------------------------------------------------------

impl Page {
    fn rect_of<T>(&self, this: H<T>) -> R<[f64; 4]> {
        match self.things.get(key(this)) {
            Some(Thing::Rect(r)) => Ok(*r),
            _ => Err(rt::HostError::Stale),
        }
    }
}

impl host::DOMRectReadOnlyHost for Page {
    fn construct(&mut self, x: f64, y: f64, w: f64, h: f64) -> R<H<host::DOMRectReadOnly>> {
        let (i, g) = self.things.add(Thing::Rect([x, y, w, h]));
        Ok(rt::Handle::new(i, g))
    }

    fn x(&mut self, this: H<host::DOMRectReadOnly>) -> R<f64> {
        self.rect_of(this).map(|[x, ..]| x)
    }

    fn y(&mut self, this: H<host::DOMRectReadOnly>) -> R<f64> {
        self.rect_of(this).map(|[_, y, ..]| y)
    }

    fn width(&mut self, this: H<host::DOMRectReadOnly>) -> R<f64> {
        self.rect_of(this).map(|[_, _, w, _]| w)
    }

    fn height(&mut self, this: H<host::DOMRectReadOnly>) -> R<f64> {
        self.rect_of(this).map(|[_, _, _, h]| h)
    }

    fn top(&mut self, this: H<host::DOMRectReadOnly>) -> R<f64> {
        self.rect_of(this).map(|[_, y, _, h]| y.min(y + h))
    }

    fn right(&mut self, this: H<host::DOMRectReadOnly>) -> R<f64> {
        self.rect_of(this).map(|[x, _, w, _]| x.max(x + w))
    }

    fn bottom(&mut self, this: H<host::DOMRectReadOnly>) -> R<f64> {
        self.rect_of(this).map(|[_, y, _, h]| y.max(y + h))
    }

    fn left(&mut self, this: H<host::DOMRectReadOnly>) -> R<f64> {
        self.rect_of(this).map(|[x, _, w, _]| x.min(x + w))
    }
}

impl host::DOMRectHost for Page {
    fn construct(&mut self, x: f64, y: f64, w: f64, h: f64) -> R<H<host::DOMRect>> {
        Ok(self.rect([x, y, w, h]))
    }
}

impl host::DOMRectListHost for Page {
    fn length(&mut self, this: H<host::DOMRectList>) -> R<u32> {
        match self.things.get(key(this)) {
            Some(Thing::Rects(r)) => Ok(length(r.len())),
            _ => Err(rt::HostError::Stale),
        }
    }

    fn item(&mut self, this: H<host::DOMRectList>, index: u32) -> R<Option<H<host::DOMRect>>> {
        let r = match self.things.get(key(this)) {
            Some(Thing::Rects(r)) => r.get(index as usize).copied(),
            _ => return Err(rt::HostError::Stale),
        };
        Ok(r.map(|r| self.rect(r)))
    }
}
