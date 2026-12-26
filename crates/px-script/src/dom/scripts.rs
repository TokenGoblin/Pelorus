//! Running the scripts of a page, and what the page's own process asks of them.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use boa_engine::{Context, JsResult, JsValue, Script, Source};
use px_dom::form::Sent;
use px_dom::{Arena, BoundaryPoint, NodeId};
use px_websec::storage::{Change, Store};

use super::events::{self, Fired, Member};
use super::host::{self, EventTarget, rt};
use super::things::Thing;
use super::{
    Ask, Key, Kind, Page, PageOptions, Whom, boa, form_data, html, key, modules, over,
    transfer::{Carried, Carry},
    write,
    write::Writing,
};
use crate::{Host, HostError, Outcome};

/// How many bytes of pictures scripts may make until it is looked which of them they still
/// hold.
const MOST_FRESH: u64 = 64 << 20;

/// What a `<script>` holds (HTML, "prepare the script element").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptKind {
    Classic,
    Module,
    /// Names for modules.
    ImportMap,
    /// Data, or a language that is not run.
    Other,
}

const JAVASCRIPT: &[&str] = &[
    "application/ecmascript",
    "application/javascript",
    "application/x-ecmascript",
    "application/x-javascript",
    "text/ecmascript",
    "text/javascript",
    "text/javascript1.0",
    "text/javascript1.1",
    "text/javascript1.2",
    "text/javascript1.3",
    "text/javascript1.4",
    "text/javascript1.5",
    "text/jscript",
    "text/livescript",
    "text/x-ecmascript",
    "text/x-javascript",
];

/// What kind of script an element is.
#[must_use]
pub fn kind_of_script(arena: &Arena, node: NodeId) -> ScriptKind {
    let said = match (
        arena.attribute(node, "type"),
        arena.attribute(node, "language"),
    ) {
        (Some(""), _) => return ScriptKind::Classic,
        (Some(t), _) => t.trim().to_ascii_lowercase(),
        (None, Some(l)) if !l.is_empty() => format!("text/{}", l.to_ascii_lowercase()),
        (None, _) => return ScriptKind::Classic,
    };
    if JAVASCRIPT.contains(&said.as_str()) {
        ScriptKind::Classic
    } else if said == "module" {
        ScriptKind::Module
    } else if said == "importmap" {
        ScriptKind::ImportMap
    } else {
        ScriptKind::Other
    }
}

/// Lines counted before a script in the page.
const MOST_LINES: usize = 1_000_000;

/// Run a text as a classic script of an element, which it was fetched for from `at`.
fn run(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    node: Option<NodeId>,
    text: &str,
    at: Option<&str>,
) -> JsResult<JsValue> {
    // A script in a shadow tree is nobody's to know of.
    let known = node.filter(|n| !page.borrow().is_under_shadow(Page::target_of(*n)));
    let before = std::mem::replace(&mut page.borrow_mut().script, known);
    // One in the page is where it is there: after so many lines.
    let above = match node.filter(|_| at.is_none()) {
        Some(n) => page.borrow().arena.borrow().script_line(n).unwrap_or(1),
        None => 1,
    };
    let above = usize::try_from(above.saturating_sub(1)).unwrap_or(0);
    let placed;
    let text = if above == 0 {
        text
    } else {
        placed = "\n".repeat(above.min(MOST_LINES)) + text;
        &placed
    };
    let at = match at {
        Some(at) => at.to_owned(),
        None => page.borrow().without_fragment(),
    };
    let source = Source::from_bytes(text).with_path(Path::new(&at));
    let script = Script::parse(source, None, ctx);
    if script.is_err() {
        page.borrow_mut().events.unread = Some(at);
    }
    let done = super::kin::as_its_own(page, || script.and_then(|s| s.evaluate(ctx)));
    page.borrow_mut().script = before;
    done
}

