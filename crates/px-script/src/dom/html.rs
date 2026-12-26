//! What HTML's elements do beyond their attributes.

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::object::builtins::JsDate;
use boa_engine::{Context, JsNativeError, JsResult, JsValue};
use px_dom::form::{self, Picked, TextKind};
use px_dom::{Node, NodeId, when};

use super::document::html_name;
use super::events::{self, Fired};
use super::host::{self, HTMLElement, HTMLFormElement, rt};
use super::node::length;
use super::things::Thing;
use super::{Ask, H, Held, Holds, Key, Kind, Page, R, boa, dom, from_key, key, on};

/// The interfaces of HTML's elements by name. What is not here is an unknown element.
const INTERFACES: &[(&str, &str)] = &[
    ("a", "HTMLAnchorElement"),
    ("area", "HTMLAreaElement"),
    ("audio", "HTMLAudioElement"),
    ("base", "HTMLBaseElement"),
    ("blockquote", "HTMLQuoteElement"),
    ("body", "HTMLBodyElement"),
    ("br", "HTMLBRElement"),
    ("button", "HTMLButtonElement"),
    ("canvas", "HTMLCanvasElement"),
    ("caption", "HTMLTableCaptionElement"),
    ("col", "HTMLTableColElement"),
    ("colgroup", "HTMLTableColElement"),
    ("data", "HTMLDataElement"),
    ("datalist", "HTMLDataListElement"),
    ("del", "HTMLModElement"),
    ("details", "HTMLDetailsElement"),
    ("dialog", "HTMLDialogElement"),
    ("dir", "HTMLDirectoryElement"),
    ("div", "HTMLDivElement"),
    ("dl", "HTMLDListElement"),
    ("embed", "HTMLEmbedElement"),
    ("fieldset", "HTMLFieldSetElement"),
    ("font", "HTMLFontElement"),
    ("form", "HTMLFormElement"),
    // It has what this one has, and pages ask it for no more.
    ("frame", "HTMLIFrameElement"),
    ("h1", "HTMLHeadingElement"),
    ("h2", "HTMLHeadingElement"),
    ("h3", "HTMLHeadingElement"),
    ("h4", "HTMLHeadingElement"),
    ("h5", "HTMLHeadingElement"),
    ("h6", "HTMLHeadingElement"),
    ("head", "HTMLHeadElement"),
    ("hr", "HTMLHRElement"),
    ("html", "HTMLHtmlElement"),
    ("iframe", "HTMLIFrameElement"),
    ("img", "HTMLImageElement"),
    ("input", "HTMLInputElement"),
    ("ins", "HTMLModElement"),
    ("label", "HTMLLabelElement"),
    ("legend", "HTMLLegendElement"),
    ("li", "HTMLLIElement"),
    ("link", "HTMLLinkElement"),
    ("listing", "HTMLPreElement"),
    ("map", "HTMLMapElement"),
    ("menu", "HTMLMenuElement"),
    ("meta", "HTMLMetaElement"),
    ("meter", "HTMLMeterElement"),
    ("object", "HTMLObjectElement"),
    ("ol", "HTMLOListElement"),
    ("optgroup", "HTMLOptGroupElement"),
    ("option", "HTMLOptionElement"),
    ("output", "HTMLOutputElement"),
    ("p", "HTMLParagraphElement"),
    ("param", "HTMLParamElement"),
    ("picture", "HTMLPictureElement"),
    ("pre", "HTMLPreElement"),
    ("progress", "HTMLProgressElement"),
    ("q", "HTMLQuoteElement"),
    ("script", "HTMLScriptElement"),
    ("select", "HTMLSelectElement"),
    ("slot", "HTMLSlotElement"),
    ("source", "HTMLSourceElement"),
    ("span", "HTMLSpanElement"),
    ("style", "HTMLStyleElement"),
    ("table", "HTMLTableElement"),
    ("tbody", "HTMLTableSectionElement"),
    ("td", "HTMLTableCellElement"),
    ("template", "HTMLTemplateElement"),
    ("textarea", "HTMLTextAreaElement"),
    ("tfoot", "HTMLTableSectionElement"),
    ("th", "HTMLTableCellElement"),
    ("thead", "HTMLTableSectionElement"),
    ("time", "HTMLTimeElement"),
    ("title", "HTMLTitleElement"),
    ("tr", "HTMLTableRowElement"),
    ("ul", "HTMLUListElement"),
    ("video", "HTMLVideoElement"),
    ("xmp", "HTMLPreElement"),
];

/// Those that have none of their own.
const PLAIN: &[&str] = &[
    "abbr",
    "acronym",
    "address",
    "article",
    "aside",
    "b",
    "basefont",
    "bdi",
    "bdo",
    "big",
    "center",
    "cite",
    "code",
    "dd",
    "dfn",
    "dt",
    "em",
    "figcaption",
    "figure",
    "footer",
    "header",
    "hgroup",
    "i",
    "kbd",
    "main",
    "mark",
    "nav",
    "nobr",
    "noembed",
    "noframes",
    "noscript",
    "plaintext",
    "rb",
    "rp",
    "rt",
    "rtc",
    "ruby",
    "s",
    "samp",
    "search",
    "section",
    "small",
    "strike",
    "strong",
    "sub",
    "summary",
    "sup",
    "tt",
    "u",
    "var",
    "wbr",
];

pub(crate) fn interface_of(local: &str) -> &'static str {
    if let Ok(i) = INTERFACES.binary_search_by(|e| e.0.cmp(local)) {
        return INTERFACES.get(i).map_or("HTMLElement", |e| e.1);
    }
    // A name with a hyphen is one a page may give a meaning to.
    if PLAIN.binary_search(&local).is_ok() || local.contains('-') {
        "HTMLElement"
    } else {
        "HTMLUnknownElement"
    }
}

/// What script set about sound and video that is not played.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Media {
    volume: f64,
    rate: f64,
    muted: Option<bool>,
}

impl Default for Media {
    fn default() -> Self {
        Media {
            volume: 1.0,
            rate: 1.0,
            muted: None,
        }
    }
}

const LISTED: &[&str] = &[
    "button", "fieldset", "input", "object", "output", "select", "textarea",
];

const TEXT_TYPES: &[&str] = &[
    "text",
    "search",
    "tel",
    "url",
    "email",
    "password",
    "date",
    "month",
    "week",
    "time",
    "datetime-local",
    "number",
    "range",
    "color",
];

const INPUT_TYPES: &[&str] = &[
    "hidden",
    "text",
    "search",
    "tel",
    "url",
    "email",
    "password",
    "date",
    "month",
    "week",
    "time",
    "datetime-local",
    "number",
    "range",
    "color",
    "checkbox",
    "radio",
    "file",
    "submit",
    "image",
    "reset",
    "button",
];

// ---- forms and what is in them ----------------------------------------------

impl Page {
    /// Whether an element is one of those that belong to a form (HTML, "form-associated
    /// element").
    pub fn can_have_form(&self, id: NodeId) -> bool {
        const ALL: [&str; 8] = [
            "button", "fieldset", "img", "input", "object", "output", "select", "textarea",
        ];
        let arena = self.arena.borrow();
        let name = arena.get(id).and_then(px_dom::Node::element_name);
        name.is_some_and(|n| {
            *n.ns == *px_dom::HTML && (ALL.contains(&&*n.local) || n.local.contains('-'))
        })
    }

    /// The form an element belongs to.
    pub fn form_of(&self, id: NodeId) -> Option<NodeId> {
        if self.is_connected_node(id)
            && let Some(named) = self.attribute_of(id, "form")
        {
            let arena = self.arena.borrow();
            let root = arena.ancestors(id).last()?;
            let mut all = arena.descendants(root);
            return all
                .find(|n| arena.attribute(*n, "id") == Some(named.as_str()))
                .filter(|n| arena.get(*n).is_some_and(|n| n.is_html("form")));
        }
        let arena = self.arena.borrow();
        arena
            .ancestors(id)
            .find(|a| *a != id && arena.get(*a).is_some_and(|n| n.is_html("form")))
            .or_else(|| arena.given_form(id))
    }

    fn form_handle<T>(&self, this: H<T>) -> R<Option<H<HTMLFormElement>>> {
        let id = self.node(this)?;
        Ok(self.form_of(id).map(on))
    }

    /// The controls of a form, or of a set of fields.
    pub fn controls_of(&self, owner: NodeId) -> Vec<NodeId> {
        let set = self.is_html(owner, "fieldset");
        let all: Vec<NodeId> = {
            let arena = self.arena.borrow();
            let root = if set {
                owner
            } else {
                arena.ancestors(owner).last().unwrap_or(owner)
            };
            let listed = |n: &Node| {
                html_name(n).is_some_and(|l| LISTED.contains(&l))
                    && !(n.is_html("input")
                        && n.attribute("type")
                            .is_some_and(|t| t.eq_ignore_ascii_case("image")))
            };
            arena
                .descendants(root)
                .filter(|n| *n != owner && arena.get(*n).is_some_and(listed))
                .collect()
        };
        if set {
            return all;
        }
        all.into_iter()
            .filter(|c| self.form_of(*c) == Some(owner))
            .collect()
    }

    /// The value of an attribute that has to be one of some words.
    pub(super) fn choice<T>(
        &self,
        this: H<T>,
        name: &str,
        known: &[&'static str],
        missing: &'static str,
        invalid: &'static str,
    ) -> R<String> {
        let id = self.node(this)?;
        let Some(value) = self.attribute_of(id, name) else {
            return Ok(missing.to_owned());
        };
        let found = known.iter().find(|k| k.eq_ignore_ascii_case(&value));
        Ok((*found.unwrap_or(&invalid)).to_owned())
    }

    pub fn input_type(&self, id: NodeId) -> String {
        let given = self.attribute_of(id, "type").unwrap_or_default();
        let given = given.to_ascii_lowercase();
        if INPUT_TYPES.contains(&given.as_str()) {
            given
        } else {
            "text".to_owned()
        }
    }

    pub fn is_radio(&self, id: NodeId) -> bool {
        self.is_html(id, "input") && self.input_type(id) == "radio"
    }

    /// What a control holds: what the page knows of it, or what script gave it before it
    /// was in the page.
    pub(super) fn held(&mut self, id: NodeId, what: Holds) -> Option<Held> {
        if !self.is_shown(id) {
            return self.loose.get(&(id, what)).cloned();
        }
        if let Some(held) = self.loose.remove(&(id, what)) {
            self.outside.hold(id, held);
        }
        self.outside.held(id, what)
    }

    pub(super) fn hold(&mut self, id: NodeId, what: Holds, held: Held) {
        if self.is_shown(id) {
            self.loose.remove(&(id, what));
            self.outside.hold(id, held);
        } else {
            if matches!(&held, Held::Text(new) if *new != self.text_held(id)) {
                self.loose.remove(&(id, Holds::Selected));
            }
            self.loose.insert((id, what), held);
        }
        self.changed();
    }

    /// Give the page what script put in controls that have come into it since.
    pub fn hand_over(&mut self) {
        let mut ready: Vec<(NodeId, Holds)> = self.loose.keys().copied().collect();
        ready.retain(|(id, _)| self.is_shown(*id));
        for k in ready {
            if let Some(held) = self.loose.remove(&k) {
                self.outside.hold(k.0, held);
            }
        }
    }

    pub fn is_on(&mut self, id: NodeId) -> bool {
        match self.held(id, Holds::On) {
            Some(Held::On(on)) => on,
            _ => self.attribute_of(id, "checked").is_some(),
        }
    }

    pub fn turn(&mut self, id: NodeId, on: bool) {
        if on && self.is_radio(id) && !self.is_shown(id) {
            // The page puts out the others of its own.
            let name = self.attribute_of(id, "name");
            let form = self.form_of(id);
            let others = form.map(|f| self.controls_of(f)).unwrap_or_default();
            for o in others {
                if o != id && self.is_radio(o) && self.attribute_of(o, "name") == name {
                    self.hold(o, Holds::On, Held::On(false));
                }
            }
        }
        self.hold(id, Holds::On, Held::On(on));
    }

    /// Which options of a select are chosen, by number.
    pub fn chosen(&mut self, select: NodeId) -> Vec<usize> {
        if let Some(Held::Chosen(c)) = self.held(select, Holds::Chosen) {
            return c;
        }
        let options = self.options_of(select).unwrap_or_default();
        let has = |o: &NodeId, name: &str| self.attribute_of(*o, name).is_some();
        let said: Vec<usize> = options
            .iter()
            .enumerate()
            .filter(|(_, o)| has(o, "selected"))
            .map(|(i, _)| i)
            .collect();
        if has(&select, "multiple") {
            return said;
        }
        let first = || options.iter().position(|o| !has(o, "disabled"));
        said.last().copied().or_else(first).into_iter().collect()
    }

    fn choose(&mut self, select: NodeId, which: Vec<usize>) {
        self.hold(select, Holds::Chosen, Held::Chosen(which));
    }

    /// The text a text field or a text area holds.
    pub(super) fn text_held(&mut self, id: NodeId) -> String {
        match self.held(id, Holds::Text) {
            Some(Held::Text(t)) => t,
            _ if self.is_html(id, "textarea") => self.child_text(id),
            _ => self.attribute_of(id, "value").unwrap_or_default(),
        }
    }

    fn selection(&mut self, id: NodeId) -> (usize, usize) {
        match self.held(id, Holds::Selected) {
            Some(Held::Selected(a, b)) => (a, b),
            // At the beginning of what the page came with, and at the end of what a script
            // put there.
            _ if self.loose.contains_key(&(id, Holds::Text)) => {
                let end = self.text_held(id).encode_utf16().count();
                (end, end)
            }
            _ => (0, 0),
        }
    }

    /// Which way the text in a field was chosen, as far as a script has said.
    fn way(&mut self, id: NodeId) -> &'static str {
        let now = self.selection(id);
        let known = self.ways.get(&id).filter(|(at, _)| *at == now);
        known.map_or("none", |(_, way)| way)
    }

    fn select_text_so(&mut self, id: NodeId, start: usize, end: usize, way: Option<String>) {
        self.select_text(id, start, end);
        let way = match way.as_deref() {
            Some("forward") => "forward",
            Some("backward") => "backward",
            _ => "none",
        };
        let now = self.selection(id);
        self.ways.insert(id, (now, way));
    }

    fn select_text(&mut self, id: NodeId, start: usize, end: usize) {
        let most = self.text_held(id).encode_utf16().count();
        let end = end.min(most);
        self.hold(id, Holds::Selected, Held::Selected(start.min(end), end));
    }

    /// The labels of a control.
    pub(super) fn labels_of<T>(&mut self, this: H<T>) -> R<H<host::NodeList>> {
        let id = self.node(this)?;
        let labels: Vec<NodeId> = {
            let arena = self.arena.borrow();
            let root = arena.ancestors(id).last().unwrap_or(id);
            arena
                .descendants(root)
                .filter(|n| arena.get(*n).is_some_and(|n| n.is_html("label")))
                .collect()
        };
        let mine = labels
            .into_iter()
            .filter(|l| self.labelled(*l) == Some(id))
            .collect();
        Ok(from_key(self.things.add(Thing::List(mine))))
    }

