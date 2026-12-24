use arrayvec::ArrayVec;
use itertools::Itertools;
use std::{cell::Cell, fmt};

use boa_gc::GcRefCell;
use boa_macros::{Finalize, Trace};

use crate::{
    JsObject, JsString, JsValue,
    object::shape::{
        Shape, SharedShape,
        slot::{Slot, SlotAttributes},
    },
    property::PropertyKey,
};

#[cfg(test)]
mod tests;

pub(crate) const PIC_CAPACITY: usize = 4;

/// How many prototypes a cached lookup may have passed.
const CHAIN_CAPACITY: usize = 8;

/// A prototype that a lookup passed, and what it looked like then.
#[derive(Clone, Debug, Trace, Finalize)]
pub(crate) struct Link {
    object: JsObject,
    shape: Shape,
    #[unsafe_ignore_trace]
    generation: u32,
}

impl Link {
    fn is_shape(&self, shape: &Shape) -> bool {
        shape.to_addr_usize() == self.shape.to_addr_usize()
            && shape.generation() == self.generation
    }

    /// Whether the prototype has the properties and the prototype that it had.
    fn is_as_it_was(&self) -> bool {
        self.is_shape(self.object.borrow().shape())
    }
}

/// The prototypes that a lookup passed, nearest first.
#[derive(Debug, Default)]
pub(crate) struct Chain {
    links: ArrayVec<Link, CHAIN_CAPACITY>,
    too_long: bool,
}

/// What following the prototypes of an object to a name came to.
#[derive(Debug)]
pub(crate) enum Walk {
    /// The property is there.
    Found {
        /// The prototype that has it; `None` when the object itself does.
        holder: Option<JsObject>,
        slot: Slot,
        depth: u32,
    },
    /// Neither the object nor any of its prototypes has it.
    Missing,
    /// An object on the way answers in a way of its own.
    Exotic,
}

/// Whether every object but proxies and module namespaces looks this key up the ordinary way.
///
/// Typed arrays take the names of numbers for elements that aren't there.
fn is_ordinary_name(key: &PropertyKey) -> bool {
    match key {
        PropertyKey::Index(_) => false,
        PropertyKey::Symbol(_) => true,
        PropertyKey::String(name) => match name.code_unit_at(0) {
            None => true,
            Some(first) => match u8::try_from(first) {
                Ok(b'0'..=b'9' | b'-') => false,
                Ok(b'I') => name != "Infinity",
                Ok(b'N') => name != "NaN",
                _ => true,
            },
        },
    }
}

/// Follows the prototypes of `object` to the property named `key`.
///
/// Reads nothing but shapes, so no script runs.
pub(crate) fn walk(object: &JsObject, key: &PropertyKey, mut chain: Option<&mut Chain>) -> Walk {
    if !is_ordinary_name(key) {
        return Walk::Exotic;
    }
    let mut holder: Option<JsObject> = None;
    let mut depth = 0;
    loop {
        let at = holder.as_ref().unwrap_or(object);
        if !at.vtable().plain_names {
            return Walk::Exotic;
        }
        let next = {
            let at = at.borrow();
            let shape = at.shape();
            if depth > 0
                && let Some(chain) = chain.as_deref_mut()
                && let Some(link) = chain.links.last_mut()
                && !chain.too_long
            {
                link.shape = shape.clone();
                link.generation = shape.generation();
            }
            if let Some(slot) = shape.lookup(key) {
                drop(at);
                return Walk::Found {
                    holder,
                    slot,
                    depth,
                };
            }
            shape.prototype()
        };
        let Some(next) = next else {
            return Walk::Missing;
        };
        if let Some(chain) = chain.as_deref_mut() {
            let link = Link {
                object: next.clone(),
                shape: Shape::default(),
                generation: 0,
            };
            chain.too_long |= chain.links.try_push(link).is_err();
        }
        holder = Some(next);
        depth += 1;
    }
}

