//! Exarch failure facts and presentation.

mod agent;
mod context;
mod credential;
mod edit;
mod engine;
mod give;
mod mcp;
mod picture;
mod policy;
mod record;
mod recording;
pub(crate) mod response;
mod schedule;
mod skill;

pub use agent::{Cause, Status};
pub use context::{ContextFailure, GistFault, InvertedTurnSpan, TurnSpan};
pub use credential::{CredentialCause, CredentialFailure, CredentialService};
pub use engine::{EngineFactoryFailure, FactoryBackend, LocationError, PlaceFailure, ReapRefusal};
pub use recording::RecordingFailure;
pub use response::ServiceFailure;

pub(crate) use agent::{AgentFailure, check_name, describe_invalid_agent_name, notice};
pub(crate) use context::{ContextOperation, ContextState};
pub(crate) use credential::{
    CredentialStoreOperation, RefreshFailure, RefreshOutcome, RefreshTokenField,
};
pub(crate) use edit::{EditFailure, LiteralMiss};
pub(crate) use engine::{EngineCause, EngineFailure, EngineStep};
pub(crate) use give::GiveFailure;
pub(crate) use mcp::McpFailure;
pub(crate) use picture::PictureFailure;
pub(crate) use policy::{EscapedLoad, PolicyFailure};
pub(crate) use record::{RecordLineFailure, RecordReadFailure};
pub(crate) use recording::RecordingStage;
pub(crate) use schedule::{
    CronCause, CronFailure, CronField, CronFieldCause, DurationCause, DurationFailure,
    ScheduleFailure,
};
pub(crate) use skill::{FrontmatterFailure, PodKind, SkillFailure, SkillField, SkillPlace};

use ral_core::Error;
use ral_core::fact::{ActualValue, Count, HostCause, Reason};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DecodeRefusal {
    AgentName(String),
    Address(String),
    IdleLimit(String),
    Cron(CronFailure),
    Duration(DurationFailure),
    TurnSpan(InvertedTurnSpan),
    EmptyProviderRole,
    Card(CardFailure),
    NoGists,
    LongGist { bytes: Count, limit: Count },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CardFailure {
    NotCard(ActualValue),
    Empty,
    TextForNumber(&'static str),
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
    Picture(PictureFailure),
    Give(GiveFailure),
    Mcp(McpFailure),
    /// A search's hits passed what ral holds of a text.
    TooManyMatches,
}

/// Why an act was refused, as its row says it: the failure's own words, without
/// context, hints, or the `exarch: <family>: ` the model reads before them.
/// Every exarch failure an act raises is an [`ExarchFailure`], so has a family.
pub(crate) fn reason(error: &Error) -> String {
    match &error.reason {
        Reason::Host(failure) if failure.host() == ExarchFailure::HOST => {
            let told = failure.message();
            told.split_once(": ")
                .map_or(told, |(_, words)| words)
                .to_owned()
        }
        reason => reason.to_string(),
    }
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
            Self::Picture(value) => format!("exarch-look: {}", value.describe()),
            Self::Give(value) => format!("exarch-give: {}", value.describe()),
            Self::Mcp(value) => format!("mcp: {value}"),
            Self::TooManyMatches => "search: the matches come to more than 64 MiB".into(),
        }
    }

    fn advice(&self) -> Vec<String> {
        match self {
            Self::Agent(cause) => cause.advice(),
            Self::Edit(cause) => cause.advice(),
            Self::Skill(cause) => cause.advice(),
            Self::Picture(cause) => cause.advice(),
            Self::Give(cause) => cause.advice(),
            Self::Recording(cause) => cause.advice(),
            Self::Context(cause) => cause.advice(),
            Self::Schedule(cause) => cause.advice(),
            Self::TooManyMatches => vec!["Narrow the pattern, or search a smaller folder.".into()],
            Self::Policy(_) | Self::Engine(_) | Self::Mcp(_) => Vec::new(),
        }
    }
}

impl HostCause for DecodeRefusal {
    const HOST: &'static str = "exarch";

    fn describe(&self) -> String {
        match self {
            Self::AgentName(name) => describe_invalid_agent_name(name),
            Self::Address(why) | Self::IdleLimit(why) => why.clone(),
            Self::Cron(c) => c.describe(),
            Self::Duration(c) => c.describe(),
            Self::TurnSpan(c) => c.to_string(),
            Self::NoGists => "the list of gists is empty".into(),
            Self::LongGist { bytes, limit } => {
                format!("a gist's text has {bytes} bytes; limit is {limit}")
            }
            Self::EmptyProviderRole => "provider role cannot be empty".into(),
            Self::Card(c) => c.describe(),
        }
    }

    fn advice(&self) -> Vec<String> {
        match self {
            Self::Card(CardFailure::TextForNumber(_)) => {
                vec![ral_core::syntax::BARE_WORD_IS_TEXT.into()]
            }
            _ => Vec::new(),
        }
    }
}

impl CardFailure {
    fn describe(&self) -> String {
        match self {
            Self::NotCard(found) => format!("expected a card, got {found}"),
            Self::Empty => "card cannot be empty".into(),
            Self::TextForNumber(field) => {
                format!("a card's `{field}` takes an Int, but this is text (String)")
            }
        }
    }
}

/// What another machine said, in one line and without control characters.
pub(crate) fn one_line(text: &str) -> String {
    let lines: Vec<String> = text
        .lines()
        .map(|line| line.chars().filter(|c| !c.is_control()).collect::<String>())
        .filter(|line| !line.trim().is_empty())
        .collect();
    lines.join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ral_core::data::datum::Datum;
    use ral_core::fact::{DecodeCause, DecodeFailure, IoCause, IoKind, IoLeaf, OsFailure};

    #[test]
    fn a_recording_failures_advice_reaches_every_route_to_it_once() {
        let recording = RecordingFailure::Recording {
            record: "log".into(),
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
                failed(Cause::Provider {
                    message: "unavailable".into(),
                    advice: recording.advice(),
                }),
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
    fn a_refusal_is_told_alike_on_both_sides_of_the_protocol() {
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
        ] {
            let failure = DecodeFailure::new(DecodeCause::host(&refusal));
            let decoded = DecodeFailure::decode(&failure.clone().encode()).unwrap();
            assert_eq!(decoded, failure);
            assert_eq!([refusal.describe(), decoded.to_string()], [told, told]);
        }
    }
}