    /// The control a label is for.
    pub fn labelled(&self, label: NodeId) -> Option<NodeId> {
        let arena = self.arena.borrow();
        let can = |id: &NodeId| {
            if arena.own(*id).is_some_and(|o| o.for_forms) {
                return true;
            }
            arena.get(*id).is_some_and(|n| {
                let hidden = n
                    .attribute("type")
                    .is_some_and(|t| t.eq_ignore_ascii_case("hidden"));
                match html_name(n) {
                    Some("input") => !hidden,
                    Some("button" | "meter" | "output" | "progress" | "select" | "textarea") => {
                        true
                    }
                    _ => false,
                }
            })
        };
        if let Some(wanted) = arena.attribute(label, "for") {
            let root = arena.ancestors(label).last()?;
            let mut all = arena.descendants(root);
            return all
                .find(|n| arena.attribute(*n, "id") == Some(wanted))
                .filter(|n| !wanted.is_empty() && can(n));
        }
        let mut inside = arena.descendants(label);
        inside.find(can)
    }

    fn address_attribute<T>(&self, this: H<T>, name: &str) -> R<String> {
        let id = self.node(this)?;
        let value = self.attribute_of(id, name).unwrap_or_default();
        if value.is_empty() {
            return Ok(self.address.clone());
        }
        Ok(self.resolve_in(id, &value).unwrap_or(value))
    }

    fn number_attribute<T>(&self, this: H<T>, name: &str, missing: u32) -> R<u32> {
        let text = self.plain(this, name)?;
        Ok(leading_number(&text).unwrap_or(missing))
    }

    fn offset<T>(&mut self, this: H<T>) -> R<super::Boxed> {
        let id = self.node(this)?;
        Ok(self.boxed(id).unwrap_or_default())
    }

    fn tab_index_of<T>(&self, this: H<T>) -> R<i32> {
        let id = self.node(this)?;
        let given = self.attribute_of(id, "tabindex");
        if let Some(n) = given.and_then(|g| px_dom::form::integer(&g)) {
            return Ok(n);
        }
        let takes = self.look(id, |n| match html_name(n) {
            Some("a" | "area" | "button" | "input" | "select" | "textarea" | "summary") => true,
            _ => n.is_frame(),
        })?;
        Ok(if takes { 0 } else { -1 })
    }
}

pub(super) fn leading_number(text: &str) -> Option<u32> {
    let text = text.trim_start();
    let end = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    text.get(..end)?.parse().ok()
}

const METHODS: &[&str] = &["get", "post", "dialog"];
const ENCODINGS: &[&str] = &[
    "application/x-www-form-urlencoded",
    "multipart/form-data",
    "text/plain",
];
const URLENCODED: &str = "application/x-www-form-urlencoded";
pub(super) const REFERRER_POLICIES: &[&str] = &[
    "no-referrer",
    "no-referrer-when-downgrade",
    "same-origin",
    "origin",
    "strict-origin",
    "origin-when-cross-origin",
    "strict-origin-when-cross-origin",
    "unsafe-url",
];
const LOADING: &[&str] = &["lazy", "eager"];

fn whole(n: f64) -> i32 {
    n.round() as i32
}

// ---- clicks, focus and sending ----------------------------------------------

/// Events a control fires when the person, or a click by script, changes it.
fn tell_changed(ctx: &mut Context, page: &Rc<RefCell<Page>>, at: Key) -> JsResult<()> {
    for name in ["input", "change"] {
        let event = Fired {
            bubbles: true,
            ..Fired::plain(name)
        };
        events::fire(ctx, page, at, &event, true)?;
    }
    Ok(())
}

/// The element that does something when `at` is clicked: itself, or the nearest it is in.
fn doer(p: &Page, at: NodeId) -> Option<NodeId> {
    let arena = p.arena.borrow();
    let does = |id: NodeId| match arena.get(id).and_then(html_name) {
        Some("a" | "area") => arena.attribute(id, "href").map(|_| true),
        Some("button" | "input" | "label" | "summary") => Some(true),
        // A click there is not for a label around it.
        Some("select" | "textarea" | "iframe") => Some(false),
        _ => None,
    };
    let mut all = std::iter::once(at).chain(arena.on_the_way(at));
    all.find_map(|id| does(id).map(|d| d.then_some(id)))?
}

/// Send a click on its way, and turn a box or a button that can be on or off. Returns the
/// element that is to do what else it does, when nobody stopped it.
pub(crate) fn send_click(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    at: Key,
    event: Key,
    from_script: bool,
) -> JsResult<(bool, Option<NodeId>)> {
    let does = {
        let bubbles = page
            .borrow_mut()
            .event::<host::Event>(from_key(event))
            .is_ok_and(|e| e.bubbles);
        let p = page.borrow();
        let id = p.node::<host::Node>(from_key(at)).ok();
        let does = id.and_then(|id| doer(&p, id));
        // What does not come by an element is not for it to do anything about.
        does.filter(|d| bubbles || Some(*d) == id)
    };
    // It is turned before anybody is told, and turned back if somebody says no.
    let before = does.and_then(|d| {
        let mut p = page.borrow_mut();
        // A script that makes the event itself is heard also there.
        let is_off = !from_script && p.attribute_of(d, "disabled").is_some();
        if !p.is_html(d, "input") || is_off {
            return None;
        }
        let radio = match p.input_type(d).as_str() {
            "checkbox" => false,
            "radio" => true,
            _ => return None,
        };
        let was = p.is_on(d);
        let others: Vec<NodeId> = if radio { p.radios_like(d) } else { Vec::new() };
        let mut on_before = None;
        for o in others {
            if o != d && p.is_on(o) {
                on_before = Some(o);
            }
        }
        p.turn(d, radio || !was);
        Some((d, was, on_before))
    });
    let left = events::dispatch(ctx, page, at, event, from_script)?;
    if let Some((d, was, on_before)) = before {
        if left {
            let is = page.borrow_mut().is_on(d);
            if is != was && page.borrow().is_shown(d) {
                tell_changed(ctx, page, Page::target_of(d))?;
            }
        } else {
            let mut p = page.borrow_mut();
            p.turn(d, was);
            if let Some(o) = on_before {
                p.turn(o, true);
            }
        }
        return Ok((left, None));
    }
    Ok((left, does.filter(|_| left)))
}

impl Page {
    /// The radio buttons of the same group.
    fn radios_like(&self, id: NodeId) -> Vec<NodeId> {
        let name = self.attribute_of(id, "name");
        let form = self.form_of(id);
        if name.as_deref().unwrap_or_default().is_empty() {
            return vec![id];
        }
        let all: Vec<NodeId> = {
            let arena = self.arena.borrow();
            let root = arena.ancestors(id).last().unwrap_or(id);
            arena
                .descendants(root)
                .filter(|n| arena.get(*n).is_some_and(|n| n.is_html("input")))
                .collect()
        };
        all.into_iter()
            .filter(|n| {
                self.is_radio(*n)
                    && self.attribute_of(*n, "name") == name
                    && self.form_of(*n) == form
            })
            .collect()
    }
}

/// `element.click()`.
pub(crate) fn click(ctx: &mut Context, page: &Rc<RefCell<Page>>, at: Key) -> JsResult<()> {
    let event = {
        let mut p = page.borrow_mut();
        // One that is told of a click by script, and clicks itself for it, is not told again.
        if p.clicks.contains(&at) {
            return Ok(());
        }
        let id = p.node::<HTMLElement>(from_key(at)).ok();
        if id.is_some_and(|id| {
            p.attribute_of(id, "disabled").is_some()
                && p.look(id, |n| html_name(n).is_some_and(|l| LISTED.contains(&l)))
                    .unwrap_or(false)
        }) {
            return Ok(());
        }
        let now = (p.now_ms)();
        let kind = "click".to_owned();
        let mut e = events::Event::new("PointerEvent", kind, Vec::new(), now);
        e.bubbles = true;
        e.cancelable = true;
        e.composed = true;
        p.things.add(Thing::Event(Box::new(e)))
    };
    page.borrow_mut().clicks.push(at);
    let sent = send_click(ctx, page, at, event, true);
    page.borrow_mut().clicks.retain(|k| *k != at);
    let (_, does) = sent?;
    if let Some(node) = does {
        activate(ctx, page, node)?;
    }
    Ok(())
}

/// Do what an element does that a script has clicked. A form goes at once, as it is now: the
/// next thing the script does may be to take it away.
pub(crate) fn activate(ctx: &mut Context, page: &Rc<RefCell<Page>>, node: NodeId) -> JsResult<()> {
    let (label, resets) = {
        let p = page.borrow();
        let is = |name: &str| p.is_html(node, name);
        let resets = is("button") && p.button_type(node) == "reset"
            || is("input") && p.input_type(node) == "reset";
        let resets = resets && p.attribute_of(node, "disabled").is_none();
        let resets = resets.then(|| p.form_of(node)).flatten();
        (is("label"), resets)
    };
    if label {
        let control = page.borrow().labelled(node);
        return match control {
            Some(c) => click(ctx, page, Page::target_of(c)),
            None => Ok(()),
        };
    }
    if let Some(form) = resets {
        return reset(ctx, page, on(form));
    }
    let form = page.borrow_mut().outside.sent_by(node);
    match form {
        Some(form) => send_filled_in(ctx, page, form, Some(node)),
        None => {
            let mut p = page.borrow_mut();
            // To another part of the page a link leads at once.
            match p.part_that_links(node) {
                Some(to) => p.go_to(to, false),
                None => p.ask(Ask::Activate { node }),
            }
            Ok(())
        }
    }
}

impl Page {
    /// Where a link leads that is within the page.
    fn part_that_links(&self, node: NodeId) -> Option<url::Url> {
        let is_link = self.is_html(node, "a") || self.is_html(node, "area");
        let says = |name: &str| self.attribute_of(node, name);
        let is_plain = says("target").is_none_or(|t| t.is_empty()) && says("download").is_none();
        let href = says("href").filter(|_| is_link && is_plain)?;
        let arena = self.arena.borrow();
        let elsewhere = |n: NodeId| {
            let is_base = arena.get(n).is_some_and(|n| n.is_html("base"));
            is_base && arena.attribute(n, "target").is_some()
        };
        if arena.descendants(arena.document()).any(elsewhere) {
            return None;
        }
        let to = self.resolve_url(&href)?;
        to.fragment()?;
        let whole = to.as_str().split('#').next();
        (whole == Some(&*self.without_fragment())).then_some(to)
    }
}

/// Give the keyboard to an element, or take it away, and tell both.
pub(crate) fn focus(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    at: Key,
    to: Option<super::Keyboard>,
) -> JsResult<()> {
    let (old, new) = {
        let mut p = page.borrow_mut();
        let Ok(id) = p.node::<HTMLElement>(from_key(at)) else {
            return Ok(());
        };
        if !p.is_shown(id) {
            return Ok(());
        }
        let old = p.outside.focused();
        if let Some(how) = to {
            let is_frame = p.arena.borrow().get(id).is_some_and(|n| n.is_frame());
            let frame = is_frame.then_some(id);
            p.ask(super::Ask::Focus { frame });
            let all = p.takes_focus_for(id, old);
            let Some(new) = all.into_iter().find(|n| p.outside.focus(Some(*n), how)) else {
                return Ok(());
            };
            (old, Some(new))
        } else if old == Some(id) && p.outside.focus(None, super::Keyboard::default()) {
            (old, None)
        } else {
            return Ok(());
        }
    };
    tell_focus(ctx, page, old, new)
}

/// The reader has picked files for a field, or nothing.
pub(crate) fn picked(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    at: NodeId,
    files: Vec<Picked>,
) -> JsResult<()> {
    let events: &[&str] = if files.is_empty() {
        &["cancel"]
    } else {
        page.borrow_mut().hold(at, Holds::Files, Held::Files(files));
        &["input", "change"]
    };
    for name in events {
        let event = Fired {
            bubbles: true,
            ..Fired::plain(name)
        };
        events::fire(ctx, page, Page::target_of(at), &event, true)?;
    }
    Ok(())
}

/// Tell the page that the keyboard has gone from one element to another.
pub(crate) fn tell_focus(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    old: Option<NodeId>,
    new: Option<NodeId>,
) -> JsResult<()> {
    // A text that is edited in place has a caret as soon as it has the keyboard.
    if let Some(new) = new {
        let mut p = page.borrow_mut();
        let edited = px_dom::is_editing_host(&p.arena.borrow(), new);
        if edited {
            let _ = p.caret_into(new);
        }
    }
    let related = |n: Option<NodeId>| n.map_or(events::Member::Nothing, events::Member::Node);
    for (at, other, names) in [
        (old, new, ["blur", "focusout"]),
        (new, old, ["focus", "focusin"]),
    ] {
        let Some(at) = at else {
            continue;
        };
        for name in names {
            let event = Fired {
                interface: "FocusEvent",
                bubbles: name.starts_with("focus") && name.len() > "focus".len(),
                ..Fired::plain(name)
            }
            .with("relatedTarget", related(other));
            events::fire(ctx, page, Page::target_of(at), &event, true)?;
        }
    }
    Ok(())
}

/// Ask the page whether a form may go. Returns whether it may.
pub(crate) fn tell_submit(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    form: NodeId,
    by: Option<NodeId>,
) -> JsResult<bool> {
    let by = by.map_or(events::Member::Nothing, events::Member::Node);
    let event = Fired::of("SubmitEvent", "submit").with("submitter", by);
    events::fire(ctx, page, Page::target_of(form), &event, true)
}

/// `form.requestSubmit()`.
pub(crate) fn request_submit(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<HTMLFormElement>,
    by: Option<H<HTMLElement>>,
) -> JsResult<()> {
    let asked = {
        let mut p = page.borrow_mut();
        p.may_submit(this, by)
    };
    match asked {
        Ok(Some((form, by))) => send_filled_in(ctx, page, form, by),
        Ok(None) => Ok(()),
        Err(e) => Err(boa::host_error(ctx, e)),
    }
}

/// Send a form that is filled in as it has to be, if nobody says no.
fn send_filled_in(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    form: NodeId,
    by: Option<NodeId>,
) -> JsResult<()> {
    let wrong = page.borrow_mut().outside.unready(form, by);
    if !wrong.is_empty() {
        let left = super::validity::tell(ctx, page, wrong)?;
        if let Some(first) = left.first() {
            page.borrow_mut().outside.complain(*first);
        }
        return Ok(());
    }
    // One that is told of a sending is not sent because of that (HTML, "firing submission
    // events").
    if page.borrow().sending.contains(&form) {
        return Ok(());
    }
    page.borrow_mut().sending.push(form);
    let may = tell_submit(ctx, page, form, by);
    page.borrow_mut().sending.retain(|f| *f != form);
    if may? {
        send_form(ctx, page, form, by)?;
    }
    Ok(())
}

/// `form.submit()`.
pub(crate) fn submit(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<HTMLFormElement>,
) -> JsResult<()> {
    let form = page.borrow().node(this);
    match form {
        Ok(form) => send_form(ctx, page, form, None),
        Err(e) => Err(boa::host_error(ctx, e)),
    }
}

/// Send a form with what is in it now. Where it goes is for later, and what a script does
/// with the form until then changes nothing (HTML, "form submission algorithm").
fn send_form(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    form: NodeId,
    by: Option<NodeId>,
) -> JsResult<()> {
    let sent = {
        let mut p = page.borrow_mut();
        if p.gathering || !p.is_shown(form) {
            return Ok(());
        }
        let said = |n: NodeId, name: &str| p.attribute_of(n, name);
        let method = by.and_then(|b| said(b, "formmethod"));
        let method = method.or_else(|| said(form, "method"));
        if method.is_some_and(|m| m.eq_ignore_ascii_case("dialog")) {
            drop(p);
            return super::over::answer(ctx, page, form, by).map(drop);
        }
        p.gathering = true;
        p.outside.entries(form, by)
    };
    let sent = super::form_data::seen(ctx, page, form, sent);
    let mut p = page.borrow_mut();
    p.gathering = false;
    if p.is_shown(form)
        && let Some(s) = p.outside.submission(form, by, sent?)
    {
        p.ask(Ask::Submit(Box::new(s)));
    }
    Ok(())
}

