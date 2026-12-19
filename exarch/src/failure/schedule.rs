//! Schedule, cron, and duration failure facts.

use super::recording::RecordingFailure;
use ral_core::fact::{Count, NumberFault};
use std::fmt::Write as _;
use strum::IntoStaticStr;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ScheduleFailure {
    NoGrant(String),
    NoFutureOccurrence(String),
    DuplicateLiveLabel(String),
    Reserved(String),
    Recording {
        label: Option<String>,
        trigger: Option<String>,
        cause: RecordingFailure,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CronCause {
    FieldCount(Count),
    Field {
        field: CronField,
        specification: String,
        cause: CronFieldCause,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CronFieldCause {
    Empty,
    InvalidStep {
        text: String,
        fault: NumberFault,
    },
    ZeroStep,
    UnknownValue {
        token: String,
        offered: Vec<String>,
    },
    OutOfRange {
        token: String,
        minimum: u8,
        maximum: u8,
    },
    DescendingRange {
        range: String,
        from: u8,
        to: u8,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DurationFailure {
    pub text: String,
    pub cause: DurationCause,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DurationCause {
    MissingUnit,
    InvalidCount { text: String, fault: NumberFault },
    UnknownUnit(String),
    Zero,
    Overflow,
}

impl ScheduleFailure {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::NoGrant(verb) => format!("{verb}: scheduling is not allowed in this session"),
            Self::NoFutureOccurrence(trigger) => format!(
                "trigger '{}' has no next occurrence within the supported time/search horizon",
                trigger.escape_debug()
            ),
            Self::DuplicateLiveLabel(label) => {
                format!(
                    "label '{}' is already borne by a live schedule",
                    label.escape_debug()
                )
            }
            Self::Reserved(label) => format!(
                "'{}' is the harness's booking to resume after a provider limit",
                label.escape_debug()
            ),
            Self::Recording {
                label,
                trigger,
                cause,
            } => {
                let mut description = "could not record schedule".to_owned();
                if let Some(label) = label {
                    let _ = write!(description, " '{}'", label.escape_debug());
                }
                if let Some(trigger) = trigger {
                    let _ = write!(description, " for trigger '{}'", trigger.escape_debug());
                }
                format!("{description}: {}", cause.describe())
            }
        }
    }

    pub(super) fn advice(&self) -> Vec<String> {
        match self {
            Self::NoGrant(_) => {
                vec!["relaunch exarch with --allow-schedule to allow self-wakeups".into()]
            }
            Self::DuplicateLiveLabel(_) => {
                vec!["pick another label, or remove it first with exarch-schedules `remove".into()]
            }
            Self::Recording { cause, .. } => cause.advice(),
            Self::Reserved(_) => vec![
                "it retires itself when it fires; choose another label for your own wakeup".into(),
            ],
            Self::NoFutureOccurrence(_) => Vec::new(),
        }
    }
}

impl CronFieldCause {
    pub(super) fn describe(&self) -> String {
        match self {
            Self::Empty => "empty field".into(),
            Self::InvalidStep { text, fault } => format!(
                "invalid step '{}': {}; use an integer from 1 through 255",
                text.escape_debug(),
                fault.describe()
            ),
            Self::ZeroStep => "step must be greater than zero".into(),
            Self::UnknownValue { token, offered } if offered.is_empty() => format!(
                "unrecognised cron value '{}'; use a supported numeric value for this field",
                token.escape_debug()
            ),
            Self::UnknownValue { token, offered } => format!(
                "unrecognised cron value '{}'; use a numeric value or one of: {}",
                token.escape_debug(),
                offered
                    .iter()
                    .map(|name| name.escape_debug().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::OutOfRange {
                token,
                minimum,
                maximum,
            } => format!(
                "value '{}' is outside {minimum}..={maximum}",
                token.escape_debug()
            ),
            Self::DescendingRange { range, from, to } => format!(
                "range '{}' is descending: {from} is greater than {to}; put the lower endpoint first",
                range.escape_debug()
            ),
        }
    }
}

impl CronFailure {
    pub(super) fn describe(&self) -> String {
        let why = match &self.cause {
            CronCause::FieldCount(got) => format!(
                "expected five fields (minute hour day-of-month month day-of-week), got {got}"
            ),
            CronCause::Field {
                field,
                specification,
                cause,
            } => format!(
                "{} field '{}': {}",
                <&str>::from(*field),
                specification.escape_debug(),
                cause.describe()
            ),
        };
        format!(
            "invalid cron expression '{}': {why}",
            self.expression.escape_debug()
        )
    }
}

impl DurationFailure {
    pub(crate) fn describe(&self) -> String {
        let why = match &self.cause {
            DurationCause::MissingUnit => "a duration needs a unit (s/m/h/d), e.g. 30m".into(),
            DurationCause::InvalidCount { text, fault } => {
                let remedy = match fault {
                    NumberFault::Syntax | NumberFault::NonFinite => {
                        "use an unsigned whole-number count, e.g. 30m"
                    }
                    NumberFault::OutOfRange => "use a smaller unsigned whole-number count",
                };
                format!(
                    "invalid count '{}': {}; {remedy}",
                    text.escape_debug(),
                    fault.describe()
                )
            }
            DurationCause::UnknownUnit(unit) => {
                format!(
                    "unknown duration unit '{}'; use s/m/h/d",
                    unit.escape_debug()
                )
            }
            DurationCause::Zero => "duration must be greater than zero".into(),
            DurationCause::Overflow => {
                "duration is too large; use a smaller count or a shorter unit".into()
            }
        };
        format!("invalid duration '{}': {why}", self.text.escape_debug())
    }
}
