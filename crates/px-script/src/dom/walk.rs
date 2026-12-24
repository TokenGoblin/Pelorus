//! `TreeWalker` and `NodeIterator` (DOM, "traversal").

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::object::JsObject;
use boa_engine::{Context, JsNativeError, JsResult, JsValue, js_string};
use px_dom::{Arena, Node, NodeId};

use super::host::{self, NodeFilter, rt};
use super::things::Thing;
use super::{H, Key, Page, R, boa, key, on};

/// What a walk leaves out, and the function that says the rest.
#[derive(Clone, Copy, Debug)]
struct Sieve {
    show: u32,
    filter: Option<u64>,
}

#[derive(Clone, Debug)]
pub(crate) struct Iterator {
    root: NodeId,
    show: u32,
    pub filter: Option<u64>,
    at: NodeId,
    before: bool,
    busy: bool,
}

impl Iterator {
    pub fn named(&self, say: &mut dyn FnMut(NodeId)) {
        say(self.root);
        say(self.at);
    }

    pub fn new(root: NodeId, show: u32, filter: Option<u64>) -> Self {
        Iterator {
            root,
            show,
            filter,
            at: root,
            before: true,
            busy: false,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Walker {
    root: NodeId,
    show: u32,
    pub filter: Option<u64>,
    at: NodeId,
    busy: bool,
}

impl Walker {
    pub fn named(&self, say: &mut dyn FnMut(NodeId)) {
        say(self.root);
        say(self.at);
    }

    pub fn new(root: NodeId, show: u32, filter: Option<u64>) -> Self {
        Walker {
            root,
            show,
            filter,
            at: root,
            busy: false,
        }
    }
}

/// Where a walker is to go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum To {
    Parent,
    FirstChild,
    LastChild,
    PreviousSibling,
    NextSibling,
    Previous,
    Next,
}

/// The node after this one in the order of the document, in `root`.
fn following(arena: &Arena, id: NodeId, root: NodeId) -> Option<NodeId> {
    match arena.get(id)?.first_child() {
        Some(c) => Some(c),
        None => following_not_in(arena, id, root),
    }
}

/// The first one after it that is not in it.
fn following_not_in(arena: &Arena, id: NodeId, root: NodeId) -> Option<NodeId> {
    let mut at = id;
    while at != root {
        let n = arena.get(at)?;
        if let Some(s) = n.next_sibling() {
            return Some(s);
        }
        at = n.parent()?;
    }
    None
}

fn preceding(arena: &Arena, id: NodeId, root: NodeId) -> Option<NodeId> {
    if id == root {
        return None;
    }
    let n = arena.get(id)?;
    let Some(mut at) = n.prev_sibling() else {
        return n.parent();
    };
    while let Some(l) = arena.get(at)?.last_child() {
        at = l;
    }
    Some(at)
}

/// A node is about to go from where it is: iterators that are at it move on (DOM,
/// "`NodeIterator` pre-removing steps").
pub(super) fn leaving(page: &mut Page, gone: NodeId) {
    let arena = page.arena.borrow();
    page.things.each_iterator(|i| {
        let inside = |n: NodeId| n == gone || arena.ancestors(n).any(|a| a == gone);
        if gone == i.root || !inside(i.at) || inside(i.root) {
            return;
        }
        if i.before {
            if let Some(next) = following_not_in(&arena, gone, i.root) {
                i.at = next;
                return;
            }
            i.before = false;
        }
        i.at = preceding(&arena, gone, i.root).unwrap_or(i.root);
    });
}

/// DOM, "filter a node".
fn sift(ctx: &mut Context, page: &Rc<RefCell<Page>>, s: Sieve, id: NodeId) -> JsResult<u16> {
    let handle: H<host::Node> = on(id);
    let kind = {
        let mut p = page.borrow_mut();
        host::NodeHost::node_type(&mut *p, handle)
    };
    let kind = match kind {
        Ok(k) => k,
        Err(e) => return Err(boa::host_error(ctx, e)),
    };
    if s.show & (1 << (kind.saturating_sub(1)).min(31)) == 0 {
        return Ok(NodeFilter::FILTER_SKIP);
    }
    let Some(filter) = s.filter else {
        return Ok(NodeFilter::FILTER_ACCEPT);
    };
    let node = boa::wrap::<Page, _>(ctx, "Node", handle)?;
    let f = boa::kept_value(ctx, filter)?;
    let Some(o) = f.as_object() else {
        return Ok(NodeFilter::FILTER_ACCEPT);
    };
    let (function, this) = if o.is_callable() {
        (Some(o.clone()), JsValue::undefined())
    } else {
        let m = o.get(js_string!("acceptNode"), ctx)?;
        (m.as_object().filter(JsObject::is_callable), f.clone())
    };
    let Some(function) = function else {
        return Err(JsNativeError::typ()
            .with_message("the filter has no acceptNode")
            .into());
    };
    let answer = function.call(&this, &[node], ctx)?;
    answer.to_uint16(ctx)
}

fn busy<T>(ctx: &mut Context) -> JsResult<T> {
    let message = "the filter is being asked already";
    Err(boa::dom_exception(ctx, "InvalidStateError", message))
}

pub(crate) fn iterate(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: Key,
    forward: bool,
) -> JsResult<Option<H<host::Node>>> {
    let set = |f: &mut dyn FnMut(&mut Iterator)| {
        if let Some(Thing::Iterator(i)) = page.borrow_mut().things.get_mut(this) {
            f(i);
        }
    };
    let i = match page.borrow().things.get(this) {
        Some(Thing::Iterator(i)) => i.clone(),
        _ => return Ok(None),
    };
    if i.busy {
        return busy(ctx);
    }
    let sieve = Sieve {
        show: i.show,
        filter: i.filter,
    };
    let (mut at, mut before) = (i.at, i.before);
    loop {
        if before == forward {
            before = !before;
        } else {
            let next = {
                let p = page.borrow();
                let arena = p.arena.borrow();
                if forward {
                    following(&arena, at, i.root)
                } else {
                    preceding(&arena, at, i.root)
                }
            };
            match next {
                Some(n) => at = n,
                None => return Ok(None),
            }
        }
        set(&mut |i| i.busy = true);
        let found = sift(ctx, page, sieve, at);
        set(&mut |i| i.busy = false);
        if found? == NodeFilter::FILTER_ACCEPT {
            set(&mut |i| {
                i.at = at;
                i.before = before;
            });
            return Ok(Some(on(at)));
        }
    }
}

type Link = fn(&Node) -> Option<NodeId>;

/// One walk in progress.
struct Going<'a> {
    page: &'a Rc<RefCell<Page>>,
    this: Key,
    root: NodeId,
    at: NodeId,
    sieve: Sieve,
}

impl Going<'_> {
    fn link(&self, id: NodeId, link: Link) -> Option<NodeId> {
        self.page.borrow().look(id, link).ok().flatten()
    }

