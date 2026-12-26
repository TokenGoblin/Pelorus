//! Shadow trees and slots, as script has them, and the way an event takes through them.

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::{Context, JsResult};
use px_dom::{NodeId, QualName, Shadow};

use super::events::{self, Fired};
use super::host::{
    self, AssignedNodesOptions, EventTarget, HTMLSlotElement, ShadowRoot, ShadowRootMode, rt,
};
use super::{H, Key, Kind, Page, R, dom, from_key, key, on, refused};

/// One target on the way of an event (DOM, an event's "path").
#[derive(Clone, Copy, Debug)]
pub(crate) struct Step {
    pub at: Key,
    /// What it is told that the event is for, and what else has to do with it: nothing in a
    /// shadow tree that it is not in.
    pub target: Key,
    pub related: Option<NodeId>,
}

impl Step {
    pub fn is_target(&self) -> bool {
        self.at == self.target
    }
}

impl Page {
    /// The way an event takes from here to the window, innermost first.
    pub(super) fn path_from(
        &self,
        at: Key,
        kind: &str,
        composed: bool,
        related: Option<NodeId>,
    ) -> Vec<Step> {
        let Ok(id) = self.node::<EventTarget>(from_key(at)) else {
            let target = at;
            let related = related.map(|r| self.retarget(r, self.document_node()));
            let step = |at| Step {
                at,
                target,
                related,
            };
            return self.idb_way_up(at).into_iter().map(step).collect();
        };
        let arena = self.arena.borrow();
        let has_shadows = arena.has_shadows();
        let own_root = arena.root_of(id);
        let mut target = id;
        let mut path = Vec::new();
        let mut now = Some(id);
        while let Some(n) = now {
            let mut beside = related;
            if has_shadows {
                beside = related.map(|r| self.retarget(r, n));
                // Out of the tree that the target is in, it is for the host.
                if !arena.holds(arena.root_of(target), n) {
                    target = n;
                }
                // Both ends of it are inside: it is nobody else's affair.
                if beside == Some(target) && related != Some(id) {
                    return path;
                }
            }
            path.push(Step {
                at: Page::target_of(n),
                target: Page::target_of(target),
                related: beside,
            });
            now = if n == own_root && !composed && arena.host_of(n).is_some() {
                return path;
            } else {
                arena.parent_on_the_way(n)
            };
        }
        let whole = arena.is_in_page(id);
        if whole && kind != "load" {
            path.push(Step {
                at: key::<EventTarget>(Kind::Window.only()),
                target: Page::target_of(target),
                related: related.map(|r| self.retarget(r, arena.document())),
            });
        }
        path
    }

    /// What `of` is to somebody who has `to`: itself, or the host of the shadow tree it is
    /// in when that is none of theirs (DOM, "retarget").
    pub fn retarget(&self, of: NodeId, to: NodeId) -> NodeId {
        let arena = self.arena.borrow();
        let mut of = of;
        while let Some(root) = arena.shadow_around(of) {
            match arena.host_of(root) {
                Some(host) if !arena.holds(root, to) => of = host,
                _ => break,
            }
        }
        of
    }

    pub(super) fn is_under_shadow(&self, at: Key) -> bool {
        let id = self.node::<EventTarget>(from_key(at));
        id.is_ok_and(|id| self.arena.borrow().shadow_around(id).is_some())
    }

    /// Whether a target is in a closed shadow tree that `from` is not in (DOM,
    /// `composedPath`).
    pub(super) fn is_hidden_from(&self, at: Key, from: Option<Key>) -> bool {
        let Ok(mut id) = self.node::<EventTarget>(from_key(at)) else {
            return false;
        };
        let from = from.and_then(|f| self.node::<EventTarget>(from_key(f)).ok());
        let arena = self.arena.borrow();
        while let Some(root) = arena.shadow_around(id) {
            if from.is_some_and(|f| arena.holds(root, f)) {
                return false;
            }
            let Some(host) = arena.host_of(root) else {
                return false;
            };
            if arena.shadow_of(host).is_some_and(|s| !s.open) {
                return true;
            }
            id = host;
        }
        false
    }

    pub(super) fn is_in_sight(&mut self, x: f64, y: f64) -> bool {
        let sight = self.outside.sight();
        (0.0..=sight.width).contains(&x) && (0.0..=sight.height).contains(&y)
    }

    /// What has the keyboard in the document or the shadow tree with this root, or what of
    /// it has that in a tree of its own.
    pub(super) fn focused_in(&mut self, root: NodeId) -> Option<NodeId> {
        let focused = self.outside.focused().filter(|f| self.is_shown(*f))?;
        let it = self.retarget(focused, root);
        (self.arena.borrow().root_of(it) == root).then_some(it)
    }

    /// What may get the keyboard when an element is given it: itself, or for a host that
    /// passes it on the first in its tree that takes it. Nothing when it is there.
    pub(super) fn takes_focus_for(&self, id: NodeId, now: Option<NodeId>) -> Vec<NodeId> {
        let arena = self.arena.borrow();
        let Some(shadow) = arena.shadow_of(id).filter(|s| s.delegates_focus) else {
            return Some(id).filter(|id| now != Some(*id)).into_iter().collect();
        };
        if now.is_some_and(|n| arena.holds(shadow.root, n)) {
            return Vec::new();
        }
        let is = |n: &NodeId| arena.get(*n).is_some_and(px_dom::Node::is_element);
        arena.with_shadows(shadow.root).filter(is).collect()
    }

