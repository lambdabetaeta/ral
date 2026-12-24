//! The guest process jail: uid, network, seccomp and budgets.
//!
//! Commands share [`guest_abi::layout::GUEST_ID`]; `ral-guest` forbids ptrace
//! with Yama `ptrace_scope=3`. The engine is that user by its effective uid,
//! with root as its saved uid alone. Only its install of a package runs as
//! root. Kept commands join session domains; surrendered commands join
//! [`guest_abi::layout::DETACHED_CGROUP`].

#[cfg(seccomp)]
use crate::process::domain::Session;

#[cfg(seccomp)]
pub(crate) mod linux;

/// Whom a jailed command runs as.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Identity {
    /// [`guest_abi::layout::GUEST_ID`]: every command a script names.
    Work,
    /// Uid 0, for the package manager alone. It writes only where packages do,
    /// and nothing it leaves running outlives it.
    Root,
}

/// Cgroup limits for jailed commands.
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
