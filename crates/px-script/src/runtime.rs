//! The engine-facing half of the loop: our `JobExecutor`, the microtask
//! checkpoint, and the timer host functions.
//!
//! Boa gives a host no timers (`SimpleJobExecutor` and `boa_runtime` are not
//! used, ADR 040 decision 3), so `setTimeout`, `setInterval`, `clearTimeout`,
//! `clearInterval` and `queueMicrotask` are defined here over [`LoopCore`].
//!
//! # How a native function finds the host
//!
//! `NativeFunction::from_closure` is `unsafe` (a closure that captured a GC
//! value could be freed under the collector) and this crate forbids unsafe, so
//! the closures here capture only a `Copy` host number. That number keys a
//! thread-local registry of [`Shared`]. The `Context` is `!Send`, so one thread
//! owns a host for its whole life and a thread-local is the honest shape.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use boa_engine::error::EngineError;
use boa_engine::job::{GenericJob, Job, JobExecutor, NativeAsyncJob, PromiseJob};
use boa_engine::native_function::NativeFunction;
use boa_engine::{
    Context, JsArgs, JsError, JsNativeError, JsObject, JsResult, JsString, JsValue, js_string,
};

use boa_engine::context::time::{Clock, JsInstant};
use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::{Attribute, PropertyDescriptor};

use crate::clock::{CoarseClock, RawClock, mix};
use crate::dom::{Modules, Page};
use crate::queue::{Caps, LoopCore, Task, TerminateReason, TimerId};
use crate::watch::Heartbeat;

/// The coarse clock as the host holds it: over a raw clock chosen at build.
pub(crate) type HostCoarse = CoarseClock<Rc<dyn RawClock>>;

/// Domain separation: `Math.random`'s stream is not the clock's jitter stream
/// even though both come from the broker's seed.
const RANDOM_DOMAIN: u64 = 0x5250_4E44_4F4D_5F31;

/// Most clock values the testing log keeps (the first ones).
#[cfg(feature = "testing")]
pub const MAX_CLOCK_LOG: usize = 4096;

/// How often one checkpoint goes round the pages that reach into each other. Two that
/// always leave something for the other would never let go.
const MAX_ROUNDS: usize = 1000;

/// Most uncaught-error messages kept for inspection. The count is exact; the
/// text of later ones is dropped.
pub const MAX_RECORDED_ERRORS: usize = 32;

/// A microtask: something Boa queued, or a callback from `queueMicrotask`.
#[derive(Debug)]
pub(crate) enum Microtask {
    Promise(PromiseJob),
    Generic(GenericJob),
    /// An `import()`.
    Import(NativeAsyncJob),
    Callback(JsObject),
    /// Tell the `MutationObserver`s of the page.
    Observers,
}

/// What a timer runs.
#[derive(Clone, Debug)]
pub(crate) struct TimerCall {
    pub callback: JsObject,
    pub args: Vec<JsValue>,
}

/// State shared by the host, the job executor and the host functions.
pub(crate) struct Shared {
    pub core: RefCell<LoopCore<Microtask, TimerCall>>,
    /// The modules of the page.
    pub modules: Modules,
    /// The page, once there is one.
    pub page: RefCell<Option<Rc<RefCell<Page>>>>,
    /// Every time a script can read, and every timer due time, comes from here.
    pub coarse: Rc<HostCoarse>,
    /// `Math.random`'s state, seeded from the broker's seed.
    rng: Cell<u64>,
    /// Unix milliseconds when it began.
    pub wall_epoch_ms: Cell<i64>,
    /// Bumped at every task and microtask boundary; read by the watchdog.
    pub heartbeat: Arc<Heartbeat>,
    uncaught: RefCell<Vec<String>>,
    uncaught_count: Cell<u64>,
    /// How many scripts may still run into a limit.
    spares: Cell<u32>,
    /// Jobs Boa queued that this host does not run (async and timeout jobs).
    dropped_jobs: Cell<u64>,
    /// Testing only: what `performance.now` returned to script, in nanoseconds.
    #[cfg(feature = "testing")]
    clock_log: RefCell<Vec<u64>>,
}

