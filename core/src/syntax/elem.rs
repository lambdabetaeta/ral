use serde::{Deserialize, Serialize};
use strum::IntoStaticStr;

/// What a list or an argv lists: one element, or `...x`, whose elements stand there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, IntoStaticStr)]
pub enum Elem<T> {
    Single(T),
    Spread(T),
}

/// What a record or a map lists: a key and its value, or `...x`, another's entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, IntoStaticStr)]
pub enum Keyed<K, V> {
    Entry(K, V),
    Spread(V),
}

impl<T> Elem<T> {
    pub(crate) fn single(&self) -> Option<&T> {
        match self {
            Self::Single(v) => Some(v),
            Self::Spread(_) => None,
        }
    }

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
