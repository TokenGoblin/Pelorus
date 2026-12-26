//! `IntersectionObserver` and `ResizeObserver`: a page asks to be told when the box of an
//! element comes into view or is another size.
//!
//! Whoever draws the page calls [`Host::look`] when it is laid out, and may have to lay it
//! out again after. Nothing is measured for a page that nobody sees or that watches nothing.

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::object::builtins::JsArray;
use boa_engine::{Context, JsResult};
use px_dom::NodeId;

use super::events::{Fired, Member};
use super::host::{
    self, DOMRectReadOnly, IntersectionObserver, IntersectionObserverEntry, ResizeObserver,
    ResizeObserverBoxOptions, ResizeObserverEntry, ResizeObserverSize, rt,
};
use super::things::{Thing, Things};
use super::{Boxed, H, Key, Page, R, boa, dom, from_key, key, on};
use crate::{Host, Target};

/// Those that watch something, oldest first.
#[derive(Default)]
pub(crate) struct Sights {
    watchers: Vec<Key>,
    /// Something is watched that was not when the page was last looked at, or what was told
    /// then may have changed it.
    fresh: bool,
}

impl Sights {
    pub fn wants_look(&self) -> bool {
        self.fresh && !self.watchers.is_empty()
    }
}

/// An area, by its edges: left, top, right, bottom.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Edges([f64; 4]);

impl Edges {
    fn new([x, y, w, h]: [f64; 4]) -> Edges {
        Edges([x, y, x + w, y + h])
    }

    fn rect(self) -> [f64; 4] {
        let Edges([l, t, r, b]) = self;
        [l, t, r - l, b - t]
    }

    fn area(self) -> f64 {
        let [_, _, w, h] = self.rect();
        w * h
    }

    /// What is in both. Two that only touch have a line or a point in common.
    fn both(self, other: Edges) -> Option<Edges> {
        let (Edges([l, t, r, b]), Edges([ol, ot, or, ob])) = (self, other);
        let new = [l.max(ol), t.max(ot), r.min(or), b.min(ob)];
        let [l, t, r, b] = new;
        (l <= r && t <= b).then_some(Edges(new))
    }

    /// Without an end along the axes that nothing is cut off along.
    fn along(self, (across, down): (bool, bool)) -> Edges {
        let Edges([l, t, r, b]) = self;
        let (none, far) = (f64::NEG_INFINITY, f64::INFINITY);
        let (l, r) = if across { (l, r) } else { (none, far) };
        let (t, b) = if down { (t, b) } else { (none, far) };
        Edges([l, t, r, b])
    }

    fn wider(self, by: &Margin) -> Edges {
        let [_, _, w, h] = self.rect();
        let Edges([l, t, r, b]) = self;
        let [top, right, bottom, left] = by.0;
        let new = [
            l - left.of(w),
            t - top.of(h),
            r + right.of(w),
            b + bottom.of(h),
        ];
        // Half off at the top and half at the bottom is a line, and not less than nothing.
        Edges(new.map(|e| (e * 65536.0).round() / 65536.0))
    }
}

/// How much further out than a box something counts.
#[derive(Clone, Copy, Debug)]
enum Length {
    Px(f64),
    Percent(f64),
}

impl Length {
    fn of(self, whole: f64) -> f64 {
        match self {
            Length::Px(n) => n,
            Length::Percent(n) => whole * n / 100.0,
        }
    }
}

/// Top, right, bottom, left.
#[derive(Clone, Copy, Debug)]
struct Margin([Length; 4]);

impl Margin {
    /// Like the value of `margin`, in percent and what is as long everywhere.
    fn read(text: &str) -> Option<Margin> {
        let one = |t: &str| {
            let t = t.to_ascii_lowercase();
            let number = |n: &str| n.parse::<f64>().ok().filter(|n| n.is_finite());
            if let Some(n) = t.strip_suffix("px") {
                return number(n).map(Length::Px);
            }
            let inch = [
                ("in", 1.0),
                ("cm", 2.54),
                ("mm", 25.4),
                ("q", 101.6),
                ("pt", 72.0),
                ("pc", 6.0),
            ];
            for (unit, many) in inch {
                if let Some(n) = t.strip_suffix(unit) {
                    return number(n).map(|n| Length::Px((n * 96.0 / many).trunc()));
                }
            }
            if let Some(n) = t.strip_suffix('%') {
                return number(n).map(Length::Percent);
            }
            // Nothing needs no unit.
            number(&t).filter(|n| *n == 0.0).map(Length::Px)
        };
        let all: Option<Vec<Length>> = text.split_ascii_whitespace().map(one).collect();
        let sides = match all?.as_slice() {
            [] => [Length::Px(0.0); 4],
            [a] => [*a; 4],
            [a, b] => [*a, *b, *a, *b],
            [a, b, c] => [*a, *b, *c, *b],
            [a, b, c, d] => [*a, *b, *c, *d],
            _ => return None,
        };
        Some(Margin(sides))
    }

