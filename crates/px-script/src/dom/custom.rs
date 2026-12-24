//! Custom elements: names with a dash in them that a script gives a meaning (HTML, "custom
//! elements").
//!
//! An element whose name has a meaning gets it as soon as script lets go of the host: right
//! after it was made, and before anything else is told of it. So what makes an element does
//! not call script, and `createElement` still gives back one that is ready.
//!
//! Not here: a meaning for elements that have one (`extends`), a registry besides the
//! window's, and word of the form that an element is in now or of what came back with a page
//! (`formAssociatedCallback`, `formStateRestoreCallback`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use boa_engine::object::builtins::JsPromise;
use boa_engine::{Context, JsError, JsNativeError, JsObject, JsResult, JsString, JsValue};
use px_dom::{HTML, Node, NodeId, QualName};

use super::host::{self, CustomElementRegistry, Element};
use super::{Due, H, Page, R, boa, on, refused};

/// What an element is told.
#[derive(Clone, Debug)]
pub(crate) enum Reaction {
    /// Its name has a meaning now.
    Upgrade,
    Connected,
    Disconnected,
    /// Its form was put back to what it was.
    Reset,
    Disabled(bool),
    Attribute {
        name: String,
        namespace: Option<String>,
        old: Option<String>,
        new: Option<String>,
    },
}

/// What a name means. The numbers are of values that the engine keeps.
#[derive(Debug)]
struct Definition {
    name: String,
    constructor: u64,
    connected: Option<u64>,
    disconnected: Option<u64>,
    attribute: Option<u64>,
    reset: Option<u64>,
    disabled: Option<u64>,
    /// Its elements are for forms.
    for_forms: bool,
    /// The attributes it wants to be told of.
    observed: Vec<String>,
    /// The elements that are being given this meaning, the last first; nothing once the
    /// constructor has had it.
    making: RefCell<Vec<Option<NodeId>>>,
}

#[derive(Clone)]
enum State {
    /// Its constructor is at work.
    Making(Rc<Definition>),
    Custom(Rc<Definition>),
    /// Its constructor threw, so it stays what it is.
    Failed,
}

#[derive(Default)]
pub(crate) struct Registry {
    all: HashMap<String, Rc<Definition>>,
    elements: HashMap<NodeId, State>,
    /// Those who wait for a name to have a meaning: the promise, and what keeps it.
    waiting: HashMap<String, (u64, u64)>,
    /// A definition is being read, and script that does so can make no other.
    defining: bool,
}

impl Registry {
    /// These elements are not there any more.
    pub fn forget(&mut self, gone: &dyn Fn(&NodeId) -> bool) {
        self.elements.retain(|n, _| !gone(n));
    }

    pub fn held(&self, held: &mut dyn FnMut(u64)) {
        for d in self.all.values() {
            held(d.constructor);
            let told = [
                d.connected,
                d.disconnected,
                d.attribute,
                d.reset,
                d.disabled,
            ];
            told.into_iter().flatten().for_each(&mut *held);
        }
        for (promise, resolve) in self.waiting.values() {
            held(*promise);
            held(*resolve);
        }
    }

    pub fn constructor(&self, name: &str) -> Option<u64> {
        self.all.get(name).map(|d| d.constructor)
    }

    fn of(&self, id: NodeId) -> Option<&Rc<Definition>> {
        match self.elements.get(&id) {
            Some(State::Custom(d)) => Some(d),
            _ => None,
        }
    }
}

impl Registry {
    /// Whether an element that a script gave its meaning is for forms. `None` for others.
    pub fn is_for_forms(&self, id: NodeId) -> Option<bool> {
        match self.elements.get(&id)? {
            State::Custom(d) | State::Making(d) => Some(d.for_forms),
            State::Failed => None,
        }
    }
}

/// Names of SVG and MathML that look like one.
const TAKEN: &[&str] = &[
    "annotation-xml",
    "color-profile",
    "font-face",
    "font-face-format",
    "font-face-name",
    "font-face-src",
    "font-face-uri",
    "missing-glyph",
];

fn is_name(name: &str) -> bool {
    let odd = |c: char| {
        c.is_ascii_uppercase()
            || c.is_ascii_whitespace()
            || matches!(c, '\0' | '/' | '>' | '=' | '<' | '"' | '\'')
    };
    name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.contains('-')
        && !name.contains(odd)
        && !TAKEN.contains(&name)
}

fn name_of_element(n: &Node) -> Option<&str> {
    let name = n.element_name()?;
    (&*name.ns == HTML && name.local.contains('-')).then_some(&*name.local)
}

