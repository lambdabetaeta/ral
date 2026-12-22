//! Message payloads, commands and model notices.

use crate::failure::ProviderStop;
use crate::record::{AgentId, Cause, Memory, Sender, Verb};
use ral_core::shell::runtime::DoneEvent;
use std::{fmt, time::Duration};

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
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Read {
    Hatch {
        memory: Memory,
        name: Option<String>,
    },
    Context,
    Resources,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rewrite {
    Clear,
    Evict,
    Rewind(u64),
    Close,
}
impl fmt::Display for Read {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Hatch { memory, name } => {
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
impl fmt::Display for Rewrite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Clear => f.write_str("/clear"),
            Self::Evict => f.write_str("/evict"),
            Self::Rewind(turn) => write!(f, "/rewind {turn}"),
            Self::Close => f.write_str("/close"),
        }
    }
}
#[derive(Clone, Debug)]
pub enum AgentOutcome {
    Replied,
    Stopped(ProviderStop),
    Cancelled,
    Failed(Cause),
}
impl AgentOutcome {
    /// Why a child still working ends with this outcome.
    pub(crate) fn reason(self) -> Cause {
        match self {
            Self::Replied => Cause::Ended,
            Self::Cancelled => Cause::Cancelled,
            Self::Stopped(reason) => Cause::ProviderStopped(reason),
            Self::Failed(reason) => reason,
        }
    }
}
#[derive(Clone, Debug)]
pub(crate) struct AgentMessage {
    pub from: AgentId,
    pub from_name: String,
    pub text: String,
}
impl AgentMessage {
    pub(crate) fn render(&self) -> String {
        format!(
            "[EXARCH AGENT {} MESSAGE: {}]\n{}\n[/EXARCH]",
            self.from, self.from_name, self.text
        )
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Source {
    User,
    Schedule,
    Agent,
    Message,
    Read,
    Rewrite,
    Surface,
    Model,
}
impl Source {
    pub(crate) const ALL: [Self; 8] = [
        Self::User,
        Self::Schedule,
        Self::Agent,
        Self::Message,
        Self::Read,
        Self::Rewrite,
        Self::Surface,
        Self::Model,
    ];
    /// The source a pending post counts under.
    pub(crate) fn of(sender: &Sender) -> Self {
        match sender {
            Sender::Human { .. } | Sender::Seed(_) => Self::User,
            Sender::Agent { .. } => Self::Message,
            Sender::Report { .. } => Self::Agent,
            Sender::Wakeup { .. } => Self::Schedule,
            Sender::Surface => Self::Surface,
            Sender::Command(Verb::Model) => Self::Model,
            Sender::Command(
                Verb::New { .. } | Verb::Branch { .. } | Verb::Context | Verb::Resources,
            ) => Self::Read,
            Sender::Command(Verb::Clear | Verb::Evict | Verb::Rewind(_) | Verb::Close) => {
                Self::Rewrite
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
            Self::Read => "read",
            Self::Rewrite => "rewrite",
            Self::Surface => "surface",
            Self::Model => "model",
        })
    }
}
pub(crate) fn surface_notice(done: Option<&DoneEvent>) -> String {
    done.map_or_else(
        || "errand finished.".to_string(),
        |done| {
            let settled = crate::card::settled_text(
                Some(done.id.0),
                &done.title,
                Some(Duration::from_millis(done.elapsed_ms)),
                &done.outcome,
            );
            format!(
                "{settled}. If you kept its handle and the result is still unclaimed, \
                 `await $h` replays its output and returns its result. `workers` shows \
                 current status; an ID cannot recover a handle."
            )
        },
    )
}
