//! Exarch failure facts and presentation.

mod agent;
mod context;
mod credential;
mod edit;
mod engine;
mod policy;
mod provider;
mod record;
mod recording;
mod response;
mod schedule;
mod skill;

pub use agent::HelperFailure;
pub use context::{ContextFailure, InvertedTurnSpan, TurnSpan};
pub use credential::{CredentialCause, CredentialFailure, CredentialService};
pub use engine::{EngineFactoryFailure, FactoryBackend, LocationError, ReapRefusal};
pub use provider::{
    GenaiFailure, ProviderFailure, ProviderRefusal, ProviderRefusalCause, ProviderStop,
    ProviderUrlFailure, ReqwestFailure, RetryableProviderCause, ServiceCause, ServiceFailure,
    ServiceOperation, StreamTimeoutKind,
};
pub use recording::RecordingFailure;

pub(crate) use agent::{AgentFailure, describe_invalid_agent_name};
pub(crate) use context::{ContextOperation, ContextState, WithdrawalEvidence};
pub(crate) use credential::{
    CredentialStoreOperation, RefreshFailure, RefreshOutcome, RefreshResponseBody,
    RefreshResponseDetail, RefreshServiceResponse, RefreshTokenField,
};
pub(crate) use edit::{EditFailure, LiteralMiss};
pub(crate) use engine::{EngineCause, EngineFailure, EngineStep};
pub(crate) use policy::{EscapedLoad, PolicyFailure};
pub(crate) use provider::{
    ForeignJsonCategory, ForeignJsonFailure, ProviderAdapter, ProviderCancelSite, ProviderContext,
    ProviderInstant, ProviderLeaf, ProviderLimit, ProviderMessageRole, ProviderModel,
    ProviderResponseHeader, ReqwestClass, ReqwestSource, ReqwestSummary, ResolverFailure,
    ServiceContext, ValueExtFailure, ViaFailure, WebcFailure,
};
pub(crate) use record::{RecordLineFailure, RecordReadFailure};
pub(crate) use recording::RecordingStage;
pub(crate) use schedule::{
    CronCause, CronFailure, CronField, CronFieldCause, DurationCause, DurationFailure,
    ScheduleFailure,
};
pub(crate) use skill::{FrontmatterFailure, PodKind, SkillFailure, SkillField, SkillPlace};