    /// Children have come to a node or gone from it.
    pub(super) fn slots_may_change(&mut self, parent: NodeId, nodes: &[NodeId]) {
        if !self.arena.borrow().has_shadows() {
            return;
        }
        let hosts: Vec<NodeId> = {
            let arena = self.arena.borrow();
            let own = Some(parent).filter(|p| arena.shadow_of(*p).is_some());
            let has_slot = || {
                let mut all = nodes.iter().flat_map(|n| arena.descendants(*n));
                all.any(|n| arena.get(n).is_some_and(|n| n.is_html("slot")))
            };
            let around = arena.shadow_around(parent).filter(|_| has_slot());
            let around = around.and_then(|r| arena.host_of(r));
            own.into_iter().chain(around).collect()
        };
        for h in hosts {
            self.look_at_slots(h);
        }
    }

    pub(super) fn slot_attribute_changed(&mut self, id: NodeId, name: &QualName) {
        if !name.ns.is_empty() || !self.arena.borrow().has_shadows() {
            return;
        }
        let host = match &*name.local {
            "slot" => self.parent_of(id),
            "name" if self.is_html(id, "slot") => {
                let arena = self.arena.borrow();
                arena.shadow_around(id).and_then(|r| arena.host_of(r))
            }
            _ => None,
        };
        let is_host = |h: &NodeId| self.arena.borrow().shadow_of(*h).is_some();
        if let Some(h) = host.filter(is_host) {
            self.look_at_slots(h);
        }
    }

    fn look_at_slots(&mut self, host: NodeId) {
        if !self.observers.hosts.contains(&host) {
            self.observers.hosts.push(host);
            self.tell_observers();
        }
    }

    /// The slots with something else in them than when they were last looked at.
    fn changed_slots(&mut self) -> Vec<NodeId> {
        let mut out = Vec::new();
        for host in std::mem::take(&mut self.observers.hosts) {
            let now = self.arena.borrow().assignments(host);
            for (slot, all) in now {
                let had = self.observers.slots.get(&slot);
                if had.map_or(!all.is_empty(), |h| *h != all) {
                    out.push(slot);
                    self.observers.slots.insert(slot, all);
                }
            }
        }
        out
    }

    /// The slot that an element or a text is in, as far as script may know.
    fn open_slot<T>(&self, this: H<T>) -> R<Option<H<HTMLSlotElement>>> {
        let id = self.node(this)?;
        let arena = self.arena.borrow();
        let host = arena.get(id).and_then(px_dom::Node::parent);
        let open = host
            .and_then(|h| arena.shadow_of(h))
            .is_some_and(|s| s.open);
        Ok(arena.slot_of(id).filter(|_| open).map(on))
    }

    pub(super) fn slot_of_element(&self, this: H<host::Element>) -> R<Option<H<HTMLSlotElement>>> {
        self.open_slot(this)
    }

    pub(super) fn slot_of_text(&self, this: H<host::Text>) -> R<Option<H<HTMLSlotElement>>> {
        self.open_slot(this)
    }

    pub(super) fn hang_shadow(
        &mut self,
        this: H<host::Element>,
        init: &host::ShadowRootInit,
    ) -> R<H<ShadowRoot>> {
        let id = self.node(this)?;
        if !self.arena.borrow().takes_shadow(id) {
            return dom("NotSupportedError", "this element has no shadow tree");
        }
        let open = init.mode == ShadowRootMode::Open;
        let had = self.arena.borrow().shadow_of(id);
        if let Some(had) = had {
            // One that came with the markup is taken over, empty.
            if !had.declared || had.open != open {
                return dom("NotSupportedError", "this element has a shadow tree");
            }
            self.replace_all(had.root, None)?;
            self.arena.borrow_mut().claim_shadow(id);
            return Ok(on(had.root));
        }
        let shadow = Shadow {
            root: id,
            open,
            delegates_focus: init.delegates_focus,
            declared: false,
        };
        let made = self.arena.borrow_mut().attach_shadow(id, shadow);
        self.changed();
        self.look_at_slots(id);
        Ok(on(made.map_err(refused)?))
    }

    pub(super) fn open_shadow(&self, this: H<host::Element>) -> R<Option<H<ShadowRoot>>> {
        let id = self.node(this)?;
        let shadow = self.arena.borrow().shadow_of(id);
        Ok(shadow.filter(|s| s.open).map(|s| on(s.root)))
    }

    fn shadow(&self, this: H<ShadowRoot>) -> R<(NodeId, Shadow)> {
        let root = self.node(this)?;
        let arena = self.arena.borrow();
        let host = arena.host_of(root).ok_or(rt::HostError::Stale)?;
        let shadow = arena.shadow_of(host).ok_or(rt::HostError::Stale)?;
        Ok((host, shadow))
    }

