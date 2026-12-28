//! Commands, outcomes and model notices.

use crate::mcp::Polled;
use crate::record::{Cause, Memory, Sender, Verb};
use genai::chat::StopReason;
use ral_core::shell::runtime::DoneEvent;
use serde::{Deserialize, Serialize};
use std::{fmt, time::Duration};

/// What a look for a booking brought: events, or why there is none again.
pub(crate) struct Heard {
    pub(crate) booking: u64,
    /// How often that had fired when the look began.
    pub(crate) fires: u64,
    pub(crate) found: Result<Polled, Refusal>,
}

impl Heard {
    /// The waking that it is for: a later one is greater.
    pub(crate) fn waking(&self) -> (u64, u64) {
        (self.booking, self.fires)
    }
}

pub(crate) struct Refusal {
    /// A stranger's words, for the person alone.
    pub(crate) why: String,
    pub(crate) told: &'static str,
}

/// Monotonic and never reused, including across `/clear`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ScheduleId(u64);
impl ScheduleId {
    pub(crate) const fn new(id: u64) -> Self {
        Self(id)
    }
    #[must_use]
    pub fn get(self) -> u64 {
        self.0
    }
}
impl fmt::Display for ScheduleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextRead {
    Open {
        memory: Memory,
        name: Option<String>,
    },
    Context,
    Resources,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextRewrite {
    Clear,
    Rewind(u64),
    Close,
}
impl fmt::Display for ContextRead {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Open { memory, name } => {
                f.write_str(match memory {
                    Memory::Amnemon => "/new",
                    Memory::Mnemon => "/branch",
                })?;
                name.iter().try_for_each(|name| write!(f, " {name}"))
            }
            Self::Context => f.write_str("/context"),
            Self::Resources => f.write_str("/resources"),
        }
    }
}
impl fmt::Display for ContextRewrite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Clear => f.write_str("/clear"),
            Self::Rewind(turn) => write!(f, "/rewind {turn}"),
            Self::Close => f.write_str("/close"),
        }
    }
}
#[derive(Clone, Debug)]
pub enum AgentOutcome {
    Replied,
    Stopped(StopReason),
    Cancelled,
    Failed(Cause),
}
impl AgentOutcome {
    /// Why a child still working ends with this outcome.
    pub(crate) fn reason(self) -> Cause {
        match self {
            Self::Replied => Cause::Ended,
            Self::Cancelled => Cause::Cancelled,
            Self::Stopped(reason) => Cause::stopped(&reason),
            Self::Failed(reason) => reason,
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Source {
    User,
    Schedule,
    Agent,
    Message,
    ContextRead,
    ContextRewrite,
    Surface,
    Model,
}
impl Source {
    pub(crate) const ALL: [Self; 8] = [
        Self::User,
        Self::Schedule,
        Self::Agent,
        Self::Message,
        Self::ContextRead,
        Self::ContextRewrite,
        Self::Surface,
        Self::Model,
    ];
    /// The source a pending post counts under.
    pub(crate) fn of(sender: &Sender) -> Self {
        match sender {
            Sender::Human | Sender::Seed(_) => Self::User,
            Sender::Agent { .. } => Self::Message,
            Sender::Report { .. } => Self::Agent,
            Sender::Wakeup { .. } => Self::Schedule,
            Sender::Surface => Self::Surface,
            Sender::Command(Verb::Model) => Self::Model,
            Sender::Command(
                Verb::New { .. } | Verb::Branch { .. } | Verb::Context | Verb::Resources,
            ) => Self::ContextRead,
            Sender::Command(Verb::Clear | Verb::Rewind(_) | Verb::Close | Verb::Folder(_)) => {
                Self::ContextRewrite
            }
        }
    }
    pub(crate) fn coalesces(self) -> bool {
        matches!(self, Self::User | Self::Schedule)
    }
}
impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::User => "user",
            Self::Schedule => "schedule",
            Self::Agent => "agent",
            Self::Message => "message",
            Self::ContextRead => "read",
            Self::ContextRewrite => "rewrite",
            Self::Surface => "surface",
            Self::Model => "model",
        })
    }
}
pub(crate) fn surface_notice(done: Option<&DoneEvent>) -> String {
    done.map_or_else(
        || "errand finished.".to_string(),
        |done| {
            let (how, detail) = done.outcome.parts();
            let detail = detail.map_or_default(|detail| format!(": {detail}"));
            format!(
                "errand #{} ({}) finished after {} ({how}){detail}. If you kept its handle and \
                 the result is still unclaimed, `await $h` replays its output and returns its \
                 result. `workers` shows current status; an ID cannot recover a handle.",
                done.id.0,
                done.title,
                crate::card::elapsed_phrase(Duration::from_millis(done.elapsed_ms)),
            )
        },
    )
}
