//! CSS transitions and animations: what moves, since when, and what the page is told of it.
//!
//! Stylo starts them while it works out styles, from what an element had before and has
//! now, and says what a property is at a moment. What is here is the rest: the clock, what
//! each element had, which of them have ended, and the events in between.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};

use px_dom::NodeId;
use style::animation::{Animation, AnimationSetKey, AnimationState, DocumentAnimationSet};
use style::data::ElementStyles;
use style::invalidation::element::restyle_hints::RestyleHint;
use style::properties::LonghandId;
use style::properties::PropertyDeclarationId;
use style::selector_parser::PseudoElement;
use style_traits::ToCss as _;

use crate::view::StyleRoot;

/// What happened to a transition or an animation, to be told to the page.
#[derive(Clone, Debug, PartialEq)]
pub struct Told {
    pub node: NodeId,
    /// `::before`, `::after`, or nothing for the element itself.
    pub pseudo: &'static str,
    /// The name of the event.
    pub event: &'static str,
    /// The name of the animation, or the property of the transition.
    pub name: String,
    /// Seconds it had been running, its delay not counted.
    pub elapsed: f64,
}

/// What moves in a page.
#[derive(Default)]
pub struct Motion {
    pub(crate) sets: DocumentAnimationSet,
    /// Seconds since the page was opened. `None` for a page that is only looked at, where
    /// nothing moves.
    now: Cell<Option<f64>>,
    /// What each element had when styles were last worked out, while anything in the page
    /// may move.
    before: RefCell<HashMap<NodeId, ElementStyles>>,
    /// The elements that are not displayed, with a pseudo-element that would move if they
    /// were.
    waiting: RefCell<HashSet<NodeId>>,
    /// The animations that have ended. They stay for as long as the element has them, or
    /// they would begin again.
    done: RefCell<HashSet<(AnimationSetKey, String)>>,
    told: RefCell<Vec<Told>>,
    /// What the page's scripts play.
    pub(crate) played: crate::scripted::Played,
}

/// Most iterations of an animation that a page is told of at once.
const MOST_AT_ONCE: usize = 32;

fn whose(key: &AnimationSetKey) -> Option<NodeId> {
    NodeId::from_opaque(core::num::NonZeroUsize::new(key.node.0)?)
}

fn pseudo(key: &AnimationSetKey) -> &'static str {
    match key.pseudo_element {
        Some(PseudoElement::Before) => "::before",
        Some(PseudoElement::After) => "::after",
        _ => "",
    }
}

impl Motion {
    /// The time that styles are worked out for.
    pub(crate) fn seconds(&self) -> f64 {
        self.now.get().unwrap_or(0.0)
    }

    /// The clock of the page, in seconds. Without this nothing moves.
    pub fn set_now(&self, now: f64) {
        self.now.set(Some(now));
    }

    /// What the page's scripts play now, in the place of what they did. The styles are to be
    /// worked out again.
    pub fn play(&mut self, all: Vec<crate::scripted::Scripted>) {
        self.played.set(all);
    }

    /// The rules are others now, and what elements had belongs to those before.
    pub fn forget_styles(&mut self) {
        self.before.get_mut().clear();
    }

    /// Let stylo know what each element had, so that it sees what is another now.
    pub(crate) fn seed(&self, root: &StyleRoot) {
        if self.now.get().is_none() {
            return;
        }
        for (id, mut styles) in self.before.borrow_mut().drain() {
            if let Some(own) = self.played.without(id) {
                styles.primary = Some(own);
            }
            if let Some(mut data) = root.data().ensure(id) {
                data.styles = styles;
                data.hint = RestyleHint::restyle_subtree();
            }
        }
    }

    /// Whether nothing moves, and nothing began to.
    #[cfg(feature = "checked")]
    pub(crate) fn is_still(&self) -> bool {
        self.sets.sets.read().is_empty() && self.played.is_empty()
    }

    /// Stop the clock, and set it going again.
    #[cfg(feature = "checked")]
    pub(crate) fn stop(&self) -> Option<f64> {
        self.now.take()
    }

    #[cfg(feature = "checked")]
    pub(crate) fn start_again(&self, now: Option<f64>) {
        self.now.set(now);
        self.sets.sets.write().clear();
    }

    /// The elements that anything is on its way of.
    pub(crate) fn on_the_move(&self) -> Vec<NodeId> {
        let sets = self.sets.sets.read();
        sets.keys().filter_map(whose).collect()
    }

