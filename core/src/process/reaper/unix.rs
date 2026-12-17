//! Unix reaper: one `SIGCHLD` handler, one self-pipe, one thread.
//!
//! The handler does a single async-signal-safe `write` and nothing else; the
//! reaper thread blocks reading the pipe and, per wake, scans every watched
//! pid with two `waitid` calls:
//!
//! 1. `WSTOPPED | WNOHANG` — a stop is *consumed* and answered with
//!    `SIGCONT` (to the child's foreign process group and `pid`) on the spot,
//!    or it would be re-reported on every wake.  A stop never reaches a
//!    subscriber.
//! 2. `WEXITED | WNOHANG | WNOWAIT` — an exit is posted once and the pid
//!    marked; the zombie is left for [`Watch::reap`], or the pid would be
//!    free for reuse while its owner may still signal it.
//!
//! A child exiting between the two calls is caught on the next `SIGCHLD`,
//! which its own exit raises.  No signal-mask discipline is needed: the
//! handler coexists with `std::process`, the test harness's own threads, and
//! children ral never registers (`Command::output()`, tests) — `waitid` is
//! never called on a pid that was not `watch`ed.

use std::collections::HashMap;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Mutex, OnceLock};

use nix::sys::signal::{SaFlags, SigAction, SigHandler, SigSet, Signal as NixSignal, sigaction};
use rustix::process::{Pid as RawPid, WaitId, WaitIdOptions, WaitIdStatus};

use crate::process::outcome::{Signal, WaitOutcome};
use crate::process::site::Silent;
use crate::process::{LeaderGroup, Pgid, cloexec_pipe};
use crate::site::site;
use crate::sync::LockExt as _;

struct Entry {
    /// `None` once the exit has been posted — the `Option` *is* the
    /// "already exited, awaiting reap" mark, so no separate flag is needed.
    poster: Option<Box<dyn FnOnce(WaitOutcome) + Send>>,
}

static SUBS: OnceLock<Mutex<HashMap<u32, Entry>>> = OnceLock::new();
static WAKE_WRITE_FD: AtomicI32 = AtomicI32::new(-1);

/// Idempotent: the first call installs the handler, the self-pipe, and the
/// reaper thread. Called both from `watch` (so standalone use, including
/// tests, needs no wiring) and from `install_handlers` (so the handler is
/// armed at startup, ahead of any subscriber).
pub(crate) fn ensure_installed() {
    subs();
}

fn subs() -> &'static Mutex<HashMap<u32, Entry>> {
    SUBS.get_or_init(|| {
        let (reader, writer) = cloexec_pipe().expect("create reaper self-pipe");
        // Nonblocking write end: a full pipe means a wake is already pending
        // and unread, so the handler drops the byte instead of blocking.
        rustix::fs::fcntl_setfl(&writer, rustix::fs::OFlags::NONBLOCK)
            .expect("set reaper pipe write end nonblocking");
        WAKE_WRITE_FD.store(writer.as_raw_fd(), Ordering::Release);
        // Leaked deliberately: the self-pipe lives for the process, like the
        // handler itself — there is no shutdown path.
        std::mem::forget(writer);
        install_sigchld();
        spawn_reaper_thread(reader);
        Mutex::new(HashMap::new())
    })
}

fn install_sigchld() {
    let action = SigAction::new(
        SigHandler::Handler(sigchld_handler),
        SaFlags::empty(),
        SigSet::empty(),
    );
    // SA_NOCLDSTOP absent: a stop must reach the handler too.  SA_RESTART
    // absent as in every ral disposition: a cut call retries `EINTR` itself.
    unsafe { sigaction(NixSignal::SIGCHLD, &action) }.expect("install SIGCHLD handler");
}

/// Async-signal-safe: one relaxed load and one `write(2)`, ignoring both the
/// fd not yet being set and the write's own result.
fn wake() {
    let fd = WAKE_WRITE_FD.load(Ordering::Relaxed);
    if fd >= 0 {
        let byte: u8 = 0;
        unsafe {
            libc::write(fd, std::ptr::addr_of!(byte).cast(), 1);
        }
    }
}

extern "C" fn sigchld_handler(_sig: libc::c_int) {
    wake();
}

