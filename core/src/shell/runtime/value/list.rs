//! Persistent lists: one-layer views and operations over `imbl::Vector<Value>`.

use super::{Repr, Value};
use std::sync::{Arc, LazyLock};

type Items = imbl::Vector<Value>;

/// Push the smaller side element-by-element up to this width to avoid
/// `imbl::Vector::append`'s relaxed-RRB tree degradation on repeated small appends.
const SMALL_CONCAT: usize = 64;

static EMPTY: LazyLock<Items> = LazyLock::new(Items::new);

/// A borrowed view of a list value.
#[derive(Debug, Clone, Copy)]
pub struct ListRef<'a>(Option<&'a Arc<Items>>);

impl Value {
    pub fn list(items: Vec<Self>) -> Self {
        Self::from_vec(items.into_iter().collect())
    }

    pub(crate) fn from_vec(items: Items) -> Self {
        if items.is_empty() {
            Self::EMPTY_LIST
        } else {
            Self(Repr::List(Some(Arc::new(items))))
        }
    }
}

impl<'a> ListRef<'a> {
    pub(super) fn new(items: Option<&'a Arc<Items>>) -> Self {
        Self(items)
    }

    pub fn len(self) -> usize {
        self.0.map_or(0, |items| items.len())
    }

    pub fn is_empty(self) -> bool {
        self.0.is_none()
    }

    pub fn get(self, index: usize) -> Option<&'a Value> {
        self.0?.get(index)
    }

    pub fn iter(self) -> impl DoubleEndedIterator<Item = &'a Value> + ExactSizeIterator {
        self.0.map_or(&*EMPTY, Arc::as_ref).iter()
    }

    /// `[head, ...self]`, amortized O(1).
    pub fn cons(self, head: Value) -> Value {
        let mut items = self.0.map_or_else(Items::new, |v| (**v).clone());
        items.push_front(head);
        Value::from_vec(items)
    }

    /// `[...self, last]`, amortized O(1).
    pub fn snoc(self, last: Value) -> Value {
        let mut items = self.0.map_or_else(Items::new, |v| (**v).clone());
        items.push_back(last);
        Value::from_vec(items)
    }

    /// `[...self, ...other]`: O(1) when either side is empty, pushes the smaller
    /// side element-by-element when `min(M, N) <= 64`, otherwise `imbl::Vector::append`.
    pub fn concat(self, other: ListRef<'_>) -> Value {
        let Some(left) = self.0 else {
            return other.to_value();
        };
        let Some(right) = other.0 else {
            return self.to_value();
        };
        if right.len() <= left.len() && right.len() <= SMALL_CONCAT {
            let mut items = (**left).clone();
            for elem in right.iter() {
                items.push_back(elem.clone());
            }
            Value::from_vec(items)
        } else if left.len() <= SMALL_CONCAT {
            let mut items = (**right).clone();
            for elem in left.iter().rev() {
                items.push_front(elem.clone());
            }
            Value::from_vec(items)
        } else {
            let mut items = (**left).clone();
            items.append((**right).clone());
            Value::from_vec(items)
        }
    }

    /// The first `len` elements, in O(log n).
    pub fn prefix(self, len: usize) -> Value {
        if len == 0 {
            return Value::EMPTY_LIST;
        }
        let Some(items) = self.0 else {
            return Value::EMPTY_LIST;
        };
        if len >= items.len() {
            self.to_value()
        } else {
            Value::from_vec(items.take(len))
        }
    }

    /// The elements from `from` on, in O(log n).
    pub fn suffix(self, from: usize) -> Value {
        if from == 0 {
            return self.to_value();
        }
        let Some(items) = self.0 else {
            return Value::EMPTY_LIST;
        };
        if from >= items.len() {
            Value::EMPTY_LIST
        } else {
            Value::from_vec(items.skip(from))
        }
    }

    pub fn to_value(self) -> Value {
        Value(Repr::List(self.0.cloned()))
    }

    pub(crate) fn alloc_addr(self) -> usize {
        self.0.map_or(0, |arc| Arc::as_ptr(arc).addr())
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
        for whole in [
            list(&xs).to_value(),
            list(&xs).suffix(0),
            list(&xs).prefix(2),
        ] {
            assert_eq!(list(&whole).alloc_addr(), addr);
        }
        for none in [list(&xs).suffix(2), list(&xs).prefix(0)] {
            assert_eq!(list(&none).alloc_addr(), 0);
        }
    }

    #[test]
    fn building_from_a_list_leaves_it_alone() {
        let base = ints(1..4);
        assert_eq!(list(&base).cons(Value::int(0)), ints(0..4));
        assert_eq!(list(&base).snoc(Value::int(4)), ints(1..5));
        assert_eq!(list(&base).prefix(2), ints(1..3));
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
