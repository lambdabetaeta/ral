//! One exarchate: its log and its living agents under one lock, and the handles by which agents,
//! windows and timers reach it.

mod action;
mod agent_log;
mod emitter;
mod lease;
mod live;
mod live_agent;
mod mailbox;
mod name;
mod post;
mod state;

pub use agent_log::{AgentLog, Uncommitted};
pub use emitter::Emitter;
pub use live::{LogCursors, Vitals};
pub use mailbox::{AgentAddress, IdleLimit};

pub(crate) use action::{ActionId, Declined, UserAction};
#[cfg(test)]
pub(crate) use emitter::tests::{all_commits, commits, commits_after};
pub(crate) use lease::Lease;
#[cfg(test)]
pub(crate) use live::LiveStates;
pub(crate) use live::{Live, LiveUpdate, SentStates, TextUpdate};
pub(crate) use live_agent::View;
pub(crate) use mailbox::{
    Actor, AgentIdentity, AgentMailbox, DismissError, FollowUp, Next, OfferedItem, OfferedItems,
    PostDetail, ReportsTo, StopAttempt,
};
pub(crate) use name::NameReservation;
pub(crate) use post::{completion_display, surface_notice};
#[cfg(test)]
pub(crate) use state::LineUpdate;
pub(crate) use state::{Exarchate, Visit};
use state::{Guard, State};