/// A form, and the button it is sent with.
type Sending = (NodeId, Option<NodeId>);

impl Page {
    /// Whether this is a button that sends that form.
    pub(super) fn sends(&self, form: NodeId, by: NodeId) -> R<()> {
        let sends = match self
            .look(by, |n| html_name(n).map(str::to_owned))?
            .as_deref()
        {
            Some("button") => self.button_type(by) == "submit",
            Some("input") => matches!(self.input_type(by).as_str(), "submit" | "image"),
            _ => false,
        };
        if !sends {
            return Err(rt::HostError::Type("that button sends nothing".to_owned()));
        }
        if self.form_of(by) != Some(form) {
            return dom("NotFoundError", "the button is another form's");
        }
        Ok(())
    }

    fn may_submit(
        &mut self,
        this: H<HTMLFormElement>,
        by: Option<H<HTMLElement>>,
    ) -> R<Option<Sending>> {
        let form = self.node(this)?;
        let by = by.map(|b| self.node(b)).transpose()?;
        if let Some(b) = by {
            self.sends(form, b)?;
        }
        if !self.is_shown(form) {
            return Ok(None);
        }
        Ok(Some((form, by)))
    }

    fn button_type(&self, id: NodeId) -> String {
        let given = self.attribute_of(id, "type").unwrap_or_default();
        match given.to_ascii_lowercase().as_str() {
            "reset" => "reset",
            "button" => "button",
            _ => "submit",
        }
        .to_owned()
    }
}

/// `form.reset()`.
pub(crate) fn reset(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<HTMLFormElement>,
) -> JsResult<()> {
    if !events::fire(ctx, page, key(this), &Fired::of("Event", "reset"), true)? {
        return Ok(());
    }
    let mut p = page.borrow_mut();
    let Ok(form) = p.node(this) else {
        return Ok(());
    };
    for c in p.controls_of(form) {
        p.loose.retain(|k, _| k.0 != c);
    }
    for id in p.own_for(form) {
        p.tell_of_reset(id);
    }
    for c in p.controls_of(form) {
        if let Some(usual) = p.outputs.remove(&c) {
            // It is there, and takes text.
            let _ = p.set_text_of(c, &usual);
        }
    }
    if p.is_shown(form) {
        p.outside.reset(form);
    }
    p.changed();
    Ok(())
}

// ---- what every element has -------------------------------------------------

impl host::HTMLElementHost for Page {
    fn attach_internals(&mut self, this: H<HTMLElement>) -> R<H<host::ElementInternals>> {
        self.attach_internals(this)
    }

    fn translate(&mut self, this: H<HTMLElement>) -> R<bool> {
        let mut at = Some(self.node(this)?);
        while let Some(id) = at {
            let said = self.attribute_of(id, "translate");
            match said.map(|s| s.to_ascii_lowercase()).as_deref() {
                Some("" | "yes") => return Ok(true),
                Some("no") => return Ok(false),
                _ => at = self.parent_of(id),
            }
        }
        Ok(true)
    }

    fn set_translate(&mut self, this: H<HTMLElement>, value: bool) -> R<()> {
        self.set_plain(this, "translate", if value { "yes" } else { "no" })
    }

    fn dir(&mut self, this: H<HTMLElement>) -> R<String> {
        self.choice(this, "dir", &["ltr", "rtl", "auto"], "", "")
    }

    fn set_dir(&mut self, this: H<HTMLElement>, value: String) -> R<()> {
        self.set_plain(this, "dir", &value)
    }

    fn draggable(&mut self, this: H<HTMLElement>) -> R<bool> {
        let id = self.node(this)?;
        Ok(match self.attribute_of(id, "draggable").as_deref() {
            Some("true") => true,
            Some("false") => false,
            _ => {
                self.is_html(id, "img")
                    || (self.is_html(id, "a") && self.attribute_of(id, "href").is_some())
            }
        })
    }

    fn set_draggable(&mut self, this: H<HTMLElement>, value: bool) -> R<()> {
        self.set_plain(this, "draggable", if value { "true" } else { "false" })
    }

    fn spellcheck(&mut self, this: H<HTMLElement>) -> R<bool> {
        Ok(self.plain(this, "spellcheck")? != "false")
    }

    fn set_spellcheck(&mut self, this: H<HTMLElement>, value: bool) -> R<()> {
        self.set_plain(this, "spellcheck", if value { "true" } else { "false" })
    }

    fn autocorrect(&mut self, this: H<HTMLElement>) -> R<bool> {
        Ok(self.plain(this, "autocorrect")?.eq_ignore_ascii_case("off")).map(|off| !off)
    }

    fn set_autocorrect(&mut self, this: H<HTMLElement>, value: bool) -> R<()> {
        self.set_plain(this, "autocorrect", if value { "on" } else { "off" })
    }

    fn writing_suggestions(&mut self, this: H<HTMLElement>) -> R<String> {
        let off = self
            .plain(this, "writingsuggestions")?
            .eq_ignore_ascii_case("false");
        Ok(if off { "false" } else { "true" }.to_owned())
    }

    fn set_writing_suggestions(&mut self, this: H<HTMLElement>, value: String) -> R<()> {
        self.set_plain(this, "writingsuggestions", &value)
    }

    fn autocapitalize(&mut self, this: H<HTMLElement>) -> R<String> {
        let known = &["none", "sentences", "words", "characters"];
        self.choice(this, "autocapitalize", known, "", "sentences")
    }

    fn inner_text(&mut self, this: H<HTMLElement>) -> R<String> {
        let id = self.node(this)?;
        if !self.is_displayed(id) {
            return Ok(self.text_of(id));
        }
        Ok(self.seen_text(id))
    }

    fn set_inner_text(&mut self, this: H<HTMLElement>, value: String) -> R<()> {
        let id = self.node(this)?;
        let into = self.new_fragment()?;
        let value = value.replace("\r\n", "\n").replace('\r', "\n");
        for (i, line) in value.split('\n').enumerate() {
            if i > 0 {
                let br = self.new_html("br")?;
                self.insert(into, br, None)?;
            }
            if !line.is_empty() {
                let t = self.new_text(line)?;
                self.insert(into, t, None)?;
            }
        }
        self.replace_all(id, Some(into))
    }

    fn offset_parent(&mut self, this: H<HTMLElement>) -> R<Option<H<host::Element>>> {
        Ok(self.offset(this)?.offset_parent.map(on))
    }

    fn offset_top(&mut self, this: H<HTMLElement>) -> R<i32> {
        Ok(whole(self.offset(this)?.offset.1))
    }

    fn offset_left(&mut self, this: H<HTMLElement>) -> R<i32> {
        Ok(whole(self.offset(this)?.offset.0))
    }

    fn offset_width(&mut self, this: H<HTMLElement>) -> R<i32> {
        Ok(whole(self.offset(this)?.border[2]))
    }

    fn offset_height(&mut self, this: H<HTMLElement>) -> R<i32> {
        Ok(whole(self.offset(this)?.border[3]))
    }

    fn style(&mut self, this: H<HTMLElement>) -> R<H<host::CSSStyleDeclaration>> {
        Ok(Kind::Style.on(self.node(this)?))
    }

    fn popover(&mut self, this: H<HTMLElement>) -> R<Option<String>> {
        let id = self.node(this)?;
        Ok(self.popover_kind(id).map(str::to_owned))
    }

    fn set_popover(&mut self, this: H<HTMLElement>, value: Option<String>) -> R<()> {
        match value {
            Some(v) => self.set_plain(this, "popover", &v),
            None => self.drop_plain(this, "popover"),
        }
    }

    fn enter_key_hint(&mut self, this: H<HTMLElement>) -> R<String> {
        let known = &["enter", "done", "go", "next", "previous", "search", "send"];
        self.choice(this, "enterkeyhint", known, "", "")
    }

    fn set_enter_key_hint(&mut self, this: H<HTMLElement>, value: String) -> R<()> {
        self.set_plain(this, "enterkeyhint", &value)
    }

    fn is_content_editable(&mut self, this: H<HTMLElement>) -> R<bool> {
        let id = self.node(this)?;
        Ok(px_dom::editing_host_of(&self.arena.borrow(), id).is_some())
    }

    fn outer_text(&mut self, this: H<HTMLElement>) -> R<String> {
        host::HTMLElementHost::inner_text(self, this)
    }

    fn set_outer_text(&mut self, this: H<HTMLElement>, value: String) -> R<()> {
        let id = self.node(this)?;
        if self.parent_of(id).is_none() {
            return dom("NoModificationAllowedError", "the element is in nothing");
        }
        let text = value.replace('&', "&amp;").replace('<', "&lt;");
        let text = text.replace("\r\n", "\n").replace(['\r', '\n'], "<br>");
        host::ElementHost::set_outer_html(self, on(id), text)
    }

    fn content_editable(&mut self, this: H<HTMLElement>) -> R<String> {
        let id = self.node(this)?;
        let value = self.attribute_of(id, "contenteditable");
        Ok(match value.map(|v| v.to_ascii_lowercase()).as_deref() {
            Some("" | "true") => "true",
            Some("false") => "false",
            Some("plaintext-only") => "plaintext-only",
            _ => "inherit",
        }
        .to_owned())
    }

    fn set_content_editable(&mut self, this: H<HTMLElement>, value: String) -> R<()> {
        match value.to_ascii_lowercase().as_str() {
            "inherit" => self.drop_plain(this, "contenteditable"),
            v @ ("true" | "false" | "plaintext-only") => self.set_plain(this, "contenteditable", v),
            _ => dom("SyntaxError", &format!("'{value}' says nothing here")),
        }
    }

    fn input_mode(&mut self, this: H<HTMLElement>) -> R<String> {
        let known = &[
            "none", "text", "tel", "url", "email", "numeric", "decimal", "search",
        ];
        self.choice(this, "inputmode", known, "", "")
    }

    fn set_input_mode(&mut self, this: H<HTMLElement>, value: String) -> R<()> {
        self.set_plain(this, "inputmode", &value)
    }

    fn dataset(&mut self, this: H<HTMLElement>) -> R<H<host::DOMStringMap>> {
        Ok(Kind::Dataset.on(self.node(this)?))
    }

    fn nonce(&mut self, this: H<HTMLElement>) -> R<String> {
        self.plain(this, "nonce")
    }

    fn set_nonce(&mut self, this: H<HTMLElement>, value: String) -> R<()> {
        self.set_plain(this, "nonce", &value)
    }

    fn tab_index(&mut self, this: H<HTMLElement>) -> R<i32> {
        self.tab_index_of(this)
    }
}

/// There is no such thing to ask yet.
impl host::TextTrackHost for Page {
    fn label(&mut self, _: H<host::TextTrack>) -> R<String> {
        Err(host::rt::HostError::Stale)
    }

    fn language(&mut self, _: H<host::TextTrack>) -> R<String> {
        Err(host::rt::HostError::Stale)
    }

    fn id(&mut self, _: H<host::TextTrack>) -> R<String> {
        Err(host::rt::HostError::Stale)
    }

    fn in_band_metadata_track_dispatch_type(&mut self, _: H<host::TextTrack>) -> R<String> {
        Err(host::rt::HostError::Stale)
    }
}

/// Those members again, for the elements of other languages.
macro_rules! foreign {
    ($host:ident, $t:ident, { $($more:item)* }) => {
        impl host::$host for Page {
            $($more)*

            fn style(&mut self, this: H<host::$t>) -> R<H<host::CSSStyleDeclaration>> {
                Ok(Kind::Style.on(self.node(this)?))
            }

            fn dataset(&mut self, this: H<host::$t>) -> R<H<host::DOMStringMap>> {
                Ok(Kind::Dataset.on(self.node(this)?))
            }

            fn nonce(&mut self, this: H<host::$t>) -> R<String> {
                self.plain(this, "nonce")
            }

            fn set_nonce(&mut self, this: H<host::$t>, value: String) -> R<()> {
                self.set_plain(this, "nonce", &value)
            }

            fn tab_index(&mut self, this: H<host::$t>) -> R<i32> {
                self.tab_index_of(this)
            }
        }
    };
}
foreign!(SVGElementHost, SVGElement, {
    fn owner_svg_element(
        &mut self,
        this: H<host::SVGElement>,
    ) -> R<Option<H<host::SVGSVGElement>>> {
        self.owner_svg(this)
    }

    fn viewport_element(&mut self, this: H<host::SVGElement>) -> R<Option<H<host::SVGElement>>> {
        self.owner_svg(this)
    }

    fn class_name(&mut self, this: H<host::SVGElement>) -> R<H<host::SVGAnimatedString>> {
        self.svg_of(this, "class")
    }
});
foreign!(MathMLElementHost, MathMLElement, {});

/// A step of a walk for `innerText`.
enum Say {
    Node(NodeId),
    /// So many line breaks at least.
    Break(u32),
    Tab,
    /// The end of a box of its own in a line.
    Boxed,
}

/// Those that show something else than what is in them, by their names.
const SHOW_NO_TEXT: &[&str] = &[
    "audio", "canvas", "iframe", "img", "input", "meter", "noscript", "object", "progress",
    "textarea", "video",
];
/// And of a drawing those that are only drawn where something else names them.
const DRAWN_ELSEWHERE: &[&str] = &[
    "clipPath",
    "defs",
    "filter",
    "linearGradient",
    "marker",
    "mask",
    "metadata",
    "pattern",
    "radialGradient",
    "stop",
    "symbol",
];

/// Text as it is seen, with its spaces and lines as they fall.
#[derive(Default)]
struct Seen {
    text: String,
    /// The breaks that come before whatever is next, if anything is.
    breaks: u32,
    /// A space that may turn out to be at the end of a line, where it is none.
    space: bool,
    /// Something is in the line already.
    in_line: bool,
}

impl Seen {
    fn put_breaks(&mut self) {
        let breaks = std::mem::take(&mut self.breaks);
        if !self.text.is_empty() {
            (0..breaks).for_each(|_| self.text.push('\n'));
        }
    }

    /// What was held back is not at the end of a line.
    fn go_on(&mut self) {
        self.put_breaks();
        if std::mem::take(&mut self.space) && self.in_line {
            self.text.push(' ');
        }
    }

    /// A line ends here.
    fn end_line(&mut self) {
        self.space = false;
        self.in_line = false;
    }

    /// `keeps` its spaces, and its lines.
    fn put(&mut self, text: &str, keeps: (bool, bool)) {
        for c in text.chars() {
            match c {
                '\n' if keeps.1 => {
                    self.put_breaks();
                    self.end_line();
                    self.text.push('\n');
                }
                ' ' | '\t' | '\n' | '\r' | '\x0C' if !keeps.0 => self.space = true,
                c => {
                    self.go_on();
                    self.text.push(c);
                    self.in_line = true;
                }
            }
        }
    }
}

/// `text-transform`, as far as it is of no language.
fn in_case(text: String, how: &str) -> String {
    if how.contains("uppercase") {
        text.to_uppercase()
    } else if how.contains("lowercase") {
        text.to_lowercase()
    } else if how.contains("capitalize") {
        let mut out = String::with_capacity(text.len());
        let mut within = false;
        for c in text.chars() {
            if within || !c.is_alphanumeric() {
                out.push(c);
            } else {
                out.extend(c.to_uppercase());
            }
            within = c.is_alphanumeric() || within && matches!(c, '\'' | '\u{2019}');
        }
        out
    } else {
        text
    }
}

