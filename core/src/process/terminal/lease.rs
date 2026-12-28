//! Session terminal authority and per-run access.

use std::sync::Arc;

use super::loan::LoanSource;
use crate::data::datum::Datum;
use crate::io::terminal::{ControllingTerminal, TerminalState};
use crate::process::ScopeNode;

/// The session's controlling terminal, and the authority to use it.
#[derive(Debug)]
pub(crate) struct TerminalLease {
    terminal: Arc<ControllingTerminal>,
    foreground: ForegroundPolicy,
}

/// What ral may lend the terminal to. A loan puts ral's group in the background,
/// and with it any peer there: a program at the other end of one of ral's pipes.
#[derive(Clone, Copy, Debug)]
enum ForegroundPolicy {
    Nothing,
    /// Only a command that writes to ral's own stdout: the reader of ral's output
    /// may be a peer.
    RunOutput,
    Anything,
}

impl TerminalLease {
    /// Open the terminal only for a `console` session: no other may touch it.
    pub(crate) fn mint_at_startup(console: bool, startup: &TerminalState) -> Option<Self> {
        let offered = console && startup.startup_foreground;
        let terminal = offered.then(ControllingTerminal::open)?.ok()?;
        Some(Self {
            terminal: Arc::new(terminal),
            foreground: ForegroundPolicy::at_startup(startup),
        })
    }

    /// A lease on `file`, such as a private PTY's slave.
    #[cfg(test)]
    pub(crate) fn new(file: std::fs::File) -> Self {
        let terminal = ControllingTerminal {
            input: file.try_clone().expect("duplicate the test terminal"),
            output: file,
        };
        Self {
            terminal: Arc::new(terminal),
            foreground: ForegroundPolicy::Anything,
        }
    }

    /// The same lease, not to be lent.
    #[cfg(test)]
    pub(crate) fn unlent(self) -> Self {
        Self {
            foreground: ForegroundPolicy::Nothing,
            ..self
        }
    }

    /// The same lease, of a ral whose stdout is a pipe.
    #[cfg(test)]
    pub(crate) fn piped(self) -> Self {
        Self {
            foreground: ForegroundPolicy::RunOutput,
            ..self
        }
    }
}

impl ForegroundPolicy {
    /// A redirected stdin may be a pipe from a peer. There is none if ral leads
    /// the group, so that none came before it, and writes to no pipe: stderr
    /// tells of `ral s 2>&1 >log | peer`.
    fn at_startup(startup: &TerminalState) -> Self {
        let (leads, piped) = leads_and_is_piped();
        match (startup.startup_stdin_tty, piped) {
            (true, false) => Self::Anything,
            (true, true) => Self::RunOutput,
            (false, false) if leads => Self::Anything,
            (false, _) => Self::Nothing,
        }
    }
}

/// Whether ral leads its group, and whether its stdout or stderr is a pipe.
#[cfg(unix)]
fn leads_and_is_piped() -> (bool, bool) {
    use rustix::fs::{FileType, fstat};
    use rustix::process::{getpgrp, getpid};
    let piped = |fd| {
        fstat(fd).is_ok_and(|stat| {
            let kind = FileType::from_raw_mode(stat.st_mode);
            matches!(kind, FileType::Fifo | FileType::Socket)
        })
    };
    let outputs = [rustix::stdio::stdout(), rustix::stdio::stderr()];
    (getpgrp() == getpid(), outputs.into_iter().any(piped))
}

/// Windows hands no foreground over, so no peer loses it: only the console's
/// modes are at stake.
#[cfg(windows)]
const fn leads_and_is_piped() -> (bool, bool) {
    (true, false)
}

/// Whether a run may use the session's terminal lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum)]
pub enum TerminalAccess {
    Denied,
    Leased,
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

    /// Whether the terminal may be lent now to a command, whose stdout is the
    /// run's if `run_output`: from the background, a loan would take it from
    /// whoever holds it.
    pub(crate) fn lends(&self, run_output: bool) -> bool {
        let admitted = match self.lease.foreground {
            ForegroundPolicy::Nothing => false,
            ForegroundPolicy::RunOutput => run_output,
            ForegroundPolicy::Anything => true,
        };
        admitted && self.lease.terminal.in_foreground()
    }

    pub(crate) fn loan_source(&self) -> LoanSource {
        LoanSource {
            terminal: Arc::clone(&self.lease.terminal),
            home: self.home.clone(),
        }
    }
}

impl TerminalAccess {
    pub(crate) fn reach<'a>(
        self,
        lease: Option<&'a TerminalLease>,
        home: &'a ScopeNode,
    ) -> Option<TerminalPermit<'a>> {
        match self {
            Self::Denied => None,
            Self::Leased => lease.map(|lease| TerminalPermit { lease, home }),
        }
    }
}
