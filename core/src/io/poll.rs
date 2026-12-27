//! Pipe probes and cancellation points. Unix polls the descriptor in
//! slices; on Windows another thread interrupts the call so it checks its scope.

use crate::process::Scope;
use std::io;
#[cfg(unix)]
use {
    crate::process::POLL_SLICE,
    rustix::event::{PollFd, PollFlags, Timespec, poll},
    rustix::io::Errno,
    std::os::fd::AsFd,
    std::time::Instant,
};
#[cfg(windows)]
use {
    crate::sync::LockExt as _,
    std::cell::OnceCell,
    std::sync::{Arc, Mutex},
};

/// Count unread pipe bytes, including those queued after the last writer closed.
#[cfg(unix)]
pub(crate) fn pending_bytes(reader: &os_pipe::PipeReader) -> io::Result<u64> {
    rustix::io::ioctl_fionread(reader).map_err(Into::into)
}

/// Count unread pipe bytes, including those queued after the last writer closed.
#[cfg(windows)]
pub(crate) fn pending_bytes(reader: &os_pipe::PipeReader) -> io::Result<u64> {
    use std::os::windows::io::AsRawHandle;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::{ERROR_BROKEN_PIPE, ERROR_PIPE_NOT_CONNECTED};
    use windows_sys::Win32::System::Pipes::PeekNamedPipe;

    let mut available = 0;
    // SAFETY: `reader` keeps the handle open; only `available` is an output.
    let ok = unsafe {
        PeekNamedPipe(
            reader.as_raw_handle().cast(),
            null_mut(),
            0,
            null_mut(),
            &raw mut available,
            null_mut(),
        )
    };
    if ok != 0 {
        return Ok(u64::from(available));
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error().map(i32::cast_unsigned) {
        Some(ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED) => Ok(0),
        _ => Err(error),
    }
}

/// Whether the pipe or socket on fd 1 has lost its reader, or the terminal there has closed.
/// Windows cannot ask.
pub fn stdout_abandoned() -> bool {
    #[cfg(unix)]
    {
        // Darwin reports a hang-up only to a caller that asks to write.
        let mut fds = [PollFd::from_borrowed_fd(
            rustix::stdio::stdout(),
            PollFlags::OUT,
        )];
        poll(&mut fds, Some(&Timespec::default())).is_ok()
            && fds[0].revents().intersects(PollFlags::ERR | PollFlags::HUP)
    }
    #[cfg(windows)]
    false
}

/// Wait up to `POLL_SLICE` for `events`; return `None` on timeout.
/// Retries after `EINTR` share the original deadline.
#[cfg(unix)]
pub(crate) fn poll_slice(fd: impl AsFd, events: PollFlags) -> io::Result<Option<PollFlags>> {
    let fd = fd.as_fd();
    let end = Instant::now() + POLL_SLICE;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        let timeout = Timespec::try_from(left).expect("a slice fits a timespec");
        let mut fds = [PollFd::new(&fd, events)];
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) if left.is_zero() => return Ok(None),
            Ok(0) | Err(Errno::INTR) => {}
            Ok(_) => return Ok(Some(fds[0].revents())),
            Err(e) => return Err(e.into()),
        }
    }
}

#[cfg(windows)]
thread_local! {
    static INTERRUPTER: OnceCell<Interrupter> = const { OnceCell::new() };
}

/// Aborts one thread's [`blocking`] calls. It holds the scope of the one in
/// flight, and its lock over each interrupt.
///
/// `CancelSynchronousIo` does not return while its thread has a request in
/// flight, even one issued after the call began. So [`blocking`] issues none
/// until the interrupt under way has returned. It ends none until then either,
/// so an interrupt reaches the call it was meant for or nothing.
#[cfg(windows)]
#[derive(Debug, Clone, Default)]
pub(crate) struct Interrupter(Arc<Mutex<Option<Scope>>>);

#[cfg(windows)]
impl Interrupter {
    /// Make the calling thread the one this interrupts, before it blocks.
    pub(crate) fn adopt(self) {
        INTERRUPTER
            .with(|mine| mine.set(self))
            .expect("a thread has one interrupter");
    }