impl Page {
    /// The text of an element as it is seen (HTML, "rendered text").
    fn seen_text(&mut self, id: NodeId) -> String {
        let mut left = vec![Say::Node(id)];
        let mut out = Seen::default();
        while let Some(say) = left.pop() {
            match say {
                Say::Break(n) => {
                    out.breaks = out.breaks.max(n);
                    out.end_line();
                }
                Say::Tab => {
                    out.text.push('\t');
                    out.end_line();
                }
                Say::Boxed => {
                    out.space = false;
                    out.in_line = true;
                }
                Say::Node(node) => self.see_text((node, node == id), &mut left, &mut out),
            }
        }
        out.text
    }

    fn is_folded(&self, node: NodeId) -> bool {
        self.is_html(node, "details") && self.attribute_of(node, "open").is_none()
    }

    fn see_text(&mut self, (node, is_first): (NodeId, bool), left: &mut Vec<Say>, out: &mut Seen) {
        let around = self.element_from(self.parent_of(node), Node::parent);
        let text = self.look(node, |n| n.text().map(ToString::to_string));
        if let Ok(Some(text)) = text {
            let Some(near) = around else {
                return out.put(&text, (false, false));
            };
            let mut style = |name: &str| self.outside.computed(near, None, name);
            if matches!(&*style("visibility"), "hidden" | "collapse") {
                return;
            }
            let display = style("display");
            let is_between = display.starts_with("table") || display == "inline-table";
            let is_between = is_between && !matches!(&*display, "table-cell" | "table-caption");
            let is_none = self.is_html(near, "select") || self.is_folded(near);
            if is_between && text.trim().is_empty() || is_none {
                return;
            }
            let mut style = |name: &str| self.outside.computed(near, None, name);
            let how = style("white-space-collapse");
            let text = in_case(text, &style("text-transform"));
            let keeps = matches!(&*how, "preserve" | "break-spaces");
            return out.put(&text, (keeps, keeps || how == "preserve-breaks"));
        }
        if self.is_html(node, "br") {
            if !is_first {
                out.put_breaks();
                out.end_line();
                out.text.push('\n');
            }
            return;
        }
        let name = self.look(node, |n| {
            let name = html_name(n).map(ToOwned::to_owned);
            (
                name,
                n.element_name().map(|q| q.local.to_string()),
                n.is_element(),
            )
        });
        let Ok((html, local, is_element)) = name else {
            return;
        };
        let html = html.as_deref().unwrap_or_default();
        let is_choice = matches!(html, "option" | "optgroup");
        let is_unseen = html.is_empty() && local.is_some_and(|l| DRAWN_ELSEWHERE.contains(&&*l));
        let mut display = String::new();
        if is_element {
            display = self.outside.computed(node, None, "display");
        }
        // What is folded away is there and has no box.
        let is_folded = html != "summary" && around.is_some_and(|d| self.is_folded(d));
        if display == "none" && !is_choice || is_unseen || is_folded && !is_first {
            return;
        }
        if SHOW_NO_TEXT.contains(&html) {
            out.space &= out.in_line;
            if out.breaks == 0 && out.space {
                out.go_on();
            }
            out.in_line = true;
            return;
        }
        let is_seen = !is_element || self.outside.computed(node, None, "visibility") == "visible";
        let breaks = match display.as_str() {
            _ if !is_seen => 0,
            _ if html == "p" => 2,
            _ if is_choice => 1,
            "block" | "flex" | "grid" | "list-item" | "table" | "table-caption" | "flow-root"
            | "table-row" => 1,
            _ => 0,
        };
        let is_boxed = !is_first
            && matches!(
                display.as_str(),
                "inline-block" | "inline-flex" | "inline-grid" | "inline-table"
            );
        if breaks > 0 {
            left.push(Say::Break(breaks));
        }
        if is_boxed {
            left.push(Say::Boxed);
            if out.space && out.in_line {
                out.go_on();
            }
            out.end_line();
        }
        if display == "table-cell"
            && !is_first
            && is_seen
            && self
                .look(node, Node::next_sibling)
                .is_ok_and(|n| self.element_from(n, Node::next_sibling).is_some())
        {
            left.push(Say::Tab);
        }
        let children = self.children_of(node);
        left.extend(children.into_iter().rev().map(Say::Node));
        if breaks > 0 {
            left.push(Say::Break(breaks));
        }
    }
}

// ---- links, pictures and other things from elsewhere ------------------------

impl host::HTMLTitleElementHost for Page {
    fn text(&mut self, this: H<host::HTMLTitleElement>) -> R<String> {
        let id = self.node(this)?;
        Ok(self.child_text(id))
    }

    fn set_text(&mut self, this: H<host::HTMLTitleElement>, value: String) -> R<()> {
        let id = self.node(this)?;
        self.set_text_of(id, &value)
    }
}

/// An attribute that is one of some words, and how it is set.
macro_rules! said {
    ($of:ty, $get:ident, $set:ident, $name:expr, $known:expr, $missing:expr, $invalid:expr) => {
        fn $get(&mut self, this: super::H<$of>) -> super::R<String> {
            self.choice(this, $name, $known, $missing, $invalid)
        }

        fn $set(&mut self, this: super::H<$of>, value: String) -> super::R<()> {
            self.set_plain(this, $name, &value)
        }
    };
}
pub(super) use said;

macro_rules! referrer_policy {
    ($of:ty) => {
        super::html::said!(
            $of,
            referrer_policy,
            set_referrer_policy,
            "referrerpolicy",
            super::html::REFERRER_POLICIES,
            "",
            ""
        );
    };
}
pub(super) use referrer_policy;

macro_rules! fetch_priority {
    ($of:ty) => {
        super::html::said!(
            $of,
            fetch_priority,
            set_fetch_priority,
            "fetchpriority",
            &["high", "low", "auto"],
            "auto",
            "auto"
        );
    };
}
pub(super) use fetch_priority;

macro_rules! cross_origin {
    ($of:ty) => {
        fn cross_origin(&mut self, this: super::H<$of>) -> super::R<Option<String>> {
            self.asked_across(this)
        }

        fn set_cross_origin(&mut self, this: super::H<$of>, value: Option<String>) -> super::R<()> {
            self.ask_across(this, value)
        }
    };
}
pub(super) use cross_origin;

/// What a control says is wrong with it.
macro_rules! constraints {
    ($of:ty) => {
        fn will_validate(&mut self, this: H<$of>) -> R<bool> {
            self.is_checked(this)
        }

        fn validity(&mut self, this: H<$of>) -> R<H<host::ValidityState>> {
            self.validity_of(this)
        }

        fn validation_message(&mut self, this: H<$of>) -> R<String> {
            self.complaint_of(this)
        }

        fn set_custom_validity(&mut self, this: H<$of>, error: String) -> R<()> {
            self.say_wrong(this, error)
        }
    };
}

/// Text in a field put in the place of other text.
macro_rules! range_text {
    ($of:ty, $id:ident) => {
        fn set_range_text(&mut self, this: H<$of>, new: String) -> R<()> {
            let id = self.$id(this)?;
            let (start, end) = self.selection(id);
            self.put_text(id, &new, start, end, host::SelectionMode::Preserve)
        }

        fn set_range_text_1(
            &mut self,
            this: H<$of>,
            new: String,
            start: u32,
            end: u32,
            mode: host::SelectionMode,
        ) -> R<()> {
            let id = self.$id(this)?;
            self.put_text(id, &new, start as usize, end as usize, mode)
        }
    };
}

impl Page {
    pub(super) fn asked_across<T>(&mut self, this: H<T>) -> R<Option<String>> {
        let id = self.node(this)?;
        Ok(self.attribute_of(id, "crossorigin").map(|v| {
            let named = v.eq_ignore_ascii_case("use-credentials");
            if named {
                "use-credentials"
            } else {
                "anonymous"
            }
            .to_owned()
        }))
    }

    pub(super) fn ask_across<T>(&mut self, this: H<T>, value: Option<String>) -> R<()> {
        match value {
            Some(v) => self.set_plain(this, "crossorigin", &v),
            None => {
                let id = self.node(this)?;
                self.drop_attribute(id, &px_dom::name_of("", None, "crossorigin"))
            }
        }
    }

    /// HTML, `setRangeText`: places are in UTF-16 units.
    fn put_text(
        &mut self,
        id: NodeId,
        new: &str,
        start: usize,
        end: usize,
        mode: host::SelectionMode,
    ) -> R<()> {
        if start > end {
            return dom("IndexSizeError", "it ends before it starts");
        }
        let old: Vec<u16> = self.text_held(id).encode_utf16().collect();
        let (start, end) = (start.min(old.len()), end.min(old.len()));
        let (from, to) = self.selection(id);
        let new: Vec<u16> = new.encode_utf16().collect();
        let after = start + new.len();
        let all = old
            .iter()
            .take(start)
            .chain(&new)
            .chain(old.iter().skip(end));
        let all: Vec<u16> = all.copied().collect();
        self.hold(id, Holds::Text, Held::Text(String::from_utf16_lossy(&all)));
        let moved = |at: usize, inside: usize| {
            if at > end {
                at - (end - start) + new.len()
            } else if at > start {
                inside
            } else {
                at
            }
        };
        let (from, to) = match mode {
            host::SelectionMode::Select => (start, after),
            host::SelectionMode::Start => (start, start),
            host::SelectionMode::End => (after, after),
            host::SelectionMode::Preserve => (moved(from, start), moved(to, after)),
        };
        self.select_text(id, from, to);
        Ok(())
    }
}

impl host::HTMLBaseElementHost for Page {
    fn href(&mut self, this: H<host::HTMLBaseElement>) -> R<String> {
        let href = self.plain(this, "href")?;
        let own = self.fallback.as_ref().unwrap_or(&self.address);
        let own = ::url::Url::parse(own).ok();
        Ok(own
            .and_then(|o| o.join(&href).ok())
            .map_or(href, String::from))
    }
}

impl host::HTMLAnchorElementHost for Page {
    referrer_policy!(host::HTMLAnchorElement);

    fn text(&mut self, this: H<host::HTMLAnchorElement>) -> R<String> {
        let id = self.node(this)?;
        Ok(self.text_of(id))
    }

    fn set_text(&mut self, this: H<host::HTMLAnchorElement>, value: String) -> R<()> {
        let id = self.node(this)?;
        self.set_text_of(id, &value)
    }

    fn href(&mut self, this: H<host::HTMLAnchorElement>) -> R<String> {
        self.link(this)
    }

    super::url::all_address_parts!(host::HTMLAnchorElement);
    super::url::address_names!(host::HTMLAnchorElement);
}

impl host::HTMLAreaElementHost for Page {
    referrer_policy!(host::HTMLAreaElement);

    fn href(&mut self, this: H<host::HTMLAreaElement>) -> R<String> {
        self.link(this)
    }

    super::url::all_address_parts!(host::HTMLAreaElement);
    super::url::address_names!(host::HTMLAreaElement);
}

impl Page {
    fn link<T>(&self, this: H<T>) -> R<String> {
        let id = self.node(this)?;
        let Some(href) = self.attribute_of(id, "href") else {
            return Ok(String::new());
        };
        Ok(self.resolve_in(id, &href).unwrap_or(href))
    }

    fn picture_size<T>(&mut self, this: H<T>) -> R<(u32, u32)> {
        let id = self.node(this)?;
        Ok(self.outside.picture(id).unwrap_or_default())
    }

    /// The size of a picture as it is shown, or as it says, or its own.
    fn shown_size<T>(&mut self, this: H<T>) -> R<(u32, u32)> {
        let id = self.node(this)?;
        if let Some(b) = self.boxed(id) {
            return Ok((b.client[2].round() as u32, b.client[3].round() as u32));
        }
        let own = self.picture_size(this)?;
        Ok((
            self.number_attribute(this, "width", own.0)?,
            self.number_attribute(this, "height", own.1)?,
        ))
    }
}

impl host::HTMLImageElementHost for Page {
    cross_origin!(host::HTMLImageElement);
    referrer_policy!(host::HTMLImageElement);
    fetch_priority!(host::HTMLImageElement);
    said!(
        host::HTMLImageElement,
        decoding,
        set_decoding,
        "decoding",
        &["sync", "async", "auto"],
        "auto",
        "auto"
    );

    fn width(&mut self, this: H<host::HTMLImageElement>) -> R<u32> {
        Ok(self.shown_size(this)?.0)
    }

    fn height(&mut self, this: H<host::HTMLImageElement>) -> R<u32> {
        Ok(self.shown_size(this)?.1)
    }

    fn natural_width(&mut self, this: H<host::HTMLImageElement>) -> R<u32> {
        Ok(self.picture_size(this)?.0)
    }

    fn natural_height(&mut self, this: H<host::HTMLImageElement>) -> R<u32> {
        Ok(self.picture_size(this)?.1)
    }

    fn complete(&mut self, this: H<host::HTMLImageElement>) -> R<bool> {
        let none = self.plain(this, "src")?.is_empty() && self.plain(this, "srcset")?.is_empty();
        let id = self.node(this)?;
        Ok(none || self.outside.picture(id).is_some())
    }

    fn current_src(&mut self, this: H<host::HTMLImageElement>) -> R<String> {
        let node = self.node(this)?;
        if let Some(address) = self.outside.picture_address(node) {
            return Ok(address);
        }
        let src = self.plain(this, "src")?;
        if src.is_empty() {
            return Ok(src);
        }
        Ok(self.resolve_in(node, &src).unwrap_or(src))
    }

    fn loading(&mut self, this: H<host::HTMLImageElement>) -> R<String> {
        self.choice(this, "loading", LOADING, "eager", "eager")
    }

    fn set_loading(&mut self, this: H<host::HTMLImageElement>, value: String) -> R<()> {
        self.set_plain(this, "loading", &value)
    }

    fn x(&mut self, this: H<host::HTMLImageElement>) -> R<i32> {
        Ok(whole(self.offset(this)?.border[0]))
    }

    fn y(&mut self, this: H<host::HTMLImageElement>) -> R<i32> {
        Ok(whole(self.offset(this)?.border[1]))
    }
}

impl host::ImageHost for Page {
    fn construct(
        &mut self,
        width: Option<u32>,
        height: Option<u32>,
    ) -> R<H<host::HTMLImageElement>> {
        let made = on(self.new_html("img")?);
        for (name, size) in [("width", width), ("height", height)] {
            if let Some(size) = size {
                self.set_plain(made, name, &size.to_string())?;
            }
        }
        Ok(made)
    }
}

impl host::HTMLIFrameElementHost for Page {
    fn loading(&mut self, this: H<host::HTMLIFrameElement>) -> R<String> {
        self.choice(this, "loading", LOADING, "eager", "eager")
    }

    fn set_loading(&mut self, this: H<host::HTMLIFrameElement>, value: String) -> R<()> {
        self.set_plain(this, "loading", &value)
    }

    fn referrer_policy(&mut self, this: H<host::HTMLIFrameElement>) -> R<String> {
        self.choice(this, "referrerpolicy", REFERRER_POLICIES, "", "")
    }

    fn set_referrer_policy(&mut self, this: H<host::HTMLIFrameElement>, value: String) -> R<()> {
        self.set_plain(this, "referrerpolicy", &value)
    }
}

impl host::HTMLObjectElementHost for Page {
    constraints!(host::HTMLObjectElement);

    fn form(&mut self, this: H<host::HTMLObjectElement>) -> R<Option<H<HTMLFormElement>>> {
        self.form_handle(this)
    }
}

