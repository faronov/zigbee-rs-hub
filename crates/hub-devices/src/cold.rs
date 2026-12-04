//! Data most devices never have, kept behind one pointer that stays null
//! until something is written (a device's refused definitions, warnings,
//! self-description progress, reporting readbacks …).

use std::fmt;
use std::ops::{Deref, DerefMut};

/// A value with an empty state that most owners keep: [`Cold`] holds it.
pub trait ColdData: Default + Send + Sync + 'static {
    /// The shared empty value (what an unset [`Cold`] reads as).
    fn empty() -> &'static Self;
    /// Whether this is the empty value (an emptied [`Cold`] is released
    /// by [`Cold::tidy`]).
    fn is_empty(&self) -> bool;
}

/// `T`, allocated on first write: reads of an unset one see
/// [`ColdData::empty`]. Mutable access allocates; [`Cold::tidy`] releases
/// an emptied one.
#[derive(Default, Clone)]
pub struct Cold<T: ColdData>(Option<Box<T>>);

impl<T: ColdData> Cold<T> {
    /// Releases the value if it is empty.
    pub fn tidy(&mut self) {
        if self.0.as_deref().is_some_and(T::is_empty) {
            self.0 = None;
        }
    }

    /// Whether the value is allocated.
    pub fn is_set(&self) -> bool {
        self.0.is_some()
    }

    /// The value if it is allocated (clearing what an unset one does not
    /// have allocates nothing).
    pub fn if_set(&mut self) -> Option<&mut T> {
        self.0.as_deref_mut()
    }
}

impl<T: ColdData> Deref for Cold<T> {
    type Target = T;
    fn deref(&self) -> &T {
        match &self.0 {
            Some(b) => b,
            None => T::empty(),
        }
    }
}

impl<T: ColdData> DerefMut for Cold<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.0.get_or_insert_with(Box::default)
    }
}

impl<T: ColdData> From<T> for Cold<T> {
    /// `v`, allocated unless it is empty.
    fn from(v: T) -> Self {
        Self((!v.is_empty()).then(|| Box::new(v)))
    }
}

impl<T: ColdData + PartialEq> PartialEq for Cold<T> {
    fn eq(&self, o: &Self) -> bool {
        **self == **o
    }
}

impl<T: ColdData + fmt::Debug> fmt::Debug for Cold<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        (**self).fmt(f)
    }
}

/// Implements [`ColdData::empty`] for a type with a `Default` value.
#[macro_export]
#[doc(hidden)]
macro_rules! cold_empty {
    ($t:ty) => {
        fn empty() -> &'static Self {
            static EMPTY: std::sync::OnceLock<$t> = std::sync::OnceLock::new();
            EMPTY.get_or_init(<$t>::default)
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Default, Clone, PartialEq)]
    struct Notes {
        list: Vec<String>,
    }

    impl ColdData for Notes {
        cold_empty!(Notes);
        fn is_empty(&self) -> bool {
            self.list.is_empty()
        }
    }

    #[test]
    fn allocated_on_write_released_when_emptied() {
        let mut c: Cold<Notes> = Cold::default();
        assert!(c.list.is_empty() && !c.is_set());
        c.list.push("a".into());
        assert!(c.is_set());
        assert_eq!(c.list, ["a"]);
        c.tidy();
        assert!(c.is_set(), "not empty");
        c.list.clear();
        c.tidy();
        assert!(!c.is_set());
        assert_eq!(
            std::mem::size_of::<Cold<Notes>>(),
            std::mem::size_of::<usize>()
        );
    }
}