/// A script has been put into the page by another, or been given something to run.
pub(super) fn inserted(ctx: &mut Context, page: &Rc<RefCell<Page>>, node: NodeId) -> JsResult<()> {
    let text = {
        let mut p = page.borrow_mut();
        if !p.is_shown(node) || !p.is_html(node, "script") {
            return Ok(());
        }
        let started = p.look(node, |n| {
            matches!(
                n.data(),
                px_dom::NodeData::Element {
                    script_already_started: true,
                    ..
                }
            )
        });
        if started.unwrap_or(true) {
            return Ok(());
        }
        let text = p.child_text(node);
        let src = p.attribute_of(node, "src");
        if src.is_none() && text.is_empty() {
            return Ok(());
        }
        let kind = kind_of_script(&p.arena.borrow(), node);
        let ordered = !p.eager.contains(&node) && p.attribute_of(node, "async").is_none();
        match kind {
            ScriptKind::Other => return Ok(()),
            ScriptKind::Module => {
                p.arena.borrow_mut().start_script(node);
                drop(p);
                let id = modules::begin(ctx, page, node, false)?;
                if let Some(id) = id {
                    let ask = Ask::ModuleScript { node, id, ordered };
                    page.borrow_mut().ask(ask);
                }
                return Ok(());
            }
            ScriptKind::ImportMap => {
                p.arena.borrow_mut().start_script(node);
                if src.is_some() {
                    let event = "error";
                    p.ask(Ask::Fire { node, event });
                } else if p.outside.allows_script(node, &text) {
                    drop(p);
                    modules::add_map(ctx, page, &text)?;
                }
                return Ok(());
            }
            ScriptKind::Classic if p.attribute_of(node, "nomodule").is_some() => return Ok(()),
            ScriptKind::Classic => {}
        }
        p.arena.borrow_mut().start_script(node);
        if let Some(src) = src {
            let ask = match p.resolve(&src).filter(|_| !src.is_empty()) {
                Some(address) => Ask::Script {
                    node,
                    address,
                    ordered,
                },
                None => Ask::Fire {
                    node,
                    event: "error",
                },
            };
            p.ask(ask);
            return Ok(());
        }
        if !p.outside.allows_script(node, &text) {
            return Ok(());
        }
        text
    };
    if let Err(error) = run(ctx, page, Some(node), &text, None) {
        crate::runtime::caught(ctx, page, error);
    }
    Ok(())
}

/// Let go of every object of the page.
pub(crate) fn close(ctx: &mut Context) {
    boa::uninstall::<Page>(ctx);
}

/// Where [`super::timing::Steps`] has when an event was told, from and to.
type Step = fn(&mut super::timing::Steps) -> &mut (f64, f64);

impl Fired {
    /// The step of the page's coming that this event is.
    fn step(&self, at: Target) -> Option<Step> {
        match (at, self.kind.as_str()) {
            (Target::Window, "load") => Some(|s| &mut s.loaded),
            (Target::Document, "DOMContentLoaded") => Some(|s| &mut s.told),
            _ => None,
        }
    }
}

/// What an event of the browser's goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Window,
    Document,
    Node(NodeId),
}

impl Host {
    /// Give script a page: `window` is the global object from here on.
    pub fn open(&mut self, options: PageOptions) -> Result<(), HostError> {
        let page = Rc::new(RefCell::new(Page::new(options, &self.shared)));
        *self.shared.page.borrow_mut() = Some(Rc::clone(&page));
        let to_error = |e: boa_engine::JsError| HostError(e.to_string());
        // The page has a whole one.
        let global = self.context.global_object();
        let bare = boa_engine::js_string!("performance");
        let gone = global.delete_property_or_throw(bare, &mut self.context);
        gone.map_err(to_error)?;
        let before = global.own_property_keys(&mut self.context);
        boa::install(&mut self.context, Rc::clone(&page)).map_err(to_error)?;
        let number = boa::number(&self.context).map_err(to_error)?;
        page.borrow_mut().kin.numbered(number);
        if page.borrow().work.is_some() {
            self.heartbeat().is_for_work();
            let before = before.map_err(to_error)?;
            super::worker::have_its_own(&mut self.context, &before).map_err(to_error)?;
        }
        super::intl::install(&mut self.context, &page).map_err(to_error)?;
        // Before a script can put others in their place.
        let ctx = &mut self.context;
        let json = ctx.intrinsics().objects().json();
        let mut own = |name: &str| {
            let f = json.get(boa_engine::JsString::from(name), ctx)?;
            boa::keep(ctx, &f)
        };
        let parse = own("parse").map_err(to_error)?;
        let stringify = own("stringify").map_err(to_error)?;
        page.borrow_mut().json = (parse, stringify);
        Ok(())
    }

