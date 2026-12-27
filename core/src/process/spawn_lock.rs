//! Serializes platform-specific descriptor and handle inheritance windows.
//!
//! On Apple, pipe and socketpair creation holds the shared lock until CLOEXEC
//! is set. Process creation takes the exclusive lock for the spawn call.
//!
//! On Windows, raw launches hold the mutex until temporary inheritance flags
//! are restored. Helper-backed `Command::spawn` takes the same mutex; an
//! explicit handle list constrains the raw child only. Dependency spawns
//! outside these entry points do not participate.

use crate::process::site::Silent;
use crate::site::site;
#[cfg(windows)]
use crate::sync::LockExt as _;
#[cfg(target_vendor = "apple")]
use crate::sync::RwLockExt as _;

#[cfg(target_vendor = "apple")]
static LOCK: std::sync::RwLock<()> = std::sync::RwLock::new(());

#[cfg(windows)]
static INHERITANCE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Hold through process creation and restoration of temporary inherit flags.
#[cfg(windows)]
pub(crate) fn lock_inheritance() -> std::sync::MutexGuard<'static, ()> {
    INHERITANCE_LOCK.lock_ignore_poison()
}

/// Create a close-on-exec pipe. On Apple, hold the shared spawn lock until CLOEXEC.
///
/// # Errors
/// Returns the pipe's own creation error.
pub fn cloexec_pipe() -> std::io::Result<(os_pipe::PipeReader, os_pipe::PipeWriter)> {
    #[cfg(target_vendor = "apple")]
    let _guard = LOCK.read_ignore_poison();
    site!(Silent::CloexecPipe, os_pipe::pipe())
}

/// Create a close-on-exec socketpair. On Apple, hold the shared spawn lock until CLOEXEC.
///
/// # Errors
/// Returns the socketpair's own creation error.
#[cfg(unix)]
pub fn cloexec_socketpair() -> std::io::Result<(
    std::os::unix::net::UnixStream,
    std::os::unix::net::UnixStream,
)> {
    #[cfg(target_vendor = "apple")]
    let _guard = LOCK.read_ignore_poison();
    site!(
        Silent::CloexecSocketpair,
        std::os::unix::net::UnixStream::pair()
    )
}

/// Spawn with the platform's inheritance lock. Wait outside the lock;
/// see [`output`] and [`status`].
///
/// # Errors
/// Returns `Command::spawn`'s own error.
pub fn spawn(cmd: &mut std::process::Command) -> std::io::Result<std::process::Child> {
    while_text_busy(|| {
        #[cfg(target_vendor = "apple")]
        let _guard = LOCK.write_ignore_poison();
        #[cfg(all(test, windows))]
        test_phase::pause();
        #[cfg(windows)]
        let _guard = lock_inheritance();
        site!(Silent::ForkSpawn, &mut *cmd => spawn())
    })
}

/// Try `start` again, for some 100 ms, while its program's file is open for
/// writing: a child forked by another thread holds a copy of every descriptor
/// until its own `execve`, that of a script just written included.
pub(crate) fn while_text_busy<T>(
    mut start: impl FnMut() -> std::io::Result<T>,
) -> std::io::Result<T> {
    for pause in [1, 2, 4, 8, 16, 32, 64] {
        match start() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(std::time::Duration::from_millis(pause));
            }
            settled => return settled,
        }
    }
    start()
}

/// Wait for `child` to finish, resuming any stop on Unix so a stopped child
/// never hangs the caller.
///
/// # Errors
/// Returns the platform wait error.
///
/// # Panics
/// The child has no positive pid, which no spawn gives.
pub fn wait(child: std::process::Child) -> std::io::Result<std::process::ExitStatus> {
    #[cfg(unix)]
    {
        let pid = i32::try_from(child.id())
            .ok()
            .and_then(rustix::process::Pid::from_raw)
            .expect("spawned child has a positive pid");
        let status = super::fork::reap(pid);
        // Consume `child` by value so a reaped pid can never be waited twice.
        drop(child);
        status
    }
    #[cfg(not(unix))]
    {
        let mut child = child;
        site!(Silent::StatusWait, &mut child => wait())
    }
}

#[cfg(unix)]
fn drain_pipe(pipe: Option<impl std::io::Read>) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    if let Some(mut pipe) = pipe {
        std::io::Read::read_to_end(&mut pipe, &mut buf)?;
    }
    Ok(buf)
}

