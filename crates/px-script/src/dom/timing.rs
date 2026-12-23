//! `performance` and `PerformanceObserver`: the marks a page makes for itself, and when it
//! was opened. It is on the coarse clock, and says nothing of what was fetched.

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::object::ObjectInitializer;
use boa_engine::property::Attribute;
use boa_engine::{Context, JsResult, JsString, JsValue};

use super::host::{
    self, Performance, PerformanceEntry, PerformanceMark, PerformanceMeasure,
    PerformanceNavigationTiming, PerformanceObserver, PerformanceObserverEntryList,
    PerformanceTiming, rt,
};
use super::things::{self, Thing};
use super::{H, Key, Kind, Page, R, boa, dom, from_key, key};

/// The kinds of what is told, in the order of the alphabet.
const TYPES: &[&str] = &["mark", "measure", "navigation"];

/// Most marks and measures that are kept. A page that makes more without ever looking at
/// them loses the oldest.
const MOST: usize = 10_000;

/// Something that happened, and when.
#[derive(Debug)]
pub(crate) struct Timed {
    name: String,
    kind: &'static str,
    start: f64,
    duration: f64,
    detail: rt::ScriptValue,
}

/// When the page was where, in milliseconds since it was opened; 0 for not yet.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Steps {
    pub read: f64,
    pub told: (f64, f64),
    pub whole: f64,
    pub loaded: (f64, f64),
}

/// What a page has marked, and who wants to be told of it.
#[derive(Default)]
pub(crate) struct Timeline {
    all: std::collections::VecDeque<Rc<Timed>>,
    watchers: Vec<Key>,
    pub steps: Steps,
    /// They are to be told already.
    asked: bool,
}

/// A `PerformanceObserver`.
pub(crate) struct Watcher {
    callback: u64,
    of: Vec<&'static str>,
    /// It was asked for by `entryTypes`, or by `type`, which add up.
    listed: Option<bool>,
    waiting: Vec<Rc<Timed>>,
}

impl Timed {
    pub fn held(&self, held: &mut dyn FnMut(u64)) {
        things::value_held(&self.detail, held);
    }

    pub fn interface(&self) -> &'static str {
        match self.kind {
            "mark" => "PerformanceMark",
            "measure" => "PerformanceMeasure",
            _ => "PerformanceNavigationTiming",
        }
    }
}

impl Watcher {
    pub fn held(&self, held: &mut dyn FnMut(u64)) {
        held(self.callback);
        self.waiting.iter().for_each(|t| t.held(held));
    }
}

impl Timeline {
    pub fn held(&self, held: &mut dyn FnMut(u64)) {
        self.all.iter().for_each(|t| t.held(held));
    }
}

fn picked(all: Vec<Rc<Timed>>, name: Option<&str>, kind: Option<&str>) -> Vec<Rc<Timed>> {
    let mut all: Vec<Rc<Timed>> = all
        .into_iter()
        .filter(|t| name.is_none_or(|n| n == t.name) && kind.is_none_or(|k| k == t.kind))
        .collect();
    all.sort_by(|a, b| a.start.total_cmp(&b.start));
    all
}

impl Page {
    /// The page as something that happened: how it came to be.
    fn own_entry(&self) -> Rc<Timed> {
        Rc::new(Timed {
            name: self.address.clone(),
            kind: "navigation",
            start: 0.0,
            duration: self.timeline.steps.loaded.1,
            detail: rt::ScriptValue::Null,
        })
    }

    fn all_entries(&self) -> Vec<Rc<Timed>> {
        let own = std::iter::once(self.own_entry());
        own.chain(self.timeline.all.iter().cloned()).collect()
    }

    fn show<T>(&mut self, all: Vec<Rc<Timed>>) -> Vec<H<T>> {
        let add = |t| from_key(self.things.add(Thing::Timed(t)));
        all.into_iter().map(add).collect()
    }

    fn timed<T>(&self, this: H<T>) -> R<&Rc<Timed>> {
        match self.things.get(key(this)) {
            Some(Thing::Timed(t)) => Ok(t),
            _ => Err(rt::HostError::Stale),
        }
    }

