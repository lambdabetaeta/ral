//! A standard stream pointed at a file.

use crate::app::STDERR_LOG;
use ral_core::own::OwnDir;
use std::fs::File;
use std::io;
use std::process::Stdio;

/// One of the standard streams, in the order of their fds.
#[derive(Clone, Copy)]
pub(crate) enum Standard {
    In,
    Out,
    Err,
}

/// The redirect itself is inherited on purpose, so a re-execed sandbox helper's traces join a log.
#[cfg(unix)]
impl Standard {
    /// Point the stream for good at what `open` gives, and give back what it was, which no child
    /// inherits.
    pub(crate) fn point(self, open: impl FnOnce() -> io::Result<File>) -> io::Result<Option<File>> {
        use rustix::stdio::{dup2_stderr, dup2_stdin, dup2_stdout, stderr, stdin, stdout};
        let now = match self {
            Self::In => stdin(),
            Self::Out => stdout(),
            Self::Err => stderr(),
        };
        let was = rustix::io::fcntl_dupfd_cloexec(now, 0)?;
        let to = open()?;
        match self {
            Self::In => dup2_stdin(to),
            Self::Out => dup2_stdout(to),
            Self::Err => dup2_stderr(to),
        }?;
        Ok(Some(was.into()))
    }
}

/// A stream has two slots here: its standard handle, which `std::io` reads on every use and
/// `Stdio::inherit()` children receive, and its CRT fd, which linked C uses. The CRT owns the one
/// handle in both.
#[cfg(windows)]
impl Standard {
    /// Point the stream for good at what `open` gives, and give back what it was, which no child
    /// inherits; `None` where the slot was absent or stale.
    pub(crate) fn point(self, open: impl FnOnce() -> io::Result<File>) -> io::Result<Option<File>> {
        use std::os::windows::io::{AsRawHandle as _, IntoRawHandle as _};
        use windows_sys::Win32::System::Console::SetStdHandle;

        // First: even the file's open could reuse a stale handle value.
        let was = snapshot_std(self)?;
        let to = open()?;
        // `O_BINARY` stops the CRT rewriting `\n` against Rust's raw writes.
        let flags = libc::O_APPEND | libc::O_BINARY;
        // SAFETY: the handle is live; the CRT adopts it only on success.
        let new = unsafe { libc::open_osfhandle(to.as_raw_handle() as isize, flags) };
        if new < 0 {
            return Err(io::Error::last_os_error());
        }
        let _adopted_by_crt = to.into_raw_handle();
        let fd = self as libc::c_int;
        // A closed `fd` may be the one just opened.
        if new != fd {
            // SAFETY: `new` is live; `_dup2` closes what `fd` held.
            let pointed = unsafe { libc::dup2(new, fd) };
            let failed = (pointed < 0).then(io::Error::last_os_error);
            // SAFETY: `new` is this call's own.
            unsafe { libc::close(new) };
            if let Some(why) = failed {
                return Err(why);
            }
        }
        // SAFETY: the handle is `fd`'s, which stays open.
        if unsafe { SetStdHandle(self.slot(), libc::get_osfhandle(fd) as _) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(was.map(File::from))
    }

    fn slot(self) -> windows_sys::Win32::System::Console::STD_HANDLE {
        use windows_sys::Win32::System::Console::{
            STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
        };
        match self {
            Self::In => STD_INPUT_HANDLE,
            Self::Out => STD_OUTPUT_HANDLE,
            Self::Err => STD_ERROR_HANDLE,
        }
    }
}

/// An owned noninheritable duplicate of the standard handle of `stream`, or `None` when the
/// slot is absent or stale.
#[cfg(windows)]
fn snapshot_std(stream: Standard) -> io::Result<Option<std::os::windows::io::OwnedHandle>> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{
        DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_INVALID_HANDLE, FALSE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::System::Console::GetStdHandle;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    // SAFETY: reading the standard-handle slot does not dereference its value.
    let original = unsafe { GetStdHandle(stream.slot()) };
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
            format!("could not save a standard stream: {error}"),
        ));
    }
    // SAFETY: DuplicateHandle succeeded; this new noninheritable handle is ours.
    Ok(Some(unsafe { OwnedHandle::from_raw_handle(duplicate) }))
}

/// fd 2 on a log until drop points it back; where it was nothing, the log stays.
pub(crate) struct Stderr {
    saved: Option<File>,
}

/// Send fd 2 to `stderr.log` in `dir`.
pub(crate) fn stderr_to(dir: &OwnDir) -> io::Result<Stderr> {
    Stderr::to(|| dir.append(STDERR_LOG).map_err(io::Error::from))
}

impl Stderr {
    fn to(open: impl FnOnce() -> io::Result<File>) -> io::Result<Self> {
        Standard::Err.point(open).map(|saved| Self { saved })
    }

    /// A fresh duplicate of the saved original for one child, or discard where there was none.
    pub(crate) fn editor_stderr(&self) -> io::Result<Stdio> {
        self.saved.as_ref().map_or_else(
            || Ok(Stdio::null()),
            |saved| saved.try_clone().map(Stdio::from),
        )
    }

    /// Let the original go, so that whoever waits for its end is not held up.
    pub(crate) fn keep(mut self) {
        self.saved = None;
    }
}

/// Best-effort: there is nowhere useful to report a failure inside the TUI's drop.
impl Drop for Stderr {
    fn drop(&mut self) {
        if let Some(saved) = self.saved.take() {
            let _ = Standard::Err.point(|| Ok(saved));
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