/// Drain stdout and stderr concurrently with [`wait`] so neither a full pipe
/// nor a stopped child holding its pipes open can deadlock.
#[cfg(unix)]
fn wait_with_output(mut child: std::process::Child) -> std::io::Result<std::process::Output> {
    fn join<T>(handle: std::thread::ScopedJoinHandle<'_, T>) -> T {
        match handle.join() {
            Ok(value) => value,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }
    drop(child.stdin.take());
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (status, stdout, stderr) = std::thread::scope(|scope| {
        let out = scope.spawn(move || drain_pipe(stdout));
        let err = scope.spawn(move || drain_pipe(stderr));
        let status = wait(child);
        (status, join(out), join(err))
    });
    Ok(std::process::Output {
        status: status?,
        stdout: stdout?,
        stderr: stderr?,
    })
}

/// `Command::output`, with the wait for exit outside the fork lock: stdout
/// and stderr captured, stdin closed, as `output` itself sets them up.
///
/// # Errors
/// Returns `spawn`'s error, or the child's own wait error.
pub fn output(cmd: &mut std::process::Command) -> std::io::Result<std::process::Output> {
    use std::process::Stdio;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = spawn(cmd)?;
    #[cfg(unix)]
    {
        wait_with_output(child)
    }
    #[cfg(not(unix))]
    {
        child.wait_with_output()
    }
}

/// `Command::status`, with the wait for exit outside the fork lock.
///
/// # Errors
/// Returns `spawn`'s error, or the child's own wait error.
pub fn status(cmd: &mut std::process::Command) -> std::io::Result<std::process::ExitStatus> {
    wait(spawn(cmd)?)
}

/// A thread-local, one-shot barrier at the two real inheritance entries.
#[cfg(all(test, windows))]
pub(crate) mod test_phase {
    use std::cell::RefCell;
    use std::sync::mpsc::{Receiver, Sender};

    thread_local! {
        static PHASE: RefCell<Option<(Sender<()>, Receiver<()>)>> = const { RefCell::new(None) };
    }

    pub(crate) fn install(reached: Sender<()>, release: Receiver<()>) {
        PHASE.with(|phase| *phase.borrow_mut() = Some((reached, release)));
    }

    pub(crate) fn pause() {
        if let Some((reached, release)) = PHASE.with(|phase| phase.borrow_mut().take()) {
            reached.send(()).expect("phase observer alive");
            release
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("release inheritance phase");
        }
    }
}

#[cfg(all(test, unix))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use rustix::io::{FdFlags, fcntl_getfd};
    use std::process::{Command, Stdio};

    fn cloexec(fd: impl std::os::fd::AsFd) -> bool {
        fcntl_getfd(fd).expect("fcntl").contains(FdFlags::CLOEXEC)
    }

    #[test]
    fn pipe_ends_are_cloexec() {
        let (r, w) = cloexec_pipe().expect("pipe");
        assert!(cloexec(&r) && cloexec(&w));
    }

    #[test]
    fn socketpair_ends_are_cloexec() {
        let (a, b) = cloexec_socketpair().expect("socketpair");
        assert!(cloexec(&a) && cloexec(&b));
    }

    /// Streams preset to something else are overridden; `-ef` tells fd 0 is
    /// `/dev/null`, not the piped stdin it was given.
    #[test]
    fn output_nulls_stdin_and_captures_both_streams() {
        let out = output(
            Command::new("sh")
                .args([
                    "-c",
                    "[ /dev/stdin -ef /dev/null ] && echo out; echo err >&2",
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit()),
        )
        .expect("output");
        assert_eq!(out.stdout, b"out\n");
        assert_eq!(out.stderr, b"err\n");
    }

    #[test]
    fn stopped_children_are_resumed_by_status_and_output() {
        let st = status(Command::new("/bin/sh").args(["-c", "kill -STOP $$"])).expect("status");
        assert!(st.success(), "{st:?}");

        let out =
            output(Command::new("/bin/sh").args(["-c", "kill -STOP $$; echo out; echo err >&2"]))
                .expect("output");
        assert!(out.status.success(), "{:?}", out.status);
        assert_eq!(out.stdout, b"out\n");
        assert_eq!(out.stderr, b"err\n");
    }
}
