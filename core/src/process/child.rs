//! Spawned children and reaper registration.

use super::outcome::WaitOutcome;
use super::reaper::{Watch, watch};
use crate::process::site::Silent;
use crate::site::site;

// `Child::wait` and `try_wait` omit `WUNTRACED`, so they cannot report a stop.

/// A spawned child.
///
/// Use [`Self::into_watch`] to register it with the reaper or [`Self::reap`]
/// to wait after a confirmed kill.
pub struct ChildHandle {
    repr: ChildRepr,
    /// What will tell of a supervised program's end, and the program's pid.
    #[cfg(unix)]
    pub(super) supervisor: Option<(super::report::ReportReader, u32)>,
}

enum ChildRepr {
    #[cfg_attr(not(unix), allow(dead_code))]
    Std(std::process::Child),
    #[cfg(windows)]
    RawWindows(crate::process::launch::RawChild),
}

impl ChildHandle {
    #[cfg_attr(not(unix), allow(dead_code))]
    pub(crate) fn from_std(child: std::process::Child) -> Self {
        Self {
            repr: ChildRepr::Std(child),
            #[cfg(unix)]
            supervisor: None,
        }
    }

    #[cfg(windows)]
    pub(crate) fn from_windows_raw(child: crate::process::launch::RawChild) -> Self {
        Self {
            repr: ChildRepr::RawWindows(child),
        }
    }

    /// The program's pid: this child's own, unless it supervises.
    #[cfg(target_os = "macos")]
    pub(crate) fn program(&self) -> u32 {
        (self.supervisor.as_ref()).map_or_else(|| self.id(), |(_, program)| *program)
    }

    /// What the dead launcher left on its piped stderr, never waiting for
    /// more; `None` where it is not piped or said nothing.
    #[cfg(unix)]
    pub(crate) fn stderr_said(&mut self) -> Option<String> {
        let ChildRepr::Std(child) = &mut self.repr;
        pipe_said(child.stderr.take()?)
    }

    pub fn id(&self) -> u32 {
        match &self.repr {
            ChildRepr::Std(child) => child.id(),
            #[cfg(windows)]
            ChildRepr::RawWindows(child) => child.id(),
        }
    }

    /// # Errors
    /// Returns `Err` if the platform kill — SIGKILL on Unix,
    /// `TerminateProcess` on Windows — fails.
    pub(crate) fn kill(&mut self) -> std::io::Result<()> {
        match &mut self.repr {
            ChildRepr::Std(child) => child.kill(),
            #[cfg(windows)]
            ChildRepr::RawWindows(child) => child.kill(),
        }
    }

    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn take_stdout(&mut self) -> Option<Box<dyn std::io::Read + Send>> {
        match &mut self.repr {
            ChildRepr::Std(child) => child
                .stdout
                .take()
                .map(|stdout| Box::new(stdout) as Box<dyn std::io::Read + Send>),
            #[cfg(windows)]
            ChildRepr::RawWindows(child) => child.take_stdout(),
        }
    }

    #[cfg(test)]
    pub(crate) fn take_stderr(&mut self) -> Option<Box<dyn std::io::Read + Send>> {
        match &mut self.repr {
            ChildRepr::Std(child) => child
                .stderr
                .take()
                .map(|stderr| Box::new(stderr) as Box<dyn std::io::Read + Send>),
            #[cfg(windows)]
            ChildRepr::RawWindows(child) => child.take_stderr(),
        }
    }

    /// The group this child leads, if any.
    #[cfg(windows)]
    pub(crate) fn group(&self) -> Option<crate::process::GroupHandle> {
        match &self.repr {
            ChildRepr::Std(_) => None,
            ChildRepr::RawWindows(child) => child.group(),
        }
    }

    /// The group this child leads, where it leads one. Every reap takes the
    /// handle mutably or whole, so the borrow keeps the pid this child's; on
    /// Windows it is a label alone.
    pub(crate) fn leader_group(&self) -> crate::process::LeaderGroup<'_> {
        crate::process::LeaderGroup::pinned(crate::process::Pgid::of_child(self.id()), self)
    }

    #[cfg(all(windows, test))]
    pub(crate) fn raw_process_handle(&self) -> windows_sys::Win32::Foundation::HANDLE {
        match &self.repr {
            ChildRepr::Std(child) => {
                use std::os::windows::io::AsRawHandle;
                child.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE
            }
            ChildRepr::RawWindows(child) => child.raw_process_handle(),
        }
    }

    /// Block until a killed child is reaped. SIGKILL also terminates a stopped child.
    ///
    /// # Errors
    /// Returns `Err` if the wait fails.
    pub(crate) fn reap(&mut self) -> std::io::Result<std::process::ExitStatus> {
        match &mut self.repr {
            ChildRepr::Std(child) => site!(Silent::ChildReap, child => wait()),
            #[cfg(windows)]
            ChildRepr::RawWindows(child) => child.reap(),
        }
    }

    /// Transfer wait ownership to a [`Watch`]. Take the stdio ends first.
    /// For a supervised launch the outcome describes the payload.
    pub(crate) fn into_watch<E: Send + 'static>(
        self,
        tx: std::sync::mpsc::Sender<E>,
        f: impl FnOnce(WaitOutcome) -> E + Send + 'static,
    ) -> Watch {
        #[cfg(unix)]
        {
            let pid = self.id();
            let supervisor = self.supervisor;
            let f = move |outcome| {
                f(supervisor.map_or(outcome, |(report, program)| report.amend(program, outcome)))
            };
            let watch = watch(pid, tx, f);
            // Dropping a `std::process::Child` neither kills nor reaps.
            drop(self.repr);
            watch
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::OwnedHandle;
            let group = self.group();
            let (process, confined) = match self.repr {
                ChildRepr::Std(child) => (OwnedHandle::from(child), None),
                ChildRepr::RawWindows(child) => child.into_process(),
            };
            watch(process, group, confined, tx, f)
        }
    }
}

/// Read a dead launcher's diagnostics without waiting for a descendant.
#[cfg(unix)]
fn pipe_said(pipe: impl std::io::Read + std::os::fd::AsFd) -> Option<String> {
    use std::io::Read;
    rustix::fs::fcntl_setfl(&pipe, rustix::fs::OFlags::NONBLOCK).ok()?;
    let mut said = Vec::new();
    let _ = pipe.take(4096).read_to_end(&mut said);
    let said = String::from_utf8_lossy(&said).trim().to_owned();
    (!said.is_empty()).then_some(said)
}
