//! Persistent lists: one-layer views and operations over `imbl::Vector<Value>`.

use super::{Repr, Value};
use crate::shell::runtime::shared::Shared;
use either::Either;
use std::num::NonZeroUsize;
use std::sync::Arc;

type Items = imbl::Vector<Value>;

/// Push the smaller side element-by-element up to this width to avoid
/// `imbl::Vector::append`'s relaxed-RRB tree degradation on repeated small appends.
const SMALL_CONCAT: usize = 64;

/// A borrowed view of a list value.
#[derive(Debug, Clone, Copy)]
pub struct ListRef<'a>(&'a Shared<Value, Items>);

impl Value {
    pub fn list(items: Vec<Self>) -> Self {
        Self::from_vec(items.into_iter().collect())
    }

    /// Below 64 a block; from 64, which fills a node, a tree.
    pub(crate) fn from_vec(items: Items) -> Self {
        Self(Repr::List(if items.len() < 64 {
            Shared::block(items.into_iter())
        } else {
            Shared::Tree(Arc::new(items))
        }))
    }
}

impl<'a> ListRef<'a> {
    pub(super) fn new(items: &'a Shared<Value, Items>) -> Self {
        Self(items)
    }

    pub fn len(self) -> usize {
        self.0.parts().either(<[_]>::len, Items::len)
    }

    pub fn is_empty(self) -> bool {
        matches!(self.0, Shared::Empty)
    }