impl Shared {
    pub fn new(caps: Caps, raw: Rc<dyn RawClock>, seed: u64, heartbeat: Arc<Heartbeat>) -> Self {
        Self {
            core: RefCell::new(LoopCore::new(caps)),
            modules: Modules::default(),
            page: RefCell::new(None),
            coarse: Rc::new(CoarseClock::new(raw, seed)),
            rng: Cell::new(mix(seed ^ RANDOM_DOMAIN)),
            wall_epoch_ms: Cell::new(0),
            heartbeat,
            uncaught: RefCell::new(Vec::new()),
            uncaught_count: Cell::new(0),
            spares: Cell::new(0),
            dropped_jobs: Cell::new(0),
            #[cfg(feature = "testing")]
            clock_log: RefCell::new(Vec::new()),
        }
    }

    /// The coarse time, in nanoseconds.
    pub fn now_ns(&self) -> u64 {
        self.coarse.now_ns()
    }

    /// Unix milliseconds now, as `Date.now()` has it.
    pub fn wall_ms(&self) -> i64 {
        let since = i64::try_from(self.now_ns() / 1_000_000).unwrap_or(i64::MAX);
        self.wall_epoch_ms.get().saturating_add(since)
    }

    /// Wait until the coarse time reaches `target_ns`.
    pub fn wait_until_ns(&self, target_ns: u64) {
        self.coarse.wait_until_ns(target_ns);
    }

