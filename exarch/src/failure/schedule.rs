//! Schedule, cron, and duration failure facts.

use super::escaped;
use super::recording::RecordingFailure;
use ral_core::fact::{Count, NumberFault};
use ral_core::process::CancelCause;
use std::fmt::Write as _;
use strum::IntoStaticStr;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(crate) enum ScheduleFailure {
    #[error(
        "trigger '{}' has no next occurrence within the supported time/search horizon",
        .0.escape_debug()
    )]
    NoFutureOccurrence(String),
    #[error("label '{}' is already borne by a live schedule", .0.escape_debug())]
    DuplicateLiveLabel(String),
    #[error("'{}' is the harness's booking to resume after a provider limit", .0.escape_debug())]
    Reserved(String),
    /// The work that asked for it was over first.
    #[error("stopped before it was booked ({})", .0.message())]
    NotBooked(CancelCause),
    #[error("{}: {cause}", unrecorded(label.as_deref(), trigger.as_deref()))]
    Recording {
        label: Option<String>,
        trigger: Option<String>,
        cause: RecordingFailure,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid cron expression '{}': {cause}", .expression.escape_debug())]
pub(crate) struct CronFailure {
    pub expression: String,
    pub cause: CronCause,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr)]
#[strum(serialize_all = "kebab-case")]
pub(crate) enum CronField {
    Minute,
    Hour,
    DayOfMonth,
    Month,
    DayOfWeek,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(crate) enum CronCause {
    #[error("expected five fields (minute hour day-of-month month day-of-week), got {0}")]
    FieldCount(Count),
    #[error(
        "{} field '{}': {cause}",
        <&str>::from(*.field),
        .specification.escape_debug()
    )]
    Field {
        field: CronField,
        specification: String,
        cause: CronFieldCause,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(crate) enum CronFieldCause {
    #[error("empty field")]
    Empty,
    #[error(
        "invalid step '{}': {fault}; use an integer from 1 through 255",
        .text.escape_debug()
    )]
    InvalidStep { text: String, fault: NumberFault },
    #[error("step must be greater than zero")]
    ZeroStep,
    #[error("{}", unknown_value(token, offered))]
    UnknownValue { token: String, offered: Vec<String> },
    #[error("value '{}' is outside {minimum}..={maximum}", .token.escape_debug())]
    OutOfRange {
        token: String,
        minimum: u8,
        maximum: u8,
    },
    #[error(
        "range '{}' is descending: {from} is greater than {to}; put the lower endpoint first",
        .range.escape_debug()
    )]
    DescendingRange { range: String, from: u8, to: u8 },
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid duration '{}': {cause}", .text.escape_debug())]
pub(crate) struct DurationFailure {
    pub text: String,
    pub cause: DurationCause,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(crate) enum DurationCause {
    #[error("a duration needs a unit (s/m/h/d), e.g. 30m")]
    MissingUnit,
    #[error("invalid count '{}': {fault}; {}", .text.escape_debug(), count_remedy(*fault))]
    InvalidCount { text: String, fault: NumberFault },
    #[error("unknown duration unit '{}'; use s/m/h/d", .0.escape_debug())]
    UnknownUnit(String),
    #[error("duration must be greater than zero")]
    Zero,
    #[error("duration is too large; use a smaller count or a shorter unit")]
    Overflow,
}

impl ScheduleFailure {
    pub(super) fn advice(&self) -> Vec<String> {
        match self {
            Self::DuplicateLiveLabel(_) => {
                vec!["pick another label, or remove it first with exarch-schedules `remove".into()]
            }
            Self::Recording { cause, .. } => cause.advice(),
            Self::Reserved(_) => vec![
                "it retires itself when it fires; choose another label for your own wakeup".into(),
            ],
            Self::NoFutureOccurrence(_) | Self::NotBooked(_) => Vec::new(),
        }
    }
}

fn unrecorded(label: Option<&str>, trigger: Option<&str>) -> String {
    let mut told = "could not record schedule".to_owned();
    if let Some(label) = label {
        let _ = write!(told, " '{}'", label.escape_debug());
    }
    if let Some(trigger) = trigger {
        let _ = write!(told, " for trigger '{}'", trigger.escape_debug());
    }
    told
}

fn unknown_value(token: &str, offered: &[String]) -> String {
    let token = token.escape_debug();
    if offered.is_empty() {
        format!("unrecognised cron value '{token}'; use a supported numeric value for this field")
    } else {
        format!(
            "unrecognised cron value '{token}'; use a numeric value or one of: {}",
            escaped(offered)
        )
    }
}

const fn count_remedy(fault: NumberFault) -> &'static str {
    match fault {
        NumberFault::Syntax | NumberFault::NonFinite => {
            "use an unsigned whole-number count, e.g. 30m"
        }
        NumberFault::OutOfRange => "use a smaller unsigned whole-number count",
    }
}