    pub(super) fn page(&self) -> Option<Rc<RefCell<Page>>> {
        self.shared.page.borrow().clone()
    }

    fn key_of(page: &Rc<RefCell<Page>>, at: Target) -> Key {
        match at {
            Target::Window => key::<EventTarget>(Kind::Window.only()),
            Target::Document => Page::target_of(page.borrow().document_node()),
            Target::Node(id) => Page::target_of(id),
        }
    }

    /// Run something of the engine's as a task of its own: with the watchdog told, and
    /// everything it leads to done at the end.
    pub(super) fn task<A>(
        &mut self,
        otherwise: A,
        f: impl FnOnce(&mut Context, &Rc<RefCell<Page>>) -> JsResult<A>,
    ) -> A {
        let Some(page) = self.page().filter(|_| self.terminated().is_none()) else {
            return otherwise;
        };
        let heartbeat = self.heartbeat();
        let _running = heartbeat.enter();
        let done = super::names::give(&mut self.context, &page);
        let done = done.and_then(|()| f(&mut self.context, &page));
        let out = match done {
            Ok(a) => a,
            Err(error) => {
                self.shared.uncaught_error(error, &mut self.context);
                otherwise
            }
        };
        self.shared.settle(&mut self.context);
        self.shared.checkpoint(&mut self.context);
        page.borrow_mut().hand_over();
        self.tidy();
        out
    }

    /// Between tasks, forget the objects script has let go.
    pub(crate) fn tidy(&mut self) {
        let heavy = self.page().is_some_and(|page| {
            let mut p = page.borrow_mut();
            let heavy = p.canvases.fresh > MOST_FRESH;
            if heavy {
                p.canvases.fresh = 0;
                p.looks.now = true;
            }
            heavy
        });
        if heavy {
            self.context.clear_kept_objects();
            boa_engine::gc::force_collect();
        }
        if (heavy || boa::wants_sweep(&self.context))
            && let Err(error) = boa::sweep::<Page>(&mut self.context)
        {
            self.shared.uncaught_error(error, &mut self.context);
        }
        if let Some(page) = self.page().filter(|p| p.borrow().wants_look())
            && let Err(error) = super::gone::look(&mut self.context, &page)
        {
            self.shared.uncaught_error(error, &mut self.context);
        }
    }

    /// Begin with the module script of an element that was in the markup. Returns its
    /// number, unless there is nothing to run.
    pub fn begin_module(&mut self, node: NodeId) -> Option<u32> {
        self.task(None, |ctx, page| modules::begin(ctx, page, node, true))
    }

    /// Whether everything is here that a module script needs, or cannot be had.
    pub fn is_module_here(&self, id: u32) -> bool {
        modules::is_here(&self.shared, id)
    }

    /// Run a module script. Returns whether it could be had.
    pub fn run_module(&mut self, id: u32) -> bool {
        self.task(false, |ctx, page| modules::run(ctx, page, id))
    }

    /// The text of a module ([`Ask::Module`]) and where it was in the end, or that it
    /// cannot be had.
    pub fn module_came(&mut self, address: &str, json: bool, said: Option<(&str, &str)>) {
        self.task((), |ctx, page| {
            modules::came(ctx, page, address, json, said)
        });
    }

    /// Take in an import map of the page.
    pub fn add_import_map(&mut self, text: &str) {
        self.task((), |ctx, page| modules::add_map(ctx, page, text));
    }

    /// The script at this address is another site's, which has not said that the page may read
    /// it: errors in it say nothing (HTML, "muted errors").
    pub fn is_a_strangers(&mut self, at: &str) {
        if let Some(page) = self.page() {
            page.borrow_mut().events.strangers.insert(at.to_owned());
        }
    }

    /// Run a script of the page's, which is this element's, and came from `at` if it is
    /// not in the page itself.
    pub fn run_script(&mut self, node: NodeId, text: &str, at: Option<&str>) -> Outcome {
        let done = self.task(Outcome::Value(String::new()), |ctx, page| {
            match run(ctx, page, Some(node), text, at) {
                Ok(_) => Ok(Outcome::Value(String::new())),
                Err(error) => {
                    let said = Outcome::Error(error.to_string());
                    crate::runtime::caught(ctx, page, error);
                    Ok(said)
                }
            }
        });
        self.terminated().map_or(done, Outcome::Terminated)
    }

