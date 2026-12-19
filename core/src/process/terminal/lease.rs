//! Session terminal authority and per-run access.

use strum::{IntoStaticStr, VariantArray};

use crate::process::ScopeNode;

/// The session's authority to lend the terminal and restore its state.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TerminalLease {
    _seal: (),
}

impl TerminalLease {
    /// Grant a lease when ral starts in the terminal foreground. On Windows,
    /// console attachment suffices for preserving console modes.
    pub(crate) fn mint_at_startup(startup_foreground: bool) -> Option<Self> {
        startup_foreground.then_some(Self { _seal: () })
    }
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

impl TerminalPermit<'_> {
    pub(super) fn into_home(self) -> ScopeNode {
        let _ = self.lease;
        self.home.clone()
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