    /// Abort the [`blocking`] call that `thread`, which adopted this, has in
    /// flight, if its scope makes that `due`; once: a later call needs another.
    pub(crate) fn interrupt<T>(
        &self,
        thread: &std::thread::JoinHandle<T>,
        due: impl FnOnce(&Scope) -> bool,
    ) {
        use std::os::windows::io::AsRawHandle;
        let in_flight = self.0.lock_ignore_poison();
        if in_flight.as_ref().is_some_and(due) {
            // SAFETY: a `JoinHandle` keeps its thread's handle open for its own life.
            unsafe {
                windows_sys::Win32::System::IO::CancelSynchronousIo(thread.as_raw_handle().cast())
            };
        }
    }
}

/// This thread's call in flight, as its interrupter sees it, until dropped:
/// the enclosing call's scope then stands again.
#[cfg(windows)]
struct InFlight {
    interrupter: Interrupter,
    enclosing: Option<Scope>,
}

#[cfg(windows)]
impl InFlight {
    /// `None` on a thread that nobody interrupts.
    fn under(scope: &Scope) -> Option<Self> {
        let interrupter = INTERRUPTER.with(|mine| mine.get().cloned())?;
        let enclosing = interrupter.0.lock_ignore_poison().replace(scope.clone());
        Some(Self {
            interrupter,
            enclosing,
        })
    }
}

#[cfg(windows)]
impl Drop for InFlight {
    fn drop(&mut self) {
        *self.interrupter.0.lock_ignore_poison() = self.enclosing.take();
    }
}

/// Make one call that may block, and that stops for the cause in force on
/// `scope`. No other call of a thread is ever interrupted.
#[cfg_attr(unix, allow(unused_variables, reason = "Unix waits in slices"))]
pub(crate) fn blocking<T>(scope: &Scope, call: impl FnOnce() -> T) -> T {
    #[cfg(windows)]
    let _in_flight = InFlight::under(scope);
    call()
}

/// Make an open that may wait for a FIFO's other end, on a thread of its own
/// whose system call a stop on `scope` cuts.
///
/// # Errors
/// The stop that cut it, before the open's own.
#[cfg(unix)]
pub(crate) fn open_stoppable<T: Send + 'static>(
    scope: &Scope,
    open: impl Fn() -> io::Result<T> + Send + 'static,
) -> Result<io::Result<T>, crate::process::Cancellation> {
    use std::os::unix::thread::JoinHandleExt as _;
    use std::sync::mpsc::{RecvTimeoutError, channel};
    let cut = |e: &io::Error| e.kind() == io::ErrorKind::Interrupted;
    let (ending, ended) = channel::<std::convert::Infallible>();
    let opening = std::thread::Builder::new().spawn({
        let scope = scope.clone();
        move || {
            let _ending = ending;
            loop {
                match open() {
                    Err(e) if cut(&e) && !scope.is_cancelled() => {}
                    opened => return opened,
                }
            }
        }
    });
    let opening = match opening {
        Ok(opening) => opening,
        Err(e) => return Ok(Err(e)),
    };
    while ended.recv_timeout(POLL_SLICE) == Err(RecvTimeoutError::Timeout) {
        // Again each slice: one that came before the call blocked cut nothing.
        if scope.is_cancelled() {
            crate::process::cut_system_call(opening.as_pthread_t());
        }
    }
    let opened = opening
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    if opened.as_ref().is_err_and(cut) {
        scope.poll()?;
    }
    Ok(opened)
}

/// An open does not wait here.
#[cfg(windows)]
#[allow(clippy::unnecessary_wraps, reason = "on Unix a stop cuts it")]
pub(crate) fn open_stoppable<T>(
    _: &Scope,
    open: impl Fn() -> io::Result<T>,
) -> Result<io::Result<T>, crate::process::Cancellation> {
    Ok(open())
}

/// Whether an [`Interrupter`] aborted the call. An aborted pipe read consumes no
/// bytes; an aborted write may have delivered an unreported prefix.
#[cfg(windows)]
pub(crate) fn aborted(e: &io::Error) -> bool {
    e.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_OPERATION_ABORTED.cast_signed())
}

#[cfg(test)]
mod pending_tests {
    use super::pending_bytes;
    use std::io::{Read as _, Write as _};

    #[test]
    fn a_closed_writer_leaves_queued_bytes_readable_until_eof() {
        let (mut reader, mut writer) = crate::process::cloexec_pipe().expect("a pipe");
        writer.write_all(b"prefix").expect("write prefix");
        drop(writer);

        assert_eq!(pending_bytes(&reader).expect("count queued bytes"), 6);
        let mut prefix = [0; 6];
        reader.read_exact(&mut prefix).expect("read queued bytes");
        assert_eq!(&prefix, b"prefix");
        assert_eq!(pending_bytes(&reader).expect("count at EOF"), 0);
        assert_eq!(reader.read(&mut [0]).expect("read at EOF"), 0);
    }
}

