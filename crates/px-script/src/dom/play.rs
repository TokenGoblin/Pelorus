//! Animations that a script plays (Web Animations 1): `element.animate()`, and what can be
//! done with one while it runs. The time is kept here; what an element looks like at a
//! point of one is for the cascade ([`super::Outside::play`]).

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use boa_engine::object::builtins::{JsArray, JsPromise};
use boa_engine::object::{JsObject, ObjectInitializer};
use boa_engine::property::{Attribute, PropertyKey};
use boa_engine::{Context, JsError, JsNativeError, JsResult, JsString, JsValue, js_string};
use px_dom::NodeId;

use super::events::{self, Fired, Member};
use super::host::{self, Animation, KeyframeEffect, rt};
use super::things::Thing;
use super::{H, Key, Kind, Page, R, boa, dom, from_key, key, node_id, on};

type This = Rc<RefCell<Page>>;

/// One keyframe.
#[derive(Clone, Debug, PartialEq)]
pub struct Keyframe {
    /// How far through, from 0 to 1.
    pub offset: f64,
    /// The easing from here to the next one.
    pub easing: String,
    /// Declarations, as in a `style` attribute.
    pub style: String,
    /// They are added to what the element has.
    pub adds: bool,
}

/// An animation that shows on an element now.
#[derive(Clone, Debug, PartialEq)]
pub struct Animated {
    pub node: NodeId,
    pub frames: Arc<Vec<Keyframe>>,
    pub easing: String,
    /// How far through its keyframes it is.
    pub at: f64,
}

/// `EffectTiming`. Times are in milliseconds.
#[derive(Clone, Debug)]
struct Timing {
    delay: f64,
    end_delay: f64,
    /// `None` for `auto`.
    duration: Option<f64>,
    iterations: f64,
    iteration_start: f64,
    fill: &'static str,
    direction: &'static str,
    easing: String,
}

impl Default for Timing {
    fn default() -> Timing {
        Timing {
            delay: 0.0,
            end_delay: 0.0,
            duration: None,
            iterations: 1.0,
            iteration_start: 0.0,
            fill: "auto",
            direction: "normal",
            easing: "linear".to_owned(),
        }
    }
}

const FILLS: [&str; 5] = ["none", "forwards", "backwards", "both", "auto"];
const DIRECTIONS: [&str; 4] = ["normal", "reverse", "alternate", "alternate-reverse"];

impl Timing {
    /// How long it goes on without its delays.
    fn active(&self) -> f64 {
        let one = self.duration.unwrap_or(0.0);
        if one == 0.0 || self.iterations == 0.0 {
            0.0
        } else {
            one * self.iterations
        }
    }

    fn end(&self) -> f64 {
        (self.delay + self.active() + self.end_delay).max(0.0)
    }

    /// Which iteration it is in at `time`, and how far through that, as its direction has
    /// it. `None` when it does not show then (Web Animations 1, sections 4.7 and 4.8).
    fn at(&self, time: f64, rate: f64) -> Option<(f64, f64)> {
        let end = self.end();
        let active = self.active();
        let starts = self.delay.min(end).max(0.0);
        let stops = (self.delay + active).min(end).max(0.0);
        let before = time < starts || rate < 0.0 && time == starts;
        let after = !before && (time > stops || rate >= 0.0 && time == stops);
        let (first, last) = (
            matches!(self.fill, "backwards" | "both"),
            matches!(self.fill, "forwards" | "both"),
        );
        let gone = if before {
            first.then(|| (time - self.delay).max(0.0))?
        } else if after {
            last.then(|| (time - self.delay).clamp(0.0, active))?
        } else {
            time - self.delay
        };
        let one = self.duration.unwrap_or(0.0);
        let overall = self.iteration_start
            + if one > 0.0 {
                gone / one
            } else if before {
                0.0
            } else {
                self.iterations
            };
        let mut part = if overall.is_infinite() {
            self.iteration_start.fract()
        } else {
            overall.fract()
        };
        if part == 0.0 && after && gone == active && self.iterations != 0.0 {
            part = 1.0;
        }
        let which = if overall.is_infinite() {
            f64::INFINITY
        } else if part == 1.0 {
            overall.floor() - 1.0
        } else {
            overall.floor()
        };
        let odd = which.rem_euclid(2.0) == 1.0;
        let back = match self.direction {
            "reverse" => true,
            "alternate" => odd,
            "alternate-reverse" => !odd,
            _ => false,
        };
        Some((which.max(0.0), if back { 1.0 - part } else { part }))
    }
}

/// A `KeyframeEffect`.
#[derive(Clone, Debug, Default)]
pub(crate) struct Effect {
    target: Option<NodeId>,
    pseudo: Option<String>,
    /// As they were given: the offset may be missing.
    given: Vec<(Option<f64>, Keyframe)>,
    frames: Arc<Vec<Keyframe>>,
    timing: Timing,
    composite: Option<host::CompositeOperation>,
}

impl Effect {
    pub fn named(&self, say: &mut dyn FnMut(NodeId)) {
        self.target.iter().for_each(|n| say(*n));
    }
}

/// An `Animation`.
#[derive(Clone, Debug)]
pub(crate) struct Playing {
    id: String,
    effect: Option<Key>,
    /// When it was at zero, if it goes on.
    start: Option<f64>,
    /// Where it stays.
    hold: Option<f64>,
    rate: f64,
    /// The page has been told that it is at its end.
    told: bool,
    replaced: host::AnimationReplaceState,
    /// `finished`: the promise, and what settles it.
    finished: Option<(u64, u64, u64)>,
    settled: bool,
}

impl Playing {
    fn new(effect: Option<Key>) -> Playing {
        Playing {
            id: String::new(),
            effect,
            start: None,
            hold: None,
            rate: 1.0,
            told: false,
            replaced: host::AnimationReplaceState::Active,
            finished: None,
            settled: false,
        }
    }

    pub fn held(&self, held: &mut dyn FnMut(u64)) {
        if let Some((a, b, c)) = self.finished {
            held(a);
            held(b);
            held(c);
        }
    }

    fn time(&self, now: f64) -> Option<f64> {
        self.hold
            .or_else(|| self.start.map(|s| (now - s) * self.rate))
    }
}

