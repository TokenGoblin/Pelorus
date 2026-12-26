//! `MutationObserver`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use boa_engine::object::builtins::JsArray;
use boa_engine::{Context, JsResult};
use px_dom::{Grown, NodeId};

use super::host::{self, MutationObserver, MutationRecord, rt};
use super::things::Thing;
use super::{Due, H, Key, Page, R, boa, from_key, key, on};

/// What happened to a node.
#[derive(Clone, Debug)]
pub(crate) enum Change {
    Children {
        added: Vec<NodeId>,
        removed: Vec<NodeId>,
        previous: Option<NodeId>,
        next: Option<NodeId>,
    },
    Attribute {
        name: String,
        namespace: Option<String>,
        old: Option<String>,
    },
    Text {
        old: String,
    },
}

/// One entry of what an observer is told.
#[derive(Clone, Debug)]
pub(crate) struct Record {
    target: NodeId,
    change: Change,
    /// Whether the observer asked for what was there before.
    old: bool,
    /// The lists of it, once script has asked for them.
    lists: [Option<Key>; 2],
}

#[derive(Clone)]
struct Watch {
    observer: Key,
    node: NodeId,
    children: bool,
    attributes: bool,
    text: bool,
    subtree: bool,
    old_attribute: bool,
    old_text: bool,
    only: Option<Vec<String>>,
    /// Stays with what has been taken out of the tree that this node is the top of, until those
    /// who watch have been told (DOM, "transient registered observer").
    passing: Option<NodeId>,
}

impl Record {
    pub fn named(&self, say: &mut dyn FnMut(NodeId)) {
        say(self.target);
        self.change.named(say);
    }
}

impl Observers {
    /// What was watched is not there any more.
    pub fn forget(&mut self, gone: &dyn Fn(&NodeId) -> bool) {
        self.watches.retain(|w| !gone(&w.node));
        self.slots.retain(|n, _| !gone(n));
    }
}

