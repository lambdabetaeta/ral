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

pub use agent::{Cause, Status};
pub use context::{ContextFailure, InvertedTurnSpan, TurnSpan};
pub use credential::{CredentialCause, CredentialFailure, CredentialService};
pub use engine::{EngineFactoryFailure, FactoryBackend, LocationError, ReapRefusal};
pub use provider::{
    GenaiFailure, ProviderFailure, ProviderRefusal, ProviderRefusalCause, ProviderStop,
    ProviderUrlFailure, ReqwestFailure, RetryableProviderCause, ServiceCause, ServiceFailure,
    ServiceOperation, StreamTimeoutKind,
};
pub use recording::RecordingFailure;

pub(crate) use agent::{AgentFailure, describe_invalid_agent_name, notice};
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
mod tests {
    use super::*;
    use ral_core::Error;
    use ral_core::data::datum::Datum;
    use ral_core::fact::{DecodeCause, DecodeFailure, IoCause, IoKind, IoLeaf, OsFailure, Reason};

    #[test]
    fn a_recording_failures_advice_reaches_every_route_to_it_once() {
        let recording = RecordingFailure::Recording {
            record: Some("log".into()),
            stage: RecordingStage::Sync,
            cause: IoCause::new(IoLeaf::Os(OsFailure {
                kind: IoKind::PermissionDenied,
                raw: None,
                detail: None,
            })),
        };
        let advice = recording.advice();
        assert_ne!(advice, [""; 0]);
        let failed = |cause| {
            ExarchFailure::Agent(AgentFailure::ReplyFailed {
                name: "a".into(),
                cause: Box::new(cause),
            })
        };
        let resend = "the message was queued and may already have been read; \
                      do not automatically resend it";
        for (failure, before) in [
            (ExarchFailure::Recording(recording.clone()), None),
            (
                ExarchFailure::Schedule(ScheduleFailure::Recording {
                    label: None,
                    trigger: None,
                    cause: recording.clone(),
                }),
                None,
            ),
            (
                ExarchFailure::Agent(AgentFailure::ReplyUnavailable {
                    name: "a".into(),
                    cause: recording.clone(),
                }),
                None,
            ),
            (failed(Cause::Recording(recording.clone())), None),
            (
                failed(Cause::Provider(ProviderFailure {
                    context: Vec::new(),
                    leaf: ProviderLeaf::Unavailable(recording.clone()),
                })),
                None,
            ),
            (
                ExarchFailure::Agent(AgentFailure::QueuedUnsynced {
                    name: "a".into(),
                    cause: recording,
                }),
                Some(resend.to_owned()),
            ),
        ] {
            let expected: Vec<_> = before.into_iter().chain(advice.clone()).collect();
            let reason = Reason::host(&failure);
            assert_eq!(
                Reason::decode(&reason.clone().encode()).as_ref(),
                Ok(&reason)
            );
            assert_eq!(reason.advice(), expected);
            let plain = Error::new(reason).plain();
            assert_eq!(plain.matches("\nhint: ").count(), expected.len(), "{plain}");
        }
    }

    /// Every refusal quotes what was written, escaped, in its own words.
    #[test]
    fn a_refusal_is_told_alike_on_both_sides_of_the_wire() {
        let cron = |cause| {
            let expression = "a ' cron\n".into();
            DecodeRefusal::Cron(CronFailure { expression, cause })
        };
        let unknown = |field, offered: &[&str]| {
            cron(CronCause::Field {
                field,
                specification: "o'".into(),
                cause: CronFieldCause::UnknownValue {
                    token: "o'".into(),
                    offered: offered.iter().map(|offer| (*offer).to_owned()).collect(),
                },
            })
        };
        let duration = |cause| {
            let text = " 3' ".into();
            DecodeRefusal::Duration(DurationFailure { text, cause })
        };
        for (refusal, told) in [
            (
                cron(CronCause::FieldCount(Count::from_u64(4))),
                "invalid cron expression 'a \\' cron\\n': expected five fields (minute hour day-of-month month day-of-week), got 4",
            ),
            (
                unknown(CronField::Month, &["mar", "jan"]),
                "invalid cron expression 'a \\' cron\\n': month field 'o\\'': unrecognised cron value 'o\\''; use a numeric value or one of: mar, jan",
            ),
            (
                unknown(CronField::Minute, &[]),
                "invalid cron expression 'a \\' cron\\n': minute field 'o\\'': unrecognised cron value 'o\\''; use a supported numeric value for this field",
            ),
            (
                duration(DurationCause::MissingUnit),
                "invalid duration ' 3\\' ': a duration needs a unit (s/m/h/d), e.g. 30m",
            ),
            (
                duration(DurationCause::UnknownUnit("o'\n".into())),
                "invalid duration ' 3\\' ': unknown duration unit 'o\\'\\n'; use s/m/h/d",
            ),
            (
                DecodeRefusal::AgentName("bad!".into()),
                "invalid agent name \"bad!\": use 1–24 ASCII letters, digits, '-' or '_'",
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
        ] {
            let failure = DecodeFailure::new(DecodeCause::host(&refusal));
            let decoded = DecodeFailure::decode(&failure.clone().encode()).unwrap();
            assert_eq!(decoded, failure);
            assert_eq!([refusal.describe(), decoded.describe()], [told, told]);
        }
    }
}