    /// The shape of an `<svg>` that takes the pointer at a point of the window.
    pub fn shape_at(&mut self, svg: NodeId, (x, y): (f64, f64)) -> Option<NodeId> {
        let page = self.page()?;
        page.borrow_mut().shape_at(svg, x, y)
    }

    /// Send an event. Returns whether the page left it to the browser to do what it does.
    pub fn fire(&mut self, at: Target, event: &Fired) -> bool {
        let step = event.step(at);
        if let (Some(step), Some(page)) = (step, self.page()) {
            page.borrow_mut().at_step(|s, now| step(s).0 = now);
        }
        let out = self.task(true, |ctx, page| {
            let at = Self::key_of(page, at);
            events::fire(ctx, page, at, event, false)
        });
        if let Target::Node(id) = at
            && matches!(&*event.kind, "load" | "error")
        {
            self.task((), |ctx, page| super::pictures::settle(ctx, page, id));
            self.task((), |_, page| {
                page.borrow_mut().pending.remove(&id);
                Ok(())
            });
        }
        if let Some(step) = step {
            self.task((), |ctx, page| {
                page.borrow_mut().at_step(|s, now| step(s).1 = now);
                super::fonts::are_here(ctx, page)
            });
        }
        out
    }

    /// Tell the page of something that is dragged. Returns whether the page has *not*
    /// stopped what comes of it otherwise.
    pub fn carry(&mut self, at: NodeId, event: &Fired, what: &mut Carried, how: Carry) -> bool {
        self.task(true, |ctx, page| {
            let key = page.borrow_mut().carried(what, how);
            let event = event
                .clone()
                .with("dataTransfer", Member::Of(key, "DataTransfer"));
            let left = events::fire(ctx, page, Page::target_of(at), &event, false);
            page.borrow_mut().carry_on(key, what);
            left
        })
    }

    /// Whether the page wants to be heard before the reader leaves it.
    pub fn holds(&self) -> bool {
        let at = |p: &Page| p.heard(key::<EventTarget>(Kind::Window.only()), "beforeunload");
        self.page().is_some_and(|p| at(&p.borrow()))
    }

    /// The reader is about to leave the page. Whether it would have them asked first (HTML,
    /// "steps to fire beforeunload").
    pub fn stays(&mut self) -> bool {
        !self.fire(
            Target::Window,
            &Fired {
                interface: "BeforeUnloadEvent",
                cancelable: true,
                ..Fired::plain("beforeunload")
            },
        )
    }

    /// The reader has the page put on paper: what [`Ask::Print`] is then about.
    ///
    /// [`Ask::Print`]: super::Ask::Print
    pub fn print(&mut self) {
        self.task((), super::window::print);
    }

    /// Send a click. Returns the element that is to do what it does when clicked, unless
    /// the page stopped it or there is none.
    pub fn click(&mut self, at: NodeId, event: &Fired) -> Option<NodeId> {
        self.task(None, |ctx, page| {
            let made = events::make(page, event);
            let at = Page::target_of(at);
            html::send_click(ctx, page, at, made, false).map(|(_, does)| does)
        })
    }

    /// Do what a button that was clicked says of a dialog or a popover. Returns whether it
    /// says anything.
    pub fn command(&mut self, button: NodeId) -> bool {
        self.task(false, |ctx, page| over::act(ctx, page, button))
    }

    /// The reader pressed something, or nothing: a popover that it is not in goes.
    pub fn touched(&mut self, at: Option<NodeId>, point: (f64, f64)) {
        self.task((), |ctx, page| over::touched(ctx, page, at, point));
    }

    /// The button of the mouse went down or up. An element can have the pointer to itself
    /// while it is down.
    pub fn held(&mut self, down: bool) {
        if let Some(page) = self.page() {
            page.borrow_mut().capture.held(down);
        }
    }

