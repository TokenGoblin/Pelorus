//! A list that has its first few values in itself.

use boa_gc::{Finalize, Trace};
use std::ops::{Deref, DerefMut};

/// A list of values, of which up to `N` are kept in it and need no memory of their own. Most
/// objects have few properties, and most scopes few names that something in them is about.
#[derive(Clone, Debug, Trace, Finalize)]
pub(crate) enum Few<T: Default + Trace + Finalize, const N: usize> {
    /// So many of these. The others are what `T` is by default.
    Here([T; N], u8),
    There(Vec<T>),
}

impl<T: Default + Trace + Finalize, const N: usize> Default for Few<T, N> {
    #[inline]
    fn default() -> Self {
        Self::Here(std::array::from_fn(|_| T::default()), 0)
    }
}

impl<T: Default + Trace + Finalize, const N: usize> Few<T, N> {
    /// An empty one that is going to have so many values.
    #[inline]
    pub(crate) fn with_capacity(count: usize) -> Self {
        if count <= N {
            Self::default()
        } else {
            Self::There(Vec::with_capacity(count))
        }
    }

    /// So many values, all as they are by default.
    #[inline]
    pub(crate) fn of(count: usize) -> Self {
        if count <= N {
            Self::Here(std::array::from_fn(|_| T::default()), count as u8)
        } else {
            let mut all = Vec::new();
            all.resize_with(count, T::default);
            Self::There(all)
        }
    }

    /// The list as one with memory of its own.
    #[cold]
    fn moved(&mut self) -> &mut Vec<T> {
        if let Self::Here(few, count) = self {
            let count = usize::from(*count);
            let mut all = Vec::with_capacity(2 * N.max(2));
            all.extend(few.iter_mut().take(count).map(std::mem::take));
            *self = Self::There(all);
        }
        match self {
            Self::There(all) => all,
            Self::Here(..) => unreachable!("it was moved just now"),
        }
    }

    #[inline]
    pub(crate) fn push(&mut self, value: T) {
        match self {
            Self::Here(few, count) if usize::from(*count) < N => {
                few[usize::from(*count)] = value;
                *count += 1;
            }
            Self::Here(..) => self.moved().push(value),
            Self::There(all) => all.push(value),
        }
    }

    /// Put a value before the one at `at`.
    pub(crate) fn insert(&mut self, at: usize, value: T) {
        self.push(value);
        self[at..].rotate_right(1);
    }

    /// Take the value at `at` out.
    pub(crate) fn remove(&mut self, at: usize) -> T {
        self[at..].rotate_left(1);
        match self {
            Self::Here(few, count) => {
                *count -= 1;
                std::mem::take(&mut few[usize::from(*count)])
            }
            Self::There(all) => all.pop().unwrap_or_default(),
        }
    }

    /// Have so many values. New ones are what they are by default.
    pub(crate) fn grow_to(&mut self, count: usize) {
        while self.len() < count {
            self.push(T::default());
        }
    }
}

impl<T: Default + Trace + Finalize, const N: usize> Deref for Few<T, N> {
    type Target = [T];

    #[inline(always)]
    fn deref(&self) -> &[T] {
        match self {
            Self::Here(few, count) => &few[..usize::from(*count)],
            Self::There(all) => all,
        }
    }
}

impl<T: Default + Trace + Finalize, const N: usize> DerefMut for Few<T, N> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut [T] {
        match self {
            Self::Here(few, count) => &mut few[..usize::from(*count)],
            Self::There(all) => all,
        }
    }
}

impl<T: Default + Trace + Finalize, const N: usize, const M: usize> From<[T; M]> for Few<T, N> {
    #[inline]
    fn from(values: [T; M]) -> Self {
        values.into_iter().collect()
    }
}

impl<T: Default + Trace + Finalize, const N: usize> From<Vec<T>> for Few<T, N> {
    fn from(values: Vec<T>) -> Self {
        if values.len() <= N {
            values.into_iter().collect()
        } else {
            Self::There(values)
        }
    }
}

impl<T: Default + Trace + Finalize, const N: usize> FromIterator<T> for Few<T, N> {
    #[inline]
    fn from_iter<I: IntoIterator<Item = T>>(values: I) -> Self {
        let values = values.into_iter();
        let mut all = Self::with_capacity(values.size_hint().0);
        values.for_each(|v| all.push(v));
        all
    }
}