    /// Put something in the list, and tell those that want to know.
    fn happened(&mut self, new: Rc<Timed>) {
        let mut any = false;
        for at in self.timeline.watchers.clone() {
            if let Some(Thing::Watcher(w)) = self.things.get_mut(at)
                && w.of.contains(&new.kind)
                && w.waiting.len() < MOST
            {
                w.waiting.push(Rc::clone(&new));
                any = true;
            }
        }
        self.timeline.all.push_back(new);
        if self.timeline.all.len() > MOST {
            self.timeline.all.pop_front();
        }
        if any {
            self.tell_watchers();
        }
    }

    fn tell_watchers(&mut self) {
        if !std::mem::replace(&mut self.timeline.asked, true) {
            self.later(super::Due::Timings);
        }
    }

    /// The page is read, or whole, or has been told of it.
    pub(crate) fn at_step(&mut self, set: impl FnOnce(&mut Steps, f64)) {
        let now = (self.now_ms)();
        set(&mut self.timeline.steps, now);
        if self.timeline.steps.loaded.1 == 0.0 {
            return;
        }
        let own = self.own_entry();
        let mut any = false;
        for at in self.timeline.watchers.clone() {
            if let Some(Thing::Watcher(w)) = self.things.get_mut(at)
                && w.of.contains(&own.kind)
            {
                w.waiting.push(Rc::clone(&own));
                any = true;
            }
        }
        if any {
            self.tell_watchers();
        }
    }

    /// The time of a mark, or of a step of the page's coming.
    fn time_of(&self, name: &str) -> R<f64> {
        let mut marks = self.timeline.all.iter().rev();
        if let Some(t) = marks.find(|t| t.kind == "mark" && t.name == name) {
            return Ok(t.start);
        }
        let s = &self.timeline.steps;
        Ok(match name {
            "navigationStart" | "fetchStart" | "requestStart" | "responseStart" | "responseEnd"
            | "domLoading" => 0.0,
            "domInteractive" => s.read,
            "domContentLoadedEventStart" => s.told.0,
            "domContentLoadedEventEnd" => s.told.1,
            "domComplete" => s.whole,
            "loadEventStart" => s.loaded.0,
            "loadEventEnd" => s.loaded.1,
            _ => return dom("SyntaxError", &format!("there is no mark '{name}'")),
        })
    }

    fn when(&self, at: host::DomStringOrDouble) -> R<f64> {
        match at {
            host::DomStringOrDouble::DomString(name) => self.time_of(&name),
            host::DomStringOrDouble::Double(at) if at < 0.0 => {
                Err(rt::HostError::Type("a time cannot be negative".to_owned()))
            }
            host::DomStringOrDouble::Double(at) => Ok(at),
        }
    }

    fn new_mark(&self, name: String, o: host::PerformanceMarkOptions) -> R<Rc<Timed>> {
        let start = o.start_time.unwrap_or_else(|| (self.now_ms)());
        if start < 0.0 {
            return Err(rt::HostError::Type("a time cannot be negative".to_owned()));
        }
        Ok(Rc::new(Timed {
            name,
            kind: "mark",
            start,
            duration: 0.0,
            detail: detail(o.detail),
        }))
    }

    fn clear(&mut self, kind: &str, name: Option<&str>) {
        let gone = |t: &Rc<Timed>| t.kind == kind && name.is_none_or(|n| n == t.name);
        self.timeline.all.retain(|t| !gone(t));
    }

    fn watcher(&mut self, this: H<PerformanceObserver>) -> R<&mut Watcher> {
        match self.things.get_mut(key(this)) {
            Some(Thing::Watcher(w)) => Ok(w),
            _ => Err(rt::HostError::Stale),
        }
    }

    fn told_of(&self, this: H<PerformanceObserverEntryList>) -> R<Vec<Rc<Timed>>> {
        match self.things.get(key(this)) {
            Some(Thing::Told(all)) => Ok(all.clone()),
            _ => Err(rt::HostError::Stale),
        }
    }
}

