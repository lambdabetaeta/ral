//! Pipe probes and cancellation points. Unix polls a descriptor in slices; a
//! call that blocks all the same is cut by a watcher thread, so that its caller
//! asks its scope.

use crate::process::{POLL_SLICE, Scope};
use crate::sync::LockExt as _;
use std::io;
#[cfg(windows)]
use std::os::windows::io::OwnedHandle as Thread;
use std::sync::{Arc, Mutex, OnceLock, Weak};
#[cfg(unix)]
use {
    rustix::event::{PollFd, PollFlags, Timespec, poll},
    rustix::io::Errno,
    std::os::fd::AsFd,
    std::os::unix::thread::RawPthread as Thread,
    std::time::Instant,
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

/// A thread's call in flight, and how to cut it.
struct Interrupter {
    thread: Thread,
    call: Mutex<Option<Call>>,
}

struct Call {
    scope: Scope,
    /// By an earlier sweep: a ready call under a stop has a slice to land.
    seen: bool,
}

thread_local! {
    static MINE: Arc<Interrupter> = Interrupter::here();
}

/// Each thread's, while it lives.
static ALL: Mutex<Vec<Weak<Interrupter>>> = Mutex::new(Vec::new());

static WATCHER: OnceLock<std::thread::Thread> = OnceLock::new();

impl Interrupter {
    /// The calling thread's, known to the watcher.
    fn here() -> Arc<Self> {
        #[cfg(unix)]
        let thread = {
            let mut cuts = nix::sys::signal::SigSet::empty();
            cuts.add(nix::sys::signal::Signal::SIGURG);
            cuts.thread_unblock().expect("SIGURG can be unblocked");
            // SAFETY: no precondition.
            unsafe { libc::pthread_self() as Thread }
        };
        #[cfg(windows)]
        let thread = {
            use std::os::windows::io::BorrowedHandle;
            use windows_sys::Win32::System::Threading::GetCurrentThread;
            // SAFETY: the pseudo handle names this thread while it is borrowed.
            unsafe { BorrowedHandle::borrow_raw(GetCurrentThread()) }
                .try_clone_to_owned()
                .expect("a thread can duplicate its own handle")
        };
        let here = Arc::new(Self {
            thread,
            call: Mutex::default(),
        });
        ALL.lock_ignore_poison().push(Arc::downgrade(&here));
        here
    }

    fn cut(&self) {
        #[cfg(unix)]
        crate::process::cut_system_call(self.thread);
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle as _;
            // SAFETY: the handle is this value's own.
            unsafe {
                windows_sys::Win32::System::IO::CancelSynchronousIo(self.thread.as_raw_handle())
            };
        }
    }
}

/// Start the watcher, once for the process; a refusal is tried again on the next
/// call.
///
/// # Errors
/// The system refused the thread, or the handler for the signal that cuts.
pub(crate) fn start() -> io::Result<()> {
    static STARTING: Mutex<()> = Mutex::new(());
    let _one = STARTING.lock_ignore_poison();
    if WATCHER.get().is_none() {
        #[cfg(unix)]
        crate::process::install(libc::SIGURG, crate::process::Disposition::Absorb)?;
        let watcher = std::thread::Builder::new()
            .name("ral-watcher".into())
            .spawn(watch)?;
        WATCHER.get_or_init(|| watcher.thread().clone());
    }
    Ok(())
}

/// Sleeping after a park too, a stream of short calls wakes it once a slice.
fn watch() {
    loop {
        if !sweep() {
            std::thread::park();
        }
        std::thread::sleep(POLL_SLICE);
    }
}

/// Cut each call that a stop finds in flight; whether any call was.
fn sweep() -> bool {
    // No thread's first call waits for a cut.
    let live: Vec<_> = {
        let mut all = ALL.lock_ignore_poison();
        all.retain(|one| one.strong_count() > 0);
        all.iter().filter_map(Weak::upgrade).collect()
    };
    let mut found = false;
    for interrupter in live {
        // Held over the cut: `CancelSynchronousIo`, at least, returns only once
        // its thread has no request in flight, and [`blocking`] ends none meanwhile.
        // So the thread is alive, and no later call is hit.
        if let Some(call) = interrupter.call.lock_ignore_poison().as_mut() {
            if call.seen && call.scope.is_cancelled() {
                interrupter.cut();
            }
            call.seen = true;
            found = true;
        }
    }
    found
}

/// Takes the call out, a panic's unwinding included.
struct InFlight<'a>(&'a Interrupter);

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        *self.0.call.lock_ignore_poison() = None;
    }
}

/// Make one system call that may block, and that a stop on `scope` cuts, as
/// [`was_cut`] tells. It is not nested.
pub(crate) fn blocking<T>(scope: &Scope, call: impl FnOnce() -> T) -> T {
    MINE.with(|mine| {
        let outer = mine.call.lock_ignore_poison().replace(Call {
            scope: scope.clone(),
            seen: false,
        });
        debug_assert!(outer.is_none(), "`blocking` is not nested");
        let _in_flight = InFlight(mine);
        if let Some(watcher) = WATCHER.get() {
            watcher.unpark();
        }
        call()
    })
}

/// Whether [`blocking`]'s call was cut. A cut pipe read consumes no bytes; on
/// Windows a cut write may have delivered an unreported prefix.
pub(crate) fn was_cut(e: &io::Error) -> bool {
    #[cfg(unix)]
    {
        e.kind() == io::ErrorKind::Interrupted
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::ERROR_OPERATION_ABORTED;
        e.raw_os_error() == Some(ERROR_OPERATION_ABORTED.cast_signed())
    }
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

#[cfg(test)]
mod blocking_tests {
    use super::{blocking, start, was_cut};
    use crate::process::{CancelCause, SessionScope, cloexec_pipe};
    use std::io::{Read as _, Write as _};

    /// Read after read, so each cut must leave the watcher free for the next.
    #[test]
    fn a_thread_nobody_prepared_is_stopped() {
        start().expect("the watcher");
        let (mut idle, _keep_open) = cloexec_pipe().expect("a pipe");
        let scope = SessionScope::default().child();
        let (read, reads) = std::sync::mpsc::channel();
        let reading = scope.clone();
        std::thread::spawn(move || {
            for _ in 0..20 {
                let _ = read.send(blocking(&reading, || idle.read(&mut [0])));
            }
        });
        scope.cancel(CancelCause::Interrupted);
        for _ in 0..20 {
            let read = reads.recv_timeout(crate::test_helper::NEVER_RETURNS);
            let error = read
                .expect("the read is cut")
                .expect_err("the pipe is idle");
            assert!(was_cut(&error), "{error}");
        }
    }

    #[test]
    fn a_ready_write_under_a_stop_lands() {
        start().expect("the watcher");
        let (mut reader, writer) = cloexec_pipe().expect("a pipe");
        let scope = SessionScope::default().child();
        scope.cancel(CancelCause::Interrupted);
        for _ in 0..10_000 {
            let written = blocking(&scope, || (&writer).write(b"x"));
            assert_eq!(written.expect("there is room"), 1);
            reader.read_exact(&mut [0]).expect("make room");
        }
    }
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
