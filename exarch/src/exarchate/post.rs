//! Commands, outcomes and model notices.

use crate::record::{AgentCommand, Sender, ViewEvent};
use ral_core::shell::runtime::DoneEvent;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq, Debug, strum::Display, strum::VariantArray)]
#[strum(serialize_all = "lowercase")]
pub(crate) enum Source {
    User,
    Schedule,
    Agent,
    Message,
    #[strum(serialize = "read")]
    ContextRead,
    #[strum(serialize = "rewrite")]
    ContextRewrite,
    Surface,
    Model,
}
impl Source {
    /// The source a pending post counts under.
    pub(crate) fn of(sender: &Sender) -> Self {
        match sender {
            Sender::Human | Sender::Seed(_) => Self::User,
            Sender::Agent { .. } | Sender::Server | Sender::Answer { .. } => Self::Message,
            Sender::Report { .. } => Self::Agent,
            Sender::Wakeup { .. } => Self::Schedule,
            Sender::Surface => Self::Surface,
            Sender::Command(command) => match command {
                AgentCommand::Model(_) => Self::Model,
                AgentCommand::New { .. }
                | AgentCommand::Branch { .. }
                | AgentCommand::Context
                | AgentCommand::Resources => Self::ContextRead,
                AgentCommand::Clear
                | AgentCommand::Rewind(_)
                | AgentCommand::Dismiss
                | AgentCommand::Folder(_) => Self::ContextRewrite,
            },
        }
    }
    pub(crate) fn coalesces(self) -> bool {
        matches!(self, Self::User | Self::Schedule)
    }
}

pub(crate) fn completion_display(done: DoneEvent) -> ViewEvent {
    ViewEvent::Done {
        id: done.id.0,
        title: done.title,
        elapsed_ms: done.elapsed_ms,
        outcome: done.outcome,
    }
}

pub(crate) fn surface_notice(done: &DoneEvent) -> String {
    let (how, detail) = done.outcome.parts();
    let detail = detail.map_or_default(|detail| format!(": {detail}"));
    format!(
        "errand #{} ({}) finished after {} ({how}){detail}. If you kept its handle and \
         the result is still unclaimed, `await $h` replays its output and returns its \
         result, or its failure. `workers` shows current status; an ID cannot recover a handle.",
        done.id.0,
        done.title,
        crate::clock::took(Duration::from_millis(done.elapsed_ms)),
    )
}