/// What a site learnt about the objects of one shape.
#[derive(Clone, Debug, Trace, Finalize)]
pub(crate) struct CacheEntry {
    pub(crate) shape: Shape,
    /// The generation of the shape, which matters where the object itself lacks the property.
    #[unsafe_ignore_trace]
    generation: u32,
    /// The prototypes on the way to the property, the one that has it last.
    chain: Box<[Link]>,
    #[unsafe_ignore_trace]
    pub(crate) slot: Slot,
    /// The shape that writing the property gives an object that lacks it.
    grown: Option<Shape>,
}

/// Where a cached lookup ended.
#[derive(Debug)]
pub(crate) enum Hit {
    /// The object itself has the property.
    Own(Slot),
    /// This prototype has it.
    Prototype(JsObject, Slot),
    /// It is nowhere.
    Missing,
    /// It is to be added to the object, which then has this shape.
    Grow(Shape),
}

/// An inline cache entry for a property access.
#[derive(Clone, Debug, Trace, Finalize)]
pub(crate) struct InlineCache {
    /// The property that is accessed.
    pub(crate) name: JsString,

    /// Multiple cached shape-to-slot entries.
    pub(crate) entries: GcRefCell<ArrayVec<CacheEntry, PIC_CAPACITY>>,

    /// Whether this access site has seen too many shapes and should no longer be cached.
    #[unsafe_ignore_trace]
    pub(crate) megamorphic: Cell<bool>,
}

impl fmt::Display for InlineCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "(name:{} entries:", self.name.display_escaped())?;

        if self.megamorphic.get() {
            return write!(f, "(megamorphic))");
        }

        let entries = self.entries.borrow();
        let entries = entries.iter().map(|e| e.shape.to_addr_usize()).format(", ");

        write!(f, "({entries:#x}))")
    }
}

impl InlineCache {
    pub(crate) fn new(name: JsString) -> Self {
        Self {
            name,
            entries: GcRefCell::new(ArrayVec::new()),
            megamorphic: Cell::new(false),
        }
    }

    fn put(&self, entry: CacheEntry) {
        let mut entries = self.entries.borrow_mut();

        // What is known about this shape no longer holds.
        let addr = entry.shape.to_addr_usize();
        if let Some(stale) = entries
            .iter_mut()
            .find(|e| e.shape.to_addr_usize() == addr)
        {
            *stale = entry;
            return;
        }

        if entries.try_push(entry).is_err() {
            // Polymorphic cache is full, transition to megamorphic.
            self.megamorphic.set(true);
            entries.clear();
        }
    }

    /// Whether the site still remembers what it finds.
    pub(crate) fn is_open(&self) -> bool {
        !self.megamorphic.get()
    }

    /// Remembers what [`walk`] found for objects of this shape.
    pub(crate) fn set(&self, shape: &Shape, chain: Chain, walk: &Walk) {
        let slot = match walk {
            Walk::Found { slot, .. } => Slot {
                index: slot.index,
                attributes: slot.attributes | SlotAttributes::FOUND,
            },
            Walk::Missing => Slot::new(),
            Walk::Exotic => return,
        };
        if chain.too_long || self.megamorphic.get() {
            return;
        }
        self.put(CacheEntry {
            shape: shape.clone(),
            generation: shape.generation(),
            chain: chain.links.into_iter().collect(),
            slot,
            grown: None,
        });
    }

    /// Remembers that writing the property takes an object from one shape to another.
    pub(crate) fn set_grown(&self, shape: Shape, chain: Chain, grown: Shape) {
        // A unique shape belongs to one object.
        if chain.too_long || self.megamorphic.get() || !shape.is_shared() || !grown.is_shared() {
            return;
        }
        self.put(CacheEntry {
            generation: shape.generation(),
            shape,
            chain: chain.links.into_iter().collect(),
            slot: Slot::new(),
            grown: Some(grown),
        });
    }

