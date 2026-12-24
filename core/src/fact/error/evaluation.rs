//! Portable evaluation failure facts.

use super::shared::{Count, CountRule, counted};
use crate::data::Finite;
use crate::data::datum::Datum;
use crate::syntax::ArithOp;
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, strum::Display)]
#[strum(serialize_all = "kebab-case")]
pub enum KeyOrField {
    Key,
    Field,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, Error)]
pub enum DivOrMod {
    #[error("division")]
    Div,
    #[error("modulo")]
    Mod,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum IntegerOverflow {
    #[error("negating {0} overflows the integer range")]
    Negate(i64),
    #[error("integer {} overflow for {left} and {right}", .operator.describe())]
    Binary {
        operator: ArithOp,
        left: i64,
        right: i64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum ArithmeticFailure {
    #[error("{0} by zero")]
    ZeroDivisor(DivOrMod),
    #[error("{0}")]
    IntegerOverflow(IntegerOverflow),
    #[error("floating-point {} overflow for {left} and {right}", .operator.describe())]
    FloatOverflow {
        operator: ArithOp,
        left: Finite,
        right: Finite,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum EvalFailure {
    #[error(
        "handle `{0}` was spawned by another shell and is withheld here; await it where it was spawned and pass its result instead"
    )]
    WithheldHandle(String),
    #[error("{kind} {key:?} not found")]
    MissingEntry {
        kind: KeyOrField,
        key: String,
        available: Vec<String>,
    },
    #[error("index {index} out of bounds for list of length {length}")]
    IndexBounds { index: Count, length: Count },
    #[error("map literal: key {0:?} given twice; which did you mean?")]
    DuplicateMapKey(String),
    #[error("need {}, got {got}", counted(*.expected, "value"))]
    PatternLength { expected: CountRule, got: Count },
    #[error("{0}")]
    Arithmetic(ArithmeticFailure),
}

impl EvalFailure {
    pub(crate) const NO_STATUS_REGISTER: &str = "there is no status register: a failure raises an \
        error record: catch it with `try` and read `$e[status]` and `$e[message]` from \
        the handler's argument";

    pub(super) fn advice(&self) -> Vec<String> {
        match self {
            Self::MissingEntry {
                kind, available, ..
            } => vec![if available.is_empty() {
                match kind {
                    KeyOrField::Key => "the map is empty".into(),
                    KeyOrField::Field => "the record is empty".into(),
                }
            } else {
                format!(
                    "available: {}",
                    available
                        .iter()
                        .map(|key| format!("{key:?}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }],
            Self::IndexBounds { length, .. } => vec![match length.to_u64() {
                0 => "the list is empty".into(),
                n => format!("valid indices: 0..{}", n - 1),
            }],
            Self::PatternLength { expected, got } => pattern_length_advice(*expected, *got),
            _ => Vec::new(),
        }
    }
}

fn pattern_length_advice(expected: CountRule, got: Count) -> Vec<String> {
    let got = got.to_u64();
    match expected {
        CountRule::Exactly(n) if got < n.to_u64() => {
            vec!["the list has too few elements for the named bindings; use fewer bindings or supply more elements".into()]
        }
        CountRule::Exactly(n) if got > n.to_u64() => {
            vec!["there are more elements; use [..., ...rest] to capture them".into()]
        }
        CountRule::AtLeast(n) if got < n.to_u64() => {
            vec!["the list has too few elements for the named bindings".into()]
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_withheld_handle_names_its_origin_and_recovery() {
        assert_eq!(
            EvalFailure::WithheldHandle("worker".into()).to_string(),
            "handle `worker` was spawned by another shell and is withheld here; await it where it was spawned and pass its result instead"
        );
    }

    #[test]
    fn pattern_length_advice_only_explains_unsatisfied_counts() {
        const FEW: &str = "the list has too few elements for the named bindings";
        let exactly = |n: u64| CountRule::Exactly(n.into());
        let at_least = |n: u64| CountRule::AtLeast(n.into());
        for (expected, got, description, advice) in [
            (
                exactly(2),
                1,
                "need 2 values, got 1",
                &[&*format!(
                    "{FEW}; use fewer bindings or supply more elements"
                )][..],
            ),
            (
                exactly(1),
                2,
                "need 1 value, got 2",
                &["there are more elements; use [..., ...rest] to capture them"],
            ),
            (exactly(1), 1, "need 1 value, got 1", &[]),
            (at_least(2), 1, "need at least 2 values, got 1", &[FEW]),
            (at_least(1), 1, "need at least 1 value, got 1", &[]),
        ] {
            let got = Count::from_u64(got);
            let failure = EvalFailure::PatternLength { expected, got };
            assert_eq!(failure.to_string(), description);
            assert_eq!(failure.advice(), advice, "{description}");
        }
    }
}