    /// The next `Math.random` value in `[0, 1)`: 53 bits of a splitmix64 stream.
    fn next_random(&self) -> f64 {
        let state = self.rng.get().wrapping_add(0x9E37_79B9_7F4A_7C15);
        self.rng.set(state);
        (mix(state) >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Testing only: the values `performance.now` returned, oldest first.
    #[cfg(feature = "testing")]
    pub fn clock_log(&self) -> Vec<u64> {
        self.clock_log.borrow().clone()
    }

    /// See [`crate::HostOptions::spares`].
    pub fn set_spares(&self, spares: u32) {
        self.spares.set(spares);
    }

    /// Look at an error that crossed the native boundary. An engine error (a
    /// runtime limit, or the engine's own panic) is not script's to handle: it
    /// stops script for good here, whatever the script does next. Boa 0.22.0
    /// makes these uncatchable inside the VM already; this does not rely on
    /// that. What it cannot see is an error the engine itself discards before
    /// it reaches a caller (see the limits tests). One script that runs into a limit may
    /// be spared, and ends alone. Returns whether the error was terminal.
    pub fn note_error(&self, error: &JsError) -> bool {
        let Some(engine) = error.as_engine() else {
            return false;
        };
        let spares = self.spares.get();
        if spares > 0 && matches!(engine, EngineError::RuntimeLimit(_)) {
            self.spares.set(spares - 1);
            return false;
        }
        let reason = match engine {
            EngineError::RuntimeLimit(_) => TerminateReason::RuntimeLimit,
            _ => TerminateReason::EnginePanic,
        };
        self.core.borrow_mut().terminate(reason);
        true
    }

    /// An error nobody caught: the page is told, and it is written down unless the page
    /// deals with it. Returns whether it ends script for good.
    pub fn uncaught_error(&self, error: JsError, context: &mut Context) -> bool {
        if self.note_error(&error) {
            return true;
        }
        let said = error.to_string();
        let page = self.page.borrow().clone();
        let handled = page.is_some_and(|page| {
            let thrown = error.into_opaque(context);
            thrown.is_ok_and(|e| crate::dom::events::report(context, &page, e, Some(&said)))
        });
        if !handled {
            self.record_uncaught(said);
        }
        self.terminated()
    }

    pub fn terminated(&self) -> bool {
        self.core.borrow().terminated().is_some()
    }

    fn tell_observers(&self, context: &mut Context) -> JsResult<()> {
        let page = self.page.borrow().clone();
        match page {
            Some(page) => crate::dom::notify(context, &page),
            None => Ok(()),
        }
    }

    /// Do what script put off until it let go: run the scripts it put in the page.
    pub fn settle(&self, context: &mut Context) {
        let page = self.page.borrow().clone();
        if let Some(page) = page
            && let Err(error) = crate::dom::settle(context, &page)
        {
            self.uncaught_error(error, context);
        }
    }

    fn record_uncaught(&self, message: String) {
        self.uncaught_count
            .set(self.uncaught_count.get().saturating_add(1));
        let mut kept = self.uncaught.borrow_mut();
        if kept.len() < MAX_RECORDED_ERRORS {
            kept.push(message);
        }
    }

    pub fn uncaught(&self) -> Vec<String> {
        self.uncaught.borrow().clone()
    }

    pub fn uncaught_count(&self) -> u64 {
        self.uncaught_count.get()
    }

    pub fn dropped_jobs(&self) -> u64 {
        self.dropped_jobs.get()
    }

    /// One microtask checkpoint: drain the queue FIFO, under the budget. An
    /// uncaught error in a job is recorded and the next job still runs (HTML
    /// reports the exception and continues).
    ///
    /// Pages that reach into each other ([`crate::dom`], `kin`) have one queue as far as a
    /// script can tell, so what it left in those of others runs as well.
    pub fn checkpoint(&self, context: &mut Context) {
        self.drain(context);
        if !crate::dom::boa::is_let_reach() {
            return;
        }
        for _ in 0..MAX_ROUNDS {
            if self.terminated() {
                return;
            }
            let all = HOSTS.with(|h| h.borrow().values().cloned().collect::<Vec<_>>());
            let waits = |s: &Rc<Shared>| {
                let own = std::ptr::eq(&raw const **s, &raw const *self);
                !own && !s.terminated() && s.core.borrow().has_microtasks()
            };
            let Some(other) = all.into_iter().find(waits) else {
                return;
            };
            let page = other.page.borrow().clone();
            let number = page.and_then(|p| Some(p.try_borrow().ok()?.number()));
            let Some(number) = number else {
                return;
            };
            let done = crate::dom::boa::over_there(context, number, |ctx| {
                other.drain(ctx);
                Ok(())
            });
            if done.is_err() {
                return;
            }
            self.drain(context);
        }
    }

    fn drain(&self, context: &mut Context) {
        self.core.borrow_mut().begin_checkpoint();
        loop {
            // The borrow ends before the job runs: the job enqueues.
            let next = self.core.borrow_mut().pop_microtask();
            let Some(job) = next else {
                let page = self.page.borrow().clone();
                if let Some(page) = page {
                    crate::dom::refused::notify(context, &page);
                }
                return;
            };
            self.heartbeat.beat();
            let outcome = match job {
                Microtask::Promise(job) => job.call(context),
                Microtask::Generic(job) => job.call(context),
                Microtask::Import(job) => run_at_once(job, context),
                Microtask::Callback(callback) => callback.call(&JsValue::undefined(), &[], context),
                Microtask::Observers => self.tell_observers(context).map(|()| JsValue::undefined()),
            };
            if let Err(error) = outcome
                && self.uncaught_error(error, context)
            {
                return;
            }
            self.settle(context);
        }
    }

    /// Run one timer task's callback, then the microtask checkpoint that
    /// follows every task. `false` if the timer had been cleared.
    pub fn run_timer_task(&self, id: TimerId, context: &mut Context) -> bool {
        let fired = self.core.borrow_mut().begin_timer_task(id);
        let Some(fired) = fired else {
            return false;
        };
        let call = fired.payload;
        self.heartbeat.beat();
        let done = call
            .callback
            .call(&JsValue::undefined(), &call.args, context);
        if let Err(error) = done
            && self.uncaught_error(error, context)
        {
            return true;
        }
        self.settle(context);
        // Microtasks run after the callback and before the timer is re-armed
        // and before the next task, per HTML's "perform a microtask checkpoint"
        // at the end of the task.
        self.checkpoint(context);
        let now = self.now_ns();
        self.core.borrow_mut().finish_timer_task(id, now);
        true
    }
}

impl JobExecutor for Shared {
    fn enqueue_job(self: Rc<Self>, job: Job, _context: &mut Context) {
        // Boa cannot be told "full", so a refused job is dropped inside the
        // core, which also terminates the loop. See `queue`.
        let task = match job {
            Job::PromiseJob(job) => Microtask::Promise(job),
            Job::GenericJob(job) => Microtask::Generic(job),
            // The engine has these only for modules, and they never wait.
            Job::AsyncJob(job) => match self.modules.take_job(job) {
                Some(job) => Microtask::Import(job),
                None => return,
            },
            // Host timeouts and finalization cleanup need an
            // executor this host does not have: `Atomics.waitAsync` needs a
            // `SharedArrayBuffer` (absent). Counted, never run.
            _ => {
                self.dropped_jobs
                    .set(self.dropped_jobs.get().saturating_add(1));
                return;
            }
        };
        self.core.borrow_mut().push_microtask(task);
    }

    fn run_jobs(self: Rc<Self>, context: &mut Context) -> JsResult<()> {
        self.checkpoint(context);
        Ok(())
    }
}

/// Run a job of the engine's that never has to wait for anything.
pub(crate) fn run_at_once(job: NativeAsyncJob, context: &mut Context) -> JsResult<JsValue> {
    let context = RefCell::new(context);
    let job = std::pin::pin!(job.call(&context));
    match job.poll(&mut std::task::Context::from_waker(std::task::Waker::noop())) {
        std::task::Poll::Ready(done) => done,
        std::task::Poll::Pending => Err(JsNativeError::error()
            .with_message("the engine waits for something that does not come")
            .into()),
    }
}

/// An error of a script that others go on after.
pub(crate) fn caught(context: &mut Context, page: &Rc<RefCell<Page>>, error: JsError) {
    let shared = page.borrow().shared.upgrade();
    if let Some(shared) = shared {
        shared.uncaught_error(error, context);
    }
}

/// Write down that a promise was refused and that the page has nothing to say to it.
pub(crate) fn refused(page: &Rc<RefCell<Page>>, said: String) {
    let shared = page.borrow().shared.upgrade();
    if let Some(shared) = shared {
        shared.record_uncaught(said);
    }
}

/// Run what is waiting, between two of the page's listeners.
pub(crate) fn checkpoint(context: &mut Context, page: &Rc<RefCell<Page>>) {
    let shared = page.borrow().shared.upgrade();
    if let Some(shared) = shared {
        shared.settle(context);
        shared.checkpoint(context);
    }
}

/// Run something of the engine's own after some time.
pub(crate) fn after(page: &Rc<RefCell<Page>>, delay_ms: u64, callback: JsObject) {
    let shared = page.borrow().shared.upgrade();
    if let Some(shared) = shared {
        let now = shared.now_ns();
        let call = TimerCall {
            callback,
            args: Vec::new(),
        };
        shared
            .core
            .borrow_mut()
            .add_timer(now, delay_ms, false, call);
    }
}

/// As [`after`], for something of ours.
pub(crate) fn later(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    delay_ms: u64,
    f: impl Fn(&mut Context, &Rc<RefCell<Page>>) -> JsResult<()> + Copy + 'static,
) {
    let f = NativeFunction::from_copy_closure(move |_, _, ctx| {
        let page = crate::dom::boa::host_of::<Page>(ctx)?;
        f(ctx, &page)?;
        Ok(JsValue::undefined())
    });
    let f = FunctionObjectBuilder::new(ctx.realm(), f).build();
    after(page, delay_ms, f.into());
}

/// Call a function of the page's as a task.
pub(crate) fn tell_later(page: &Rc<RefCell<Page>>, callback: JsObject, args: Vec<JsValue>) {
    let shared = page.borrow().shared.upgrade();
    if let Some(shared) = shared {
        shared
            .core
            .borrow_mut()
            .add_task(TimerCall { callback, args });
    }
}

/// Run something of ours as a task, with nothing in between that keeps it back.
pub(crate) fn as_a_task(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    f: impl Fn(&mut Context, &Rc<RefCell<Page>>) -> JsResult<()> + Copy + 'static,
) {
    let f = NativeFunction::from_copy_closure(move |_, _, ctx| {
        let page = crate::dom::boa::host_of::<Page>(ctx)?;
        f(ctx, &page)?;
        Ok(JsValue::undefined())
    });
    let callback = FunctionObjectBuilder::new(ctx.realm(), f).build().into();
    tell_later(page, callback, Vec::new());
}

/// Once everything before it is done.
pub(crate) fn soon(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    f: impl Fn(&mut Context, &Rc<RefCell<Page>>) -> JsResult<()> + Copy + 'static,
) {
    later(ctx, page, 0, f);
}

/// Tell the observers once script is done.
pub(crate) fn notify_soon(page: &Rc<RefCell<Page>>) {
    let shared = page.borrow().shared.upgrade();
    if let Some(shared) = shared {
        shared
            .core
            .borrow_mut()
            .push_microtask(Microtask::Observers);
    }
}

// ---- the registry ---------------------------------------------------------

thread_local! {
    static HOSTS: RefCell<HashMap<u64, Rc<Shared>>> = RefCell::new(HashMap::new());
    static NEXT_HOST: Cell<u64> = const { Cell::new(1) };
}

/// Register a host's shared state; returns the number native functions capture.
pub(crate) fn register(shared: Rc<Shared>) -> u64 {
    let id = NEXT_HOST.with(|n| {
        let id = n.get();
        n.set(id.saturating_add(1));
        id
    });
    HOSTS.with(|h| h.borrow_mut().insert(id, shared));
    id
}

/// Forget a host. Its functions, if script still holds them, then do nothing.
pub(crate) fn unregister(id: u64) {
    HOSTS.with(|h| h.borrow_mut().remove(&id));
}

pub(crate) fn lookup(id: u64) -> Option<Rc<Shared>> {
    HOSTS.with(|h| h.borrow().get(&id).cloned())
}

// ---- host functions -------------------------------------------------------

/// Define the timer functions on the global object.
pub(crate) fn install(context: &mut Context, host: u64) -> JsResult<()> {
    let timer = |repeat: bool| {
        // `Copy` closures only: see the module documentation.
        NativeFunction::from_copy_closure(move |_this, args, ctx| {
            set_timer(host, repeat, args, ctx)
        })
    };
    context.register_global_builtin_callable(js_string!("setTimeout"), 1, timer(false))?;
    context.register_global_builtin_callable(js_string!("setInterval"), 1, timer(true))?;
    let clear =
        NativeFunction::from_copy_closure(move |_this, args, ctx| clear_timer(host, args, ctx));
    context.register_global_builtin_callable(js_string!("clearTimeout"), 1, clear.clone())?;
    context.register_global_builtin_callable(js_string!("clearInterval"), 1, clear)?;
    context.register_global_builtin_callable(
        js_string!("queueMicrotask"),
        1,
        NativeFunction::from_copy_closure(move |_this, args, _ctx| queue_microtask(host, args)),
    )?;
    install_performance(context, host)?;
    install_capture(context)?;
    install_random(context, host)
}

/// `Error.captureStackTrace(object)`: the object gets a `stack` that says where the script
/// is, as an error does that is made here.
fn install_capture(context: &mut Context) -> JsResult<()> {
    let capture = NativeFunction::from_copy_closure(|_this, args, ctx| {
        let Some(to) = args.first().and_then(JsValue::as_object) else {
            let why = JsNativeError::typ().with_message("that is no object");
            return Err(why.into());
        };
        let made = ctx.intrinsics().constructors().error().constructor();
        let error = made.construct(&[], None, ctx)?;
        let said = error.get(js_string!("stack"), ctx)?;
        let said = said.to_string(ctx)?.to_std_string_escaped();
        let lines = said.split_once('\n').map_or("", |(_, rest)| rest);
        // What it says of itself comes first, where it says anything.
        let mut first = String::from("Error");
        let name = to.get(js_string!("name"), ctx)?;
        if !name.is_undefined() {
            first = name.to_string(ctx)?.to_std_string_escaped();
        }
        let message = to.get(js_string!("message"), ctx)?;
        if !message.is_undefined() {
            let message = message.to_string(ctx)?.to_std_string_escaped();
            if !message.is_empty() {
                first = format!("{first}: {message}");
            }
        }
        let stack = PropertyDescriptor::builder()
            .value(JsString::from(format!("{first}\n{lines}")))
            .writable(true)
            .enumerable(false)
            .configurable(true);
        to.define_property_or_throw(js_string!("stack"), stack, ctx)?;
        Ok(JsValue::undefined())
    });
    let capture = FunctionObjectBuilder::new(context.realm(), capture)
        .name(js_string!("captureStackTrace"))
        .length(2)
        .build();
    let error = context.intrinsics().constructors().error().constructor();
    let capture = PropertyDescriptor::builder()
        .value(capture)
        .writable(true)
        .enumerable(false)
        .configurable(true);
    error.define_property_or_throw(js_string!("captureStackTrace"), capture, context)?;
    Ok(())
}

/// `performance.now()`: milliseconds on the coarse clock since the host began.
fn install_performance(context: &mut Context, host: u64) -> JsResult<()> {
    let now = NativeFunction::from_copy_closure(move |_this, _args, _ctx| performance_now(host));
    let performance = ObjectInitializer::new(context)
        .function(now, js_string!("now"), 0)
        .build();
    context.register_global_property(
        js_string!("performance"),
        performance,
        Attribute::WRITABLE | Attribute::CONFIGURABLE,
    )
}

fn performance_now(host: u64) -> JsResult<JsValue> {
    let Some(shared) = lookup(host) else {
        return Ok(JsValue::from(0.0));
    };
    let nanos = shared.now_ns();
    #[cfg(feature = "testing")]
    {
        let mut log = shared.clock_log.borrow_mut();
        if log.len() < MAX_CLOCK_LOG {
            log.push(nanos);
        }
    }
    // Converted to a float only here, after the native value has been logged:
    // 0.1 ms is not exact in binary, so a test asserts on the nanoseconds.
    Ok(JsValue::from(nanos as f64 / 1_000_000.0))
}

/// Replace `Math.random`. Boa's calls `rand` directly and cannot be seeded; ours
/// draws from the broker's seed, which also makes runs reproducible.
fn install_random(context: &mut Context, host: u64) -> JsResult<()> {
    let random = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_copy_closure(move |_this, _args, _ctx| {
            Ok(JsValue::from(
                lookup(host).map_or(0.0, |shared| shared.next_random()),
            ))
        }),
    )
    .name(js_string!("random"))
    .length(0)
    .build();
    let math = context.global_object().get(js_string!("Math"), context)?;
    let Some(math) = math.as_object() else {
        return Err(JsNativeError::typ()
            .with_message("Math is not an object")
            .into());
    };
    math.set(js_string!("random"), random, true, context)?;
    Ok(())
}

/// Boa's `Clock`, over the coarse clock, so that the engine's own time reads
/// (`Date.now`, `Atomics` timeouts) are coarse too.
///
/// `Date.now()` is millisecond resolution already; it is the host's wall-clock
/// epoch at start plus the coarse time elapsed, floored to milliseconds, so it
/// is never finer than the coarse clock and never goes backward.
pub(crate) struct BoaClock {
    pub coarse: Rc<HostCoarse>,
    pub wall_epoch_ms: i64,
}

impl Clock for BoaClock {
    fn now(&self) -> JsInstant {
        let nanos = self.coarse.now_ns();
        JsInstant::new(nanos / 1_000_000_000, (nanos % 1_000_000_000) as u32)
    }

