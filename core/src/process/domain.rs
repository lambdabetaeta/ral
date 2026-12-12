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
pub(crate) use linux::{Admission, Domain, Session};
#[cfg(seccomp)]
pub(in crate::process) use linux::{cgroup_dir, cgroup_name, write_control};

/// What a command's remnants were at adoption, for the ready boundary.
pub(crate) struct Adoption {
    pub(crate) command: String,
    /// At most three, with `comm`, for display only.
    pub(crate) processes: Vec<(u32, String)>,
    pub(crate) total: u64,
    /// The captured streams a remnant still held at the cut.
    pub(crate) held: Vec<StandardStream>,
}

/// What a session's next ready boundary reports.
pub(crate) enum News {
    Adopted(Adoption),
    /// ral's cleanup failure, which the command's exit or stop outranked.
    Failed {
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

#[cfg(target_os = "linux")]
pub(crate) use linux::enclosing;

#[cfg(not(target_os = "linux"))]
pub(crate) fn enclosing() -> Option<String> {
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
    clippy::needless_pass_by_value,
    clippy::uninhabited_references,
    reason = "uninhabited: no body runs"
)]
impl Domain {
    pub(crate) fn kill(&self) -> Result<(), DomainFailure> {
        match *self {}
    }

    pub(crate) fn populated(&self) -> Result<bool, DomainFailure> {
        match *self {}
    }

    pub(crate) fn finish(self, _: std::time::Duration) -> Result<(), DomainFailure> {
        match self {}
    }

    pub(crate) fn release(self) -> Result<(), DomainFailure> {
        match self {}
    }

    pub(crate) fn adopt(self, _: Vec<StandardStream>) -> Result<(), DomainFailure> {
        match self {}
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
    pub(crate) fn take_news(&self) -> Vec<News> {
        match *self {}
    }

    pub(crate) fn queue_failure(&self, _: String, _: DomainFailure) {
        match *self {}
    }

    pub(crate) fn remnants(&self) -> Vec<crate::protocol::probe::RemnantRow> {
        match *self {}
    }
}

#[cfg(all(test, target_os = "linux"))]
#[allow(clippy::disallowed_methods, reason = "test code")]
pub(crate) mod tests;