    fn sift(&self, ctx: &mut Context, id: NodeId) -> JsResult<u16> {
        let set = |to: bool| {
            if let Some(Thing::Walker(w)) = self.page.borrow_mut().things.get_mut(self.this) {
                w.busy = to;
            }
        };
        set(true);
        let found = sift(ctx, self.page, self.sieve, id);
        set(false);
        found
    }

    fn child(&self, ctx: &mut Context, down: Link, along: Link) -> JsResult<Option<NodeId>> {
        let mut node = self.link(self.at, down);
        while let Some(n) = node {
            let found = self.sift(ctx, n)?;
            if found == NodeFilter::FILTER_ACCEPT {
                return Ok(node);
            }
            if found == NodeFilter::FILTER_SKIP
                && let Some(c) = self.link(n, down)
            {
                node = Some(c);
                continue;
            }
            let mut up = n;
            node = loop {
                if let Some(s) = self.link(up, along) {
                    break Some(s);
                }
                match self.link(up, Node::parent) {
                    Some(p) if p != self.root && p != self.at => up = p,
                    _ => return Ok(None),
                }
            };
        }
        Ok(None)
    }

    fn sibling(&self, ctx: &mut Context, down: Link, along: Link) -> JsResult<Option<NodeId>> {
        let mut node = self.at;
        if node == self.root {
            return Ok(None);
        }
        loop {
            let mut sibling = self.link(node, along);
            while let Some(s) = sibling {
                node = s;
                let found = self.sift(ctx, node)?;
                if found == NodeFilter::FILTER_ACCEPT {
                    return Ok(Some(node));
                }
                sibling = self.link(node, down);
                if found == NodeFilter::FILTER_REJECT || sibling.is_none() {
                    sibling = self.link(node, along);
                }
            }
            match self.link(node, Node::parent) {
                Some(p) if p != self.root => node = p,
                _ => return Ok(None),
            }
            if self.sift(ctx, node)? == NodeFilter::FILTER_ACCEPT {
                return Ok(None);
            }
        }
    }

    fn parent(&self, ctx: &mut Context) -> JsResult<Option<NodeId>> {
        let mut node = self.at;
        while node != self.root {
            let Some(p) = self.link(node, Node::parent) else {
                return Ok(None);
            };
            node = p;
            if self.sift(ctx, node)? == NodeFilter::FILTER_ACCEPT {
                return Ok(Some(node));
            }
        }
        Ok(None)
    }

    fn previous(&self, ctx: &mut Context) -> JsResult<Option<NodeId>> {
        let mut node = self.at;
        while node != self.root {
            let mut sibling = self.link(node, Node::prev_sibling);
            while let Some(s) = sibling {
                node = s;
                let mut found = self.sift(ctx, node)?;
                while found != NodeFilter::FILTER_REJECT {
                    let Some(l) = self.link(node, Node::last_child) else {
                        break;
                    };
                    node = l;
                    found = self.sift(ctx, node)?;
                }
                if found == NodeFilter::FILTER_ACCEPT {
                    return Ok(Some(node));
                }
                sibling = self.link(node, Node::prev_sibling);
            }
            if node == self.root {
                return Ok(None);
            }
            let Some(p) = self.link(node, Node::parent) else {
                return Ok(None);
            };
            node = p;
            if self.sift(ctx, node)? == NodeFilter::FILTER_ACCEPT {
                return Ok(Some(node));
            }
        }
        Ok(None)
    }

