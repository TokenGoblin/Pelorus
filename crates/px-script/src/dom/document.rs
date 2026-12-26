//! Documents: what is in them, and what they make.

use std::collections::HashMap;

use px_dom::{By, HTML, Node, NodeData, NodeId, SVG};

use super::element::{extract, is_element_name, is_name, parent_node, words};
use super::events::Event;
use super::host::{self, Document, NodeOrDomString, rt};
use super::things::{Thing, Which};
use super::write::Writing;
use super::{Ask, H, Kind, Page, R, cast, dom, on, refused};

/// What `createEvent()` makes for each name (DOM), in small letters.
const EVENT_INTERFACES: &[(&str, &str)] = &[
    ("beforeunloadevent", "BeforeUnloadEvent"),
    ("compositionevent", "CompositionEvent"),
    ("customevent", "CustomEvent"),
    ("dragevent", "DragEvent"),
    ("event", "Event"),
    ("events", "Event"),
    ("focusevent", "FocusEvent"),
    ("hashchangeevent", "HashChangeEvent"),
    ("storageevent", "StorageEvent"),
    ("htmlevents", "Event"),
    ("keyboardevent", "KeyboardEvent"),
    ("messageevent", "MessageEvent"),
    ("mouseevent", "MouseEvent"),
    ("mouseevents", "MouseEvent"),
    ("svgevents", "Event"),
    ("uievent", "UIEvent"),
    ("uievents", "UIEvent"),
];

/// What is known of a document that is not the page's own.
#[derive(Clone, Debug)]
pub struct Other {
    /// Whether it is HTML and not XML.
    pub html: bool,
    /// What it says it is.
    pub kind: &'static str,
    /// Where it is from. One that a script began has no address.
    pub address: Option<String>,
    pub quirks: bool,
}

impl Other {
    fn html(address: Option<String>) -> Other {
        Other {
            html: true,
            kind: "text/html",
            address,
            quirks: false,
        }
    }

    pub fn xml(kind: &'static str, address: Option<String>) -> Other {
        Other {
            html: false,
            kind,
            address,
            quirks: false,
        }
    }
}

impl Page {
    /// A new document besides the page's own.
    pub fn new_document(&mut self, other: Other) -> R<NodeId> {
        let id = self.new_fragment()?;
        self.others.insert(id, other);
        Ok(id)
    }

    /// What a copy of the page's own document is.
    pub fn like_the_page(&self) -> Other {
        Other {
            quirks: self.quirks,
            ..Other::html(Some(self.address.clone()))
        }
    }

    /// `id` has been made by this document.
    fn made_by(&mut self, document: H<Document>, id: NodeId) -> R<NodeId> {
        let document = self.node(document)?;
        self.belongs_to(id, document);
        Ok(id)
    }

    /// `<html>` of the page's own document.
    pub fn root(&self) -> Option<NodeId> {
        self.first_element(self.document_node())
    }

    fn in_root(&self, document: NodeId, names: &[&str]) -> Option<NodeId> {
        let root = self
            .first_element(document)
            .filter(|r| self.is_html(*r, "html"))?;
        self.element_children(root)
            .into_iter()
            .find(|c| names.iter().any(|n| self.is_html(*c, n)))
    }

    pub fn body_of(&self, document: NodeId) -> Option<NodeId> {
        self.in_root(document, &["body", "frameset"])
    }

    /// A page that was sent and is kept apart from its site has no cookies, and is told so
    /// (HTML, "document.cookie").
    fn may_have_cookies(&self) -> R<()> {
        if self.origin.is_none() && !self.address.starts_with("file:") {
            return dom("SecurityError", "a page like this one has no cookies");
        }
        Ok(())
    }

    /// The element seen at a point, the shapes of drawings included.
    pub(super) fn seen_at(&mut self, x: f64, y: f64) -> Option<NodeId> {
        let seen = self.outside.at_point(x, y)?;
        Some(self.shape_at(seen, x, y).unwrap_or(seen))
    }

    /// All elements at a point as a tree knows them, the front first and each once.
    pub(super) fn all_seen_at(&mut self, tree: NodeId, x: f64, y: f64) -> Vec<NodeId> {
        let mut out = Vec::new();
        if !self.is_in_sight(x, y) {
            return out;
        }
        for n in self.outside.all_at_point(x, y) {
            let shape = self.shape_at(n, x, y);
            for n in shape.into_iter().chain([n]) {
                let n = self.retarget(n, tree);
                if !out.contains(&n) {
                    out.push(n);
                }
            }
        }
        // The root is there wherever else nothing is.
        let root = self.root();
        out.retain(|n| Some(*n) != root);
        out.extend(root);
        out
    }