/// Wake the reaper thread without a `SIGCHLD`: the same async-signal-safe
/// `write` the handler does, so an ambient cause raised from a signal handler
/// is forwarded from the reaper thread without locking here.
pub(crate) fn kick() {
    wake();
}

fn spawn_reaper_thread(reader: os_pipe::PipeReader) {
    std::thread::Builder::new()
        .name("ral-reaper".into())
        .spawn(move || run_with_restart(reader))
        .expect("spawn reaper thread");
}

/// Restart the loop after a panic: a bug in one scan must not silently stop
/// reaping every other watched pid.  A failed wake read cannot be survived.
fn run_with_restart(mut reader: os_pipe::PipeReader) -> ! {
    let failure = loop {
        let run = std::panic::AssertUnwindSafe(|| reaper_loop(&mut reader));
        if let Ok(failure) = std::panic::catch_unwind(run) {
            break failure;
        }
    };
    crate::errln!(
        "ral: the reaper's wake pipe failed ({failure}); no child can be reaped, and \
         SIGCHLD now writes to a descriptor ral no longer owns"
    );
    site!(Silent::ReaperWakeLost, std::process::abort())
}

/// Only returns the read's failure.  The write end is leaked for the life of
/// the process, so EOF means something closed it behind the reaper's back.
fn reaper_loop(reader: &mut os_pipe::PipeReader) -> io::Error {
    let mut buf = [0u8; 64];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => return io::ErrorKind::UnexpectedEof.into(),
            Ok(_) => scan_all(),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return e,
        }
    }
}

fn scan_all() {
    let mut table = subs().lock_ignore_poison();
    for (&pid, entry) in table.iter_mut() {
        scan_one(pid, entry);
    }
    drop(table);
    // Last: a kick may have coalesced with a pid's own wake.
    crate::process::cancel::scan_ambient();
}

/// A stop or exit already pending when `pid` is registered raised its
/// `SIGCHLD` before the table knew about it, so no later wake will re-report
/// it — `watch` calls this once, synchronously, right after inserting.
fn scan_one(pid: u32, entry: &mut Entry) {
    if entry.poster.is_none() {
        return;
    }
    let Some(target) = RawPid::from_raw(pid.cast_signed()) else {
        return;
    };
    if poll_stop(target) {
        // `target` cannot be recycled: only `Watch::reap` reaps it, after
        // taking it off the table this scan holds locked.
        crate::process::fork::resume_stopped(target);
    }
    if let Some(outcome) = poll_exit(target)
        && let Some(poster) = entry.poster.take()
    {
        poster(outcome);
    }
}

fn poll_stop(target: RawPid) -> bool {
    matches!(
        rustix::process::waitid(
            WaitId::Pid(target),
            WaitIdOptions::STOPPED | WaitIdOptions::NOHANG
        ),
        Ok(Some(_))
    )
}

fn poll_exit(target: RawPid) -> Option<WaitOutcome> {
    let status = rustix::process::waitid(
        WaitId::Pid(target),
        WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
    )
    .ok()??;
    Some(outcome_from_waitid(status))
}

fn outcome_from_waitid(status: WaitIdStatus) -> WaitOutcome {
    if let Some(code) = status.exit_status() {
        // XNU's `waitid` reports all of `exit()`'s argument; `waitpid` keeps a byte.
        WaitOutcome::Exited(code & 0xff)
    } else if let Some(sig) = status.terminating_signal() {
        WaitOutcome::Signaled(Signal::new(sig))
    } else {
        // WEXITED only reports exited, killed, or dumped; the last two are
        // both `terminating_signal`, so this arm is unreachable in practice.
        WaitOutcome::Exited(1)
    }
}

// ── Public API ───────────────────────────────────────────────────────────

/// Deliver `pid`'s exit to `tx`, shaped by `f`, exactly once.
pub(crate) fn watch<E: Send + 'static>(
    pid: u32,
    tx: Sender<E>,
    f: impl FnOnce(WaitOutcome) -> E + Send + 'static,
) -> Watch {
    ensure_installed();
    let poster: Box<dyn FnOnce(WaitOutcome) + Send> = Box::new(move |outcome| {
        let _ = tx.send(f(outcome));
    });
    let mut table = subs().lock_ignore_poison();
    let entry = table.entry(pid).or_insert(Entry {
        poster: Some(poster),
    });
    // A stop or exit that raced ahead of this registration raised its
    // `SIGCHLD` before the table knew to look; catch it here rather
    // than waiting for a wake that may never come.
    scan_one(pid, entry);
    drop(table);
    Watch { pid }
}