    fn text(&self) -> String {
        let all = self.0.map(|l| match l {
            Length::Px(n) => format!("{n}px"),
            Length::Percent(n) => format!("{n}%"),
        });
        all.join(" ")
    }
}

/// An `IntersectionObserver`.
pub(crate) struct Crossing {
    pub callback: u64,
    root: Option<NodeId>,
    margin: Margin,
    scroll_margin: Margin,
    thresholds: Vec<f64>,
    /// What it watches, and which threshold each was past when it was last told of.
    targets: Vec<(NodeId, Option<usize>)>,
    waiting: Vec<Key>,
}

/// What it is told of one element.
#[derive(Clone, Debug)]
pub(crate) struct Crossed {
    time: f64,
    target: NodeId,
    /// The root, the element, and what of it is in the root.
    rects: [[f64; 4]; 3],
    /// Their objects, once script has asked for them.
    made: [Option<Key>; 3],
    shows: bool,
    ratio: f64,
}

/// A `ResizeObserver`.
pub(crate) struct Sizing {
    pub callback: u64,
    targets: Vec<Watched>,
}

struct Watched {
    node: NodeId,
    of: ResizeObserverBoxOptions,
    /// Its size when it was last told of, `None` before that.
    last: Option<(f64, f64)>,
}

/// What it is told of one element.
#[derive(Clone, Debug, Default)]
pub(crate) struct Measured {
    target: Option<NodeId>,
    content: [f64; 4],
    border: (f64, f64),
    /// The objects of its rectangle and of its three sizes, once script has asked for them.
    made: [Option<Key>; 4],
}

impl Crossing {
    /// It goes by its root. What it watches it does not hold.
    pub fn named(&self, say: &mut dyn FnMut(NodeId)) {
        self.root.iter().for_each(|n| say(*n));
    }
}

impl Crossed {
    pub fn named(&self, say: &mut dyn FnMut(NodeId)) {
        say(self.target);
    }
}

impl Measured {
    pub fn named(&self, say: &mut dyn FnMut(NodeId)) {
        self.target.iter().for_each(|n| say(*n));
    }

    fn size(&self, of: ResizeObserverBoxOptions) -> (f64, f64) {
        let [_, _, w, h] = self.content;
        match of {
            ResizeObserverBoxOptions::BorderBox => self.border,
            ResizeObserverBoxOptions::ContentBox => (w, h),
            // A page is told that its pixels are the screen's.
            ResizeObserverBoxOptions::DevicePixelContentBox => (w.round(), h.round()),
        }
    }
}

/// The object of a rectangle, which is the same as long as script has it.
fn rect_object(things: &mut Things, made: Option<Key>, rect: [f64; 4]) -> Key {
    match made.filter(|k| things.get(*k).is_some()) {
        Some(k) => k,
        None => things.add(Thing::Rect(rect)),
    }
}

impl Page {
    fn crossing<T>(&self, this: H<T>) -> R<&Crossing> {
        match self.things.get(key(this)) {
            Some(Thing::Crossing(c)) => Ok(c),
            _ => Err(rt::HostError::Stale),
        }
    }

    fn crossing_mut<T>(&mut self, this: H<T>) -> R<&mut Crossing> {
        match self.things.get_mut(key(this)) {
            Some(Thing::Crossing(c)) => Ok(c),
            _ => Err(rt::HostError::Stale),
        }
    }

    fn sizing_mut<T>(&mut self, this: H<T>) -> R<&mut Sizing> {
        match self.things.get_mut(key(this)) {
            Some(Thing::Sizing(s)) => Ok(s),
            _ => Err(rt::HostError::Stale),
        }
    }

    fn crossed<T>(&self, this: H<T>) -> R<&Crossed> {
        match self.things.get(key(this)) {
            Some(Thing::Crossed(c)) => Ok(c),
            _ => Err(rt::HostError::Stale),
        }
    }