    fn system_time_millis(&self) -> i64 {
        let elapsed_ms = i64::try_from(self.coarse.now_ns() / 1_000_000).unwrap_or(i64::MAX);
        self.wall_epoch_ms.saturating_add(elapsed_ms)
    }
}

fn not_callable(name: &str) -> boa_engine::JsError {
    JsNativeError::typ()
        .with_message(format!("{name}: the callback is not a function"))
        .into()
}

/// WebIDL `long` conversion as HTML's timers use it. `setTimeout`'s timeout is
/// an unannotated `long` (no `[Clamp]`, no `[EnforceRange]`), so the conversion
/// is `ToInt32`: modulo 2^32, with NaN and the infinities becoming zero. Then
/// the timer initialisation steps turn a negative into zero. So `2**31` is
/// zero, not "as long as possible" (found by the Phase 10 fixture table; this
/// function used to clamp to the 32-bit ceiling). The result is never above
/// `i32::MAX`, which is the queue's own ceiling.
fn delay_ms(value: &JsValue, context: &mut Context) -> JsResult<u64> {
    let long = value.to_i32(context)?;
    Ok(u64::try_from(long).unwrap_or(0))
}

/// What a timer is to do that was given as text, as old pages have it, or as anything else
/// (HTML: "run steps after a timeout" with a handler that is a string). A page whose policy lets
/// no text be run is told so when it is due.
fn text_as_function(handler: &JsValue, context: &mut Context) -> JsResult<JsObject> {
    let run = NativeFunction::from_copy_closure_with_captures(
        |_, _, text: &JsString, context| {
            let (hooks, realm) = (context.host_hooks(), context.realm().clone());
            hooks.ensure_can_compile_strings(realm, &[], text, false, context)?;
            let text = text.to_std_string_lossy();
            context.eval(boa_engine::Source::from_bytes(&text))
        },
        handler.to_string(context)?,
    );
    let made = boa_engine::object::FunctionObjectBuilder::new(context.realm(), run).build();
    Ok(made.into())
}

fn set_timer(
    host: u64,
    repeat: bool,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let callback = match args.get_or_undefined(0).as_callable() {
        Some(f) => f,
        None => text_as_function(args.get_or_undefined(0), context)?,
    };
    let delay = delay_ms(args.get_or_undefined(1), context)?;
    let extra = args.get(2..).unwrap_or_default().to_vec();
    let Some(shared) = lookup(host) else {
        return Ok(JsValue::from(0));
    };
    let now = shared.now_ns();
    let id = shared.core.borrow_mut().add_timer(
        now,
        delay,
        repeat,
        TimerCall {
            callback,
            args: extra,
        },
    );
    // Zero means "no timer": the loop was terminated, or this call hit the cap.
    Ok(JsValue::from(id.map_or(0.0, |id| id as f64)))
}

fn clear_timer(host: u64, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = args.get_or_undefined(0);
    if handle.is_undefined() || handle.is_null() {
        return Ok(JsValue::undefined());
    }
    let number = handle.to_number(context)?;
    if number.is_finite()
        && number >= 1.0
        && number < u64::MAX as f64
        && let Some(shared) = lookup(host)
    {
        shared.core.borrow_mut().clear_timer(number as u64);
    }
    Ok(JsValue::undefined())
}

fn queue_microtask(host: u64, args: &[JsValue]) -> JsResult<JsValue> {
    let callback = args
        .get_or_undefined(0)
        .as_callable()
        .ok_or_else(|| not_callable("queueMicrotask"))?;
    if let Some(shared) = lookup(host) {
        shared
            .core
            .borrow_mut()
            .push_microtask(Microtask::Callback(callback));
    }
    Ok(JsValue::undefined())
}

/// Turn the next due task (if any) into work: promote what is due, then pop.
pub(crate) fn next_task(shared: &Shared) -> Option<Task> {
    let now = shared.now_ns();
    let mut core = shared.core.borrow_mut();
    core.promote_due(now);
    core.pop_task()
}
