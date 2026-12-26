//! The scripts of a page: their host, and what they may ask of the page they are in.
//!
//! The page is lent to them ([`Scripts::with`]): it is theirs from the moment a script
//! runs until nothing of theirs is left to run, and then it is the reader's again.
//! Lengths they are told are in the page's own pixels, however large it is shown.

use crate::forms::At;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use px_css::script::Declarations;
use px_css::scripted::{Keyframe, Scripted};
use px_dom::form::{Flaw, Kind, Sent, Submission};
use px_dom::{Node, NodeId};
use px_ipc::page::{FromPage, Head, Need, PageId};
use px_layout::geom::{Au, LogicalSize, px};
use px_script::{
    Answer, Asked, Blank, Boxed, Heartbeat, Held, Holds, Host, HostOptions, Keyboard, Limits,
    Outside, Pace, PageOptions, Pseudo, Sight, Stand, Stride, Wants, Within,
};
use px_websec::csp::RequestKind;
use px_websec::names::{LANGUAGE, USER_AGENT};

use crate::ahead::Ahead;
use crate::kin::{self, Kin};
use crate::live::Live;
use crate::load::{answer_of, data_answer, need_of};
use crate::page::is_inside;
use crate::sheets;

/// How many scripts of a page may go on for too long before no more are run. One that does
/// is often a mistake that has nothing to do with the rest of the page.
const SPARES: u32 = 3;

type Lent = Rc<RefCell<Option<Live>>>;

/// See [`crate::Host::draw_from`].
pub type Entropy = fn(&mut [u8]) -> bool;

/// Says something to the reader for a page and waits for what comes of it. Whoever holds the
/// pages has one, if there is a window that can be asked meanwhile.
pub type Asker = Arc<dyn Fn(PageId, Question) -> Option<String> + Send + Sync>;

/// Says these for a page, then asks for what it needs, and waits until that is here with what
/// is known of it. Whoever holds the pages has one, if there is a window that can be asked
/// meanwhile.
pub type Waiter =
    Arc<dyn Fn(PageId, Vec<FromPage>, Need) -> Option<(Option<Head>, Vec<u8>)> + Send + Sync>;

/// What a page says to the reader.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub wants: Wants,
    pub text: String,
    /// The answer that is there already.
    pub given: String,
}

/// What the process gives every page of it.
#[derive(Clone, Default)]
pub(crate) struct Means {
    /// What random numbers are drawn from; no two pages get the same.
    pub seed: u64,
    /// Milliseconds since 1970, now.
    pub now_ms: i64,
    /// Fills bytes with what nobody can guess. Without it a page that asks for that is told
    /// that there is none.
    pub entropy: Option<Entropy>,
    /// Asks the reader, for this page.
    pub asker: Option<(PageId, Asker)>,
    /// Waits for the network, for this page.
    pub waiter: Option<(PageId, Waiter)>,
    /// Watched by whoever ends a script that does not.
    pub heartbeat: Arc<Heartbeat>,
    /// Shows a page further down than it says it is while it is busy.
    pub ahead: Ahead,
    /// Which pages of the process are in which.
    pub kin: Kin,
}

/// Whose scripts reach the page.
pub(crate) struct Whose {
    pub address: String,
    pub origin: Option<String>,
    /// Nobody on the way could change it, nor what is around it.
    pub safe: bool,
}

/// See the module documentation.
pub(crate) struct Scripts {
    host: Host,
    lent: Lent,
}

/// Where a page is, as its scripts know it.
pub struct Place<'a> {
    pub address: &'a str,
    /// What its addresses are relative to, when not that.
    pub base: Option<&'a String>,
    pub origin: Option<&'a String>,
    pub within: Option<&'a px_ipc::page::Within>,
    pub opened: Option<&'a str>,
    /// Who opened its window, by which number, when the two may do with each other what they
    /// like.
    pub near: Option<(PageId, u32)>,
    pub is_worker: bool,
}

impl Scripts {
    /// A host for the scripts of `live`, which is at `place`. `None` when there is no
    /// document, or no engine to be had: then the page does without.
    pub fn new(
        live: &mut Live,
        place: &Place<'_>,
        charset: &'static str,
        means: &Means,
    ) -> Option<Scripts> {
        let doc = live.doc.as_ref()?;
        let mut options = HostOptions::new(means.seed);
        options.wall_epoch_ms = means.now_ms;
        options.compiles_text = live.res.rules.allows_eval();
        options.heartbeat = Arc::clone(&means.heartbeat);
        options.limits = Limits::of_a_page();
        options.spares = SPARES;
        let mut host = Host::with_options(options).ok()?;
        let lent = Lent::default();
        let whose = Whose {
            address: place.address.to_owned(),
            origin: place.origin.cloned(),
            safe: place
                .within
                .map_or_else(|| place.address.starts_with("https:"), |w| w.safe),
        };
        let opened = host.open(PageOptions {
            arena: Rc::clone(&doc.arena),
            outside: Box::new(Around(Rc::clone(&lent), means.clone(), whose)),
            address: place.address.to_owned(),
            origin: place.origin.cloned(),
            base: place.base.cloned(),
            within: place.within.map(|w| Within {
                name: w.name.as_str().to_owned(),
                depth: w.depth,
                safe: w.safe,
            }),
            opened: place.opened.map(str::to_owned),
            // No page is told where the reader came from but by the network's rules, and
            // those are for servers.
            referrer: String::new(),
            charset,
            quirks: doc.quirks == px_css::engine::QuirksMode::Quirks,
            stores: live.kept.take(),
            is_worker: place.is_worker,
        });
        opened.ok()?;
        if let Some(places) = live.places {
            host.is_at(places);
        }
        if !place.is_worker {
            let of = place.within.and_then(|w| w.of);
            if let Some((around, frame)) = of.and_then(|of| kin::around(&means.kin, of)) {
                host.is_within(around, Some(frame));
            }
            if !live.beside.is_empty() {
                host.are_beside(live.beside.clone());
            }
            if let Some((by, window)) = place.near
                && let Some(by) = kin::scripts_of(&means.kin, by)
            {
                host.is_opened_by(by, Some(window));
            }
            // Whatever was there until now is not needed any more.
            let made = place
                .near
                .and_then(|(by, window)| kin::taken_window(&means.kin, by, window));
            drop(made);
            if let Some(page) = live.page {
                kin::has_scripts(&means.kin, page, host.around());
            }
        }
        Some(Scripts { host, lent })
    }