    /// Before the page is told anything of the pointer: what has it to itself now, once
    /// those that got it and lost it have heard so by an event like this one (Pointer
    /// Events 3, 4.1.3.2).
    pub fn captured(&mut self, like: &Fired) -> Option<NodeId> {
        let page = self.page()?;
        let there = |n| page.borrow().is_connected_node(n);
        let mut capture = std::mem::take(&mut page.borrow_mut().capture);
        let told = capture.settle(there);
        page.borrow_mut().capture = capture;
        for (node, kind) in told
            .into_iter()
            .zip(["lostpointercapture", "gotpointercapture"])
        {
            let Some(node) = node else { continue };
            // One that is gone cannot hear it.
            let at = if there(node) {
                Target::Node(node)
            } else {
                Target::Document
            };
            let event = Fired {
                kind: kind.to_owned(),
                cancelable: false,
                ..like.clone()
            };
            self.fire(at, &event);
        }
        page.borrow().capture.has()
    }

    /// The reader edits what is in this element. `keeps` says whether white space is shown
    /// there as it is. Returns whether the document was changed.
    pub fn write(&mut self, to: NodeId, what: &Writing, keeps: bool) -> bool {
        self.task(false, |ctx, page| write::write(ctx, page, to, what, keeps))
    }

    /// Tell a field of what is about to be typed in it or taken away. Returns whether the
    /// page leaves it to the browser.
    pub fn before_input(&mut self, field: NodeId, what: &Writing) -> bool {
        self.fire(Target::Node(field), &what.event("beforeinput"))
    }

    /// The reader selects from one place to another: nodes, and bytes or children in them.
    pub fn choose(&mut self, from: (NodeId, usize), to: (NodeId, usize)) {
        let at = |(node, offset)| BoundaryPoint::new(node, offset);
        self.task((), |_, page| {
            let _ = page.borrow_mut().select_from(at(from), at(to));
            Ok(())
        });
    }

    /// What is selected, from where to where.
    #[must_use]
    pub fn chosen(&self) -> Option<[(NodeId, usize); 2]> {
        let page = self.page()?;
        let (from, to) = page.borrow().anchor_and_focus()?;
        Some([from, to].map(|p| (p.node(), p.offset())))
    }

    /// The reader pressed Escape. Returns whether that was for a dialog or a popover.
    pub fn escape(&mut self) -> bool {
        self.task(false, over::escape)
    }

    /// Close the dialog that a form is in, with what the button says that sent it. Returns
    /// whether it is in one.
    pub fn answer_dialog(&mut self, form: NodeId, by: Option<NodeId>) -> bool {
        self.task(false, |ctx, page| over::answer(ctx, page, form, by))
    }

    /// The page is at another address without having been left: at the place in the history
    /// that had this mark, which the reader came back to, or at a new one with none. It is
    /// told as HTML has it: `popstate`, and `hashchange` where only what is after the `#`
    /// is another.
    pub fn travel(&mut self, address: &str, mark: Option<u32>, came_back: bool) {
        let Some(page) = self.page() else { return };
        let old = {
            let mut p = page.borrow_mut();
            let state = mark.and_then(|m| p.states.get(usize::try_from(m).ok()?).cloned());
            p.history_state = state.unwrap_or(rt::ScriptValue::Null);
            std::mem::replace(&mut p.address, address.to_owned())
        };
        let path = |a: &str| a.split('#').next().unwrap_or_default().to_owned();
        if old != address && path(&old) == path(address) {
            self.hash_changed(&old, address);
        } else if came_back {
            self.popped();
        }
    }

    /// Tell the page that it is at another place in the history.
    fn popped(&mut self) {
        self.task((), |ctx, page| {
            let made = {
                let mut p = page.borrow_mut();
                let members = vec![("state", p.history_state.clone())];
                let kind = "popstate".to_owned();
                let mut e = events::Event::new("PopStateEvent", kind, members, (p.now_ms)());
                e.trusted = true;
                p.things.add(Thing::Event(Box::new(e)))
            };
            let at = key::<EventTarget>(Kind::Window.only());
            events::dispatch(ctx, page, at, made, false).map(|_| ())
        });
    }

    /// Tell the page that what is after the `#` of its address is another. That is another
    /// place in the history too, whoever went there: some that show one page after another by
    /// what is there hear of nothing else.
    pub fn hash_changed(&mut self, old: &str, new: &str) {
        self.popped();
        let event = Fired {
            interface: "HashChangeEvent",
            ..Fired::plain("hashchange")
        }
        .with("oldURL", events::Member::Text(old.to_owned()))
        .with("newURL", events::Member::Text(new.to_owned()));
        self.fire(Target::Window, &event);
    }

