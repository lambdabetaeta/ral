//! Agent lifecycle and helper failure facts.

use super::context::ContextFailure;
use super::provider::{ProviderFailure, ProviderStop};
use super::recording::RecordingFailure;
use ral_core::fact::ConnectionFailure;
use ral_core::variant;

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
    ReplyPending(String),
    ReplyAbsent(String),
    ReplyStopped(String),
    ReplyFailed {
        name: String,
        cause: Box<HelperFailure>,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelperFailure {
    NoReply,
    EndedBeforeReporting,
    Cancelled,
    ProviderStopped(ProviderStop),
    Provider(ProviderFailure),
    Connection(ConnectionFailure),
    Context(ContextFailure),
    Recording(RecordingFailure),
    Panicked,
}
variant!(HelperFailure {
    NoReply: "no-reply",
    EndedBeforeReporting: "ended-before-reporting",
    Cancelled: "cancelled",
    ProviderStopped(ProviderStop): "provider-stopped",
    Provider(ProviderFailure): "provider",
    Connection(ConnectionFailure): "connection",
    Context(ContextFailure): "context",
    Recording(RecordingFailure): "recording",
    Panicked: "panicked",
});

pub(crate) fn describe_invalid_agent_name(name: &str) -> String {
    format!("invalid agent name {name:?}: use 1–24 ASCII letters, digits, '-' or '_'")
}

impl AgentFailure {
    pub(super) fn describe(&self) -> String {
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
            | Self::ReplyAbsent(_) => Vec::new(),
        }
    }
}

impl HelperFailure {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::NoReply => "ended without calling `reply`".to_owned(),
            Self::EndedBeforeReporting => "ended before reporting".to_owned(),
            Self::Cancelled => "cancelled".to_owned(),
            Self::ProviderStopped(value) => format!("provider stopped: {}", value.describe()),
            Self::Provider(value) => format!("provider: {}", value.describe()),
            Self::Connection(value) => format!("engine connection failed: {}", value.describe()),
            Self::Context(value) => format!("context: {}", value.describe()),
            Self::Recording(value) => value.describe(),
            Self::Panicked => "panicked".to_owned(),
        }
    }

    fn advice(&self) -> Vec<String> {
        match self {
            Self::Provider(value) => value.advice(),
            Self::Context(value) => value.advice(),
            Self::Recording(value) => value.advice(),
            Self::NoReply
            | Self::EndedBeforeReporting
            | Self::Cancelled
            | Self::ProviderStopped(_)
            | Self::Connection(_)
            | Self::Panicked => Vec::new(),
        }
    }
}