impl host::HTMLMapElementHost for Page {
    fn areas(&mut self, this: H<host::HTMLMapElement>) -> R<H<host::HTMLCollection>> {
        Ok(Kind::Areas.on(self.node(this)?))
    }
}

impl host::HTMLVideoElementHost for Page {
    fn video_width(&mut self, _: H<host::HTMLVideoElement>) -> R<u32> {
        Ok(0)
    }

    fn video_height(&mut self, _: H<host::HTMLVideoElement>) -> R<u32> {
        Ok(0)
    }
}

impl Page {
    fn sound<T>(&mut self, this: H<T>) -> R<&mut Media> {
        let id = self.node(this)?;
        Ok(self.media.entry(id).or_default())
    }
}

/// Sound and video are not played: these say so, and keep what script sets.
impl host::HTMLMediaElementHost for Page {
    cross_origin!(host::HTMLMediaElement);
    said!(
        host::HTMLMediaElement,
        preload,
        set_preload,
        "preload",
        &["none", "metadata", "auto"],
        "metadata",
        "metadata"
    );
    said!(
        host::HTMLMediaElement,
        loading,
        set_loading,
        "loading",
        LOADING,
        "eager",
        "eager"
    );

    fn current_src(&mut self, _: H<host::HTMLMediaElement>) -> R<String> {
        Ok(String::new())
    }

    fn network_state(&mut self, _: H<host::HTMLMediaElement>) -> R<u16> {
        Ok(host::HTMLMediaElement::NETWORK_NO_SOURCE)
    }

    fn error(&mut self, this: H<host::HTMLMediaElement>) -> R<Option<H<host::MediaError>>> {
        let id = self.node(this)?;
        let from =
            self.attribute_of(id, "src").is_some() || self.child_named(id, "source").is_some();
        Ok(from.then(|| Kind::NotPlayed.only()))
    }

    fn buffered(&mut self, _: H<host::HTMLMediaElement>) -> R<H<host::TimeRanges>> {
        Ok(Kind::Times.only())
    }

    fn played(&mut self, _: H<host::HTMLMediaElement>) -> R<H<host::TimeRanges>> {
        Ok(Kind::Times.only())
    }

    fn seekable(&mut self, _: H<host::HTMLMediaElement>) -> R<H<host::TimeRanges>> {
        Ok(Kind::Times.only())
    }

    fn seeking(&mut self, _: H<host::HTMLMediaElement>) -> R<bool> {
        Ok(false)
    }

    fn default_playback_rate(&mut self, _: H<host::HTMLMediaElement>) -> R<f64> {
        Ok(1.0)
    }

    fn set_default_playback_rate(&mut self, _: H<host::HTMLMediaElement>, _: f64) -> R<()> {
        Ok(())
    }

    fn ready_state(&mut self, _: H<host::HTMLMediaElement>) -> R<u16> {
        Ok(0)
    }

    fn current_time(&mut self, _: H<host::HTMLMediaElement>) -> R<f64> {
        Ok(0.0)
    }

    fn set_current_time(&mut self, _: H<host::HTMLMediaElement>, _: f64) -> R<()> {
        Ok(())
    }

    fn duration(&mut self, _: H<host::HTMLMediaElement>) -> R<f64> {
        Ok(f64::NAN)
    }

    fn paused(&mut self, _: H<host::HTMLMediaElement>) -> R<bool> {
        Ok(true)
    }

    fn playback_rate(&mut self, this: H<host::HTMLMediaElement>) -> R<f64> {
        Ok(self.sound(this)?.rate)
    }

    fn set_playback_rate(&mut self, this: H<host::HTMLMediaElement>, value: f64) -> R<()> {
        self.sound(this)?.rate = value;
        Ok(())
    }

    fn ended(&mut self, _: H<host::HTMLMediaElement>) -> R<bool> {
        Ok(false)
    }

    fn volume(&mut self, this: H<host::HTMLMediaElement>) -> R<f64> {
        Ok(self.sound(this)?.volume)
    }

    fn set_volume(&mut self, this: H<host::HTMLMediaElement>, value: f64) -> R<()> {
        if !(0.0..=1.0).contains(&value) {
            return dom("IndexSizeError", "the volume is between 0 and 1");
        }
        self.sound(this)?.volume = value;
        Ok(())
    }

    fn muted(&mut self, this: H<host::HTMLMediaElement>) -> R<bool> {
        let id = self.node(this)?;
        let said = self.attribute_of(id, "muted").is_some();
        Ok(self.sound(this)?.muted.unwrap_or(said))
    }

    fn set_muted(&mut self, this: H<host::HTMLMediaElement>, value: bool) -> R<()> {
        self.sound(this)?.muted = Some(value);
        Ok(())
    }

    fn load(&mut self, _: H<host::HTMLMediaElement>) -> R<()> {
        Ok(())
    }

    fn can_play_type(
        &mut self,
        _: H<host::HTMLMediaElement>,
        _: String,
    ) -> R<host::CanPlayTypeResult> {
        Ok(host::CanPlayTypeResult::Empty)
    }

    fn pause(&mut self, _: H<host::HTMLMediaElement>) -> R<()> {
        Ok(())
    }
}

impl host::TimeRangesHost for Page {
    fn length(&mut self, _: H<host::TimeRanges>) -> R<u32> {
        Ok(0)
    }

    fn start(&mut self, _: H<host::TimeRanges>, _: u32) -> R<f64> {
        dom("IndexSizeError", "there is no such range")
    }

    fn end(&mut self, _: H<host::TimeRanges>, _: u32) -> R<f64> {
        dom("IndexSizeError", "there is no such range")
    }
}

impl host::MediaErrorHost for Page {
    fn code(&mut self, _: H<host::MediaError>) -> R<u16> {
        Ok(host::MediaError::MEDIA_ERR_SRC_NOT_SUPPORTED)
    }

    fn message(&mut self, _: H<host::MediaError>) -> R<String> {
        Ok("video and sound are not played here".to_owned())
    }
}

impl host::AudioHost for Page {
    fn construct(&mut self, src: Option<String>) -> R<H<host::HTMLAudioElement>> {
        let made = on(self.new_html("audio")?);
        self.set_plain(made, "preload", "auto")?;
        if let Some(src) = src {
            self.set_plain(made, "src", &src)?;
        }
        Ok(made)
    }
}

// ---- tables -----------------------------------------------------------------

impl Page {
    fn child_named(&self, id: NodeId, local: &str) -> Option<NodeId> {
        self.element_children(id)
            .into_iter()
            .find(|c| self.is_html(*c, local))
    }

    /// Put a part into a table in the place of the one there is.
    fn put_part<T>(&mut self, table: NodeId, local: &str, new: Option<H<T>>) -> R<()> {
        let new = new.map(|n| self.node(n)).transpose()?;
        if new.is_some_and(|n| !self.is_html(n, local)) {
            return dom(
                "HierarchyRequestError",
                &format!("the element is no {local}"),
            );
        }
        if let Some(old) = self.child_named(table, local) {
            self.take_out(old, true)?;
        }
        if let Some(new) = new {
            let before = self.place_for(table, local);
            self.insert(table, new, before)?;
        }
        Ok(())
    }

    /// What a new part of a table comes before.
    fn place_for(&self, table: NodeId, local: &str) -> Option<NodeId> {
        let past: &[&str] = match local {
            "caption" => &[],
            "thead" => &["caption", "colgroup"],
            _ => return None,
        };
        self.element_children(table)
            .into_iter()
            .find(|c| !past.iter().any(|p| self.is_html(*c, p)))
    }

    fn part<T, U>(&mut self, this: H<T>, local: &str) -> R<H<U>> {
        let table = self.node(this)?;
        if let Some(there) = self.child_named(table, local) {
            return Ok(on(there));
        }
        let new = self.new_html(local)?;
        let before = self.place_for(table, local);
        self.insert(table, new, before)?;
        Ok(on(new))
    }

    fn drop_part<T>(&mut self, this: H<T>, local: &str) -> R<()> {
        let table = self.node(this)?;
        match self.child_named(table, local) {
            Some(there) => self.take_out(there, true),
            None => Ok(()),
        }
    }

    /// Which of `count` an index is: past the end is -1, and more is an error.
    fn place(index: i32, count: usize) -> R<Option<usize>> {
        match usize::try_from(index) {
            Ok(i) if i < count => Ok(Some(i)),
            Ok(i) if i == count => Ok(None),
            Err(_) if index == -1 => Ok(None),
            _ => dom("IndexSizeError", "there are not so many"),
        }
    }

    fn rows_in(&mut self, id: NodeId) -> R<Rc<Vec<NodeId>>> {
        self.list(key::<host::HTMLCollection>(Kind::Rows.on(id)))
    }

    fn drop_row<T>(&mut self, this: H<T>, index: i32, kind: Kind) -> R<()> {
        let id = self.node(this)?;
        let all = self.list(key::<host::HTMLCollection>(kind.on(id)))?;
        let at = match usize::try_from(index) {
            Ok(i) => i,
            Err(_) if index == -1 && all.is_empty() => return Ok(()),
            Err(_) if index == -1 => all.len() - 1,
            Err(_) => usize::MAX,
        };
        match all.get(at) {
            Some(r) => self.take_out(*r, true),
            None => dom("IndexSizeError", "there are not so many"),
        }
    }
}

type Table = host::HTMLTableElement;
type Section = host::HTMLTableSectionElement;
type Row = host::HTMLTableRowElement;
type Caption = host::HTMLTableCaptionElement;

impl host::HTMLTableElementHost for Page {
    fn caption(&mut self, this: H<Table>) -> R<Option<H<Caption>>> {
        let id = self.node(this)?;
        Ok(self.child_named(id, "caption").map(on))
    }

    fn set_caption(&mut self, this: H<Table>, value: Option<H<Caption>>) -> R<()> {
        let id = self.node(this)?;
        self.put_part(id, "caption", value)
    }

    fn t_head(&mut self, this: H<Table>) -> R<Option<H<Section>>> {
        let id = self.node(this)?;
        Ok(self.child_named(id, "thead").map(on))
    }

    fn set_t_head(&mut self, this: H<Table>, value: Option<H<Section>>) -> R<()> {
        let id = self.node(this)?;
        self.put_part(id, "thead", value)
    }

    fn t_foot(&mut self, this: H<Table>) -> R<Option<H<Section>>> {
        let id = self.node(this)?;
        Ok(self.child_named(id, "tfoot").map(on))
    }

    fn set_t_foot(&mut self, this: H<Table>, value: Option<H<Section>>) -> R<()> {
        let id = self.node(this)?;
        self.put_part(id, "tfoot", value)
    }

    fn t_bodies(&mut self, this: H<Table>) -> R<H<host::HTMLCollection>> {
        Ok(Kind::Bodies.on(self.node(this)?))
    }

    fn rows(&mut self, this: H<Table>) -> R<H<host::HTMLCollection>> {
        Ok(Kind::Rows.on(self.node(this)?))
    }

    fn create_caption(&mut self, this: H<Table>) -> R<H<Caption>> {
        self.part(this, "caption")
    }

    fn delete_caption(&mut self, this: H<Table>) -> R<()> {
        self.drop_part(this, "caption")
    }

    fn create_t_head(&mut self, this: H<Table>) -> R<H<Section>> {
        self.part(this, "thead")
    }

    fn delete_t_head(&mut self, this: H<Table>) -> R<()> {
        self.drop_part(this, "thead")
    }

    fn create_t_foot(&mut self, this: H<Table>) -> R<H<Section>> {
        self.part(this, "tfoot")
    }

    fn delete_t_foot(&mut self, this: H<Table>) -> R<()> {
        self.drop_part(this, "tfoot")
    }

    fn create_t_body(&mut self, this: H<Table>) -> R<H<Section>> {
        let id = self.node(this)?;
        let new = self.new_html("tbody")?;
        let mut after = self.element_children(id).into_iter().rev();
        let last = after.find(|c| self.is_html(*c, "tbody"));
        let before = match last {
            Some(l) => self.look(l, Node::next_sibling)?,
            None => None,
        };
        self.insert(id, new, before)?;
        Ok(on(new))
    }

    fn insert_row(&mut self, this: H<Table>, index: i32) -> R<H<Row>> {
        let id = self.node(this)?;
        let rows = self.rows_in(id)?;
        let at = Page::place(index, rows.len())?;
        let row = self.new_html("tr")?;
        let next = at.and_then(|a| rows.get(a).copied());
        if let Some(next) = next
            && let Some(parent) = self.parent_of(next)
        {
            self.insert(parent, row, Some(next))?;
            return Ok(on(row));
        }
        let into = match rows.last().and_then(|l| self.parent_of(*l)) {
            Some(parent) => parent,
            None => {
                let mut all = self.element_children(id).into_iter().rev();
                match all.find(|c| self.is_html(*c, "tbody")) {
                    Some(b) => b,
                    None => self.create_t_body(this).and_then(|b| self.node(b))?,
                }
            }
        };
        self.insert(into, row, None)?;
        Ok(on(row))
    }

    fn delete_row(&mut self, this: H<Table>, index: i32) -> R<()> {
        self.drop_row(this, index, Kind::Rows)
    }
}

impl host::HTMLTableSectionElementHost for Page {
    fn rows(&mut self, this: H<Section>) -> R<H<host::HTMLCollection>> {
        Ok(Kind::Rows.on(self.node(this)?))
    }

    fn insert_row(&mut self, this: H<Section>, index: i32) -> R<H<Row>> {
        let id = self.node(this)?;
        let rows = self.rows_in(id)?;
        let at = Page::place(index, rows.len())?;
        let row = self.new_html("tr")?;
        self.insert(id, row, at.and_then(|a| rows.get(a).copied()))?;
        Ok(on(row))
    }

    fn delete_row(&mut self, this: H<Section>, index: i32) -> R<()> {
        self.drop_row(this, index, Kind::Rows)
    }
}

/// Where something is in a list, or -1.
fn index_in(list: &[NodeId], id: NodeId) -> i32 {
    let at = list.iter().position(|r| *r == id);
    at.and_then(|a| i32::try_from(a).ok()).unwrap_or(-1)
}

impl host::HTMLTableRowElementHost for Page {
    fn row_index(&mut self, this: H<Row>) -> R<i32> {
        let id = self.node(this)?;
        let mut at = self.parent_of(id);
        while let Some(up) = at {
            if self.is_html(up, "table") {
                return Ok(index_in(&self.rows_in(up)?, id));
            }
            at = self.parent_of(up);
        }
        Ok(-1)
    }

    fn section_row_index(&mut self, this: H<Row>) -> R<i32> {
        let id = self.node(this)?;
        match self.parent_of(id) {
            Some(up) => Ok(index_in(&self.rows_in(up)?, id)),
            None => Ok(-1),
        }
    }

    fn cells(&mut self, this: H<Row>) -> R<H<host::HTMLCollection>> {
        Ok(Kind::Cells.on(self.node(this)?))
    }

    fn insert_cell(&mut self, this: H<Row>, index: i32) -> R<H<host::HTMLTableCellElement>> {
        let id = self.node(this)?;
        let cells = self.list(key::<host::HTMLCollection>(Kind::Cells.on(id)))?;
        let at = Page::place(index, cells.len())?;
        let cell = self.new_html("td")?;
        self.insert(id, cell, at.and_then(|a| cells.get(a).copied()))?;
        Ok(on(cell))
    }

    fn delete_cell(&mut self, this: H<Row>, index: i32) -> R<()> {
        self.drop_row(this, index, Kind::Cells)
    }
}