    /// Take away the animations that an element has no more. Stylo leaves what they made of
    /// it: whether there was any, and styles are to be worked out once more.
    pub(crate) fn end_canceled(&self) -> bool {
        let mut any = false;
        for (key, set) in self.sets.sets.write().iter_mut() {
            let canceled = |a: &Animation| a.state == AnimationState::Canceled;
            if set.animations.iter().any(canceled) {
                any = true;
                self.note_canceled(key, set);
            }
        }
        any
    }

    /// Let begin what is before and after an element that is displayed now and was not. To
    /// stylo such a pseudo-element is as it was, since only its element had `display: none`.
    /// Whether there was any, and styles are to be worked out once more.
    pub(crate) fn begin_shown(&self, root: &StyleRoot) -> bool {
        let mut any = false;
        for id in self.waiting.borrow_mut().drain() {
            let Some(mut data) = root.data().mutate(id) else {
                continue;
            };
            let own = data.styles.primary.as_ref();
            if own.is_some_and(|s| !s.get_box().clone_display().is_none()) {
                data.styles.pseudos = Default::default();
                any = true;
            }
        }
        any
    }

    /// Styles are worked out: remember them if anything in the page may move, and stop
    /// what is not shown any more.
    pub(crate) fn learn(&self, root: &StyleRoot, all: impl Iterator<Item = NodeId>) {
        if self.now.get().is_none() {
            return;
        }
        let mut before = HashMap::new();
        let mut waiting = HashSet::new();
        let mut moves = !self.sets.sets.read().is_empty();
        for id in all {
            let Some(data) = root.data().borrow(id) else {
                continue;
            };
            let Some(primary) = data.styles.primary.as_ref() else {
                continue;
            };
            let ui = primary.get_ui();
            let of_pseudo = || {
                let mut all = data.styles.pseudos.as_array().iter().flatten();
                all.any(|p| p.get_ui().specifies_transitions() || p.get_ui().specifies_animations())
            };
            if primary.get_box().clone_display().is_none() && of_pseudo() {
                waiting.insert(id);
            }
            moves = moves || ui.specifies_transitions() || ui.specifies_animations() || of_pseudo();
            before.insert(id, data.styles.clone());
        }
        let mut sets = self.sets.sets.write();
        sets.retain(|key, set| {
            let shown = whose(key)
                .and_then(|n| before.get(&n))
                .and_then(|s| s.primary.as_ref())
                .is_some_and(|s| !s.get_box().clone_display().is_none());
            if !shown {
                set.cancel_all_animations();
                self.note_canceled(key, set);
            }
            shown
        });
        drop(sets);
        if !moves {
            before.clear();
        }
        *self.before.borrow_mut() = before;
        *self.waiting.borrow_mut() = waiting;
    }

    fn tell(&self, key: &AnimationSetKey, event: &'static str, name: String, elapsed: f64) {
        let Some(node) = whose(key) else { return };
        self.told.borrow_mut().push(Told {
            node,
            pseudo: pseudo(key),
            event,
            name,
            // Without the noise of the smaller numbers that stylo has some of them in.
            elapsed: (elapsed.max(0.0) * 1e6).round() / 1e6,
        });
    }

    fn note_canceled(
        &self,
        key: &AnimationSetKey,
        set: &mut style::animation::ElementAnimationSet,
    ) {
        let now = self.seconds();
        let canceled = |s: &AnimationState| *s == AnimationState::Canceled;
        for a in set.animations.iter().filter(|a| canceled(&a.state)) {
            let name = a.name.to_string();
            let had = self.done.borrow_mut().remove(&(key.clone(), name.clone()));
            if !had && !a.is_new {
                self.tell(key, "animationcancel", name, now - a.started_at);
            }
        }
        for t in set.transitions.iter().filter(|t| canceled(&t.state)) {
            if !t.is_new {
                let name = property_name(&t.property_animation.property_id());
                self.tell(key, "transitioncancel", name, now - t.start_time);
            }
        }
        set.clear_canceled_animations();
    }

