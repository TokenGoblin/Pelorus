//! Animations that a script plays (Web Animations, `element.animate()`): what an element
//! looks like at a point of one.
//!
//! The script's side knows the time (`px_script::dom::play`), and says of each animation
//! how far through its keyframes it is. Here the keyframes become values of the element,
//! which are put between one another and into the cascade with the animations of its style.

use std::cell::RefCell;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use px_dom::NodeId;
use style::properties::animated_properties::AnimationValue;
use style::properties::{
    ComputedValues, Importance, OwnedPropertyDeclarationId, PropertyDeclarationBlock,
};
use style::servo_arc::Arc;
use style::shared_lock::Locked;
use style::values::animated::{Animate, Procedure};
use style::values::computed::easing::TimingFunction;
use style::values::generics::easing::BeforeFlag;
use style_traits::ToCss as _;

use crate::engine::StyleEngine;
use crate::view::StyleRoot;

/// One keyframe of an animation.
#[derive(Clone, Debug, PartialEq)]
pub struct Keyframe {
    /// How far through, from 0 to 1.
    pub offset: f64,
    /// `animation-timing-function` from here to the next one.
    pub easing: String,
    /// Declarations, as in a `style` attribute.
    pub style: String,
    /// They are added to what the element has, and do not take its place.
    pub adds: bool,
}

/// An animation that shows on an element now.
#[derive(Clone, Debug, PartialEq)]
pub struct Scripted {
    pub node: NodeId,
    pub frames: std::sync::Arc<Vec<Keyframe>>,
    /// The easing of the whole.
    pub easing: String,
    /// How far through it is, before any easing.
    pub at: f64,
}

pub(crate) type Block = Arc<Locked<PropertyDeclarationBlock>>;
pub(crate) type Blocks = HashMap<NodeId, Block>;

/// What the scripts of a page play.
#[derive(Default)]
pub(crate) struct Played {
    all: Vec<Scripted>,
    /// What an element is without them, and what those were on which nothing is played any
    /// more.
    bases: RefCell<HashMap<NodeId, Arc<ComputedValues>>>,
    gone: HashMap<NodeId, Arc<ComputedValues>>,
}

impl Played {
    #[cfg(feature = "checked")]
    pub(crate) fn is_empty(&self) -> bool {
        self.all.is_empty() && self.gone.is_empty()
    }

    /// Put these in the place of those before. The later ones count for more.
    pub(crate) fn set(&mut self, all: Vec<Scripted>) {
        let on: HashSet<NodeId> = all.iter().map(|s| s.node).collect();
        let bases = std::mem::take(self.bases.get_mut());
        let (on, gone) = bases.into_iter().partition(|(id, _)| on.contains(id));
        *self.bases.get_mut() = on;
        self.gone = gone;
        self.all = all;
    }

    /// What an element was the last time without what was played on it, if anything was:
    /// what a script plays is not what a transition starts from.
    pub(crate) fn without(&self, id: NodeId) -> Option<Arc<ComputedValues>> {
        let own = self.bases.borrow().get(&id).cloned();
        own.or_else(|| self.gone.get(&id).cloned())
    }
}

/// A value of a property at a point of an animation, and how it goes on from there.
struct Stop {
    at: f64,
    easing: TimingFunction,
    value: AnimationValue,
}

fn eased(by: &TimingFunction, at: f64) -> f64 {
    by.calculate_output(at, BeforeFlag::Unset, 1e-6)
}

fn between(stops: &[Stop], at: f64) -> Option<AnimationValue> {
    let end = stops.len().checked_sub(1)?;
    let after = stops.iter().position(|s| s.at > at).unwrap_or(end);
    let after = after.clamp(1.min(end), end);
    let (from, to) = (stops.get(after.saturating_sub(1))?, stops.get(after)?);
    let long = to.at - from.at;
    let part = if long > 0.0 {
        (at - from.at) / long
    } else {
        1.0
    };
    let progress = eased(&from.easing, part);
    let mix = Procedure::Interpolate { progress };
    let near = || {
        if progress < 0.5 {
            &from.value
        } else {
            &to.value
        }
    };
    Some(
        from.value
            .animate(&to.value, mix)
            .unwrap_or_else(|()| near().clone()),
    )
}

