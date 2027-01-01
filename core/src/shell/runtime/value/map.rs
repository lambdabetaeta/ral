//! Persistent maps: one-layer views and `O(k log M)` updates over `imbl::OrdMap`.

use super::{Repr, Value};
use crate::shell::runtime::shared::Shared;
use crate::syntax::Name;
use std::num::NonZeroUsize;
use std::sync::Arc;

type Entries = imbl::OrdMap<Name, Value>;

/// A borrowed view of a map or record value.
#[derive(Debug, Clone, Copy)]
pub struct MapRef<'a>(&'a Shared<(Name, Value), Entries>);

impl Value {
    /// The last pair wins on a duplicate key.
    pub fn map(pairs: impl IntoIterator<Item = (String, Self)>) -> Self {
        Self::from_map(pairs.into_iter().collect())
    }

    /// Up to 16, a node's width, a block: in key order, no key twice.
    pub(crate) fn from_map(entries: Entries) -> Self {
        Self(Repr::Map(if entries.len() <= 16 {
            Shared::block(entries.into_iter())
        } else {
            Shared::Tree(Arc::new(entries))
        }))
    }
}

impl<'a> MapRef<'a> {
    pub(super) fn new(entries: &'a Shared<(Name, Value), Entries>) -> Self {
        Self(entries)
    }

    pub fn len(self) -> usize {
        self.0.parts().either(<[_]>::len, Entries::len)
    }

    pub fn is_empty(self) -> bool {
        matches!(self.0, Shared::Empty)
    }

    pub fn get(self, key: &str) -> Option<&'a Value> {
        self.0.parts().either(
            |block| {
                let found = block.binary_search_by(|(k, _)| k.as_ref().cmp(key));
                found.ok().map(|i| &block[i].1)
            },
            |tree| tree.get(key),
        )
    }

    pub fn contains_key(self, key: &str) -> bool {
        self.get(key).is_some()
    }

    fn pairs(self) -> impl DoubleEndedIterator<Item = (&'a Name, &'a Value)> + ExactSizeIterator {
        self.0.parts().map_either(
            |block| block.iter().map(|(key, value)| (key, value)),
            Entries::iter,
        )
    }

    /// By ascending key.
    pub fn iter(self) -> impl DoubleEndedIterator<Item = (&'a str, &'a Value)> + ExactSizeIterator {
        self.pairs().map(|(key, value)| (&**key, value))
    }

    pub fn keys(self) -> impl DoubleEndedIterator<Item = &'a Name> + ExactSizeIterator {
        self.pairs().map(|(key, _)| key)
    }

    /// Insert `updates` into a persistent clone of this map in `O(k log M)`.
    pub(crate) fn insert_many(self, updates: impl IntoIterator<Item = (Name, Value)>) -> Value {
        let mut updates = updates.into_iter().peekable();
        if updates.peek().is_none() {
            return self.to_value();
        }
        let mut entries = self.0.tree();
        for (key, value) in updates {
            entries.insert(key, value);
        }
        Value::from_map(entries)
    }

    /// `earlier` with this map's entries replacing its own, in `O(min(M, N) log max(M, N))`.
    pub(crate) fn laid_over(self, earlier: MapRef<'_>) -> Value {
        if self.is_empty() {
            earlier.to_value()
        } else if earlier.is_empty() {
            self.to_value()
        } else {
            Value::from_map(self.0.tree().union(earlier.0.tree()))
        }
    }

    pub fn to_value(self) -> Value {
        Value(Repr::Map(self.0.clone()))
    }

    pub(crate) fn alloc_addr(self) -> usize {
        self.0.addr().map_or(0, NonZeroUsize::get)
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
        assert!(m.keys().map(|key| &**key).eq(["", "b", "zz"]));
        assert_eq!(map(&m.to_value()).alloc_addr(), m.alloc_addr());
        assert_eq!(map(&m.insert_many([])).alloc_addr(), m.alloc_addr());
        for (key, expected) in [("", Some(0)), ("b", Some(2)), ("z", None)] {
            assert_eq!(m.get(key).and_then(Value::as_int), expected);
            assert_eq!(m.contains_key(key), expected.is_some());
        }
    }

    fn entry(i: i64) -> (Name, Value) {
        (format!("k{i:03}").into(), Value::int(i))
    }

    /// `value` has the entries `0..n`: a block up to 16, a tree beyond.
    fn holds(value: &Value, n: i64) {
        let m = map(value);
        assert_eq!(matches!(m.0, Shared::Tree(_)), n > 16, "{n}");
        let want: Vec<_> = (0..n).map(entry).collect();
        let pairs = want.iter().map(|(k, v)| (&**k, v));
        assert!(m.iter().eq(pairs.clone()) && m.iter().rev().eq(pairs.rev()));
        assert_eq!(m.len(), want.len());
        let found = |i| m.get(&entry(i).0).and_then(Value::as_int);
        assert!((0..=n).all(|i| found(i) == (i < n).then_some(i)));
    }

    #[test]
    fn a_small_map_is_a_block_however_it_is_reached() {
        let mut grown = Value::EMPTY_MAP;
        for n in 0..40 {
            holds(&grown, n);
            grown = map(&grown).insert_many([entry(n)]);
        }
        let mut cut: Entries = (0..40).map(entry).collect();
        for n in (0..40).rev() {
            cut.remove(&entry(n).0);
            holds(&Value::from_map(cut.clone()), n);
        }
    }

    #[test]
    fn a_map_spread_beside_an_empty_one_keeps_its_allocation() {
        use crate::shell::{evaluator, runtime::Mooring};
        let shell = &mut crate::test_helper::fresh_shell();
        let source = "{ |m| return [!{union $m [:]}, !{union [:] $m}, [:, ...$m]] }";
        let spreads = evaluator::run_source(source, shell).unwrap();
        for n in [1, 16, 17] {
            let m = Value::from_map((0..n).map(entry).collect());
            let args = vec![m.clone()];
            let made = evaluator::apply(&spreads, args, &Mooring::adrift(), shell).unwrap();
            let made = made.as_list("the spreads").unwrap();
            assert!((made.iter().map(|m| map(m).alloc_addr())).eq([map(&m).alloc_addr(); 3]));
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