fn detail(given: Option<rt::ScriptValue>) -> rt::ScriptValue {
    match given {
        None | Some(rt::ScriptValue::Undefined) => rt::ScriptValue::Null,
        Some(v) => v,
    }
}

/// Tell the watchers what has happened.
pub(crate) fn tell(ctx: &mut Context, page: &Rc<RefCell<Page>>) -> JsResult<()> {
    let watchers = {
        let mut p = page.borrow_mut();
        p.timeline.asked = false;
        p.timeline.watchers.clone()
    };
    for at in watchers {
        let (callback, list) = {
            let mut p = page.borrow_mut();
            let Some(Thing::Watcher(w)) = p.things.get_mut(at) else {
                continue;
            };
            if w.waiting.is_empty() {
                continue;
            }
            let all = std::mem::take(&mut w.waiting);
            (w.callback, p.things.add(Thing::Told(all)))
        };
        let this = boa::wrap::<Page, ()>(ctx, "PerformanceObserver", from_key(at))?;
        let list = boa::wrap::<Page, ()>(ctx, "PerformanceObserverEntryList", from_key(list))?;
        if let Some(f) = boa::kept_value(ctx, callback)?.as_object()
            && let Err(e) = f.call(&this, &[list, this.clone()], ctx)
        {
            let e = e.into_opaque(ctx)?;
            super::events::report(ctx, page, e);
        }
    }
    Ok(())
}

/// `entry.toJSON()`.
pub(crate) fn to_json(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<PerformanceEntry>,
) -> JsResult<JsValue> {
    let found = page.borrow().timed(this).map(Rc::clone);
    let t = found.map_err(|e| boa::host_error(ctx, e))?;
    let detail = boa::script_value(ctx, t.detail.clone())?;
    let mut o = ObjectInitializer::new(ctx);
    for (name, value) in [
        ("name", JsValue::from(JsString::from(t.name.as_str()))),
        ("entryType", JsValue::from(JsString::from(t.kind))),
        ("startTime", JsValue::from(t.start)),
        ("duration", JsValue::from(t.duration)),
        ("detail", detail),
    ] {
        o.property(JsString::from(name), value, Attribute::all());
    }
    Ok(o.build().into())
}

impl host::PerformanceHost for Page {
    fn now(&mut self, _: H<Performance>) -> R<f64> {
        Ok((self.now_ms)())
    }

    fn time_origin(&mut self, _: H<Performance>) -> R<f64> {
        Ok(self.time_now() as f64 - (self.now_ms)().floor())
    }

    fn timing(&mut self, _: H<Performance>) -> R<H<PerformanceTiming>> {
        Ok(Kind::Timing.only())
    }

    fn navigation(&mut self, _: H<Performance>) -> R<H<host::PerformanceNavigation>> {
        Ok(Kind::Coming.only())
    }

    fn get_entries(&mut self, _: H<Performance>) -> R<Vec<H<PerformanceEntry>>> {
        let all = picked(self.all_entries(), None, None);
        Ok(self.show(all))
    }

    fn get_entries_by_type(
        &mut self,
        _: H<Performance>,
        kind: String,
    ) -> R<Vec<H<PerformanceEntry>>> {
        let all = picked(self.all_entries(), None, Some(&kind));
        Ok(self.show(all))
    }

    fn get_entries_by_name(
        &mut self,
        _: H<Performance>,
        name: String,
        kind: Option<String>,
    ) -> R<Vec<H<PerformanceEntry>>> {
        let all = picked(self.all_entries(), Some(&name), kind.as_deref());
        Ok(self.show(all))
    }

    fn mark(
        &mut self,
        _: H<Performance>,
        name: String,
        o: host::PerformanceMarkOptions,
    ) -> R<H<PerformanceMark>> {
        let new = self.new_mark(name, o)?;
        self.happened(Rc::clone(&new));
        Ok(from_key(self.things.add(Thing::Timed(new))))
    }

    fn clear_marks(&mut self, _: H<Performance>, name: Option<String>) -> R<()> {
        self.clear("mark", name.as_deref());
        Ok(())
    }

