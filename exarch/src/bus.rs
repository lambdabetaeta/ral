//! The agent / frontend boundary, in two halves: inbound, producers post
//! typed messages to an agent's mailbox (`post`, `mailbox`).
//!
//! Outbound, workers append facts through an `Emitter`. The `publisher` sends
//! them as `Signal`s over a coalescing `channel` to a `Sink`.
//!
//! The run lock covers the log and every living agent's state. The `action`
//! module judges window actions under that lock.

mod action;
mod agent_log;
mod channel;
mod emitter;
mod lease;
mod live;
mod live_agent;
mod mailbox;
mod name;
mod post;
mod publisher;
mod run;
mod signal;
mod sink;

pub use agent_log::{AgentLog, Uncommitted};
pub use channel::BusReceiver;
#[cfg(test)]
pub use channel::channel;
pub use emitter::Emitter;
pub use live::Vitals;
pub use mailbox::{AgentAddress, Command, IdleLimit, Refused};
pub use post::{AgentOutcome, ScheduleId};
pub use post::{ContextRead, ContextRewrite};
pub use signal::{LogCursors, Signal};
pub use sink::Sink;

pub(crate) use action::{ActionId, Declined, UserAction};
#[cfg(test)]
pub(crate) use emitter::{commits, commits_after, run_commits};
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
pub(crate) use publisher::{FleetBus, Publisher};
#[cfg(test)]
pub(crate) use run::RunUpdate;
pub(crate) use run::{Run, Visit};
pub(crate) use signal::WORKER_PANIC_PREFIX;
#[cfg(test)]
pub(crate) use sink::drain_records;
pub(crate) use sink::panic_msg;
