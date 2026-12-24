//! `navigator.locks`: what only one of the pages of a site is to do at a time (Web Locks).
//!
//! Which page has a lock is for the window to know, by the same rule as for what a site
//! keeps ([`super::broadcast`]). A page asks for one, hears that it has it, and says when it
//! is done.

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::NativeFunction;
use boa_engine::object::builtins::{JsArray, JsPromise};
use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{Context, JsNativeError, JsResult, JsString, JsValue, js_string};

use super::host::{self, Lock, rt};
use super::things::Thing;
use super::{Ask, H, Key, Page, R, boa, from_key, key};

/// How many a page waits for or has at once.
const MOST: usize = 1000;

/// How a script would have a lock.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Wish {
    /// When it is its turn.
    Wait,
    /// Now or not at all.
    IfFree,
    /// Now, whoever has it.
    Take,
}

/// One of the locks of a site, as `query()` tells of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct There {
    pub name: String,
    pub shared: bool,
    /// Somebody has it; else they wait.
    pub held: bool,
    /// Which of the pages.
    pub who: u32,
}

/// One that a script asked for.
pub(crate) struct Claim {
    number: u32,
    name: String,
    shared: bool,
    /// It goes on without one.
    if_free: bool,
    /// What to do with it, until that is begun; what to call with what comes of it, and what
    /// if it goes wrong.
    work: Option<u64>,
    good: u64,
    bad: u64,
    signal: Option<Key>,
}

impl Claim {
    pub fn held(&self, held: &mut dyn FnMut(u64)) {
        held(self.good);
        held(self.bad);
        self.work.iter().for_each(|id| held(*id));
    }
}

impl Page {
    fn take_claim(&mut self, number: u32) -> Option<Claim> {
        let at = self.claims.iter().position(|c| c.number == number)?;
        Some(self.claims.remove(at))
    }

    fn of_lock(&self, this: H<Lock>) -> R<(&str, bool)> {
        match self.things.get(key(this)) {
            Some(Thing::Lock { name, shared }) => Ok((name, *shared)),
            _ => Err(rt::HostError::Stale),
        }
    }
}

fn call(ctx: &mut Context, with: u64, value: JsValue) -> JsResult<()> {
    if let Some(f) = boa::kept_value(ctx, with)?.as_object() {
        f.call(&JsValue::undefined(), &[value], ctx)?;
    }
    Ok(())
}

/// What the second argument of `request()` says.
struct Asked {
    shared: bool,
    wish: Wish,
    signal: Option<Key>,
}

fn read(ctx: &mut Context, options: &JsValue) -> JsResult<Result<Asked, &'static str>> {
    let mut asked = Asked {
        shared: false,
        wish: Wish::Wait,
        signal: None,
    };
    if options.is_null_or_undefined() {
        return Ok(Ok(asked));
    }
    let wrong = |why: &'static str| Err(JsNativeError::typ().with_message(why).into());
    let Some(o) = options.as_object() else {
        return wrong("those are no options");
    };
    let if_free = o.get(js_string!("ifAvailable"), ctx)?.to_boolean();
    let mode = o.get(js_string!("mode"), ctx)?;
    if !mode.is_undefined() {
        asked.shared = match mode.to_string(ctx)?.to_std_string_escaped().as_str() {
            "shared" => true,
            "exclusive" => false,
            _ => return wrong("a lock is shared or exclusive"),
        };
    }
    let signal = o.get(js_string!("signal"), ctx)?;
    if !signal.is_undefined() {
        let signal = boa::arg_handle::<Page, host::AbortSignal>(ctx, &signal, "AbortSignal")?;
        asked.signal = Some(key(signal));
    }
    let take = o.get(js_string!("steal"), ctx)?.to_boolean();
    Ok(match (take, if_free) {
        (true, true) => Err("a lock is taken from others or had if it is free"),
        (true, _) if asked.shared => Err("a lock that is taken from others is exclusive"),
        _ if asked.signal.is_some() && (take || if_free) => {
            Err("what does not wait is not to be stopped")
        }
        _ => {
            asked.wish = match (take, if_free) {
                (true, _) => Wish::Take,
                (_, true) => Wish::IfFree,
                _ => Wish::Wait,
            };
            Ok(asked)
        }
    })
}