impl host::HTMLTableCellElementHost for Page {
    fn cell_index(&mut self, this: H<host::HTMLTableCellElement>) -> R<i32> {
        let id = self.node(this)?;
        let Some(row) = self.parent_of(id).filter(|p| self.is_html(*p, "tr")) else {
            return Ok(-1);
        };
        let cells = self.list(key::<host::HTMLCollection>(Kind::Cells.on(row)))?;
        Ok(index_in(&cells, id))
    }

    fn scope(&mut self, this: H<host::HTMLTableCellElement>) -> R<String> {
        let known = &["row", "col", "rowgroup", "colgroup"];
        self.choice(this, "scope", known, "", "")
    }

    fn set_scope(&mut self, this: H<host::HTMLTableCellElement>, value: String) -> R<()> {
        self.set_plain(this, "scope", &value)
    }
}

// ---- controls ---------------------------------------------------------------

impl host::HTMLFormElementHost for Page {
    fn action(&mut self, this: H<HTMLFormElement>) -> R<String> {
        self.address_attribute(this, "action")
    }

    fn autocomplete(&mut self, this: H<HTMLFormElement>) -> R<String> {
        self.choice(this, "autocomplete", &["on", "off"], "on", "on")
    }

    fn set_autocomplete(&mut self, this: H<HTMLFormElement>, value: String) -> R<()> {
        self.set_plain(this, "autocomplete", &value)
    }

    fn enctype(&mut self, this: H<HTMLFormElement>) -> R<String> {
        self.choice(this, "enctype", ENCODINGS, URLENCODED, URLENCODED)
    }

    fn set_enctype(&mut self, this: H<HTMLFormElement>, value: String) -> R<()> {
        self.set_plain(this, "enctype", &value)
    }

    fn encoding(&mut self, this: H<HTMLFormElement>) -> R<String> {
        host::HTMLFormElementHost::enctype(self, this)
    }

    fn set_encoding(&mut self, this: H<HTMLFormElement>, value: String) -> R<()> {
        self.set_plain(this, "enctype", &value)
    }

    fn method(&mut self, this: H<HTMLFormElement>) -> R<String> {
        self.choice(this, "method", METHODS, "get", "get")
    }

    fn set_method(&mut self, this: H<HTMLFormElement>, value: String) -> R<()> {
        self.set_plain(this, "method", &value)
    }

    fn elements(&mut self, this: H<HTMLFormElement>) -> R<H<host::HTMLFormControlsCollection>> {
        Ok(Kind::Elements.on(self.node(this)?))
    }

    fn length(&mut self, this: H<HTMLFormElement>) -> R<u32> {
        let id = self.node(this)?;
        Ok(length(self.controls_of(id).len()))
    }

    fn anonymous_getter(&mut self, this: H<HTMLFormElement>, index: u32) -> R<H<host::Element>> {
        let id = self.node(this)?;
        match self.controls_of(id).get(index as usize) {
            Some(c) => Ok(on(*c)),
            None => Err(rt::HostError::Range("there are not so many".to_owned())),
        }
    }

    fn anonymous_getter_2(
        &mut self,
        this: H<HTMLFormElement>,
        name: String,
    ) -> R<Option<host::RadioNodeListOrElement>> {
        let id = self.node(this)?;
        self.named_control(id, &name)
    }
}

impl host::HTMLLabelElementHost for Page {
    fn form(&mut self, this: H<host::HTMLLabelElement>) -> R<Option<H<HTMLFormElement>>> {
        let id = self.node(this)?;
        let control = self.labelled(id);
        Ok(control.and_then(|c| self.form_of(c)).map(on))
    }

    fn control(&mut self, this: H<host::HTMLLabelElement>) -> R<Option<H<HTMLElement>>> {
        let id = self.node(this)?;
        Ok(self.labelled(id).map(on))
    }
}

/// How an input's `value` goes with its attribute.
#[derive(PartialEq, Eq)]
enum ValueMode {
    Value,
    Default,
    On,
    Files,
}

fn value_mode(kind: &str) -> ValueMode {
    match kind {
        "checkbox" | "radio" => ValueMode::On,
        "file" => ValueMode::Files,
        k if TEXT_TYPES.contains(&k) => ValueMode::Value,
        _ => ValueMode::Default,
    }
}

/// What was in an `<input>` before its `type` became another: how it held its value, and the
/// text where that was not its attribute.
pub(super) struct Typed(ValueMode, String);

impl Page {
    /// See [`Typed`]. Nothing for any other change.
    pub(super) fn typed_before(&mut self, id: NodeId, name: &px_dom::QualName) -> Option<Typed> {
        if &*name.local != "type" || !name.ns.is_empty() || !self.is_html(id, "input") {
            return None;
        }
        let mode = value_mode(&self.input_type(id));
        let text = if mode == ValueMode::Value {
            self.text_held(id)
        } else {
            String::new()
        };
        Some(Typed(mode, text))
    }

    /// HTML, the type change steps of an input.
    pub(super) fn another_type(&mut self, id: NodeId, was: Typed) -> R<()> {
        let now = value_mode(&self.input_type(id));
        let given = self.attribute_of(id, "value").unwrap_or_default();
        match (was.0, now) {
            (ValueMode::Value, ValueMode::Default | ValueMode::On) if !was.1.is_empty() => {
                self.put_attribute(id, px_dom::name_of("", None, "value"), &was.1)
            }
            (ValueMode::Value, ValueMode::Value) | (_, ValueMode::Default | ValueMode::On) => {
                Ok(())
            }
            (_, ValueMode::Value) => {
                let text = self.cleaned(id, given);
                self.hold(id, Holds::Text, Held::Text(text));
                Ok(())
            }
            (_, ValueMode::Files) => {
                self.hold(id, Holds::Files, Held::Files(Vec::new()));
                Ok(())
            }
        }
    }
}

type Input = host::HTMLInputElement;

impl Page {
    fn files_held(&mut self, id: NodeId) -> Vec<Picked> {
        match self.held(id, Holds::Files) {
            Some(Held::Files(f)) => f,
            _ => Vec::new(),
        }
    }

    /// The text field this is, or an error for a member it has not.
    fn selectable(&self, this: H<Input>) -> R<Option<NodeId>> {
        let id = self.node(this)?;
        let kind = self.input_type(id);
        let has = matches!(
            kind.as_str(),
            "text" | "search" | "tel" | "url" | "password"
        );
        Ok(has.then_some(id))
    }

    fn must_select(&self, this: H<Input>) -> R<NodeId> {
        match self.selectable(this)? {
            Some(id) => Ok(id),
            None => dom("InvalidStateError", "no text can be selected in it"),
        }
    }

    /// HTML "value sanitization algorithm".
    fn cleaned(&self, id: NodeId, value: String) -> String {
        form::cleaned(&self.arena.borrow(), id, &value)
    }

    /// The kind of an `<input>`, where what it holds is a number or a date.
    fn counting(&self, id: NodeId) -> Option<form::Kind> {
        let arena = self.arena.borrow();
        arena.get(id).and_then(form::kind_of).filter(|k| match k {
            form::Kind::Range => true,
            form::Kind::Text(k) => *k == TextKind::Number || k.is_when(),
            _ => false,
        })
    }

    /// HTML "stepUp()" and "stepDown()".
    fn step(&mut self, this: H<Input>, by: i32) -> R<()> {
        let id = self.node(this)?;
        let Some(kind) = self.counting(id) else {
            return dom("InvalidStateError", "its value is no number");
        };
        let (unit, usual, start) = form::step_facts(kind);
        let given = self.attribute_of(id, "step").unwrap_or_default();
        if given.trim().eq_ignore_ascii_case("any") {
            return dom("InvalidStateError", "it has no steps");
        }
        let step = given.trim().parse::<f64>().ok();
        let step = step
            .filter(|s| *s > 0.0 && s.is_finite())
            .map_or(usual, |s| s * unit);
        let read = |p: &Page, name: &str| form::reads(kind, &p.attribute_of(id, name)?);
        let (min, max) = (read(self, "min"), read(self, "max"));
        if matches!((min, max), (Some(a), Some(b)) if a > b) {
            return Ok(());
        }
        let base = min.or_else(|| read(self, "value")).unwrap_or(start);
        let now = form::reads(kind, &self.text_held(id)).unwrap_or(0.0);
        let steps = (now - base) / step;
        let whole = (steps - steps.round()).abs() < 1e-9;
        let by = f64::from(by);
        let to = if whole {
            steps.round() + by
        } else if by > 0.0 {
            steps.ceil() + by - 1.0
        } else {
            steps.floor() + by + 1.0
        };
        let mut new = base + to * step;
        if let Some(max) = max.filter(|m| new > *m) {
            new = base + ((max - base) / step + 1e-9).floor() * step;
        }
        if let Some(min) = min {
            new = new.max(min);
        }
        // Up never goes down, nor down up.
        if (by > 0.0 && new < now) || (by < 0.0 && new > now) {
            return Ok(());
        }
        if let Some(text) = form::writes(kind, (new * 1e9).round() / 1e9) {
            self.hold(id, Holds::Text, Held::Text(text));
        }
        Ok(())
    }
}

/// The kind of a field whose value is a moment that `Date` has too.
fn dated(page: &Rc<RefCell<Page>>, this: H<Input>) -> Option<(NodeId, TextKind)> {
    let page = page.borrow();
    let id = page.node(this).ok()?;
    match page.counting(id)? {
        form::Kind::Text(k) if k.is_when() && k != TextKind::DateTime => Some((id, k)),
        _ => None,
    }
}

/// `valueAsDate`: the moment a date, a month, a week or a time stands for, or null.
pub(super) fn value_as_date(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<Input>,
) -> JsResult<JsValue> {
    let Some((id, kind)) = dated(page, this) else {
        return Ok(JsValue::null());
    };
    let held = page.borrow_mut().text_held(id);
    let ms = when::read(kind, &held).map(|n| match kind {
        TextKind::Month => {
            when::days_from_civil(1970 + n.div_euclid(12), n.rem_euclid(12) + 1, 1) * when::DAY
        }
        _ => n,
    });
    let Some(ms) = ms else {
        return Ok(JsValue::null());
    };
    let date = JsDate::new(ctx);
    date.set_time(ms as f64, ctx)?;
    Ok(date.into())
}

pub(super) fn set_value_as_date(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<Input>,
    value: &JsValue,
) -> JsResult<()> {
    let Some((id, kind)) = dated(page, this) else {
        let why = "its value is no date";
        return Err(boa::dom_exception(ctx, "InvalidStateError", why));
    };
    let ms = if value.is_null() {
        None
    } else {
        let date = value.as_object().map(JsDate::from_object);
        let Some(Ok(date)) = date else {
            return Err(JsNativeError::typ().with_message("that is no Date").into());
        };
        let ms = date.get_time(ctx)?.to_number(ctx)?;
        ms.is_finite().then_some(ms as i64)
    };
    let text = ms.and_then(|ms| match kind {
        TextKind::Month => {
            let (y, m, _) = when::civil(ms.div_euclid(when::DAY));
            when::write(kind, (y - 1970) * 12 + m - 1)
        }
        _ => when::write(kind, ms),
    });
    let held = Held::Text(text.unwrap_or_default());
    page.borrow_mut().hold(id, Holds::Text, held);
    Ok(())
}

impl host::HTMLInputElementHost for Page {
    fn webkit_entries(&mut self, _: H<Input>) -> R<Vec<rt::ScriptValue>> {
        Ok(Vec::new())
    }

    range_text!(host::HTMLInputElement, must_select);

    fn files(&mut self, this: H<Input>) -> R<Option<H<host::FileList>>> {
        let id = self.node(this)?;
        if self.input_type(id) != "file" {
            return Ok(None);
        }
        let held = self.files_held(id);
        Ok(Some(self.list_of_files(id, &held)))
    }

    fn set_files(&mut self, this: H<Input>, value: Option<H<host::FileList>>) -> R<()> {
        let id = self.node(this)?;
        if let Some(list) = value
            && self.input_type(id) == "file"
        {
            // Files that the reader picked before, or that the page made itself.
            let files = self.files_in(list)?;
            self.hold(id, Holds::Files, Held::Files(files));
        }
        Ok(())
    }

    fn show_picker(&mut self, this: H<Input>) -> R<()> {
        let node = self.node(this)?;
        if self.attribute_of(node, "disabled").is_some() {
            return dom("InvalidStateError", "it cannot be changed");
        }
        // Whether the reader has done anything is for the window to know.
        self.ask(Ask::Show { node });
        Ok(())
    }

    fn list(&mut self, this: H<Input>) -> R<Option<H<host::HTMLDataListElement>>> {
        let id = self.node(this)?;
        let Some(name) = self.attribute_of(id, "list") else {
            return Ok(None);
        };
        let arena = self.arena.borrow();
        let root = arena.ancestors(id).last().unwrap_or(id);
        let found = arena.descendants(root).find(|n| {
            arena.attribute(*n, "id") == Some(&name)
                && arena.get(*n).is_some_and(|n| n.is_html("datalist"))
        });
        Ok(found.map(on))
    }

    constraints!(host::HTMLInputElement);

    fn popover_target_element(
        &mut self,
        this: H<host::HTMLInputElement>,
    ) -> R<Option<H<host::Element>>> {
        self.button_target(this, "popovertarget")
    }

    fn set_popover_target_element(
        &mut self,
        this: H<host::HTMLInputElement>,
        value: Option<H<host::Element>>,
    ) -> R<()> {
        self.set_button_target(this, "popovertarget", value)
    }

    fn popover_target_action(&mut self, this: H<host::HTMLInputElement>) -> R<String> {
        let known = &["toggle", "show", "hide"];
        self.choice(this, "popovertargetaction", known, "toggle", "toggle")
    }

    fn set_popover_target_action(
        &mut self,
        this: H<host::HTMLInputElement>,
        value: String,
    ) -> R<()> {
        self.set_plain(this, "popovertargetaction", &value)
    }

    fn autocomplete(&mut self, this: H<Input>) -> R<String> {
        Ok(self.plain(this, "autocomplete")?.to_ascii_lowercase())
    }

    fn checked(&mut self, this: H<Input>) -> R<bool> {
        let id = self.node(this)?;
        Ok(self.is_on(id))
    }

    fn set_checked(&mut self, this: H<Input>, value: bool) -> R<()> {
        let id = self.node(this)?;
        self.turn(id, value);
        Ok(())
    }

    fn form(&mut self, this: H<Input>) -> R<Option<H<HTMLFormElement>>> {
        self.form_handle(this)
    }

    fn form_action(&mut self, this: H<Input>) -> R<String> {
        self.address_attribute(this, "formaction")
    }

    fn form_enctype(&mut self, this: H<Input>) -> R<String> {
        self.choice(this, "formenctype", ENCODINGS, "", URLENCODED)
    }

    fn set_form_enctype(&mut self, this: H<Input>, value: String) -> R<()> {
        self.set_plain(this, "formenctype", &value)
    }

    fn form_method(&mut self, this: H<Input>) -> R<String> {
        self.choice(this, "formmethod", METHODS, "", "get")
    }

    fn set_form_method(&mut self, this: H<Input>, value: String) -> R<()> {
        self.set_plain(this, "formmethod", &value)
    }

    fn height(&mut self, this: H<Input>) -> R<u32> {
        Ok(self.shown_size(this)?.1)
    }

    fn indeterminate(&mut self, this: H<Input>) -> R<bool> {
        let id = self.node(this)?;
        Ok(self.undecided.contains(&id))
    }

    fn set_indeterminate(&mut self, this: H<Input>, value: bool) -> R<()> {
        let id = self.node(this)?;
        if value {
            self.undecided.insert(id);
        } else {
            self.undecided.remove(&id);
        }
        Ok(())
    }