    /// Whether the keyboard is in the page or in what is in its frames.
    pub fn has_keys(&mut self, has: bool) {
        if let Some(page) = self.page() {
            page.borrow_mut().has_keys = has;
        }
    }

    /// The person moved the keyboard from one element to another.
    pub fn focus_moved(&mut self, from: Option<NodeId>, to: Option<NodeId>) {
        self.task((), |ctx, page| html::tell_focus(ctx, page, from, to));
    }

    /// The reader has picked files for a field, or, with none, has not.
    pub fn picked(&mut self, field: NodeId, files: Vec<px_dom::form::Picked>) {
        self.task((), |ctx, page| html::picked(ctx, page, field, files));
    }

    /// Whether the page lets a form go.
    pub fn may_submit(&mut self, form: NodeId, by: Option<NodeId>) -> bool {
        self.task(true, |ctx, page| html::tell_submit(ctx, page, form, by))
    }

    /// What a form sends, after the page has had its say of it.
    pub fn may_add(&mut self, form: NodeId, sent: Vec<(String, Sent)>) -> Vec<(String, Sent)> {
        let same = sent.clone();
        self.task(same, |ctx, page| form_data::seen(ctx, page, form, sent))
    }

    /// Whether anything waits for the next picture to be drawn.
    pub fn wants_frame(&self) -> bool {
        self.page().is_some_and(|p| {
            let p = p.borrow();
            !p.frames.is_empty() || p.is_playing() || p.sights.wants_look()
        })
    }

    /// Run what waits for the next picture.
    pub fn frame(&mut self) {
        // Those who wait for one to be finished go on before the events are told.
        self.task((), super::play::go_on);
        self.task((), super::play::tell);
        let Some(page) = self.page() else { return };
        // All are of one moment, and one may still call off those after it.
        let now = (page.borrow().now_ms)();
        let waiting: Vec<u32> = page.borrow().frames.iter().map(|f| f.0).collect();
        drop(page);
        for handle in waiting {
            self.task((), |ctx, page| {
                let mut p = page.borrow_mut();
                let Some(at) = p.frames.iter().position(|f| f.0 == handle) else {
                    return Ok(());
                };
                let (_, callback) = p.frames.remove(at);
                drop(p);
                let f = boa::kept_value(ctx, callback)?;
                if let Some(f) = f.as_object() {
                    f.call(&JsValue::undefined(), &[JsValue::from(now)], ctx)?;
                }
                Ok(())
            });
        }
    }

    /// These controls keep a form from going. Returns those the page has not dealt with.
    pub fn are_wrong(&mut self, wrong: Vec<NodeId>) -> Vec<NodeId> {
        let all = wrong.clone();
        self.task(all, |ctx, page| super::validity::tell(ctx, page, wrong))
    }

    /// What a script asked for is here ([`Ask::Fetch`]), or will not come.
    pub fn answered(&mut self, id: u32, answer: Option<super::fetch::Answer>) {
        self.task((), |ctx, page| {
            super::fetch::answered(ctx, page, id, answer)
        });
    }

    /// An answer that goes on ([`super::fetch::Answer::goes_on`]) says more. `None` when it
    /// broke off.
    pub fn more(&mut self, id: u32, bytes: Option<Vec<u8>>, last: bool) {
        self.task((), |ctx, page| {
            super::fetch::more(ctx, page, id, bytes, last)
        });
    }

    /// Another page of the site, at `address`, changed what is kept. The page is told if it
    /// is one that goes on.
    pub fn storage_changed(&mut self, store: Store, change: &Change, address: &str, tell: bool) {
        let Some(page) = self.page() else { return };
        let done = {
            let mut p = page.borrow_mut();
            p.stores.as_mut().map(|s| s.changed(store, change))
        };
        let Some((old, true)) = done.filter(|_| tell) else {
            return;
        };
        let text = |t: Option<&str>| t.map_or(Member::Nothing, |t| Member::Text(t.to_owned()));
        let new = match change {
            Change::Set { value, .. } => Some(value.as_str()),
            _ => None,
        };
        let event = Fired {
            interface: "StorageEvent",
            ..Fired::plain("storage")
        }
        .with("key", text(change.name()))
        .with("oldValue", text(old.as_deref()))
        .with("newValue", text(new))
        .with("url", Member::Text(address.to_owned()))
        .with("storageArea", Member::Storage(store));
        self.fire(Target::Window, &event);
    }

