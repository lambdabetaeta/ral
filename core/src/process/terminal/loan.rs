//! Capture and restore terminal state around a launch.

use std::io;

use super::keys::TerminalCancellation;
use super::lease::TerminalPermit;
#[cfg(unix)]
use crate::io::terminal::ControllingTerminal;
use crate::process::cancel::{CancelCause, ScopeNode};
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
    home: ScopeNode,
}

impl TerminalSnapshot {
    pub(crate) fn capture(permit: TerminalPermit<'_>) -> Self {
        let (terminal, home) = permit.into_parts();
        Self {
            saved: sys::Saved::capture(terminal),
            home,
        }
    }

    /// Refusal retains state until any mode-changing child is torn down.
    pub(crate) fn lend(self, leader: LeaderGroup<'_>) -> Result<TerminalGuard, (Self, io::Error)> {
        match self.saved.hand_over(leader) {
            Ok(()) => Ok(self.lent()),
            Err(error) => Err((self, error)),
        }
    }

    /// Wrapped payloads can change terminal modes without being foregrounded.
    #[cfg(target_os = "linux")]
    pub(in crate::process) fn guard(self) -> TerminalGuard {
        TerminalGuard(RestoreTerminal::Modes(self.saved))
    }

    /// The terminal a child takes for its own group.
    #[cfg(unix)]
    pub(in crate::process) fn terminal(&self) -> std::sync::Arc<ControllingTerminal> {
        self.saved.terminal()
    }

    /// The foreground is the child's already.
    pub(crate) fn lent(self) -> TerminalGuard {
        TerminalGuard(RestoreTerminal::Foreground {
            cancellation: TerminalCancellation::new(self.home),
            saved: self.saved,
        })
    }
}

#[derive(Default)]
pub(crate) struct TerminalGuard(RestoreTerminal);

#[derive(Default)]
enum RestoreTerminal {
    #[default]
    None,
    #[cfg(target_os = "linux")]
    Modes(sys::Saved),
    Foreground {
        cancellation: TerminalCancellation,
        saved: sys::Saved,
    },
}

impl TerminalGuard {
    #[cfg(unix)]
    pub(crate) fn hear(&mut self, signal: Signal) {
        match &mut self.0 {
            RestoreTerminal::Foreground { cancellation, .. } => cancellation.hear(signal),
            RestoreTerminal::None => {}
            #[cfg(target_os = "linux")]
            RestoreTerminal::Modes(_) => {}
        }
    }

    pub(crate) fn reported_cause(&self) -> Option<CancelCause> {
        match &self.0 {
            RestoreTerminal::Foreground { cancellation, .. } => cancellation.reported_cause(),
            RestoreTerminal::None => None,
            #[cfg(target_os = "linux")]
            RestoreTerminal::Modes(_) => None,
        }
    }

    pub(crate) fn reclaim(self, last: Option<Signal>) {
        match self.0 {
            RestoreTerminal::Foreground {
                mut cancellation,
                saved,
            } => {
                if let Some(signal) = last {
                    cancellation.hear(signal);
                }
                drop(saved);
            }
            RestoreTerminal::None => {}
            #[cfg(target_os = "linux")]
            RestoreTerminal::Modes(saved) => drop(saved),
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
#[path = "loan/tests.rs"]
mod tests;
