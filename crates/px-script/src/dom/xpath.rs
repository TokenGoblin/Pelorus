//! `document.evaluate` and what comes of it (DOM, "XPath"). The language is
//! [`px_dom::xpath`]'s.

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::{Context, JsNativeError, JsResult, JsValue, js_string};
use px_dom::xpath::{Expression, Found, Refused, Value};

use super::host::{self, Node, XPathEvaluator, XPathExpression, XPathResult, rt};
use super::node::length;
use super::things::Thing;
use super::{H, Page, R, boa, dom, from_key, key, on};

/// An answer, and how far script has gone through it.
#[derive(Debug)]
pub(crate) struct Answer {
    /// One of the constants of `XPathResult`, never `ANY_TYPE`.
    kind: u16,
    value: Value,
    text: String,
    at: usize,
    /// The document as it was: going on through one that has changed is an error.
    version: u64,
}

impl Answer {
    pub fn named(&self, say: &mut dyn FnMut(px_dom::NodeId)) {
        if let Value::Nodes(all) = &self.value {
            all.iter().for_each(|f| match f {
                Found::Node(n) | Found::Attribute(n, _) => say(*n),
            });
        }
    }
}

fn refused<T>(why: Refused) -> R<T> {
    match why {
        Refused::Syntax => dom("SyntaxError", "this is no XPath expression"),
        Refused::Prefix => dom("NamespaceError", "a prefix in it has no meaning"),
        Refused::TooMuch => dom("QuotaExceededError", "the expression is too much work"),
    }
}

impl Page {
    fn answer(&self, this: H<XPathResult>) -> R<&Answer> {
        match self.things.get(key(this)) {
            Some(Thing::Answer(a)) => Ok(a),
            _ => Err(rt::HostError::Stale),
        }
    }

    /// The nodes of an answer that is one of these sorts.
    fn nodes_of(&self, this: H<XPathResult>, kinds: [u16; 2]) -> R<&[Found]> {
        let a = self.answer(this)?;
        match &a.value {
            Value::Nodes(n) if kinds.contains(&a.kind) => Ok(n),
            _ => Err(rt::HostError::Type(
                "the answer is of another type".to_owned(),
            )),
        }
    }

    fn found(&mut self, one: Option<Found>) -> Option<H<Node>> {
        Some(match one? {
            Found::Node(id) => on(id),
            Found::Attribute(owner, name) => self.attr_of(owner, name).upcast(),
        })
    }

    fn evaluate_at(&mut self, e: &Expression, node: H<Node>, kind: u16) -> R<H<XPathResult>> {
        let from = match self.things.get(key(node)) {
            Some(Thing::Attr {
                owner: Some(owner),
                name,
                ..
            }) => Found::Attribute(*owner, name.clone()),
            _ => Found::Node(self.node(node)?),
        };
        let (value, text) = {
            let arena = self.arena.borrow();
            let value = e.at(&arena, &from).or_else(refused)?;
            let text = value.text(&arena);
            (value, text)
        };
        let own = match &value {
            Value::Number(_) => XPathResult::NUMBER_TYPE,
            Value::Text(_) => XPathResult::STRING_TYPE,
            Value::Truth(_) => XPathResult::BOOLEAN_TYPE,
            Value::Nodes(_) => XPathResult::UNORDERED_NODE_ITERATOR_TYPE,
        };
        let value = match kind {
            XPathResult::ANY_TYPE => value,
            XPathResult::NUMBER_TYPE => Value::Number(value.number(&self.arena.borrow())),
            XPathResult::STRING_TYPE => Value::Text(text.clone()),
            XPathResult::BOOLEAN_TYPE => Value::Truth(value.truth()),
            4..=9 if matches!(value, Value::Nodes(_)) => value,
            4..=9 => {
                let says = "the expression does not come to nodes";
                return Err(rt::HostError::Type(says.to_owned()));
            }
            _ => return dom("NotSupportedError", "there is no such type"),
        };
        let kind = if kind == XPathResult::ANY_TYPE {
            own
        } else {
            kind
        };
        let version = self.version;
        Ok(from_key(self.things.add(Thing::Answer(Box::new(Answer {
            kind,
            value,
            text,
            at: 0,
            version,
        })))))
    }
}

/// Read an expression, asking `resolver` what its prefixes stand for.
fn read(ctx: &mut Context, text: &str, resolver: &JsValue) -> JsResult<Expression> {
    let read = Expression::read(text).or_else(refused);
    let mut e = read.map_err(|e| boa::host_error(ctx, e))?;
    if resolver.is_null_or_undefined() {
        return Ok(e);
    }
    let Some(object) = resolver.as_object() else {
        let e = JsNativeError::typ().with_message("the resolver is no object");
        return Err(e.into());
    };
    for prefix in e.prefixes() {
        let said = [JsValue::from(js_string!(&*prefix))];
        let namespace = if object.is_callable() {
            object.call(&JsValue::undefined(), &said, ctx)?
        } else {
            let f = boa::member(ctx, resolver, "lookupNamespaceURI")?;
            let Some(f) = f.as_object().filter(|f| f.is_callable()) else {
                let e = JsNativeError::typ().with_message("the resolver cannot be asked");
                return Err(e.into());
            };
            f.call(resolver, &said, ctx)?
        };
        if !namespace.is_null_or_undefined() {
            let namespace = namespace.to_string(ctx)?.to_std_string_lossy();
            e.give(prefix, namespace);
        }
    }
    Ok(e)
}

