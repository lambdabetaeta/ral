//! The agent / frontend boundary, in two halves: inbound, producers post
//! typed messages to an agent's mailbox (`post`, `mailbox`).
//!
//! Outbound, workers stamp facts through the record seam and those ride a
//! coalescing `channel` to a `Sink` as `Signal`s (`signal`, `channel`,
//! `emitter`, `sink`).
//!
//! Both halves meet in `run`: the log and every living agent's `desk` under
//! one lock. `act` judges a window's acts under it.

mod act;
mod channel;
mod desk;
mod emitter;
mod hold;
mod lease;
mod mailbox;
mod name;
mod post;
mod run;
mod seam;
mod session;
mod signal;
mod sink;
pub(crate) mod stream;

pub use channel::BusReceiver;
#[cfg(any(test, feature = "test-util"))]
pub use channel::{BusSender, channel};
pub use hold::Hold;
pub use mailbox::{
    Admission, AgentAddress, Command, Ended, Gate, RebindMode, RebindOutcome, Refused,
};
pub use post::{AgentOutcome, ScheduleId};
pub use post::{Read, Rewrite};
pub use seam::{Born, Emitter, Reader};
pub use session::{AgentLog, Uncommitted};
pub use signal::{Reach, Signal};
pub use sink::Sink;

pub(crate) use act::{Asked, Declined, Deed};
pub(crate) use desk::View;
pub(crate) use emitter::{FleetBus, Publisher};
pub(crate) use lease::Lease;
pub(crate) use mailbox::{
    AgentIdentity, AgentMailbox, Answers, DismissError, Extra, Hand, Next, RebindRequest,
    ScheduleBookError, StopAttempt, Then, Unit,
};
pub(crate) use name::Name;
pub(crate) use post::surface_notice;
pub(crate) use run::Run;
#[cfg(test)]
pub(crate) use run::Said;
#[cfg(test)]
#[expect(unused_imports, reason = "the window's tests are to name it")]
pub(crate) use run::SaidOf;
#[cfg(test)]
pub(crate) use seam::{commits, commits_after};
pub(crate) use signal::WORKER_PANIC_PREFIX;
#[cfg(test)]
pub(crate) use sink::drain_records;
pub(crate) use sink::panic_msg;
