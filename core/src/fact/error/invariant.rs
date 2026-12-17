//! Portable invariant failure facts.

use super::shared::ValueShape;
use crate::variant;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvariantFailure {
    AppliedUnforcedValue(ValueShape),
    UnappliedFunction,
    CaptureNotBytes(ValueShape),
    BoundaryWithoutSite(String),
    MissingEngineFactory,
}
variant!(InvariantFailure {
    AppliedUnforcedValue(ValueShape): "applied-unforced-value",
    UnappliedFunction: "unapplied-function",
    CaptureNotBytes(ValueShape): "capture-not-bytes",
    BoundaryWithoutSite(String): "boundary-without-site",
    MissingEngineFactory: "missing-engine-factory",
});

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
            Self::MissingEngineFactory => "the host has no engine factory".into(),
        }
    }
}

impl InvariantFailure {
    pub(super) fn advice(&self) -> Vec<String> {
        match self {
            Self::AppliedUnforcedValue(_) => vec!["the type checker forces every function before it is applied, so this is a fault in ral rather than in your program: please report the source that produced it".into()],
            Self::UnappliedFunction => vec!["the type checker guarantees a producer computation at this boundary, so this is a fault in ral rather than in your program: please report the source that produced it".into()],
            Self::CaptureNotBytes(_) => vec!["only the type checker writes this step, so this is a fault in ral rather than in your program: please report the source that produced it".into()],
            Self::BoundaryWithoutSite(_) | Self::MissingEngineFactory => Vec::new(),
        }
    }
}
