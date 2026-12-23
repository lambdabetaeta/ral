//! Terminal authority, placement, and restoration for a run.

mod job_control;
mod keys;
mod lease;
mod loan;

pub(crate) use job_control::{GroupOwner, TerminalInput};
pub use lease::RequestedTerminalAccess;
pub(crate) use lease::{TerminalAccess, TerminalLease, TerminalPermit};
#[cfg(unix)]
pub(in crate::process) use loan::claim;
pub(crate) use loan::{TerminalGuard, TerminalSnapshot};
