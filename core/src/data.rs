//! The first-order vocabulary: data all the way down, with no thunks or handles.
//!
//! [`FOValue`] is first-order because no arm holds anything but data; [`datum`]
//! types the protocol's payloads through it. Its containers drop in a loop,
//! and every other walk over it is [`FOValue::tokens`] or the builder that
//! inverts it, so no depth of data costs stack.

pub(crate) mod byte_encoding;
mod bytes;
pub mod datum;
mod finite;
pub mod json;
pub mod print;
mod string;
pub mod token;

pub use bytes::Bytes;
pub use finite::Finite;
pub use string::Str;
pub use token::{Token, Tokens};

use crate::text::plural;
use std::ops::{Deref, DerefMut};
use strum::{IntoStaticStr, VariantArray};

/// A first-order ral value: data all the way down.
pub enum FOValue {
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

/// A list's elements. Dropping them is a loop.
#[derive(Debug, Default)]
pub struct Items(Vec<FOValue>);

/// A map's entries, in order, a key possibly repeated. Dropping them is a loop.
#[derive(Debug, Default)]
pub struct Entries(Vec<(std::string::String, FOValue)>);

/// A variant's payload. Dropping it is a loop.
pub struct Payload(Box<FOValue>);

/// Move `value`'s children into `pending`, leaving it childless.
fn shed(value: &mut FOValue, pending: &mut Vec<FOValue>) {
    match value {
        FOValue::List { items } => pending.append(&mut items.0),
        FOValue::Map { entries } => pending.extend(entries.0.drain(..).map(|(_, value)| value)),
        FOValue::Variant { payload, .. } => pending.extend(payload.take().map(Payload::into_inner)),
        _ => {}
    }
}

/// Drop `pending`, each value only once it is childless.
fn dismantle(mut pending: Vec<FOValue>) {
    while let Some(mut value) = pending.pop() {
        shed(&mut value, &mut pending);
    }
}

impl Drop for Items {
    fn drop(&mut self) {
        let mut pending = Vec::new();
        for item in &mut self.0 {
            shed(item, &mut pending);
        }
        dismantle(pending);
    }
}

impl Drop for Entries {
    fn drop(&mut self) {
        let mut pending = Vec::new();
        for (_, value) in &mut self.0 {
            shed(value, &mut pending);
        }
        dismantle(pending);
    }
}

impl Drop for Payload {
    fn drop(&mut self) {
        let mut pending = Vec::new();
        shed(&mut self.0, &mut pending);
        dismantle(pending);
    }
}

impl Deref for Items {
    type Target = Vec<FOValue>;
    fn deref(&self) -> &Vec<FOValue> {
        &self.0
    }
}

impl DerefMut for Items {
    fn deref_mut(&mut self) -> &mut Vec<FOValue> {
        &mut self.0
    }
}

impl From<Vec<FOValue>> for Items {
    fn from(items: Vec<FOValue>) -> Self {
        Self(items)
    }
}

impl From<Items> for Vec<FOValue> {
    fn from(mut items: Items) -> Self {
        std::mem::take(&mut items.0)
    }
}

impl FromIterator<FOValue> for Items {
    fn from_iter<I: IntoIterator<Item = FOValue>>(items: I) -> Self {
        Self(items.into_iter().collect())
    }
}

impl IntoIterator for Items {
    type Item = FOValue;
    type IntoIter = std::vec::IntoIter<FOValue>;
    fn into_iter(self) -> Self::IntoIter {
        Vec::from(self).into_iter()
    }
}

impl<'a> IntoIterator for &'a Items {
    type Item = &'a FOValue;
    type IntoIter = std::slice::Iter<'a, FOValue>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

impl Deref for Entries {
    type Target = Vec<(std::string::String, FOValue)>;
    fn deref(&self) -> &Vec<(std::string::String, FOValue)> {
        &self.0
    }
}

impl DerefMut for Entries {
    fn deref_mut(&mut self) -> &mut Vec<(std::string::String, FOValue)> {
        &mut self.0
    }
}

impl From<Vec<(std::string::String, FOValue)>> for Entries {
    fn from(entries: Vec<(std::string::String, FOValue)>) -> Self {
        Self(entries)
    }
}

impl From<Entries> for Vec<(std::string::String, FOValue)> {
    fn from(mut entries: Entries) -> Self {
        std::mem::take(&mut entries.0)
    }
}

impl FromIterator<(std::string::String, FOValue)> for Entries {
    fn from_iter<I: IntoIterator<Item = (std::string::String, FOValue)>>(entries: I) -> Self {
        Self(entries.into_iter().collect())
    }
}

impl IntoIterator for Entries {
    type Item = (std::string::String, FOValue);
    type IntoIter = std::vec::IntoIter<(std::string::String, FOValue)>;
    fn into_iter(self) -> Self::IntoIter {
        Vec::from(self).into_iter()
    }
}

impl<'a> IntoIterator for &'a Entries {
    type Item = &'a (std::string::String, FOValue);
    type IntoIter = std::slice::Iter<'a, (std::string::String, FOValue)>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

impl Deref for Payload {
    type Target = FOValue;
    fn deref(&self) -> &FOValue {
        &self.0
    }
}

impl DerefMut for Payload {
    fn deref_mut(&mut self) -> &mut FOValue {
        &mut self.0
    }
}

impl From<FOValue> for Payload {
    fn from(value: FOValue) -> Self {
        Self(Box::new(value))
    }
}

impl Payload {
    #[must_use]
    pub fn into_inner(mut self) -> FOValue {
        std::mem::replace(&mut self.0, FOValue::Unit)
    }
}

impl FOValue {
    /// The value's shape, one level deep, named without quoting it.
    ///
    /// For a diagnostic that must say what arrived where something else was
    /// expected. A value that crossed a seam is foreign and unbounded, and the
    /// text goes on to be read by a model with a finite context, so quoting it
    /// would let the sender choose how much of that context to spend. Structure
    /// is what a shape error is about, so structure is all this renders.
    #[must_use]
    pub fn shape(&self) -> String {
        // The label is the host's own alphabet, not caller-supplied text of
        // arbitrary size, so naming it costs nothing and is what a wrong tag
        // needs to hear.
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

/// A leaf that is not data: what a seam scrubs to an `` `opaque `` placeholder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum Opaque {
    Block,
    Handle,
}
crate::label!(Opaque);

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

impl std::fmt::Display for Opaque {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Block => "a block",
            Self::Handle => "a handle",
        })
    }
}

/// Why a value has no [`FOValue`]: the first opaque leaf met, and whether it
/// sat inside a list, map, or variant rather than being the value itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotData {
    pub leaf: Opaque,
    pub nested: bool,
}
crate::record!(NotData {
    leaf: "leaf",
    nested: "nested"
});

/// The label a placeholder carries — a `Variant`, never a bare string, so no
/// genuine string can impersonate one.
pub(crate) const OPAQUE_TAG: &str = "opaque";