impl Page {
    /// Give an element the meaning of its name, if it has one and the element has not had it.
    pub fn may_upgrade(&mut self, id: NodeId) {
        if self.custom.all.is_empty() || self.custom.elements.contains_key(&id) {
            return;
        }
        let known = self.look(id, |n| {
            name_of_element(n).is_some_and(|n| self.custom.all.contains_key(n))
        });
        if known.unwrap_or(false) {
            self.later(Due::React(id, Reaction::Upgrade));
        }
    }

    fn all_in(&self, top: NodeId) -> Vec<NodeId> {
        let arena = self.arena.borrow();
        let dashed = |id: &NodeId| arena.get(*id).and_then(name_of_element).is_some();
        arena.with_shadows(top).filter(dashed).collect()
    }

    /// The same for everything from this node on.
    pub fn may_upgrade_all(&mut self, top: NodeId) {
        if !self.custom.all.is_empty() {
            for id in self.all_in(top) {
                self.may_upgrade(id);
            }
        }
    }

    /// Nodes have come into the page.
    pub fn tell_of_coming(&mut self, top: NodeId) {
        if self.custom.all.is_empty() {
            return;
        }
        for id in self.all_in(top) {
            if self.custom.of(id).is_some_and(|d| d.connected.is_some()) {
                self.later(Due::React(id, Reaction::Connected));
            } else {
                self.may_upgrade(id);
            }
        }
    }

    /// Nodes have gone out of the page.
    pub fn tell_of_going(&mut self, top: NodeId) {
        if self.custom.elements.is_empty() {
            return;
        }
        for id in self.all_in(top) {
            if self.custom.of(id).is_some_and(|d| d.disconnected.is_some()) {
                self.later(Due::React(id, Reaction::Disconnected));
            }
        }
    }

    /// The form of an element was put back to what it was.
    pub fn tell_of_reset(&mut self, id: NodeId) {
        if self.custom.of(id).is_some_and(|d| d.reset.is_some()) {
            self.later(Due::React(id, Reaction::Reset));
        }
    }

    pub fn tell_of_attribute(&mut self, id: NodeId, name: &QualName, old: Option<&String>) {
        let minds = |d: &Rc<Definition>| d.for_forms && d.disabled.is_some();
        if &*name.local == "disabled" && self.custom.of(id).is_some_and(minds) {
            let is_off = self.attribute_named(id, name).is_some();
            if is_off != old.is_some() {
                self.later(Due::React(id, Reaction::Disabled(is_off)));
            }
        }
        let wants = |d: &Rc<Definition>| {
            d.attribute.is_some() && d.observed.iter().any(|o| **o == *name.local)
        };
        if !self.custom.of(id).is_some_and(wants) {
            return;
        }
        let what = Reaction::Attribute {
            name: name.local.to_string(),
            namespace: Some(name.ns.to_string()).filter(|n| !n.is_empty()),
            old: old.cloned(),
            new: self.attribute_named(id, name),
        };
        self.later(Due::React(id, what));
    }
}

/// Tell an element something. What it throws is nobody else's affair.
pub(super) fn react(ctx: &mut Context, page: &Rc<RefCell<Page>>, id: NodeId, what: Reaction) {
    let done = match what {
        Reaction::Upgrade => upgrade(ctx, page, id),
        what => tell(ctx, page, id, what),
    };
    if let Err(e) = done {
        crate::runtime::caught(ctx, page, e);
    }
}

fn tell(ctx: &mut Context, page: &Rc<RefCell<Page>>, id: NodeId, what: Reaction) -> JsResult<()> {
    let Some(d) = page.borrow().custom.of(id).cloned() else {
        return Ok(());
    };
    let text = |t: Option<String>| t.map_or(JsValue::null(), |t| JsString::from(t).into());
    let (callback, args) = match what {
        Reaction::Upgrade => return Ok(()),
        Reaction::Connected => (d.connected, Vec::new()),
        Reaction::Disconnected => (d.disconnected, Vec::new()),
        Reaction::Reset => (d.reset, Vec::new()),
        Reaction::Disabled(is) => (d.disabled, vec![is.into()]),
        Reaction::Attribute {
            name,
            namespace,
            old,
            new,
        } => {
            let args = vec![text(Some(name)), text(old), text(new), text(namespace)];
            (d.attribute, args)
        }
    };
    let Some(callback) = callback else {
        return Ok(());
    };
    let this = boa::wrap::<Page, Element>(ctx, "Element", on(id))?;
    if let Some(f) = boa::kept_value(ctx, callback)?.as_object() {
        f.call(&this, &args, ctx)?;
    }
    Ok(())
}