pub(super) fn create(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    text: &str,
    resolver: &JsValue,
) -> JsResult<H<XPathExpression>> {
    let e = read(ctx, text, resolver)?;
    let made = page.borrow_mut().things.add(Thing::Expression(Rc::new(e)));
    Ok(from_key(made))
}

pub(super) fn evaluate(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    text: &str,
    (node, kind): (H<Node>, u16),
    resolver: &JsValue,
) -> JsResult<H<XPathResult>> {
    let e = read(ctx, text, resolver)?;
    let done = page.borrow_mut().evaluate_at(&e, node, kind);
    done.map_err(|e| boa::host_error(ctx, e))
}

impl host::XPathEvaluatorHost for Page {
    fn construct(&mut self) -> R<H<XPathEvaluator>> {
        Ok(from_key(self.things.add(Thing::Evaluator)))
    }

    fn create_ns_resolver(&mut self, _: H<XPathEvaluator>, node: H<Node>) -> R<H<Node>> {
        Ok(node)
    }
}

impl host::XPathExpressionHost for Page {
    fn evaluate(
        &mut self,
        this: H<XPathExpression>,
        node: H<Node>,
        kind: u16,
        _: Option<H<XPathResult>>,
    ) -> R<H<XPathResult>> {
        let Some(Thing::Expression(e)) = self.things.get(key(this)) else {
            return Err(rt::HostError::Stale);
        };
        let e = Rc::clone(e);
        self.evaluate_at(&e, node, kind)
    }
}

const ITERATORS: [u16; 2] = [
    XPathResult::UNORDERED_NODE_ITERATOR_TYPE,
    XPathResult::ORDERED_NODE_ITERATOR_TYPE,
];
const SNAPSHOTS: [u16; 2] = [
    XPathResult::UNORDERED_NODE_SNAPSHOT_TYPE,
    XPathResult::ORDERED_NODE_SNAPSHOT_TYPE,
];
const SINGLES: [u16; 2] = [
    XPathResult::ANY_UNORDERED_NODE_TYPE,
    XPathResult::FIRST_ORDERED_NODE_TYPE,
];

impl host::XPathResultHost for Page {
    fn result_type(&mut self, this: H<XPathResult>) -> R<u16> {
        Ok(self.answer(this)?.kind)
    }

    fn number_value(&mut self, this: H<XPathResult>) -> R<f64> {
        match self.answer(this)?.value {
            Value::Number(n) => Ok(n),
            _ => Err(rt::HostError::Type("the answer is no number".to_owned())),
        }
    }

    fn string_value(&mut self, this: H<XPathResult>) -> R<String> {
        let a = self.answer(this)?;
        match a.value {
            Value::Text(_) => Ok(a.text.clone()),
            _ => Err(rt::HostError::Type("the answer is no text".to_owned())),
        }
    }

    fn boolean_value(&mut self, this: H<XPathResult>) -> R<bool> {
        match self.answer(this)?.value {
            Value::Truth(b) => Ok(b),
            _ => Err(rt::HostError::Type(
                "the answer is not yes or no".to_owned(),
            )),
        }
    }

    fn single_node_value(&mut self, this: H<XPathResult>) -> R<Option<H<Node>>> {
        let first = self.nodes_of(this, SINGLES)?.first().cloned();
        Ok(self.found(first))
    }

    fn invalid_iterator_state(&mut self, this: H<XPathResult>) -> R<bool> {
        let a = self.answer(this)?;
        Ok(ITERATORS.contains(&a.kind) && a.version != self.version)
    }

    fn snapshot_length(&mut self, this: H<XPathResult>) -> R<u32> {
        Ok(length(self.nodes_of(this, SNAPSHOTS)?.len()))
    }

    fn iterate_next(&mut self, this: H<XPathResult>) -> R<Option<H<Node>>> {
        let at = self.answer(this)?.at;
        let next = self.nodes_of(this, ITERATORS)?.get(at).cloned();
        if self.answer(this)?.version != self.version {
            return dom("InvalidStateError", "the document has changed");
        }
        if let Some(Thing::Answer(a)) = self.things.get_mut(key(this)) {
            a.at = a.at.saturating_add(1);
        }
        Ok(self.found(next))
    }

    fn snapshot_item(&mut self, this: H<XPathResult>, index: u32) -> R<Option<H<Node>>> {
        let at = usize::try_from(index).unwrap_or(usize::MAX);
        let one = self.nodes_of(this, SNAPSHOTS)?.get(at).cloned();
        Ok(self.found(one))
    }
}
