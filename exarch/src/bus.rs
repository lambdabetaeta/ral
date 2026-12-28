//! The agent / frontend boundary, in two halves: inbound, producers post
//! typed messages to an agent's mailbox (`post`, `mailbox`).
//!
//! Outbound, workers append facts through an `Emitter`, and what no line says
//! goes into [`Live`].
//!
//! The run lock covers the log and every living agent's state. The `action`
//! module judges window actions under that lock.

mod action;
mod agent_log;
mod emitter;
mod lease;
mod live;
mod live_agent;
mod mailbox;
mod name;
mod post;
mod run;

pub use agent_log::{AgentLog, Uncommitted};
pub use emitter::Emitter;
pub use live::{LogCursors, Vitals};
pub use mailbox::{AgentAddress, Command, IdleLimit, Refused};
pub use post::{AgentOutcome, ScheduleId};
pub use post::{ContextRead, ContextRewrite};
pub(crate) use post::{Heard, Refusal};

pub(crate) use action::{ActionId, Declined, UserAction};
#[cfg(test)]
pub(crate) use emitter::tests::{commits, commits_after, run_commits};
pub(crate) use lease::Lease;
#[cfg(test)]
pub(crate) use live::LiveStates;
pub(crate) use live::{Live, LiveUpdate, SentStates, TextUpdate};
pub(crate) use live_agent::View;
pub(crate) use mailbox::{
    AgentIdentity, AgentMailbox, DismissError, FollowUp, Next, OfferedItem, OfferedItems,
    PostDetail, ReportsTo, ScheduleBookError, StopAttempt,
};
pub(crate) use name::NameReservation;
pub(crate) use post::surface_notice;
#[cfg(test)]
pub(crate) use run::RunUpdate;
pub(crate) use run::{Run, Visit};

/// Prefix of the [`crate::record::Forensic::Error`] a recovered worker panic
/// records, so that a reader can tell it from a clean completion without matching
/// free text.
pub(crate) const WORKER_PANIC_PREFIX: &str = "worker panicked: ";

/// The message of a recovered panic payload, for either string shape.
pub(crate) fn panic_msg(p: &Box<dyn std::any::Any + Send>) -> String {
    p.downcast_ref::<String>()
        .cloned()
        .or_else(|| p.downcast_ref::<&'static str>().map(|s| (*s).into()))
        .unwrap_or_else(|| "non-string payload".into())
}