    fn r#type(&mut self, this: H<Input>) -> R<String> {
        let id = self.node(this)?;
        Ok(self.input_type(id))
    }

    fn set_type(&mut self, this: H<Input>, value: String) -> R<()> {
        self.set_plain(this, "type", &value)
    }

    fn value(&mut self, this: H<Input>) -> R<String> {
        let id = self.node(this)?;
        let given = self.attribute_of(id, "value");
        Ok(match value_mode(&self.input_type(id)) {
            // What the reader is still typing may be no date yet.
            ValueMode::Value => {
                let held = self.text_held(id);
                self.cleaned(id, held)
            }
            ValueMode::Default => given.unwrap_or_default(),
            ValueMode::On => given.unwrap_or_else(|| "on".to_owned()),
            ValueMode::Files => {
                let held = self.files_held(id);
                // It has said so since browsers stopped telling where a file is.
                let first = held.first().map(|f| format!("C:\\fakepath\\{}", f.name));
                first.unwrap_or_default()
            }
        })
    }

    fn set_value(&mut self, this: H<Input>, value: String) -> R<()> {
        let id = self.node(this)?;
        match value_mode(&self.input_type(id)) {
            ValueMode::Value => {
                let value = self.cleaned(id, value.replace(['\n', '\r'], ""));
                if self.text_held(id) != value {
                    self.hold(id, Holds::Text, Held::Text(value));
                    let end = self.text_held(id).encode_utf16().count();
                    self.select_text(id, end, end);
                }
                Ok(())
            }
            ValueMode::Default | ValueMode::On => self.set_plain(this, "value", &value),
            ValueMode::Files if value.is_empty() => {
                self.hold(id, Holds::Files, Held::Files(Vec::new()));
                Ok(())
            }
            ValueMode::Files => dom("InvalidStateError", "a page cannot choose a file"),
        }
    }

    fn value_as_number(&mut self, this: H<Input>) -> R<f64> {
        let id = self.node(this)?;
        let kind = self.counting(id);
        let held = self.text_held(id);
        Ok(kind.and_then(|k| form::reads(k, &held)).unwrap_or(f64::NAN))
    }

    fn set_value_as_number(&mut self, this: H<Input>, value: f64) -> R<()> {
        let id = self.node(this)?;
        let Some(kind) = self.counting(id) else {
            return dom("InvalidStateError", "its value is no number");
        };
        if value.is_infinite() {
            return Err(rt::HostError::Type(
                "it has to be a finite number".to_owned(),
            ));
        }
        let text = form::writes(kind, value).unwrap_or_default();
        self.hold(id, Holds::Text, Held::Text(text));
        Ok(())
    }

    fn width(&mut self, this: H<Input>) -> R<u32> {
        Ok(self.shown_size(this)?.0)
    }

    fn labels(&mut self, this: H<Input>) -> R<Option<H<host::NodeList>>> {
        let id = self.node(this)?;
        if self.input_type(id) == "hidden" {
            return Ok(None);
        }
        self.labels_of(this).map(Some)
    }

    fn selection_start(&mut self, this: H<Input>) -> R<Option<u32>> {
        let id = self.selectable(this)?;
        Ok(id.map(|id| length(self.selection(id).0)))
    }

    fn set_selection_start(&mut self, this: H<Input>, value: Option<u32>) -> R<()> {
        let id = self.must_select(this)?;
        let start = value.unwrap_or(0) as usize;
        let end = self.selection(id).1.max(start);
        self.select_text(id, start, end);
        Ok(())
    }

    fn selection_end(&mut self, this: H<Input>) -> R<Option<u32>> {
        let id = self.selectable(this)?;
        Ok(id.map(|id| length(self.selection(id).1)))
    }

    fn set_selection_end(&mut self, this: H<Input>, value: Option<u32>) -> R<()> {
        let id = self.must_select(this)?;
        let start = self.selection(id).0;
        self.select_text(id, start, value.unwrap_or(0) as usize);
        Ok(())
    }

    fn selection_direction(&mut self, this: H<Input>) -> R<Option<String>> {
        let id = self.selectable(this)?;
        Ok(id.map(|id| self.way(id).to_owned()))
    }

    fn set_selection_direction(&mut self, this: H<Input>, way: Option<String>) -> R<()> {
        let id = self.must_select(this)?;
        let (from, to) = self.selection(id);
        self.select_text_so(id, from, to, way);
        Ok(())
    }

    fn step_up(&mut self, this: H<Input>, n: i32) -> R<()> {
        self.step(this, n)
    }

    fn step_down(&mut self, this: H<Input>, n: i32) -> R<()> {
        self.step(this, n.saturating_neg())
    }

    fn select(&mut self, this: H<Input>) -> R<()> {
        if let Some(id) = self.selectable(this)? {
            self.select_text(id, 0, usize::MAX);
        }
        Ok(())
    }

    fn set_selection_range(
        &mut self,
        this: H<Input>,
        start: u32,
        end: u32,
        way: Option<String>,
    ) -> R<()> {
        let id = self.must_select(this)?;
        self.select_text_so(id, start as usize, end as usize, way);
        Ok(())
    }
}

type Button = host::HTMLButtonElement;

impl host::HTMLButtonElementHost for Page {
    constraints!(host::HTMLButtonElement);

    fn popover_target_element(&mut self, this: H<Button>) -> R<Option<H<host::Element>>> {
        self.button_target(this, "popovertarget")
    }

    fn set_popover_target_element(
        &mut self,
        this: H<Button>,
        value: Option<H<host::Element>>,
    ) -> R<()> {
        self.set_button_target(this, "popovertarget", value)
    }

    fn popover_target_action(&mut self, this: H<Button>) -> R<String> {
        let known = &["toggle", "show", "hide"];
        self.choice(this, "popovertargetaction", known, "toggle", "toggle")
    }

    fn set_popover_target_action(&mut self, this: H<Button>, value: String) -> R<()> {
        self.set_plain(this, "popovertargetaction", &value)
    }

    fn command(&mut self, this: H<Button>) -> R<String> {
        let id = self.node(this)?;
        Ok(self.command_of(id).unwrap_or_default())
    }

    fn set_command(&mut self, this: H<Button>, value: String) -> R<()> {
        self.set_plain(this, "command", &value)
    }

    fn command_for_element(&mut self, this: H<Button>) -> R<Option<H<host::Element>>> {
        self.button_target(this, "commandfor")
    }

    fn set_command_for_element(
        &mut self,
        this: H<Button>,
        value: Option<H<host::Element>>,
    ) -> R<()> {
        self.set_button_target(this, "commandfor", value)
    }

    fn form(&mut self, this: H<Button>) -> R<Option<H<HTMLFormElement>>> {
        self.form_handle(this)
    }

    fn form_action(&mut self, this: H<Button>) -> R<String> {
        self.address_attribute(this, "formaction")
    }

    fn form_enctype(&mut self, this: H<Button>) -> R<String> {
        self.choice(this, "formenctype", ENCODINGS, "", URLENCODED)
    }

    fn set_form_enctype(&mut self, this: H<Button>, value: String) -> R<()> {
        self.set_plain(this, "formenctype", &value)
    }

    fn form_method(&mut self, this: H<Button>) -> R<String> {
        self.choice(this, "formmethod", METHODS, "", "get")
    }

    fn set_form_method(&mut self, this: H<Button>, value: String) -> R<()> {
        self.set_plain(this, "formmethod", &value)
    }

    fn r#type(&mut self, this: H<Button>) -> R<String> {
        let id = self.node(this)?;
        Ok(self.button_type(id))
    }

    fn labels(&mut self, this: H<Button>) -> R<H<host::NodeList>> {
        self.labels_of(this)
    }
}

type Select = host::HTMLSelectElement;
type Choice = host::HTMLOptionElement;

impl Page {
    fn option_text(&self, option: NodeId) -> String {
        let arena = self.arena.borrow();
        let is_script = |n: &NodeId| {
            let name = arena.get(*n).and_then(Node::element_name);
            name.is_some_and(|n| &*n.local == "script")
        };
        let mut text = String::new();
        for n in arena.descendants(option) {
            if let Some(t) = arena.get(n).and_then(Node::text)
                && !arena
                    .ancestors(n)
                    .take_while(|a| *a != option)
                    .any(|a| is_script(&a))
            {
                text.push_str(t);
            }
        }
        super::document::words_of(&text)
    }

    fn option_value(&self, option: NodeId) -> String {
        self.attribute_of(option, "value")
            .unwrap_or_else(|| self.option_text(option))
    }

    /// The select an option is in, and which of its options it is.
    fn select_with(&mut self, option: NodeId) -> R<Option<(NodeId, usize)>> {
        let select = {
            let arena = self.arena.borrow();
            let is = |id: NodeId, name: &str| arena.get(id).is_some_and(|n| n.is_html(name));
            let mut up = arena.ancestors(option);
            let around = up.find(|a| is(*a, "select") || is(*a, "option") || is(*a, "datalist"));
            around.filter(|a| is(*a, "select"))
        };
        let Some(select) = select else {
            return Ok(None);
        };
        let all = self.options_of(select)?;
        Ok(all.iter().position(|o| *o == option).map(|i| (select, i)))
    }
}

impl host::HTMLSelectElementHost for Page {
    fn show_picker(&mut self, this: H<Select>) -> R<()> {
        let node = self.node(this)?;
        if self.attribute_of(node, "disabled").is_some() {
            return dom("InvalidStateError", "it cannot be changed");
        }
        self.ask(Ask::Show { node });
        Ok(())
    }

    constraints!(host::HTMLSelectElement);

    fn autocomplete(&mut self, this: H<Select>) -> R<String> {
        Ok(self.plain(this, "autocomplete")?.to_ascii_lowercase())
    }

    fn form(&mut self, this: H<Select>) -> R<Option<H<HTMLFormElement>>> {
        self.form_handle(this)
    }

    fn r#type(&mut self, this: H<Select>) -> R<String> {
        let id = self.node(this)?;
        let several = self.attribute_of(id, "multiple").is_some();
        Ok(if several {
            "select-multiple"
        } else {
            "select-one"
        }
        .to_owned())
    }

    fn options(&mut self, this: H<Select>) -> R<H<host::HTMLOptionsCollection>> {
        Ok(Kind::Options.on(self.node(this)?))
    }

    fn length(&mut self, this: H<Select>) -> R<u32> {
        let id = self.node(this)?;
        Ok(length(self.options_of(id)?.len()))
    }

    fn set_length(&mut self, this: H<Select>, value: u32) -> R<()> {
        let id = self.node(this)?;
        self.set_option_count(id, value)
    }

    fn selected_options(&mut self, this: H<Select>) -> R<H<host::HTMLCollection>> {
        Ok(Kind::SelectedOptions.on(self.node(this)?))
    }

    fn selected_index(&mut self, this: H<Select>) -> R<i32> {
        let id = self.node(this)?;
        let first = self.chosen(id).first().copied();
        Ok(first.and_then(|f| i32::try_from(f).ok()).unwrap_or(-1))
    }

    fn set_selected_index(&mut self, this: H<Select>, value: i32) -> R<()> {
        let id = self.node(this)?;
        let count = self.options_of(id)?.len();
        let which = usize::try_from(value).ok().filter(|v| *v < count);
        self.choose(id, which.into_iter().collect());
        Ok(())
    }

    fn value(&mut self, this: H<Select>) -> R<String> {
        let id = self.node(this)?;
        let first = self.chosen(id).first().copied();
        let all = self.options_of(id)?;
        let option = first.and_then(|f| all.get(f));
        Ok(option.map(|o| self.option_value(*o)).unwrap_or_default())
    }

    fn set_value(&mut self, this: H<Select>, value: String) -> R<()> {
        let id = self.node(this)?;
        let all = self.options_of(id)?;
        let which = all.iter().position(|o| self.option_value(*o) == value);
        self.choose(id, which.into_iter().collect());
        Ok(())
    }

    fn labels(&mut self, this: H<Select>) -> R<H<host::NodeList>> {
        self.labels_of(this)
    }

    fn item(&mut self, this: H<Select>, index: u32) -> R<Option<H<Choice>>> {
        let id = self.node(this)?;
        Ok(self.options_of(id)?.get(index as usize).copied().map(on))
    }

    fn named_item(&mut self, this: H<Select>, name: String) -> R<Option<H<Choice>>> {
        let id = self.node(this)?;
        let list: H<host::HTMLCollection> = Kind::Options.on(id);
        let found = host::HTMLCollectionHost::named_item(self, list, name)?;
        Ok(found.map(super::cast))
    }

    fn add(
        &mut self,
        this: H<Select>,
        element: host::HTMLOptionElementOrHTMLOptGroupElement,
        before: Option<host::HTMLElementOrLong>,
    ) -> R<()> {
        let id = self.node(this)?;
        self.add_option(id, element, before)
    }

    fn anonymous_setter(
        &mut self,
        this: H<Select>,
        index: u32,
        option: Option<H<Choice>>,
    ) -> R<()> {
        let id = self.node(this)?;
        self.set_option(id, index, option)
    }

    fn remove(&mut self, this: H<Select>, index: Option<i32>) -> R<()> {
        let id = self.node(this)?;
        match index {
            Some(i) => self.remove_option(id, i),
            None => self.take_out(id, true),
        }
    }
}

impl host::HTMLDataListElementHost for Page {
    fn options(&mut self, this: H<host::HTMLDataListElement>) -> R<H<host::HTMLCollection>> {
        Ok(Kind::DataOptions.on(self.node(this)?))
    }
}

impl host::HTMLOptionElementHost for Page {
    fn form(&mut self, this: H<Choice>) -> R<Option<H<HTMLFormElement>>> {
        let id = self.node(this)?;
        let select = self.select_with(id)?;
        Ok(select.and_then(|s| self.form_of(s.0)).map(on))
    }

    fn label(&mut self, this: H<Choice>) -> R<String> {
        let id = self.node(this)?;
        let label = self.attribute_of(id, "label").filter(|l| !l.is_empty());
        Ok(label.unwrap_or_else(|| self.option_text(id)))
    }

    fn selected(&mut self, this: H<Choice>) -> R<bool> {
        let id = self.node(this)?;
        match self.select_with(id)? {
            Some((select, i)) => Ok(self.chosen(select).contains(&i)),
            None => Ok(match self.loose.get(&(id, Holds::On)) {
                Some(Held::On(on)) => *on,
                _ => self.attribute_of(id, "selected").is_some(),
            }),
        }
    }

    fn set_selected(&mut self, this: H<Choice>, value: bool) -> R<()> {
        let id = self.node(this)?;
        let Some((select, i)) = self.select_with(id)? else {
            self.loose.insert((id, Holds::On), Held::On(value));
            return Ok(());
        };
        let several = self.attribute_of(select, "multiple").is_some();
        let mut chosen = self.chosen(select);
        chosen.retain(|c| *c != i && several);
        if value {
            chosen.push(i);
            chosen.sort_unstable();
        } else if !several && !chosen.is_empty() {
            return Ok(());
        } else if !several && self.number_attribute(on::<Select>(select), "size", 0)? <= 1 {
            // A menu always shows one (HTML, "ask for a reset").
            let all = self.options_of(select)?;
            let can = |o: &NodeId| self.attribute_of(*o, "disabled").is_none();
            chosen.extend(all.iter().position(can));
        }
        self.choose(select, chosen);
        Ok(())
    }

    fn value(&mut self, this: H<Choice>) -> R<String> {
        let id = self.node(this)?;
        Ok(self.option_value(id))
    }