/// A subscription on one watched pid. Dropping it unsubscribes and reaps;
/// [`Self::reap`] does the same explicitly.
#[must_use]
pub(crate) struct Watch {
    pid: u32,
}

impl Watch {
    /// The group this child leads, if any: the watch reaps only in `reap` and
    /// drop, so while it is borrowed the number names no stranger's group.
    pub(crate) fn leader_group(&self) -> LeaderGroup<'_> {
        LeaderGroup::pinned(Pgid::of_child(self.pid), self)
    }

    /// Signal the watched child — the only sanctioned way to, since a bare
    /// pid held outside a `Watch` is racy against reuse.
    pub(crate) fn signal(&self, sig: Signal) {
        unsafe { libc::kill(self.pid.cast_signed(), sig.number()) };
    }

    /// `SIGKILL` — the terminal escalation, on both platforms.
    pub(crate) fn kill(&self) {
        self.signal(crate::process::signal::KILL);
    }

    /// Unsubscribe and block for the child's exit, consuming its zombie.
    /// Every subscriber has already received the outcome through `watch`'s
    /// `f`, so this discards it.
    ///
    /// # Errors
    /// Returns `Err` if the reaping wait fails.
    pub(crate) fn reap(self) -> io::Result<()> {
        let pid = self.pid;
        std::mem::forget(self);
        finish(pid)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = finish(self.pid);
    }
}

fn finish(pid: u32) -> io::Result<()> {
    subs().lock_ignore_poison().remove(&pid);
    blocking_reap(pid)
}

