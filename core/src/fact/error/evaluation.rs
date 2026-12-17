//! Portable evaluation failure facts.

use super::shared::{Count, CountRule, Found, ValueShape};
use crate::data::Finite;
use crate::text::plural;
use crate::{label, variant};
use strum::{IntoStaticStr, VariantArray};

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum KeyOrField {
    Key,
    Field,
}
label!(KeyOrField);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Access {
    Field(String),
    Key(String),
    Position(Count),
}
variant!(Access {
    Field(String): "field",
    Key(String): "key",
    Position(Count): "position",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum CallOrForce {
    Call,
    Force,
}
label!(CallOrForce);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum EqualityOrOrder {
    Equality,
    Order,
}
label!(EqualityOrOrder);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum DivOrMod {
    Div,
    Mod,
}
label!(DivOrMod);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum BinaryArithmeticOp {
    Add,
    Subtract,
    Multiply,
    Divide,
    Modulo,
}
label!(BinaryArithmeticOp);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntegerOverflow {
    Negate(i64),
    Binary {
        operator: BinaryArithmeticOp,
        left: i64,
        right: i64,
    },
}
variant!(IntegerOverflow {
    Negate(i64): "negate",
    Binary { operator: "operator", left: "left", right: "right" }: "binary",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FloatOverflow {
    Negate(Finite),
    Binary {
        operator: BinaryArithmeticOp,
        left: Finite,
        right: Finite,
    },
}
variant!(FloatOverflow {
    Negate(Finite): "negate",
    Binary { operator: "operator", left: "left", right: "right" }: "binary",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArithmeticFailure {
    ZeroDivisor(DivOrMod),
    IntegerOverflow(IntegerOverflow),
    FloatOverflow(FloatOverflow),
    ModuloNeedsIntegers,
    RoundUnrepresentable { value: Finite, places: i64 },
}
variant!(ArithmeticFailure {
    ZeroDivisor(DivOrMod): "zero-divisor",
    IntegerOverflow(IntegerOverflow): "integer-overflow",
    FloatOverflow(FloatOverflow): "float-overflow",
    ModuloNeedsIntegers: "modulo-needs-integers",
    RoundUnrepresentable { value: "value", places: "places" }: "round-unrepresentable",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvalFailure {
    WithheldHandle(String),
    MissingBinding(String),
    MissingEntry {
        kind: KeyOrField,
        key: String,
        available: Vec<String>,
    },
    IndexBounds {
        index: Count,
        length: Count,
    },
    Unreadable {
        access: Access,
        found: Found,
    },
    DuplicateMapKey(String),
    Apply {
        operation: CallOrForce,
        found: Found,
    },
    Interpolate(ValueShape),
    PatternLength {
        expected: CountRule,
        got: Count,
    },
    CaseArm {
        tag: String,
        handled: Vec<String>,
    },
    Arithmetic(ArithmeticFailure),
    Compare {
        operation: String,
        relation: EqualityOrOrder,
        left: ValueShape,
        right: ValueShape,
    },
}
variant!(EvalFailure {
    WithheldHandle(String): "withheld-handle",
    MissingBinding(String): "missing-binding",
    MissingEntry { kind: "kind", key: "key", available: "available" }: "missing-entry",
    IndexBounds { index: "index", length: "length" }: "index-bounds",
    Unreadable { access: "access", found: "found" }: "unreadable",
    DuplicateMapKey(String): "duplicate-map-key",
    Apply { operation: "operation", found: "found" }: "apply",
    Interpolate(ValueShape): "interpolate",
    PatternLength { expected: "expected", got: "got" }: "pattern-length",
    CaseArm { tag: "tag", handled: "handled" }: "case-arm",
    Arithmetic(ArithmeticFailure): "arithmetic",
    Compare {
        operation: "operation",
        relation: "relation",
        left: "left",
        right: "right",
    }: "compare",
});

impl KeyOrField {
    fn describe(self) -> String {
        <&str>::from(self).replace('-', " ")
    }
}

impl Access {
    fn describe(&self) -> String {
        match self {
            Self::Field(value) => format!("the field {value:?}"),
            Self::Key(value) => format!("the key {value:?}"),
            Self::Position(value) => format!("the position {value}"),
        }
    }
}

impl BinaryArithmeticOp {
    fn describe(self) -> String {
        <&str>::from(self).replace('-', " ")
    }
}

impl IntegerOverflow {
    fn describe(&self) -> String {
        match self {
            Self::Negate(value) => format!("negating {value} overflows the integer range"),
            Self::Binary {
                operator,
                left,
                right,
            } => format!(
                "integer {} overflow for {left} and {right}",
                operator.describe()
            ),
        }
    }
}

impl FloatOverflow {
    fn describe(&self) -> String {
        match self {
            Self::Negate(value) => format!("negating {value} overflows the Float range"),
            Self::Binary {
                operator,
                left,
                right,
            } => format!(
                "floating-point {} overflow for {left} and {right}",
                operator.describe()
            ),
        }
    }
}

impl ArithmeticFailure {
    fn describe(&self) -> String {
        match self {
            Self::ZeroDivisor(DivOrMod::Div) => "division by zero".into(),
            Self::ZeroDivisor(DivOrMod::Mod) => "modulo by zero".into(),
            Self::IntegerOverflow(cause) => cause.describe(),
            Self::FloatOverflow(cause) => cause.describe(),
            Self::ModuloNeedsIntegers => "% requires Int operands".into(),
            Self::RoundUnrepresentable { value, places } => format!(
                "rounding {value} to {places} places overflows while scaling; use fewer places"
            ),
        }
    }
}

impl EvalFailure {
    pub(crate) const NO_STATUS_REGISTER: &str = "there is no status register: a failure raises an \
        error record: catch it with `try` and read `$e[status]` and `$e[message]` from \
        the handler's argument";

    pub(super) fn describe(&self) -> String {
        match self {
            Self::WithheldHandle(title) => format!(
                "handle `{title}` was spawned by another shell and is withheld here; await it where it was spawned and pass its result instead"
            ),
            Self::MissingBinding(name) => format!("undefined variable: ${name}"),
            Self::MissingEntry { kind, key, .. } => {
                format!("{} {key:?} not found", kind.describe())
            }
            Self::IndexBounds { index, length } => {
                format!("index {index} out of bounds for list of length {length}")
            }
            Self::Unreadable { access, found } => {
                format!(
                    "cannot read {} from {}",
                    access.describe(),
                    found.describe()
                )
            }
            Self::DuplicateMapKey(key) => {
                format!("map literal: key {key:?} given twice; which did you mean?")
            }
            Self::Apply { operation, found } => match operation {
                CallOrForce::Call => format!("cannot call {}", found.describe()),
                CallOrForce::Force => {
                    format!("cannot force {}: ! requires a Block", found.describe())
                }
            },
            Self::Interpolate(shape) => {
                format!("cannot interpolate {} in string", shape.describe())
            }
            Self::PatternLength { expected, got } => match expected {
                CountRule::Exactly(n) => {
                    format!("need {}, got {got}", plural(n.to_u64(), "value"))
                }
                CountRule::AtLeast(n) => {
                    format!("need at least {}, got {got}", plural(n.to_u64(), "value"))
                }
            },
            Self::CaseArm { tag, handled } => {
                format!(
                    "no case arm handles `{tag}`; handled: {}",
                    handled.join(", ")
                )
            }
            Self::Arithmetic(cause) => cause.describe(),
            Self::Compare {
                operation,
                left,
                right,
                ..
            } => format!(
                "{operation}: cannot compare {} with {}",
                left.describe(),
                right.describe()
            ),
        }
    }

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
    use crate::data::datum::Datum;

    fn projection(failure: &EvalFailure, description: &str, advice: &[&str]) {
        assert_eq!(failure.describe(), description);
        assert_eq!(failure.advice(), advice);
        let decoded = EvalFailure::decode(&failure.clone().encode()).unwrap();
        assert_eq!(&decoded, failure);
        assert_eq!(decoded.describe(), description);
        assert_eq!(decoded.advice(), advice);
    }

    #[test]
    fn withheld_handle_names_its_origin_and_recovery() {
        projection(
            &EvalFailure::WithheldHandle("worker".into()),
            "handle `worker` was spawned by another shell and is withheld here; await it where it was spawned and pass its result instead",
            &[],
        );
    }

    #[test]
    fn pattern_length_advice_only_explains_unsatisfied_counts() {
        for (expected, got, description, advice) in [
            (
                CountRule::Exactly(Count::from_u64(2)),
                1,
                "need 2 values, got 1",
                vec![
                    "the list has too few elements for the named bindings; use fewer bindings or supply more elements",
                ],
            ),
            (
                CountRule::Exactly(Count::from_u64(1)),
                2,
                "need 1 value, got 2",
                vec!["there are more elements; use [..., ...rest] to capture them"],
            ),
            (
                CountRule::Exactly(Count::from_u64(1)),
                1,
                "need 1 value, got 1",
                vec![],
            ),
            (
                CountRule::AtLeast(Count::from_u64(2)),
                1,
                "need at least 2 values, got 1",
                vec!["the list has too few elements for the named bindings"],
            ),
            (
                CountRule::AtLeast(Count::from_u64(1)),
                1,
                "need at least 1 value, got 1",
                vec![],
            ),
            (
                CountRule::AtLeast(Count::from_u64(0)),
                1,
                "need at least 0 values, got 1",
                vec![],
            ),
        ] {
            projection(
                &EvalFailure::PatternLength {
                    expected,
                    got: Count::from_u64(got),
                },
                description,
                &advice,
            );
        }
    }
}
