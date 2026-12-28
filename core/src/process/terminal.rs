//! Terminal authority, placement, and restoration for a run.

mod job_control;
mod keys;
mod lease;
mod loan;
#[cfg(unix)]
mod private;

pub(crate) use job_control::{TargetGroup, TerminalInput};
pub(crate) use keys::KeyWatcher;
pub use lease::TerminalAccess;
pub(crate) use lease::{TerminalLease, TerminalPermit};
#[cfg(unix)]
pub(in crate::process) use loan::claim;
pub(crate) use loan::{LoanSource, TerminalGuard, TerminalSnapshot};
