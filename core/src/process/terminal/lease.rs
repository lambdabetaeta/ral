//! Session terminal authority and per-run access.

use std::sync::Arc;

use strum::{IntoStaticStr, VariantArray};

use crate::io::terminal::{ControllingTerminal, TerminalState};
use crate::process::ScopeNode;

/// The session's controlling terminal, and the authority to use it.
#[derive(Debug)]
pub(crate) struct TerminalLease {
    terminal: Arc<ControllingTerminal>,
    /// False if ral's group may hold a peer that a loan would put in the background.
    lends: bool,
}

impl TerminalLease {
    /// Open the terminal only for a `console` session: no other may touch it.
    pub(crate) fn mint_at_startup(console: bool, startup: &TerminalState) -> Option<Self> {
        let offered = console && startup.startup_foreground;
        let terminal = offered.then(ControllingTerminal::open)?.ok()?;
        Some(Self {
            terminal: Arc::new(terminal),
            lends: may_lend(startup),
        })
    }

    /// A lease on `file`, such as a private PTY's slave.
    #[cfg(test)]
    pub(crate) fn over(file: std::fs::File) -> Self {
        let terminal = ControllingTerminal {
            input: file.try_clone().expect("duplicate the test terminal"),
            output: file,
        };
        Self {
            terminal: Arc::new(terminal),
            lends: true,
        }
    }

    /// The same lease, not to be lent.
    #[cfg(test)]
    pub(crate) fn unlent(self) -> Self {
        Self {
            lends: false,
            ..self
        }
    }
}

/// A redirected stdin may be a pipe from a peer in ral's group. There is none
/// if ral leads the group, so that none came before it, and writes to no pipe.
#[cfg(unix)]
fn may_lend(startup: &TerminalState) -> bool {
    startup.startup_stdin_tty
        || (startup.startup_stdout_tty && rustix::process::getpgrp() == rustix::process::getpid())
}

/// Windows hands no foreground over: only the console's modes are at stake.
#[cfg(windows)]
const fn may_lend(_startup: &TerminalState) -> bool {
    true
}

/// Whether a host requests access to the session's terminal lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum RequestedTerminalAccess {
    Denied,
    Leased,
}
crate::label!(RequestedTerminalAccess);

/// Run-local access; only a within-run loan can raise `ExplicitLoan`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum TerminalAccess {
    #[default]
    Denied,
    Leased,
    /// Permit terminal use even with captured stdout.
    ExplicitLoan,
}

impl From<RequestedTerminalAccess> for TerminalAccess {
    fn from(requested: RequestedTerminalAccess) -> Self {
        match requested {
            RequestedTerminalAccess::Denied => Self::Denied,
            RequestedTerminalAccess::Leased => Self::Leased,
        }
    }
}

/// Borrow the lease for a capture. Terminal cancellation targets `home`.
pub(crate) struct TerminalPermit<'a> {
    lease: &'a TerminalLease,
    home: &'a ScopeNode,
}

impl<'a> TerminalPermit<'a> {
    /// The terminal, if ral's group is its foreground group now.
    pub(crate) fn foreground(self) -> Option<&'a ControllingTerminal> {
        Some(&*self.lease.terminal).filter(|terminal| terminal.in_foreground())
    }

    /// Whether the terminal may be lent to another process group now: from the
    /// background, a loan would take it from whoever holds it.
    pub(crate) fn lends(&self) -> bool {
        self.lease.lends && self.lease.terminal.in_foreground()
    }

    pub(super) fn into_parts(self) -> (Arc<ControllingTerminal>, ScopeNode) {
        (Arc::clone(&self.lease.terminal), self.home.clone())
    }
}

impl TerminalAccess {
    /// Permit capture with a lease. Require terminal output for implicit access.
    pub(crate) fn reach<'a>(
        self,
        lease: Option<&'a TerminalLease>,
        home: &'a ScopeNode,
        to_terminal: bool,
    ) -> Option<TerminalPermit<'a>> {
        match self {
            Self::Denied => None,
            Self::Leased if !to_terminal => None,
            Self::Leased | Self::ExplicitLoan => lease.map(|lease| TerminalPermit { lease, home }),
        }
    }
}