    fn measure(
        &mut self,
        _: H<Performance>,
        name: String,
        start: host::DomStringOrPerformanceMeasureOptions,
        end: Option<String>,
    ) -> R<H<PerformanceMeasure>> {
        use host::DomStringOrDouble::DomString;
        use host::DomStringOrPerformanceMeasureOptions as Start;
        let o = match start {
            Start::DomString(s) => host::PerformanceMeasureOptions {
                start: Some(DomString(s)),
                end: end.map(DomString),
                ..Default::default()
            },
            Start::PerformanceMeasureOptions(mut o) => {
                let bare = o.start.is_none() && o.end.is_none();
                let any = !bare || o.duration.is_some() || o.detail.is_some();
                let wrong = any && (end.is_some() || bare);
                if wrong || (o.start.is_some() && o.end.is_some() && o.duration.is_some()) {
                    let says = "that is not where a measure starts and ends";
                    return Err(rt::HostError::Type(says.to_owned()));
                }
                o.end = o.end.or(end.map(DomString));
                o
            }
        };
        let long = o.duration;
        let (start, end) = (o.start, o.end);
        let (start, end) = match (start, end, long) {
            (Some(s), None, Some(d)) => {
                let s = self.when(s)?;
                (s, s + d)
            }
            (None, Some(e), Some(d)) => {
                let e = self.when(e)?;
                (e - d, e)
            }
            (s, e, _) => {
                let e = e.map(|e| self.when(e)).transpose()?;
                let s = s.map(|s| self.when(s)).transpose()?;
                (s.unwrap_or(0.0), e.unwrap_or_else(|| (self.now_ms)()))
            }
        };
        let new = Rc::new(Timed {
            name,
            kind: "measure",
            start,
            duration: end - start,
            detail: detail(o.detail),
        });
        self.happened(Rc::clone(&new));
        Ok(from_key(self.things.add(Thing::Timed(new))))
    }

    fn clear_measures(&mut self, _: H<Performance>, name: Option<String>) -> R<()> {
        self.clear("measure", name.as_deref());
        Ok(())
    }

    fn clear_resource_timings(&mut self, _: H<Performance>) -> R<()> {
        Ok(())
    }

    fn set_resource_timing_buffer_size(&mut self, _: H<Performance>, _: u32) -> R<()> {
        Ok(())
    }
}

impl host::PerformanceEntryHost for Page {
    fn name(&mut self, this: H<PerformanceEntry>) -> R<String> {
        Ok(self.timed(this)?.name.clone())
    }

    fn entry_type(&mut self, this: H<PerformanceEntry>) -> R<String> {
        Ok(self.timed(this)?.kind.to_owned())
    }

    fn start_time(&mut self, this: H<PerformanceEntry>) -> R<f64> {
        Ok(self.timed(this)?.start)
    }

    fn duration(&mut self, this: H<PerformanceEntry>) -> R<f64> {
        Ok(self.timed(this)?.duration)
    }
}

impl host::PerformanceMarkHost for Page {
    fn construct(
        &mut self,
        name: String,
        o: host::PerformanceMarkOptions,
    ) -> R<H<PerformanceMark>> {
        let new = self.new_mark(name, o)?;
        Ok(from_key(self.things.add(Thing::Timed(new))))
    }

    fn detail(&mut self, this: H<PerformanceMark>) -> R<rt::ScriptValue> {
        Ok(self.timed(this)?.detail.clone())
    }
}

impl host::PerformanceMeasureHost for Page {
    fn detail(&mut self, this: H<PerformanceMeasure>) -> R<rt::ScriptValue> {
        Ok(self.timed(this)?.detail.clone())
    }
}

type Coming = H<PerformanceNavigationTiming>;

impl host::PerformanceNavigationTimingHost for Page {
    fn fetch_start(&mut self, _: Coming) -> R<f64> {
        Ok(0.0)
    }

    fn request_start(&mut self, _: Coming) -> R<f64> {
        Ok(0.0)
    }

