//! Lists of nodes: those that are always as the page is, and those that stay.

use std::collections::HashSet;
use std::rc::Rc;

use px_dom::{Arena, By, HTML, Node, NodeId};

use super::document::html_name;
use super::element::words;
use super::host::{self, HTMLElementOrLong, HTMLOptionElementOrHTMLOptGroupElement, rt};
use super::node::length;
use super::things::{Thing, Which};
use super::{H, Key, Kind, Page, R, dom, from_key, key, on};

/// What a name on a window can be of.
pub(super) type Named = host::FramedWindowOrElementOrHTMLCollection;

impl Which {
    pub fn classes(names: &str) -> Which {
        Which::Class(words(names))
    }

    fn has(&self, n: &Node, quirks: bool) -> bool {
        let Some(name) = n.element_name() else {
            return false;
        };
        match self {
            Which::Tag(t) if t == "*" => true,
            Which::Tag(t) if &*name.ns == HTML => px_dom::qualified(name) == t.to_ascii_lowercase(),
            Which::Tag(t) => px_dom::qualified(name) == *t,
            Which::Name(ns, local) => {
                (ns.as_deref() == Some("*") || *name.ns == *ns.as_deref().unwrap_or_default())
                    && (local == "*" || *name.local == **local)
            }
            Which::Class(wanted) => {
                let Some(class) = n.attribute("class").filter(|_| !wanted.is_empty()) else {
                    return false;
                };
                wanted.iter().all(|w| {
                    class
                        .split([' ', '\t', '\n', '\x0C', '\r'])
                        .any(|c| c == w || (quirks && c.eq_ignore_ascii_case(w)))
                })
            }
            Which::OnDocument(wanted) => super::names::has_name(n, wanted),
            Which::OnWindow(wanted) => {
                let wanted = Some(wanted.as_str());
                n.attribute("id") == wanted
                    || (is(n, &["embed", "form", "img", "object"]) && n.attribute("name") == wanted)
            }
            Which::Named(wanted) => {
                &*name.ns == HTML && n.attribute("name") == Some(wanted.as_str())
            }
        }
    }
}

/// What is on the window by its `name`.
const NAMED: &[&str] = &["embed", "form", "frame", "iframe", "img", "object"];

fn is(n: &Node, names: &[&str]) -> bool {
    html_name(n).is_some_and(|l| names.contains(&l))
}

/// The options of a select, which can be in groups.
fn options(arena: &Arena, select: NodeId) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut todo: Vec<NodeId> = arena.child_ids(select).collect();
    todo.reverse();
    while let Some(c) = todo.pop() {
        let Some(n) = arena.get(c) else {
            continue;
        };
        if is(n, &["option"]) {
            out.push(c);
        } else if !is(n, &["select", "datalist", "hr"]) {
            let at = todo.len();
            todo.extend(arena.child_ids(c));
            if let Some(new) = todo.get_mut(at..) {
                new.reverse();
            }
        }
    }
    out
}

/// The rows of a table: those in heads, those in it and its bodies, those in feet.
fn rows(arena: &Arena, table: NodeId) -> Vec<NodeId> {
    let kids = |id: NodeId, names: &'static [&'static str]| {
        arena
            .child_ids(id)
            .filter(move |c| arena.get(*c).is_some_and(|n| is(n, names)))
    };
    let mut out: Vec<NodeId> = kids(table, &["thead"])
        .flat_map(|h| kids(h, &["tr"]))
        .collect();
    for c in kids(table, &["tr", "tbody"]) {
        if arena.get(c).is_some_and(|n| is(n, &["tr"])) {
            out.push(c);
        } else {
            out.extend(kids(c, &["tr"]));
        }
    }
    out.extend(kids(table, &["tfoot"]).flat_map(|h| kids(h, &["tr"])));
    out
}

impl Page {
    pub fn live(&mut self, root: NodeId, which: Which, nodes: bool) -> H<host::HTMLCollection> {
        // The same question has the same list, as long as script has it.
        let question = (root, which.clone(), nodes);
        let known = self.lives.get(&question).copied();
        let k = known.filter(|k| self.things.get(*k).is_some());
        let k = k.unwrap_or_else(|| self.things.add(Thing::Live { root, which, nodes }));
        self.lives.insert(question, k);
        from_key(k)
    }

    /// What is in a list now.
    pub fn list(&mut self, k: Key) -> R<Rc<Vec<NodeId>>> {
        if let Some((version, list)) = self.lists.get(&k)
            && *version == self.version
        {
            return Ok(Rc::clone(list));
        }
        if let Some(Thing::List(l)) = self.things.get(k) {
            return Ok(Rc::new(l.clone()));
        }
        let list = Rc::new(self.make_list(k)?);
        if self.lists.len() > 256 {
            let now = self.version;
            self.lists.retain(|_, (v, _)| *v == now);
        }
        self.lists.insert(k, (self.version, Rc::clone(&list)));
        Ok(list)
    }

