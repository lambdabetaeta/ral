//! Capture and restore terminal state around a launch.

use std::io;
use std::sync::Arc;

use super::keys::KeyWatcher;
use crate::io::terminal::ControllingTerminal;
use crate::process::cancel::{CancelCause, ScopeNode};
use crate::process::{LeaderGroup, Pgid, Signal};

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
    key_watcher: KeyWatcher,
}

impl TerminalSnapshot {
    /// Refusal retains state until any mode-changing child is torn down.
    #[allow(
        clippy::result_large_err,
        reason = "a refusal hands back the captured terminal state"
    )]
    pub(crate) fn lend(self, leader: LeaderGroup<'_>) -> Result<TerminalGuard, (Self, io::Error)> {
        match self.saved.hand_over(leader) {
            Ok(()) => Ok(self.lent(leader.label())),
            Err(error) => Err((self, error)),
        }
    }

    /// Share the key watcher with the reader of anchor reports.
    pub(crate) fn key_watcher(&self) -> KeyWatcher {
        self.key_watcher.clone()
    }

    /// The terminal a child takes for its own group.
    #[cfg(unix)]
    pub(in crate::process) fn terminal(&self) -> Arc<ControllingTerminal> {
        self.saved.terminal()
    }

    /// The private terminal that a confined child holds in this one's place.
    #[cfg(unix)]
    pub(crate) fn private(&mut self) -> io::Result<std::os::fd::OwnedFd> {
        self.saved.private()
    }

    /// Whether a child holds one.
    #[cfg(unix)]
    pub(crate) const fn is_private(&self) -> bool {
        self.saved.is_private()
    }

    /// The child that leads `group` runs, and holds the foreground already or a
    /// private terminal.
    pub(crate) fn lent(self, group: Pgid) -> TerminalGuard {
        let saved = self.saved.lent(group);
        TerminalGuard(Some(Box::new((self.key_watcher, Some(saved)))))
    }
}

/// A terminal loan a confined pipeline can pass to its last stage.
#[derive(Clone, Debug)]
pub(crate) struct LoanSource {
    pub(in crate::process) terminal: Arc<ControllingTerminal>,
    pub(super) home: ScopeNode,
}

impl LoanSource {
    pub(crate) fn capture(self) -> TerminalSnapshot {
        TerminalSnapshot {
            saved: sys::Saved::capture(self.terminal),
            key_watcher: KeyWatcher::new(self.home),
        }
    }
}

/// Who hears a child's keys, if anyone, and the loan that is out, if one is.
#[derive(Default)]
pub(crate) struct TerminalGuard(Option<Box<(KeyWatcher, Option<sys::Saved>)>>);

impl TerminalGuard {
    /// No loan: the child is in ral's own group.
    pub(crate) fn shared(key_watcher: KeyWatcher) -> Self {
        Self(Some(Box::new((key_watcher, None))))
    }

    /// The strongest cause that a key has delivered to the child's group.
    pub(crate) fn reported_cause(&self) -> Option<CancelCause> {
        self.0.as_ref()?.0.reported_cause()
    }

    /// Restore the terminal. `last` ended a leader that no anchor reports for.
    pub(crate) fn reclaim(self, last: Option<Signal>) {
        if let Some((loan, signal)) = self.0.zip(last) {
            loan.0.hear(signal);
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
#[path = "loan/tests.rs"]
mod tests;
