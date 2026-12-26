//! A standard stream pointed at a file for a while.

use crate::app::STDERR_LOG;
use ral_core::own::OwnDir;
use std::fs::File;
use std::io;
use std::process::Stdio;

/// Send fd 2 to `stderr.log` in `dir`.
pub(crate) fn stderr_to(dir: &OwnDir) -> io::Result<StderrRedirect> {
    redirect_stderr_to_file(|| dir.append(STDERR_LOG).map_err(io::Error::from))
}

/// fd 2 aliased to a log until drop restores the saved original.  The saved
/// original is cloexec so it never leaks into a child; the redirect itself is
/// inherited on purpose, so a re-execed sandbox helper's traces join the log.
#[cfg(unix)]
pub(crate) struct StderrRedirect {
    saved: std::os::fd::OwnedFd,
}

/// Capture fd 2, then open the log with `open_log` and alias it onto fd 2.
#[cfg(unix)]
fn redirect_stderr_to_file(
    open_log: impl FnOnce() -> io::Result<File>,
) -> io::Result<StderrRedirect> {
    let saved =
        rustix::io::fcntl_dupfd_cloexec(rustix::stdio::stderr(), 0).map_err(io::Error::from)?;
    let log = open_log()?;
    rustix::stdio::dup2_stderr(&log).map_err(io::Error::from)?;
    Ok(StderrRedirect { saved })
}

#[cfg(unix)]
impl StderrRedirect {
    /// Let the original go, so that whoever waits for its end is not held up:
    /// from now on the log is what a drop restores.
    pub(crate) fn keep(&mut self) -> io::Result<()> {
        self.saved = rustix::io::fcntl_dupfd_cloexec(rustix::stdio::stderr(), 0)?;
        Ok(())
    }

    /// A fresh cloexec duplicate of the saved original, for one child.
    pub(crate) fn editor_stderr(&self) -> io::Result<Stdio> {
        rustix::io::fcntl_dupfd_cloexec(&self.saved, 0)
            .map(Stdio::from)
            .map_err(io::Error::from)
    }
}

/// Best-effort: a failure inside the TUI's drop has nowhere useful to surface.
#[cfg(unix)]
impl Drop for StderrRedirect {
    fn drop(&mut self) {
        let _ = rustix::stdio::dup2_stderr(&self.saved);
    }
}

/// Windows has no single fd table to `dup2` onto, so both stderr slots are
/// redirected: `STD_ERROR_HANDLE`, which `std::io::stderr` reads on every write
/// and `Stdio::inherit()` children receive, and CRT fd 2, which linked C uses.
///
/// `SetStdHandle` stores `log` without owning it, so the redirect owns `log`
/// until its drop has restored the slot.
#[cfg(windows)]
pub(crate) struct StderrRedirect {
    /// `None` when the original slot was absent or stale.
    saved_std: Option<std::os::windows::io::OwnedHandle>,
    saved_crt_fd: libc::c_int,
    log: std::os::windows::io::OwnedHandle,
}

