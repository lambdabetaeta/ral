//! Agent lifecycle and durable status facts.

use super::context::ContextFailure;
use super::joined;
use super::recording::RecordingFailure;
use super::response;
use genai::chat::StopReason;
use ral_core::carrier::Disconnect;
use ral_core::data::datum::{Datum, as_datum};
use ral_core::fact::ConnectionFailure;
use ral_core::process::CancelCause;
use ral_core::protocol::Fault;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::time::Duration;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(crate) enum AgentFailure {
    #[error(
        "no spawn fuel remains at this depth. Fuel bounds how deep a chain of spawns may recurse, not how many helpers may be started at an allowed depth"
    )]
    NoFuel,
    #[error("{}", describe_invalid_agent_name(.0))]
    NameMalformed(String),
    #[error("an agent already bears the name '{}'", .0.escape_debug())]
    NameTaken(String),
    #[error("{}", no_role(name, offered))]
    UnknownProviderRole { name: String, offered: Vec<String> },
    #[error("your model cannot be opened again: {0}")]
    NoModel(String),
    #[error(
        "agent '{}' is not a descendant of yours; exarch-agents `stop may only reach a descendant of yours",
        .0.escape_debug()
    )]
    NotDescendant(String),
    #[error("agent '{}' is not one of your own helpers", .0.escape_debug())]
    NotOwned(String),
    #[error("agent '{}' is you; exarch-agents `message reaches another agent", .0.escape_debug())]
    SelfMessage(String),
    #[error("no live agent named '{}'; did it finish already?", .0.escape_debug())]
    NoLiveAgent(String),
    #[error("agent '{}' has ended; nothing was queued", .0.escape_debug())]
    Ended(String),
    #[error(
        "agent '{}' has answered '{}' and rests; only '{}' can message it now; nothing was queued",
        .name.escape_debug(),
        .parent.escape_debug(),
        .parent.escape_debug()
    )]
    Resting { name: String, parent: String },
    #[error(
        "you converse with the human; you do not return. `reply` hands a spawned or headless agent's answer to whoever started it; a conversing agent keeps talking, turn after turn"
    )]
    NoReturnRecipient,
    #[error("you have replied already")]
    AlreadyReplied,
    #[error("your parent has asked again; end this turn, and answer that")]
    AskedAgain,
    #[error("until the next message only `exarch-context` is answered")]
    AtRest,
    /// Asked by an agent that listens.
    #[error(
        "strangers write what you read, so exarch answers you only for mcp-list, mcp-call, exarch-look, exarch-context and exarch-schedules"
    )]
    Listener,
    /// Only a person speaks to one that listens to strangers.
    #[error(
        "'{}' listens to strangers, so no agent writes to it: a person may, and exarch-agents `dismiss ends it",
        .0.escape_debug()
    )]
    Listens(String),
    /// What is wrong with the grant of a `` `listen ``.
    #[error("`listen is refused: {0}")]
    ListenGrant(String),
    /// Why the person is not asked for a change of the config.
    #[error("the person was not asked: {0}")]
    Unproposed(String),
    /// The work that asked for it was over first.
    #[error("stopped before it had started ({})", .0.message())]
    NotStarted(CancelCause),
    #[error("agent '{}' has not replied yet; it is still working", .0.escape_debug())]
    ReplyPending(String),
    #[error("agent '{}' has no reply to read", .0.escape_debug())]
    ReplyAbsent(String),
    #[error("agent '{}' stopped without a reply to read", .0.escape_debug())]
    ReplyStopped(String),
    #[error("agent '{}' failed without a reply to read: {cause}", .name.escape_debug())]
    ReplyFailed { name: String, cause: Box<Cause> },
    #[error("agent '{}' has ended and its state is unavailable: {cause}", .name.escape_debug())]
    ReplyUnavailable {
        name: String,
        cause: RecordingFailure,
    },
    #[error(
        "message to {name:?} was queued, but recording failed; it may already have been read: {cause}"
    )]
    QueuedUnsynced {
        name: String,
        cause: RecordingFailure,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status<V> {
    Replied(V),
    Failed(Cause),
    Stopped,
}

impl<V> Status<V> {
    pub fn map<T>(self, f: impl FnOnce(V) -> T) -> Status<T> {
        match self {
            Self::Replied(value) => Status::Replied(f(value)),
            Self::Failed(cause) => Status::Failed(cause),
            Self::Stopped => Status::Stopped,
        }
    }

    pub fn as_ref(&self) -> Status<&V> {
        match self {
            Self::Replied(value) => Status::Replied(value),
            Self::Failed(cause) => Status::Failed(cause.clone()),
            Self::Stopped => Status::Stopped,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum Cause {
    #[error("ended without calling `reply`")]
    NoReply,
    #[error("ended")]
    Ended,
    #[error("interrupted by a restart")]
    Restarted,
    #[error("cancelled")]
    Cancelled,
    /// The sentence of the provider's stop reason.
    #[error("provider stopped: {0}")]
    ProviderStopped(String),
    /// A provider error's summary and advice.
    #[error("provider: {message}")]
    Provider {
        message: String,
        advice: Vec<String>,
    },
    #[error("engine connection failed: {0}")]
    Connection(ConnectionFailure),
    #[error("context: {0}")]
    Context(ContextFailure),
    #[error("{0}")]
    Recording(RecordingFailure),
    #[error("{}", .0.clone().into_error().plain())]
    Refused(Fault),
    #[error("panicked: {0}")]
    Panicked(String),
}
impl Serialize for Cause {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        as_datum::serialize(self, s)
    }
}
impl<'de> Deserialize<'de> for Cause {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        as_datum::deserialize(d)
    }
}

pub(crate) fn notice<V>(name: &str, status: &Status<V>, elapsed: Duration) -> String {
    let took = crate::clock::took(elapsed);
    match status {
        Status::Replied(_) => format!(
            "[agent '{name}' replied after {took}: run `` exarch-agents `read '{name}' `` to read it]"
        ),
        Status::Failed(reason) => {
            format!("[agent '{name}' failed after {took}: {}]", reason.explain())
        }
        Status::Stopped => format!("[agent '{name}' stopped after {took}: message it to continue]"),
    }
}

/// Check that a name fits in a single tab-bar token: 1–24 ASCII letters,
/// digits, hyphens or underscores.
///
/// # Errors
/// The name that violates the tab-bar contract.
pub(crate) fn check_name(name: &str) -> Result<(), String> {
    if !name.is_empty()
        && name.len() <= 24
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Ok(());
    }
    Err(name.into())
}

pub(crate) fn describe_invalid_agent_name(name: &str) -> String {
    format!("invalid agent name {name:?}: use 1–24 ASCII letters, digits, '-' or '_'")
}

fn no_role(name: &str, offered: &[String]) -> String {
    let name = name.escape_debug();
    if offered.is_empty() {
        format!("no role '{name}': no roles are configured, so every child runs on your own model")
    } else {
        let offered = offered
            .iter()
            .map(|name| format!("'{}'", name.escape_debug()));
        format!(
            "no role '{name}': the configured roles are {}",
            joined(offered, ", ")
        )
    }
}

impl AgentFailure {
    pub(super) fn advice(&self) -> Vec<String> {
        match self {
            Self::ListenGrant(_) => vec![
                "write for example: grant: `restrict [allow: [read: [], run: [], net: [`mcp $server], gpu: [], editor: [], shell: [], env: []]]".into(),
            ],
            Self::NoFuel => vec![
                "you may still stop a descendant's exchange or dismiss one of your own helpers"
                    .into(),
            ],
            Self::NameTaken(_) => vec![
                "pick another name, or wait for its owner to finish teardown; names stay reserved through teardown"
                    .into(),
            ],
            Self::UnknownProviderRole { offered, .. } if offered.is_empty() => vec![
                "pass model: `inherit".into(),
                "only the human can add a role, by launching exarch with --role NAME=MODEL".into(),
            ],
            Self::UnknownProviderRole { .. } => {
                vec!["choose a configured role, or pass model: `inherit".into()]
            }
            Self::NotOwned(_) => vec![
                "exarch-agents `read reads only your own helpers, and /clear forgets earlier ones"
                    .into(),
                "dismiss only an agent you started; its parent may dismiss it".into(),
            ],
            Self::SelfMessage(_) => vec!["to wake yourself, arm an exarch-schedules fire".into()],
            Self::Ended(_) => vec!["start a new agent".into()],
            Self::QueuedUnsynced { cause, .. } => {
                let mut advice = vec![
                    "the message was queued and may already have been read; do not automatically resend it"
                        .into(),
                ];
                advice.extend(cause.advice());
                advice
            }
            Self::ReplyUnavailable { cause, .. } => cause.advice(),
            Self::ReplyPending(_) => vec!["wait for its notice instead of polling".into()],
            Self::ReplyStopped(_) => vec!["message it to continue".into()],
            Self::ReplyFailed { cause, .. } => cause.advice(),
            Self::NameMalformed(_)
            | Self::NotDescendant(_)
            | Self::NoLiveAgent(_)
            | Self::Resting { .. }
            | Self::NoReturnRecipient
            | Self::AlreadyReplied
            | Self::AskedAgain
            | Self::AtRest
            | Self::Listener
            | Self::Listens(_)
            | Self::NotStarted(_)
            | Self::Unproposed(_)
            | Self::NoModel(_)
            | Self::ReplyAbsent(_) => Vec::new(),
        }
    }
}

impl Cause {
    pub(crate) fn disconnected(cause: &Disconnect) -> Self {
        match cause.connection_failure() {
            Ok(failure) => Self::Connection(failure.clone()),
            Err(refused) => Self::Refused(refused.clone()),
        }
    }

    pub(crate) fn stopped(reason: &StopReason) -> Self {
        let kind = match reason {
            StopReason::Completed(_) => "completed",
            StopReason::MaxTokens(_) => "max tokens",
            StopReason::ToolCall(_) => "tool call",
            StopReason::ContentFilter(_) => "content filter",
            StopReason::StopSequence(_) => "stop sequence",
            StopReason::Other(_) => "unclassified",
        };
        let raw = response::summary(reason.raw());
        Self::ProviderStopped(format!("{kind}: {raw}"))
    }

    /// The cause followed by its advice: what a surface that ends a run on it says.
    pub(crate) fn explain(&self) -> String {
        std::iter::once(self.to_string())
            .chain(self.advice())
            .collect::<Vec<_>>()
            .join("; ")
    }

    fn advice(&self) -> Vec<String> {
        match self {
            Self::Provider { advice, .. } => advice.clone(),
            Self::Context(value) => value.advice(),
            Self::Recording(value) => value.advice(),
            Self::NoReply
            | Self::Ended
            | Self::Restarted
            | Self::Cancelled
            | Self::ProviderStopped(_)
            | Self::Connection(_)
            | Self::Refused(_)
            | Self::Panicked(_) => Vec::new(),
        }
    }
}