/// What the page plays.
#[derive(Default)]
pub(crate) struct Stage {
    /// In the order in which they were made.
    on: Vec<Key>,
    /// Events that are told with the next picture.
    events: Vec<(Key, Fired)>,
    /// What was told to the cascade is not so any more.
    stale: bool,
}

fn told<T>(ctx: &mut Context, r: R<T>) -> JsResult<T> {
    r.map_err(|e| boa::host_error(ctx, e))
}

fn wrong(said: &str) -> JsError {
    JsNativeError::typ().with_message(said.to_owned()).into()
}

impl Page {
    fn playing<T>(&self, this: H<T>) -> R<&Playing> {
        match self.things.get(key(this)) {
            Some(Thing::Playing(p)) => Ok(p),
            _ => Err(rt::HostError::Stale),
        }
    }

    fn playing_mut<T>(&mut self, this: H<T>) -> R<&mut Playing> {
        self.stage.stale = true;
        match self.things.get_mut(key(this)) {
            Some(Thing::Playing(p)) => Ok(p),
            _ => Err(rt::HostError::Stale),
        }
    }

    fn effect_of<T>(&self, this: H<T>) -> R<&Effect> {
        match self.things.get(key(this)) {
            Some(Thing::Effect(e)) => Ok(e),
            _ => Err(rt::HostError::Stale),
        }
    }

    fn effect_mut<T>(&mut self, this: H<T>) -> R<&mut Effect> {
        self.stage.stale = true;
        match self.things.get_mut(key(this)) {
            Some(Thing::Effect(e)) => Ok(e),
            _ => Err(rt::HostError::Stale),
        }
    }

    fn plays_until(&self, p: &Playing) -> f64 {
        let effect = p
            .effect
            .and_then(|e| self.effect_of::<KeyframeEffect>(from_key(e)).ok());
        effect.map_or(0.0, |e| e.timing.end())
    }

    fn state_of(&self, p: &Playing) -> host::AnimationPlayState {
        use host::AnimationPlayState as S;
        let Some(time) = p.time((self.now_ms)()) else {
            return S::Idle;
        };
        if p.start.is_none() {
            return S::Paused;
        }
        let end = self.plays_until(p);
        if p.rate > 0.0 && time >= end || p.rate < 0.0 && time <= 0.0 {
            S::Finished
        } else {
            S::Running
        }
    }

    /// Whether the next picture has something of this in it.
    pub(crate) fn is_playing(&self) -> bool {
        if !self.stage.events.is_empty() {
            return true;
        }
        let running = |k: &Key| {
            let p = self.playing::<Animation>(from_key(*k));
            p.is_ok_and(|p| p.start.is_some() && !p.told && p.rate != 0.0)
        };
        self.stage.on.iter().any(running)
    }

    /// Say to the cascade what shows, if that is another than it was.
    pub(crate) fn say_what_plays(&mut self) {
        if !std::mem::take(&mut self.stage.stale) {
            return;
        }
        let now = (self.now_ms)();
        let mut all = Vec::new();
        for k in &self.stage.on {
            let Ok(p) = self.playing::<Animation>(from_key(*k)) else {
                continue;
            };
            let effect = p.effect.map(from_key::<KeyframeEffect>);
            let Some(e) = effect.and_then(|e| self.effect_of(e).ok()) else {
                continue;
            };
            let shows = p.replaced != host::AnimationReplaceState::Removed && e.pseudo.is_none();
            let at = p.time(now).filter(|_| shows);
            let at = at.and_then(|t| e.timing.at(t, p.rate));
            if let (Some(node), Some((_, at))) = (e.target, at) {
                all.push(Animated {
                    node,
                    frames: Arc::clone(&e.frames),
                    easing: e.timing.easing.clone(),
                    at,
                });
            }
        }
        self.outside.play(all);
        self.changed();
    }

    fn mark_on(&mut self, k: Key) {
        if !self.stage.on.contains(&k) {
            self.stage.on.push(k);
        }
    }

    fn playback_event(&self, kind: &str, time: Option<f64>) -> Fired {
        let n = |n: Option<f64>| n.map_or(Member::Nothing, Member::Number);
        let mut e = Fired::of("AnimationPlaybackEvent", kind)
            .with("currentTime", n(time))
            .with("timelineTime", Member::Number((self.now_ms)()));
        e.bubbles = false;
        e.cancelable = false;
        e
    }

    /// Those before `k` that show nothing any more because it covers all that they do.
    fn replace_older(&mut self, k: Key) {
        let of = |page: &Page, k: Key| {
            let p = page.playing::<Animation>(from_key(k)).ok()?;
            let e = page.effect_of::<KeyframeEffect>(from_key(p.effect?)).ok()?;
            let over = e
                .composite
                .is_none_or(|c| c == host::CompositeOperation::Replace);
            let names = |f: &Keyframe| {
                let names = f.style.split(';').filter_map(|d| d.split_once(':'));
                names.map(|d| d.0.trim().to_owned()).collect::<Vec<_>>()
            };
            let names: Vec<String> = e.frames.iter().flat_map(names).collect();
            let fills = matches!(e.timing.fill, "forwards" | "both");
            Some((e.target?, names, p.told && fills, over, p.replaced))
        };
        let Some((node, names, true, true, _)) = of(self, k) else {
            return;
        };
        let older: Vec<Key> = self
            .stage
            .on
            .iter()
            .copied()
            .take_while(|o| *o != k)
            .collect();
        for o in older {
            let covered = of(self, o).is_some_and(|(n, own, done, _, state)| {
                let active = state == host::AnimationReplaceState::Active;
                n == node && done && active && own.iter().all(|p| names.contains(p))
            });
            if covered && let Ok(p) = self.playing_mut::<Animation>(from_key(o)) {
                p.replaced = host::AnimationReplaceState::Removed;
                let e = self.playback_event("remove", None);
                self.stage.events.push((o, e));
                self.stage.on.retain(|k| *k != o);
            }
        }
    }
}

// -- what a script says -------------------------------------------------------------------

fn member(ctx: &mut Context, o: &JsObject, name: &str) -> JsResult<Option<JsValue>> {
    let v = o.get(JsString::from(name), ctx)?;
    Ok(Some(v).filter(|v| !v.is_undefined()))
}