impl StyleEngine {
    /// What the scripts of the page play on these elements comes to now. The first time that
    /// something is played on an element, `root` has to say what it is without.
    pub(crate) fn played(&self, root: &StyleRoot) -> Blocks {
        let mut out: HashMap<NodeId, PropertyDeclarationBlock> = HashMap::new();
        let mut bases = self.motion.played.bases.borrow_mut();
        for s in &self.motion.played.all {
            let base = match bases.entry(s.node) {
                Entry::Occupied(e) => e.into_mut(),
                Entry::Vacant(e) => {
                    let data = root.data().borrow(s.node);
                    let Some(own) = data.and_then(|d| d.styles.primary.clone()) else {
                        continue;
                    };
                    e.insert(own)
                }
            };
            self.play(s, base, out.entry(s.node).or_default());
        }
        out.into_iter()
            .map(|(id, block)| (id, Arc::new(self.shared_lock().wrap(block))))
            .collect()
    }

    /// Whether [`Self::played`] knows all that it has to.
    pub(crate) fn knows_what_is_played_on(&self) -> bool {
        let bases = self.motion.played.bases.borrow();
        let mut all = self.motion.played.all.iter();
        all.all(|s| bases.contains_key(&s.node))
    }

    fn play(&self, s: &Scripted, base: &ComputedValues, to: &mut PropertyDeclarationBlock) {
        let guard = self.shared_lock().read();
        let guards = style::shared_lock::StylesheetGuards::same(&guard);
        let parser = self.style_attribute_parser();
        // What an element with these declarations would be, if it were in this one.
        let with = |text: &str| {
            let block = parser.parse(text);
            let style = self
                .stylist()
                .compute_for_declarations::<crate::dom::StyleElement<'_>>(
                    &guards,
                    base,
                    block.clone(),
                );
            (block, style)
        };
        let easing = |text: &str| {
            let (_, style) = with(&format!("animation-timing-function:{text}"));
            style
                .get_ui()
                .clone_animation_timing_function()
                .0
                .first()
                .cloned()
        };
        let linear = || easing("linear");
        let mut all: Vec<(OwnedPropertyDeclarationId, Vec<Stop>)> = Vec::new();
        for frame in s.frames.iter() {
            let (block, style) = with(&frame.style);
            let Some(easing) = easing(&frame.easing).or_else(linear) else {
                continue;
            };
            for declaration in block.read_with(&guard).declarations() {
                let id = declaration.id();
                let Some(mut value) = AnimationValue::from_computed_values(id, &style) else {
                    continue;
                };
                if frame.adds
                    && let Some(own) = AnimationValue::from_computed_values(id, base)
                    && let Ok(sum) = own.animate(&value, Procedure::Add)
                {
                    value = sum;
                }
                let stop = Stop {
                    at: frame.offset,
                    easing: easing.clone(),
                    value,
                };
                let id = id.to_owned();
                match all.iter_mut().find(|p| p.0 == id) {
                    Some(p) => p.1.push(stop),
                    None => all.push((id, vec![stop])),
                }
            }
        }
        let Some(whole) = easing(&s.easing).or_else(linear) else {
            return;
        };
        let at = eased(&whole, s.at);
        for (id, mut stops) in all {
            // From what the element has, and back to that, where nothing is said.
            let own = AnimationValue::from_computed_values(id.as_borrowed(), base);
            let ends = [(0.0, 0), (1.0, stops.len())];
            for (end, place) in ends.into_iter().rev() {
                let there = stops.iter().any(|s| s.at == end);
                if let (false, Some(value), Some(easing)) = (there, own.clone(), linear()) {
                    let at = end;
                    stops.insert(place, Stop { at, easing, value });
                }
            }
            if let Some(value) = between(&stops, at) {
                to.push(value.uncompute(), Importance::Normal);
            }
        }
        // Nor do these have transitions of their own as they change.
        let names: Vec<String> = to
            .declarations()
            .iter()
            .map(|d| d.id().to_css_string())
            .collect();
        let ui = base.get_ui();
        if ui.specifies_transitions() && !names.is_empty() {
            let own = ui.clone_transition_property().to_css_string();
            let of = |n: &str| n == "all" || names.iter().any(|p| p.starts_with(n));
            if own.split(", ").any(of) {
                let none = parser.parse("transition-property:none");
                for d in none.read_with(&guard).declarations() {
                    to.push(d.clone(), Importance::Normal);
                }
            }
        }
    }
}