    fn measured<T>(&self, this: H<T>) -> R<&Measured> {
        match self.things.get(key(this)) {
            Some(Thing::Sized(m)) => Ok(m),
            _ => Err(rt::HostError::Stale),
        }
    }

    fn watches<T>(&mut self, this: H<T>) {
        let at = key(this);
        if !self.sights.watchers.contains(&at) {
            self.sights.watchers.push(at);
        }
        self.sights.fresh = true;
    }

    fn watches_no_more<T>(&mut self, this: H<T>) {
        let at = key(this);
        self.sights.watchers.retain(|w| *w != at);
    }

    fn padding_box(b: &Boxed) -> Edges {
        let ([x, y, ..], [left, top, w, h]) = (b.border, b.client);
        Edges::new([x + left, y + top, w, h])
    }

    fn cuts_off(&mut self, node: NodeId) -> bool {
        let mut is = |name| {
            let value = self.outside.computed(node, None, name);
            !matches!(value.as_str(), "" | "visible")
        };
        is("overflow-x") || is("overflow-y")
    }

    /// What an element is seen in, wider by the margin.
    fn root_of(&mut self, root: Option<NodeId>, margin: &Margin) -> Edges {
        let own = match root {
            None => {
                let s = self.outside.sight();
                Edges::new([0.0, 0.0, s.width, s.height])
            }
            Some(n) => {
                let b = self.boxed(n).unwrap_or_default();
                if self.cuts_off(n) {
                    Page::padding_box(&b)
                } else {
                    Edges::new(b.placed)
                }
            }
        };
        own.wider(margin)
    }

    /// The part of an element that can be seen in `within` (Intersection Observer, "compute
    /// the intersection").
    fn seen_in(
        &mut self,
        target: NodeId,
        root: Option<NodeId>,
        within: Edges,
        scroll_margin: &Margin,
    ) -> (Edges, Option<Edges>) {
        let Some(own) = self.boxed(target).map(|b| Edges::new(b.placed)) else {
            return Default::default();
        };
        if let Some(root) = root {
            let inside =
                root != target && self.arena.borrow().on_the_way(target).any(|a| a == root);
            if !inside {
                return (own, None);
            }
        }
        let cuts = self.outside.cut_by(target);
        let stops = match root {
            Some(r) => match cuts.iter().position(|(c, _)| *c == r) {
                Some(at) => at,
                // It goes past a box that would cut it off if it were in it.
                None if self.cuts_off(r) => return (own, None),
                None => {
                    // Those in the root only: what cuts off the root cuts off nothing in it.
                    let arena = self.arena.borrow();
                    let is_in = |c: &NodeId| arena.on_the_way(*c).any(|a| a == r);
                    cuts.iter().take_while(|(c, _)| is_in(c)).count()
                }
            },
            None => cuts.len(),
        };
        let mut left = own;
        for (c, along) in cuts.into_iter().take(stops) {
            let Some(b) = self.boxed(c) else { continue };
            match left.both(Page::padding_box(&b).wider(scroll_margin).along(along)) {
                Some(l) => left = l,
                None => return (own, None),
            }
        }
        (own, left.both(within))
    }