    /// Lend the page for as long as the scripts of another run.
    pub fn lend(&mut self, live: &mut Live) {
        *self.lent.borrow_mut() = Some(std::mem::take(live));
    }

    pub fn take_back(&mut self, live: &mut Live) {
        if let Some(l) = self.lent.borrow_mut().take() {
            *live = l;
        }
    }

    /// Lend the page to the scripts and have the host do something.
    pub fn with<R>(&mut self, live: &mut Live, f: impl FnOnce(&mut Host) -> R) -> R {
        *self.lent.borrow_mut() = Some(std::mem::take(live));
        let out = f(&mut self.host);
        *live = self.lent.borrow_mut().take().unwrap_or_default();
        out
    }

    /// What can be asked of the host while no script runs.
    pub fn host(&self) -> &Host {
        &self.host
    }

    pub fn host_mut(&mut self) -> &mut Host {
        &mut self.host
    }
}

/// The page, as its scripts reach it.
pub(crate) struct Around(Lent, Means, Whose);

impl Around {
    /// `otherwise` when the page is not lent, which it always is while a script runs.
    pub fn page<R>(&self, otherwise: R, f: impl FnOnce(&mut Live) -> R) -> R {
        match &mut *self.0.borrow_mut() {
            Some(live) => f(live),
            None => otherwise,
        }
    }
}

/// UTF-16 units before byte `at` of `text`, and back.
fn units(text: &str, at: usize) -> usize {
    text.get(..at).unwrap_or(text).encode_utf16().count()
}

fn bytes(text: &str, units: usize) -> usize {
    let mut left = units;
    for (i, c) in text.char_indices() {
        match left.checked_sub(c.len_utf16()) {
            Some(l) if left > 0 => left = l,
            _ => return i,
        }
    }
    text.len()
}

fn number(text: &str) -> f64 {
    text.strip_suffix("px")
        .and_then(|n| n.parse().ok())
        .unwrap_or(0.0)
}

/// The order in which [`Live::used_paddings`] has them.
const SIDES: [&str; 4] = ["left", "right", "top", "bottom"];

