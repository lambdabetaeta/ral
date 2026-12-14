//! The guest process jail: uid, network, seccomp and budgets.
//!
//! Every command runs as the one [`guest_abi::layout::GUEST_ID`];
//! `ral-guest` sets Yama's `ptrace_scope` to 3, so none may attach to another
//! or open its memory. Membership is [`crate::process::domain`]'s: a kept
//! command is admitted to a domain of its engine's session, a surrendered one
//! joins [`guest_abi::layout::DETACHED_CGROUP`], which init made.

#[cfg(seccomp)]
use crate::process::domain::Session;

#[cfg(seccomp)]
pub(crate) mod linux;

/// Cgroup limits applied to every jailed exec.  The numbers are policy for the
/// guest workload, not architecture: retune them freely.
#[cfg(seccomp)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct JailLimits {
    pub(crate) memory_max: u64,
    pub(crate) pids_max: u32,
    pub(crate) cpu_quota_pct: u32,
}

#[cfg(seccomp)]
impl Default for JailLimits {
    fn default() -> Self {
        Self {
            memory_max: 6 * 1024 * 1024 * 1024,
            pids_max: 1024,
            cpu_quota_pct: 400,
        }
    }
}

/// A jailed command's network: the guest's own, or a namespace of its own
/// holding only loopback.
#[cfg(seccomp)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Network {
    Shared,
    Isolated,
}

/// An engine's jail: where its commands go, and their budgets.
#[cfg(seccomp)]
#[derive(Clone, Copy)]
pub(crate) struct GuestJail {
    /// Where a kept command's domain is admitted.
    pub(crate) session: &'static Session,
    /// The leaf every surrendered command joins, beyond every session.
    pub(crate) detached: &'static str,
    pub(crate) limits: JailLimits,
}

/// This engine's jail: `Some` in a guest engine alone.
#[cfg(seccomp)]
pub(crate) fn guest() -> Option<GuestJail> {
    crate::process::domain::session().map(|session| GuestJail {
        session,
        detached: guest_abi::layout::DETACHED_CGROUP,
        limits: JailLimits::default(),
    })
}
