//! Runtime values and the first-order vocabulary: a value's tokens, and the
//! values data's tokens build.

use super::{Value, View};
use crate::data::datum::Datum;
use crate::data::token::{Assemble, assemble};
use crate::data::{FOValue, NotData, Opaque, Token};
use crate::fact::ValueShape;
use std::convert::Infallible;

impl Value {
    /// What is not data about this value, by [`Value::shape`].
    #[must_use]
    pub fn opacity(&self) -> Option<Opaque> {
        match self.shape() {
            ValueShape::Block => Some(Opaque::Block),
            ValueShape::Handle => Some(Opaque::Handle),
            _ => None,
        }
    }

    pub fn from_datum(d: impl Datum) -> Self {
        Self::from(d.encode())
    }
}

impl FOValue {
    /// `v` as data; `leaf` answers for each opaque value met, which stands in
    /// its place. A refusal comes with the index of the token it replaced, so
    /// index 0 is `v` itself.
    pub(crate) fn walk<E>(
        v: &Value,
        mut leaf: impl FnMut(Opaque) -> Result<Self, E>,
    ) -> Result<Self, (usize, E)> {
        enum Pending<'a> {
            Value(&'a Value),
            Key(&'a str),
            Token(Token),
        }
        let mut pending = vec![Pending::Value(v)];
        let tokens = std::iter::from_fn(move || {
            let value = match pending.pop()? {
                Pending::Value(value) => value,
                Pending::Key(key) => return Some(Ok(Token::Key(key.to_owned()))),
                Pending::Token(token) => return Some(Ok(token)),
            };
            Some(Ok(match value.view() {
                View::Unit => Token::Unit,
                View::Bool(value) => Token::Bool(value),
                View::Int(value) => Token::Int(value),
                View::Float(value) => Token::Float(value),
                View::String(value) => Token::String(value.to_string()),
                View::Bytes(value) => Token::Bytes(value.to_vec()),
                View::List(items) => {
                    pending.extend(items.iter().rev().map(Pending::Value));
                    Token::List(items.len())
                }
                View::Map(entries) => {
                    for (key, value) in entries.iter().rev() {
                        pending.push(Pending::Value(value));
                        pending.push(Pending::Key(key));
                    }
                    Token::Map(entries.len())
                }
                View::Variant { label, payload } if payload.is_unit() => {
                    Token::Bare(label.to_string())
                }
                View::Variant { label, payload } => {
                    pending.push(Pending::Value(payload));
                    Token::Tag(label.to_string())
                }
                View::Thunk { .. } | View::Builtin(_) | View::Handle(_) => {
                    let opaque = value.opacity().expect("a block or handle is opaque");
                    let placeholder = match leaf(opaque) {
                        Ok(placeholder) => placeholder,
                        Err(error) => return Some(Err(error)),
                    };
                    let mut tokens = placeholder.tokens().map(Token::owned).collect::<Vec<_>>();
                    tokens.reverse();
                    let head = tokens.pop().expect("a value has a head");
                    pending.extend(tokens.into_iter().map(Pending::Token));
                    head
                }
            }))
        });
        assemble(tokens)
    }

    pub(crate) fn scrubbed(v: &Value) -> Self {
        let Ok(fo) = Self::walk(v, |kind| Ok::<_, Infallible>(kind.placeholder()));
        fo
    }
}

impl TryFrom<&Value> for FOValue {
    type Error = NotData;
    fn try_from(v: &Value) -> Result<Self, NotData> {
        Self::walk(v, Err).map_err(|(index, leaf)| NotData {
            leaf,
            nested: index > 0,
        })
    }
}

impl Assemble for Value {
    fn leaf(scalar: FOValue) -> Self {
        match scalar {
            FOValue::Unit => Self::UNIT,
            FOValue::Bool { value } => Self::bool(value),
            FOValue::Int { value } => Self::int(value),
            FOValue::Float { value } => Self::float(value),
            FOValue::String { value } => Self::string(value),
            FOValue::Bytes { value } => Self::bytes(value),
            FOValue::List { .. } | FOValue::Map { .. } | FOValue::Variant { .. } => {
                unreachable!("`assemble` hands a leaf only a scalar")
            }
        }
    }

    fn list(items: Vec<Self>) -> Self {
        Self::list(items)
    }

    fn map(entries: Vec<(String, Self)>) -> Self {
        Self::map(entries)
    }

    fn variant(label: String, payload: Option<Self>) -> Self {
        Self::variant(label, payload)
    }
}

/// Data builds evaluated values directly. A map's repeated key keeps its last value.
impl From<FOValue> for Value {
    fn from(fo: FOValue) -> Self {
        let Ok(value) = assemble(fo.tokens().map(|token| Ok::<_, Infallible>(token.owned())));
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::runtime::{Env, block_over};
    use crate::test_helper::deep::{
        DEPTH, deep_list, deep_map, deep_mixed, deep_spine, on_a_small_stack,
    };

    #[test]
    fn deep_data_converts_both_ways_in_constant_stack() {
        on_a_small_stack(|| {
            for value in [deep_list, deep_map, deep_spine].map(|build| build(DEPTH)) {
                let back = FOValue::try_from(&Value::from(value.clone())).unwrap();
                assert!(back == value, "deep data survives a runtime value");
            }
            // A map keeps the last of a repeated key.
            let mixed = FOValue::try_from(&Value::from(deep_mixed(DEPTH))).unwrap();
            assert!(matches!(
                &mixed,
                FOValue::Map { entries }
                    if matches!(&entries[..], [(key, FOValue::List { .. })] if key == "duplicate")
            ));
        });
    }

    /// A block is no data, on its own or within, and scrubs to a placeholder.
    #[test]
    fn a_deep_spine_over_a_block_scrubs_at_its_foot() {
        on_a_small_stack(|| {
            for tags in [0, DEPTH] {
                let spine = (0..tags).fold(block_over(&Env::EMPTY), |inner, _| {
                    Value::variant("t", Some(inner))
                });
                let scrubbed =
                    (0..tags).fold(Opaque::Block.placeholder(), |inner, _| FOValue::Variant {
                        label: "t".into(),
                        payload: Some(inner.into()),
                    });
                assert!(FOValue::scrubbed(&spine) == scrubbed, "{tags} tags");
                let refusal = FOValue::try_from(&spine).unwrap_err();
                assert_eq!((refusal.leaf, refusal.nested), (Opaque::Block, tags > 0));
            }
        });
    }
}