    fn response_start(&mut self, _: Coming) -> R<f64> {
        Ok(0.0)
    }

    fn response_end(&mut self, _: Coming) -> R<f64> {
        Ok(0.0)
    }

    fn dom_interactive(&mut self, _: Coming) -> R<f64> {
        Ok(self.timeline.steps.read)
    }

    fn dom_content_loaded_event_start(&mut self, _: Coming) -> R<f64> {
        Ok(self.timeline.steps.told.0)
    }

    fn dom_content_loaded_event_end(&mut self, _: Coming) -> R<f64> {
        Ok(self.timeline.steps.told.1)
    }

    fn dom_complete(&mut self, _: Coming) -> R<f64> {
        Ok(self.timeline.steps.whole)
    }

    fn load_event_start(&mut self, _: Coming) -> R<f64> {
        Ok(self.timeline.steps.loaded.0)
    }

    fn load_event_end(&mut self, _: Coming) -> R<f64> {
        Ok(self.timeline.steps.loaded.1)
    }

    fn r#type(&mut self, _: Coming) -> R<String> {
        Ok("navigate".to_owned())
    }

    fn redirect_count(&mut self, _: Coming) -> R<u16> {
        Ok(0)
    }
}

type Old = H<PerformanceTiming>;

impl Page {
    /// A step in Unix milliseconds; 0 when it is still to come.
    fn dated(&self, step: Option<fn(&Steps) -> f64>) -> R<u64> {
        let begun = self.time_now() - (self.now_ms)() as i64;
        let since = match step {
            None => 0,
            Some(f) => match f(&self.timeline.steps) {
                0.0 => return Ok(0),
                at => at as i64,
            },
        };
        Ok(u64::try_from(begun + since).unwrap_or(0))
    }
}

impl host::PerformanceTimingHost for Page {
    fn navigation_start(&mut self, _: Old) -> R<u64> {
        self.dated(None)
    }

    fn unload_event_start(&mut self, _: Old) -> R<u64> {
        Ok(0)
    }

    fn unload_event_end(&mut self, _: Old) -> R<u64> {
        Ok(0)
    }

    fn redirect_start(&mut self, _: Old) -> R<u64> {
        Ok(0)
    }

    fn redirect_end(&mut self, _: Old) -> R<u64> {
        Ok(0)
    }

    fn fetch_start(&mut self, _: Old) -> R<u64> {
        self.dated(None)
    }

    fn domain_lookup_start(&mut self, _: Old) -> R<u64> {
        self.dated(None)
    }

    fn domain_lookup_end(&mut self, _: Old) -> R<u64> {
        self.dated(None)
    }

    fn connect_start(&mut self, _: Old) -> R<u64> {
        self.dated(None)
    }

    fn connect_end(&mut self, _: Old) -> R<u64> {
        self.dated(None)
    }

    fn secure_connection_start(&mut self, _: Old) -> R<u64> {
        self.dated(None)
    }

    fn request_start(&mut self, _: Old) -> R<u64> {
        self.dated(None)
    }

    fn response_start(&mut self, _: Old) -> R<u64> {
        self.dated(None)
    }

    fn response_end(&mut self, _: Old) -> R<u64> {
        self.dated(None)
    }

    fn dom_loading(&mut self, _: Old) -> R<u64> {
        self.dated(None)
    }

    fn dom_interactive(&mut self, _: Old) -> R<u64> {
        self.dated(Some(|s| s.read))
    }

    fn dom_content_loaded_event_start(&mut self, _: Old) -> R<u64> {
        self.dated(Some(|s| s.told.0))
    }

    fn dom_content_loaded_event_end(&mut self, _: Old) -> R<u64> {
        self.dated(Some(|s| s.told.1))
    }

    fn dom_complete(&mut self, _: Old) -> R<u64> {
        self.dated(Some(|s| s.whole))
    }

    fn load_event_start(&mut self, _: Old) -> R<u64> {
        self.dated(Some(|s| s.loaded.0))
    }

    fn load_event_end(&mut self, _: Old) -> R<u64> {
        self.dated(Some(|s| s.loaded.1))
    }
}

