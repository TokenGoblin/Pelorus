//! What a page asks of the browser that has one answer for every site and reader: whether
//! it may do what is not to be had here, how much it may keep, how the screen is turned. And
//! work that a page puts off (`scheduler`).

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::JsPromise;
use boa_engine::property::Attribute;
use boa_engine::{Context, JsNativeError, JsResult, JsString, JsValue, js_string};

use super::host::{self, rt};
use super::things::Thing;
use super::{H, Page, R, boa, from_key, key};

/// What there may be a permission for (Permissions registry). There is a `TypeError` for
/// anything else.
const KNOWN: [&str; 21] = [
    "geolocation",
    "notifications",
    "push",
    "midi",
    "camera",
    "microphone",
    "speaker-selection",
    "background-fetch",
    "background-sync",
    "periodic-background-sync",
    "persistent-storage",
    "ambient-light-sensor",
    "accelerometer",
    "gyroscope",
    "magnetometer",
    "clipboard-read",
    "clipboard-write",
    "screen-wake-lock",
    "storage-access",
    "window-management",
    "local-fonts",
];

/// How much every site is told that it may keep, in bytes. What a site keeps is counted
/// elsewhere, and is less.
const QUOTA: f64 = 1_073_741_824.0;

/// How long a press lasts for what asks for one, in milliseconds.
const PRESSED: f64 = 5000.0;

/// Work that a page put off.
pub(crate) struct Chore {
    number: u32,
    /// What to do, what to call with what comes of it, and what if it goes wrong. No work
    /// is one that only waits.
    work: Option<u64>,
    good: u64,
    bad: u64,
    /// `AbortSignal`.
    signal: Option<u64>,
}

impl Chore {
    pub fn held(&self, held: &mut dyn FnMut(u64)) {
        held(self.good);
        held(self.bad);
        self.work
            .iter()
            .chain(&self.signal)
            .for_each(|id| held(*id));
    }
}

impl Page {
    /// The one thing of this interface.
    pub(crate) fn single<T>(&mut self, interface: &'static str) -> H<T> {
        let at = match self.singles.get(interface) {
            Some(at) => *at,
            None => {
                let at = self.things.add(Thing::Single(interface));
                self.singles.insert(interface, at);
                at
            }
        };
        from_key(at)
    }

    /// The reader pressed something.
    pub(crate) fn note_press(&mut self) {
        self.pressed_at = Some((self.now_ms)());
    }
}

impl host::ScreenOrientationHost for Page {
    // The window counts, as it does for the size of the screen.
    fn r#type(&mut self, _: H<host::ScreenOrientation>) -> R<String> {
        let sight = self.outside.sight();
        let is_wide = sight.width >= sight.height;
        Ok(if is_wide {
            "landscape-primary"
        } else {
            "portrait-primary"
        }
        .to_owned())
    }

    fn angle(&mut self, _: H<host::ScreenOrientation>) -> R<u16> {
        Ok(0)
    }

    fn unlock(&mut self, _: H<host::ScreenOrientation>) -> R<()> {
        Ok(())
    }
}

impl host::PermissionStatusHost for Page {
    fn state(&mut self, _: H<host::PermissionStatus>) -> R<String> {
        Ok("denied".to_owned())
    }

    fn name(&mut self, this: H<host::PermissionStatus>) -> R<String> {
        match self.things.get(key(this)) {
            Some(Thing::Permission(name)) => Ok((*name).to_owned()),
            _ => Err(rt::HostError::Stale),
        }
    }
}

impl Page {
    fn notice(&self, of: H<host::Notification>, which: usize) -> R<String> {
        match self.things.get(key(of)) {
            Some(Thing::Notice(said)) => Ok(said.get(which).cloned().unwrap_or_default()),
            _ => Err(rt::HostError::Stale),
        }
    }
}

impl host::NotificationHost for Page {
    fn permission(&mut self) -> R<String> {
        Ok("denied".to_owned())
    }

    fn max_actions(&mut self) -> R<u32> {
        Ok(0)
    }

    fn title(&mut self, this: H<host::Notification>) -> R<String> {
        self.notice(this, 0)
    }

    fn body(&mut self, this: H<host::Notification>) -> R<String> {
        self.notice(this, 1)
    }

    fn tag(&mut self, this: H<host::Notification>) -> R<String> {
        self.notice(this, 2)
    }

    fn close(&mut self, _: H<host::Notification>) -> R<()> {
        Ok(())
    }
}