    /// What is in a slot; with `flat`, what is drawn there: its own children when there is
    /// nothing, and what is in a slot that is in it.
    fn in_slot(&self, slot: NodeId, flat: bool) -> Vec<NodeId> {
        let arena = self.arena.borrow();
        if !flat {
            return arena.assigned_to(slot);
        }
        let of = |slot: NodeId| -> Vec<NodeId> {
            if arena.shadow_around(slot).is_none() {
                return Vec::new();
            }
            let mut all = arena.assigned_to(slot);
            if all.is_empty() {
                all.extend(arena.child_ids(slot).filter(|c| {
                    arena
                        .get(*c)
                        .is_some_and(|n| n.is_element() || n.text().is_some())
                }));
            }
            all.reverse();
            all
        };
        let mut out = Vec::new();
        let mut left = of(slot);
        while let Some(n) = left.pop() {
            let nested =
                arena.get(n).is_some_and(|n| n.is_html("slot")) && arena.shadow_around(n).is_some();
            if nested {
                left.extend(of(n));
            } else {
                out.push(n);
            }
        }
        out
    }
}

/// Tell the slots that have something else in them now (DOM, "signal a slot change").
pub(super) fn tell_slots(ctx: &mut Context, page: &Rc<RefCell<Page>>) -> JsResult<()> {
    let all = page.borrow_mut().changed_slots();
    let event = Fired {
        bubbles: true,
        ..Fired::plain("slotchange")
    };
    for slot in all {
        events::fire(ctx, page, Page::target_of(slot), &event, true)?;
    }
    Ok(())
}

impl host::ShadowRootHost for Page {
    fn slot_assignment(&mut self, _: H<ShadowRoot>) -> R<String> {
        Ok("named".to_owned())
    }

    fn get_html(&mut self, this: H<ShadowRoot>, _: Option<host::rt::ScriptValue>) -> R<String> {
        self.inner_html(this)
    }

    fn set_html_unsafe(&mut self, this: H<ShadowRoot>, html: String) -> R<()> {
        let (host, shadow) = self.shadow(this)?;
        let made = self.fragment_with(host, &html, true)?;
        self.replace_all(shadow.root, Some(made))
    }

    fn mode(&mut self, this: H<ShadowRoot>) -> R<ShadowRootMode> {
        Ok(if self.shadow(this)?.1.open {
            ShadowRootMode::Open
        } else {
            ShadowRootMode::Closed
        })
    }

    fn style_sheets(&mut self, this: H<ShadowRoot>) -> R<H<host::StyleSheetList>> {
        let id = self.node(this)?;
        Ok(self.sheets_in(id))
    }

    fn delegates_focus(&mut self, this: H<ShadowRoot>) -> R<bool> {
        Ok(self.shadow(this)?.1.delegates_focus)
    }

    fn host(&mut self, this: H<ShadowRoot>) -> R<H<host::Element>> {
        Ok(on(self.shadow(this)?.0))
    }

    fn inner_html(&mut self, this: H<ShadowRoot>) -> R<String> {
        let id = self.node(this)?;
        Ok(px_dom::html_of(&self.arena.borrow(), id))
    }

    fn set_inner_html(&mut self, this: H<ShadowRoot>, value: String) -> R<()> {
        let (host, shadow) = self.shadow(this)?;
        let made = self.fragment_of(host, &value)?;
        self.replace_all(shadow.root, Some(made))
    }

    fn active_element(&mut self, this: H<ShadowRoot>) -> R<Option<H<host::Element>>> {
        let id = self.node(this)?;
        Ok(self.focused_in(id).map(on))
    }

    fn element_from_point(
        &mut self,
        this: H<ShadowRoot>,
        x: f64,
        y: f64,
    ) -> R<Option<H<host::Element>>> {
        let id = self.node(this)?;
        if !self.is_in_sight(x, y) {
            return Ok(None);
        }
        let seen = self.seen_at(x, y);
        Ok(seen.map(|n| on(self.retarget(n, id))))
    }

    fn elements_from_point(
        &mut self,
        this: H<ShadowRoot>,
        x: f64,
        y: f64,
    ) -> R<Vec<H<host::Element>>> {
        let id = self.node(this)?;
        Ok(self.all_seen_at(id, x, y).into_iter().map(on).collect())
    }
}

impl host::HTMLSlotElementHost for Page {
    fn assigned_nodes(
        &mut self,
        this: H<HTMLSlotElement>,
        o: AssignedNodesOptions,
    ) -> R<Vec<H<host::Node>>> {
        let slot = self.node(this)?;
        Ok(self.in_slot(slot, o.flatten).into_iter().map(on).collect())
    }

    fn assigned_elements(
        &mut self,
        this: H<HTMLSlotElement>,
        o: AssignedNodesOptions,
    ) -> R<Vec<H<host::Element>>> {
        let slot = self.node(this)?;
        let all = self.in_slot(slot, o.flatten);
        let arena = self.arena.borrow();
        let is = |n: &NodeId| arena.get(*n).is_some_and(px_dom::Node::is_element);
        Ok(all.into_iter().filter(is).map(on).collect())
    }
}
