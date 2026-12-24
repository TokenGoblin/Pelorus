//! The scripts of a page: their host, and what they may ask of the page they are in.
//!
//! The page is lent to them ([`Scripts::with`]): it is theirs from the moment a script
//! runs until nothing of theirs is left to run, and then it is the reader's again.
//! Lengths they are told are in the page's own pixels, however large it is shown.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use px_css::script::Declarations;
use px_css::scripted::{Keyframe, Scripted};
use px_dom::form::{Flaw, Kind, Sent};
use px_dom::{Node, NodeId};
use px_ipc::page::PageId;
use px_layout::geom::{LogicalSize, px};
use px_script::{
    Boxed, Heartbeat, Held, Holds, Host, HostOptions, Limits, Outside, Pace, PageOptions, Sight,
    Stand, Stride, Wants, Within,
};
use px_websec::csp::RequestKind;
use px_websec::names::{LANGUAGE, USER_AGENT};

use crate::ahead::Ahead;
use crate::live::Live;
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
    /// Watched by whoever ends a script that does not.
    pub heartbeat: Arc<Heartbeat>,
    /// Shows a page further down than it says it is while it is busy.
    pub ahead: Ahead,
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
        let opened = host.open(PageOptions {
            arena: Rc::clone(&doc.arena),
            outside: Box::new(Around(Rc::clone(&lent), means.clone())),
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
        Some(Scripts { host, lent })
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
pub(crate) struct Around(Lent, Means);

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

impl Live {
    pub(crate) fn zoom(&self) -> f64 {
        f64::from(self.sight().zoom.max(1)) / 100.0
    }

    /// The value a script gets for a property: computed, or used where CSSOM says so.
    pub(crate) fn property(&mut self, node: NodeId, name: &str) -> String {
        self.lay_out();
        let Some(laid) = &self.laid else {
            return String::new();
        };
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
        let (whole, sides) = match name {
            "width" => (
                wide,
                [
                    "padding-left",
                    "padding-right",
                    "border-left-width",
                    "border-right-width",
                ],
            ),
            _ => (
                high,
                [
                    "padding-top",
                    "padding-bottom",
                    "border-top-width",
                    "border-bottom-width",
                ],
            ),
        };
        let content = laid
            .engine
            .style
            .computed(&kept.arena, &kept.root, node, "box-sizing")
            != "border-box";
        let around: f64 = sides.iter().map(|s| value(s)).sum();
        let used = if content {
            (whole - around).max(0.0)
        } else {
            whole
        };
        // No more digits than layout has.
        let used = format!("{used:.4}");
        let used = used.trim_end_matches('0').trim_end_matches('.');
        format!("{used}px")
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

impl Outside for Around {
    fn select(&mut self, root: NodeId, selector: &str, first: bool) -> Option<Vec<NodeId>> {
        self.page(None, |p| {
            let most = if first { 1 } else { usize::MAX };
            p.select(|s, arena, states, quirks| s.all(arena, root, selector, most, states, quirks))?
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
            p.select(|s, arena, states, quirks| s.matches(arena, node, selector, states, quirks))?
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
        all.set(property, value, important).then(|| all.text())
    }

    fn style_without(&mut self, text: &str, property: &str) -> String {
        let mut all = Declarations::parse(text);
        all.remove(property);
        all.text()
    }

    fn properties(&mut self) -> Vec<String> {
        px_css::script::properties()
    }

    fn computed(&mut self, node: NodeId, property: &str) -> String {
        self.page(String::new(), |p| p.property(node, property))
    }

    fn boxed(&mut self, node: NodeId) -> Option<Boxed> {
        self.page(None, |p| {
            p.lay_out();
            p.boxed(node)
        })
    }

    fn cut_by(&mut self, node: NodeId) -> Vec<NodeId> {
        self.page(Vec::new(), |p| {
            p.lay_out();
            let kept = p.laid.as_ref().map(|l| &l.kept);
            kept.map(|k| k.cut_by(node)).unwrap_or_default()
        })
    }

    fn at_point(&mut self, x: f64, y: f64) -> Option<NodeId> {
        self.page(None, |p| {
            p.lay_out();
            let zoom = p.zoom();
            let (w, h) = p.sight_size();
            let within = |n: f64, size: i32| n >= 0.0 && n * zoom < f64::from(size);
            if !within(x, w) || !within(y, h) {
                return None;
            }
            let node = p.node_at(((x * zoom) as i32, (y * zoom) as i32))?;
            p.element_at(node)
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

    fn scroll(&mut self, node: Option<NodeId>, x: f64, y: f64, pace: Pace) {
        self.page((), |p| {
            p.lay_out();
            let zoom = p.zoom();
            let to = |v: f64| (v * zoom).round() as i32;
            p.scroll_at(pace, Some(node), |laid, at, view| {
                if let Some(space) = laid.space_of(node) {
                    let to = laid.snapped(space, (to(x), to(y)), view);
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
            let all = crate::images::candidates(&arena, node, p.window()).into_iter();
            let keys: Vec<String> = all.filter_map(|raw| p.res.key(&raw)).collect();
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

    fn flaws(&mut self, node: NodeId) -> Option<(Vec<Flaw>, String)> {
        self.page(None, |p| p.controls()?.forms().flaws(node))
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

    fn focus(&mut self, node: Option<NodeId>) -> bool {
        self.page(false, |p| {
            if node.is_some_and(|n| !p.can_focus(n)) {
                return false;
            }
            let Some(f) = p.controls() else { return false };
            if !f.give_focus(node) {
                return false;
            }
            p.told_focus = node;
            p.restyle();
            if let Some(node) = node {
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
    /// says what there is then ([`px_ipc::page::ToPage::Cookies`]); until it has, a
    /// script reads back what it wrote.
    fn set_cookie(&mut self, cookie: &str) {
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