    fn make_list(&mut self, k: Key) -> R<Vec<NodeId>> {
        let kind = Kind::of(k.0).ok_or(rt::HostError::Stale)?;
        if kind == Kind::Thing {
            return match self.things.get(k) {
                Some(Thing::Live { root, which, .. }) => {
                    let arena = self.arena.borrow();
                    let all = arena.descendants(*root).filter(|n| n != root);
                    Ok(all
                        .filter(|n| arena.get(*n).is_some_and(|n| which.has(n, self.quirks)))
                        .collect())
                }
                Some(Thing::Radios { form, name }) => {
                    let (form, name) = (*form, name.clone());
                    Ok(self.named_in_form(form, &name))
                }
                _ => Err(rt::HostError::Stale),
            };
        }
        let id = self.node(from_key::<host::NodeList>(k))?;
        if kind == Kind::Elements {
            return Ok(self.controls_of(id));
        }
        if kind == Kind::SelectedOptions {
            let all = options(&self.arena.borrow(), id);
            let chosen = self.chosen(id);
            let mut out = Vec::new();
            for (i, o) in all.into_iter().enumerate() {
                if chosen.contains(&i) {
                    out.push(o);
                }
            }
            return Ok(out);
        }
        let arena = self.arena.borrow();
        let inside = |names: &[&str]| -> Vec<NodeId> {
            arena
                .descendants(id)
                .filter(|n| *n != id && arena.get(*n).is_some_and(|n| is(n, names)))
                .collect()
        };
        let direct = |names: &[&str]| -> Vec<NodeId> {
            arena
                .child_ids(id)
                .filter(|n| arena.get(*n).is_some_and(|n| is(n, names)))
                .collect()
        };
        Ok(match kind {
            Kind::ChildNodes => arena.child_ids(id).collect(),
            Kind::Children => arena
                .child_ids(id)
                .filter(|c| arena.get(*c).is_some_and(Node::is_element))
                .collect(),
            Kind::Images => inside(&["img"]),
            Kind::Embeds => inside(&["embed"]),
            Kind::Forms => inside(&["form"]),
            Kind::Scripts => inside(&["script"]),
            Kind::Areas => inside(&["area"]),
            Kind::DataOptions => inside(&["option"]),
            Kind::Anchors => {
                let mut l = inside(&["a"]);
                l.retain(|n| arena.attribute(*n, "name").is_some());
                l
            }
            Kind::Links => {
                let mut l = inside(&["a", "area"]);
                l.retain(|n| arena.attribute(*n, "href").is_some());
                l
            }
            Kind::Options => options(&arena, id),
            Kind::Rows if arena.get(id).is_some_and(|n| is(n, &["table"])) => rows(&arena, id),
            Kind::Rows => direct(&["tr"]),
            Kind::Cells => direct(&["td", "th"]),
            Kind::Bodies => direct(&["tbody"]),
            _ => return Err(rt::HostError::Stale),
        })
    }

    /// The names by which script can ask for what is in a list.
    pub fn names_in(&mut self, k: Key) -> R<Vec<String>> {
        let list = self.list(k)?;
        let arena = self.arena.borrow();
        let mut out: Vec<String> = Vec::new();
        for n in list.iter().filter_map(|id| arena.get(*id)) {
            let name = n.attribute("name").filter(|_| html_name(n).is_some());
            for w in [n.attribute("id"), name].into_iter().flatten() {
                if !w.is_empty() && !out.iter().any(|o| o == w) {
                    out.push(w.to_owned());
                }
            }
        }
        Ok(out)
    }

    fn named_item_in(&mut self, k: Key, wanted: &str) -> R<Option<NodeId>> {
        if wanted.is_empty() {
            return Ok(None);
        }
        let list = self.list(k)?;
        let arena = self.arena.borrow();
        Ok(list.iter().copied().find(|id| {
            arena.get(*id).is_some_and(|n| {
                n.attribute("id") == Some(wanted)
                    || (html_name(n).is_some() && n.attribute("name") == Some(wanted))
            })
        }))
    }

    fn named_in_form(&mut self, form: NodeId, name: &str) -> Vec<NodeId> {
        let mut all = self.controls_of(form);
        let arena = self.arena.borrow();
        all.retain(|c| {
            arena.attribute(*c, "id") == Some(name) || arena.attribute(*c, "name") == Some(name)
        });
        all
    }