/// A real, consuming wait, made only after unsubscribing so the reaper
/// thread's own `WNOWAIT` scan cannot race it for the same pid's exit status.
fn blocking_reap(pid: u32) -> io::Result<()> {
    let pid = RawPid::from_raw(pid.cast_signed())
        .ok_or_else(|| io::Error::from_raw_os_error(libc::ECHILD))?;
    crate::process::reap(pid).map(drop)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
#[allow(
    clippy::zombie_processes,
    reason = "test process scaffolding; the reaper itself reaps these children by raw pid, not through `Child`"
)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;
    use std::time::Duration;

    fn spawn_sleep(secs: &str) -> std::process::Child {
        std::process::Command::new("sleep")
            .arg(secs)
            .spawn()
            .expect("spawn sleep")
    }

    fn recv_timeout<E>(rx: &std::sync::mpsc::Receiver<E>) -> E {
        rx.recv_timeout(Duration::from_secs(5))
            .expect("event within timeout")
    }

    /// SIGCHLD cuts a blocked call rather than restarting it.
    #[test]
    fn sigchld_restarts_nothing() {
        ensure_installed();
        // SAFETY: zeroed is a valid `sigaction`, and a null action only reads.
        let mut now: libc::sigaction = unsafe { std::mem::zeroed() };
        assert_eq!(
            unsafe { libc::sigaction(libc::SIGCHLD, std::ptr::null(), &raw mut now) },
            0
        );
        assert_eq!(now.sa_flags & libc::SA_RESTART, 0);
    }

    /// A stop is answered by the reaper itself with `SIGCONT` and never
    /// reaches the subscriber: the only event this watch ever sees is the
    /// kill's own exit, proving the stop did not wedge the entry.
    #[test]
    fn a_sigstopped_watched_child_is_running_again_when_killed() {
        let child = spawn_sleep("5");
        let pid = child.id();
        let (tx, rx) = channel();
        let watch = watch(pid, tx, std::convert::identity);

        watch.signal(Signal::new(libc::SIGSTOP));
        watch.kill();
        assert!(
            !recv_timeout(&rx).is_success(),
            "SIGKILL is not a clean exit"
        );
        watch.reap().expect("reap");
    }

    /// Exit-then-`reap` pins the pid: `kill(pid, 0)` still succeeds between
    /// the posted exit and `reap`, proving the zombie is held rather than
    /// reaped by the scanner itself.
    #[test]
    fn exit_then_reap_pins_the_pid() {
        let child = spawn_sleep("0");
        let pid = child.id();
        let (tx, rx) = channel();
        let watch = watch(pid, tx, std::convert::identity);

        assert!(recv_timeout(&rx).is_success());
        assert_eq!(
            unsafe { libc::kill(pid.cast_signed(), 0) },
            0,
            "the zombie keeps the pid valid until reap"
        );
        watch.reap().expect("reap");
    }

    /// Two watches on two children interleave correctly: each receives only
    /// its own exit.
    #[test]
    fn two_watches_interleave() {
        let a = spawn_sleep("0");
        let b = spawn_sleep("0");
        let pid_a = a.id();
        let pid_b = b.id();
        let (tx_a, rx_a) = channel();
        let (tx_b, rx_b) = channel();
        let watch_a = watch(pid_a, tx_a, std::convert::identity);
        let watch_b = watch(pid_b, tx_b, std::convert::identity);

        assert!(recv_timeout(&rx_a).is_success());
        assert!(recv_timeout(&rx_b).is_success());
        watch_a.reap().expect("reap a");
        watch_b.reap().expect("reap b");
    }

    /// Stopping a watched child's own process group resumes both the leader
    /// and its grandchild without hanging.
    #[test]
    fn a_sigstopped_watched_group_resumes_leader_and_grandchild() {
        use std::os::unix::process::CommandExt as _;
        use std::process::{Command, Stdio};

        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "exec 3<&0; (echo ready; IFS= read -r _ <&3) & wait"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        // SAFETY: `setpgid` is async-signal-safe.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setpgid(0, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = cmd.spawn().expect("spawn group leader");
        let pid = child.id();
        let gate = child.stdin.take().expect("piped stdin");
        let mut stdout = child.stdout.take().expect("piped stdout");
        let (tx, rx) = channel();
        let watch = watch(pid, tx, std::convert::identity);

        let mut ready = [0u8; 6];
        stdout.read_exact(&mut ready).expect("grandchild ready");
        assert_eq!(&ready, b"ready\n");

        assert_eq!(unsafe { libc::kill(-pid.cast_signed(), libc::SIGSTOP) }, 0);
        drop(gate);

        let outcome = rx.recv_timeout(Duration::from_secs(5));
        if outcome.is_err() {
            unsafe { libc::kill(-pid.cast_signed(), libc::SIGKILL) };
        }
        assert_eq!(
            outcome.expect("event within timeout"),
            WaitOutcome::Exited(0)
        );
        watch.reap().expect("reap");
    }

    /// `crate::process::reap` resumes an unwatched stopped child (both in
    /// ral's group and leading its own) and reaps its exit.
    #[test]
    fn reap_resumes_a_sigstopped_unwatched_child() {
        for own_group in [false, true] {
            // SAFETY: only async-signal-safe syscalls run in the child.
            let pid = match unsafe { crate::process::fork() }.expect("fork") {
                crate::process::Forked::Child => unsafe {
                    if own_group {
                        let _ = libc::setpgid(0, 0);
                    }
                    libc::kill(libc::getpid(), libc::SIGSTOP);
                    libc::_exit(0);
                },
                crate::process::Forked::Parent(pid) => pid,
            };
            let status = crate::process::reap(pid).expect("reap");
            assert_eq!(status.code(), Some(0), "own_group={own_group}");
        }
    }

    /// An exit code wider than a byte reads as `waitpid` reads it: bash
    /// 3.2 exits a syntax error with 258, which is status 2.
    #[test]
    fn an_exit_code_is_a_byte() {
        // SAFETY: only `_exit` runs in the child, so forking a threaded
        // process is sound.
        let pid = match unsafe { crate::process::fork() }.expect("fork") {
            crate::process::Forked::Child => unsafe { libc::_exit(258) },
            crate::process::Forked::Parent(pid) => pid,
        };
        let (tx, rx) = channel();
        let watch = watch(pid.as_raw_pid().cast_unsigned(), tx, std::convert::identity);

        assert_eq!(recv_timeout(&rx), WaitOutcome::Exited(2));
        watch.reap().expect("reap");
    }
}
