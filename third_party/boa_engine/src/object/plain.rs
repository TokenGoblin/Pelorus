//! The own properties of objects that have nothing special about them, all at once.
//!
//! `for`-`in`, `Object.keys`, `Object.assign`, `{...o}` and the like ask an object for its keys
//! and then for each of them. Where the answers are the ordinary ones, and none of them runs a
//! program, one look at the object gives the same.

use std::ptr::fn_addr_eq;

use super::{
    JsObject,
    internal_methods::ORDINARY_INTERNAL_METHODS as ORDINARY,
    property_map::IndexedProperties,
    shape::slot::SlotAttributes,
};
use crate::{Context, JsValue, property::PropertyKey};

/// What an ordinary write makes.
const USUAL: SlotAttributes = SlotAttributes::WRITABLE
    .union(SlotAttributes::ENUMERABLE)
    .union(SlotAttributes::CONFIGURABLE);

impl JsObject {
    /// Whether its keys and what it has are what its properties say.
    pub(crate) fn reads_plainly(&self) -> bool {
        let own = self.vtable();
        fn_addr_eq(own.__own_property_keys__, ORDINARY.__own_property_keys__)
            && fn_addr_eq(own.__get_own_property__, ORDINARY.__get_own_property__)
            && fn_addr_eq(own.__get__, ORDINARY.__get__)
    }

    /// Whether a write puts a value in its properties and does nothing else.
    fn writes_plainly(&self) -> bool {
        let own = self.vtable();
        fn_addr_eq(own.__set__, ORDINARY.__set__)
            && fn_addr_eq(own.__get_own_property__, ORDINARY.__get_own_property__)
            && fn_addr_eq(own.__define_own_property__, ORDINARY.__define_own_property__)
    }

    /// The element of an array that is there and has nothing special about it.
    #[inline]
    pub(crate) fn element_of_array(&self, key: &PropertyKey) -> Option<JsValue> {
        let PropertyKey::Index(index) = key else {
            return None;
        };
        self.is_array()
            .then(|| self.borrow().properties().get_dense_property(index.get()))
            .flatten()
    }

    /// Does what `CreateDataProperty` does with an element of an array that has all the
    /// elements before it and is as it was made. Returns whether it was one.
    #[inline]
    pub(crate) fn define_element_of_array(
        &self,
        key: &PropertyKey,
        value: &JsValue,
        context: &Context,
    ) -> bool {
        let PropertyKey::Index(index) = key else {
            return false;
        };
        let index = index.get();
        if !self.is_array() {
            return false;
        }
        let templates = context.intrinsics().templates();
        let mut own = self.borrow_mut();
        if !own.extensible
            || own.properties().shape.to_addr_usize()
                != templates.array().shape().to_addr_usize()
        {
            return false;
        }
        let properties = own.properties_mut();
        if properties.dense_len() != Some(index as usize) {
            return properties.set_dense_property(index, value);
        }
        let Some(length) = properties.storage[0].as_i32() else {
            return false;
        };
        let Some(after) = i32::try_from(index).ok().and_then(|i| i.checked_add(1)) else {
            return false;
        };
        if !properties.indexed_properties.push_dense(value) {
            return false;
        }
        if after > length {
            properties.storage[0] = JsValue::new(after);
        }
        true
    }

    /// Whether it has a property of its own by this name. `None` when that is not for its
    /// properties alone to say.
    pub(crate) fn has_own_plainly(&self, key: &PropertyKey) -> Option<bool> {
        fn_addr_eq(self.vtable().__get_own_property__, ORDINARY.__get_own_property__)
            .then(|| self.borrow().properties().contains_key(key))
    }

    /// Goes through its own properties in the order of `[[OwnPropertyKeys]]`, the symbols only
    /// if they are asked for. The value is `None` for one with a getter or a setter. Returns
    /// whether it did, which is not so for an object that is not plain.
    ///
    /// `each` is not to touch the object.
    pub(crate) fn each_own(
        &self,
        symbols: bool,
        mut each: impl FnMut(&PropertyKey, SlotAttributes, Option<&JsValue>),
    ) -> bool {
        if !self.reads_plainly() {
            return false;
        }
        let own = self.borrow();
        let properties = own.properties();
        match &properties.indexed_properties {
            IndexedProperties::DenseI32(all) => {
                for (i, v) in all.iter().enumerate() {
                    each(&PropertyKey::from(i), USUAL, Some(&JsValue::from(*v)));
                }
            }
            IndexedProperties::DenseF64(all) => {
                for (i, v) in all.iter().enumerate() {
                    each(&PropertyKey::from(i), USUAL, Some(&JsValue::from(*v)));
                }
            }
            IndexedProperties::DenseElement(all) => {
                for (i, v) in all.iter().enumerate() {
                    each(&PropertyKey::from(i), USUAL, Some(v));
                }
            }
            IndexedProperties::SparseElement(all) => {
                let mut all: Vec<_> = all.iter().collect();
                all.sort_unstable_by_key(|(i, _)| **i);
                for (i, v) in all {
                    each(&PropertyKey::from(*i), USUAL, Some(v));
                }
            }
            IndexedProperties::SparseProperty(_) => return false,
        }
        let mut late = false;
        properties.shape.each(|key, slot| {
            late |= matches!(key, PropertyKey::Symbol(_));
            if matches!(key, PropertyKey::String(_)) {
                let value = properties.storage.get(slot.index as usize);
                let value = value.filter(|_| !slot.attributes.is_accessor_descriptor());
                each(key, slot.attributes, value);
            }
        });
        if symbols && late {
            properties.shape.each(|key, slot| {
                if matches!(key, PropertyKey::Symbol(_)) {
                    let value = properties.storage.get(slot.index as usize);
                    let value = value.filter(|_| !slot.attributes.is_accessor_descriptor());
                    each(key, slot.attributes, value);
                }
            });
        }
        true
    }

