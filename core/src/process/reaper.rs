//! Deliver child exits to subscribers. On Unix, the reaper resumes stopped
//! children with SIGCONT and observes exits with `WNOWAIT`. A [`Watch`] pins
//! the child's identity until reap or drop: an unreaped pid on Unix or an
//! open process handle on Windows.

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::Watch;
#[cfg(unix)]
pub(super) use unix::watch;
#[cfg(unix)]
pub(crate) use unix::{ensure_installed, kick};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::Watch;
#[cfg(windows)]
pub(super) use windows::watch;

/// Scan forwarders directly on Windows: console handlers run on ordinary threads.
#[cfg(windows)]
pub(crate) fn kick() {
    super::cancel::scan_ambient();
}
