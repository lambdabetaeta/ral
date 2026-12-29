use serde::{Deserialize, Serialize};
use strum::IntoStaticStr;

/// What a bracket or an argv lists: one element, or `...x`, whose elements stand there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, IntoStaticStr)]
pub enum Elem<T, S = T> {
    Single(T),
    Spread(S),
}

/// A key and its value, or `...x`, another collection's entries.
pub type Entry<K, V> = Elem<(K, V), V>;

impl<T, S> Elem<T, S> {
    pub(crate) fn single(&self) -> Option<&T> {
        match self {
            Self::Single(v) => Some(v),
            Self::Spread(_) => None,
        }
    }
}

impl<T> Elem<T> {
    /// The slot's value, whichever form it takes.
    pub(crate) fn slot(&self) -> &T {
        match self {
            Self::Single(v) | Self::Spread(v) => v,
        }
    }

    pub(crate) fn map<U>(&self, f: impl FnOnce(&T) -> U) -> Elem<U> {
        match self {
            Self::Single(v) => Elem::Single(f(v)),
            Self::Spread(v) => Elem::Spread(f(v)),
        }
    }
}