    /// Its own enumerable properties and their values. `None` when it is not a plain object, or
    /// when a value is for a getter to say.
    pub(crate) fn plain_entries(&self, symbols: bool) -> Option<Vec<(PropertyKey, JsValue)>> {
        let mut entries = Vec::new();
        let mut all = true;
        let plain = self.each_own(symbols, |key, attributes, value| {
            if attributes.contains(SlotAttributes::ENUMERABLE) {
                match value {
                    Some(value) => entries.push((key.clone(), value.clone())),
                    None => all = false,
                }
            }
        });
        (plain && all).then_some(entries)
    }

    /// `Set(self, key, value, true)` where that puts the value among its own properties and
    /// asks nobody. Returns whether it did.
    pub(crate) fn set_plainly(&self, key: &PropertyKey, value: &JsValue) -> bool {
        if matches!(key, PropertyKey::Index(_)) || !self.writes_plainly() {
            return false;
        }
        let mut up = {
            let mut own = self.borrow_mut();
            if let Some(slot) = own.properties().shape.lookup(key) {
                let writable = slot.attributes.contains(SlotAttributes::WRITABLE)
                    && !slot.attributes.is_accessor_descriptor();
                if writable && let Some(at) = own.properties_mut().storage.get_mut(slot.index as usize)
                {
                    *at = value.clone();
                    return true;
                }
                return false;
            }
            if !own.extensible {
                return false;
            }
            own.prototype()
        };
        // Somebody above may have a setter for it, or say that it cannot be written.
        while let Some(o) = up {
            if !o.reads_plainly() || !fn_addr_eq(o.vtable().__set__, ORDINARY.__set__) {
                return false;
            }
            let o = o.borrow();
            if o.properties().shape.lookup(key).is_some() {
                return false;
            }
            up = o.prototype();
        }
        let mut own = self.borrow_mut();
        own.properties_mut().append(key.clone(), value.clone(), USUAL);
        true
    }

    /// `CreateDataProperty(self, key, value)` where nothing is in the way of that. Returns
    /// whether it did.
    pub(crate) fn create_plainly(&self, key: &PropertyKey, value: &JsValue) -> bool {
        if matches!(key, PropertyKey::Index(_)) || !self.writes_plainly() {
            return false;
        }
        let mut own = self.borrow_mut();
        if let Some(slot) = own.properties().shape.lookup(key) {
            if slot.attributes == USUAL
                && let Some(at) = own.properties_mut().storage.get_mut(slot.index as usize)
            {
                *at = value.clone();
                return true;
            }
            return false;
        }
        if !own.extensible {
            return false;
        }
        own.properties_mut().append(key.clone(), value.clone(), USUAL);
        true
    }

    /// Makes an object that has nothing yet the same as `from`, when that is a plain object
    /// with the same prototype and only usual properties. Returns whether it did.
    pub(crate) fn become_like(&self, from: &JsObject) -> bool {
        if JsObject::equals(self, from) || !self.writes_plainly() || !from.reads_plainly() {
            return false;
        }
        let from = from.borrow();
        let mut own = self.borrow_mut();
        let (is, to) = (from.properties(), own.properties());
        let bare = own.extensible
            && to.storage.is_empty()
            && to.shape.is_shared()
            && to.dense_len() == Some(0);
        let same = is.shape.is_shared() && is.dense_len() == Some(0);
        if !bare || !same || is.shape.prototype() != to.shape.prototype() {
            return false;
        }
        let mut usual = true;
        is.shape.each(|_, slot| usual &= slot.attributes == USUAL);
        if usual {
            let to = own.properties_mut();
            to.shape = is.shape.clone();
            to.storage = is.storage.clone();
        }
        usual
    }
}
