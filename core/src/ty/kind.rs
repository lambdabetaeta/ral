//! Kinds: the chain of predicates a type variable may carry.
//!
//! number ⊂ comparable ⊂ scalar ⊂ nonunit ⊂ data ⊂ any. Each head has a least kind and
//! a kind admits the heads at or below it, so the admitted sets nest and two
//! kinds meet at the smaller. Binding a kinded variable checks the head, and
//! `nonunit` and `data` impose `data` on every component (see
//! `typecheck::unify`).

use crate::label;
use std::fmt;
use strum::{IntoStaticStr, VariantArray};

/// The outermost constructor of a non-variable value type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum Head {
    Unit,
    Bool,
    Int,
    Float,
    String,
    Bytes,
    List,
    Map,
    Record,
    Variant,
    Thunk,
    Handle,
}
label!(Head);

impl Head {
    pub(crate) fn describe(self) -> &'static str {
        match self {
            Self::Unit => "()",
            Self::Bool => "a boolean",
            Self::Int => "an integer",
            Self::Float => "a float",
            Self::String => "a string",
            Self::Bytes => "bytes",
            Self::List => "a list",
            Self::Map => "a map",
            Self::Record => "a record",
            Self::Variant => "a tag",
            Self::Thunk => "a block",
            Self::Handle => "a handle",
        }
    }

    /// The least kind that admits this head.
    const fn least(self) -> Kind {
        match self {
            Self::Int | Self::Float => Kind::Number,
            Self::String => Kind::Comparable,
            Self::Bool => Kind::Scalar,
            Self::Bytes | Self::List | Self::Map | Self::Record | Self::Variant => Kind::Nonunit,
            Self::Unit => Kind::Data,
            Self::Thunk | Self::Handle => Kind::Any,
        }
    }
}

/// Ordered by inclusion of the heads admitted, least first.
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    serde::Serialize,
    serde::Deserialize,
    strum::IntoStaticStr,
)]
#[cfg_attr(test, derive(strum::VariantArray))]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub enum Kind {
    /// `+ - * /`, unary `-`.
    Number,
    /// `< > <= >=`, `lt`, `gt`, `sort-list`, `int`, `float`.
    Comparable,
    /// Each interpolation part.
    Scalar,
    /// A boundary's result. Of a type: it is not `()`. Of a value whose type
    /// no use has decided: only what `data` claims.
    Nonunit,
    /// No block or handle at any depth: `==`, `str`, the encoders, and the
    /// host builtins that serialise their argument.
    Data,
    /// What nothing constrains.
    Any,
}

impl Kind {
    pub(crate) fn admits(self, head: Head) -> bool {
        head.least() <= self
    }

    /// Whether every component must be data too: `nonunit` and `data` both
    /// admit structure and constrain it.
    pub(crate) fn is_deep(self) -> bool {
        matches!(self, Self::Nonunit | Self::Data)
    }
}

impl From<Kind> for crate::fact::Expected {
    fn from(kind: Kind) -> Self {
        Self::Kind {
            heads: Head::VARIANTS
                .iter()
                .copied()
                .filter(|&head| kind.admits(head))
                .collect(),
            deep: kind.is_deep(),
        }
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every kind admits at least two heads, so no meet pins a variable.
    #[test]
    fn every_kind_admits_at_least_two_heads() {
        for &kind in Kind::VARIANTS {
            assert!(
                Head::VARIANTS
                    .iter()
                    .filter(|&&head| kind.admits(head))
                    .count()
                    >= 2
            );
        }
    }

    #[test]
    fn the_bounded_kinds_keep_their_heads() {
        use Head::*;
        for (kind, heads) in [
            (Kind::Number, vec![Int, Float]),
            (Kind::Comparable, vec![Int, Float, String]),
            (Kind::Scalar, vec![Bool, Int, Float, String]),
            (
                Kind::Nonunit,
                vec![Bool, Int, Float, String, Bytes, List, Map, Record, Variant],
            ),
            (
                Kind::Data,
                vec![
                    Unit, Bool, Int, Float, String, Bytes, List, Map, Record, Variant,
                ],
            ),
        ] {
            let admitted: Vec<_> = Head::VARIANTS
                .iter()
                .copied()
                .filter(|&head| kind.admits(head))
                .collect();
            assert_eq!(admitted, heads, "{kind}");
        }
    }
}
