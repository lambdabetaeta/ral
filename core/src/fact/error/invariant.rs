//! Portable invariant failure facts.

use super::shared::{ActualValue, Expected, ValueShape};
use crate::data::datum::Datum;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum InvariantFailure {
    #[error("the evaluator applied {0} without forcing it")]
    AppliedUnforcedValue(ValueShape),
    #[error("a function computation reached a producer boundary without an argument")]
    UnappliedFunction,
    #[error("the evaluator met `${0}`, which nothing binds")]
    Unbound(String),
    #[error("{operation} was given {found} where the type checker promised {expected}")]
    IllTyped {
        operation: String,
        expected: Expected,
        found: ActualValue,
    },
    #[error("the value boundary was handed {0} where a captured byte payload belongs")]
    CaptureNotBytes(ValueShape),
    #[error("builtin {0:?} crossed a boundary without a call site")]
    BoundaryWithoutSite(String),
}

impl InvariantFailure {
    pub(super) fn advice(&self) -> Vec<String> {
        match self {
            Self::AppliedUnforcedValue(_) => vec!["the type checker forces every function before it is applied, so this is a fault in ral rather than in your program: please report the source that produced it".into()],
            Self::UnappliedFunction => vec!["the type checker guarantees a producer computation at this boundary, so this is a fault in ral rather than in your program: please report the source that produced it".into()],
            Self::Unbound(_) | Self::IllTyped { .. } => vec!["the type checker refuses a program that does this, so this is a fault in ral rather than in your program: please report the source that produced it".into()],
            Self::CaptureNotBytes(_) => vec!["only the type checker writes this step, so this is a fault in ral rather than in your program: please report the source that produced it".into()],
            Self::BoundaryWithoutSite(_) => Vec::new(),
        }
    }
}