    pub fn body_element(&self) -> Option<NodeId> {
        self.body_of(self.document_node())
    }

    /// The first element in a tree with this id.
    pub fn by_id(&mut self, root: NodeId, wanted: &str) -> Option<NodeId> {
        if wanted.is_empty() {
            return None;
        }
        if root != self.document_node() {
            let arena = self.arena.borrow();
            return arena
                .descendants(root)
                .find(|n| arena.attribute(*n, "id") == Some(wanted));
        }
        // Asked again and again with nothing changed, it is not looked for again.
        let known = self.ids.take().filter(|k| k.0 == self.version);
        let (version, mut ids) = known.unwrap_or((self.version, HashMap::new()));
        let found = match ids.get(wanted) {
            Some(found) => *found,
            None => {
                let all = self.arena.borrow_mut().named(By::Id, wanted);
                let found = all.first().copied();
                ids.insert(wanted.to_owned(), found);
                found
            }
        };
        self.ids = Some((version, ids));
        found
    }

    fn title_element(&self, document: NodeId) -> Option<NodeId> {
        let arena = self.arena.borrow();
        let svg = arena
            .child_ids(document)
            .find(|c| arena.get(*c).is_some_and(Node::is_element))
            .filter(|r| {
                let name = arena.get(*r).and_then(Node::element_name);
                name.is_some_and(|n| &*n.ns == SVG)
            });
        if let Some(svg) = svg {
            return arena.child_ids(svg).find(|c| {
                let name = arena.get(*c).and_then(Node::element_name);
                name.is_some_and(|n| &*n.ns == SVG && &*n.local == "title")
            });
        }
        arena
            .descendants(document)
            .find(|n| arena.get(*n).is_some_and(|n| n.is_html("title")))
    }

    /// The page's title, tidied.
    pub fn title_text(&self, document: NodeId) -> String {
        let text = self.title_element(document).map(|t| self.child_text(t));
        words_of(&text.unwrap_or_default())
    }

    fn only(&self, h: H<Document>, kind: Kind) -> R<H<host::HTMLCollection>> {
        Ok(kind.on(self.node(h)?))
    }

    /// The name of an element that is made by script, in small letters in an HTML document.
    fn made(&mut self, document: H<Document>, name: &str) -> R<H<host::Element>> {
        let id = self.node(document)?;
        let html = self.others.get(&id).is_none_or(|o| o.html);
        if !is_element_name(name) {
            return dom("InvalidCharacterError", &format!("'{name}' is not a name"));
        }
        let made = if html {
            self.new_html(&name.to_ascii_lowercase())?
        } else {
            self.new_element(px_dom::name_of("", None, name))?
        };
        self.belongs_to(made, id);
        Ok(on(made))
    }

    fn doctype(&mut self, name: &str, public: &str, system: &str) -> R<NodeId> {
        let made = self.arena.borrow_mut().create(NodeData::Doctype {
            name: name.into(),
            public_id: public.into(),
            system_id: system.into(),
        });
        made.map_err(refused)
    }

    /// A whole document of its own, of text.
    pub fn read_document(&mut self, html: &str, shadows: bool) -> R<NodeId> {
        let options = px_dom::ParseOptions {
            scripting: false,
            shadows,
        };
        let read = px_dom::parse_with(html, options);
        // One that may have them is of no address (HTML, "`parseHTMLUnsafe`").
        let at = (!shadows).then(|| self.address.clone());
        let other = Other {
            quirks: read.is_quirks(),
            ..Other::html(at)
        };
        self.take_document(&read.arena, other)
    }

    /// Make a document that was read one of the page's.
    pub fn take_document(&mut self, read: &px_dom::Arena, other: Other) -> R<NodeId> {
        let to = self.new_document(other)?;
        for c in read.children(read.document()).unwrap_or_default() {
            let mut arena = self.arena.borrow_mut();
            let c = arena.take_from(read, c).map_err(refused)?;
            arena.append_child(to, c).map_err(refused)?;
        }
        // Its scripts have had their turn, wherever they go from here (HTML, "already started").
        self.spent_scripts(to);
        Ok(to)
    }

    fn write_text(&mut self, text: Vec<String>, end: &str) {
        if self.reading && self.write_here(&(text.concat() + end)) {
            return;
        }
        if !self.reading && self.is_written_into() {
            self.write_into(&(text.concat() + end));
            return;
        }
        if !self.reading && self.written.is_empty() {
            self.ask(Ask::Rewrite);
        }
        for t in text {
            self.written.push_str(&t);
        }
        self.written.push_str(end);
    }
}

