//! Commands, outcomes and model notices.

use crate::mcp::Polled;
use crate::record::{AgentCommand, Cause, Sender, Verb};
use genai::chat::StopReason;
use ral_core::shell::runtime::DoneEvent;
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
    pub(crate) told: String,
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
            Sender::Command(Verb::Other(command)) => match command {
                AgentCommand::New { .. }
                | AgentCommand::Branch { .. }
                | AgentCommand::Context
                | AgentCommand::Resources => Self::ContextRead,
                AgentCommand::Clear
                | AgentCommand::Rewind(_)
                | AgentCommand::Close
                | AgentCommand::Folder(_) => Self::ContextRewrite,
            },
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
                crate::clock::took(Duration::from_millis(done.elapsed_ms)),
            )
        },
    )
}
