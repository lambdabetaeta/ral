//! Portable evaluation failure facts.

use super::shared::{Count, CountRule, Found, ValueShape, counted};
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

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum Access {
    #[error("the field {0:?}")]
    Field(String),
    #[error("the key {0:?}")]
    Key(String),
    #[error("the position {0}")]
    Position(Count),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum)]
pub enum CallOrForce {
    Call,
    Force,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum)]
pub enum EqualityOrOrder {
    Equality,
    Order,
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
    #[error("% requires Int operands")]
    ModuloNeedsIntegers,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum EvalFailure {
    #[error(
        "handle `{0}` was spawned by another shell and is withheld here; await it where it was spawned and pass its result instead"
    )]
    WithheldHandle(String),
    #[error("undefined variable: ${0}")]
    MissingBinding(String),
    #[error("{kind} {key:?} not found")]
    MissingEntry {
        kind: KeyOrField,
        key: String,
        available: Vec<String>,
    },
    #[error("index {index} out of bounds for list of length {length}")]
    IndexBounds { index: Count, length: Count },
    #[error("cannot read {access} from {found}")]
    Unreadable { access: Access, found: Found },
    #[error("map literal: key {0:?} given twice; which did you mean?")]
    DuplicateMapKey(String),
    #[error("{}", misapplied(*.operation, .found))]
    Apply {
        operation: CallOrForce,
        found: Found,
    },
    #[error("cannot interpolate {0} in string")]
    Interpolate(ValueShape),
    #[error("need {}, got {got}", counted(*.expected, "value"))]
    PatternLength { expected: CountRule, got: Count },
    #[error("no case arm handles `{tag}`; handled: {}", .handled.join(", "))]
    CaseArm { tag: String, handled: Vec<String> },
    #[error("{0}")]
    Arithmetic(ArithmeticFailure),
    #[error("{operation}: cannot compare {left} with {right}")]
    Compare {
        operation: String,
        relation: EqualityOrOrder,
        left: ValueShape,
        right: ValueShape,
    },
}

fn misapplied(operation: CallOrForce, found: &Found) -> String {
    match operation {
        CallOrForce::Call => format!("cannot call {found}"),
        CallOrForce::Force => format!("cannot force {found}: ! requires a Block"),
    }
}

impl EvalFailure {
    pub(crate) const NO_STATUS_REGISTER: &str = "there is no status register: a failure raises an \
        error record: catch it with `try` and read `$e[status]` and `$e[message]` from \
        the handler's argument";

    pub(super) fn advice(&self) -> Vec<String> {
        match self {
            Self::MissingBinding(name) if name == "STATUS" => vec![Self::NO_STATUS_REGISTER.into()],
            Self::MissingBinding(_) => {
                vec!["check spelling, or ensure the variable is defined before this line".into()]
            }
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
            Self::Unreadable { access, .. } => vec![
                match access {
                    Access::Field(_) => "a field is read from a record",
                    Access::Key(_) => "a computed key reads a map",
                    Access::Position(_) => "a position is read from a list",
                }
                .into(),
            ],
            Self::Apply { operation, .. } => vec![
                match operation {
                    CallOrForce::Call => "only blocks and natives can be called",
                    CallOrForce::Force => "wrap in a block: !{ expr }",
                }
                .into(),
            ],
            Self::Interpolate(shape) => vec![
                match shape {
                    ValueShape::Unit => "`()` is nothing to print; to print the text, write '()'",
                    ValueShape::Bytes => {
                        "render with `str $b` (lossy UTF-8), or decode with `bytes-to-string $b`"
                    }
                    _ => "use str to convert, or index into the value",
                }
                .into(),
            ],
            Self::Compare { relation, .. } => vec![
                match relation {
                    EqualityOrOrder::Equality => {
                        "equality is defined on scalars, strings, bytes, lists, maps, and variants"
                    }
                    EqualityOrOrder::Order => "ordering is defined on numbers and strings",
                }
                .into(),
            ],
            Self::PatternLength { expected, got } => pattern_length_advice(*expected, *got),
            Self::Arithmetic(ArithmeticFailure::ModuloNeedsIntegers) => {
                vec!["use int to convert".into()]
            }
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