    fn text(&mut self, this: H<Choice>) -> R<String> {
        let id = self.node(this)?;
        Ok(self.option_text(id))
    }

    fn set_text(&mut self, this: H<Choice>, value: String) -> R<()> {
        let id = self.node(this)?;
        self.set_text_of(id, &value)
    }

    fn index(&mut self, this: H<Choice>) -> R<i32> {
        let id = self.node(this)?;
        let at = self.select_with(id)?.map_or(0, |s| s.1);
        Ok(i32::try_from(at).unwrap_or(0))
    }
}

impl host::OptionHost for Page {
    fn construct(
        &mut self,
        text: String,
        value: Option<String>,
        default_selected: bool,
        selected: bool,
    ) -> R<H<Choice>> {
        let id = self.new_html("option")?;
        self.set_text_of(id, &text)?;
        let made = on(id);
        if let Some(v) = value {
            self.set_plain(made, "value", &v)?;
        }
        if default_selected {
            self.set_plain(made, "selected", "")?;
        }
        self.loose.insert((id, Holds::On), Held::On(selected));
        Ok(made)
    }
}

type Area = host::HTMLTextAreaElement;

impl host::HTMLTextAreaElementHost for Page {
    range_text!(host::HTMLTextAreaElement, node);

    constraints!(host::HTMLTextAreaElement);

    fn autocomplete(&mut self, this: H<Area>) -> R<String> {
        Ok(self.plain(this, "autocomplete")?.to_ascii_lowercase())
    }

    fn form(&mut self, this: H<Area>) -> R<Option<H<HTMLFormElement>>> {
        self.form_handle(this)
    }

    fn r#type(&mut self, _: H<Area>) -> R<String> {
        Ok("textarea".to_owned())
    }

    fn default_value(&mut self, this: H<Area>) -> R<String> {
        let id = self.node(this)?;
        Ok(self.child_text(id))
    }

    fn set_default_value(&mut self, this: H<Area>, value: String) -> R<()> {
        let id = self.node(this)?;
        self.set_text_of(id, &value)
    }

    fn value(&mut self, this: H<Area>) -> R<String> {
        let id = self.node(this)?;
        Ok(self.text_held(id))
    }

    fn set_value(&mut self, this: H<Area>, value: String) -> R<()> {
        let id = self.node(this)?;
        let value = value.replace("\r\n", "\n").replace('\r', "\n");
        if self.text_held(id) != value {
            self.hold(id, Holds::Text, Held::Text(value));
            let end = self.text_held(id).encode_utf16().count();
            self.select_text(id, end, end);
        }
        Ok(())
    }

    fn text_length(&mut self, this: H<Area>) -> R<u32> {
        let id = self.node(this)?;
        Ok(length(self.text_held(id).encode_utf16().count()))
    }

    fn labels(&mut self, this: H<Area>) -> R<H<host::NodeList>> {
        self.labels_of(this)
    }

    fn selection_start(&mut self, this: H<Area>) -> R<u32> {
        let id = self.node(this)?;
        Ok(length(self.selection(id).0))
    }

    fn set_selection_start(&mut self, this: H<Area>, value: u32) -> R<()> {
        let id = self.node(this)?;
        let end = self.selection(id).1.max(value as usize);
        self.select_text(id, value as usize, end);
        Ok(())
    }

    fn selection_end(&mut self, this: H<Area>) -> R<u32> {
        let id = self.node(this)?;
        Ok(length(self.selection(id).1))
    }

    fn set_selection_end(&mut self, this: H<Area>, value: u32) -> R<()> {
        let id = self.node(this)?;
        let start = self.selection(id).0;
        self.select_text(id, start, value as usize);
        Ok(())
    }

    fn selection_direction(&mut self, this: H<Area>) -> R<String> {
        let id = self.node(this)?;
        Ok(self.way(id).to_owned())
    }

    fn set_selection_direction(&mut self, this: H<Area>, way: String) -> R<()> {
        let id = self.node(this)?;
        let (from, to) = self.selection(id);
        self.select_text_so(id, from, to, Some(way));
        Ok(())
    }

    fn select(&mut self, this: H<Area>) -> R<()> {
        let id = self.node(this)?;
        self.select_text(id, 0, usize::MAX);
        Ok(())
    }

    fn set_selection_range(
        &mut self,
        this: H<Area>,
        start: u32,
        end: u32,
        way: Option<String>,
    ) -> R<()> {
        let id = self.node(this)?;
        self.select_text_so(id, start as usize, end as usize, way);
        Ok(())
    }
}

type Output = host::HTMLOutputElement;

impl host::HTMLOutputElementHost for Page {
    constraints!(host::HTMLOutputElement);

    fn form(&mut self, this: H<Output>) -> R<Option<H<HTMLFormElement>>> {
        self.form_handle(this)
    }

    fn r#type(&mut self, _: H<Output>) -> R<String> {
        Ok("output".to_owned())
    }

    fn default_value(&mut self, this: H<Output>) -> R<String> {
        let id = self.node(this)?;
        let own = self.outputs.get(&id).cloned();
        Ok(own.unwrap_or_else(|| self.text_of(id)))
    }

    fn set_default_value(&mut self, this: H<Output>, value: String) -> R<()> {
        let id = self.node(this)?;
        match self.outputs.get_mut(&id) {
            Some(own) => *own = value,
            None => self.set_text_of(id, &value)?,
        }
        Ok(())
    }

    fn value(&mut self, this: H<Output>) -> R<String> {
        let id = self.node(this)?;
        Ok(self.text_of(id))
    }

    fn set_value(&mut self, this: H<Output>, value: String) -> R<()> {
        let id = self.node(this)?;
        let usual = self.text_of(id);
        self.outputs.entry(id).or_insert(usual);
        self.set_text_of(id, &value)
    }

    fn labels(&mut self, this: H<Output>) -> R<H<host::NodeList>> {
        self.labels_of(this)
    }
}

/// What a `<progress>` or a `<meter>` shows, made to fit together (HTML).
#[derive(Default)]
struct Gauge {
    min: f64,
    max: f64,
    value: f64,
    low: f64,
    high: f64,
    optimum: f64,
}

/// A number as an attribute has it.
fn figure(n: f64) -> String {
    n.to_string()
}

impl Page {
    fn gauge(&self, id: NodeId) -> Gauge {
        let read = |name: &str| {
            let text = self.attribute_of(id, name)?;
            text.trim().parse::<f64>().ok().filter(|n| n.is_finite())
        };
        if self.is_html(id, "progress") {
            let max = read("max").filter(|m| *m > 0.0).unwrap_or(1.0);
            let value = read("value").unwrap_or(0.0).clamp(0.0, max);
            return Gauge {
                max,
                value,
                ..Gauge::default()
            };
        }
        let min = read("min").unwrap_or(0.0);
        let max = read("max").unwrap_or(1.0).max(min);
        let low = read("low").unwrap_or(min).clamp(min, max);
        Gauge {
            min,
            max,
            value: read("value").unwrap_or(0.0).clamp(min, max),
            low,
            high: read("high").unwrap_or(max).clamp(low, max),
            optimum: read("optimum").unwrap_or((min + max) / 2.0).clamp(min, max),
        }
    }
}

impl host::HTMLProgressElementHost for Page {
    fn value(&mut self, this: H<host::HTMLProgressElement>) -> R<f64> {
        let id = self.node(this)?;
        Ok(self.gauge(id).value)
    }

    fn set_value(&mut self, this: H<host::HTMLProgressElement>, value: f64) -> R<()> {
        self.set_plain(this, "value", &figure(value))
    }

    fn max(&mut self, this: H<host::HTMLProgressElement>) -> R<f64> {
        let id = self.node(this)?;
        Ok(self.gauge(id).max)
    }

    fn set_max(&mut self, this: H<host::HTMLProgressElement>, value: f64) -> R<()> {
        self.set_plain(this, "max", &figure(value))
    }

    fn position(&mut self, this: H<host::HTMLProgressElement>) -> R<f64> {
        let id = self.node(this)?;
        let g = self.gauge(id);
        Ok(match self.attribute_of(id, "value") {
            Some(_) => g.value / g.max,
            None => -1.0,
        })
    }

    fn labels(&mut self, this: H<host::HTMLProgressElement>) -> R<H<host::NodeList>> {
        self.labels_of(this)
    }
}

impl host::HTMLMeterElementHost for Page {
    fn value(&mut self, this: H<host::HTMLMeterElement>) -> R<f64> {
        let id = self.node(this)?;
        Ok(self.gauge(id).value)
    }

    fn set_value(&mut self, this: H<host::HTMLMeterElement>, value: f64) -> R<()> {
        self.set_plain(this, "value", &figure(value))
    }

    fn min(&mut self, this: H<host::HTMLMeterElement>) -> R<f64> {
        let id = self.node(this)?;
        Ok(self.gauge(id).min)
    }

    fn set_min(&mut self, this: H<host::HTMLMeterElement>, value: f64) -> R<()> {
        self.set_plain(this, "min", &figure(value))
    }

    fn max(&mut self, this: H<host::HTMLMeterElement>) -> R<f64> {
        let id = self.node(this)?;
        Ok(self.gauge(id).max)
    }

    fn set_max(&mut self, this: H<host::HTMLMeterElement>, value: f64) -> R<()> {
        self.set_plain(this, "max", &figure(value))
    }

    fn low(&mut self, this: H<host::HTMLMeterElement>) -> R<f64> {
        let id = self.node(this)?;
        Ok(self.gauge(id).low)
    }

    fn set_low(&mut self, this: H<host::HTMLMeterElement>, value: f64) -> R<()> {
        self.set_plain(this, "low", &figure(value))
    }

    fn high(&mut self, this: H<host::HTMLMeterElement>) -> R<f64> {
        let id = self.node(this)?;
        Ok(self.gauge(id).high)
    }

    fn set_high(&mut self, this: H<host::HTMLMeterElement>, value: f64) -> R<()> {
        self.set_plain(this, "high", &figure(value))
    }

    fn optimum(&mut self, this: H<host::HTMLMeterElement>) -> R<f64> {
        let id = self.node(this)?;
        Ok(self.gauge(id).optimum)
    }

    fn set_optimum(&mut self, this: H<host::HTMLMeterElement>, value: f64) -> R<()> {
        self.set_plain(this, "optimum", &figure(value))
    }

    fn labels(&mut self, this: H<host::HTMLMeterElement>) -> R<H<host::NodeList>> {
        self.labels_of(this)
    }
}

impl host::HTMLFieldSetElementHost for Page {
    constraints!(host::HTMLFieldSetElement);

    fn form(&mut self, this: H<host::HTMLFieldSetElement>) -> R<Option<H<HTMLFormElement>>> {
        self.form_handle(this)
    }

    fn r#type(&mut self, _: H<host::HTMLFieldSetElement>) -> R<String> {
        Ok("fieldset".to_owned())
    }

    fn elements(&mut self, this: H<host::HTMLFieldSetElement>) -> R<H<host::HTMLCollection>> {
        Ok(Kind::Elements.on(self.node(this)?))
    }
}

impl host::HTMLLegendElementHost for Page {
    fn form(&mut self, this: H<host::HTMLLegendElement>) -> R<Option<H<HTMLFormElement>>> {
        let id = self.node(this)?;
        let set = self.parent_of(id).filter(|p| self.is_html(*p, "fieldset"));
        Ok(set.and_then(|s| self.form_of(s)).map(on))
    }
}

// ---- the rest ---------------------------------------------------------------

type Dialog = host::HTMLDialogElement;

impl host::HTMLDialogElementHost for Page {
    fn return_value(&mut self, this: H<Dialog>) -> R<String> {
        let id = self.node(this)?;
        Ok(self.answers.get(&id).cloned().unwrap_or_default())
    }

    fn set_return_value(&mut self, this: H<Dialog>, value: String) -> R<()> {
        let id = self.node(this)?;
        self.answers.insert(id, value);
        Ok(())
    }

    fn closed_by(&mut self, this: H<Dialog>) -> R<String> {
        let id = self.node(this)?;
        Ok(Page::closed_by(self, id).to_owned())
    }

    fn set_closed_by(&mut self, this: H<Dialog>, value: String) -> R<()> {
        self.set_plain(this, "closedby", &value)
    }
}

type Script = host::HTMLScriptElement;

impl host::HTMLScriptElementHost for Page {
    cross_origin!(host::HTMLScriptElement);
    referrer_policy!(host::HTMLScriptElement);
    fetch_priority!(host::HTMLScriptElement);

    fn src(&mut self, this: H<Script>) -> R<String> {
        let id = self.node(this)?;
        let src = self.plain(this, "src")?;
        if src.is_empty() {
            return Ok(src);
        }
        Ok(self.resolve_in(id, &src).unwrap_or(src))
    }

    fn set_src(&mut self, this: H<Script>, value: String) -> R<()> {
        self.set_plain(this, "src", &value)
    }

    fn r#async(&mut self, this: H<Script>) -> R<bool> {
        let id = self.node(this)?;
        Ok(self.eager.contains(&id) || self.attribute_of(id, "async").is_some())
    }

    fn set_async(&mut self, this: H<Script>, value: bool) -> R<()> {
        let id = self.node(this)?;
        self.eager.remove(&id);
        self.set_flag(this, "async", value)
    }

    fn text(&mut self, this: H<Script>) -> R<String> {
        let id = self.node(this)?;
        Ok(self.child_text(id))
    }

    fn set_text(&mut self, this: H<Script>, value: String) -> R<()> {
        let id = self.node(this)?;
        self.set_text_of(id, &value)
    }

    fn supports(&mut self, kind: String) -> R<bool> {
        Ok(matches!(kind.as_str(), "classic" | "module" | "importmap"))
    }
}

impl host::HTMLTemplateElementHost for Page {
    fn shadow_root_mode(&mut self, this: H<host::HTMLTemplateElement>) -> R<String> {
        self.choice(this, "shadowrootmode", &["open", "closed"], "", "")
    }

    fn set_shadow_root_mode(&mut self, this: H<host::HTMLTemplateElement>, value: String) -> R<()> {
        self.set_plain(this, "shadowrootmode", &value)
    }

    fn content(&mut self, this: H<host::HTMLTemplateElement>) -> R<H<host::DocumentFragment>> {
        let id = self.node(this)?;
        let contents = self.arena.borrow().template_contents(id);
        contents.map(on).ok_or(rt::HostError::Stale)
    }
}

type Canvas = host::HTMLCanvasElement;

impl host::HTMLCanvasElementHost for Page {
    fn width(&mut self, this: H<Canvas>) -> R<u32> {
        self.number_attribute(this, "width", 300)
    }

    fn set_width(&mut self, this: H<Canvas>, value: u32) -> R<()> {
        self.set_plain(this, "width", &value.to_string())
    }

    fn height(&mut self, this: H<Canvas>) -> R<u32> {
        self.number_attribute(this, "height", 150)
    }

    fn set_height(&mut self, this: H<Canvas>, value: u32) -> R<()> {
        self.set_plain(this, "height", &value.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::{INTERFACES, PLAIN, interface_of};

    #[test]
    fn the_names_are_in_order_and_say_what_an_element_is() {
        assert!(INTERFACES.is_sorted_by(|a, b| a.0 < b.0));
        assert!(PLAIN.is_sorted_by(|a, b| a < b));
        assert_eq!(interface_of("div"), "HTMLDivElement");
        assert_eq!(interface_of("a"), "HTMLAnchorElement");
        assert_eq!(interface_of("section"), "HTMLElement");
        assert_eq!(interface_of("my-thing"), "HTMLElement");
        assert_eq!(interface_of("blink"), "HTMLUnknownElement");
    }
}
