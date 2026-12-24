//! Shorter ways for arrays whose elements lie one after the other, all of them there: what
//! the methods do to those an element at a time is done to all of them at once. Every way is
//! taken only where no program can tell, and says so by giving nothing where it is not.

use thin_vec::ThinVec;

use crate::object::{IndexedProperties, JsObject};
use crate::{Context, JsValue};

/// How many elements an array has, if it is as `[]` makes it: dense, with no properties of
/// its own, the usual prototype and room to grow, and nobody gave a prototype elements. What
/// is written to it anywhere up to its end goes nowhere else.
pub(crate) fn simple_len(array: &JsObject, context: &Context) -> Option<u32> {
    if !array.is_array() {
        return None;
    }
    let intrinsics = context.intrinsics();
    let len = {
        let own = array.borrow();
        let template = intrinsics.templates().array().shape().to_addr_usize();
        if !own.extensible || own.properties().shape.to_addr_usize() != template {
            return None;
        }
        let len = u32::try_from(own.properties().storage[0].as_i32()?).ok()?;
        if own.properties().dense_len() != Some(len as usize) {
            return None;
        }
        len
    };
    // What comes of a write to an element that is not there is for the prototypes to say.
    let constructors = intrinsics.constructors();
    let (first, second) = (
        constructors.array().prototype(),
        constructors.object().prototype(),
    );
    if JsObject::equals(array, &first) {
        return None;
    }
    let plain = |o: &JsObject, next: Option<&JsObject>| {
        let o = o.borrow();
        let same = match (o.prototype(), next) {
            (Some(p), Some(next)) => JsObject::equals(&p, next),
            (None, None) => true,
            _ => false,
        };
        same && o.properties().dense_len() == Some(0)
    };
    (plain(&first, Some(&second)) && plain(&second, None)).then_some(len)
}

/// Whether the first `len` elements of an array are all there and lie in a row, so that
/// reading them runs nothing.
fn is_whole(array: &JsObject, len: u64) -> bool {
    array.is_array()
        && array
            .borrow()
            .properties()
            .dense_len()
            .is_some_and(|there| there as u64 >= len)
}

/// The elements from `from` up to `to`.
pub(crate) fn part(array: &JsObject, from: u64, to: u64) -> Option<ThinVec<JsValue>> {
    if !is_whole(array, to) {
        return None;
    }
    let (from, to) = (from as usize, to as usize);
    if from >= to {
        return Some(ThinVec::new());
    }
    let own = array.borrow();
    Some(match &own.properties().indexed_properties {
        IndexedProperties::DenseI32(all) => all[from..to].iter().map(|n| (*n).into()).collect(),
        IndexedProperties::DenseF64(all) => all[from..to].iter().map(|n| (*n).into()).collect(),
        IndexedProperties::DenseElement(all) => all[from..to].iter().cloned().collect(),
        _ => return None,
    })
}

/// The first element from `from` on, of `len`, that is the one that is looked for.
pub(super) fn find(
    array: &JsObject,
    (from, len): (u64, u64),
    same: impl Fn(&JsValue) -> bool,
) -> Option<Option<u64>> {
    if !is_whole(array, len) {
        return None;
    }
    let own = array.borrow();
    let range = from.min(len) as usize..len as usize;
    let at = match &own.properties().indexed_properties {
        IndexedProperties::DenseI32(all) => all[range].iter().position(|n| same(&(*n).into())),
        IndexedProperties::DenseF64(all) => all[range].iter().position(|n| same(&(*n).into())),
        IndexedProperties::DenseElement(all) => all[range].iter().position(same),
        _ => return None,
    };
    Some(at.map(|at| from + at as u64))
}

/// Puts `items` in the place of `count` elements from `at` on, and says which those were.
pub(super) fn replace(
    array: &JsObject,
    (at, count): (u64, u64),
    items: &[JsValue],
    context: &Context,
) -> Option<ThinVec<JsValue>> {
    let len = u64::from(simple_len(array, context)?);
    let end = at.checked_add(count).filter(|end| *end <= len)?;
    let new = i32::try_from(len - count + items.len() as u64).ok()?;
    let range = at as usize..end as usize;
    let mut own = array.borrow_mut();
    let properties = own.properties_mut();
    let storage = &mut properties.indexed_properties;
    // Numbers stay numbers where what comes in is of their kind.
    let ints: Option<Vec<i32>> = match storage {
        IndexedProperties::DenseI32(_) => items.iter().map(JsValue::as_i32).collect(),
        _ => None,
    };
    let gone = match (&mut *storage, ints) {
        (IndexedProperties::DenseI32(all), Some(ints)) => {
            let gone = all[range.clone()].iter().map(|n| (*n).into()).collect();
            all.splice(range, ints).for_each(drop);
            gone
        }
        (IndexedProperties::DenseF64(all), _) if items.is_empty() => {
            all.drain(range).map(JsValue::from).collect()
        }
        (IndexedProperties::DenseElement(all), _) => {
            all.splice(range, items.iter().cloned()).collect()
        }
        _ => {
            let mut all: ThinVec<JsValue> = match storage {
                IndexedProperties::DenseI32(all) => all.iter().map(|n| (*n).into()).collect(),
                IndexedProperties::DenseF64(all) => all.iter().map(|n| (*n).into()).collect(),
                _ => return None,
            };
            let gone = all.splice(range, items.iter().cloned()).collect();
            *storage = IndexedProperties::DenseElement(all);
            gone
        }
    };
    properties.storage[0] = JsValue::new(new);
    Some(gone)
}

/// Whether an array is there to be filled: with no elements yet, whatever its length says,
/// and nothing about it that a program changed.
pub(super) fn is_new(array: &JsObject, context: &Context) -> bool {
    let template = context.intrinsics().templates().array().shape().to_addr_usize();
    let own = array.borrow();
    array.is_array()
        && own.extensible
        && own.properties().shape.to_addr_usize() == template
        && own.properties().dense_len() == Some(0)
}

/// Gives an array that [`is_new`] these elements and no others.
pub(super) fn fill(array: &JsObject, elements: ThinVec<JsValue>) {
    let len = elements.len();
    let mut own = array.borrow_mut();
    let properties = own.properties_mut();
    properties.indexed_properties = IndexedProperties::from_dense_js_value(elements);
    properties.storage[0] = JsValue::new(len);
}

/// Puts elements after the last one of an array.
pub(crate) fn extend(array: &JsObject, items: &[JsValue], context: &Context) -> bool {
    let Some(len) = simple_len(array, context) else {
        return false;
    };
    items.is_empty() || replace(array, (len.into(), 0), items, context).is_some()
}
