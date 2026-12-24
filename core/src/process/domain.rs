//! Guest command cgroups. Init creates `ral-exec/session-<n>` for the engine.
//! Each kept command joins a fresh `exec-<k>` leaf. On exit, release an empty
//! leaf or retain a populated leaf for session teardown.

use crate::data::datum::Datum;
use crate::fact::{DomainFailure, StandardStream};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(crate) use linux::{Admission, Domain, Session, enclosing};
#[cfg(seccomp)]
pub(in crate::process) use linux::{cgroup_dir, cgroup_name, write_control};

/// Probe data for a retained command cgroup.
#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub struct RetainedCgroupRow {
    pub command: String,
    /// `pids.current` at the probe: threads count.
    pub tasks: u64,
    /// A kill that left it populated within the grace.
    pub unkilled: bool,
}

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

/// Open the guest engine's session from its startup argument, then shed root.
///
/// # Errors
/// A malformed argument, an engine not started as root, or the refusal of the
/// session's open or of the work user's identity, described.
#[cfg(seccomp)]
pub(crate) fn install(args: &[std::ffi::OsString]) -> Result<(), String> {
    let [path] = args else {
        return Err(
            "a guest engine takes one argument, the absolute path of its session's cgroup".into(),
        );
    };
    if !crate::path::is_absolute(path) {
        return Err(format!(
            "a guest engine's session must be an absolute cgroup path, not {}",
            crate::path::shown(path)
        ));
    }
    // SAFETY: geteuid has no preconditions.
    let euid = unsafe { libc::geteuid() };
    if euid != 0 {
        return Err(format!(
            "a guest engine starts as root, since only root can put its commands in cgroups and \
             jail them; this one is uid {euid}"
        ));
    }
    let session = Session::open(path.as_ref()).map_err(|failure| failure.to_string())?;
    crate::process::root::shed()
        .map_err(|e| format!("this guest engine could not become the work user: {e}"))?;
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