/// Text with its spaces tidied: none at the ends, one between words.
pub(crate) fn words_of(text: &str) -> String {
    let parts = text.split([' ', '\t', '\n', '\x0C', '\r']);
    parts
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

impl Page {
    fn body_says(&self, this: H<Document>, name: &str) -> R<String> {
        let body = self.body_of(self.node(this)?);
        let said = body.and_then(|b| self.attribute_of(b, name));
        Ok(said.unwrap_or_default())
    }

    fn say_on_body(&mut self, this: H<Document>, name: &str, value: &str) -> R<()> {
        match self.body_of(self.node(this)?) {
            Some(b) => self.put_attribute(b, px_dom::name_of("", None, name), value),
            None => Ok(()),
        }
    }
}

impl host::DocumentHost for Page {
    fn fg_color(&mut self, this: H<Document>) -> R<String> {
        self.body_says(this, "text")
    }

    fn set_fg_color(&mut self, this: H<Document>, value: String) -> R<()> {
        self.say_on_body(this, "text", &value)
    }

    fn link_color(&mut self, this: H<Document>) -> R<String> {
        self.body_says(this, "link")
    }

    fn set_link_color(&mut self, this: H<Document>, value: String) -> R<()> {
        self.say_on_body(this, "link", &value)
    }

    fn vlink_color(&mut self, this: H<Document>) -> R<String> {
        self.body_says(this, "vlink")
    }

    fn set_vlink_color(&mut self, this: H<Document>, value: String) -> R<()> {
        self.say_on_body(this, "vlink", &value)
    }

    fn alink_color(&mut self, this: H<Document>) -> R<String> {
        self.body_says(this, "alink")
    }

    fn set_alink_color(&mut self, this: H<Document>, value: String) -> R<()> {
        self.say_on_body(this, "alink", &value)
    }

    fn bg_color(&mut self, this: H<Document>) -> R<String> {
        self.body_says(this, "bgcolor")
    }

    fn set_bg_color(&mut self, this: H<Document>, value: String) -> R<()> {
        self.say_on_body(this, "bgcolor", &value)
    }

    fn clear(&mut self, _: H<Document>) -> R<()> {
        // Nothing, as the standard has it, and so do the next two.
        Ok(())
    }

    fn parse_html_unsafe(&mut self, html: String) -> R<H<Document>> {
        Ok(on(self.read_document(&html, true)?))
    }

    fn capture_events(&mut self, _: H<Document>) -> R<()> {
        Ok(())
    }

    fn release_events(&mut self, _: H<Document>) -> R<()> {
        Ok(())
    }

    fn query_command_indeterm(&mut self, _: H<Document>, _: String) -> R<bool> {
        Ok(false)
    }

    fn query_command_value(&mut self, _: H<Document>, _: String) -> R<String> {
        Ok(String::new())
    }

    fn timeline(&mut self, _: H<Document>) -> R<H<host::DocumentTimeline>> {
        Ok(Kind::Timeline.only())
    }

    fn get_animations(&mut self, _: H<Document>) -> R<Vec<H<host::Animation>>> {
        Ok(self.animations_of(None, true))
    }

    fn domain(&mut self, _: H<Document>) -> R<String> {
        let address = url::Url::parse(&self.address).ok();
        Ok(address
            .and_then(|a| a.host_str().map(str::to_owned))
            .unwrap_or_default())
    }

    // Pages of other origins do not get to each other, whatever they call themselves.
    fn set_domain(&mut self, _: H<Document>, _: String) -> R<()> {
        Ok(())
    }

    fn design_mode(&mut self, _: H<Document>) -> R<String> {
        Ok("off".to_owned())
    }

    fn set_design_mode(&mut self, _: H<Document>, _: String) -> R<()> {
        Ok(())
    }

    fn fullscreen_enabled(&mut self, _: H<Document>) -> R<bool> {
        Ok(self.may_be_whole())
    }

    fn fullscreen_element(&mut self, _: H<Document>) -> R<Option<H<host::Element>>> {
        let whole = self.arena.borrow().wholes().last();
        Ok(whole.map(on))
    }

    fn get_selection(&mut self, this: H<Document>) -> R<Option<H<host::Selection>>> {
        let own = self.node(this)? == self.document_node();
        Ok(own.then(|| Kind::Selection.only()))
    }

    // What is on top, and what it is in: boxes that it only covers are not told of.
    fn caret_position_from_point(
        &mut self,
        this: H<Document>,
        x: f64,
        y: f64,
    ) -> R<Option<H<host::CaretPosition>>> {
        if self.node(this)? != self.document_node() {
            return Ok(None);
        }
        let seen = self.caret_seen(x, y)?;
        Ok(seen.map(|(n, at)| super::from_key(self.things.add(Thing::Caret(n, at)))))
    }

    fn caret_range_from_point(
        &mut self,
        this: H<Document>,
        x: i32,
        y: i32,
    ) -> R<Option<H<host::Range>>> {
        if self.node(this)? != self.document_node() {
            return Ok(None);
        }
        let Some((n, at)) = self.caret_seen(f64::from(x), f64::from(y))? else {
            return Ok(None);
        };
        let at = self.point(on(n), at)?;
        self.range_between(at, at).map(Some)
    }

    fn elements_from_point(
        &mut self,
        this: H<Document>,
        x: f64,
        y: f64,
    ) -> R<Vec<H<host::Element>>> {
        let id = self.node(this)?;
        if id != self.document_node() {
            return Ok(Vec::new());
        }
        Ok(self.all_seen_at(id, x, y).into_iter().map(on).collect())
    }

    fn construct(&mut self) -> R<H<Document>> {
        Ok(on(self.new_document(Other::xml("application/xml", None))?))
    }

    fn implementation(&mut self, this: H<Document>) -> R<H<host::DOMImplementation>> {
        Ok(Kind::Implementation.on(self.node(this)?))
    }

    fn url(&mut self, this: H<Document>) -> R<String> {
        let id = self.node(this)?;
        Ok(match self.others.get(&id) {
            None => self.address.clone(),
            Some(o) => {
                let address = o.address.clone();
                address.unwrap_or_else(|| "about:blank".to_owned())
            }
        })
    }

    fn document_uri(&mut self, this: H<Document>) -> R<String> {
        self.url(this)
    }

    fn compat_mode(&mut self, this: H<Document>) -> R<String> {
        let other = self.others.get(&self.node(this)?);
        let mode = if other.map_or(self.quirks, |o| o.quirks) {
            "BackCompat"
        } else {
            "CSS1Compat"
        };
        Ok(mode.to_owned())
    }

    fn character_set(&mut self, _: H<Document>) -> R<String> {
        Ok(self.charset.to_owned())
    }

    fn charset(&mut self, this: H<Document>) -> R<String> {
        self.character_set(this)
    }

    fn input_encoding(&mut self, this: H<Document>) -> R<String> {
        self.character_set(this)
    }

    fn content_type(&mut self, this: H<Document>) -> R<String> {
        let id = self.node(this)?;
        let kind = self.others.get(&id).map_or("text/html", |o| o.kind);
        Ok(kind.to_owned())
    }

    fn doctype(&mut self, this: H<Document>) -> R<Option<H<host::DocumentType>>> {
        let id = self.node(this)?;
        let arena = self.arena.borrow();
        let found = arena.child_ids(id).find(|c| {
            matches!(
                arena.get(*c).map(Node::data),
                Some(NodeData::Doctype { .. })
            )
        });
        Ok(found.map(on))
    }

    fn document_element(&mut self, this: H<Document>) -> R<Option<H<host::Element>>> {
        let id = self.node(this)?;
        Ok(self.first_element(id).map(on))
    }

    fn scrolling_element(&mut self, this: H<Document>) -> R<Option<H<host::Element>>> {
        let id = self.node(this)?;
        let e = if self.quirks {
            self.body_of(id)
        } else {
            self.first_element(id)
        };
        Ok(e.map(on))
    }

    fn location(&mut self, this: H<Document>) -> R<Option<H<host::Location>>> {
        let id = self.node(this)?;
        Ok((id == self.document_node()).then(|| Kind::Location.only()))
    }

    fn referrer(&mut self, _: H<Document>) -> R<String> {
        Ok(self.referrer.clone())
    }

    fn cookie(&mut self, this: H<Document>) -> R<String> {
        let id = self.node(this)?;
        if id != self.document_node() {
            return Ok(String::new());
        }
        self.may_have_cookies()?;
        Ok(self.outside.cookies())
    }

    fn set_cookie(&mut self, this: H<Document>, value: String) -> R<()> {
        if self.node(this)? == self.document_node() {
            self.may_have_cookies()?;
            self.outside.set_cookie(&value);
        }
        Ok(())
    }

    fn fonts(&mut self, _: H<Document>) -> R<H<host::FontFaceSet>> {
        Ok(Kind::Fonts.only())
    }

    /// When the page was got, which is as much as is known.
    fn last_modified(&mut self, _: H<Document>) -> R<String> {
        let secs = self.time_now().div_euclid(1000);
        let ((y, m, d), t) = (
            super::intl::civil(secs.div_euclid(86_400)),
            secs.rem_euclid(86_400),
        );
        let (h, min, s) = (t / 3600, t / 60 % 60, t % 60);
        Ok(format!("{m:02}/{d:02}/{y:04} {h:02}:{min:02}:{s:02}"))
    }

    // Of texts that are edited in place: those of their commands that pages still use.

    fn exec_command(&mut self, _: H<Document>, name: String, _: bool, value: String) -> R<bool> {
        self.do_command(&name, &value)
    }

    fn query_command_enabled(&mut self, this: H<Document>, name: String) -> R<bool> {
        Ok(self.can_command() && self.query_command_supported(this, name)?)
    }

    fn query_command_state(&mut self, _: H<Document>, name: String) -> R<bool> {
        Ok(match Page::command(&name, "") {
            Some(Writing::Look(look)) => self.has_look(look),
            _ => false,
        })
    }

    fn query_command_supported(&mut self, _: H<Document>, name: String) -> R<bool> {
        let others = ["inserthtml", "selectall"];
        let is_other = others.iter().any(|o| name.eq_ignore_ascii_case(o));
        Ok(is_other || Page::command(&name, "").is_some())
    }

    fn ready_state(&mut self, this: H<Document>) -> R<host::DocumentReadyState> {
        let own = self.node(this)? == self.document_node();
        Ok(if own {
            self.ready
        } else {
            host::DocumentReadyState::Complete
        })
    }

    fn title(&mut self, this: H<Document>) -> R<String> {
        let id = self.node(this)?;
        Ok(self.title_text(id))
    }

    fn set_title(&mut self, this: H<Document>, value: String) -> R<()> {
        let id = self.node(this)?;
        let element = match self.title_element(id) {
            Some(t) => t,
            None => {
                let Some(head) = self.in_root(id, &["head"]) else {
                    return Ok(());
                };
                let t = self.new_html("title")?;
                self.insert(head, t, None)?;
                t
            }
        };
        self.set_text_of(element, &value)
    }

    fn dir(&mut self, this: H<Document>) -> R<String> {
        match self.document_element(this)? {
            Some(e) => host::HTMLElementHost::dir(self, cast(e)),
            None => Ok(String::new()),
        }
    }

    fn set_dir(&mut self, this: H<Document>, value: String) -> R<()> {
        match self.document_element(this)? {
            Some(e) => self.set_plain(e, "dir", &value),
            None => Ok(()),
        }
    }

    fn body(&mut self, this: H<Document>) -> R<Option<H<host::HTMLElement>>> {
        let id = self.node(this)?;
        Ok(self.body_of(id).map(on))
    }

    fn set_body(&mut self, this: H<Document>, value: Option<H<host::HTMLElement>>) -> R<()> {
        let id = self.node(this)?;
        let new = value.map(|v| self.node(v)).transpose()?;
        let new = new.filter(|n| self.is_html(*n, "body") || self.is_html(*n, "frameset"));
        let Some(new) = new else {
            return dom("HierarchyRequestError", "the element is no body");
        };
        match (self.body_of(id), self.first_element(id)) {
            (Some(old), _) if old == new => Ok(()),
            (Some(old), Some(root)) => self.replace(root, new, old),
            (None, Some(root)) => self.insert(root, new, None),
            _ => dom("HierarchyRequestError", "the document has no root element"),
        }
    }

    fn head(&mut self, this: H<Document>) -> R<Option<H<host::HTMLHeadElement>>> {
        let id = self.node(this)?;
        Ok(self.in_root(id, &["head"]).map(on))
    }

    fn images(&mut self, this: H<Document>) -> R<H<host::HTMLCollection>> {
        self.only(this, Kind::Images)
    }

    fn embeds(&mut self, this: H<Document>) -> R<H<host::HTMLCollection>> {
        self.only(this, Kind::Embeds)
    }

    fn anchors(&mut self, this: H<Document>) -> R<H<host::HTMLCollection>> {
        self.only(this, Kind::Anchors)
    }

    fn links(&mut self, this: H<Document>) -> R<H<host::HTMLCollection>> {
        self.only(this, Kind::Links)
    }

    fn forms(&mut self, this: H<Document>) -> R<H<host::HTMLCollection>> {
        self.only(this, Kind::Forms)
    }

    fn scripts(&mut self, this: H<Document>) -> R<H<host::HTMLCollection>> {
        self.only(this, Kind::Scripts)
    }

    fn create_ns_resolver(&mut self, _: H<Document>, node: H<host::Node>) -> R<H<host::Node>> {
        Ok(node)
    }

    fn style_sheets(&mut self, this: H<Document>) -> R<H<host::StyleSheetList>> {
        let id = self.node(this)?;
        Ok(self.sheets_in(id))
    }

    fn current_script(&mut self, _: H<Document>) -> R<Option<H<host::HTMLScriptElement>>> {
        Ok(self.script.map(on))
    }

    fn default_view(&mut self, this: H<Document>) -> R<Option<H<host::Window>>> {
        let own = self.node(this)? == self.document_node();
        Ok(own.then(|| Kind::Window.only()))
    }

    fn hidden(&mut self, _: H<Document>) -> R<bool> {
        Ok(!self.seen)
    }

    fn visibility_state(&mut self, _: H<Document>) -> R<host::DocumentVisibilityState> {
        Ok(if self.seen {
            host::DocumentVisibilityState::Visible
        } else {
            host::DocumentVisibilityState::Hidden
        })
    }

    fn active_element(&mut self, this: H<Document>) -> R<Option<H<host::Element>>> {
        let id = self.node(this)?;
        if id != self.document_node() {
            return Ok(None);
        }
        let focused = self.focused_in(id);
        Ok(focused
            .or_else(|| self.body_of(id))
            .or_else(|| self.first_element(id))
            .map(on))
    }

    fn get_elements_by_tag_name(
        &mut self,
        this: H<Document>,
        name: String,
    ) -> R<H<host::HTMLCollection>> {
        let id = self.node(this)?;
        Ok(self.live(id, Which::Tag(name), false))
    }

    fn get_elements_by_tag_name_ns(
        &mut self,
        this: H<Document>,
        namespace: Option<String>,
        local: String,
    ) -> R<H<host::HTMLCollection>> {
        let id = self.node(this)?;
        Ok(self.live(id, Which::Name(namespace, local), false))
    }

    fn get_elements_by_class_name(
        &mut self,
        this: H<Document>,
        names: String,
    ) -> R<H<host::HTMLCollection>> {
        let id = self.node(this)?;
        Ok(self.live(id, Which::Class(words(&names)), false))
    }

    fn get_elements_by_name(&mut self, this: H<Document>, name: String) -> R<H<host::NodeList>> {
        let id = self.node(this)?;
        Ok(cast(self.live(id, Which::Named(name), true)))
    }

    fn create_element(
        &mut self,
        this: H<Document>,
        name: String,
        _: host::DomStringOrElementCreationOptions,
    ) -> R<H<host::Element>> {
        self.made(this, &name)
    }

    fn create_element_ns(
        &mut self,
        this: H<Document>,
        namespace: Option<String>,
        name: String,
        _: host::DomStringOrElementCreationOptions,
    ) -> R<H<host::Element>> {
        let name = extract(namespace, &name, is_element_name)?;
        let made = self.new_element(name)?;
        Ok(on(self.made_by(this, made)?))
    }

    fn create_document_fragment(&mut self, this: H<Document>) -> R<H<host::DocumentFragment>> {
        let made = self.new_fragment()?;
        Ok(on(self.made_by(this, made)?))
    }

    fn create_text_node(&mut self, this: H<Document>, data: String) -> R<H<host::Text>> {
        let made = self.new_text(&data)?;
        Ok(on(self.made_by(this, made)?))
    }

    fn create_cdata_section(&mut self, _: H<Document>, _: String) -> R<H<host::CDATASection>> {
        dom("NotSupportedError", "HTML has no CDATA sections")
    }

    fn create_comment(&mut self, this: H<Document>, data: String) -> R<H<host::Comment>> {
        let made = host::CommentHost::construct(self, data)?;
        let id = self.node(made)?;
        self.made_by(this, id)?;
        Ok(made)
    }

    fn create_processing_instruction(
        &mut self,
        _: H<Document>,
        target: String,
        data: String,
    ) -> R<H<host::ProcessingInstruction>> {
        if !is_name(&target) || data.contains("?>") {
            return dom("InvalidCharacterError", "that cannot be written so");
        }
        let made = self
            .arena
            .borrow_mut()
            .create(NodeData::ProcessingInstruction {
                target: target.as_str().into(),
                contents: data.as_str().into(),
            });
        Ok(on(made.map_err(refused)?))
    }

    fn adopt_node(&mut self, this: H<Document>, node: H<host::Node>) -> R<H<host::Node>> {
        let id = self.node(node)?;
        if self.is_document(id) {
            return dom("NotSupportedError", "a document is in no other");
        }
        if self.arena.borrow().host_of(id).is_some() {
            return dom(
                "HierarchyRequestError",
                "a shadow tree stays with its element",
            );
        }
        self.take_out(id, true)?;
        self.made_by(this, id)?;
        Ok(node)
    }

    fn create_attribute(&mut self, _: H<Document>, name: String) -> R<H<host::Attr>> {
        if !is_name(&name) {
            return dom("InvalidCharacterError", &format!("'{name}' is not a name"));
        }
        self.loose_attr(px_dom::name_of("", None, &name.to_ascii_lowercase()))
    }

    fn create_attribute_ns(
        &mut self,
        _: H<Document>,
        namespace: Option<String>,
        name: String,
    ) -> R<H<host::Attr>> {
        self.loose_attr(extract(namespace, &name, is_name)?)
    }

    fn create_event(&mut self, _: H<Document>, interface: String) -> R<H<host::Event>> {
        let asked = interface.to_ascii_lowercase();
        let Some((_, interface)) = EVENT_INTERFACES.iter().find(|e| e.0 == asked) else {
            return dom("NotSupportedError", &format!("there is no '{interface}'"));
        };
        let mut event = Event::new(interface, String::new(), Vec::new(), (self.now_ms)());
        event.blank = true;
        let (i, g) = self.things.add(Thing::Event(Box::new(event)));
        Ok(rt::Handle::new(i, g))
    }

    fn create_range(&mut self, this: H<Document>) -> R<H<host::Range>> {
        let id = self.node(this)?;
        self.new_range(id)
    }

    fn create_node_iterator(
        &mut self,
        _: H<Document>,
        root: H<host::Node>,
        what_to_show: u32,
        filter: Option<rt::Callback<host::NodeFilter>>,
    ) -> R<H<host::NodeIterator>> {
        let root = self.node(root)?;
        let i = super::walk::Iterator::new(root, what_to_show, filter.map(|f| f.id));
        let (i, g) = self.things.add(Thing::Iterator(i));
        Ok(rt::Handle::new(i, g))
    }

    fn create_tree_walker(
        &mut self,
        _: H<Document>,
        root: H<host::Node>,
        what_to_show: u32,
        filter: Option<rt::Callback<host::NodeFilter>>,
    ) -> R<H<host::TreeWalker>> {
        let root = self.node(root)?;
        let w = super::walk::Walker::new(root, what_to_show, filter.map(|f| f.id));
        let (i, g) = self.things.add(Thing::Walker(w));
        Ok(rt::Handle::new(i, g))
    }

    fn element_from_point(
        &mut self,
        this: H<Document>,
        x: f64,
        y: f64,
    ) -> R<Option<H<host::Element>>> {
        if self.node(this)? != self.document_node() {
            return Ok(None);
        }
        let id = self.document_node();
        if !self.is_in_sight(x, y) {
            return Ok(None);
        }
        let seen = self.seen_at(x, y);
        let seen = seen.map(|n| self.retarget(n, id));
        Ok(seen.or_else(|| self.root()).map(on))
    }

    fn write(&mut self, _: H<Document>, text: Vec<String>) -> R<()> {
        self.write_text(text, "");
        Ok(())
    }

    fn writeln(&mut self, _: H<Document>, text: Vec<String>) -> R<()> {
        self.write_text(text, "\n");
        Ok(())
    }

    fn open(
        &mut self,
        this: H<Document>,
        url: Option<String>,
        name: Option<String>,
        features: Option<String>,
    ) -> R<Option<host::DocumentOrWindowOrFramedWindow>> {
        use host::DocumentOrWindowOrFramedWindow as Opened;
        if let (Some(url), Some(name), Some(features)) = (url, name, features) {
            // As in `onclick="open('/size', 'size', 'width=300')"`, where it is this one.
            let window = self.open_window(&url, &name, &features)?;
            return Ok(window.map(|w| match w {
                host::WindowOrFramedWindow::Window(w) => Opened::Window(w),
                host::WindowOrFramedWindow::FramedWindow(w) => Opened::FramedWindow(w),
            }));
        }
        if !self.reading && self.is_written_into() {
            self.begin_writing();
        } else {
            self.write_text(Vec::new(), "");
        }
        Ok(Some(Opened::Document(this)))
    }

    fn close(&mut self, _: H<Document>) -> R<()> {
        self.end_writing();
        Ok(())
    }

    /// Whether the window has it is nobody's business but the reader's.
    fn has_focus(&mut self, _: H<Document>) -> R<bool> {
        Ok(self.has_keys)
    }

    fn import_node(
        &mut self,
        this: H<Document>,
        node: H<host::Node>,
        deep: bool,
    ) -> R<H<host::Node>> {
        if self.node(node).is_ok_and(|id| self.is_document(id)) {
            return dom("NotSupportedError", "a document is in no other");
        }
        let copy = host::NodeHost::clone_node(self, node, deep)?;
        if let Ok(id) = self.node(copy) {
            self.made_by(this, id)?;
            self.may_upgrade_all(id);
        }
        Ok(copy)
    }

    fn get_element_by_id(
        &mut self,
        this: H<Document>,
        wanted: String,
    ) -> R<Option<H<host::Element>>> {
        let id = self.node(this)?;
        Ok(self.by_id(id, &wanted).map(on))
    }

    parent_node!(Document);
}

impl Page {
    fn loose_attr(&mut self, name: px_dom::QualName) -> R<H<host::Attr>> {
        let (i, g) = self.things.add(Thing::Attr {
            owner: None,
            name,
            value: String::new(),
        });
        Ok(rt::Handle::new(i, g))
    }
}

impl host::DocumentFragmentHost for Page {
    fn construct(&mut self) -> R<H<host::DocumentFragment>> {
        Ok(on(self.new_fragment()?))
    }

    fn get_element_by_id(
        &mut self,
        this: H<host::DocumentFragment>,
        wanted: String,
    ) -> R<Option<H<host::Element>>> {
        let id = self.node(this)?;
        Ok(self.by_id(id, &wanted).map(on))
    }

    parent_node!(host::DocumentFragment);
}

impl host::DOMImplementationHost for Page {
    fn create_document_type(
        &mut self,
        this: H<host::DOMImplementation>,
        name: String,
        public: String,
        system: String,
    ) -> R<H<host::DocumentType>> {
        if name.contains(['\t', '\n', '\x0C', '\r', ' ', '\0', '>']) {
            return dom("InvalidCharacterError", &format!("'{name}' is not a name"));
        }
        let made = self.doctype(&name, &public, &system)?;
        let document = self.node(this)?;
        self.belongs_to(made, document);
        Ok(on(made))
    }

    fn create_document(
        &mut self,
        _: H<host::DOMImplementation>,
        namespace: Option<String>,
        name: String,
        doctype: Option<H<host::DocumentType>>,
    ) -> R<H<host::XMLDocument>> {
        let kind = match namespace.as_deref() {
            Some(HTML) => "application/xhtml+xml",
            Some(px_dom::SVG) => "image/svg+xml",
            _ => "application/xml",
        };
        let root = if name.is_empty() {
            None
        } else {
            let name = extract(namespace, &name, is_element_name)?;
            Some(self.new_element(name)?)
        };
        let id = self.new_document(Other::xml(kind, None))?;
        if let Some(d) = doctype {
            let d = self.node(d)?;
            self.insert(id, d, None)?;
        }
        if let Some(root) = root {
            self.insert(id, root, None)?;
        }
        Ok(on(id))
    }

    fn create_html_document(
        &mut self,
        _: H<host::DOMImplementation>,
        title: Option<String>,
    ) -> R<H<Document>> {
        let id = self.new_document(Other::html(None))?;
        let d = self.doctype("html", "", "")?;
        let html = self.new_html("html")?;
        let head = self.new_html("head")?;
        let body = self.new_html("body")?;
        if let Some(title) = title {
            let t = self.new_html("title")?;
            self.set_text_of(t, &title)?;
            self.insert(head, t, None)?;
        }
        self.insert(html, head, None)?;
        self.insert(html, body, None)?;
        self.insert(id, d, None)?;
        self.insert(id, html, None)?;
        Ok(on(id))
    }

    fn has_feature(&mut self, _: H<host::DOMImplementation>) -> R<bool> {
        Ok(true)
    }
}

impl host::DOMParserHost for Page {
    fn construct(&mut self) -> R<H<host::DOMParser>> {
        let (i, g) = self.things.add(Thing::Parser);
        Ok(rt::Handle::new(i, g))
    }

    fn parse_from_string(
        &mut self,
        _: H<host::DOMParser>,
        text: String,
        kind: host::DOMParserSupportedType,
    ) -> R<H<Document>> {
        if kind == host::DOMParserSupportedType::TextHtml {
            return Ok(on(self.read_document(&text, false)?));
        }
        let other = Other::xml(kind.as_idl_str(), Some(self.address.clone()));
        match px_dom::xml::read_xml(&text) {
            Ok(read) => Ok(on(self.take_document(&read, other)?)),
            Err(e) => {
                // The document says that the text could not be read, and a script knows it by
                // this element.
                let id = self.new_document(other)?;
                let ns = "http://www.mozilla.org/newlayout/xml/parsererror.xml";
                let said = self.new_element(px_dom::name_of(ns, None, "parsererror"))?;
                self.set_text_of(said, &format!("This is no XML: {e}"))?;
                self.insert(id, said, None)?;
                Ok(on(id))
            }
        }
    }
}

impl host::XMLSerializerHost for Page {
    fn construct(&mut self) -> R<H<host::XMLSerializer>> {
        let (i, g) = self.things.add(Thing::Serializer);
        Ok(rt::Handle::new(i, g))
    }

    fn serialize_to_string(&mut self, _: H<host::XMLSerializer>, root: H<host::Node>) -> R<String> {
        let id = self.node(root)?;
        Ok(px_dom::xml::xml_of(&self.arena.borrow(), id))
    }
}

/// Whether an element is HTML's.
pub(crate) fn html_name(n: &Node) -> Option<&str> {
    let name = n.element_name()?;
    (&*name.ns == HTML).then_some(&*name.local)
}