fn text(ctx: &mut Context, v: &JsValue) -> JsResult<String> {
    Ok(v.to_string(ctx)?.to_std_string_lossy())
}

fn one_of(
    ctx: &mut Context,
    v: &JsValue,
    known: &[&'static str],
    what: &str,
) -> JsResult<&'static str> {
    let v = text(ctx, v)?;
    let known = known.iter().find(|k| **k == v);
    known
        .copied()
        .ok_or_else(|| wrong(&format!("{v} is no {what}")))
}

fn is_easing(page: &This, text: &str) -> bool {
    let known = ["linear", "ease", "ease-in", "ease-out", "ease-in-out"];
    if known.contains(&text) {
        return true;
    }
    let bad = text.contains([';', '{', '}']) || text.trim().is_empty();
    !bad && {
        let condition = format!("(animation-timing-function: {text})");
        page.borrow_mut().outside.supports(&condition)
    }
}

/// Read what there is of an `EffectTiming` into `t`.
fn read_timing(ctx: &mut Context, page: &This, o: &JsObject, t: &mut Timing) -> JsResult<()> {
    let mut number = |name: &str, least: f64| -> JsResult<Option<f64>> {
        let Some(v) = member(ctx, o, name)? else {
            return Ok(None);
        };
        let n = v.to_number(ctx)?;
        let fine = !n.is_nan() && n >= least && (n.is_finite() || name == "iterations");
        fine.then_some(Some(n))
            .ok_or_else(|| wrong(&format!("{name} cannot be {n}")))
    };
    let delay = number("delay", f64::MIN)?;
    let end_delay = number("endDelay", f64::MIN)?;
    let iterations = number("iterations", 0.0)?;
    let iteration_start = number("iterationStart", 0.0)?;
    if let Some(v) = member(ctx, o, "duration")? {
        if v.is_string() {
            if text(ctx, &v)? != "auto" {
                return Err(wrong("a duration is a number or auto"));
            }
            t.duration = None;
        } else {
            let n = v.to_number(ctx)?;
            if n.is_nan() || n < 0.0 {
                return Err(wrong("a duration cannot be less than nothing"));
            }
            t.duration = Some(n);
        }
    }
    if let Some(v) = member(ctx, o, "fill")? {
        t.fill = one_of(ctx, &v, &FILLS, "fill mode")?;
    }
    if let Some(v) = member(ctx, o, "direction")? {
        t.direction = one_of(ctx, &v, &DIRECTIONS, "direction")?;
    }
    if let Some(v) = member(ctx, o, "easing")? {
        let v = text(ctx, &v)?;
        if !is_easing(page, &v) {
            return Err(wrong(&format!("{v} is no easing")));
        }
        t.easing = v;
    }
    t.delay = delay.unwrap_or(t.delay);
    t.end_delay = end_delay.unwrap_or(t.end_delay);
    t.iterations = iterations.unwrap_or(t.iterations);
    t.iteration_start = iteration_start.unwrap_or(t.iteration_start);
    Ok(())
}