impl Watch {
    /// Whether it is about this change, and if so whether it wants what was there before.
    fn wants(&self, change: &Change) -> Option<bool> {
        match change {
            Change::Children { .. } => self.children.then_some(false),
            Change::Text { .. } => self.text.then_some(self.old_text),
            Change::Attribute {
                name, namespace, ..
            } => {
                let named = self
                    .only
                    .as_ref()
                    .is_none_or(|o| namespace.is_none() && o.contains(name));
                (self.attributes && named).then_some(self.old_attribute)
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct Observers {
    /// The hosts whose slots may have something else in them now.
    pub(super) hosts: Vec<NodeId>,
    /// What each slot had when it was last looked at.
    pub(super) slots: HashMap<NodeId, Vec<NodeId>>,
    watches: Vec<Watch>,
    waiting: Vec<(Key, Vec<Key>)>,
    said: bool,
    /// How many have been made: they are told in that order.
    made: u64,
}

impl Page {
    /// Whether anybody is told of changes.
    pub fn is_watched(&self) -> bool {
        !self.observers.watches.is_empty()
    }

    /// Something happened to a node: those who watch it are told, later.
    pub fn record(&mut self, target: NodeId, change: Change) {
        if !self.is_watched() {
            return;
        }
        let up: Vec<NodeId> = {
            let arena = self.arena.borrow();
            std::iter::once(target)
                .chain(arena.ancestors(target))
                .collect()
        };
        let mut told: Vec<(Key, bool)> = Vec::new();
        for w in &self.observers.watches {
            if w.node != target && !(w.subtree && up.contains(&w.node)) {
                continue;
            }
            let Some(old) = w.wants(&change) else {
                continue;
            };
            match told.iter_mut().find(|t| t.0 == w.observer) {
                Some(t) => t.1 |= old,
                None => told.push((w.observer, old)),
            }
        }
        for (observer, old) in told {
            let record = self.things.add(Thing::Record(Box::new(Record {
                target,
                change: change.clone(),
                old,
                lists: [None, None],
            })));
            match self.observers.waiting.iter_mut().find(|w| w.0 == observer) {
                Some(w) => w.1.push(record),
                None => self.observers.waiting.push((observer, vec![record])),
            }
            self.tell_observers();
        }
    }

    /// `id` is about to go from under `parent`. Whoever watches all that is in there watches it
    /// still, until they have been told that it went.
    pub fn watch_on(&mut self, id: NodeId, parent: NodeId) {
        if !self.observers.watches.iter().any(|w| w.subtree) {
            return;
        }
        let up: Vec<NodeId> = {
            let arena = self.arena.borrow();
            std::iter::once(parent)
                .chain(arena.ancestors(parent))
                .collect()
        };
        let all = &self.observers.watches;
        let of = all.iter().filter(|w| w.subtree && up.contains(&w.node));
        let more: Vec<Watch> = of
            .map(|w| Watch {
                node: id,
                passing: w.passing.or(Some(w.node)),
                ..w.clone()
            })
            .collect();
        if !more.is_empty() {
            self.observers.watches.extend(more);
            self.tell_observers();
        }
    }

    /// Whether anybody watches for nodes that come and go.
    pub fn watches_children(&self) -> bool {
        self.observers.watches.iter().any(|w| w.children)
    }

    /// The parser put these where they are.
    pub fn grew(&mut self, all: Vec<Grown>) {
        for g in all {
            let (added, removed) = if g.left {
                (Vec::new(), vec![g.node])
            } else {
                (vec![g.node], Vec::new())
            };
            let change = Change::Children {
                added,
                removed,
                previous: g.previous,
                next: g.next,
            };
            self.record(g.parent, change);
        }
    }

    /// See to it that those who watch are told, once script is done.
    pub(super) fn tell_observers(&mut self) {
        if !std::mem::replace(&mut self.observers.said, true) {
            self.later(Due::Observers);
        }
    }

    fn record_of(&self, this: H<MutationRecord>) -> R<&Record> {
        match self.things.get(key(this)) {
            Some(Thing::Record(r)) => Ok(r),
            _ => Err(rt::HostError::Stale),
        }
    }

    fn record_list(&mut self, this: H<MutationRecord>, which: usize) -> R<H<host::NodeList>> {
        let r = self.record_of(this)?;
        if let Some(k) = r.lists.get(which).copied().flatten()
            && self.things.get(k).is_some()
        {
            return Ok(from_key(k));
        }
        let nodes = match (&r.change, which) {
            (Change::Children { added, .. }, 0) => added.clone(),
            (Change::Children { removed, .. }, _) => removed.clone(),
            _ => Vec::new(),
        };
        let k = self.things.add(Thing::List(nodes));
        if let Some(Thing::Record(r)) = self.things.get_mut(key(this))
            && let Some(slot) = r.lists.get_mut(which)
        {
            *slot = Some(k);
        }
        Ok(from_key(k))
    }
}

/// Tell those who watch what they asked to be told (DOM, "notify mutation observers").
pub(crate) fn notify(ctx: &mut Context, page: &Rc<RefCell<Page>>) -> JsResult<()> {
    let waiting = {
        let mut p = page.borrow_mut();
        p.observers.said = false;
        p.observers.watches.retain(|w| w.passing.is_none());
        let mut waiting = std::mem::take(&mut p.observers.waiting);
        waiting.sort_by_key(|w| match p.things.get(w.0) {
            Some(Thing::Observer(_, made)) => *made,
            _ => 0,
        });
        waiting
    };
    for (observer, records) in waiting {
        let callback = match page.borrow().things.get(observer) {
            Some(Thing::Observer(c, _)) => *c,
            _ => continue,
        };
        let this =
            boa::wrap::<Page, MutationObserver>(ctx, "MutationObserver", from_key(observer))?;
        let list = JsArray::new(ctx)?;
        for r in records {
            let r = boa::wrap::<Page, MutationRecord>(ctx, "MutationRecord", from_key(r))?;
            list.push(r, ctx)?;
        }
        let f = boa::kept_value(ctx, callback)?;
        let Some(f) = f.as_object() else {
            continue;
        };
        if let Err(e) = f.call(&this, &[list.into(), this.clone()], ctx) {
            crate::runtime::caught(ctx, page, e);
        }
    }
    super::shadow::tell_slots(ctx, page)
}

impl host::MutationObserverHost for Page {
    fn construct(
        &mut self,
        callback: rt::Callback<host::MutationCallback>,
    ) -> R<H<MutationObserver>> {
        self.observers.made += 1;
        let observer = Thing::Observer(callback.id, self.observers.made);
        Ok(from_key(self.things.add(observer)))
    }

    fn observe(
        &mut self,
        this: H<MutationObserver>,
        target: H<host::Node>,
        o: host::MutationObserverInit,
    ) -> R<()> {
        let node = self.node(target)?;
        let old_attribute = o.attribute_old_value.unwrap_or(false);
        let old_text = o.character_data_old_value.unwrap_or(false);
        let attributes = o
            .attributes
            .unwrap_or(o.attribute_old_value.is_some() || o.attribute_filter.is_some());
        let text = o
            .character_data
            .unwrap_or(o.character_data_old_value.is_some());
        let wrong = !(o.child_list || attributes || text)
            || (!attributes && (old_attribute || o.attribute_filter.is_some()))
            || (!text && old_text);
        if wrong {
            return Err(rt::HostError::Type(
                "the options say nothing to watch, or not together".to_owned(),
            ));
        }
        let observer = key(this);
        let all = &mut self.observers.watches;
        all.retain(|w| w.observer != observer || w.passing.unwrap_or(w.node) != node);
        all.push(Watch {
            observer,
            node,
            children: o.child_list,
            attributes,
            text,
            subtree: o.subtree,
            old_attribute,
            old_text,
            only: o.attribute_filter,
            passing: None,
        });
        Ok(())
    }

    fn disconnect(&mut self, this: H<MutationObserver>) -> R<()> {
        let observer = key(this);
        self.observers.watches.retain(|w| w.observer != observer);
        self.observers.waiting.retain(|w| w.0 != observer);
        Ok(())
    }

    fn take_records(&mut self, this: H<MutationObserver>) -> R<Vec<H<MutationRecord>>> {
        let observer = key(this);
        let mut out = Vec::new();
        for w in self
            .observers
            .waiting
            .iter_mut()
            .filter(|w| w.0 == observer)
        {
            out.append(&mut w.1);
        }
        self.observers.waiting.retain(|w| w.0 != observer);
        Ok(out.into_iter().map(from_key).collect())
    }
}

impl host::MutationRecordHost for Page {
    fn r#type(&mut self, this: H<MutationRecord>) -> R<String> {
        Ok(match self.record_of(this)?.change {
            Change::Children { .. } => "childList",
            Change::Attribute { .. } => "attributes",
            Change::Text { .. } => "characterData",
        }
        .to_owned())
    }

    fn target(&mut self, this: H<MutationRecord>) -> R<H<host::Node>> {
        Ok(on(self.record_of(this)?.target))
    }

    fn added_nodes(&mut self, this: H<MutationRecord>) -> R<H<host::NodeList>> {
        self.record_list(this, 0)
    }

    fn removed_nodes(&mut self, this: H<MutationRecord>) -> R<H<host::NodeList>> {
        self.record_list(this, 1)
    }

    fn previous_sibling(&mut self, this: H<MutationRecord>) -> R<Option<H<host::Node>>> {
        Ok(match &self.record_of(this)?.change {
            Change::Children { previous, .. } => previous.map(on),
            _ => None,
        })
    }

    fn next_sibling(&mut self, this: H<MutationRecord>) -> R<Option<H<host::Node>>> {
        Ok(match &self.record_of(this)?.change {
            Change::Children { next, .. } => next.map(on),
            _ => None,
        })
    }

    fn attribute_name(&mut self, this: H<MutationRecord>) -> R<Option<String>> {
        Ok(match &self.record_of(this)?.change {
            Change::Attribute { name, .. } => Some(name.clone()),
            _ => None,
        })
    }

    fn attribute_namespace(&mut self, this: H<MutationRecord>) -> R<Option<String>> {
        Ok(match &self.record_of(this)?.change {
            Change::Attribute { namespace, .. } => namespace.clone(),
            _ => None,
        })
    }

    fn old_value(&mut self, this: H<MutationRecord>) -> R<Option<String>> {
        let r = self.record_of(this)?;
        Ok(match &r.change {
            _ if !r.old => None,
            Change::Attribute { old, .. } => old.clone(),
            Change::Text { old } => Some(old.clone()),
            Change::Children { .. } => None,
        })
    }
}
