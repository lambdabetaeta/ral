//! First-order values for [`datum`] codecs. Container destruction and token
//! traversal are iterative.

pub(crate) mod byte_encoding;
mod bytes;
pub mod datum;
mod finite;
pub mod json;
pub mod print;
pub mod token;

pub use bytes::Bytes;
pub use finite::Finite;
pub use token::{Token, Tokens};

use crate::data::datum::Datum;
use crate::text::plural;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use thiserror::Error;

/// An immutable string, shared on clone.
pub type Str = Arc<str>;

/// A first-order ral value.
#[derive(Default)]
pub enum FOValue {
    #[default]
    Unit,
    Bool {
        value: bool,
    },
    Int {
        value: i64,
    },
    Float {
        value: Finite,
    },
    String {
        value: std::string::String,
    },
    Bytes {
        value: Vec<u8>,
    },
    List {
        items: Items,
    },
    Map {
        entries: Entries,
    },
    Variant {
        label: std::string::String,
        payload: Option<Payload>,
    },
}

/// A node's children. Dropping them is a loop, whatever their depth.
#[derive(Debug, Default)]
pub struct NodeChildren<C: Children>(C);

/// A list's elements.
pub type Items = NodeChildren<Vec<FOValue>>;
/// A map's entries, in order, a key possibly repeated.
pub type Entries = NodeChildren<Vec<(std::string::String, FOValue)>>;
/// A variant's payload.
pub type Payload = NodeChildren<Box<FOValue>>;

/// What holds the children of a node.
pub trait Children: DerefMut + Default {
    fn each(&mut self) -> impl Iterator<Item = &mut FOValue>;
}

impl Children for Vec<FOValue> {
    fn each(&mut self) -> impl Iterator<Item = &mut FOValue> {
        self.iter_mut()
    }
}

impl Children for Vec<(std::string::String, FOValue)> {
    fn each(&mut self) -> impl Iterator<Item = &mut FOValue> {
        self.iter_mut().map(|(_, value)| value)
    }
}

impl Children for Box<FOValue> {
    fn each(&mut self) -> impl Iterator<Item = &mut FOValue> {
        std::iter::once(&mut **self)
    }
}

/// Move `value`'s children into `pending`, leaving it childless.
fn shed(value: &mut FOValue, pending: &mut Vec<FOValue>) {
    match value {
        FOValue::List { items } => pending.append(&mut items.0),
        FOValue::Map { entries } => pending.extend(entries.0.drain(..).map(|(_, value)| value)),
        FOValue::Variant { payload, .. } => {
            pending.extend(payload.take().map(|payload| *payload.into_inner()));
        }
        _ => {}
    }
}

impl<C: Children> Drop for NodeChildren<C> {
    fn drop(&mut self) {
        let mut pending = Vec::new();
        for child in self.0.each() {
            shed(child, &mut pending);
        }
        while let Some(mut value) = pending.pop() {
            shed(&mut value, &mut pending);
        }
    }
}

impl<C: Children> NodeChildren<C> {
    #[must_use]
    pub fn into_inner(mut self) -> C {
        std::mem::take(&mut self.0)
    }
}

impl<C: Children> Deref for NodeChildren<C> {
    type Target = C::Target;
    fn deref(&self) -> &C::Target {
        &self.0
    }
}

impl<C: Children> DerefMut for NodeChildren<C> {
    fn deref_mut(&mut self) -> &mut C::Target {
        &mut self.0
    }
}

impl<C: Children> From<C> for NodeChildren<C> {
    fn from(children: C) -> Self {
        Self(children)
    }
}

impl From<FOValue> for Payload {
    fn from(value: FOValue) -> Self {
        Self(Box::new(value))
    }
}

impl<T, C: Children + FromIterator<T>> FromIterator<T> for NodeChildren<C> {
    fn from_iter<I: IntoIterator<Item = T>>(children: I) -> Self {
        Self(children.into_iter().collect())
    }
}

impl<C: Children + IntoIterator> IntoIterator for NodeChildren<C> {
    type Item = C::Item;
    type IntoIter = C::IntoIter;
    fn into_iter(self) -> C::IntoIter {
        self.into_inner().into_iter()
    }
}

impl FOValue {
    /// A diagnostic shape: the head, or a tag and its payload's head, without
    /// rendering strings or container contents.
    #[must_use]
    pub fn shape(&self) -> String {
        match self {
            Self::Variant {
                label,
                payload: None,
            } => format!("the bare tag `{label}`"),
            Self::Variant {
                label,
                payload: Some(payload),
            } => format!("`{label}` carrying {}", payload.head()),
            _ => self.head(),
        }
    }

    /// The head alone: a variant is not named.
    fn head(&self) -> String {
        match self {
            Self::Unit => "()".to_string(),
            Self::Bool { .. } => "a Bool".to_string(),
            Self::Int { .. } => "an Int".to_string(),
            Self::Float { .. } => "a Float".to_string(),
            Self::String { .. } => "a Str".to_string(),
            Self::Bytes { value } => format!("{} bytes", value.len()),
            Self::List { items } => format!("a list of {}", plural(items.len(), "element")),
            Self::Map { entries } => format!("a record of {}", plural(entries.len(), "field")),
            Self::Variant { .. } => "a tagged value".to_string(),
        }
    }

    /// A record's field; `None` on an absent key or a value that is no record.
    #[must_use]
    pub fn field(&self, key: &str) -> Option<&Self> {
        match self {
            Self::Map { entries } => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String { value } => Some(value),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_int(&self) -> Option<i64> {
        match self {
            Self::Int { value } => Some(*value),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool { value } => Some(*value),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Bytes { value } => Some(value),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_list(&self) -> Option<&[Self]> {
        match self {
            Self::List { items } => Some(items),
            _ => None,
        }
    }
}

/// A non-data leaf replaced by an `` `opaque `` placeholder when sent to a host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, Error)]
pub enum Opaque {
    #[error("a block")]
    Block,
    #[error("a handle")]
    Handle,
}

impl Opaque {
    /// `` `opaque [type: …] ``: what a scrubbed leaf crosses as, and what a
    /// fork holds where a handle stood.
    #[must_use]
    pub fn placeholder(self) -> FOValue {
        let kind = match self {
            Self::Block => "block",
            Self::Handle => "handle",
        };
        datum::tag(
            OPAQUE_TAG,
            Some(FOValue::Map {
                entries: vec![("type".into(), FOValue::String { value: kind.into() })].into(),
            }),
        )
    }
}

/// The first opaque leaf encountered and whether it was nested.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, Error)]
#[error(
    "expected plain data, {} {leaf}",
    if *.nested { "but the value contains" } else { "found" }
)]
pub struct NotData {
    pub leaf: Opaque,
    pub nested: bool,
}

impl NotData {
    /// What a host says beside a value that crossed with a placeholder.
    pub(crate) fn note(self) -> String {
        let said = match (self.nested, self.leaf) {
            (false, Opaque::Block) => {
                "is a block: `!{ … }` runs one, and a function runs once it has its arguments"
                    .into()
            }
            (false, Opaque::Handle) => {
                "is a handle: a name bound with `let` keeps one, and `await` gives its result"
                    .into()
            }
            (true, leaf) => format!("holds {leaf}, and only data leaves a run"),
        };
        format!("note: the run's value {said}\n")
    }
}

/// The variant label for opaque placeholders.
pub(crate) const OPAQUE_TAG: &str = "opaque";