/// `navigator.locks.request(name, callback)` and `request(name, options, callback)`.
pub(super) fn request(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    name: String,
    second: &JsValue,
    third: &JsValue,
) -> JsResult<JsValue> {
    let (options, work) = match third.is_undefined() {
        true => (&JsValue::undefined(), second),
        false => (second, third),
    };
    if !work.is_callable() {
        return super::asks::denied(ctx, "what is done with a lock is a function");
    }
    let asked = match read(ctx, options) {
        Ok(asked) => asked,
        Err(e) => return Ok(JsPromise::reject(e, ctx)?.into()),
    };
    if page.borrow().stores.is_none() {
        let why = "a page like this one has no locks";
        return super::asks::refused(ctx, "SecurityError", why);
    }
    let asked = match asked {
        _ if name.starts_with('-') => Err("no name of a lock begins with -"),
        asked => asked,
    };
    let asked = match asked {
        Ok(asked) => asked,
        Err(why) => return super::asks::refused(ctx, "NotSupportedError", why),
    };
    let stopped = page.borrow().stopped_by(asked.signal);
    if let Some(why) = stopped {
        let why = boa::script_value(ctx, why)?;
        let why = boa_engine::JsError::from_opaque(why);
        return Ok(JsPromise::reject(why, ctx)?.into());
    }
    if page.borrow().claims.len() >= MOST {
        return super::asks::refused(ctx, "QuotaExceededError", "there are too many locks");
    }
    let (promise, f) = JsPromise::new_pending(ctx);
    let work = Some(boa::keep(ctx, work)?);
    let good = boa::keep(ctx, &f.resolve.into())?;
    let bad = boa::keep(ctx, &f.reject.into())?;
    let mut p = page.borrow_mut();
    p.next_frame = p.next_frame.wrapping_add(1).max(1);
    let number = p.next_frame;
    p.claims.push(Claim {
        number,
        name: name.clone(),
        shared: asked.shared,
        if_free: asked.wish == Wish::IfFree,
        work,
        good,
        bad,
        signal: asked.signal,
    });
    p.ask(Ask::Lock {
        number,
        name,
        shared: asked.shared,
        wish: asked.wish,
    });
    Ok(promise.into())
}

/// The window says that a script has the lock that it asked for, or that it has not: none
/// was free, or another page took it.
pub(super) fn told(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    number: u32,
    got: bool,
) -> JsResult<()> {
    let (work, with) = {
        let mut p = page.borrow_mut();
        let Some(c) = p.claims.iter_mut().find(|c| c.number == number) else {
            // It was let go of before that was known.
            return Ok(());
        };
        let with = got.then(|| (c.name.clone(), c.shared));
        if !got && !c.if_free {
            let bad = p.take_claim(number).map(|c| c.bad);
            drop(p);
            let why = boa::dom_exception(ctx, "AbortError", "another page took the lock");
            let why = why.into_opaque(ctx)?;
            return bad.map_or(Ok(()), |bad| call(ctx, bad, why));
        }
        // Once it has it, there is nothing to stop.
        c.signal = None;
        (c.work.take(), with)
    };
    let Some(work) = work else { return Ok(()) };
    let lock = match with {
        Some((name, shared)) => {
            let at = page.borrow_mut().things.add(Thing::Lock { name, shared });
            boa::wrap::<Page, Lock>(ctx, "Lock", from_key(at))?
        }
        None => JsValue::null(),
    };
    let work = boa::kept_value(ctx, work)?;
    let done = match work.as_object() {
        Some(f) => f.call(&JsValue::undefined(), &[lock], ctx),
        None => return Ok(()),
    };
    let done = match done {
        Ok(v) => JsPromise::resolve(v, ctx)?,
        Err(e) => JsPromise::reject(e, ctx)?,
    };
    let after = |ctx: &mut Context, fine: bool| {
        let f = NativeFunction::from_copy_closure(move |_, args, ctx: &mut Context| {
            let page = boa::host_of::<Page>(ctx)?;
            let claim = page.borrow_mut().take_claim(number);
            if let Some(c) = claim {
                if got {
                    page.borrow_mut().ask(Ask::Unlock { number });
                }
                let value = args.first().cloned().unwrap_or_default();
                call(ctx, if fine { c.good } else { c.bad }, value)?;
            }
            Ok(JsValue::undefined())
        });
        FunctionObjectBuilder::new(ctx.realm(), f).build()
    };
    let (good, bad) = (after(ctx, true), after(ctx, false));
    done.then(Some(good), Some(bad), ctx)?;
    Ok(())
}