    /// See what has come into view or gone out of it, and note it down for those who watch.
    fn look_for_crossings(&mut self) -> Vec<Key> {
        let time = (self.now_ms)();
        let mut told = Vec::new();
        for at in self.sights.watchers.clone() {
            let Some(Thing::Crossing(c)) = self.things.get_mut(at) else {
                continue;
            };
            let (root, margin, scroll_margin) = (c.root, c.margin, c.scroll_margin);
            let thresholds = c.thresholds.clone();
            let mut targets = std::mem::take(&mut c.targets);
            let other_document = root.is_some_and(|r| self.others.contains_key(&r));
            let root = root.filter(|r| *r != self.document_node());
            let within = self.root_of(root.filter(|_| !other_document), &margin);
            // The window scrolls as well.
            let counts = match root {
                None => within.wider(&scroll_margin),
                Some(_) => within,
            };
            let mut new = Vec::new();
            for (node, last) in &mut targets {
                let (own, seen) = if other_document {
                    Default::default()
                } else {
                    self.seen_in(*node, root, counts, &scroll_margin)
                };
                let shows = seen.is_some();
                let seen = seen.unwrap_or_default();
                let ratio = if own.area() > 0.0 {
                    (seen.area() / own.area()).min(1.0)
                } else {
                    f64::from(u8::from(shows))
                };
                let past = if shows {
                    let not_yet = thresholds.iter().position(|t| *t > ratio);
                    not_yet.unwrap_or(thresholds.len())
                } else {
                    0
                };
                if last.replace(past) == Some(past) {
                    continue;
                }
                // Of one with no box, nobody has looked where the root is.
                let root = match self.boxed(*node) {
                    Some(_) => within.rect(),
                    None => [0.0; 4],
                };
                new.push(self.things.add(Thing::Crossed(Box::new(Crossed {
                    time,
                    target: *node,
                    rects: [root, own.rect(), seen.rect()],
                    made: [None; 3],
                    // As much as the least that it asked for.
                    shows: past > 0,
                    ratio,
                }))));
            }
            if let Some(Thing::Crossing(c)) = self.things.get_mut(at) {
                c.targets = targets;
                c.waiting.append(&mut new);
                if !c.waiting.is_empty() {
                    told.push(at);
                }
            }
        }
        told
    }

    /// The size of an element, by its boxes. One with no box, or whose box is only the
    /// piece of a line, has none.
    fn measure(&mut self, node: NodeId) -> Measured {
        let nothing = Measured {
            target: Some(node),
            ..Measured::default()
        };
        let Some(b) = self.boxed(node) else {
            return nothing;
        };
        if self.outside.computed(node, None, "display") == "inline" && !self.is_replaced(node) {
            return nothing;
        }
        let mut padding = |side: &str| {
            let name = format!("padding-{side}");
            let value = self.outside.computed(node, None, &name);
            let number = value.strip_suffix("px").and_then(|n| n.parse::<f64>().ok());
            number.unwrap_or(0.0)
        };
        let (left, right) = (padding("left"), padding("right"));
        let (top, bottom) = (padding("top"), padding("bottom"));
        let ([_, _, wide, high], [_, _, w, h]) = (b.border, b.client);
        Measured {
            target: Some(node),
            content: [
                left,
                top,
                (w - left - right).max(0.0),
                (h - top - bottom).max(0.0),
            ],
            border: (wide, high),
            made: [None; 4],
        }
    }

    fn is_replaced(&self, node: NodeId) -> bool {
        let of = [
            "img", "input", "textarea", "select", "button", "canvas", "iframe", "frame", "video",
        ];
        of.iter().any(|n| self.is_html(node, n))
    }

    /// Those that watch something of another size than they were told, deeper in the tree
    /// than `past`; how deep the highest of these is; and whether there are others.
    fn look_for_sizes(&mut self, past: usize) -> (Vec<Key>, usize, bool) {
        let (mut told, mut highest, mut others) = (Vec::new(), usize::MAX, false);
        for at in self.sights.watchers.clone() {
            let Some(Thing::Sizing(s)) = self.things.get(at) else {
                continue;
            };
            let all: Vec<_> = s.targets.iter().map(|w| (w.node, w.of, w.last)).collect();
            let mut any = false;
            for (node, of, last) in all {
                if Some(self.measure(node).size(of)) == last {
                    continue;
                }
                let deep = self.arena.borrow().on_the_way(node).count() + 1;
                if deep > past {
                    any = true;
                    highest = highest.min(deep);
                } else {
                    others = true;
                }
            }
            if any {
                told.push(at);
            }
        }
        (told, highest, others)
    }

    /// What one of them is told: everything of another size that is deeper than `past`.
    fn sizes_for(&mut self, at: Key, past: usize) -> Option<(u64, Vec<Key>)> {
        let Some(Thing::Sizing(s)) = self.things.get_mut(at) else {
            return None;
        };
        let callback = s.callback;
        let mut targets = std::mem::take(&mut s.targets);
        let mut out = Vec::new();
        for w in &mut targets {
            let now = self.measure(w.node);
            let deep = self.arena.borrow().on_the_way(w.node).count() + 1;
            if Some(now.size(w.of)) == w.last || deep <= past {
                continue;
            }
            w.last = Some(now.size(w.of));
            out.push(self.things.add(Thing::Sized(Box::new(now))));
        }
        if let Some(Thing::Sizing(s)) = self.things.get_mut(at) {
            s.targets = targets;
        }
        Some((callback, out))
    }
}