    /// The oldest [`Ask::Keep`] of the page has had its turn.
    pub fn had_its_turn(&mut self, store: Store) {
        if let Some(page) = self.page()
            && let Some(s) = page.borrow_mut().stores.as_mut()
        {
            s.had_its_turn(store);
        }
    }

    /// Something of a database that the page asked for ([`Ask::Shelf`]): a list of steps
    /// ([`px_websec::shelf`]), and whether it is the last of them.
    pub fn shelf(&mut self, name: &str, what: super::Shelf, steps: &[u8], last: bool) {
        self.task((), |ctx, page| {
            super::idb::came(ctx, page, name, what, steps, last)
        });
    }

    /// What the page has of its site's storage, for one that takes its place.
    pub fn take_stores(&mut self) -> Option<super::Stores> {
        self.page()?.borrow_mut().stores.take()
    }

    /// Give the page the next message it sent itself.
    pub fn message(&mut self) {
        self.task((), |ctx, page| {
            let event = {
                let mut p = page.borrow_mut();
                let Some(message) = p.messages.pop_front() else {
                    return Ok(());
                };
                let origin = p.origin_text();
                p.new_message(message.members(), origin, Whom::Own)
            };
            tell_window(ctx, page, event)
        });
    }

    /// The window with this name that a script of the page opened, if it is still there.
    pub fn window_called(&self, name: &str) -> Option<u32> {
        self.page()?.borrow().windows.called(name)
    }

    /// A window that the page opened, or that opened it, is not there for it any more.
    pub fn window_closed(&mut self, whom: Whom) {
        if let Some(page) = self.page() {
            page.borrow_mut().windows.close(whom);
        }
    }

    /// Give the page a message from another, whose origin is `origin`.
    pub fn posted(&mut self, by: Whom, origin: &str, data: &[u8]) {
        let origin = origin.to_owned();
        if let Some(from) = self.page().and_then(|p| p.borrow().worker_that(by)) {
            self.task((), |ctx, page| super::worker::said(ctx, page, from, data));
            return;
        }
        // What is around a worker says what it is first, as the worker does.
        let work = self.page().is_some_and(|p| p.borrow().work.is_some());
        let data = data.get(usize::from(work)..).unwrap_or_default();
        let origin = if work { String::new() } else { origin };
        let items = px_websec::parcel::from_bytes(data);
        self.task((), move |ctx, page| {
            let value = match &items {
                Some(items) => super::parcel::unwrap(ctx, page, items),
                None => Ok(JsValue::undefined()),
            };
            let (kind, value) = match value {
                Ok(v) if items.is_some() => ("message", v),
                _ => ("messageerror", JsValue::null()),
            };
            let data = super::boa::conv_any(ctx, &value)?;
            let event = {
                let mut p = page.borrow_mut();
                let event = p.new_message(vec![("data", data)], origin, by);
                if let Some(Thing::Event(e)) = p.things.get_mut(event) {
                    e.kind = kind.to_owned();
                }
                event
            };
            tell_window(ctx, page, event)
        });
    }

    /// Another page of the site says something on the channels of this name.
    pub fn broadcast(&mut self, name: &str, data: &[u8]) {
        self.task((), |ctx, page| {
            super::broadcast::came(ctx, page, name, data, None);
            Ok(())
        });
    }

    /// It has the lock that it asked for as `number`, or has it not or no more.
    pub fn locked(&mut self, number: u32, got: bool) {
        self.task((), |ctx, page| super::locks::told(ctx, page, number, got));
    }

    /// Which locks there are in the site, for the oldest who asked.
    pub fn locks(&mut self, all: &[super::locks::There]) {
        self.task((), |ctx, page| super::locks::there(ctx, page, all));
    }

    /// The page is at the next step of being read, and says so.
    pub fn read_so_far(&mut self, whole: bool) {
        if let Some(p) = self.page() {
            let mut p = p.borrow_mut();
            p.reading = false;
            p.ready = if whole {
                host::DocumentReadyState::Complete
            } else {
                host::DocumentReadyState::Interactive
            };
            p.at_step(|s, now| *(if whole { &mut s.whole } else { &mut s.read }) = now);
        }
        self.fire(Target::Document, &Fired::plain("readystatechange"));
    }

