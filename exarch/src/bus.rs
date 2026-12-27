//! The agent / frontend boundary, in two halves: inbound, producers post
//! typed messages to an agent's mailbox (`post`, `mailbox`).
//!
//! Outbound, workers append facts through an `Emitter`. The `publisher` sends
//! them as `Signal`s over a coalescing `channel` to a `Sink`.
//!
//! Both halves meet in `run`: the log and every living agent's `desk` under
//! one lock. `act` judges a window's acts under it.

mod act;
mod channel;
mod desk;
mod emitter;
mod lease;
mod mailbox;
mod name;
mod post;
mod publisher;
mod run;
mod session;
mod signal;
mod sink;

pub use channel::BusReceiver;
#[cfg(test)]
pub use channel::channel;
pub use emitter::Emitter;
pub use mailbox::{AgentAddress, Command, Idle, Refused};
pub use post::{AgentOutcome, ScheduleId};
pub use post::{Read, Rewrite};
pub use session::{AgentLog, Uncommitted};
pub use signal::{Reach, Signal};
pub use sink::Sink;

pub(crate) use act::{Asked, Declined, Deed};
pub(crate) use desk::View;
#[cfg(test)]
pub(crate) use emitter::{commits, commits_after};
pub(crate) use lease::Lease;
pub(crate) use mailbox::{
    AgentIdentity, AgentMailbox, Answers, DismissError, Extra, Hand, Next, ScheduleBookError,
    StopAttempt, Then, Unit,
};
pub(crate) use name::Name;
pub(crate) use post::surface_notice;
pub(crate) use publisher::{FleetBus, Publisher};
#[cfg(test)]
pub(crate) use run::Said;
pub(crate) use run::{Run, Visit};
pub(crate) use signal::WORKER_PANIC_PREFIX;
#[cfg(test)]
pub(crate) use sink::drain_records;
pub(crate) use sink::panic_msg;