/// A signal says stop.
pub(super) fn aborted(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    signal: Key,
    reason: &JsValue,
) -> JsResult<()> {
    let gone: Vec<Claim> = {
        let mut p = page.borrow_mut();
        let all = p.claims.iter().filter(|c| c.signal == Some(signal));
        let gone: Vec<u32> = all.map(|c| c.number).collect();
        for number in &gone {
            p.ask(Ask::Unlock { number: *number });
        }
        gone.iter().filter_map(|n| p.take_claim(*n)).collect()
    };
    for c in gone {
        call(ctx, c.bad, reason.clone())?;
    }
    Ok(())
}

/// `navigator.locks.query()`.
pub(super) fn query(ctx: &mut Context, page: &Rc<RefCell<Page>>) -> JsResult<JsValue> {
    if page.borrow().stores.is_none() {
        let why = "a page like this one has no locks";
        return super::asks::refused(ctx, "SecurityError", why);
    }
    let (promise, f) = JsPromise::new_pending(ctx);
    let good = boa::keep(ctx, &f.resolve.into())?;
    let mut p = page.borrow_mut();
    p.asks_of_locks.push_back(good);
    p.ask(Ask::Locks);
    Ok(promise.into())
}

/// The window says which there are.
pub(super) fn there(ctx: &mut Context, page: &Rc<RefCell<Page>>, all: &[There]) -> JsResult<()> {
    let Some(good) = page.borrow_mut().asks_of_locks.pop_front() else {
        return Ok(());
    };
    let lists = [true, false].map(|held| {
        let mut list = Vec::new();
        for l in all.iter().filter(|l| l.held == held) {
            let text = |s: &str| JsValue::from(JsString::from(s));
            let one = ObjectInitializer::new(ctx)
                .property(js_string!("name"), text(&l.name), Attribute::all())
                .property(js_string!("mode"), text(mode(l.shared)), Attribute::all())
                .property(
                    js_string!("clientId"),
                    text(&l.who.to_string()),
                    Attribute::all(),
                )
                .build();
            list.push(one.into());
        }
        JsArray::from_iter(list, ctx)
    });
    let [held, pending] = lists;
    let said = ObjectInitializer::new(ctx)
        .property(js_string!("held"), held, Attribute::all())
        .property(js_string!("pending"), pending, Attribute::all())
        .build();
    call(ctx, good, said.into())
}

fn mode(shared: bool) -> &'static str {
    if shared { "shared" } else { "exclusive" }
}

impl host::LockHost for Page {
    fn name(&mut self, this: H<Lock>) -> R<String> {
        self.of_lock(this).map(|l| l.0.to_owned())
    }

    fn mode(&mut self, this: H<Lock>) -> R<String> {
        self.of_lock(this).map(|l| mode(l.1).to_owned())
    }
}
