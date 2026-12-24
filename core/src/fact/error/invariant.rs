//! Portable invariant failure facts.

use super::shared::ValueShape;
use crate::data::datum::Datum;

#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub enum InvariantFailure {
    AppliedUnforcedValue(ValueShape),
    UnappliedFunction,
    CaptureNotBytes(ValueShape),
    BoundaryWithoutSite(String),
}

impl InvariantFailure {
    pub(super) fn describe(&self) -> String {
        match self {
            Self::AppliedUnforcedValue(shape) => format!(
                "the evaluator applied {} without forcing it",
                shape.describe()
            ),
            Self::UnappliedFunction => {
                "a function computation reached a producer boundary without an argument".into()
            }
            Self::CaptureNotBytes(shape) => {
                format!(
                    "the value boundary was handed {} where a captured byte payload belongs",
                    shape.describe()
                )
            }
            Self::BoundaryWithoutSite(name) => {
                format!("builtin {name:?} crossed a boundary without a call site")
            }
        }
    }
}

impl InvariantFailure {
    pub(super) fn advice(&self) -> Vec<String> {
        match self {
            Self::AppliedUnforcedValue(_) => vec!["the type checker forces every function before it is applied, so this is a fault in ral rather than in your program: please report the source that produced it".into()],
            Self::UnappliedFunction => vec!["the type checker guarantees a producer computation at this boundary, so this is a fault in ral rather than in your program: please report the source that produced it".into()],
            Self::CaptureNotBytes(_) => vec!["only the type checker writes this step, so this is a fault in ral rather than in your program: please report the source that produced it".into()],
            Self::BoundaryWithoutSite(_) => Vec::new(),
        }
    }
}
