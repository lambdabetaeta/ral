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

    pub(crate) fn from_list_arc(items: Option<Arc<imbl::Vector<Self>>>) -> Self {
        Self(Repr::List(items.filter(|v| !v.is_empty())))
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
    use std::borrow::Cow;
    use std::sync::Weak;

    fn list(value: &Value) -> ListRef<'_> {
        let View::List(items) = value.view() else {
            panic!("a list")
        };
        items
    }

    fn ints(value: &Value) -> Vec<Option<i64>> {
        list(value).iter().map(Value::as_int).collect()
    }

    fn tracked_record(step: usize) -> (Value, Weak<BuiltinEntry>) {
        let entry = Arc::new(BuiltinEntry::new(
            Cow::Owned(format!("step-{step}")),
            |_| {
                crate::typecheck::builtins::thunk(crate::typecheck::builtins::pure(
                    crate::ty::Ty::unit(),
                ))
            },
            "test-only",
            BuiltinBody::Static(|_, _, _| Ok(Value::UNIT)),
        ));
        let weak = Arc::downgrade(&entry);
        let record = Value::map(vec![
            ("entry".into(), Value::builtin(entry)),
            ("pad".into(), Value::string("xxxxxxxx")),
        ]);
        (record, weak)
    }

    #[test]
    fn empty_lists_share_zero_address_and_non_empty_preserve_identity() {
        assert_eq!(list(&Value::EMPTY_LIST).alloc_addr(), 0);
        assert_eq!(list(&Value::list(vec![])).alloc_addr(), 0);
        assert_eq!(list(&Value::from_list_arc(None)).alloc_addr(), 0);
        assert_eq!(
            list(&Value::from_list_arc(Some(Arc::new(Items::new())))).alloc_addr(),
            0
        );
        let shared = Arc::new(Items::from(vec![Value::int(1)]));
        assert_eq!(
            list(&Value::from_list_arc(Some(Arc::clone(&shared)))).alloc_addr(),
            Arc::as_ptr(&shared).addr()
        );
        assert!(list(&Value::EMPTY_LIST).is_empty());
        assert_eq!(list(&Value::EMPTY_LIST).iter().count(), 0);

        let xs = Value::list(vec![Value::int(1), Value::int(2)]);
        let addr = list(&xs).alloc_addr();
        assert_ne!(addr, 0);
        assert_eq!(list(&list(&xs).to_value()).alloc_addr(), addr);
        assert_eq!(list(&list(&xs).suffix(0)).alloc_addr(), addr);
        assert_eq!(list(&list(&xs).prefix(2)).alloc_addr(), addr);
        assert_eq!(list(&list(&xs).suffix(2)).alloc_addr(), 0);
        assert_eq!(list(&list(&xs).prefix(0)).alloc_addr(), 0);
    }

    #[test]
    fn cons_snoc_prefix_suffix_and_large_concat_leave_originals_alone() {
        let base = Value::list(vec![Value::int(1), Value::int(2), Value::int(3)]);
        assert_eq!(
            ints(&list(&base).cons(Value::int(0))),
            [0, 1, 2, 3].map(Some)
        );
        assert_eq!(
            ints(&list(&base).snoc(Value::int(4))),
            [1, 2, 3, 4].map(Some)
        );
        assert_eq!(ints(&list(&base).prefix(2)), [1, 2].map(Some));
        assert_eq!(ints(&list(&base).suffix(1)), [2, 3].map(Some));
        assert_eq!(ints(&base), [1, 2, 3].map(Some));

        let left = Value::list((0..100).map(Value::int).collect());
        let right = Value::list((100..200).map(Value::int).collect());
        let joined = list(&left).concat(list(&right));
        assert_eq!(ints(&joined), (0..200).map(Some).collect::<Vec<_>>());
    }

    #[test]
    fn fifo_queue_drops_every_dequeued_element() {
        const WIDTH: usize = 16;
        const STEPS: usize = 10_000;

        let mut initial = Vec::with_capacity(WIDTH);
        let mut weaks = Vec::with_capacity(WIDTH + STEPS);
        for i in 0..WIDTH {
            let (rec, weak) = tracked_record(i);
            initial.push(rec);
            weaks.push(weak);
        }
        let mut queue = Value::list(initial);
        for step in 0..STEPS {
            let tail = list(&queue).suffix(1);
            let (rec, weak) = tracked_record(WIDTH + step);
            weaks.push(weak);
            queue = list(&tail).snoc(rec);
        }
        assert_eq!(list(&queue).len(), WIDTH);
        assert!(
            weaks[..STEPS].iter().all(|w| w.upgrade().is_none()),
            "every dequeued element must have dropped"
        );
        assert!(
            weaks[STEPS..].iter().all(|w| w.upgrade().is_some()),
            "queued elements stay live"
        );
        drop(queue);
        assert!(weaks[STEPS..].iter().all(|w| w.upgrade().is_none()));
    }

    #[test]
    fn repeated_small_concats_stay_linear_and_exact() {
        const N: i64 = 16_000;

        let mut prepended = Value::EMPTY_LIST;
        for i in 0..N {
            let head = Value::list(vec![Value::int(i)]);
            prepended = list(&head).concat(list(&prepended));
        }
        assert_eq!(ints(&prepended), (0..N).rev().map(Some).collect::<Vec<_>>());

        let mut appended = Value::EMPTY_LIST;
        for i in 0..N {
            let pair = Value::list(vec![Value::int(2 * i), Value::int(2 * i + 1)]);
            appended = list(&appended).concat(list(&pair));
        }
        assert_eq!(ints(&appended), (0..2 * N).map(Some).collect::<Vec<_>>());
    }
}