/// HTML, "upgrade a custom element", and what waits for it.
fn upgrade(ctx: &mut Context, page: &Rc<RefCell<Page>>, id: NodeId) -> JsResult<()> {
    let (d, attributes) = {
        let mut p = page.borrow_mut();
        if p.custom.elements.contains_key(&id) {
            return Ok(());
        }
        let name = p.look(id, |n| name_of_element(n).map(str::to_owned));
        let found = name.ok().flatten();
        let Some(d) = found.and_then(|n| p.custom.all.get(&n)).cloned() else {
            return Ok(());
        };
        p.custom.elements.insert(id, State::Making(Rc::clone(&d)));
        let attributes: Vec<(String, String, Option<String>)> = p
            .attribute_names_of(id)
            .into_iter()
            .filter(|n| d.attribute.is_some() && d.observed.iter().any(|o| **o == *n.local))
            .filter_map(|n| {
                let namespace = Some(n.ns.to_string()).filter(|n| !n.is_empty());
                Some((n.local.to_string(), p.attribute_named(id, &n)?, namespace))
            })
            .collect();
        (d, attributes)
    };
    let was_shown = page.borrow().is_shown(id);
    let itself = boa::wrap::<Page, Element>(ctx, "Element", on(id))?;
    d.making.borrow_mut().push(Some(id));
    let made = boa::kept_value(ctx, d.constructor).and_then(|f| match f.as_object() {
        Some(f) => f.construct(&[], None, ctx),
        None => Err(JsNativeError::typ().into()),
    });
    d.making.borrow_mut().pop();
    // For good if it threw.
    page.borrow_mut().custom.elements.insert(id, State::Failed);
    if JsValue::from(made?) != itself {
        return Err(JsNativeError::typ()
            .with_message("the constructor gave back another element")
            .into());
    }
    {
        let mut p = page.borrow_mut();
        p.custom.elements.insert(id, State::Custom(Rc::clone(&d)));
        p.arena.borrow_mut().define(id);
        p.changed();
    }
    for (name, value, namespace) in attributes {
        let what = Reaction::Attribute {
            name,
            namespace,
            old: None,
            new: Some(value),
        };
        react(ctx, page, id, what);
    }
    if was_shown {
        react(ctx, page, id, Reaction::Connected);
    }
    Ok(())
}

fn find(
    ctx: &Context,
    page: &Rc<RefCell<Page>>,
    constructor: &JsObject,
) -> JsResult<Option<Rc<Definition>>> {
    let all: Vec<Rc<Definition>> = page.borrow().custom.all.values().cloned().collect();
    for d in all {
        let own = boa::kept_value(ctx, d.constructor)?;
        if own
            .as_object()
            .is_some_and(|o| JsObject::equals(&o, constructor))
        {
            return Ok(Some(d));
        }
    }
    Ok(None)
}

/// `new` on one of the interfaces of HTML's elements, or `super()` in a class of such.
pub(super) fn construct(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    new_target: &JsValue,
    interface: &str,
) -> JsResult<JsValue> {
    let illegal = || JsError::from(JsNativeError::typ().with_message("illegal constructor"));
    let target = new_target
        .as_object()
        .filter(|_| interface == "HTMLElement");
    let target = target.ok_or_else(illegal)?;
    let d = find(ctx, page, &target)?.ok_or_else(illegal)?;
    let waiting = d.making.borrow().last().copied();
    let id = match waiting {
        // Script makes one by itself.
        None => {
            let p = page.borrow_mut();
            let name = px_dom::name_of(HTML, None, &d.name);
            let made = p.arena.borrow_mut().new_element(name).map_err(refused);
            let id = made.map_err(|e| {
                drop(p);
                boa::host_error(ctx, e)
            })?;
            let mut p = page.borrow_mut();
            p.custom.elements.insert(id, State::Custom(Rc::clone(&d)));
            p.arena.borrow_mut().define(id);
            id
        }
        Some(Some(id)) => {
            if let Some(last) = d.making.borrow_mut().last_mut() {
                *last = None;
            }
            id
        }
        Some(None) => {
            let e = JsNativeError::typ().with_message("the element was constructed before");
            return Err(e.into());
        }
    };
    let made = boa::wrap::<Page, Element>(ctx, "HTMLElement", on(id))?;
    boa::subclass(ctx, new_target, &made)?;
    Ok(made)
}

fn sort_of_error(ctx: &mut Context, name: &str, message: &str) -> JsError {
    boa::dom_exception(ctx, name, message)
}