    /// The shape that an object fresh from a template with this shape has got here before.
    #[inline]
    pub(crate) fn grown_from(&self, shape: &SharedShape) -> Option<Shape> {
        let addr = shape.to_addr_usize();
        let entries = self.entries.borrow();
        let entry = entries.iter().find(|e| e.shape.to_addr_usize() == addr)?;
        entry.grown.clone().filter(|_| entry.chain.is_empty())
    }

    /// What reading the property of `object` gives, where the site knows and no program has
    /// to run for it.
    #[inline]
    pub(crate) fn read(&self, object: &JsObject) -> Option<JsValue> {
        let own = object.borrow();
        let shape = own.shape();
        let addr = shape.to_addr_usize();
        let entries = self.entries.borrow();
        let entry = entries.iter().find(|e| e.shape.to_addr_usize() == addr)?;
        let slot = entry.slot;
        if !slot.attributes.contains(SlotAttributes::FOUND)
            || slot.attributes.is_accessor_descriptor()
        {
            return None;
        }
        let Some((last, passed)) = entry.chain.split_last() else {
            return own.properties().storage.get(slot.index as usize).cloned();
        };
        if entry.generation != shape.generation() || !passed.iter().all(Link::is_as_it_was) {
            return None;
        }
        let holder = last.object.borrow();
        last.is_shape(holder.shape())
            .then(|| holder.properties().storage.get(slot.index as usize).cloned())
            .flatten()
    }

    /// Writes the property of `object` where the site knows that it is there and nothing else
    /// comes of it. Returns the value otherwise.
    #[inline]
    pub(crate) fn write(&self, object: &JsObject, value: JsValue) -> Result<(), JsValue> {
        let mut own = object.borrow_mut();
        let addr = own.shape().to_addr_usize();
        let entries = self.entries.borrow();
        let known = entries.iter().find(|e| e.shape.to_addr_usize() == addr);
        if let Some(entry) = known
            && let Some(grown) = &entry.grown
        {
            if !own.extensible
                || entry.generation != own.shape().generation()
                || !entry.chain.iter().all(Link::is_as_it_was)
            {
                return Err(value);
            }
            let properties = own.properties_mut();
            properties.storage.push(value);
            properties.shape = grown.clone();
            return Ok(());
        }
        let Some(entry) = known.filter(|e| {
            e.chain.is_empty()
                && e.slot.attributes.contains(SlotAttributes::FOUND)
                && !e.slot.attributes.is_accessor_descriptor()
        }) else {
            return Err(value);
        };
        match own
            .properties_mut()
            .storage
            .get_mut(entry.slot.index as usize)
        {
            Some(place) => {
                *place = value;
                Ok(())
            }
            None => Err(value),
        }
    }

    /// Where objects of this shape have the property, if the site has seen one and no prototype
    /// on the way has changed since.
    #[inline]
    pub(crate) fn get(&self, shape: &Shape) -> Option<Hit> {
        let addr = shape.to_addr_usize();
        let entries = self.entries.borrow();
        let entry = entries.iter().find(|e| e.shape.to_addr_usize() == addr)?;
        let found = entry.slot.attributes.contains(SlotAttributes::FOUND);
        if found && entry.chain.is_empty() {
            return Some(Hit::Own(entry.slot));
        }
        if entry.generation != shape.generation() {
            return None;
        }
        for link in &entry.chain {
            if !link.is_as_it_was() {
                return None;
            }
        }
        if let Some(grown) = &entry.grown {
            return Some(Hit::Grow(grown.clone()));
        }
        match entry.chain.last() {
            Some(last) if found => Some(Hit::Prototype(last.object.clone(), entry.slot)),
            _ => Some(Hit::Missing),
        }
    }
}

/// What the slot of an object holds: the value, or the function that reads it.
#[inline]
pub(crate) fn stored(object: &JsObject, slot: Slot) -> JsValue {
    object.borrow().properties().storage[slot.index as usize].clone()
}