    /// Go on to this moment. Returns what the page is to be told, and whether anything looks
    /// another way than when styles were last worked out.
    pub fn advance(&self, now: f64) -> (Vec<Told>, bool) {
        self.now.set(Some(now));
        let mut changed = false;
        let mut sets = self.sets.sets.write();
        for (key, set) in sets.iter_mut() {
            self.note_canceled(key, set);
            for a in &mut set.animations {
                changed |= self.go_on(key, a, now);
            }
            for t in &mut set.transitions {
                if t.state == AnimationState::Finished {
                    continue;
                }
                let name = || property_name(&t.property_animation.property_id());
                if t.is_new {
                    self.tell(key, "transitionrun", name(), -t.delay);
                }
                if t.start_time > now {
                    t.is_new = false;
                    continue;
                }
                changed = true;
                if t.state == AnimationState::Pending {
                    self.tell(key, "transitionstart", name(), -t.delay);
                }
                if t.has_ended(now) {
                    self.tell(key, "transitionend", name(), t.property_animation.duration);
                    t.state = AnimationState::Finished;
                } else {
                    t.state = AnimationState::Running;
                }
                t.is_new = false;
            }
        }
        sets.retain(|_, set| !set.is_empty());
        drop(sets);
        (std::mem::take(&mut *self.told.borrow_mut()), changed)
    }

    fn go_on(&self, key: &AnimationSetKey, a: &mut Animation, now: f64) -> bool {
        a.is_new = false;
        if matches!(
            a.state,
            AnimationState::Paused(_) | AnimationState::Canceled
        ) {
            return false;
        }
        if a.started_at > now {
            return false;
        }
        let name = a.name.to_string();
        let ended = (key.clone(), name.clone());
        if self.done.borrow().contains(&ended) {
            return false;
        }
        if a.state == AnimationState::Pending {
            self.tell(key, "animationstart", name.clone(), -a.delay);
            a.state = AnimationState::Running;
        }
        // Many have gone by when a page was not looked at, and are told as few.
        let mut times = 0;
        while a.iterate_if_necessary(now) {
            times += 1;
            if times < MOST_AT_ONCE {
                self.tell(key, "animationiteration", name.clone(), 0.0);
            }
            if times > MOST_AT_ONCE && a.duration > 0.0 {
                // Go to where it is by the clock without walking there.
                let whole = ((now - a.started_at) / a.duration).floor();
                if whole > 1.0 && a.current_iteration_end_progress() >= 1.0 {
                    a.started_at += (whole - 1.0) * a.duration;
                }
            }
            if times > 2 * MOST_AT_ONCE {
                break;
            }
        }
        if a.has_ended(now) {
            self.tell(key, "animationend", name, a.duration);
            self.done.borrow_mut().insert(ended);
        }
        true
    }

    /// The elements that look another way from one moment to the next.
    #[must_use]
    pub fn moving(&self) -> Vec<NodeId> {
        let now = self.seconds();
        let done = self.done.borrow();
        let sets = self.sets.sets.read();
        let on = sets.iter().filter(|(key, set)| {
            let animates = set.animations.iter().any(|a| {
                a.state == AnimationState::Running
                    && !done.contains(&((*key).clone(), a.name.to_string()))
            });
            animates
                || set.transitions.iter().any(|t| {
                    t.state == AnimationState::Running
                        || t.state == AnimationState::Pending && t.start_time <= now
                })
        });
        on.filter_map(|(key, _)| whose(key)).collect()
    }

    /// When the next one begins or ends that is waited for, in seconds on the page's clock.
    #[must_use]
    pub fn next(&self) -> Option<f64> {
        if !self.told.borrow().is_empty() {
            return Some(0.0);
        }
        let done = self.done.borrow();
        let sets = self.sets.sets.read();
        let mut out: Option<f64> = None;
        let mut take = |at: f64| out = Some(out.map_or(at, |o| o.min(at)));
        for (key, set) in sets.iter() {
            for a in &set.animations {
                match a.state {
                    AnimationState::Pending => take(a.started_at),
                    AnimationState::Running
                        if !done.contains(&(key.clone(), a.name.to_string())) =>
                    {
                        take(a.started_at + a.current_iteration_duration());
                    }
                    AnimationState::Canceled => take(0.0),
                    _ => {}
                }
            }
            for t in &set.transitions {
                match t.state {
                    AnimationState::Pending if t.is_new => take(0.0),
                    AnimationState::Pending => take(t.start_time),
                    AnimationState::Running => {
                        take(t.start_time + t.property_animation.duration);
                    }
                    AnimationState::Canceled => take(0.0),
                    _ => {}
                }
            }
        }
        out
    }
}

/// What a property is called in CSS.
fn property_name(id: &PropertyDeclarationId<'_>) -> String {
    match id {
        PropertyDeclarationId::Longhand(l) => LonghandId::name(l).to_owned(),
        PropertyDeclarationId::Custom(_) => id.to_css_string(),
    }
}