/// Call the function of a watcher with what it is told.
fn tell(
    ctx: &mut Context,
    at: Key,
    callback: u64,
    entries: Vec<Key>,
    (watcher, entry): (&'static str, &'static str),
) -> JsResult<()> {
    if entries.is_empty() {
        return Ok(());
    }
    let this = boa::wrap::<Page, ()>(ctx, watcher, from_key(at))?;
    let list = JsArray::new(ctx)?;
    for e in entries {
        let e = boa::wrap::<Page, ()>(ctx, entry, from_key(e))?;
        list.push(e, ctx)?;
    }
    if let Some(f) = boa::kept_value(ctx, callback)?.as_object() {
        f.call(&this, &[list.into(), this.clone()], ctx)?;
    }
    Ok(())
}

impl Host {
    /// Whether a script may answer for an event of this kind, so that what it would do
    /// waits for it.
    pub fn may_stop(&self, kind: &str) -> bool {
        self.page().is_some_and(|p| p.borrow().may_stop(kind))
    }

    /// Whether the page watches where any box is.
    pub fn watches_boxes(&self) -> bool {
        self.page()
            .is_some_and(|p| !p.borrow().sights.watchers.is_empty())
    }

    /// Whether the page has to be looked at even if nothing about it has changed.
    pub fn wants_look(&self) -> bool {
        self.page().is_some_and(|p| p.borrow().sights.wants_look())
    }

    /// The page is laid out and about to be drawn: tell it of the boxes it watches.
    pub fn look(&mut self) {
        let Some(page) = self.page() else { return };
        page.borrow_mut().sights.fresh = false;
        let mut any = false;
        // Each round is about what is deeper than the round before, so they come to an end.
        let mut past = 0;
        loop {
            let find = |_: &mut Context, page: &Rc<RefCell<Page>>| {
                Ok(page.borrow_mut().look_for_sizes(past))
            };
            let (told, highest, others) = self.task((Vec::new(), 0, false), find);
            if told.is_empty() {
                if others {
                    let says = "ResizeObserver loop completed with undelivered notifications.";
                    let event = Fired {
                        interface: "ErrorEvent",
                        cancelable: true,
                        ..Fired::plain("error")
                    };
                    let event = event.with("message", Member::Text(says.to_owned()));
                    self.fire(Target::Window, &event);
                }
                break;
            }
            any = true;
            for at in told {
                self.task((), |ctx, page| {
                    let found = page.borrow_mut().sizes_for(at, past);
                    let Some((callback, entries)) = found else {
                        return Ok(());
                    };
                    let names = ("ResizeObserver", "ResizeObserverEntry");
                    tell(ctx, at, callback, entries, names)
                });
            }
            past = highest;
        }
        let told = self.task(Vec::new(), |_, page| {
            Ok(page.borrow_mut().look_for_crossings())
        });
        for at in told {
            any = true;
            self.task((), |ctx, page| {
                let (callback, entries) = match page.borrow_mut().things.get_mut(at) {
                    Some(Thing::Crossing(c)) => (c.callback, std::mem::take(&mut c.waiting)),
                    _ => return Ok(()),
                };
                let names = ("IntersectionObserver", "IntersectionObserverEntry");
                tell(ctx, at, callback, entries, names)
            });
        }
        if any {
            page.borrow_mut().sights.fresh = true;
        }
    }
}

impl host::IntersectionObserverHost for Page {
    fn construct(
        &mut self,
        callback: rt::Callback<host::IntersectionObserverCallback>,
        o: host::IntersectionObserverInit,
    ) -> R<H<IntersectionObserver>> {
        let root = match o.root {
            None => None,
            Some(host::ElementOrDocument::Element(e)) => Some(self.node(e)?),
            Some(host::ElementOrDocument::Document(d)) => Some(self.node(d)?),
        };
        let (Some(margin), Some(scroll_margin)) =
            (Margin::read(&o.root_margin), Margin::read(&o.scroll_margin))
        else {
            return dom("SyntaxError", "a margin is in pixels or percent");
        };
        let mut thresholds = match o.threshold {
            host::DoubleOrSequenceOfDouble::Double(n) => vec![n],
            host::DoubleOrSequenceOfDouble::SequenceOfDouble(all) => all,
        };
        if !thresholds.iter().all(|t| (0.0..=1.0).contains(t)) {
            return Err(rt::HostError::Range(
                "a threshold is from 0 to 1".to_owned(),
            ));
        }
        thresholds.sort_by(f64::total_cmp);
        if thresholds.is_empty() {
            thresholds.push(0.0);
        }
        Ok(from_key(self.things.add(Thing::Crossing(Box::new(
            Crossing {
                callback: callback.id,
                root,
                margin,
                scroll_margin,
                thresholds,
                targets: Vec::new(),
                waiting: Vec::new(),
            },
        )))))
    }

