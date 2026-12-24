//! Persistent maps: one-layer views and `O(k log M)` updates over `imbl::OrdMap`.

use super::{Repr, Value};
use crate::syntax::Name;
use std::sync::{Arc, LazyLock};

type Entries = imbl::OrdMap<Name, Value>;

static EMPTY: LazyLock<Entries> = LazyLock::new(Entries::new);

/// A borrowed view of a map or record value.
#[derive(Debug, Clone, Copy)]
pub struct MapRef<'a>(Option<&'a Arc<Entries>>);

impl Value {
    /// The last pair wins on a duplicate key.
    pub fn map(pairs: impl IntoIterator<Item = (String, Self)>) -> Self {
        let entries: Entries = pairs
            .into_iter()
            .map(|(key, value)| (Name::from(key), value))
            .collect();
        Self::from_map(entries)
    }

    pub(crate) fn from_map(entries: Entries) -> Self {
        if entries.is_empty() {
            Self::EMPTY_MAP
        } else {
            Self(Repr::Map(Some(Arc::new(entries))))
        }
    }
}

impl<'a> MapRef<'a> {
    pub(super) fn new(entries: Option<&'a Arc<Entries>>) -> Self {
        Self(entries)
    }

    pub fn len(self) -> usize {
        self.0.map_or(0, |entries| entries.len())
    }

    pub fn is_empty(self) -> bool {
        self.0.is_none()
    }

    pub fn get(self, key: &str) -> Option<&'a Value> {
        self.0?.get(key)
    }

    pub fn contains_key(self, key: &str) -> bool {
        self.0.is_some_and(|entries| entries.contains_key(key))
    }

    /// By ascending key.
    pub fn iter(self) -> impl DoubleEndedIterator<Item = (&'a str, &'a Value)> + ExactSizeIterator {
        self.0
            .map_or(&*EMPTY, Arc::as_ref)
            .iter()
            .map(|(key, value)| (&**key, value))
    }

    pub fn keys(self) -> impl DoubleEndedIterator<Item = &'a str> + ExactSizeIterator {
        self.0.map_or(&*EMPTY, Arc::as_ref).keys().map(|key| &**key)
    }

    /// Insert `updates` into a persistent clone of this map in `O(k log M)`.
    pub(crate) fn insert_many(self, updates: impl IntoIterator<Item = (Name, Value)>) -> Value {
        let mut updates = updates.into_iter().peekable();
        if updates.peek().is_none() {
            return self.to_value();
        }
        let mut entries = self.0.map_or_else(Entries::new, |m| (**m).clone());
        for (key, value) in updates {
            entries.insert(key, value);
        }
        Value::from_map(entries)
    }

    /// Keys in `later` replace those in `self`, in `O(min(M, N) log max(M, N))`.
    pub(crate) fn union(self, later: Self) -> Value {
        match (self.0, later.0) {
            (None, _) => later.to_value(),
            (_, None) => self.to_value(),
            (Some(earlier), Some(later)) => {
                Value::from_map((**later).clone().union((**earlier).clone()))
            }
        }
    }

    pub fn to_value(self) -> Value {
        Value(Repr::Map(self.0.cloned()))
    }

    pub(crate) fn alloc_addr(self) -> usize {
        self.0.map_or(0, |arc| Arc::as_ptr(arc).addr())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::runtime::View;

    fn built(entries: &[(&str, i64)]) -> Value {
        Value::map(
            entries
                .iter()
                .map(|(k, n)| ((*k).to_owned(), Value::int(*n))),
        )
    }

    fn map(value: &Value) -> MapRef<'_> {
        let View::Map(entries) = value.view() else {
            panic!("a map")
        };
        entries
    }

    #[test]
    fn a_map_iterates_in_key_order_and_keeps_its_allocation() {
        assert_eq!(map(&Value::map([])).alloc_addr(), 0);
        let value = built(&[("zz", 9), ("b", 2), ("", 0)]);
        let m = map(&value);
        assert_eq!((m.len(), m.is_empty()), (3, false));
        assert_eq!(m.keys().collect::<Vec<_>>(), ["", "b", "zz"]);
        assert_eq!(map(&m.to_value()).alloc_addr(), m.alloc_addr());
        assert_eq!(map(&m.insert_many([])).alloc_addr(), m.alloc_addr());
        for (key, expected) in [("", Some(0)), ("b", Some(2)), ("z", None)] {
            assert_eq!(m.get(key).and_then(Value::as_int), expected);
            assert_eq!(m.contains_key(key), expected.is_some());
        }
    }

    #[test]
    fn equality_distinguishes_values_and_keys() {
        let base = built(&[("a", 1), ("b", 2)]);
        for other in [
            &[("a", 1), ("b", 3)][..],
            &[("a", 1), ("c", 2)],
            &[("a", 1)],
        ] {
            assert!(base != built(other) && built(other) != base);
        }
    }

    /// The last of a repeated key wins, and an update leaves its base alone.
    #[test]
    fn a_later_entry_replaces_an_earlier_one() {
        let base = built(&[("b", 1), ("b", 2), ("a", 1)]);
        let update = [("b", 20), ("c", 30)].map(|(k, n)| (Name::from(k), Value::int(n)));
        assert_eq!(
            map(&base).insert_many(update),
            built(&[("a", 1), ("b", 20), ("c", 30)])
        );
        assert_eq!(base, built(&[("a", 1), ("b", 2)]));
    }
}