impl host::GeolocationHost for Page {
    // Nothing is watched, so there is nothing to stop.
    fn clear_watch(&mut self, _: H<host::Geolocation>, _: i32) -> R<()> {
        Ok(())
    }
}

impl host::GeolocationPositionErrorHost for Page {
    fn code(&mut self, _: H<host::GeolocationPositionError>) -> R<u16> {
        Ok(host::GeolocationPositionError::PERMISSION_DENIED)
    }

    fn message(&mut self, _: H<host::GeolocationPositionError>) -> R<String> {
        Ok("No site is told where the reader is".to_owned())
    }
}

impl host::UserActivationHost for Page {
    fn has_been_active(&mut self, _: H<host::UserActivation>) -> R<bool> {
        Ok(self.pressed_at.is_some())
    }

    fn is_active(&mut self, _: H<host::UserActivation>) -> R<bool> {
        Ok(self.is_pressed())
    }
}

impl Page {
    /// The reader pressed something in the page just now.
    pub(super) fn is_pressed(&self) -> bool {
        let now = (self.now_ms)();
        self.pressed_at.is_some_and(|at| now - at < PRESSED)
    }
}

fn soon(ctx: &mut Context, value: impl Into<JsValue>) -> JsResult<JsValue> {
    let value: JsValue = value.into();
    Ok(JsPromise::resolve(value, ctx)?.into())
}

pub(super) fn refused(ctx: &mut Context, name: &str, why: &str) -> JsResult<JsValue> {
    let why = boa::dom_exception(ctx, name, why);
    Ok(JsPromise::reject(why, ctx)?.into())
}

/// A promise that is broken with a `TypeError`.
pub(super) fn denied(ctx: &mut Context, why: &'static str) -> JsResult<JsValue> {
    let why = JsNativeError::typ().with_message(why);
    Ok(JsPromise::reject(why, ctx)?.into())
}

/// `navigator.permissions.query()`.
pub(super) fn query(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    asked: &JsValue,
) -> JsResult<JsValue> {
    let name = match asked.as_object() {
        Some(o) => o.get(js_string!("name"), ctx)?.to_string(ctx)?,
        None => JsString::default(),
    };
    let name = name.to_std_string_lossy();
    let Some(name) = KNOWN.iter().find(|n| **n == name) else {
        return denied(ctx, "there is no such permission");
    };
    let status: H<host::PermissionStatus> =
        from_key(page.borrow_mut().things.add(Thing::Permission(name)));
    let status = boa::wrap::<Page, _>(ctx, "PermissionStatus", status)?;
    soon(ctx, status)
}

/// `new Notification(title)`: it is not shown, and hears so.
pub(super) fn notify(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    title: String,
    options: host::NotificationOptions,
) -> H<host::Notification> {
    let said = [title, options.body, options.tag];
    let at = page.borrow_mut().things.add(Thing::Notice(said));
    crate::runtime::as_a_task(ctx, page, move |ctx, page| {
        let error = super::events::Fired::plain("error");
        super::events::fire(ctx, page, at, &error, false).map(|_| ())
    });
    from_key(at)
}

/// `Notification.requestPermission()`: the reader hears nothing of it.
pub(super) fn may_notify(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    tell: &JsValue,
) -> JsResult<JsValue> {
    let answer: JsValue = js_string!("denied").into();
    if let Some(f) = tell.as_object().filter(|f| f.is_callable()) {
        crate::runtime::tell_later(page, f.clone(), vec![answer.clone()]);
    }
    soon(ctx, answer)
}

/// `navigator.geolocation.getCurrentPosition(found, failed)` and `watchPosition`: no site is
/// told where the reader is.
pub(super) fn where_is_it(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    found: &JsValue,
    failed: &JsValue,
) -> JsResult<()> {
    let is_function = |v: &JsValue| v.as_object().is_some_and(|f| f.is_callable());
    if !is_function(found) || !(failed.is_null_or_undefined() || is_function(failed)) {
        return Err(JsNativeError::typ()
            .with_message("a function is needed here")
            .into());
    }
    if let Some(f) = failed.as_object() {
        let error: H<host::GeolocationPositionError> =
            page.borrow_mut().single("GeolocationPositionError");
        let error = boa::wrap::<Page, _>(ctx, "GeolocationPositionError", error)?;
        crate::runtime::tell_later(page, f.clone(), vec![error]);
    }
    Ok(())
}

