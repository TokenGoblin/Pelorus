//! Promises that were refused while nobody had asked for that (HTML, "unhandled promise
//! rejections"): the page is told of them once its scripts have let go, and again if somebody
//! asks after that.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use boa_engine::builtins::promise::{OperationType, Promise, PromiseState};
use boa_engine::object::builtins::JsPromise;
use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::{Context, JsResult, JsValue, NativeFunction};

use super::events::{self, Event};
use super::host::{EventTarget, rt};
use super::things::Thing;
use super::{Kind, Page, boa, key};

/// Of so many that the page was told of it is known that they were.
const MOST_TOLD: usize = 256;

/// By the numbers that the glue keeps them under.
#[derive(Default)]
pub(crate) struct Refused {
    /// Since scripts last let go.
    new: Vec<u64>,
    /// Those that the page is about to be told of.
    due: VecDeque<Vec<u64>>,
    /// The one that it is being told of, until somebody asks for it.
    now: Option<u64>,
    told: VecDeque<u64>,
}

impl Refused {
    pub fn held(&self, held: &mut dyn FnMut(u64)) {
        let due = self.due.iter().flatten();
        let all = self.new.iter().chain(due).chain(&self.now);
        all.chain(&self.told).for_each(|id| held(*id));
    }
}

/// The engine says that a promise was refused with nobody there to see it, or that somebody
/// has come to see one of those.
pub(crate) fn track(ctx: &mut Context, promise: &JsObject<Promise>, what: OperationType) {
    let Ok(page) = boa::host_of::<Page>(ctx) else {
        return;
    };
    // What the engine asks itself while it finds out what a module imports is no script's.
    let shared = page.try_borrow().ok().and_then(|p| p.shared.upgrade());
    if shared.is_some_and(|s| s.modules.is_finding()) {
        return;
    }
    let value = JsValue::from(promise.clone().upcast());
    let Ok(id) = boa::keep(ctx, &value) else {
        return;
    };
    let late = {
        let Ok(mut p) = page.try_borrow_mut() else {
            return;
        };
        let r = &mut p.refused;
        match what {
            OperationType::Reject => {
                r.new.push(id);
                false
            }
            OperationType::Handle => {
                r.new.retain(|n| *n != id);
                r.due.iter_mut().for_each(|all| all.retain(|n| *n != id));
                r.now = r.now.filter(|n| *n != id);
                let at = r.told.iter().position(|n| *n == id);
                at.and_then(|at| r.told.remove(at)).is_some()
            }
        }
    };
    if late {
        let f = NativeFunction::from_copy_closure(move |_, _, ctx| {
            let page = boa::host_of::<Page>(ctx)?;
            say(ctx, &page, id, "rejectionhandled")?;
            Ok(JsValue::undefined())
        });
        soon(ctx, &page, f);
    }
}

fn soon(ctx: &mut Context, page: &Rc<RefCell<Page>>, f: NativeFunction) {
    let f = FunctionObjectBuilder::new(ctx.realm(), f).build();
    crate::runtime::after(page, 0, f.into());
}

/// Scripts have let go: "notify about rejected promises".
pub(crate) fn notify(ctx: &mut Context, page: &Rc<RefCell<Page>>) {
    {
        let Ok(mut p) = page.try_borrow_mut() else {
            return;
        };
        if p.refused.new.is_empty() {
            return;
        }
        let new = std::mem::take(&mut p.refused.new);
        p.refused.due.push_back(new);
    }
    let f = NativeFunction::from_copy_closure(|_, _, ctx| {
        let page = boa::host_of::<Page>(ctx)?;
        tell(ctx, &page)?;
        Ok(JsValue::undefined())
    });
    soon(ctx, page, f);
}

fn tell(ctx: &mut Context, page: &Rc<RefCell<Page>>) -> JsResult<()> {
    loop {
        let id = {
            let mut p = page.borrow_mut();
            let r = &mut p.refused;
            let Some(all) = r.due.front_mut() else {
                return Ok(());
            };
            if all.is_empty() {
                r.due.pop_front();
                return Ok(());
            }
            let id = all.remove(0);
            r.now = Some(id);
            id
        };
        let minds = say(ctx, page, id, "unhandledrejection")?;
        let mut p = page.borrow_mut();
        // Nobody asked for it meanwhile.
        if p.refused.now.take().is_some() {
            if p.refused.told.len() >= MOST_TOLD {
                p.refused.told.pop_front();
            }
            p.refused.told.push_back(id);
        }
        drop(p);
        if minds {
            let reason = reason_of(ctx, id)?;
            crate::runtime::refused(page, format!("Uncaught (in promise) {}", reason.display()));
        }
    }
}

fn reason_of(ctx: &mut Context, id: u64) -> JsResult<JsValue> {
    let promise = boa::kept_value(ctx, id)?.as_object();
    let promise = promise.and_then(|o| JsPromise::from_object(o).ok());
    Ok(match promise.map(|p| p.state()) {
        Some(PromiseState::Rejected(reason)) => reason,
        _ => JsValue::undefined(),
    })
}

/// Tell the page of a promise. Returns whether it left it to us to mind.
fn say(ctx: &mut Context, page: &Rc<RefCell<Page>>, id: u64, kind: &str) -> JsResult<bool> {
    let reason = reason_of(ctx, id)?;
    let reason = boa::conv_any(ctx, &reason)?;
    let event = {
        let mut p = page.borrow_mut();
        let promise = rt::ScriptValue::Object(rt::ObjectHandle(id));
        let members = vec![("promise", promise), ("reason", reason)];
        let at_ms = (p.now_ms)();
        let mut e = Event::new("PromiseRejectionEvent", kind.to_owned(), members, at_ms);
        e.cancelable = kind == "unhandledrejection";
        e.trusted = true;
        p.things.add(Thing::Event(Box::new(e)))
    };
    let at = key::<EventTarget>(Kind::Window.only());
    events::dispatch(ctx, page, at, event, true)
}