    /// What a name is for that nothing else on the window has: an element with that `id`,
    /// or one of some kinds with that `name` (HTML, "named access on the Window object").
    pub fn named_on_window(&mut self, name: &str) -> R<Option<Named>> {
        let (frame, all) = {
            let mut arena = self.arena.borrow_mut();
            let mut ids = arena.named(By::Id, name);
            let mut named = arena.named(By::Name, name);
            named.retain(|n| arena.get(*n).is_some_and(|n| is(n, NAMED)));
            let is_frame = |n: &NodeId| arena.get(*n).is_some_and(|n| n.is_frame());
            // By its number, or by its name, which comes before what anything else has.
            let number = name.parse().ok().filter(|n: &usize| n.to_string() == name);
            let numbered = number.and_then(|at| {
                let mut all = arena.descendants(arena.document()).filter(is_frame);
                all.nth(at)
            });
            let frame = numbered.or_else(|| named.iter().copied().find(is_frame));
            named.retain(|n| !ids.contains(n));
            ids.extend(named);
            (frame, ids)
        };
        if let Some(f) = frame {
            self.reach(f, false);
            return Ok(self.window_in(f).map(Named::FramedWindow));
        }
        Ok(match all.as_slice() {
            _ if name.is_empty() => None,
            [] => None,
            [one] => Some(Named::Element(on(*one))),
            _ => {
                let which = Which::OnWindow(name.to_owned());
                let list = self.live(self.document_node(), which, false);
                Some(Named::HTMLCollection(list))
            }
        })
    }

    pub fn names_on_window(&mut self) -> R<Vec<String>> {
        let arena = self.arena.borrow();
        let mut names = Vec::new();
        let mut frames = 0usize;
        for id in arena.descendants(arena.document()) {
            let Some(n) = arena.get(id) else {
                continue;
            };
            if n.is_frame() {
                names.push(frames.to_string());
                frames += 1;
            }
            let given = n.attribute("name").filter(|_| is(n, NAMED));
            let own = n.attribute("id");
            let all = [own, given].into_iter().flatten();
            names.extend(all.filter(|w| !w.is_empty()).map(str::to_owned));
        }
        let mut seen = HashSet::new();
        names.retain(|n| seen.insert(n.clone()));
        Ok(names)
    }

    /// The control of a form with a name, or the list of them when there are several.
    pub fn named_control(
        &mut self,
        form: NodeId,
        name: &str,
    ) -> R<Option<host::RadioNodeListOrElement>> {
        let found = self.named_in_form(form, name);
        Ok(match found.as_slice() {
            [] => None,
            [one] => Some(host::RadioNodeListOrElement::Element(on(*one))),
            _ => {
                let name = name.to_owned();
                let k = self.things.add(Thing::Radios { form, name });
                Some(host::RadioNodeListOrElement::RadioNodeList(from_key(k)))
            }
        })
    }
}

impl host::NodeListHost for Page {
    fn length(&mut self, this: H<host::NodeList>) -> R<u32> {
        Ok(length(self.list(key(this))?.len()))
    }

    fn item(&mut self, this: H<host::NodeList>, index: u32) -> R<Option<H<host::Node>>> {
        Ok(self.list(key(this))?.get(index as usize).copied().map(on))
    }

    fn iterable_entry(&mut self, this: H<host::NodeList>, index: u32) -> R<Option<H<host::Node>>> {
        host::NodeListHost::item(self, this, index)
    }
}

impl host::HTMLCollectionHost for Page {
    fn length(&mut self, this: H<host::HTMLCollection>) -> R<u32> {
        Ok(length(self.list(key(this))?.len()))
    }

    fn item(&mut self, this: H<host::HTMLCollection>, index: u32) -> R<Option<H<host::Element>>> {
        Ok(self.list(key(this))?.get(index as usize).copied().map(on))
    }

    fn named_item(
        &mut self,
        this: H<host::HTMLCollection>,
        name: String,
    ) -> R<Option<H<host::Element>>> {
        Ok(self.named_item_in(key(this), &name)?.map(on))
    }
}

impl host::HTMLFormControlsCollectionHost for Page {
    fn named_item(
        &mut self,
        this: H<host::HTMLFormControlsCollection>,
        name: String,
    ) -> R<Option<host::RadioNodeListOrElement>> {
        if name.is_empty() {
            return Ok(None);
        }
        let form = self.node(this)?;
        self.named_control(form, &name)
    }
}

