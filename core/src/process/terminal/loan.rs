//! Capture and restore terminal state around a launch.

use std::io;

use super::keys::Ear;
use super::lease::TerminalPermit;
#[cfg(unix)]
use crate::io::terminal::ControllingTerminal;
use crate::process::cancel::CancelCause;
use crate::process::{LeaderGroup, Signal};

#[cfg(unix)]
#[path = "loan/unix.rs"]
mod sys;
#[cfg(unix)]
pub(in crate::process) use sys::claim;
#[cfg(windows)]
#[path = "loan/windows.rs"]
mod sys;

/// State captured before spawn: the child may hold the terminal at once.
#[derive(Debug)]
pub(crate) struct TerminalSnapshot {
    saved: sys::Saved,
    ear: Ear,
}

impl TerminalSnapshot {
    pub(crate) fn capture(permit: TerminalPermit<'_>) -> Self {
        let (terminal, home) = permit.into_parts();
        Self {
            saved: sys::Saved::capture(terminal),
            ear: Ear::new(home),
        }
    }

    /// Refusal retains state until any mode-changing child is torn down.
    pub(crate) fn lend(self, leader: LeaderGroup<'_>) -> Result<TerminalGuard, (Self, io::Error)> {
        match self.saved.hand_over(leader) {
            Ok(()) => Ok(self.lent()),
            Err(error) => Err((self, error)),
        }
    }

    /// This loan's ear, for the reader of an anchor's reports.
    pub(crate) fn ear(&self) -> Ear {
        self.ear.clone()
    }

    /// The terminal a child takes for its own group.
    #[cfg(unix)]
    pub(in crate::process) fn terminal(&self) -> std::sync::Arc<ControllingTerminal> {
        self.saved.terminal()
    }

    /// The foreground is the child's already.
    pub(crate) fn lent(self) -> TerminalGuard {
        TerminalGuard(Some((self.ear, self.saved)))
    }
}

/// A loan that is out, if there is one.
#[derive(Default)]
pub(crate) struct TerminalGuard(Option<(Ear, sys::Saved)>);

impl TerminalGuard {
    /// The strongest cause that a key has delivered to the group lent the terminal.
    pub(crate) fn reported_cause(&self) -> Option<CancelCause> {
        self.0.as_ref()?.0.reported_cause()
    }

    /// Restore the terminal. `last` ended a leader that no anchor reports for.
    pub(crate) fn reclaim(self, last: Option<Signal>) {
        if let Some(((ear, _saved), signal)) = self.0.zip(last) {
            ear.hear(signal);
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
#[path = "loan/tests.rs"]
mod tests;