/// Unordered, the interrupts lose this within a hundred reads.
#[cfg(all(test, windows))]
#[test]
fn a_thread_that_reads_again_at_once_is_interrupted_each_time() {
    use std::io::Read as _;
    crate::isolated!(
        a_thread_that_reads_again_at_once_is_interrupted_each_time,
        || {
            let (mut idle, _keep_open) = crate::process::cloexec_pipe().expect("a pipe");
            let interrupter = Interrupter::default();
            let adopted = interrupter.clone();
            let reader = std::thread::spawn(move || {
                adopted.adopt();
                let scope = crate::process::SessionScope::default().child();
                for _ in 0..1_000 {
                    let error =
                        blocking(&scope, || idle.read(&mut [0])).expect_err("the pipe is idle");
                    assert!(aborted(&error), "unexpected read failure: {error}");
                }
            });
            while !reader.is_finished() {
                interrupter.interrupt(&reader, |_| true);
            }
            reader.join().expect("every read was aborted");
        }
    );
}

/// The scope of a call that is over names no later one, not even while the
/// thread blocks again.
#[cfg(all(test, windows))]
#[test]
fn a_call_outside_blocking_is_never_interrupted() {
    use std::io::{Read as _, Write as _};
    crate::isolated!(a_call_outside_blocking_is_never_interrupted, || {
        let (mut idle, mut writer) = crate::process::cloexec_pipe().expect("a pipe");
        let interrupter = Interrupter::default();
        let adopted = interrupter.clone();
        let (about_to_read, reading) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            adopted.adopt();
            let scope = crate::process::SessionScope::default().child();
            blocking(&scope, || ());
            about_to_read.send(()).expect("the test listens");
            idle.read(&mut [0])
        });
        reading.recv().expect("the reader starts");
        for _ in 0..20 {
            interrupter.interrupt(&reader, |_| true);
            std::thread::sleep(crate::process::POLL_SLICE);
        }
        writer.write_all(b"x").expect("write");
        let read = reader.join().unwrap().expect("nobody aborted it");
        assert_eq!(read, 1);
    });
}

#[cfg(all(test, unix))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use nix::sys::signal::{SaFlags, SigAction, SigHandler, SigSet, Signal, sigaction};
    use std::os::unix::thread::JoinHandleExt as _;
    use std::time::Duration;

    extern "C" fn nothing(_: libc::c_int) {}

    /// Signals aimed at the waiting thread, without `SA_RESTART`, for far
    /// longer than a slice: a fresh deadline per `EINTR` would outlast them.
    #[test]
    fn eintr_is_retried_against_the_slices_own_deadline() {
        // SIGURG is ignored by default, so no other test sees the handler.
        let action = SigAction::new(
            SigHandler::Handler(nothing),
            SaFlags::empty(),
            SigSet::empty(),
        );
        // SAFETY: the handler does nothing, async-signal-safely.
        unsafe { sigaction(Signal::SIGURG, &action) }.expect("install the handler");

        let (idle, _writer) = crate::process::cloexec_pipe().expect("pipe");
        let waiter = std::thread::spawn(move || {
            let begun = Instant::now();
            let verdict = poll_slice(&idle, PollFlags::IN);
            (verdict, begun.elapsed())
        });
        let barrage = Instant::now() + Duration::from_millis(500);
        while !waiter.is_finished() && Instant::now() < barrage {
            let thread = waiter.as_pthread_t() as libc::pthread_t;
            // SAFETY: the waiter is not joined yet, so its thread id is live;
            // it may have just exited, which `ESRCH` reports and we ignore.
            let _ = unsafe { libc::pthread_kill(thread, libc::SIGURG) };
            std::thread::sleep(Duration::from_millis(2));
        }
        let (verdict, elapsed) = waiter.join().expect("waiter thread");
        assert_eq!(verdict.expect("EINTR is not an error"), None);
        assert!(
            elapsed >= POLL_SLICE,
            "the slice ran its course: {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_millis(400),
            "the barrage did not renew the deadline: {elapsed:?}"
        );
    }
}