impl host::RadioNodeListHost for Page {
    fn value(&mut self, this: H<host::RadioNodeList>) -> R<String> {
        for c in self.list(key(this))?.iter() {
            if self.is_radio(*c) && self.is_on(*c) {
                let value = self.attribute_of(*c, "value");
                return Ok(value.unwrap_or_else(|| "on".to_owned()));
            }
        }
        Ok(String::new())
    }

    fn set_value(&mut self, this: H<host::RadioNodeList>, value: String) -> R<()> {
        for c in self.list(key(this))?.iter() {
            let own = self.attribute_of(*c, "value");
            if self.is_radio(*c) && own.as_deref().unwrap_or("on") == value {
                self.turn(*c, true);
                break;
            }
        }
        Ok(())
    }
}

impl host::HTMLOptionsCollectionHost for Page {
    fn selected_index(&mut self, this: H<host::HTMLOptionsCollection>) -> R<i32> {
        let id = self.node(this)?;
        host::HTMLSelectElementHost::selected_index(self, on(id))
    }

    fn set_selected_index(&mut self, this: H<host::HTMLOptionsCollection>, value: i32) -> R<()> {
        let id = self.node(this)?;
        host::HTMLSelectElementHost::set_selected_index(self, on(id), value)
    }

    fn anonymous_setter(
        &mut self,
        this: H<host::HTMLOptionsCollection>,
        index: u32,
        option: Option<H<host::HTMLOptionElement>>,
    ) -> R<()> {
        let id = self.node(this)?;
        self.set_option(id, index, option)
    }

    fn add(
        &mut self,
        this: H<host::HTMLOptionsCollection>,
        element: HTMLOptionElementOrHTMLOptGroupElement,
        before: Option<HTMLElementOrLong>,
    ) -> R<()> {
        let id = self.node(this)?;
        self.add_option(id, element, before)
    }

    fn remove(&mut self, this: H<host::HTMLOptionsCollection>, index: i32) -> R<()> {
        let id = self.node(this)?;
        self.remove_option(id, index)
    }
}

/// The most options script can ask for with a number.
const MOST_OPTIONS: u32 = 100_000;

impl Page {
    pub fn options_of(&mut self, select: NodeId) -> R<Rc<Vec<NodeId>>> {
        self.list(key::<host::HTMLCollection>(Kind::Options.on(select)))
    }

    pub fn set_option(
        &mut self,
        select: NodeId,
        index: u32,
        option: Option<H<host::HTMLOptionElement>>,
    ) -> R<()> {
        let Some(option) = option else {
            return self.remove_option(select, i32::try_from(index).unwrap_or(-1));
        };
        let new = self.node(option)?;
        let there = length(self.options_of(select)?.len());
        if index < there {
            let old = self.options_of(select)?.get(index as usize).copied();
            if let Some(old) = old
                && let Some(parent) = self.parent_of(old)
            {
                return self.replace(parent, new, old);
            }
            return Ok(());
        }
        self.set_option_count(select, index)?;
        self.insert(select, new, None)
    }

    pub fn set_option_count(&mut self, select: NodeId, count: u32) -> R<()> {
        let all = self.options_of(select)?;
        for o in all.iter().skip(count as usize) {
            self.take_out(*o, true)?;
        }
        if count > MOST_OPTIONS {
            return Ok(());
        }
        for _ in length(all.len())..count {
            let o = self.new_html("option")?;
            self.insert(select, o, None)?;
        }
        Ok(())
    }

    pub fn add_option(
        &mut self,
        select: NodeId,
        element: HTMLOptionElementOrHTMLOptGroupElement,
        before: Option<HTMLElementOrLong>,
    ) -> R<()> {
        let new = match element {
            HTMLOptionElementOrHTMLOptGroupElement::HTMLOptionElement(h) => self.node(h)?,
            HTMLOptionElementOrHTMLOptGroupElement::HTMLOptGroupElement(h) => self.node(h)?,
        };
        let before = match before {
            Some(HTMLElementOrLong::HTMLElement(h)) => {
                let b = self.node(h)?;
                if !self.is_in(b, select) || b == select {
                    return dom("NotFoundError", "the element is not in the select");
                }
                Some(b)
            }
            Some(HTMLElementOrLong::Long(i)) => {
                let at = usize::try_from(i).unwrap_or(usize::MAX);
                self.options_of(select)?.get(at).copied()
            }
            None => None,
        };
        let parent = before.and_then(|b| self.parent_of(b)).unwrap_or(select);
        self.insert(parent, new, before)
    }

    pub fn remove_option(&mut self, select: NodeId, index: i32) -> R<()> {
        let at = usize::try_from(index).unwrap_or(usize::MAX);
        match self.options_of(select)?.get(at) {
            Some(o) => self.take_out(*o, true),
            None => Ok(()),
        }
    }
}