/// `navigator.storage.persisted()` and `persist()`: nothing is kept for longer than the
/// reader wants.
pub(super) fn persists(ctx: &mut Context) -> JsResult<JsValue> {
    soon(ctx, false)
}

/// `navigator.storage.estimate()`.
pub(super) fn estimate(ctx: &mut Context) -> JsResult<JsValue> {
    let said = ObjectInitializer::new(ctx)
        .property(js_string!("quota"), QUOTA, Attribute::all())
        .property(js_string!("usage"), 0, Attribute::all())
        .build();
    soon(ctx, said)
}

/// `document.hasStorageAccess()`, and `requestStorageAccess()`. What a page keeps in a page
/// of another site is apart from what it keeps in its own (invariant 2), which is not to be
/// changed by asking.
pub(super) fn stored(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    wants: bool,
) -> JsResult<JsValue> {
    let own = {
        let mut p = page.borrow_mut();
        let same = match p.window_at_top() {
            host::WindowOrFramedWindow::Window(_) => true,
            host::WindowOrFramedWindow::FramedWindow(w) => {
                p.reach_by(w.index(), w.generation().get()).is_some()
            }
        };
        p.stores.is_some() && same
    };
    match (wants, own) {
        (false, own) => soon(ctx, own),
        (true, true) => soon(ctx, JsValue::undefined()),
        (true, false) => refused(ctx, "NotAllowedError", "what it keeps here stays apart"),
    }
}

/// `scheduler.postTask()`, and `scheduler.yield()` for no work.
pub(super) fn post(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    work: Option<&JsValue>,
    options: &JsValue,
) -> JsResult<JsValue> {
    if work.is_some_and(|w| !w.is_callable()) {
        let why = JsNativeError::typ().with_message("a task is a function");
        return Err(why.into());
    }
    let (mut wait, mut signal) = (0.0, None);
    if let Some(o) = options.as_object() {
        let delay = o.get(js_string!("delay"), ctx)?;
        if !delay.is_undefined() {
            wait = delay.to_number(ctx)?.max(0.0);
        }
        let s = o.get(js_string!("signal"), ctx)?;
        if s.is_object() {
            signal = Some(boa::keep(ctx, &s)?);
        }
    }
    let (promise, f) = JsPromise::new_pending(ctx);
    let work = work.map(|w| boa::keep(ctx, w)).transpose()?;
    let (good, bad) = (
        boa::keep(ctx, &f.resolve.into())?,
        boa::keep(ctx, &f.reject.into())?,
    );
    let number = {
        let mut p = page.borrow_mut();
        p.next_frame = p.next_frame.wrapping_add(1).max(1);
        let number = p.next_frame;
        p.chores.push(Chore {
            number,
            work,
            good,
            bad,
            signal,
        });
        number
    };
    // One that cannot be said in milliseconds waits for as long as can be.
    crate::runtime::later(ctx, page, wait as u64, move |ctx, page| {
        do_it(ctx, page, number)
    });
    Ok(promise.into())
}

fn do_it(ctx: &mut Context, page: &Rc<RefCell<Page>>, number: u32) -> JsResult<()> {
    let chore = {
        let mut p = page.borrow_mut();
        let Some(at) = p.chores.iter().position(|c| c.number == number) else {
            return Ok(());
        };
        p.chores.remove(at)
    };
    // All of them, before anything runs that may let go of them.
    let [work, signal] = [chore.work, chore.signal].map(|id| id.map(|id| boa::kept_value(ctx, id)));
    let (work, signal) = (work.transpose()?, signal.transpose()?);
    let (good, bad) = (
        boa::kept_value(ctx, chore.good)?,
        boa::kept_value(ctx, chore.bad)?,
    );
    let stopped = match signal.as_ref().and_then(JsValue::as_object) {
        Some(s) if s.get(js_string!("aborted"), ctx)?.to_boolean() => {
            Some(s.get(js_string!("reason"), ctx)?)
        }
        _ => None,
    };
    let none = JsValue::undefined();
    let (tell, what) = match (stopped, work.as_ref().and_then(JsValue::as_object)) {
        (Some(why), _) => (bad, why),
        (None, None) => (good, none.clone()),
        (None, Some(f)) => match f.call(&none, &[], ctx) {
            Ok(v) => (good, v),
            Err(e) => (bad, e.into_opaque(ctx)?),
        },
    };
    if let Some(f) = tell.as_object() {
        f.call(&none, &[what], ctx)?;
    }
    Ok(())
}