    pub fn get(self, index: usize) -> Option<&'a Value> {
        self.0
            .parts()
            .either(|block| block.get(index), |tree| tree.get(index))
    }

    pub fn iter(self) -> impl DoubleEndedIterator<Item = &'a Value> + ExactSizeIterator {
        self.0.parts().map_either(<[_]>::iter, Items::iter)
    }

    /// `[head, ...self]`, amortized O(1).
    pub fn cons(self, head: Value) -> Value {
        let mut items = self.0.tree();
        items.push_front(head);
        Value::from_vec(items)
    }

    /// `[...self, last]`, amortized O(1).
    pub fn snoc(self, last: Value) -> Value {
        let mut items = self.0.tree();
        items.push_back(last);
        Value::from_vec(items)
    }

    /// `[...self, ...other]`: O(1) when either side is empty, pushes the smaller
    /// side element-by-element when `min(M, N) <= 64`, otherwise `imbl::Vector::append`.
    pub fn concat(self, other: ListRef<'_>) -> Value {
        if self.is_empty() {
            return other.to_value();
        }
        if other.is_empty() {
            return self.to_value();
        }
        if other.len() <= self.len() && other.len() <= SMALL_CONCAT {
            let mut items = self.0.tree();
            for elem in other.iter() {
                items.push_back(elem.clone());
            }
            Value::from_vec(items)
        } else if self.len() <= SMALL_CONCAT {
            let mut items = other.0.tree();
            for elem in self.iter().rev() {
                items.push_front(elem.clone());
            }
            Value::from_vec(items)
        } else {
            let mut items = self.0.tree();
            items.append(other.0.tree());
            Value::from_vec(items)
        }
    }

    /// The elements from `from` on, in O(log n).
    pub fn suffix(self, from: usize) -> Value {
        if from == 0 {
            return self.to_value();
        }
        match self.0.parts() {
            Either::Left(block) => {
                Value(Repr::List(Shared::block(block.iter().skip(from).cloned())))
            }
            Either::Right(tree) => Value::from_vec(tree.skip(from)),
        }
    }

    pub fn to_value(self) -> Value {
        Value(Repr::List(self.0.clone()))
    }

    pub(crate) fn alloc_addr(self) -> usize {
        self.0.addr().map_or(0, NonZeroUsize::get)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtin::{BuiltinBody, BuiltinEntry};
    use crate::shell::runtime::View;
    use crate::typecheck::builtins::{pure, thunk};

    fn list(value: &Value) -> ListRef<'_> {
        let View::List(items) = value.view() else {
            panic!("a list")
        };
        items
    }

    fn ints(range: std::ops::Range<i64>) -> Value {
        Value::list(range.map(Value::int).collect())
    }

    #[test]
    fn an_empty_list_has_no_allocation_and_a_whole_slice_keeps_its_own() {
        for empty in [
            Value::EMPTY_LIST,
            Value::list(vec![]),
            Value::from_vec(Items::new()),
        ] {
            assert_eq!(list(&empty).alloc_addr(), 0);
        }
        let xs = ints(0..2);
        let addr = list(&xs).alloc_addr();
        assert_ne!(addr, 0);
        for whole in [list(&xs).to_value(), list(&xs).suffix(0)] {
            assert_eq!(list(&whole).alloc_addr(), addr);
        }
        assert_eq!(list(&list(&xs).suffix(2)).alloc_addr(), 0);
    }

    /// `value` is `want`: a block below 64, a tree from there on.
    fn holds(value: &Value, want: std::ops::Range<i64>) {
        let (items, n) = (list(value), want.end - want.start);
        assert_eq!(matches!(items.0, Shared::Tree(_)), n >= 64, "{n}");
        let want = want.map(Some);
        assert!(items.iter().map(Value::as_int).eq(want.clone()));
        assert!((items.iter().rev().map(Value::as_int)).eq(want.clone().rev()));
        assert!((0..items.len()).map(|i| items.get(i)?.as_int()).eq(want));
        assert!(items.get(items.len()).is_none());
    }

    /// Grown by one, cut by one, and cut at once.
    #[test]
    fn a_short_list_is_a_block_however_it_is_reached() {
        const TOP: i64 = 165;
        let (all, mut grown) = (ints(0..TOP), Value::EMPTY_LIST);
        let mut cut = all.clone();
        for (from, i) in (0..=TOP).enumerate() {
            holds(&grown, 0..i);
            holds(&cut, i..TOP);
            holds(&list(&all).suffix(from), i..TOP);
            grown = list(&grown).snoc(Value::int(i));
            cut = list(&cut).suffix(1);
        }
    }

    #[test]
    fn building_from_a_list_leaves_it_alone() {
        let base = ints(1..4);
        assert_eq!(list(&base).cons(Value::int(0)), ints(0..4));
        assert_eq!(list(&base).snoc(Value::int(4)), ints(1..5));
        assert_eq!(list(&base).suffix(1), ints(2..4));
        assert_eq!(base, ints(1..4));
        assert_eq!(
            list(&ints(0..100)).concat(list(&ints(100..200))),
            ints(0..200)
        );
    }

    #[test]
    fn repeated_small_concats_are_exact() {
        const N: i64 = 2_000;
        let (mut before, mut after) = (Value::EMPTY_LIST, Value::EMPTY_LIST);
        for i in 0..N {
            before = list(&ints(N - 1 - i..N - i)).concat(list(&before));
            after = list(&after).concat(list(&ints(2 * i..2 * i + 2)));
        }
        assert_eq!((before, after), (ints(0..N), ints(0..2 * N)));
    }

    #[test]
    fn fifo_queue_drops_every_dequeued_element() {
        const WIDTH: usize = 16;
        const STEPS: usize = 1_000;
        let mut weaks = Vec::new();
        let mut queue = Value::EMPTY_LIST;
        for step in 0..WIDTH + STEPS {
            let entry = Arc::new(BuiltinEntry::new(
                "tracked".into(),
                |_| thunk(pure(crate::ty::Ty::unit())),
                "test-only",
                BuiltinBody::Static(|_, _, _| Ok(Value::UNIT)),
            ));
            weaks.push(Arc::downgrade(&entry));
            if step >= WIDTH {
                queue = list(&queue).suffix(1);
            }
            queue = list(&queue).snoc(Value::builtin(entry));
        }
        let live = |weak: &std::sync::Weak<BuiltinEntry>| weak.upgrade().is_some();
        let (dequeued, queued) = weaks.split_at(STEPS);
        assert!(!dequeued.iter().any(live) && queued.iter().all(live));
        drop(queue);
        assert!(!queued.iter().any(live));
    }
}