    /// Whether anybody can see the page. It is told when that is another thing than before.
    pub fn set_seen(&mut self, seen: bool) {
        let Some(page) = self.page() else { return };
        if std::mem::replace(&mut page.borrow_mut().seen, seen) != seen {
            let event = Fired {
                bubbles: true,
                ..Fired::plain("visibilitychange")
            };
            self.fire(Target::Document, &event);
        }
    }

    /// Whether the document is being read, so that what scripts write goes into it.
    pub fn set_reading(&mut self, reading: bool) {
        if let Some(p) = self.page() {
            p.borrow_mut().reading = reading;
        }
    }

    /// What the page wants done.
    pub fn take_asks(&mut self) -> Vec<Ask> {
        self.page()
            .map(|p| std::mem::take(&mut p.borrow_mut().asks))
            .unwrap_or_default()
    }

    /// Of those the pictures that were given an address, which come before the rest: what
    /// became of a picture is not said before the page has heard which it is to be.
    pub fn take_asked_pictures(&mut self) -> Vec<NodeId> {
        let Some(p) = self.page() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        p.borrow_mut().asks.retain(|ask| {
            let Ask::Picture { node } = ask else {
                return true;
            };
            out.push(*node);
            false
        });
        out
    }

    /// What `document.write` wrote since it was last asked.
    pub fn take_written(&mut self) -> String {
        self.page()
            .map(|p| std::mem::take(&mut p.borrow_mut().written))
            .unwrap_or_default()
    }

    /// A number that is another one whenever the document is.
    pub fn version(&self) -> u64 {
        self.page().map_or(0, |p| p.borrow().version)
    }

    /// Have what the script that runs next writes read while it runs, by what reads the page
    /// (HTML, "document write steps"). Leaves it where nobody can.
    pub fn lend_reader(&mut self, reader: &mut Option<px_dom::Reader>) {
        if let Some(p) = self.page()
            && let Some(mut r) = reader.take()
        {
            r.begin_script();
            p.borrow_mut().lend(r);
        }
    }

    /// Have it back, and the script that it has met since and that nobody has run.
    pub fn take_reader(&mut self) -> Option<(px_dom::Reader, Option<NodeId>)> {
        let (mut reader, met) = self.page()?.borrow_mut().take_lent()?;
        reader.end_script();
        Some((reader, met))
    }

    /// The document has changed, and not by script.
    pub fn changed(&mut self) {
        if let Some(p) = self.page() {
            let mut p = p.borrow_mut();
            p.changed();
            let top = p.document_node();
            p.may_upgrade_all(top);
        }
    }

    /// Whether the page watches what is put into it.
    pub fn watches(&self) -> bool {
        self.page().is_some_and(|p| p.borrow().watches_children())
    }

    /// The parser has put these there. Those who watch hear of it at once: before the script
    /// that it stopped at.
    pub fn grew(&mut self, all: Vec<px_dom::Grown>) {
        if !all.is_empty() {
            self.task((), |_, page| {
                page.borrow_mut().grew(all);
                Ok(())
            });
        }
    }

    /// The page's address and title, as they are now.
    pub fn address_and_title(&self) -> (String, String) {
        self.page().map_or_else(Default::default, |p| {
            let p = p.borrow();
            (p.address.clone(), p.title_text(p.document_node()))
        })
    }

    /// Whether an element listens for a click, itself or by its attribute.
    pub fn listens(&self, at: NodeId, event: &str) -> bool {
        self.page()
            .is_some_and(|p| p.borrow().heard(Page::target_of(at), event))
    }
}

impl Page {
    fn new_message(
        &mut self,
        mut members: Vec<(&'static str, rt::ScriptValue)>,
        origin: String,
        by: Whom,
    ) -> Key {
        members.push(("origin", rt::ScriptValue::String(origin)));
        if self.work.is_none() {
            members.push(("source", self.sender(by)));
        }
        let kind = "message".to_owned();
        let mut e = events::Event::new("MessageEvent", kind, members, (self.now_ms)());
        e.trusted = true;
        self.things.add(Thing::Event(Box::new(e)))
    }
}

fn tell_window(ctx: &mut Context, page: &Rc<RefCell<Page>>, event: Key) -> JsResult<()> {
    let at = key::<EventTarget>(Kind::Window.only());
    events::dispatch(ctx, page, at, event, false).map(|_| ())
}