    fn root(&mut self, this: H<IntersectionObserver>) -> R<Option<host::ElementOrDocument>> {
        let root = self.crossing(this)?.root;
        let is_document = root == Some(self.document_node())
            || root.is_some_and(|r| self.others.contains_key(&r));
        Ok(root.map(|r| {
            if is_document {
                host::ElementOrDocument::Document(on(r))
            } else {
                host::ElementOrDocument::Element(on(r))
            }
        }))
    }

    fn root_margin(&mut self, this: H<IntersectionObserver>) -> R<String> {
        Ok(self.crossing(this)?.margin.text())
    }

    fn scroll_margin(&mut self, this: H<IntersectionObserver>) -> R<String> {
        Ok(self.crossing(this)?.scroll_margin.text())
    }

    fn thresholds(&mut self, this: H<IntersectionObserver>) -> R<Vec<f64>> {
        Ok(self.crossing(this)?.thresholds.clone())
    }

    fn observe(&mut self, this: H<IntersectionObserver>, target: H<host::Element>) -> R<()> {
        let node = self.node(target)?;
        let c = self.crossing_mut(this)?;
        if !c.targets.iter().any(|t| t.0 == node) {
            c.targets.push((node, None));
            self.watches(this);
        }
        Ok(())
    }

    fn unobserve(&mut self, this: H<IntersectionObserver>, target: H<host::Element>) -> R<()> {
        let node = self.node(target)?;
        let c = self.crossing_mut(this)?;
        c.targets.retain(|t| t.0 != node);
        if c.targets.is_empty() {
            self.watches_no_more(this);
        }
        Ok(())
    }

    fn disconnect(&mut self, this: H<IntersectionObserver>) -> R<()> {
        self.crossing_mut(this)?.targets.clear();
        self.watches_no_more(this);
        Ok(())
    }

    fn take_records(
        &mut self,
        this: H<IntersectionObserver>,
    ) -> R<Vec<H<IntersectionObserverEntry>>> {
        let waiting = std::mem::take(&mut self.crossing_mut(this)?.waiting);
        Ok(waiting.into_iter().map(from_key).collect())
    }
}

impl Page {
    fn rect_of_crossed(
        &mut self,
        this: H<IntersectionObserverEntry>,
        which: usize,
    ) -> R<H<DOMRectReadOnly>> {
        let c = self.crossed(this)?;
        let made = c.made.get(which).copied().flatten();
        let rect = c.rects.get(which).copied().unwrap_or_default();
        let k = rect_object(&mut self.things, made, rect);
        if let Some(Thing::Crossed(c)) = self.things.get_mut(key(this))
            && let Some(slot) = c.made.get_mut(which)
        {
            *slot = Some(k);
        }
        Ok(from_key(k))
    }

    fn extent(
        &mut self,
        this: H<ResizeObserverEntry>,
        of: ResizeObserverBoxOptions,
    ) -> R<Vec<H<ResizeObserverSize>>> {
        let m = self.measured(this)?;
        let ((w, h), at) = (m.size(of), 1 + of as usize);
        let made = m.made.get(at).copied().flatten();
        let k = match made.filter(|k| self.things.get(*k).is_some()) {
            Some(k) => k,
            // Lines go from left to right and one under another: no other way is laid out.
            None => self.things.add(Thing::Extent(w, h)),
        };
        if let Some(Thing::Sized(m)) = self.things.get_mut(key(this))
            && let Some(slot) = m.made.get_mut(at)
        {
            *slot = Some(k);
        }
        Ok(vec![from_key(k)])
    }
}

impl host::IntersectionObserverEntryHost for Page {
    fn time(&mut self, this: H<IntersectionObserverEntry>) -> R<f64> {
        Ok(self.crossed(this)?.time)
    }

    fn root_bounds(&mut self, this: H<IntersectionObserverEntry>) -> R<Option<H<DOMRectReadOnly>>> {
        self.rect_of_crossed(this, 0).map(Some)
    }