/// Capture both slots, then open the log with `open_log` and redirect them.
/// Capture comes first: even the log's open could reuse a stale handle value.
#[cfg(windows)]
fn redirect_stderr_to_file(
    open_log: impl FnOnce() -> io::Result<File>,
) -> io::Result<StderrRedirect> {
    use std::os::windows::io::{AsRawHandle as _, IntoRawHandle as _, OwnedHandle};
    use windows_sys::Win32::System::Console::{STD_ERROR_HANDLE, SetStdHandle};

    let saved_std = snapshot_std_stderr()?;
    let log = OwnedHandle::from(open_log()?);
    // `_open_osfhandle` gives its handle to the fd it creates; closing that fd
    // must not close the handle `SetStdHandle` holds.
    let crt_handle = log.try_clone()?;
    // SAFETY: `crt_handle` is live; the CRT adopts it only on success.
    // `O_BINARY` stops the CRT rewriting `\n` against Rust's raw writes.
    let crt_fd = unsafe {
        libc::open_osfhandle(
            crt_handle.as_raw_handle() as isize,
            libc::O_APPEND | libc::O_BINARY,
        )
    };
    if crt_fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let _adopted_by_crt = crt_handle.into_raw_handle();

    // SAFETY: fd 2 is always a valid CRT fd in a normal process.
    let saved_crt_fd = unsafe { libc::dup(2) };
    if saved_crt_fd < 0 {
        let e = io::Error::last_os_error();
        // SAFETY: `crt_fd` is this call's own.
        unsafe { libc::close(crt_fd) };
        return Err(e);
    }
    // SAFETY: both fds are live; the CRT analogue of Unix's `dup2_stderr`.
    let r = unsafe { libc::dup2(crt_fd, 2) };
    let e = (r < 0).then(io::Error::last_os_error);
    // SAFETY: `crt_fd` is this call's own; on success fd 2 holds a duplicate.
    unsafe { libc::close(crt_fd) };
    if let Some(e) = e {
        // SAFETY: `saved_crt_fd` is this call's own.
        unsafe { libc::close(saved_crt_fd) };
        return Err(e);
    }

    let redirect = StderrRedirect {
        saved_std,
        saved_crt_fd,
        log,
    };
    // SAFETY: `redirect.log` stays open until the slot is restored.
    if unsafe { SetStdHandle(STD_ERROR_HANDLE, redirect.log.as_raw_handle()) } == 0 {
        // Dropping `redirect` undoes the CRT redirect.
        return Err(io::Error::last_os_error());
    }
    Ok(redirect)
}

/// An owned noninheritable duplicate of `STD_ERROR_HANDLE`, or `None` when the
/// slot is absent or stale.
#[cfg(windows)]
fn snapshot_std_stderr() -> io::Result<Option<std::os::windows::io::OwnedHandle>> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{
        DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_INVALID_HANDLE, FALSE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    // SAFETY: reading the standard-handle slot does not dereference its value.
    let original = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
    if original.is_null() || original == INVALID_HANDLE_VALUE {
        return Ok(None);
    }
    let mut duplicate = std::ptr::null_mut();
    // SAFETY: DuplicateHandle validates even a stale original; only success
    // creates an owned handle. Neither handle is made inheritable here.
    let ok = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            original,
            GetCurrentProcess(),
            &raw mut duplicate,
            0,
            FALSE,
            DUPLICATE_SAME_ACCESS,
        )
    };
    if ok == 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_INVALID_HANDLE.cast_signed()) {
            return Ok(None);
        }
        return Err(io::Error::new(
            error.kind(),
            format!("could not save pre-TUI stderr: {error}"),
        ));
    }
    // SAFETY: DuplicateHandle succeeded; this new noninheritable handle is ours.
    Ok(Some(unsafe { OwnedHandle::from_raw_handle(duplicate) }))
}

#[cfg(windows)]
impl StderrRedirect {
    /// A fresh duplicate of the saved original for one child, or discard when
    /// there was none.
    pub(crate) fn editor_stderr(&self) -> io::Result<Stdio> {
        self.saved_std
            .as_ref()
            .map_or_else(|| Ok(Stdio::null()), |h| h.try_clone().map(Stdio::from))
    }
}

/// Best-effort: a failure inside the TUI's drop has nowhere useful to surface.
#[cfg(windows)]
impl Drop for StderrRedirect {
    fn drop(&mut self) {
        use std::os::windows::io::IntoRawHandle;
        use windows_sys::Win32::System::Console::{STD_ERROR_HANDLE, SetStdHandle};

        // SAFETY: `saved_crt_fd` is this redirect's own `_dup` of fd 2.
        unsafe {
            libc::dup2(self.saved_crt_fd, 2);
            libc::close(self.saved_crt_fd);
        }
        // After `_dup2`, which also rewrites the slot. `SetStdHandle` does not
        // take ownership, so the snapshot is leaked into the slot.
        let saved = self
            .saved_std
            .take()
            .map_or(std::ptr::null_mut(), IntoRawHandle::into_raw_handle);
        // SAFETY: `saved` is null or a live handle nothing else owns.
        unsafe { SetStdHandle(STD_ERROR_HANDLE, saved) };
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