/// A length as a script reads it, with no more digits than layout has.
fn short(px: f64) -> String {
    let text = format!("{px:.4}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" { "0" } else { text }.to_owned()
}

/// How many pixels a computed length is that may be so much of `whole`.
fn part_of(value: &str, whole: f64) -> Option<f64> {
    let inner = value
        .strip_prefix("calc(")
        .and_then(|v| v.strip_suffix(')'));
    let mut sum = 0.0;
    let mut sign = 1.0;
    for word in inner.unwrap_or(value).split_whitespace() {
        sum += sign
            * match word {
                "+" | "-" => {
                    sign = if word == "-" { -1.0 } else { 1.0 };
                    continue;
                }
                _ => match word.strip_suffix('%') {
                    Some(n) => n.parse::<f64>().ok()? * whole / 100.0,
                    None => word.strip_suffix("px")?.parse().ok()?,
                },
            };
    }
    Some(sum)
}

impl Live {
    pub(crate) fn zoom(&self) -> f64 {
        f64::from(self.sight().zoom.max(1)) / 100.0
    }

    /// [`Self::property`], or that of what the element has before or after its contents.
    fn property_of(&mut self, node: NodeId, part: Option<Pseudo>, name: &str) -> String {
        use px_css::generated::{AFTER, BEFORE};
        let wanted = match part {
            None => return self.property(node, name),
            Some(Pseudo::Before) => BEFORE,
            Some(Pseudo::After) => AFTER,
        };
        let Some((arena, root, style)) = self.styles() else {
            return String::new();
        };
        let is = |n: &NodeId| {
            let name = arena.get(*n).and_then(px_dom::Node::element_name);
            name.is_some_and(|q| &*q.local == wanted)
        };
        match arena.child_ids(node).find(is) {
            Some(own) => self.property(own, name),
            None => style.computed_of_none(arena, root, node, name),
        }
    }

    /// The value a script gets for a property: computed, or used where CSSOM says so.
    pub(crate) fn property(&mut self, node: NodeId, name: &str) -> String {
        if !matches!(name, "width" | "height") {
            let Some((arena, root, style)) = self.styles() else {
                return String::new();
            };
            let own = style.computed(arena, root, node, name);
            let side = matches!(name, "left" | "top" | "right" | "bottom")
                || name.starts_with("padding-")
                || name.starts_with("margin-");
            let used = match name {
                "transform" | "-webkit-transform" => own != "none",
                "transform-origin" | "-webkit-transform-origin" => true,
                "grid-template-columns" | "grid-template-rows" => !own.starts_with("subgrid"),
                _ => side && (own == "auto" || own.contains('%')),
            };
            if !used {
                return own;
            }
        }
        self.lay_out();
        let Some(laid) = &self.laid else {
            return String::new();
        };
        match name.strip_prefix("-webkit-").unwrap_or(name) {
            "transform" => return laid.kept.transform(node).unwrap_or_default(),
            "transform-origin" => return self.turns_at(node),
            _ => {}
        }
        if name.starts_with("grid-template-")
            && let Some(all) = laid.kept.tracks(node, name == "grid-template-rows")
            && !all.is_empty()
        {
            let one = |a: &Au| format!("{}px", short(crate::boxes::css_px(*a, laid.zoom)));
            return all.iter().map(one).collect::<Vec<_>>().join(" ");
        }
        if let Some(used) = self.used_side(node, name) {
            return format!("{}px", short(used));
        }
        let kept = &laid.kept;
        let value = |n: &str| laid.engine.style.computed(&kept.arena, &kept.root, node, n);
        let own = value(name);
        if !matches!(name, "width" | "height") || own.is_empty() || value("display") == "inline" {
            return own;
        }
        let Some(b) = self.boxed(node) else {
            return own;
        };
        let value = |n: &str| number(&value(n));
        let [_, _, wide, high] = b.border;
        let [left, right, top, bottom] = self.used_paddings(node);
        let (whole, padded, borders) = match name {
            "width" => (
                wide,
                left + right,
                ["border-left-width", "border-right-width"],
            ),
            _ => (
                high,
                top + bottom,
                ["border-top-width", "border-bottom-width"],
            ),
        };
        let content = self.value(node, "box-sizing") != "border-box";
        let around = padded + borders.iter().map(|s| value(s)).sum::<f64>();
        let used = if content {
            (whole - around).max(0.0)
        } else {
            whole
        };
        format!("{}px", short(used))
    }

    /// The point that an element is turned around: pixels from the corner of its box, where
    /// it has one.
    fn turns_at(&self, node: NodeId) -> String {
        let own = self.value(node, "transform-origin");
        let Some(b) = self.boxed(node) else {
            return own;
        };
        let mut words = own.split(' ');
        let (mut all, mut whole) = (Vec::new(), [b.border[2], b.border[3]].into_iter());
        while let Some(word) = words.next() {
            let mut word = word.to_owned();
            // `calc(50% + 3px)`.
            while word.contains('(') && !word.ends_with(')') {
                let Some(more) = words.next() else { break };
                word = format!("{word} {more}");
            }
            let used = whole.next().and_then(|w| part_of(&word, w));
            all.push(used.map_or(word, |px| format!("{}px", short(px))));
        }
        // How far in front it is, only if it is.
        if all.len() == 3 && all.last().is_some_and(|z| z == "0px") {
            all.pop();
        }
        all.join(" ")
    }

    /// How much room there is for what an element holds, if it is laid out.
    pub(crate) fn room_in(&self, node: NodeId) -> Option<(f64, f64)> {
        let [_, _, wide, high] = self.boxed(node)?.client;
        let [left, right, top, bottom] = self.used_paddings(node);
        Some((
            (wide - left - right).max(0.0),
            (high - top - bottom).max(0.0),
        ))
    }

    /// How large a margin or a padding is that is a part of what is around it, and where a
    /// box is that says so in the same way, or not at all.
    fn used_side(&self, node: NodeId, name: &str) -> Option<f64> {
        let pads = name.starts_with("padding-");
        let inner = pads || name.starts_with("margin-");
        if !inner && !matches!(name, "left" | "top" | "right" | "bottom") {
            return None;
        }
        let own = self.value(node, name);
        let auto = own == "auto";
        if !auto && !own.contains('%') {
            return None;
        }
        if pads {
            let at = SIDES.iter().position(|side| name.ends_with(side))?;
            return self.used_paddings(node).get(at).copied();
        }
        if inner && !auto {
            let laid = self.laid.as_ref()?;
            let at = SIDES.iter().position(|side| name.ends_with(side))?;
            if let Some(used) = laid.kept.used_sides(node, true) {
                return used.get(at).map(|v| crate::boxes::css_px(*v, laid.zoom));
            }
        }
        let place = self.value(node, "position");
        let out = matches!(place.as_str(), "absolute" | "fixed");
        if !inner && !out && place != "relative" {
            return None;
        }
        let b = self.boxed(node)?;
        if !inner && !out && auto {
            // It goes the other way by as much as the other side says, or stays.
            let other = match name {
                "left" => "right",
                "right" => "left",
                "top" => "bottom",
                _ => "top",
            };
            let there = self.value(node, other);
            if there == "auto" {
                return Some(0.0);
            }
            let there = part_of(&there, 0.0).filter(|_| !there.contains('%'));
            return there.or_else(|| self.used_side(node, other)).map(|v| -v);
        }
        let up = match place.as_str() {
            "fixed" => self.fixed_in(node),
            _ => self.holder(node, &b, out),
        };
        let around = match up {
            Some(up) => self.boxed(up)?,
            None if place == "fixed" => self.window_box(),
            None => return None,
        };
        // The box that it is in: the padding box of one that holds it, or the content box.
        let [left, right, top, bottom] = if out {
            [0.0; 4]
        } else {
            up.map_or([0.0; 4], |up| self.used_paddings(up))
        };
        let x = around.border[0] + around.client[0] + left;
        let y = around.border[1] + around.client[1] + top;
        let wide = around.client[2] - left - right;
        let high = around.client[3] - top - bottom;
        if inner && !auto {
            return part_of(&own, wide);
        }
        if !inner && !auto {
            let along = matches!(name, "left" | "right");
            return part_of(&own, if along { wide } else { high });
        }
        let margin = |side: &str| part_of(&self.value(node, side), wide).unwrap_or(0.0);
        let [left, top, w, h] = b.border;
        let laid = self.laid.as_ref()?;
        let moved = laid.kept.moved_in(node, up);
        let (left, top) = (
            left - crate::boxes::css_px(moved.0, laid.zoom),
            top - crate::boxes::css_px(moved.1, laid.zoom),
        );
        Some(match name {
            // One that is as large as the room that is left.
            "margin-left" => left - x,
            "margin-right" => x + wide - left - w,
            "left" => left - x - margin("margin-left"),
            "right" => x + wide - left - w - margin("margin-right"),
            "top" => top - y - margin("margin-top"),
            "bottom" => y + high - top - h - margin("margin-bottom"),
            _ => 0.0,
        })
    }

    /// What is seen of the page, as a box.
    fn window_box(&self) -> Boxed {
        let part = 100.0 / f64::from(self.laid.as_ref().map_or(100, |l| l.zoom).max(1));
        let (w, h) = self.sight_size();
        let size = [0.0, 0.0, f64::from(w) * part, f64::from(h) * part];
        Boxed {
            border: size,
            client: size,
            ..Boxed::default()
        }
    }

    fn value(&self, node: NodeId, name: &str) -> String {
        self.laid.as_ref().map_or(String::new(), |l| {
            let kept = &l.kept;
            l.engine.style.computed(&kept.arena, &kept.root, node, name)
        })
    }

    /// The element that a `position: fixed` stays in, where it is not the window.
    fn fixed_in(&self, node: NodeId) -> Option<NodeId> {
        let kept = &self.laid.as_ref()?.kept;
        let mut up = kept.arena.ancestors(node);
        up.find(|n| px_css::paint::is_held_in(&kept.root, *n))
    }

    /// The element whose box a box is in, as far as its sizes go. An area of a grid is not
    /// known here, and its container stands in.
    fn holder(&self, node: NodeId, own: &Boxed, out: bool) -> Option<NodeId> {
        if out {
            return own.offset_parent;
        }
        let arena = &self.laid.as_ref()?.kept.arena;
        let mut next = arena.get(node)?.parent();
        while let Some(up) = next {
            if !matches!(self.value(up, "display").as_str(), "inline" | "contents") {
                break;
            }
            next = arena.get(up)?.parent();
        }
        next
    }

    /// The paddings of an element as they came out, in the order of [`SIDES`]. A part is one
    /// of the width of what is around it, which may have such paddings itself.
    fn used_paddings(&self, node: NodeId) -> [f64; 4] {
        let laid = self.laid.as_ref();
        if let Some((l, used)) = laid.and_then(|l| Some((l, l.kept.used_sides(node, false)?))) {
            return used.map(|v| crate::boxes::css_px(v, l.zoom));
        }
        let own = SIDES.map(|side| self.value(node, &format!("padding-{side}")));
        // Of an inline box they are shares of what the box is in that holds its line.
        let shares = own.iter().any(|v| v.contains('%'));
        let around = || {
            let up = self.holder(node, &self.boxed(node)?, false)?;
            Some(self.room_in(up)?.0)
        };
        let wide = shares.then(around).flatten().unwrap_or(0.0);
        own.map(|v| part_of(&v, wide).unwrap_or(0.0))
    }

    /// Where a box is, laid out as it is now.
    pub(crate) fn boxed(&self, node: NodeId) -> Option<Boxed> {
        let laid = self.laid.as_ref()?;
        let (w, h) = self.sight_size();
        let view = LogicalSize::new(px(w), px(h));
        laid.kept.boxed(
            &laid.engine.style,
            || laid.scene(),
            node,
            &self.scroll,
            view,
            laid.zoom,
        )
    }

    fn rects(&self, node: NodeId) -> Option<Vec<[f64; 4]>> {
        let laid = self.laid.as_ref()?;
        let (w, h) = self.sight_size();
        let view = LogicalSize::new(px(w), px(h));
        let scene = || laid.scene();
        let all = laid.kept.rects(scene, node, &self.scroll, view, laid.zoom);
        Some(all)
    }

    /// From where to where an element is, down from the top of what is seen of the page.
    /// One that takes up no room itself, as a picture that is not there yet, is where what
    /// is before it ends, or where what is around it begins. `None` for what is not shown.
    pub(crate) fn stands_at(&self, node: NodeId) -> Option<(f64, f64)> {
        let laid = self.laid.as_ref()?;
        let kept = &laid.kept;
        let link = |n: NodeId, up: bool| {
            let n = kept.arena.get(n)?;
            if up { n.parent() } else { n.prev_sibling() }
        };
        let place = |n: NodeId| {
            let [_, y, _, high] = self.boxed(n)?.placed;
            Some((y, y + high))
        };
        for (i, n) in std::iter::successors(Some(node), |n| link(*n, true)).enumerate() {
            if let Some((top, bottom)) = place(n) {
                return Some((top, if i == 0 { bottom } else { top }));
            }
            let style = &laid.engine.style;
            if style.computed(&kept.arena, &kept.root, n, "display") == "none" {
                return None;
            }
            let mut before = std::iter::successors(link(n, false), |n| link(*n, false));
            if let Some((_, end)) = before.find_map(place) {
                return Some((end, end));
            }
        }
        None
    }

    fn held(&mut self, node: NodeId, what: Holds) -> Option<Held> {
        let filling = self.controls()?;
        let c = filling.forms().get(node)?;
        match what {
            Holds::Text => Some(Held::Text(c.value.clone())),
            Holds::On => {
                let ticks = matches!(c.kind, Kind::Checkbox | Kind::Radio);
                ticks.then_some(Held::On(c.checked))
            }
            Holds::Chosen => {
                let all = c.choices.iter().enumerate();
                let on = all.filter(|(_, o)| o.selected).map(|(i, _)| i);
                Some(Held::Chosen(on.collect()))
            }
            Holds::Selected => {
                let (from, to) = filling.chosen_text(node)?;
                Some(Held::Selected(units(&c.value, from), units(&c.value, to)))
            }
            Holds::Wrong => Some(Held::Wrong(c.wrong.clone())),
            Holds::Files => Some(Held::Files(c.files.clone())),
        }
    }

    fn hold(&mut self, node: NodeId, held: &Held) {
        let Some(filling) = self.controls() else {
            return;
        };
        if let Held::Selected(from, to) = held {
            let text = filling.forms().get(node).map(|c| c.value.clone());
            if let Some(t) = text {
                filling.choose_text(node, bytes(&t, *from), bytes(&t, *to));
                self.dirty = true;
            }
            return;
        }
        filling.hold(node, |forms| match held {
            Held::On(true) => forms.switch_on(node),
            Held::On(false) => {
                if let Some(c) = forms.get_mut(node) {
                    c.checked = false;
                }
            }
            Held::Text(t) => {
                if let Some(c) = forms.get_mut(node) {
                    let touched = c.touched;
                    c.set_text(t);
                    c.touched = touched;
                }
            }
            Held::Chosen(which) => {
                if let Some(c) = forms.get_mut(node) {
                    for (i, o) in c.choices.iter_mut().enumerate() {
                        o.selected = which.contains(&i);
                    }
                }
            }
            Held::Wrong(text) => {
                if let Some(c) = forms.get_mut(node) {
                    c.wrong.clone_from(text);
                }
            }
            Held::Files(files) => {
                if let Some(c) = forms.get_mut(node) {
                    c.take_files(files.clone());
                }
            }
            Held::Selected(..) => {}
        });
        self.restyle();
    }

    fn can_focus(&mut self, node: NodeId) -> bool {
        let marked = self.doc.as_ref().is_some_and(|d| {
            let arena = d.arena.borrow();
            let asks = arena.attribute(node, "tabindex").is_some();
            (asks || px_dom::is_editing_host(&arena, node)) && {
                let disabled = arena.attribute(node, "disabled").is_some();
                let mut around = std::iter::once(node).chain(arena.on_the_way(node));
                let is_inert = |n: NodeId| arena.attribute(n, "inert").is_some();
                !disabled && !around.any(is_inert)
            }
        });
        marked || self.controls().is_some_and(|f| f.takes_focus(node))
    }
}

/// Declarations as text: the text they were read from, where nothing about them has changed.
fn said(all: &Declarations, text: &str) -> String {
    if all.have_changed() {
        all.text()
    } else {
        text.to_owned()
    }
}

impl Outside for Around {
    fn select(&mut self, root: NodeId, selector: &str, first: bool) -> Option<Vec<NodeId>> {
        self.page(None, |p| {
            let most = if first { 1 } else { usize::MAX };
            p.select(selector, |s, arena, states, quirks| {
                s.all(arena, root, selector, most, states, quirks)
            })?
        })
    }

    fn beyond(
        &mut self,
        within: Option<NodeId>,
        (node, offset): (NodeId, usize),
        by: Stride,
        back: bool,
    ) -> Option<(NodeId, usize)> {
        self.page(None, |p| {
            p.lay_out();
            let top = p.root();
            let laid = p.laid.as_ref()?;
            let within = within.or(top)?;
            let all = laid.text_of(within)?;
            let from = laid.text_place(node, offset)?;
            let to = crate::write::stride(laid.text(), &all, from, by, back)?;
            laid.document_place(to, within)
        })
    }

    fn matches(&mut self, node: NodeId, selector: &str) -> Option<bool> {
        self.page(None, |p| {
            p.select(selector, |s, arena, states, quirks| {
                s.matches(arena, node, selector, states, quirks)
            })?
        })
    }

    fn changed(&mut self) {
        self.page((), Live::changed);
    }

    fn style(&mut self, text: &str) -> Vec<(String, String, bool)> {
        let all = Declarations::parse(text);
        let names = all.names().into_iter();
        names
            .map(|n| {
                let (value, important) = all.get(&n);
                (n, value, important)
            })
            .collect()
    }

    fn style_tidy(&mut self, text: &str) -> String {
        Declarations::parse(text).text()
    }

    fn descriptors(&mut self, text: &str) -> Vec<(String, String, bool)> {
        let all = px_css::rules::descriptors(text).into_iter();
        all.map(|(name, value)| (name, value, false)).collect()
    }

    fn rules(&mut self, css: &str, base: &str) -> Vec<px_dom::rule::Rule> {
        px_css::rules::rules_of(css, base)
    }

    fn media_queries(&mut self, text: &str) -> Vec<String> {
        px_css::rules::media_of(text)
    }

    fn sheet(&mut self, node: NodeId) -> Option<px_script::SheetText> {
        self.page(None, |p| {
            let arena = p.doc.as_ref()?.arena.borrow();
            sheets::sheet_of(&p.res, &arena, node)
        })
    }

    fn sheets_in(&mut self, root: NodeId) -> Vec<NodeId> {
        self.page(Vec::new(), |p| {
            let doc = p.doc.as_ref().map(|d| d.arena.borrow());
            doc.map_or_else(Vec::new, |d| sheets::sheets_in(&p.res, &d, root))
        })
    }

    fn edit_sheet(&mut self, of: px_script::SheetOf, edit: px_script::Edit) {
        self.page((), |p| {
            if let Some(doc) = &mut p.doc {
                doc.sheets.edit(&p.res, &doc.arena.borrow(), of, edit);
                p.restyle();
            }
        });
    }

    fn adopt(&mut self, root: NodeId, sheets: Vec<u32>) {
        self.page((), |p| {
            if let Some(doc) = &mut p.doc {
                doc.sheets.adopt(root, sheets);
                p.restyle();
            }
        });
    }

    fn style_value(&mut self, text: &str, property: &str) -> (String, bool) {
        Declarations::parse(text).get(property)
    }

    fn style_with(
        &mut self,
        text: &str,
        property: &str,
        value: &str,
        important: bool,
    ) -> Option<String> {
        let mut all = Declarations::parse(text);
        let has = all.set(property, value, important);
        has.then(|| said(&all, text))
    }

    fn style_without(&mut self, text: &str, property: &str) -> String {
        let mut all = Declarations::parse(text);
        all.remove(property);
        said(&all, text)
    }

    fn properties(&mut self) -> Vec<String> {
        px_css::script::properties()
    }

    fn own_properties(&mut self, node: NodeId) -> Vec<String> {
        self.page(Vec::new(), |p| {
            let own = |(arena, root, style): (_, _, &px_css::engine::StyleEngine)| {
                style.own_properties(arena, root, node)
            };
            p.styles().map(own).unwrap_or_default()
        })
    }

    fn computed(&mut self, node: NodeId, part: Option<Pseudo>, property: &str) -> String {
        self.page(String::new(), |p| p.property_of(node, part, property))
    }

    fn is_displayed(&mut self, node: NodeId) -> bool {
        self.page(false, |p| {
            let now = p.styles();
            now.is_some_and(|(arena, root, style)| style.is_displayed(arena, root, node))
        })
    }

    fn boxed(&mut self, node: NodeId) -> Option<Boxed> {
        self.page(None, |p| {
            p.lay_out();
            p.boxed(node)
        })
    }

    fn rects(&mut self, node: NodeId) -> Vec<[f64; 4]> {
        self.page(Vec::new(), |p| {
            p.lay_out();
            Live::rects(p, node).unwrap_or_default()
        })
    }

    fn overflow(&mut self, node: NodeId) -> Option<[(f64, f64); 2]> {
        self.page(None, |p| {
            p.lay_out();
            let (zoom, view) = (p.zoom(), p.sight_size());
            let laid = p.laid.as_ref()?;
            let at = At {
                laid,
                scroll: &p.scroll,
                view,
            };
            let own = |v: px_layout::geom::Au| f64::from(v.to_f32_px()) / zoom;
            let all = p.filling.as_ref()?.beyond(node, at)?;
            Some(all.map(|(x, y)| (own(x), own(y))))
        })
    }

    fn cut_by(&mut self, node: NodeId) -> Vec<(NodeId, (bool, bool))> {
        self.page(Vec::new(), |p| {
            p.lay_out();
            let kept = p.laid.as_ref().map(|l| &l.kept);
            kept.map(|k| k.cut_by(node)).unwrap_or_default()
        })
    }

    fn at_point(&mut self, x: f64, y: f64) -> Option<NodeId> {
        self.page(None, |p| {
            let dot = p.dot(x, y)?;
            let node = p.node_at(dot)?;
            p.element_at(node)
        })
    }

    fn all_at_point(&mut self, x: f64, y: f64) -> Vec<NodeId> {
        self.page(Vec::new(), |p| {
            let all = p.dot(x, y).map(|dot| p.nodes_at(dot)).unwrap_or_default();
            all.into_iter().filter_map(|n| p.element_at(n)).collect()
        })
    }

    fn parts(&mut self, text: &str, of: px_script::Parts) -> Vec<(usize, bool)> {
        use px_text::parts::{Parts, ends};
        ends(
            text,
            match of {
                px_script::Parts::Characters => Parts::Characters,
                px_script::Parts::Words => Parts::Words,
                px_script::Parts::Sentences => Parts::Sentences,
            },
        )
    }

    fn text_rects(&mut self, node: NodeId, from: usize, to: usize) -> Vec<[f64; 4]> {
        self.page(Vec::new(), |p| {
            p.lay_out();
            let zoom = p.zoom();
            let view = p.sight_size();
            let Some(laid) = p.laid.as_ref() else {
                return Vec::new();
            };
            let places = [from, to].map(|at| laid.text_place(node, at));
            let [Some(a), Some(b)] = places else {
                return Vec::new();
            };
            if from < to && a >= b {
                return Vec::new();
            }
            let own = |v: px_layout::geom::Au| f64::from(v.to_f32_px()) / zoom;
            let all = laid.text_boxes(&(a..b), &p.scroll, view).into_iter();
            all.map(|r| [r.x, r.y, r.width, r.height].map(own))
                .collect()
        })
    }

    fn text_at_point(&mut self, x: f64, y: f64) -> Option<(NodeId, usize)> {
        self.page(None, |p| {
            p.lay_out();
            let zoom = p.zoom();
            let view = p.sight_size();
            let point = ((x * zoom) as i32, (y * zoom) as i32);
            let within = p.root()?;
            let laid = p.laid.as_ref()?;
            let at = laid.text_at(point, &p.scroll, view)?;
            laid.document_place(at, within)
        })
    }

    fn sight(&mut self) -> Sight {
        self.page(Sight::default(), |p| {
            let zoom = p.zoom();
            let own = |n: i32| (f64::from(n) / zoom).round();
            let (w, h) = p.sight_size();
            Sight {
                width: own(w),
                height: own(h),
                scrolled: (own(p.scroll.document.0), own(p.scroll.document.1)),
            }
        })
    }

    fn goes_to(&mut self, fragment: &str) {
        self.page((), |p| p.goes_to(fragment));
    }

    fn scrolled(&mut self) -> (f64, f64) {
        // At its beginning it stays there.
        self.page((), |p| {
            if p.scroll.document != (0, 0) || p.seek.is_some() {
                p.lay_out();
            }
        });
        self.sight().scrolled
    }

    fn scroll(&mut self, node: Option<NodeId>, x: f64, y: f64, pace: Pace) {
        self.page((), |p| {
            p.lay_out();
            let zoom = p.zoom();
            let to = |v: f64| (v * zoom).round() as i32;
            let view = p.sight_size();
            if let (Some(node), Some(laid), Some(f)) = (node, p.laid.as_ref(), &mut p.filling) {
                let at = At {
                    laid,
                    scroll: &p.scroll,
                    view,
                };
                if f.scroll_inside(node, (px(to(x)), px(to(y))), at) {
                    p.dirty = true;
                    return;
                }
            }
            p.scroll_at(pace, Some(node), |laid, at, view| {
                if let Some(space) = laid.space_of(node) {
                    let to = laid.snapped(space, (to(x), to(y)), view, None);
                    laid.put(space, to, at);
                }
            });
        });
    }

    fn scroll_to_show(&mut self, node: NodeId, how: [Stand; 2], pace: Pace) {
        self.page((), |p| {
            p.lay_out();
            p.scroll_at(pace, None, |laid, at, view| {
                laid.reveal_box(node, how, at, view);
            });
        });
    }

    fn media(&mut self, query: &str) -> bool {
        self.page(false, |p| {
            if p.laid.is_none() {
                p.lay_out();
            }
            let laid = p.laid.as_ref();
            laid.is_some_and(|l| l.engine.style.matches_media(query))
        })
    }

    fn picture(&mut self, node: NodeId) -> Option<(u32, u32)> {
        self.page(None, |p| {
            let arena = p.doc.as_ref()?.arena.borrow();
            let keys = p.res.pictures_of(&arena, node, p.window());
            let here = keys.iter().find_map(|k| p.res.images.get(k));
            let lost = |k: &String| p.res.lost_pictures.contains(k);
            here.map(|i| i.natural)
                .or_else(|| keys.first().is_some_and(lost).then_some((0, 0)))
        })
    }

    fn picture_address(&mut self, node: NodeId) -> Option<String> {
        self.page(None, |p| p.picture_address(node))
    }

    fn held(&mut self, node: NodeId, what: Holds) -> Option<Held> {
        self.page(None, |p| p.held(node, what))
    }

    fn hold(&mut self, node: NodeId, held: Held) {
        self.page((), |p| p.hold(node, &held));
    }

    fn flaws(&mut self, node: NodeId, anyway: bool) -> Option<(Vec<Flaw>, String)> {
        self.page(None, |p| {
            let forms = p.controls()?.forms();
            if anyway {
                forms.flaws_anyway(node)
            } else {
                forms.flaws(node)
            }
        })
    }

    fn unready(&mut self, form: NodeId, by: Option<NodeId>) -> Vec<NodeId> {
        self.page(Vec::new(), |p| {
            let forms = p.controls().map(|f| f.forms().unready(form, by));
            forms.unwrap_or_default()
        })
    }

    fn complain(&mut self, node: NodeId) {
        self.page((), |p| {
            if let Some(f) = p.controls() {
                f.complain(node);
            }
            p.restyle();
        });
    }

    fn play(&mut self, all: Vec<px_script::Animated>) {
        let frame = |f: &px_script::Keyframe| Keyframe {
            offset: f.offset,
            easing: f.easing.clone(),
            style: f.style.clone(),
            adds: f.adds,
        };
        let all = all.into_iter().map(|a| Scripted {
            node: a.node,
            frames: Arc::new(a.frames.iter().map(frame).collect()),
            easing: a.easing,
            at: a.at,
        });
        let all: Vec<Scripted> = all.collect();
        self.page((), |p| {
            if p.played != all {
                p.played = all;
                p.restyle();
            }
        });
    }

    fn supports(&mut self, condition: &str) -> bool {
        px_css::script::supports(condition)
    }

    fn reset(&mut self, form: NodeId) {
        self.page((), |p| {
            if let Some(f) = p.controls() {
                f.reset(form);
            }
            p.restyle();
        });
    }

    fn focused(&mut self) -> Option<NodeId> {
        self.page(None, |p| Some(p.controls()?.focus()?.node))
    }

    fn focus(&mut self, node: Option<NodeId>, how: Keyboard) -> bool {
        self.page(false, |p| {
            if node.is_some_and(|n| !p.can_focus(n)) {
                return false;
            }
            let Some(f) = p.controls() else { return false };
            if !f.give_focus(node, how.shown) {
                return false;
            }
            p.told_focus = node;
            p.restyle();
            if let Some(node) = node.filter(|_| !how.still) {
                p.lay_out();
                p.scroll_with(|laid, at, view| {
                    laid.reveal_box(node, [Stand::Nearest; 2], at, view);
                });
            }
            true
        })
    }

    fn entries(&mut self, form: NodeId, by: Option<NodeId>) -> Vec<(String, Sent)> {
        self.page(Vec::new(), |p| match p.controls() {
            Some(filling) => filling.forms().sent(form, by, (0, 0)),
            None => Vec::new(),
        })
    }

    fn sent_by(&mut self, button: NodeId) -> Option<NodeId> {
        self.page(None, |p| {
            let control = p.controls()?.forms().get(button)?;
            control
                .form
                .filter(|_| !control.disabled && control.kind.submits())
        })
    }

    fn submission(
        &mut self,
        form: NodeId,
        by: Option<NodeId>,
        sent: Vec<(String, Sent)>,
    ) -> Option<Submission> {
        self.page(None, |p| {
            let forms = p.controls()?.forms();
            forms.submission_with(form, by, (0, 0), |_| sent)
        })
    }

    fn made(&mut self, address: String, what: Option<(String, Arc<[u8]>)>) {
        self.page((), |p| {
            if let Some(what) = what {
                p.res.made.insert(address, what);
            } else if let Some(was) = p.res.made.remove(&address) {
                p.res.gone.insert(address, was);
            }
        });
    }

    fn random(&mut self, bytes: &mut [u8]) -> bool {
        self.1.entropy.is_some_and(|fill| fill(bytes))
    }

    fn leaves(&mut self, top: NodeId) -> Vec<NodeId> {
        let kin = &self.1.kin;
        self.page(Vec::new(), |p| {
            let out = p.leaves(top);
            if let Some(page) = p.page.filter(|_| !out.is_empty()) {
                kin::has_left(kin, page, &out);
            }
            out
        })
    }

    fn fills(&mut self, frame: NodeId) {
        self.page((), |p| p.told_again(frame));
    }

    fn is_at_once(&mut self, frame: NodeId) -> bool {
        self.page(false, |p| p.is_at_once(frame))
    }

    fn blank(&mut self, frame: NodeId, around: Vec<Option<u32>>, early: bool) -> Option<Blank> {
        let of = (frame, early);
        self.page(None, |p| kin::blank(p, &self.2, &self.1, of, around))
    }

    fn scripts_of(&mut self, page: u64) -> Option<u32> {
        kin::scripts_of(&self.1.kin, PageId(page))
    }

    fn blank_window(&mut self, number: u32, name: &str, by: (u32, bool)) -> Option<u32> {
        let of = (number, name);
        self.page(None, |p| kin::blank_window(p, &self.2, &self.1, of, by))
    }

    fn reads_as(&mut self, quirks: bool) {
        self.page((), |p| {
            if let Some(doc) = &mut p.doc {
                doc.quirks = if quirks {
                    px_css::engine::QuirksMode::Quirks
                } else {
                    px_css::engine::QuirksMode::NoQuirks
                };
            }
        });
    }

    fn keep_sight(&mut self) {
        self.page((), Live::keep_sight);
    }

    fn ask_reader(&mut self, wants: Wants, text: &str, given: &str) -> Option<String> {
        let (page, ask) = self.1.asker.as_ref()?;
        if !self.page(false, |p| p.res.rules.asks_the_reader()) {
            return None;
        }
        let line = |t: &str| t.replace("\r\n", "\n").replace('\r', "\n");
        let question = Question {
            wants,
            text: line(text),
            given: line(given),
        };
        let _waits = self.1.heartbeat.rest();
        ask(*page, question)
    }

    fn fetch_now(&mut self, asked: Asked) -> Option<Answer> {
        if is_inside(&asked.address) {
            return self.page(None, |p| data_answer(&p.res, asked.address));
        }
        let (page, wait) = self.1.waiter.as_ref()?;
        let from = self.2.address.as_str();
        let (before, need) = self.page(None, |p| {
            let rules = &p.res.rules;
            if !rules.may_ask(&asked.address, RequestKind::Fetch, from, None, false) {
                return None;
            }
            let mut out = Vec::new();
            p.tell_cookies(*page, &mut out);
            let (pieces, need) = need_of(*page, asked)?;
            out.extend(pieces);
            Some((out, Need::Fetch(Box::new(need))))
        })?;
        let _waits = self.1.heartbeat.rest();
        let (head, body) = wait(*page, before, need)?;
        Some(answer_of(head?, body))
    }

    fn worker_at(&mut self, address: &str) -> Option<String> {
        self.page(None, |p| {
            let most = crate::load::MAX_SCRIPT_BYTES;
            let found = p.res.inside(address, RequestKind::Worker, most)?;
            Some(crate::decode::decode_html(
                &found.body,
                Some("text/plain; charset=utf-8"),
            ))
        })
    }

    fn cookies(&mut self) -> String {
        // What a script reads that has just set one: scripts look for how far up a domain
        // they may set them by whether they are there.
        if let Some((page, wait)) = &self.1.waiter
            && let Some(before) = self.page(None, |p| {
                std::mem::take(&mut p.unsure).then(|| {
                    let mut out = Vec::new();
                    p.tell_cookies(*page, &mut out);
                    out
                })
            })
        {
            let _waits = self.1.heartbeat.rest();
            let all = wait(*page, before, Need::Cookies);
            if let Some(all) = all.and_then(|(_, all)| String::from_utf8(all).ok()) {
                self.page((), |p| p.cookies = all);
            }
        }
        self.page(String::new(), |p| p.cookies.clone())
    }

    fn set_cookie(&mut self, cookie: &str) {
        self.page((), |p| p.set_cookie(cookie));
    }

    fn names(&mut self) -> (String, String) {
        (USER_AGENT.to_owned(), LANGUAGE.to_owned())
    }

    fn allows_script(&mut self, node: NodeId, text: &str) -> bool {
        self.page(false, |p| {
            let Some(doc) = &p.doc else { return false };
            let arena = doc.arena.borrow();
            let nonce = arena.get(node).and_then(|n: &Node| n.attribute("nonce"));
            p.res.rules.allows_script(text, nonce)
        })
    }

    fn allows_handler(&mut self, text: &str) -> bool {
        self.page(false, |p| p.res.rules.allows_handler(text))
    }
}

impl Live {
    /// Set a cookie as a script does. Whoever keeps them decides whether it is one, and
    /// says what there is then ([`px_ipc::page::ToPage::Cookies`]). A script that reads
    /// them before that has it asked, or where that cannot be reads back what it wrote.
    fn set_cookie(&mut self, cookie: &str) {
        self.unsure = true;
        self.set.push(cookie.to_owned());
        let mut parts = cookie.split(';');
        let (name, value) = match parts.next().unwrap_or_default().split_once('=') {
            Some((n, v)) => (n.trim(), v.trim()),
            None => return,
        };
        let gone = parts.any(|p| {
            let (n, v) = p.split_once('=').unwrap_or((p, ""));
            n.trim().eq_ignore_ascii_case("max-age")
                && v.trim().parse::<i64>().is_ok_and(|n| n <= 0)
                || n.trim().eq_ignore_ascii_case("expires") && v.contains("1970")
        });
        let is = |c: &&str| c.split('=').next() != Some(name);
        let mut all: Vec<String> = self
            .cookies
            .split("; ")
            .filter(|c| !c.is_empty())
            .filter(is)
            .map(str::to_owned)
            .collect();
        if !gone {
            all.push(format!("{name}={value}"));
        }
        self.cookies = all.join("; ");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_in_text_are_counted_as_script_counts_them() {
        let t = "a\u{e9}\u{1f600}b";
        assert_eq!((units(t, 0), units(t, 3), units(t, 7)), (0, 2, 4));
        assert_eq!((bytes(t, 0), bytes(t, 2), bytes(t, 4)), (0, 3, 7));
        assert_eq!(bytes(t, 99), t.len());
        // Not in the middle of a character.
        assert_eq!(bytes(t, 3), 3);
    }

    #[test]
    fn a_script_reads_back_the_cookie_it_set() {
        let mut p = Live::default();
        p.set_cookie("a=1; path=/");
        p.set_cookie("b = 2 ; Secure");
        assert_eq!(p.cookies, "a=1; b=2");
        p.set_cookie("a=3");
        assert_eq!(p.cookies, "b=2; a=3");
        p.set_cookie("b=; expires=Thu, 01 Jan 1970 00:00:00 GMT");
        assert_eq!(p.cookies, "a=3");
        assert_eq!(p.set.len(), 4);
    }
}