/// The name of a property in CSS, from that in script.
fn property_name(name: &str) -> String {
    if name.starts_with("--") {
        return name.to_owned();
    }
    let name = match name {
        "cssFloat" => "float",
        "cssOffset" => "offset",
        n => n,
    };
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_uppercase() {
            out.push('-');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    // `webkitTransform`.
    if out.starts_with("webkit-") {
        out.insert(0, '-');
    }
    out
}

fn put(style: &mut String, name: &str, value: &str) {
    if value.contains([';', '{', '}']) && !value.contains(['"', '\'', '(']) {
        return;
    }
    style.push_str(&property_name(name));
    style.push(':');
    style.push_str(value);
    style.push(';');
}

/// All that something that can be gone through has in it.
fn listed(ctx: &mut Context, v: &JsValue) -> JsResult<Option<Vec<JsValue>>> {
    let Some(o) = v.as_object() else {
        return Ok(None);
    };
    if !o.is_array() {
        let f = o.get(boa_engine::JsSymbol::iterator(), ctx)?;
        let Some(f) = f.as_object().filter(JsObject::is_callable) else {
            return Ok(None);
        };
        let walk = f.call(v, &[], ctx)?;
        let Some(walk) = walk.as_object() else {
            return Ok(None);
        };
        let next = walk.get(js_string!("next"), ctx)?;
        let Some(next) = next.as_object().filter(JsObject::is_callable) else {
            return Ok(None);
        };
        let mut out = Vec::new();
        while out.len() < MOST {
            let step = next.call(&walk.clone().into(), &[], ctx)?;
            let Some(step) = step.as_object() else { break };
            if step.get(js_string!("done"), ctx)?.to_boolean() {
                break;
            }
            out.push(step.get(js_string!("value"), ctx)?);
        }
        return Ok(Some(out));
    }
    let a = JsArray::from_object(o)?;
    let n = a.length(ctx)?.min(MOST as u64);
    (0..n)
        .map(|i| a.get(i, ctx))
        .collect::<JsResult<_>>()
        .map(Some)
}

/// Most keyframes of one animation.
const MOST: usize = 10_000;

/// The names of what an object has of its own.
fn own_names(ctx: &mut Context, o: &JsObject) -> JsResult<Vec<String>> {
    let keys = o.own_property_keys(ctx)?;
    let name = |k: PropertyKey| match k {
        PropertyKey::String(s) => Some(s.to_std_string_lossy()),
        _ => None,
    };
    let mut names: Vec<String> = keys.into_iter().filter_map(name).collect();
    names.sort();
    names.dedup();
    Ok(names)
}

type Given = Vec<(Option<f64>, Keyframe)>;

fn read_offset(ctx: &mut Context, v: &JsValue) -> JsResult<Option<f64>> {
    if v.is_null_or_undefined() {
        return Ok(None);
    }
    let n = v.to_number(ctx)?;
    if !(0.0..=1.0).contains(&n) {
        return Err(wrong("an offset is from 0 to 1"));
    }
    Ok(Some(n))
}

fn blank() -> Keyframe {
    Keyframe {
        offset: 0.0,
        easing: "linear".to_owned(),
        style: String::new(),
        adds: false,
    }
}

/// Keyframes as a script gives them: a list of them, or lists by property (Web
/// Animations 1, "process a keyframes argument").
fn read_frames(ctx: &mut Context, page: &This, v: &JsValue) -> JsResult<Given> {
    if v.is_null_or_undefined() {
        return Ok(Vec::new());
    }
    let Some(o) = v.as_object() else {
        return Err(wrong("keyframes are an object"));
    };
    let mut out: Given = Vec::new();
    if let Some(all) = listed(ctx, v)? {
        for one in all {
            let mut frame = blank();
            let mut offset = None;
            if let Some(o) = one.as_object() {
                for name in own_names(ctx, &o)? {
                    let v = o.get(JsString::from(name.as_str()), ctx)?;
                    match &*name {
                        "offset" => offset = read_offset(ctx, &v)?,
                        "easing" => frame.easing = text(ctx, &v)?,
                        "composite" => {
                            frame.adds = text(ctx, &v)?.starts_with('a') && text(ctx, &v)? != "auto"
                        }
                        _ => put(&mut frame.style, &name, &text(ctx, &v)?),
                    }
                }
            } else if !one.is_null_or_undefined() {
                return Err(wrong("a keyframe is an object"));
            }
            out.push((offset, frame));
        }
    } else {
        let list = |ctx: &mut Context, v: &JsValue| -> JsResult<Vec<JsValue>> {
            Ok(listed(ctx, v)?.unwrap_or_else(|| vec![v.clone()]))
        };
        let (mut offsets, mut easings, mut adds) = (Vec::new(), Vec::new(), Vec::new());
        for name in own_names(ctx, &o)? {
            let v = o.get(JsString::from(name.as_str()), ctx)?;
            let all = list(ctx, &v)?;
            match &*name {
                "offset" => {
                    for v in all {
                        offsets.push(read_offset(ctx, &v)?);
                    }
                }
                "easing" => {
                    for v in all {
                        easings.push(text(ctx, &v)?);
                    }
                }
                "composite" => {
                    for v in all {
                        adds.push(matches!(&*text(ctx, &v)?, "add" | "accumulate"));
                    }
                }
                _ => {
                    let last = all.len().saturating_sub(1);
                    for (i, v) in all.iter().enumerate() {
                        let at = if last == 0 {
                            1.0
                        } else {
                            i as f64 / last as f64
                        };
                        let place = out.iter().position(|f| f.0 == Some(at));
                        let place = place.unwrap_or_else(|| {
                            let next = out.iter().position(|f| f.0 > Some(at));
                            let next = next.unwrap_or(out.len());
                            out.insert(next, (Some(at), blank()));
                            next
                        });
                        let v = text(ctx, v)?;
                        if let Some(f) = out.get_mut(place) {
                            put(&mut f.1.style, &name, &v);
                        }
                    }
                }
            }
        }
        for (f, o) in out.iter_mut().zip(offsets) {
            f.0 = o;
        }
        for (i, f) in out.iter_mut().enumerate() {
            if let Some(e) = easings.get(i % easings.len().max(1)) {
                f.1.easing.clone_from(e);
            }
            if let Some(a) = adds.get(i % adds.len().max(1)) {
                f.1.adds = *a;
            }
        }
    }
    for (_, f) in &out {
        if !is_easing(page, &f.easing) {
            return Err(wrong(&format!("{} is no easing", f.easing)));
        }
    }
    let mut last = 0.0;
    for o in out.iter().filter_map(|f| f.0) {
        if o < last {
            return Err(wrong("offsets do not go back"));
        }
        last = o;
    }
    Ok(out)
}

/// The keyframes with the offsets that were left out (Web Animations 1, "compute missing
/// keyframe offsets").
fn spaced(given: &Given) -> Vec<Keyframe> {
    let mut at: Vec<Option<f64>> = given.iter().map(|f| f.0).collect();
    let n = at.len();
    if n > 1
        && let Some(first) = at.first_mut()
    {
        first.get_or_insert(0.0);
    }
    if let Some(last) = at.last_mut() {
        last.get_or_insert(1.0);
    }
    let mut from = 0;
    while let Some(next) = at.iter().skip(from + 1).position(Option::is_some) {
        let to = from + 1 + next;
        if let (Some(Some(a)), Some(Some(b))) = (at.get(from).copied(), at.get(to).copied()) {
            for i in from + 1..to {
                let part = (i - from) as f64 / (to - from) as f64;
                if let Some(o) = at.get_mut(i) {
                    *o = Some(a + (b - a) * part);
                }
            }
        }
        from = to;
    }
    let frames = given.iter().zip(at);
    frames
        .map(|(f, o)| Keyframe {
            offset: o.unwrap_or(0.0),
            ..f.1.clone()
        })
        .collect()
}

/// An effect, and the `id` that the options may have in them.
pub(super) fn new_effect(
    ctx: &mut Context,
    page: &This,
    target: Option<NodeId>,
    frames: &JsValue,
    options: &JsValue,
) -> JsResult<(H<KeyframeEffect>, String)> {
    let mut e = Effect {
        target,
        ..Effect::default()
    };
    let mut id = String::new();
    if let Some(o) = options.as_object() {
        read_timing(ctx, page, &o, &mut e.timing)?;
        if let Some(v) = member(ctx, &o, "id")? {
            id = text(ctx, &v)?;
        }
        if let Some(v) = member(ctx, &o, "pseudoElement")?.filter(|v| !v.is_null()) {
            e.pseudo = Some(text(ctx, &v)?);
        }
        if let Some(v) = member(ctx, &o, "composite")? {
            e.composite = Some(match &*text(ctx, &v)? {
                "replace" => host::CompositeOperation::Replace,
                "add" => host::CompositeOperation::Add,
                "accumulate" => host::CompositeOperation::Accumulate,
                _ => return Err(wrong("no such composite operation")),
            });
        }
    } else if !options.is_undefined() {
        let n = options.to_number(ctx)?;
        if n.is_nan() || n < 0.0 {
            return Err(wrong("a duration cannot be less than nothing"));
        }
        e.timing.duration = Some(n);
    }
    e.given = read_frames(ctx, page, frames)?;
    set_frames(&mut e);
    let k = page.borrow_mut().things.add(Thing::Effect(Box::new(e)));
    Ok((from_key(k), id))
}

fn set_frames(e: &mut Effect) {
    let adds = e
        .composite
        .is_some_and(|c| c != host::CompositeOperation::Replace);
    let mut frames = spaced(&e.given);
    for f in &mut frames {
        f.adds |= adds;
    }
    e.frames = Arc::new(frames);
}

/// `new KeyframeEffect(target, keyframes, options)`, and one that is a copy of another.
pub(super) fn construct_effect(
    ctx: &mut Context,
    page: &This,
    target: &JsValue,
    frames: &JsValue,
    options: &JsValue,
) -> JsResult<H<KeyframeEffect>> {
    if let Some((i, g)) = boa::handle_of::<Page>(ctx, target, "KeyframeEffect")? {
        let r = page
            .borrow()
            .effect_of::<KeyframeEffect>(rt::Handle::new(i, g))
            .cloned();
        let copy = told(ctx, r)?;
        let k = page.borrow_mut().things.add(Thing::Effect(Box::new(copy)));
        return Ok(from_key(k));
    }
    let node = match boa::handle_of::<Page>(ctx, target, "Element")? {
        Some((i, g)) => node_id(i, g),
        None if target.is_null_or_undefined() => None,
        None => return Err(wrong("that is no element")),
    };
    Ok(new_effect(ctx, page, node, frames, options)?.0)
}

/// `element.animate(keyframes, options)`.
pub(super) fn animate(
    ctx: &mut Context,
    page: &This,
    this: H<host::Element>,
    frames: &JsValue,
    options: &JsValue,
) -> JsResult<H<Animation>> {
    let node = page.borrow().node(this);
    let node = told(ctx, node)?;
    let (effect, id) = new_effect(ctx, page, Some(node), frames, options)?;
    let mut playing = Playing::new(Some(key(effect)));
    playing.id = id;
    let k = page
        .borrow_mut()
        .things
        .add(Thing::Playing(Box::new(playing)));
    let this = from_key(k);
    play(ctx, page, this, true)?;
    Ok(this)
}

// -- playing ------------------------------------------------------------------------------

/// Go on, from the start if it is at its end and `rewinds`.
pub(super) fn play(
    ctx: &mut Context,
    page: &This,
    this: H<Animation>,
    rewinds: bool,
) -> JsResult<()> {
    let r = (|| {
        let mut p = page.borrow_mut();
        let now = (p.now_ms)();
        let own = p.playing(this)?.clone();
        let end = p.plays_until(&own);
        let time = own.time(now);
        let seek = if own.rate >= 0.0 {
            let from_start = time.is_none_or(|t| rewinds && (t < 0.0 || t >= end));
            from_start.then_some(0.0)
        } else {
            let from_end = time.is_none_or(|t| rewinds && (t <= 0.0 || t > end));
            if from_end && end.is_infinite() {
                return dom("InvalidStateError", "it has no end to start from");
            }
            from_end.then_some(end)
        };
        let at = seek.or(time).unwrap_or(0.0);
        let own = p.playing_mut(this)?;
        if own.start.is_none() || seek.is_some() {
            if own.rate == 0.0 {
                own.hold = Some(at);
                own.start = Some(now);
            } else {
                own.hold = None;
                own.start = Some(now - at / own.rate);
            }
        }
        own.told = false;
        own.replaced = match own.replaced {
            host::AnimationReplaceState::Removed => host::AnimationReplaceState::Active,
            r => r,
        };
        p.mark_on(key(this));
        Ok(())
    })();
    told(ctx, r)?;
    renew(ctx, page, this)?;
    settle(ctx, page, this)
}

/// A promise that was kept is one for another time.
fn renew(ctx: &mut Context, page: &This, this: H<Animation>) -> JsResult<()> {
    let r = (|| {
        let mut p = page.borrow_mut();
        let own = p.playing(this)?.clone();
        let done = p.state_of(&own) == host::AnimationPlayState::Finished;
        let own = p.playing_mut(this)?;
        if own.settled && !done {
            own.settled = false;
            own.finished = None;
        }
        Ok(())
    })();
    told(ctx, r)
}

/// See whether it is at its end, and tell those who wait for that.
fn settle(ctx: &mut Context, page: &This, this: H<Animation>) -> JsResult<()> {
    let kept = {
        let mut p = page.borrow_mut();
        let now = (p.now_ms)();
        let Ok(own) = p.playing(this).cloned() else {
            return Ok(());
        };
        if p.state_of(&own) != host::AnimationPlayState::Finished || own.told {
            None
        } else {
            let end = p.plays_until(&own);
            let time = if own.rate > 0.0 { end } else { 0.0 };
            let k = key(this);
            let r = p.playing_mut(this);
            let own = told(ctx, r)?;
            own.told = true;
            // It stays where it ends, unless it was put past that.
            let is = own.time(now).unwrap_or(time);
            if own.hold.is_none() {
                own.hold = Some(if own.rate > 0.0 {
                    is.min(end)
                } else {
                    is.max(0.0)
                });
            }
            own.settled = true;
            let resolve = own.finished.map(|f| f.1);
            let e = p.playback_event("finish", Some(time));
            p.stage.events.push((k, e));
            p.replace_older(k);
            // One that leaves nothing behind is not looked at again.
            let effect = p.playing(this).ok().and_then(|o| o.effect);
            let fill = effect
                .and_then(|e| p.effect_of::<KeyframeEffect>(from_key(e)).ok())
                .map(|e| e.timing.fill);
            if !matches!(fill, Some("forwards" | "both")) {
                p.stage.on.retain(|o| *o != k);
            }
            resolve
        }
    };
    if let Some(resolve) = kept
        && let Some(f) = boa::kept_value(ctx, resolve)?.as_object()
    {
        let own = wrap(ctx, this)?;
        f.call(&JsValue::undefined(), &[own], ctx)?;
    }
    page.borrow_mut().say_what_plays();
    Ok(())
}

fn wrap(ctx: &mut Context, this: H<Animation>) -> JsResult<JsValue> {
    boa::wrap::<Page, Animation>(ctx, "Animation", this)
}

/// The next picture is about to be drawn: go on with all that plays.
pub(crate) fn go_on(ctx: &mut Context, page: &This) -> JsResult<()> {
    let on = page.borrow().stage.on.clone();
    for k in on {
        settle(ctx, page, from_key(k))?;
    }
    {
        let mut p = page.borrow_mut();
        p.stage.stale |= p.is_playing();
        p.say_what_plays();
    }
    Ok(())
}

/// Tell the page what has come of them.
pub(crate) fn tell(ctx: &mut Context, page: &This) -> JsResult<()> {
    let events = std::mem::take(&mut page.borrow_mut().stage.events);
    for (k, e) in events {
        events::fire(ctx, page, k, &e, true)?;
    }
    Ok(())
}

pub(super) fn pause(ctx: &mut Context, page: &This, this: H<Animation>) -> JsResult<()> {
    let r = (|| {
        let mut p = page.borrow_mut();
        let own = p.playing(this)?.clone();
        let end = p.plays_until(&own);
        let time = own.time((p.now_ms)());
        if time.is_none() && own.rate < 0.0 && end.is_infinite() {
            return dom("InvalidStateError", "it has no end to start from");
        }
        let at = time.unwrap_or(if own.rate < 0.0 { end } else { 0.0 });
        let own = p.playing_mut(this)?;
        own.hold = Some(at);
        own.start = None;
        own.told = false;
        p.mark_on(key(this));
        Ok(())
    })();
    told(ctx, r)?;
    renew(ctx, page, this)?;
    page.borrow_mut().say_what_plays();
    Ok(())
}

pub(super) fn finish(ctx: &mut Context, page: &This, this: H<Animation>) -> JsResult<()> {
    let r = (|| {
        let mut p = page.borrow_mut();
        let own = p.playing(this)?.clone();
        let end = p.plays_until(&own);
        if own.rate == 0.0 || own.rate > 0.0 && end.is_infinite() {
            return dom("InvalidStateError", "it has no end to go to");
        }
        let now = (p.now_ms)();
        let at = if own.rate > 0.0 { end } else { 0.0 };
        let own = p.playing_mut(this)?;
        own.hold = Some(at);
        own.start = Some(now - at / own.rate);
        p.mark_on(key(this));
        Ok(())
    })();
    told(ctx, r)?;
    settle(ctx, page, this)
}

pub(super) fn cancel(ctx: &mut Context, page: &This, this: H<Animation>) -> JsResult<()> {
    let reject = {
        let mut p = page.borrow_mut();
        let r = p.playing(this).cloned();
        let own = told(ctx, r)?;
        let was = own.time((p.now_ms)()).is_some();
        let k = key(this);
        p.stage.on.retain(|o| *o != k);
        if was {
            let e = p.playback_event("cancel", None);
            p.stage.events.push((k, e));
        }
        let r = p.playing_mut(this);
        let own = told(ctx, r)?;
        (own.start, own.hold, own.told) = (None, None, false);
        let had = own.finished.take().filter(|_| was && !own.settled);
        own.settled = false;
        had.map(|f| f.2)
    };
    if let Some(reject) = reject
        && let Some(f) = boa::kept_value(ctx, reject)?.as_object()
    {
        let e = boa::dom_exception(ctx, "AbortError", "the animation was canceled");
        let e = e.into_opaque(ctx)?;
        f.call(&JsValue::undefined(), &[e], ctx)?;
    }
    page.borrow_mut().say_what_plays();
    Ok(())
}

/// Play at another speed, from where it is.
pub(super) fn set_rate(
    ctx: &mut Context,
    page: &This,
    this: H<Animation>,
    rate: f64,
) -> JsResult<()> {
    let r = (|| {
        let mut p = page.borrow_mut();
        let now = (p.now_ms)();
        let own = p.playing_mut(this)?;
        let time = own.time(now);
        own.rate = rate;
        own.told = false;
        if own.start.is_some() {
            if rate == 0.0 {
                own.hold = time;
            } else {
                own.hold = None;
                own.start = time.map(|t| now - t / rate);
            }
        }
        Ok(())
    })();
    told(ctx, r)?;
    renew(ctx, page, this)?;
    settle(ctx, page, this)
}

pub(super) fn reverse(ctx: &mut Context, page: &This, this: H<Animation>) -> JsResult<()> {
    let rate = page.borrow().playing(this).map(|p| p.rate);
    let rate = told(ctx, rate)?;
    {
        let r = page.borrow().playing(this).cloned();
        let own = told(ctx, r)?;
        if rate > 0.0 && page.borrow().plays_until(&own).is_infinite() {
            return told(ctx, dom("InvalidStateError", "it has no end to start from"));
        }
    }
    let r = (|| {
        let mut p = page.borrow_mut();
        let now = (p.now_ms)();
        let own = p.playing_mut(this)?;
        // From where it is, or was held.
        if let Some(time) = own.time(now) {
            own.start = None;
            own.hold = Some(time);
        }
        own.rate = -rate;
        Ok(())
    })();
    told(ctx, r)?;
    play(ctx, page, this, true)
}

pub(super) fn time(ctx: &mut Context, page: &This, this: H<Animation>) -> JsResult<Option<f64>> {
    let p = page.borrow();
    told(ctx, p.playing(this).map(|a| a.time((p.now_ms)())))
}

pub(super) fn start(ctx: &mut Context, page: &This, this: H<Animation>) -> JsResult<Option<f64>> {
    told(ctx, page.borrow().playing(this).map(|a| a.start))
}

pub(super) fn rate(ctx: &mut Context, page: &This, this: H<Animation>) -> JsResult<f64> {
    told(ctx, page.borrow().playing(this).map(|a| a.rate))
}

pub(super) fn set_time(
    ctx: &mut Context,
    page: &This,
    this: H<Animation>,
    time: Option<f64>,
) -> JsResult<()> {
    let r = (|| {
        let mut p = page.borrow_mut();
        let now = (p.now_ms)();
        let own = p.playing_mut(this)?;
        let Some(time) = time else {
            return match own.time(now) {
                Some(_) => Err(rt::HostError::Type(
                    "a time cannot be taken away".to_owned(),
                )),
                None => Ok(()),
            };
        };
        own.told = false;
        if own.start.is_some() && own.rate != 0.0 {
            own.hold = None;
            own.start = Some(now - time / own.rate);
        } else {
            own.hold = Some(time);
        }
        p.mark_on(key(this));
        Ok(())
    })();
    told(ctx, r)?;
    renew(ctx, page, this)?;
    settle(ctx, page, this)
}

pub(super) fn set_start(
    ctx: &mut Context,
    page: &This,
    this: H<Animation>,
    start: Option<f64>,
) -> JsResult<()> {
    let r = (|| {
        let mut p = page.borrow_mut();
        let now = (p.now_ms)();
        let own = p.playing_mut(this)?;
        own.hold = match start {
            Some(_) => None,
            None => own.time(now),
        };
        own.start = start;
        own.told = false;
        p.mark_on(key(this));
        Ok(())
    })();
    told(ctx, r)?;
    renew(ctx, page, this)?;
    settle(ctx, page, this)
}

/// `animation.finished`.
pub(super) fn finished(ctx: &mut Context, page: &This, this: H<Animation>) -> JsResult<JsValue> {
    let r = page.borrow().playing(this).cloned();
    let own = told(ctx, r)?;
    if let Some((promise, ..)) = own.finished {
        return boa::kept_value(ctx, promise);
    }
    let (promise, f) = JsPromise::new_pending(ctx);
    let promise = JsValue::from(promise);
    let kept = (
        boa::keep(ctx, &promise)?,
        boa::keep(ctx, &f.resolve.clone().into())?,
        boa::keep(ctx, &f.reject.into())?,
    );
    if let Ok(p) = page.borrow_mut().playing_mut(this) {
        p.finished = Some(kept);
    }
    if own.settled {
        let own = wrap(ctx, this)?;
        f.resolve.call(&JsValue::undefined(), &[own], ctx)?;
    }
    Ok(promise)
}

/// `animation.ready`: it is, at once.
pub(super) fn ready(ctx: &mut Context, _: &This, this: H<Animation>) -> JsResult<JsValue> {
    let own = wrap(ctx, this)?;
    Ok(JsPromise::resolve(own, ctx)?.into())
}

// -- effects ------------------------------------------------------------------------------

fn timing_object(ctx: &mut Context, t: &Timing) -> JsObject {
    let duration = match t.duration {
        Some(d) => JsValue::from(d),
        None => js_string!("auto").into(),
    };
    let all = Attribute::all();
    ObjectInitializer::new(ctx)
        .property(js_string!("delay"), t.delay, all)
        .property(js_string!("endDelay"), t.end_delay, all)
        .property(js_string!("fill"), js_string!(t.fill), all)
        .property(js_string!("iterationStart"), t.iteration_start, all)
        .property(js_string!("iterations"), t.iterations, all)
        .property(js_string!("duration"), duration, all)
        .property(js_string!("direction"), js_string!(t.direction), all)
        .property(js_string!("easing"), js_string!(t.easing.as_str()), all)
        .build()
}

pub(super) fn timing(
    ctx: &mut Context,
    page: &This,
    this: H<host::AnimationEffect>,
) -> JsResult<JsValue> {
    let r = page.borrow().effect_of(this).map(|e| e.timing.clone());
    let t = told(ctx, r)?;
    Ok(timing_object(ctx, &t).into())
}

pub(super) fn computed_timing(
    ctx: &mut Context,
    page: &This,
    this: H<host::AnimationEffect>,
) -> JsResult<JsValue> {
    let (mut t, time, rate) = {
        let p = page.borrow();
        let r = p.effect_of(this).map(|e| e.timing.clone());
        let t = told(ctx, r)?;
        let now = (p.now_ms)();
        let own = p.stage.on.iter().find_map(|k| {
            let own = p.playing::<Animation>(from_key(*k)).ok()?;
            (own.effect == Some(key(this))).then(|| (own.time(now), own.rate))
        });
        let (time, rate) = own.unwrap_or((None, 1.0));
        (t, time, rate)
    };
    t.duration.get_or_insert(0.0);
    if t.fill == "auto" {
        t.fill = "none";
    }
    let at = time.and_then(|time| t.at(time, rate));
    let o = timing_object(ctx, &t);
    let or_null = |n: Option<f64>| n.map_or(JsValue::null(), JsValue::from);
    for (name, value) in [
        ("activeDuration", JsValue::from(t.active())),
        ("endTime", JsValue::from(t.end())),
        ("localTime", or_null(time)),
        ("progress", or_null(at.map(|a| a.1))),
        ("currentIteration", or_null(at.map(|a| a.0))),
    ] {
        o.set(JsString::from(name), value, false, ctx)?;
    }
    Ok(o.into())
}

pub(super) fn update_timing(
    ctx: &mut Context,
    page: &This,
    this: H<host::AnimationEffect>,
    timing: &JsValue,
) -> JsResult<()> {
    let r = page.borrow().effect_of(this).map(|e| e.timing.clone());
    let mut t = told(ctx, r)?;
    if let Some(o) = timing.as_object() {
        read_timing(ctx, page, &o, &mut t)?;
    }
    let mut p = page.borrow_mut();
    if let Ok(e) = p.effect_mut(this) {
        e.timing = t;
    }
    p.say_what_plays();
    Ok(())
}

/// `effect.getKeyframes()`.
pub(super) fn keyframes(
    ctx: &mut Context,
    page: &This,
    this: H<KeyframeEffect>,
) -> JsResult<JsValue> {
    let r = page.borrow().effect_of(this).cloned();
    let e = told(ctx, r)?;
    let out = JsArray::new(ctx)?;
    for ((given, own), frame) in e.given.iter().zip(e.frames.iter()) {
        let all = Attribute::all();
        let composite = if own.adds { "add" } else { "auto" };
        let offset = given.map_or(JsValue::null(), JsValue::from);
        let o = ObjectInitializer::new(ctx)
            .property(js_string!("offset"), offset, all)
            .property(js_string!("computedOffset"), frame.offset, all)
            .property(js_string!("easing"), js_string!(frame.easing.as_str()), all)
            .property(js_string!("composite"), js_string!(composite), all)
            .build();
        for d in own.style.split(';') {
            let Some((name, value)) = d.split_once(':') else {
                continue;
            };
            let mut script = String::new();
            let mut up = false;
            for c in name.chars() {
                match c {
                    '-' if !name.starts_with("--") => up = true,
                    c if std::mem::take(&mut up) => script.push(c.to_ascii_uppercase()),
                    c => script.push(c),
                }
            }
            let value = js_string!(value);
            o.set(JsString::from(script.as_str()), value, false, ctx)?;
        }
        out.push(o, ctx)?;
    }
    Ok(out.into())
}

pub(super) fn set_keyframes(
    ctx: &mut Context,
    page: &This,
    this: H<KeyframeEffect>,
    frames: &JsValue,
) -> JsResult<()> {
    let given = read_frames(ctx, page, frames)?;
    let mut p = page.borrow_mut();
    if let Ok(e) = p.effect_mut(this) {
        e.given = given;
        set_frames(e);
    }
    p.say_what_plays();
    Ok(())
}

impl host::KeyframeEffectHost for Page {
    fn target(&mut self, this: H<KeyframeEffect>) -> R<Option<H<host::Element>>> {
        Ok(self.effect_of(this)?.target.map(on))
    }

    fn set_target(&mut self, this: H<KeyframeEffect>, value: Option<H<host::Element>>) -> R<()> {
        let node = value.map(|v| self.node(v)).transpose()?;
        self.effect_mut(this)?.target = node;
        self.say_what_plays();
        Ok(())
    }

    fn pseudo_element(&mut self, this: H<KeyframeEffect>) -> R<Option<String>> {
        Ok(self.effect_of(this)?.pseudo.clone())
    }

    fn set_pseudo_element(&mut self, this: H<KeyframeEffect>, value: Option<String>) -> R<()> {
        self.effect_mut(this)?.pseudo = value;
        self.say_what_plays();
        Ok(())
    }

    fn composite(&mut self, this: H<KeyframeEffect>) -> R<host::CompositeOperation> {
        let own = self.effect_of(this)?.composite;
        Ok(own.unwrap_or(host::CompositeOperation::Replace))
    }

    fn set_composite(&mut self, this: H<KeyframeEffect>, value: host::CompositeOperation) -> R<()> {
        let e = self.effect_mut(this)?;
        e.composite = Some(value);
        set_frames(e);
        self.say_what_plays();
        Ok(())
    }
}

impl host::AnimationTimelineHost for Page {
    fn current_time(&mut self, _: H<host::AnimationTimeline>) -> R<Option<f64>> {
        Ok(Some((self.now_ms)()))
    }
}

impl host::DocumentTimelineHost for Page {
    fn construct(&mut self, _: Option<rt::ScriptValue>) -> R<H<host::DocumentTimeline>> {
        Ok(Kind::Timeline.only())
    }
}

impl host::AnimationHost for Page {
    fn construct(
        &mut self,
        effect: Option<H<KeyframeEffect>>,
        _: Option<H<host::AnimationTimeline>>,
    ) -> R<H<Animation>> {
        let playing = Playing::new(effect.map(key));
        Ok(from_key(self.things.add(Thing::Playing(Box::new(playing)))))
    }

    fn id(&mut self, this: H<Animation>) -> R<String> {
        Ok(self.playing(this)?.id.clone())
    }

    fn set_id(&mut self, this: H<Animation>, value: String) -> R<()> {
        self.playing_mut(this)?.id = value;
        Ok(())
    }

    fn effect(&mut self, this: H<Animation>) -> R<Option<H<KeyframeEffect>>> {
        Ok(self.playing(this)?.effect.map(from_key))
    }

    fn set_effect(&mut self, this: H<Animation>, value: Option<H<KeyframeEffect>>) -> R<()> {
        let p = self.playing_mut(this)?;
        p.effect = value.map(key);
        p.told = false;
        self.say_what_plays();
        Ok(())
    }

    fn timeline(&mut self, _: H<Animation>) -> R<Option<H<host::AnimationTimeline>>> {
        Ok(Some(Kind::Timeline.only()))
    }

    // There is one, and it goes on.
    fn set_timeline(&mut self, _: H<Animation>, _: Option<H<host::AnimationTimeline>>) -> R<()> {
        Ok(())
    }

    fn play_state(&mut self, this: H<Animation>) -> R<host::AnimationPlayState> {
        Ok(self.state_of(self.playing(this)?))
    }

    fn replace_state(&mut self, this: H<Animation>) -> R<host::AnimationReplaceState> {
        Ok(self.playing(this)?.replaced)
    }

    fn pending(&mut self, _: H<Animation>) -> R<bool> {
        Ok(false)
    }

    fn persist(&mut self, this: H<Animation>) -> R<()> {
        self.playing_mut(this)?.replaced = host::AnimationReplaceState::Persisted;
        self.say_what_plays();
        Ok(())
    }

    fn commit_styles(&mut self, this: H<Animation>) -> R<()> {
        self.stage.stale = true;
        self.say_what_plays();
        let Some(effect) = self.playing(this)?.effect else {
            return Ok(());
        };
        let e = self.effect_of::<KeyframeEffect>(from_key(effect))?.clone();
        let Some(node) = e.target else {
            return Ok(());
        };
        let mut names: Vec<String> = Vec::new();
        for f in e.frames.iter() {
            for (name, _) in f.style.split(';').filter_map(|d| d.split_once(':')) {
                if !names.iter().any(|n| n == name) {
                    names.push(name.to_owned());
                }
            }
        }
        let mut style = self.attribute_of(node, "style").unwrap_or_default();
        for name in names {
            let value = self.outside.computed(node, None, &name);
            if let Some(now) = self.outside.style_with(&style, &name, &value, false) {
                style = now;
            }
        }
        self.set_plain(on::<host::Element>(node), "style", &style)
    }
}

impl Page {
    /// `element.getAnimations()`, and those of the whole page.
    pub(super) fn animations_of(&self, of: Option<NodeId>, inside: bool) -> Vec<H<Animation>> {
        let arena = self.arena.borrow();
        let is = |k: &&Key| {
            let p = self.playing::<Animation>(from_key(**k)).ok();
            let e = p.and_then(|p| self.effect_of::<KeyframeEffect>(from_key(p.effect?)).ok());
            let target = e.and_then(|e| e.target);
            match (target, of) {
                (Some(t), Some(of)) => t == of || inside && arena.ancestors(t).any(|a| a == of),
                (Some(_), None) => true,
                (None, _) => false,
            }
        };
        let on = self.stage.on.iter().filter(is);
        on.map(|k| from_key(*k)).collect()
    }
}
