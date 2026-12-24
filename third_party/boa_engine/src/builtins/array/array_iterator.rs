//! This module implements the `ArrayIterator` object.
//!
//! More information:
//!  - [ECMAScript reference][spec]
//!
//! [spec]: https://tc39.es/ecma262/#sec-array-iterator-objects

use crate::{
    Context, JsData, JsResult,
    builtins::{
        Array, BuiltInBuilder, IntrinsicObject, JsValue, iterable::create_iter_result_object,
        typed_array::TypedArray,
    },
    context::intrinsics::Intrinsics,
    error::JsNativeError,
    js_string,
    object::JsObject,
    property::{Attribute, PropertyNameKind},
    realm::Realm,
    symbol::JsSymbol,
};
use thin_vec::ThinVec;
use boa_gc::{Finalize, Trace};

/// The Array Iterator object represents an iteration over an array. It implements the iterator protocol.
///
/// More information:
///  - [ECMAScript reference][spec]
///
/// [spec]: https://tc39.es/ecma262/#sec-array-iterator-objects
#[derive(Debug, Clone, Finalize, Trace, JsData)]
pub(crate) struct ArrayIterator {
    array: JsObject,
    next_index: u64,
    #[unsafe_ignore_trace]
    kind: PropertyNameKind,
    done: bool,
}

impl IntrinsicObject for ArrayIterator {
    fn init(realm: &Realm) {
        BuiltInBuilder::with_intrinsic::<Self>(realm)
            .prototype(realm.intrinsics().constructors().iterator().prototype())
            .static_method(Self::next, js_string!("next"), 0)
            .static_property(
                JsSymbol::to_string_tag(),
                js_string!("Array Iterator"),
                Attribute::CONFIGURABLE,
            )
            .build();
    }

    fn get(intrinsics: &Intrinsics) -> JsObject {
        intrinsics.objects().iterator_prototypes().array()
    }
}

impl ArrayIterator {
    fn new(array: JsObject, kind: PropertyNameKind) -> Self {
        Self {
            array,
            kind,
            next_index: 0,
            done: false,
        }
    }

    /// `CreateArrayIterator( array, kind )`
    ///
    /// Creates a new iterator over the given array.
    ///
    /// More information:
    ///  - [ECMA reference][spec]
    ///
    /// [spec]: https://tc39.es/ecma262/#sec-createarrayiterator
    pub(crate) fn create_array_iterator(
        array: JsObject,
        kind: PropertyNameKind,
        context: &Context,
    ) -> JsValue {
        let array_iterator = JsObject::from_proto_and_data_with_shared_shape(
            context.root_shape(),
            context.intrinsics().objects().iterator_prototypes().array(),
            Self::new(array, kind),
        );
        array_iterator.into()
    }

    /// %ArrayIteratorPrototype%.next( )
    ///
    /// Gets the next result in the array.
    ///
    /// More information:
    ///  - [ECMA reference][spec]
    ///
    /// [spec]: https://tc39.es/ecma262/#sec-%arrayiteratorprototype%.next
    pub(crate) fn next(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
        let object = this
            .as_object()
            .filter(JsObject::is::<Self>)
            .ok_or_else(|| JsNativeError::typ().with_message("`this` is not an ArrayIterator"))?;
        let next = Self::advance(&object, context)?;
        let done = next.is_none();
        Ok(create_iter_result_object(
            next.unwrap_or_default(),
            done,
            context,
        ))
    }

    /// The next value of the array iterator `object`, or `None` when there are no more.
    ///
    /// This is what [`Self::next`] does without the object that it says it in.
    pub(crate) fn advance(object: &JsObject, context: &mut Context) -> JsResult<Option<JsValue>> {
        // What is asked of the array may run a program, so the iterator is let go meanwhile.
        let Some(mut iterator) = object.downcast_ref::<Self>().map(|i| i.clone()) else {
            return Ok(None);
        };
        let next = iterator.go_on(context);
        if let Some(mut own) = object.downcast_mut::<Self>() {
            own.next_index = iterator.next_index;
            own.done = iterator.done;
        }
        next
    }

    /// The iterator over the values of `array` that nobody has an object of yet.
    pub(crate) fn of_values(array: JsObject) -> Self {
        Self::new(array, PropertyNameKind::Value)
    }

    /// The object that a program sees of it.
    pub(crate) fn into_object(self, context: &Context) -> JsObject {
        JsObject::from_proto_and_data_with_shared_shape(
            context.root_shape(),
            context.intrinsics().objects().iterator_prototypes().array(),
            self,
        )
        .upcast()
    }

    /// The next value where the array has it there and then, `Some(None)` after the last one.
    /// `None` when it is not as simple as that.
    #[inline]
    pub(crate) fn next_plainly(&mut self) -> Option<Option<JsValue>> {
        if self.done {
            return Some(None);
        }
        if !self.array.is_array() {
            return None;
        }
        let own = self.array.borrow();
        let properties = own.properties();
        let length = u64::try_from(properties.storage[0].as_i32()?).ok()?;
        if self.next_index >= length {
            self.done = true;
            return Some(None);
        }
        let index = u32::try_from(self.next_index).ok()?;
        let element = properties.get_dense_property(index)?;
        self.next_index += 1;
        Some(Some(element))
    }

    /// All values that are left, where the array has them there and then.
    pub(crate) fn rest_plainly(&mut self) -> Option<ThinVec<JsValue>> {
        if self.done || !self.array.is_array() || !matches!(self.kind, PropertyNameKind::Value) {
            return None;
        }
        let length = self.array.borrow().properties().storage[0].as_i32()?;
        let rest = super::dense::part(&self.array, self.next_index, u64::try_from(length).ok()?)?;
        self.done = true;
        Some(rest)
    }

    /// The next value, or `None` when there are no more.
    pub(crate) fn go_on(&mut self, context: &mut Context) -> JsResult<Option<JsValue>> {
        if self.done {
            return Ok(None);
        }
        let (array, index, kind) = (self.array.clone(), self.next_index, self.kind);

        let len = if let Some(f) = array.downcast_ref::<TypedArray>() {
            let buf = f.viewed_array_buffer().as_buffer();
            let Some(buf) = buf
                .bytes(std::sync::atomic::Ordering::SeqCst)
                .filter(|buf| !f.is_out_of_bounds(buf.len()))
            else {
                return Err(JsNativeError::typ()
                    .with_message("Cannot get value from out of bounds typed array")
                    .into());
            };

            f.array_length(buf.len())
        } else {
            array.length_of_array_like(context)?
        };

        let more = index < len;
        if !more {
            self.done = true;
            return Ok(None);
        }
        self.next_index = index + 1;
        if matches!(kind, PropertyNameKind::Key) {
            return Ok(Some(index.into()));
        }
        // Nobody can tell that an element that is there was not asked for.
        let there = u32::try_from(index)
            .ok()
            .filter(|_| array.is_array())
            .and_then(|i| array.borrow().properties().get_dense_property(i));
        let element = match there {
            Some(value) => value,
            None => array.get(index, context)?,
        };
        Ok(Some(match kind {
            PropertyNameKind::KeyAndValue => {
                Array::create_array_from_list([index.into(), element], context).into()
            }
            _ => element,
        }))
    }
}
