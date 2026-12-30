//! Running an external command: launch, process-group placement, cancellation,
//! and the outcome the OS reports.
//!
//! Signals, terminal interrupts and deadlines raise a [`CancelCause`] on a
//! [`Scope`], observed at evaluator and wait polls.

pub mod cancel;
pub(crate) mod child;
pub mod deadline;
pub(crate) mod domain;
mod first_failure;
#[cfg(unix)]
mod fork;
pub(crate) mod group;
pub(crate) mod jail;
#[cfg(target_os = "linux")]
pub(crate) mod landlock;
pub(crate) mod launch;
pub(crate) mod limits;
pub(crate) mod outcome;
pub(crate) mod reaper;
#[cfg(unix)]
pub(crate) mod report;
#[cfg(target_os = "linux")]
mod root;
mod seal;
#[cfg(seccomp)]
pub(crate) mod seccomp;
pub(crate) mod signal;
mod site;
pub(crate) mod spawn_lock;
mod terminal;

pub(crate) use outcome::{Signal, WaitOutcome};

pub(crate) use launch::{Launch, Ownership, Spawned, StdioSpec, Unstarted};
pub use terminal::TerminalAccess;
pub(crate) use terminal::{
    KeyWatcher, LoanSource, TargetGroup, TerminalGuard, TerminalInput, TerminalLease,
    TerminalPermit, TerminalSnapshot,
};

pub use deadline::{Deadline, Deadlines};
pub use first_failure::FirstFailure;
pub(crate) use reaper::Watch;

pub use cancel::{
    Ambient, AmbientForward, CancelCause, Cancellation, RootCause, Scope, ScopeId, ScopeNode,
    SessionScope, forward_ambient, interrupt_epoch, request_interrupt, request_root_cancel,
    until_a_signal,
};
pub(crate) use cancel::{
    DEFAULT_CLEANUP_GRACE, POLL_SLICE, TEARDOWN_GRACE, endings, note_ending, sleep_past, wait_ended,
};

pub use child::ChildHandle;
pub use group::Pgid;
pub(crate) use group::{Group, GroupHandle, LeaderGroup, Membership, Placement, StageTerminal};
#[cfg(unix)]
pub use limits::ChildLimit;
pub use limits::ChildLimits;
pub use seal::seal;
pub use signal::{clear, escalation_pending};
pub(crate) use signal::{signal_before_kill, signals_of};

#[cfg(unix)]
pub use spawn_lock::cloexec_socketpair;
pub use spawn_lock::{cloexec_pipe, output, spawn, status, wait};

#[cfg(unix)]
pub(crate) use fork::{Forked, fork, reap};
#[cfg(unix)]
use group::SpawnError;
#[cfg(unix)]
pub(crate) use reaper::ensure_installed;
#[cfg(unix)]
pub use signal::{Disposition, install, install_handlers};
#[cfg(unix)]
pub(crate) use signal::{cut_system_call, reset_child_signals};

#[cfg(windows)]
pub use launch::in_sandbox;
#[cfg(windows)]
pub use signal::{install_handlers, install_interrupt_handler};