    fn next(&self, ctx: &mut Context) -> JsResult<Option<NodeId>> {
        let mut node = self.at;
        let mut found = NodeFilter::FILTER_ACCEPT;
        loop {
            while found != NodeFilter::FILTER_REJECT {
                let Some(c) = self.link(node, Node::first_child) else {
                    break;
                };
                node = c;
                found = self.sift(ctx, node)?;
                if found == NodeFilter::FILTER_ACCEPT {
                    return Ok(Some(node));
                }
            }
            let next = {
                let p = self.page.borrow();
                let arena = p.arena.borrow();
                following_not_in(&arena, node, self.root)
            };
            let Some(n) = next else {
                return Ok(None);
            };
            node = n;
            found = self.sift(ctx, node)?;
            if found == NodeFilter::FILTER_ACCEPT {
                return Ok(Some(node));
            }
        }
    }
}

pub(crate) fn step(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: Key,
    to: To,
) -> JsResult<Option<H<host::Node>>> {
    let w = match page.borrow().things.get(this) {
        Some(Thing::Walker(w)) => w.clone(),
        _ => return Ok(None),
    };
    if w.busy {
        return busy(ctx);
    }
    let go = Going {
        page,
        this,
        root: w.root,
        at: w.at,
        sieve: Sieve {
            show: w.show,
            filter: w.filter,
        },
    };
    let found = match to {
        To::Parent => go.parent(ctx),
        To::FirstChild => go.child(ctx, Node::first_child, Node::next_sibling),
        To::LastChild => go.child(ctx, Node::last_child, Node::prev_sibling),
        To::NextSibling => go.sibling(ctx, Node::first_child, Node::next_sibling),
        To::PreviousSibling => go.sibling(ctx, Node::last_child, Node::prev_sibling),
        To::Previous => go.previous(ctx),
        To::Next => go.next(ctx),
    }?;
    if let Some(found) = found
        && let Some(Thing::Walker(w)) = page.borrow_mut().things.get_mut(this)
    {
        w.at = found;
    }
    Ok(found.map(on))
}

impl Page {
    fn iterator(&self, this: H<host::NodeIterator>) -> R<&Iterator> {
        match self.things.get(key(this)) {
            Some(Thing::Iterator(i)) => Ok(i),
            _ => Err(rt::HostError::Stale),
        }
    }

    fn walker(&mut self, this: H<host::TreeWalker>) -> R<&mut Walker> {
        match self.things.get_mut(key(this)) {
            Some(Thing::Walker(w)) => Ok(w),
            _ => Err(rt::HostError::Stale),
        }
    }
}

impl host::NodeIteratorHost for Page {
    fn root(&mut self, this: H<host::NodeIterator>) -> R<H<host::Node>> {
        Ok(on(self.iterator(this)?.root))
    }

    fn reference_node(&mut self, this: H<host::NodeIterator>) -> R<H<host::Node>> {
        Ok(on(self.iterator(this)?.at))
    }

    fn pointer_before_reference_node(&mut self, this: H<host::NodeIterator>) -> R<bool> {
        Ok(self.iterator(this)?.before)
    }

    fn what_to_show(&mut self, this: H<host::NodeIterator>) -> R<u32> {
        Ok(self.iterator(this)?.show)
    }

    fn filter(&mut self, this: H<host::NodeIterator>) -> R<Option<rt::Callback<NodeFilter>>> {
        Ok(self.iterator(this)?.filter.map(rt::Callback::new))
    }

    fn detach(&mut self, _: H<host::NodeIterator>) -> R<()> {
        Ok(())
    }
}

impl host::TreeWalkerHost for Page {
    fn root(&mut self, this: H<host::TreeWalker>) -> R<H<host::Node>> {
        Ok(on(self.walker(this)?.root))
    }

    fn what_to_show(&mut self, this: H<host::TreeWalker>) -> R<u32> {
        Ok(self.walker(this)?.show)
    }

    fn filter(&mut self, this: H<host::TreeWalker>) -> R<Option<rt::Callback<NodeFilter>>> {
        Ok(self.walker(this)?.filter.map(rt::Callback::new))
    }

    fn current_node(&mut self, this: H<host::TreeWalker>) -> R<H<host::Node>> {
        Ok(on(self.walker(this)?.at))
    }

    fn set_current_node(&mut self, this: H<host::TreeWalker>, value: H<host::Node>) -> R<()> {
        let id = self.node(value)?;
        self.walker(this)?.at = id;
        Ok(())
    }
}
