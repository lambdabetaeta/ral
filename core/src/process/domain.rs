//! Guest command lifetime domains: one cgroup per launch, which only its
//! command may kill, inside its engine's session.
//!
//! A session is `ral-exec/session-<n>`, made by init and held by its one
//! engine for its life. Each kept launch is admitted to a fresh leaf of it,
//! `exec-<k>`. When the command's own process ends, an empty leaf is
//! released; a populated one is adopted into the session's ledger, which init
//! kills with the session. Off Linux neither exists, so both types are
//! uninhabited and an `Option<Domain>` is `None` by type.

use crate::fact::{DomainFailure, StandardStream};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(crate) use linux::{Admission, Domain, Session, enclosing};
#[cfg(seccomp)]
pub(in crate::process) use linux::{cgroup_dir, cgroup_name, write_control};

/// Probe data for a retained command cgroup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetainedCgroupRow {
    pub command: String,
    /// `pids.current` at the probe: threads count.
    pub tasks: u64,
    /// A kill that left it populated within the grace.
    pub unkilled: bool,
}

crate::record!(RetainedCgroupRow {
    command: "command",
    tasks: "tasks",
    unkilled: "unkilled",
});

/// What a session's next ready boundary reports.
#[cfg_attr(
    not(any(test, target_os = "linux")),
    expect(dead_code, reason = "cgroup notices are raised only on Linux")
)]
pub(crate) enum CgroupNotice {
    /// Processes in the cgroup when the session adopted it.
    Adopted {
        command: String,
        /// At most three, with `comm`, for display only.
        processes: Vec<(u32, String)>,
        total: u64,
        /// Captured streams still open when output was cut.
        held: Vec<StandardStream>,
    },
    /// ral's cleanup failure, which the command's exit or stop outranked.
    CleanupFailed {
        command: String,
        failure: DomainFailure,
    },
}

#[cfg(target_os = "linux")]
static SESSION: std::sync::OnceLock<Session> = std::sync::OnceLock::new();

/// Open this guest engine's session, named by its one argument.
///
/// # Errors
/// A malformed argument, an engine not running as root, or the session's
/// open, described.
#[cfg(seccomp)]
pub(crate) fn install(args: &[std::ffi::OsString]) -> Result<(), String> {
    let [path] = args else {
        return Err(
            "a guest engine takes one argument, the absolute path of its session's cgroup".into(),
        );
    };
    let path = std::path::PathBuf::from(path);
    if !crate::path::is_absolute(&path) {
        return Err(format!(
            "a guest engine's session must be an absolute cgroup path, not {}",
            crate::path::shown(&path)
        ));
    }
    // SAFETY: geteuid has no preconditions.
    let euid = unsafe { libc::geteuid() };
    if euid != 0 {
        return Err(format!(
            "a guest engine runs as root, since its jail drops each command to an unprivileged \
             uid; this one is uid {euid}"
        ));
    }
    let session = Session::open(&path).map_err(|failure| failure.describe())?;
    SESSION
        .set(session)
        .map_err(|_| "this guest engine has already opened its session".into())
}

/// This engine's session: `Some` in a guest engine alone.
#[cfg(target_os = "linux")]
pub(crate) fn session() -> Option<&'static Session> {
    SESSION.get()
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn session() -> Option<&'static Session> {
    None
}

/// No domain exists off Linux.
#[cfg(not(target_os = "linux"))]
pub(crate) enum Domain {}

/// No session exists off Linux.
#[cfg(not(target_os = "linux"))]
pub(crate) enum Session {}

#[cfg(not(target_os = "linux"))]
#[allow(
    clippy::unused_self,
    clippy::uninhabited_references,
    reason = "uninhabited: no body runs"
)]
impl Domain {
    pub(crate) fn kill(&self) -> Result<(), DomainFailure> {
        match *self {}
    }

    pub(crate) fn abandon(self) {
        match self {}
    }

    pub(crate) fn session(&self) -> &'static Session {
        match *self {}
    }

    pub(crate) fn command(&self) -> &str {
        match *self {}
    }
}

#[cfg(not(target_os = "linux"))]
#[allow(
    clippy::unused_self,
    clippy::needless_pass_by_value,
    clippy::uninhabited_references,
    reason = "uninhabited: no body runs"
)]
impl Session {
    pub(crate) fn take_notices(&self) -> Vec<CgroupNotice> {
        match *self {}
    }

    pub(crate) fn queue_cleanup_failure(&self, _: String, _: DomainFailure) {
        match *self {}
    }

    pub(crate) fn retained_cgroups(&self) -> Vec<RetainedCgroupRow> {
        match *self {}
    }
}

#[cfg(all(test, target_os = "linux"))]
#[allow(clippy::disallowed_methods, reason = "test code")]
pub(crate) mod tests;