    fn bounding_client_rect(
        &mut self,
        this: H<IntersectionObserverEntry>,
    ) -> R<H<DOMRectReadOnly>> {
        self.rect_of_crossed(this, 1)
    }

    fn intersection_rect(&mut self, this: H<IntersectionObserverEntry>) -> R<H<DOMRectReadOnly>> {
        self.rect_of_crossed(this, 2)
    }

    fn is_intersecting(&mut self, this: H<IntersectionObserverEntry>) -> R<bool> {
        Ok(self.crossed(this)?.shows)
    }

    fn intersection_ratio(&mut self, this: H<IntersectionObserverEntry>) -> R<f64> {
        Ok(self.crossed(this)?.ratio)
    }

    fn target(&mut self, this: H<IntersectionObserverEntry>) -> R<H<host::Element>> {
        Ok(on(self.crossed(this)?.target))
    }
}

impl host::ResizeObserverHost for Page {
    fn construct(
        &mut self,
        callback: rt::Callback<host::ResizeObserverCallback>,
    ) -> R<H<ResizeObserver>> {
        Ok(from_key(self.things.add(Thing::Sizing(Box::new(Sizing {
            callback: callback.id,
            targets: Vec::new(),
        })))))
    }

    fn observe(
        &mut self,
        this: H<ResizeObserver>,
        target: H<host::Element>,
        o: host::ResizeObserverOptions,
    ) -> R<()> {
        let node = self.node(target)?;
        let s = self.sizing_mut(this)?;
        if s.targets.iter().any(|w| w.node == node && w.of == o.r#box) {
            return Ok(());
        }
        s.targets.retain(|w| w.node != node);
        s.targets.push(Watched {
            node,
            of: o.r#box,
            last: None,
        });
        self.watches(this);
        Ok(())
    }

    fn unobserve(&mut self, this: H<ResizeObserver>, target: H<host::Element>) -> R<()> {
        let node = self.node(target)?;
        let s = self.sizing_mut(this)?;
        s.targets.retain(|w| w.node != node);
        if s.targets.is_empty() {
            self.watches_no_more(this);
        }
        Ok(())
    }

    fn disconnect(&mut self, this: H<ResizeObserver>) -> R<()> {
        self.sizing_mut(this)?.targets.clear();
        self.watches_no_more(this);
        Ok(())
    }
}

impl host::ResizeObserverEntryHost for Page {
    fn target(&mut self, this: H<ResizeObserverEntry>) -> R<H<host::Element>> {
        let target = self.measured(this)?.target;
        target.map(on).ok_or(rt::HostError::Stale)
    }

    fn content_rect(&mut self, this: H<ResizeObserverEntry>) -> R<H<DOMRectReadOnly>> {
        let m = self.measured(this)?;
        let (made, rect) = (m.made[0], m.content);
        let k = rect_object(&mut self.things, made, rect);
        if let Some(Thing::Sized(m)) = self.things.get_mut(key(this)) {
            m.made[0] = Some(k);
        }
        Ok(from_key(k))
    }

    fn border_box_size(&mut self, this: H<ResizeObserverEntry>) -> R<Vec<H<ResizeObserverSize>>> {
        self.extent(this, ResizeObserverBoxOptions::BorderBox)
    }

    fn content_box_size(&mut self, this: H<ResizeObserverEntry>) -> R<Vec<H<ResizeObserverSize>>> {
        self.extent(this, ResizeObserverBoxOptions::ContentBox)
    }

    fn device_pixel_content_box_size(
        &mut self,
        this: H<ResizeObserverEntry>,
    ) -> R<Vec<H<ResizeObserverSize>>> {
        self.extent(this, ResizeObserverBoxOptions::DevicePixelContentBox)
    }
}

impl host::ResizeObserverSizeHost for Page {
    fn inline_size(&mut self, this: H<ResizeObserverSize>) -> R<f64> {
        match self.things.get(key(this)) {
            Some(Thing::Extent(w, _)) => Ok(*w),
            _ => Err(rt::HostError::Stale),
        }
    }

    fn block_size(&mut self, this: H<ResizeObserverSize>) -> R<f64> {
        match self.things.get(key(this)) {
            Some(Thing::Extent(_, h)) => Ok(*h),
            _ => Err(rt::HostError::Stale),
        }
    }
}