impl host::PerformanceNavigationHost for Page {
    fn r#type(&mut self, _: H<host::PerformanceNavigation>) -> R<u16> {
        Ok(0)
    }

    fn redirect_count(&mut self, _: H<host::PerformanceNavigation>) -> R<u16> {
        Ok(0)
    }
}

impl host::PerformanceObserverHost for Page {
    fn construct(
        &mut self,
        callback: rt::Callback<host::PerformanceObserverCallback>,
    ) -> R<H<PerformanceObserver>> {
        Ok(from_key(self.things.add(Thing::Watcher(Box::new(
            Watcher {
                callback: callback.id,
                of: Vec::new(),
                listed: None,
                waiting: Vec::new(),
            },
        )))))
    }

    fn supported_entry_types(&mut self) -> R<Vec<String>> {
        Ok(TYPES.iter().map(|t| (*t).to_owned()).collect())
    }

    fn observe(&mut self, this: H<PerformanceObserver>, o: host::PerformanceObserverInit) -> R<()> {
        let (listed, asked) = match (o.entry_types, o.r#type) {
            (Some(all), None) if o.buffered.is_none() => (true, all),
            (None, Some(one)) => (false, vec![one]),
            _ => {
                let says = "say either 'entryTypes' or 'type'";
                return Err(rt::HostError::Type(says.to_owned()));
            }
        };
        let known = |t: &&'static str| asked.iter().any(|a| a == *t);
        let new: Vec<&'static str> = TYPES.iter().copied().filter(known).collect();
        let w = self.watcher(this)?;
        if w.listed.is_some_and(|l| l != listed) {
            let says = "it was asked for the other way before";
            return dom("InvalidModificationError", says);
        }
        w.listed = Some(listed);
        if new.is_empty() {
            return Ok(());
        }
        if listed {
            w.of = new.clone();
        } else {
            w.of.extend(new.iter().copied());
            w.of.sort_unstable();
            w.of.dedup();
        }
        let at = key(this);
        if !self.timeline.watchers.contains(&at) {
            self.timeline.watchers.push(at);
        }
        if o.buffered == Some(true) {
            let done = self.timeline.steps.loaded.1 > 0.0;
            let all = picked(self.all_entries(), None, new.first().copied());
            let all: Vec<_> = all
                .into_iter()
                .filter(|t| done || t.kind != "navigation")
                .collect();
            if !all.is_empty() {
                self.watcher(this)?.waiting.extend(all);
                self.tell_watchers();
            }
        }
        Ok(())
    }

    fn disconnect(&mut self, this: H<PerformanceObserver>) -> R<()> {
        let at = key(this);
        self.timeline.watchers.retain(|w| *w != at);
        let w = self.watcher(this)?;
        w.waiting.clear();
        w.of.clear();
        w.listed = None;
        Ok(())
    }

    fn take_records(&mut self, this: H<PerformanceObserver>) -> R<Vec<H<PerformanceEntry>>> {
        let all = std::mem::take(&mut self.watcher(this)?.waiting);
        Ok(self.show(all))
    }
}

impl host::PerformanceObserverEntryListHost for Page {
    fn get_entries(
        &mut self,
        this: H<PerformanceObserverEntryList>,
    ) -> R<Vec<H<PerformanceEntry>>> {
        let all = picked(self.told_of(this)?, None, None);
        Ok(self.show(all))
    }

    fn get_entries_by_type(
        &mut self,
        this: H<PerformanceObserverEntryList>,
        kind: String,
    ) -> R<Vec<H<PerformanceEntry>>> {
        let all = picked(self.told_of(this)?, None, Some(&kind));
        Ok(self.show(all))
    }

    fn get_entries_by_name(
        &mut self,
        this: H<PerformanceObserverEntryList>,
        name: String,
        kind: Option<String>,
    ) -> R<Vec<H<PerformanceEntry>>> {
        let all = picked(self.told_of(this)?, Some(&name), kind.as_deref());
        Ok(self.show(all))
    }
}