use ral_core::fact::{Count, Found, HostCause};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DecodeRefusal {
    AgentName(String),
    Cron(CronFailure),
    Duration(DurationFailure),
    TurnSpan(InvertedTurnSpan),
    EmptyProviderRole,
    Card(CardFailure),
    Note(NoteFailure),
    Via(ViaFailure),
    SealSpelling(String),
    Timestamp { text: String, detail: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CardFailure {
    NotCard(Found),
    Empty,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NoteFailure {
    Empty,
    TooLong { bytes: Count, limit: Count },
    Multiline,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ExarchFailure {
    Policy(PolicyFailure),
    Agent(AgentFailure),
    Engine(EngineFailure),
    Recording(RecordingFailure),
    Context(ContextFailure),
    Schedule(ScheduleFailure),
    Edit(EditFailure),
    Skill(SkillFailure),
}

impl HostCause for ExarchFailure {
    const HOST: &'static str = "exarch";

    fn describe(&self) -> String {
        match self {
            Self::Policy(value) => format!("policy: {}", value.describe()),
            Self::Agent(value) => format!("agent: {}", value.describe()),
            Self::Engine(value) => format!("engine: {}", value.describe()),
            Self::Recording(value) => format!("recording: {}", value.describe()),
            Self::Context(value) => format!("context: {}", value.describe()),
            Self::Schedule(value) => format!("schedule: {}", value.describe()),
            Self::Edit(value) => format!("edit: {}", value.describe()),
            Self::Skill(value) => format!("skill: {}", value.describe()),
        }
    }

    fn advice(&self) -> Vec<String> {
        match self {
            Self::Agent(cause) => cause.advice(),
            Self::Edit(cause) => cause.advice(),
            Self::Skill(cause) => cause.advice(),
            Self::Recording(cause) => cause.advice(),
            Self::Context(cause) => cause.advice(),
            Self::Schedule(cause) => cause.advice(),
            Self::Policy(_) | Self::Engine(_) => Vec::new(),
        }
    }
}

impl HostCause for DecodeRefusal {
    const HOST: &'static str = "exarch";

    fn describe(&self) -> String {
        match self {
            Self::AgentName(name) => describe_invalid_agent_name(name),
            Self::Cron(c) => c.describe(),
            Self::Duration(c) => c.describe(),
            Self::TurnSpan(c) => c.to_string(),
            Self::EmptyProviderRole => "provider role cannot be empty".into(),
            Self::Card(c) => c.describe(),
            Self::Note(c) => c.describe(),
            Self::Via(c) => c.describe(),
            Self::SealSpelling(text) => {
                format!("invalid seal {text:?}: expected exactly 16 lowercase hexadecimal digits")
            }
            Self::Timestamp { text, detail } => format!("invalid timestamp {text:?}: {detail}"),
        }
    }
}

impl CardFailure {
    fn describe(&self) -> String {
        match self {
            Self::NotCard(found) => format!("expected a card, got {}", found.describe()),
            Self::Empty => "card cannot be empty".into(),
        }
    }
}

impl NoteFailure {
    fn describe(&self) -> String {
        match self {
            Self::Empty => "note cannot be empty".into(),
            Self::TooLong { bytes, limit } => format!("note has {bytes} bytes; limit is {limit}"),
            Self::Multiline => "note must be a single line".into(),
        }
    }
}

#[cfg(test)]
mod agent_schedule_presentation_tests {
    use super::*;
    use ral_core::Error;
    use ral_core::data::datum::Datum;
    use ral_core::fact::{IoCause, IoKind, IoLeaf, OsFailure, Reason};
    use std::fmt::Write as _;
    use std::num::NonZeroUsize;

    fn check(value: &ExarchFailure, description: &str, advice: &[&str]) {
        let reason = Reason::host(value);
        let decoded = Reason::decode(&reason.clone().encode()).unwrap();
        assert_eq!(decoded, reason);
        for reason in [reason, decoded] {
            assert_eq!(reason.describe(), description);
            assert_eq!(reason.advice(), advice);
            let error = Error::new(reason);
            assert_eq!(error.hints(), []);
            let mut expected = description.to_owned();
            for hint in advice {
                let _ = write!(expected, "\nhint: {hint}");
            }
            assert_eq!(error.plain(), expected);
        }
    }

    #[test]
    fn recording_advice_reaches_every_direct_and_nested_route_once() {
        for recording in [
            RecordingFailure::CellPoisoned(u64::MAX.into()),
            RecordingFailure::Recording {
                record: Some("log".into()),
                stage: RecordingStage::Sync,
                cause: IoCause::new(IoLeaf::Os(OsFailure {
                    kind: IoKind::PermissionDenied,
                    raw: None,
                    detail: None,
                })),
            },
        ] {
            assert_eq!(
                RecordingFailure::decode(&recording.clone().encode()),
                Ok(recording.clone())
            );
            let advice = recording.advice();
            let borrowed: Vec<_> = advice.iter().map(String::as_str).collect();
            for failure in [
                ExarchFailure::Recording(recording.clone()),
                ExarchFailure::Schedule(ScheduleFailure::Recording {
                    label: None,
                    trigger: None,
                    cause: recording.clone(),
                }),
                ExarchFailure::Agent(AgentFailure::ReplyUnavailable {
                    name: "a".into(),
                    cause: recording.clone(),
                }),
                ExarchFailure::Agent(AgentFailure::ReplyFailed {
                    name: "a".into(),
                    cause: Box::new(HelperFailure::Recording(recording.clone())),
                }),
                ExarchFailure::Agent(AgentFailure::ReplyFailed {
                    name: "a".into(),
                    cause: Box::new(HelperFailure::Provider(ProviderFailure {
                        context: Vec::new(),
                        leaf: ProviderLeaf::Unavailable(recording.clone()),
                    })),
                }),
            ] {
                check(
                    &failure,
                    &format!("exarch: {}", failure.describe()),
                    &borrowed,
                );
            }
            let queued = ExarchFailure::Agent(AgentFailure::QueuedUnsynced {
                name: "a".into(),
                cause: recording,
            });
            let mut expected = vec![
                "the message was queued and may already have been read; do not automatically resend it",
            ];
            expected.extend(borrowed);
            check(
                &queued,
                &format!("exarch: {}", queued.describe()),
                &expected,
            );
        }
    }

    #[test]
    fn missing_scratch_names_the_host_variable() {
        let failure = ExarchFailure::Engine(EngineFailure::RootMissingScratch);
        check(
            &failure,
            "exarch: engine: the root attach names no $EXARCH_SCRATCH; the host owns the scratch and names it in every root attach",
            &[],
        );
    }

    #[test]
    fn location_errors_describe_every_wire_and_retirement_cause() {
        let eof = IoCause::new(IoLeaf::Os(OsFailure {
            kind: IoKind::UnexpectedEof,
            raw: None,
            detail: None,
        }));
        for (error, expected) in [
            (
                LocationError::Dial(EngineFactoryFailure::DialUnanswered(1731)),
                "no listener in the guest accepted a connection on port 1731",
            ),
            (
                LocationError::Prologue(eof.clone()),
                "could not read the guest engine's serial prologue: unexpected eof",
            ),
            (
                LocationError::InitIo(eof.clone()),
                "guest init connection failed: unexpected eof",
            ),
            (
                LocationError::InitProtocol("the peer sent a zero-length frame".into()),
                "guest init wire protocol error: the peer sent a zero-length frame",
            ),
            (
                LocationError::NotReaped(ReapRefusal::Unknown(9)),
                "guest init has never minted engine serial 9",
            ),
            (
                LocationError::NotReaped(ReapRefusal::TimedOut),
                "guest init could not certify that the engine and its session stopped: they \
                 outlasted its patience, or the machine began to stop first",
            ),
            (
                LocationError::NotReaped(ReapRefusal::Remnants("pid 17".into())),
                "guest init could not certify that the engine left no remnants: pid 17",
            ),
            (
                LocationError::WorkersSurvived(NonZeroUsize::MIN),
                "1 worker thread remained after session shutdown",
            ),
            (
                LocationError::WorkersSurvived(NonZeroUsize::new(3).unwrap()),
                "3 worker threads remained after session shutdown",
            ),
            (
                LocationError::Wait(eof),
                "could not reap the engine process: unexpected eof",
            ),
        ] {
            assert_eq!(error.describe(), expected);
            assert_eq!(error.to_string(), expected);
            let failure = ExarchFailure::Engine(EngineFailure::Helper {
                step: EngineStep::Factory,
                cause: EngineCause::Location(error),
            });
            check(
                &failure,
                &format!("exarch: engine: could not make a helper engine: {expected}"),
                &[],
            );
        }
    }
}

#[cfg(test)]
mod parser_presentation_tests {
    use super::*;
    use ral_core::Error;
    use ral_core::data::datum::Datum;
    use ral_core::fact::{DecodeCause, DecodeFailure, ProtocolData, ProtocolFailure, Reason};
    use std::fmt::Debug;

    fn round_trip<T>(value: &T) -> T
    where
        T: Datum + Clone + Debug + PartialEq,
    {
        let decoded = T::decode(&value.clone().encode()).unwrap();
        assert_eq!(&decoded, value);
        decoded
    }

    fn channels(refusal: &DecodeRefusal, description: &str) {
        let decode = DecodeFailure::new(DecodeCause::host(refusal));
        assert_eq!(decode.describe(), description);
        assert_eq!(round_trip(&decode).describe(), description);
        let reason = Reason::Protocol(Box::new(ProtocolFailure::Decode {
            kind: ProtocolData::Request,
            operation: "exarch-schedules".into(),
            cause: decode,
        }));
        let decoded = round_trip(&reason);
        for reason in [reason, decoded] {
            assert_eq!(reason.advice(), Vec::<String>::new());
            let error = Error::new(reason);
            assert_eq!(error.hints(), []);
            assert!(error.context().is_none());
            assert_eq!(error.plain().matches(description).count(), 1);
        }
    }

    fn cron(failure: CronFailure, description: &str) {
        assert_eq!(failure.describe(), description);
        channels(&DecodeRefusal::Cron(failure), description);
    }

    fn cron_field(specification: &str, cause: &CronFieldCause, description: &str) {
        assert_eq!(cause.describe(), description);
        for (field, shown) in [
            (CronField::Minute, "minute"),
            (CronField::Hour, "hour"),
            (CronField::DayOfMonth, "day-of-month"),
            (CronField::Month, "month"),
            (CronField::DayOfWeek, "day-of-week"),
        ] {
            cron(
                CronFailure {
                    expression: "  original ' cron\n".into(),
                    cause: CronCause::Field {
                        field,
                        specification: specification.into(),
                        cause: cause.clone(),
                    },
                },
                &format!(
                    "invalid cron expression '  original \\' cron\\n': {shown} field '{}': {description}",
                    specification.escape_debug()
                ),
            );
        }
    }

    fn duration(cause: DurationCause, description: &str) {
        let failure = DurationFailure {
            text: "  original ' duration\n  ".into(),
            cause,
        };
        let description = format!("invalid duration '  original \\' duration\\n  ': {description}");
        assert_eq!(failure.describe(), description);
        channels(&DecodeRefusal::Duration(failure), &description);
    }

    #[test]
    fn cron_field_count_explains_the_five_fields_in_grammar_order() {
        for (got, shown) in [
            (0, "0"),
            (4, "4"),
            (6, "6"),
            (u64::MAX, "18446744073709551615"),
        ] {
            cron(
                CronFailure {
                    expression: "*".into(),
                    cause: CronCause::FieldCount(Count::from_u64(got)),
                },
                &format!(
                    "invalid cron expression '*': expected five fields (minute hour day-of-month month day-of-week), got {shown}"
                ),
            );
        }
    }

    #[test]
    fn cron_unknown_values_keep_empty_or_ordered_offerings_and_overflow_token() {
        for (token, offered, description) in [
            (
                "256",
                vec![],
                "unrecognised cron value '256'; use a supported numeric value for this field",
            ),
            (
                "unknown",
                vec!["mar", "jan"],
                "unrecognised cron value 'unknown'; use a numeric value or one of: mar, jan",
            ),
            (
                "o'\n",
                vec!["z\n", "a'"],
                "unrecognised cron value 'o\\'\\n'; use a numeric value or one of: z\\n, a\\'",
            ),
        ] {
            cron_field(
                token,
                &CronFieldCause::UnknownValue {
                    token: token.into(),
                    offered: offered.into_iter().map(str::to_owned).collect(),
                },
                description,
            );
        }
    }

    #[test]
    fn duration_missing_unknown_zero_and_overflow_keep_padded_original_spelling() {
        duration(
            DurationCause::MissingUnit,
            "a duration needs a unit (s/m/h/d), e.g. 30m",
        );
        for (unit, description) in [
            ("w", "unknown duration unit 'w'; use s/m/h/d"),
            ("o'\n", "unknown duration unit 'o\\'\\n'; use s/m/h/d"),
        ] {
            duration(DurationCause::UnknownUnit(unit.into()), description);
        }
        duration(DurationCause::Zero, "duration must be greater than zero");
        duration(
            DurationCause::Overflow,
            "duration is too large; use a smaller count or a shorter unit",
        );
    }

    #[test]
    fn decode_refusal_projects_every_exarch_variant() {
        for (refusal, expected) in [
            (
                DecodeRefusal::AgentName("bad!".into()),
                "invalid agent name \"bad!\": use 1–24 ASCII letters, digits, '-' or '_'",
            ),
            (
                DecodeRefusal::TurnSpan(InvertedTurnSpan {
                    from: 5u64.into(),
                    to: 2u64.into(),
                }),
                "turn span starts at 5 after its end 2",
            ),
            (
                DecodeRefusal::EmptyProviderRole,
                "provider role cannot be empty",
            ),
            (
                DecodeRefusal::Card(CardFailure::Empty),
                "card cannot be empty",
            ),
            (
                DecodeRefusal::Card(CardFailure::NotCard(Found::Unit)),
                "expected a card, got ()",
            ),
            (
                DecodeRefusal::Note(NoteFailure::TooLong {
                    bytes: 300u64.into(),
                    limit: 256u64.into(),
                }),
                "note has 300 bytes; limit is 256",
            ),
            (
                DecodeRefusal::Via(ViaFailure::DuplicateTag("openrouter".into())),
                "upstream \"openrouter\" is given twice",
            ),
            (
                DecodeRefusal::SealSpelling("xyz".into()),
                "invalid seal \"xyz\": expected exactly 16 lowercase hexadecimal digits",
            ),
            (
                DecodeRefusal::Timestamp {
                    text: "nope".into(),
                    detail: "bad format".into(),
                },
                "invalid timestamp \"nope\": bad format",
            ),
        ] {
            let decode = DecodeFailure::new(DecodeCause::host(&refusal));
            assert_eq!(refusal.describe(), expected);
            assert_eq!(decode.describe(), expected);
            assert_eq!(round_trip(&decode).describe(), expected);
        }
    }
}