/// `customElements.define`.
pub(super) fn define(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    name: String,
    constructor: &JsValue,
    options: &JsValue,
) -> JsResult<()> {
    let Some(made_by) = constructor.as_object().filter(JsObject::is_constructor) else {
        let e = JsNativeError::typ().with_message("the second argument is no constructor");
        return Err(e.into());
    };
    if !is_name(&name) {
        let says = format!("'{name}' cannot be the name of a custom element");
        return Err(sort_of_error(ctx, "SyntaxError", &says));
    }
    if page.borrow().custom.all.contains_key(&name) || find(ctx, page, &made_by)?.is_some() {
        let says = format!("'{name}' or its constructor has a meaning already");
        return Err(sort_of_error(ctx, "NotSupportedError", &says));
    }
    if options.is_object() && !boa::member(ctx, options, "extends")?.is_undefined() {
        let says = "an element that is built in keeps its meaning";
        return Err(sort_of_error(ctx, "NotSupportedError", says));
    }
    if std::mem::replace(&mut page.borrow_mut().custom.defining, true) {
        let says = "another definition is being read";
        return Err(sort_of_error(ctx, "NotSupportedError", says));
    }
    let read = read(ctx, &name, constructor);
    page.borrow_mut().custom.defining = false;
    let d = Rc::new(read?);
    let waiting = {
        let mut p = page.borrow_mut();
        p.custom.all.insert(name.clone(), d);
        let top = p.document_node();
        p.may_upgrade_all(top);
        p.custom.waiting.remove(&name)
    };
    super::settle(ctx, page)?;
    if let Some((_, resolve)) = waiting
        && let Some(f) = boa::kept_value(ctx, resolve)?.as_object()
    {
        f.call(
            &JsValue::undefined(),
            std::slice::from_ref(constructor),
            ctx,
        )?;
    }
    Ok(())
}

fn read(ctx: &mut Context, name: &str, constructor: &JsValue) -> JsResult<Definition> {
    let prototype = boa::member(ctx, constructor, "prototype")?;
    if !prototype.is_object() {
        let e = JsNativeError::typ().with_message("the constructor has no prototype");
        return Err(e.into());
    }
    let callback = |ctx: &mut Context, name| {
        let f = boa::member(ctx, &prototype, name)?;
        if f.is_undefined() {
            return Ok(None);
        }
        if !f.is_callable() {
            let e = JsNativeError::typ().with_message(format!("{name} is no function"));
            return Err(e.into());
        }
        boa::keep(ctx, &f).map(Some)
    };
    let connected = callback(ctx, "connectedCallback")?;
    let disconnected = callback(ctx, "disconnectedCallback")?;
    callback(ctx, "adoptedCallback")?;
    let attribute = callback(ctx, "attributeChangedCallback")?;
    let for_forms = boa::member(ctx, constructor, "formAssociated")?.to_boolean();
    let (mut reset, mut disabled) = (None, None);
    if for_forms {
        reset = callback(ctx, "formResetCallback")?;
        disabled = callback(ctx, "formDisabledCallback")?;
    }
    let mut observed = Vec::new();
    if attribute.is_some() {
        let all = boa::member(ctx, constructor, "observedAttributes")?;
        if !all.is_undefined() {
            for a in boa::iterate(ctx, &all)? {
                observed.push(a.to_string(ctx)?.to_std_string_lossy());
            }
        }
    }
    Ok(Definition {
        name: name.to_owned(),
        constructor: boa::keep(ctx, constructor)?,
        connected,
        disconnected,
        attribute,
        reset,
        disabled,
        for_forms,
        observed,
        making: RefCell::default(),
    })
}

pub(super) fn name_of(
    ctx: &Context,
    page: &Rc<RefCell<Page>>,
    constructor: &JsValue,
) -> JsResult<Option<String>> {
    match constructor.as_object() {
        Some(c) => Ok(find(ctx, page, &c)?.map(|d| d.name.clone())),
        None => Ok(None),
    }
}

/// `customElements.whenDefined`: the same promise for all who wait for a name.
pub(super) fn when_defined(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    name: String,
) -> JsResult<JsValue> {
    if !is_name(&name) {
        let says = format!("'{name}' cannot be the name of a custom element");
        let e = sort_of_error(ctx, "SyntaxError", &says);
        return Ok(JsPromise::reject(e, ctx)?.into());
    }
    let known = page.borrow().custom.constructor(&name);
    if let Some(c) = known {
        let c = boa::kept_value(ctx, c)?;
        return Ok(JsPromise::resolve(c, ctx)?.into());
    }
    let waiting = page.borrow().custom.waiting.get(&name).map(|w| w.0);
    if let Some(promise) = waiting {
        return boa::kept_value(ctx, promise);
    }
    let (promise, f) = JsPromise::new_pending(ctx);
    let promise = JsValue::from(promise);
    let kept = (
        boa::keep(ctx, &promise)?,
        boa::keep(ctx, &f.resolve.into())?,
    );
    page.borrow_mut().custom.waiting.insert(name, kept);
    Ok(promise)
}

impl host::CustomElementRegistryHost for Page {
    fn upgrade(&mut self, _: H<CustomElementRegistry>, root: H<host::Node>) -> R<()> {
        let top = self.node(root)?;
        self.may_upgrade_all(top);
        Ok(())
    }
}
