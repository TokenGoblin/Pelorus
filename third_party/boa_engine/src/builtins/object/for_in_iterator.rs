//! This module implements the `ForInIterator` object.
//!
//! More information:
//!  - [ECMAScript reference][spec]
//!
//! [spec]: https://tc39.es/ecma262/#sec-for-in-iterator-objects

use crate::{
    Context, JsResult, JsString, JsValue,
    object::{
        JsObject, internal_methods::InternalMethodPropertyContext, shape::slot::SlotAttributes,
    },
    property::PropertyKey,
};
use boa_gc::{Finalize, Trace};
use rustc_hash::FxHashSet;

/// The `ForInIterator` object represents an iteration over some specific object.
///
/// No program ever sees it, so it has no `next` method: what goes through a loop calls
/// [`ForInIterator::advance`].
///
/// More information:
///  - [ECMAScript reference][spec]
///
/// [spec]: https://tc39.es/ecma262/#sec-for-in-iterator-objects
#[derive(Debug, Clone, Finalize, Trace)]
pub(crate) struct ForInIterator {
    /// The object whose keys these are: the one that was asked for, or one above it.
    object: JsObject,
    /// Its keys, without those that were gone when it was their turn.
    keys: Vec<Key>,
    at: usize,
    /// Where the shape of the object was when they were read, if every change of its keys
    /// gives it another one.
    shape: Option<usize>,
    object_was_visited: bool,
    /// The keys of the objects below, once there is an object above that has any to compare.
    visited: FxHashSet<JsString>,
    /// Those of the objects below that are not in there yet.
    below: Vec<Key>,
}

/// The name of one, and whether it is enumerable where the object was one that says that
/// beforehand.
type Key = (JsString, Option<bool>);

impl ForInIterator {
    /// `CreateForInIterator( object )`
    ///
    /// Creates a new iterator over the given object.
    ///
    /// More information:
    ///  - [ECMA reference][spec]
    ///
    /// [spec]: https://tc39.es/ecma262/#sec-createforiniterator
    pub(crate) fn new(object: JsObject) -> Self {
        Self {
            object,
            keys: Vec::new(),
            at: 0,
            shape: None,
            object_was_visited: false,
            visited: FxHashSet::default(),
            below: Vec::new(),
        }
    }

    /// The next key where it is known beforehand and nothing below hides it.
    #[inline]
    pub(crate) fn next_plainly(&mut self) -> Option<JsValue> {
        if !self.object_was_visited || !self.visited.is_empty() || self.shape.is_none() {
            return None;
        }
        let (name, enumerable) = self.keys.get(self.at)?;
        let same = self.shape == Some(self.object.borrow().properties().shape.to_addr_usize());
        if !same || *enumerable != Some(true) {
            return None;
        }
        let name = name.clone();
        self.at += 1;
        Some(name.into())
    }

    /// Reads the keys of the object.
    fn read_keys(&mut self, context: &mut Context) -> JsResult<()> {
        self.object_was_visited = true;
        let keys = &mut self.keys;
        let mut named = true;
        // One that is not enumerable hides those above.
        let last = self.object.prototype().is_none();
        let plain = self.object.each_own(false, |key, attributes, _| {
            let enumerable = attributes.contains(SlotAttributes::ENUMERABLE);
            if last && !enumerable {
                return;
            }
            let name = match key {
                PropertyKey::String(name) => name.clone(),
                PropertyKey::Index(i) => {
                    named = false;
                    JsString::from(i.get())
                }
                PropertyKey::Symbol(_) => return,
            };
            keys.push((name, Some(enumerable)));
        });
        if plain {
            let object = self.object.borrow();
            let shape = &object.properties().shape;
            self.shape = (named && shape.is_shared()).then(|| shape.to_addr_usize());
            return Ok(());
        }
        self.shape = None;
        let all = self
            .object
            .__own_property_keys__(&mut InternalMethodPropertyContext::new(context))?;
        self.keys.extend(all.into_iter().filter_map(|key| {
            let name = match key {
                PropertyKey::String(name) => name,
                PropertyKey::Index(i) => i.get().into(),
                PropertyKey::Symbol(_) => return None,
            };
            Some((name, None))
        }));
        Ok(())
    }

    /// The next key, or `None` after the last.
    ///
    /// More information:
    ///  - [ECMA reference][spec]
    ///
    /// [spec]: https://tc39.es/ecma262/#sec-%foriniteratorprototype%.next
    pub(crate) fn advance(&mut self, context: &mut Context) -> JsResult<Option<JsValue>> {
        let this = self;
        loop {
            if !this.object_was_visited {
                this.read_keys(context)?;
                // The keys below hide those that are here, if there are any.
                let any = this.keys.iter().any(|k| k.1 != Some(false));
                if any && !this.below.is_empty() {
                    this.visited
                        .extend(std::mem::take(&mut this.below).into_iter().map(|k| k.0));
                }
            }
            // Nothing was taken away as long as the shape is the same.
            let same = this
                .shape
                .is_some_and(|s| s == this.object.borrow().properties().shape.to_addr_usize());
            while let Some((name, enumerable)) = this.keys.get(this.at) {
                let enumerable = if this.visited.contains(name) {
                    this.at += 1;
                    continue;
                } else if same && let Some(enumerable) = *enumerable {
                    enumerable
                } else {
                    let own = this.object.__get_own_property__(
                        &PropertyKey::from(name.clone()),
                        &mut InternalMethodPropertyContext::new(context),
                    )?;
                    let Some(own) = own else {
                        this.keys.remove(this.at);
                        continue;
                    };
                    own.expect_enumerable()
                };
                let name = enumerable.then(|| name.clone());
                this.at += 1;
                if let Some(name) = name {
                    return Ok(Some(name.into()));
                }
            }
            let Some(up) = this.object.prototype() else {
                return Ok(None);
            };
            this.object = up;
            this.object_was_visited = false;
            this.below.append(&mut this.keys);
            this.at = 0;
        }
    }
}
