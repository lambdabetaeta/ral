//! Agent lifecycle and durable status facts.

use super::context::ContextFailure;
use super::recording::RecordingFailure;
use super::response;
use genai::chat::StopReason;
use ral_core::carrier::Disconnect;
use ral_core::data::datum::{Datum, as_datum};
use ral_core::fact::ConnectionFailure;
use ral_core::process::CancelCause;
use ral_core::protocol::Fault;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{fmt, time::Duration};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AgentFailure {
    NoFuel,
    NameMalformed(String),
    NameTaken(String),
    UnknownProviderRole {
        name: String,
        offered: Vec<String>,
    },
    NotDescendant(String),
    NotOwned(String),
    SelfMessage(String),
    NoLiveAgent(String),
    Ended(String),
    Resting {
        name: String,
        parent: String,
    },
    NoReturnRecipient,
    AtRest,
    /// Asked by an agent that events woke.
    Woken,
    /// What is wrong with the grant of a `` `listen ``.
    Booking(String),
    /// Why the person is not asked for a change of the config.
    Unproposed(String),
    /// The work that asked for it was over first.
    NotStarted(CancelCause),
    ReplyPending(String),
    ReplyAbsent(String),
    ReplyStopped(String),
    ReplyFailed {
        name: String,
        cause: Box<Cause>,
    },
    ReplyUnavailable {
        name: String,
        cause: RecordingFailure,
    },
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

#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub enum Cause {
    NoReply,
    Ended,
    Restarted,
    Cancelled,
    /// The sentence of the provider's stop reason.
    ProviderStopped(String),
    /// A provider error's summary and advice.
    Provider {
        message: String,
        advice: Vec<String>,
    },
    Connection(ConnectionFailure),
    Context(ContextFailure),
    Recording(RecordingFailure),
    Refused(Fault),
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
    let took = crate::card::elapsed_phrase(elapsed);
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

impl fmt::Display for Cause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.describe())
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

impl AgentFailure {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::NoFuel => "no spawn fuel remains at this depth. Fuel bounds how deep a chain of spawns may recurse, not how many helpers may be started at an allowed depth".into(),
            Self::NameMalformed(name) => describe_invalid_agent_name(name),
            Self::NameTaken(name) => {
                format!("an agent already bears the name '{}'", name.escape_debug())
            }
            Self::UnknownProviderRole { name, offered } => {
                if offered.is_empty() {
                    format!(
                        "no role '{}': no roles are configured, so every child runs on your own model",
                        name.escape_debug()
                    )
                } else {
                    format!(
                        "no role '{}': the configured roles are {}",
                        name.escape_debug(),
                        offered
                            .iter()
                            .map(|name| format!("'{}'", name.escape_debug()))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                }
            }
            Self::NotDescendant(name) => format!(
                "agent '{}' is not a descendant of yours; exarch-agents `stop may only reach a descendant of yours",
                name.escape_debug()
            ),
            Self::NotOwned(name) => {
                format!("agent '{}' is not one of your own helpers", name.escape_debug())
            }
            Self::SelfMessage(name) => format!(
                "agent '{}' is you; exarch-agents `message reaches another agent",
                name.escape_debug()
            ),
            Self::NoLiveAgent(name) => format!(
                "no live agent named '{}'; did it finish already?",
                name.escape_debug()
            ),
            Self::Ended(name) => {
                format!("agent '{}' has ended; nothing was queued", name.escape_debug())
            }
            Self::Resting { name, parent } => format!(
                "agent '{}' has answered '{}' and rests; only '{}' can message it now; nothing was queued",
                name.escape_debug(),
                parent.escape_debug(),
                parent.escape_debug()
            ),
            Self::NoReturnRecipient => "you converse with the human; you do not return. `reply` hands a spawned or headless agent's answer to whoever started it; a conversing agent keeps talking, turn after turn".into(),
            Self::Booking(fault) => format!("`listen is refused: {fault}"),
            Self::Unproposed(why) => format!("the person was not asked: {why}"),
            Self::AtRest => "until the next message only `exarch-context` is answered".into(),
            Self::Woken => "events woke you, so exarch answers you only for mcp-list, mcp-call, exarch-look, exarch-context and exarch-agents `reply: keep what you found in your reply".into(),
            Self::NotStarted(cause) => {
                format!("stopped before it had started ({})", cause.message())
            }
            Self::ReplyPending(name) => format!(
                "agent '{}' has not replied yet; it is still working",
                name.escape_debug()
            ),
            Self::ReplyAbsent(name) => {
                format!("agent '{}' has no reply to read", name.escape_debug())
            }
            Self::ReplyStopped(name) => format!(
                "agent '{}' stopped without a reply to read",
                name.escape_debug()
            ),
            Self::ReplyFailed { name, cause } => format!(
                "agent '{}' failed without a reply to read: {}",
                name.escape_debug(),
                cause.describe()
            ),
            Self::ReplyUnavailable { name, cause } => format!(
                "agent '{}' has ended and its state is unavailable: {}",
                name.escape_debug(),
                cause.describe()
            ),
            Self::QueuedUnsynced { name, cause } => format!(
                "message to {name:?} was queued, but recording failed; it may already have been read: {}",
                cause.describe()
            ),
        }
    }

    pub(super) fn advice(&self) -> Vec<String> {
        match self {
            Self::Booking(_) => vec![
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
            | Self::AtRest
            | Self::Woken
            | Self::NotStarted(_)
            | Self::Unproposed(_)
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

    pub(crate) fn describe(&self) -> String {
        match self {
            Self::NoReply => "ended without calling `reply`".to_owned(),
            Self::Ended => "ended".to_owned(),
            Self::Restarted => "interrupted by a restart".to_owned(),
            Self::Cancelled => "cancelled".to_owned(),
            Self::ProviderStopped(value) => format!("provider stopped: {value}"),
            Self::Provider { message, .. } => format!("provider: {message}"),
            Self::Connection(value) => format!("engine connection failed: {value}"),
            Self::Context(value) => format!("context: {}", value.describe()),
            Self::Recording(value) => value.describe(),
            Self::Refused(fault) => fault.clone().into_error().plain(),
            Self::Panicked(text) => format!("panicked: {text}"),
        }
    }

    /// The cause followed by its advice: what a surface that ends a run on it says.
    pub(crate) fn explain(&self) -> String {
        std::iter::once(self.describe())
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
