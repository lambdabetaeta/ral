//! SIGCHLD wakes the reaper through an async-signal-safe self-pipe write.
//! The reaper resumes a stopped child that is watched, or that has not reached
//! its `execve`, and leaves any other to whoever paused it. It observes watched
//! exits with `WNOWAIT` to keep each pid pinned until reap.

use std::collections::BTreeMap;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc::Sender;

use nix::sys::signal::{SaFlags, SigAction, SigHandler, SigSet, Signal as NixSignal, sigaction};
use rustix::process::{Pid as RawPid, WaitId, WaitIdOptions, WaitIdStatus, getpgid, setpgid};

use crate::process::outcome::{Signal, WaitOutcome};
use crate::process::site::Silent;
use crate::process::{LeaderGroup, Pgid, cloexec_pipe};
use crate::site::site;
use crate::sync::LockExt as _;

type Poster = Box<dyn FnOnce(WaitOutcome) + Send>;

/// A `None` value is an exit posted but not yet reaped.
static SUBS: Mutex<BTreeMap<u32, Option<Poster>>> = Mutex::new(BTreeMap::new());
static WAKE_WRITE_FD: AtomicI32 = AtomicI32::new(-1);

/// Install the SIGCHLD handler and start the reaper, once; a refusal is tried
/// again on the next call.
///
/// # Errors
/// The self-pipe, the handler or the reaper's thread was refused.
pub(crate) fn ensure_installed() -> io::Result<()> {
    static RUNS: Mutex<bool> = Mutex::new(false);
    let mut runs = RUNS.lock_ignore_poison();
    if !*runs {
        let (reader, writer) = cloexec_pipe()?;
        // A full nonblocking pipe already has a pending wake.
        rustix::fs::fcntl_setfl(&writer, rustix::fs::OFlags::NONBLOCK)?;
        std::thread::Builder::new()
            .name("ral-reaper".into())
            .spawn(move || run_with_restart(reader))?;
        WAKE_WRITE_FD.store(writer.as_raw_fd(), Ordering::Release);
        // The signal handler can write this fd for the process lifetime.
        std::mem::forget(writer);
        // Last, so that a refused thread leaves the disposition alone.
        install_sigchld()?;
        // XNU may have left an earlier exit's signal with a thread that blocks
        // it. The reaper reads this byte only once it has unblocked SIGCHLD.
        kick();
        *runs = true;
    }
    drop(runs);
    Ok(())
}

fn install_sigchld() -> io::Result<()> {
    let action = SigAction::new(
        SigHandler::Handler(sigchld_handler),
        SaFlags::empty(),
        SigSet::empty(),
    );
    // SA_NOCLDSTOP absent: a stop must reach the handler too.  SA_RESTART
    // absent as in every ral disposition: a cut call retries `EINTR` itself.
    unsafe { sigaction(NixSignal::SIGCHLD, &action) }?;
    Ok(())
}

/// Wake the reaper.  Async-signal-safe: one relaxed load and one `write(2)`,
/// ignoring both the fd not yet being set and the write's own result.
pub(crate) fn kick() {
    let fd = WAKE_WRITE_FD.load(Ordering::Relaxed);
    if fd >= 0 {
        let byte: u8 = 0;
        unsafe {
            libc::write(fd, std::ptr::addr_of!(byte).cast(), 1);
        }
    }
}

extern "C" fn sigchld_handler(_sig: libc::c_int) {
    kick();
}

/// Restart after a scan panic. Abort if the wake pipe read fails.
fn run_with_restart(mut reader: os_pipe::PipeReader) -> ! {
    // ral's parent may have left it blocked in every thread.
    let _ = SigSet::from(NixSignal::SIGCHLD).thread_unblock();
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

/// Run until the wake pipe fails. EOF is unexpected: the write end lives for
/// the process lifetime.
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
    let mut table = SUBS.lock_ignore_poison();
    for (&pid, slot) in table.iter_mut() {
        scan_one(pid, slot);
    }
    drop(table);
    resume_before_execve();
    // Last: a kick may have coalesced with a pid's own wake.
    crate::process::cancel::scan_ambient();
}

/// Resume a stopped child that has not reached its `execve`: std's spawn waits
/// for that without end, and nobody else knows the pid.  `setpgid` tells it: it
/// is refused to a parent once its child has run a program, or has left for a
/// session of its own, where no terminal stops it.
fn resume_before_execve() {
    // SAFETY: zeroed is a valid `siginfo_t`, and `waitid` writes only into it.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    // The stop stays for whoever waits for this child.
    let peek = libc::WSTOPPED | libc::WNOHANG | libc::WNOWAIT;
    unsafe { libc::waitid(libc::P_ALL, 0, &raw mut info, peek) };
    // SAFETY: `info` is zeroed or `waitid`'s own, a child's either way.
    if let Some(child) = RawPid::from_raw(unsafe { info.si_pid() })
        && let Ok(group) = getpgid(Some(child))
        && setpgid(Some(child), Some(group)).is_ok()
    {
        crate::process::fork::resume_stopped(child);
        // Signals coalesce, so another may be stopped.
        kick();
    }
}

fn scan_one(pid: u32, slot: &mut Option<Poster>) {
    if slot.is_none() {
        return;
    }
    let Some(target) = RawPid::from_raw(pid.cast_signed()) else {
        return;
    };
    if poll_stop(target) {
        // Unsubscription takes this lock before reaping can release the pid.
        crate::process::fork::resume_stopped(target);
    }
    if let Some(outcome) = poll_exit(target)
        && let Some(poster) = slot.take()
    {
        poster(outcome);
    }
}

fn poll_stop(target: RawPid) -> bool {
    let options = WaitIdOptions::STOPPED | WaitIdOptions::NOHANG;
    matches!(
        rustix::process::waitid(WaitId::Pid(target), options),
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
        WaitOutcome::Exited(255)
    }
}

// ── Public API ───────────────────────────────────────────────────────────

/// Deliver `pid`'s exit to `tx`, shaped by `f`, exactly once.
///
/// # Panics
/// The reaper does not run: whoever makes a child starts it first.
pub(crate) fn watch<E: Send + 'static>(
    pid: u32,
    tx: Sender<E>,
    f: impl FnOnce(WaitOutcome) -> E + Send + 'static,
) -> Watch {
    ensure_installed().expect("every child's maker starts the reaper first");
    let poster: Poster = Box::new(move |outcome| {
        let _ = tx.send(f(outcome));
    });
    let mut table = SUBS.lock_ignore_poison();
    let slot = table.entry(pid).or_insert(Some(poster));
    // A stop or exit before registration may already have woken the reaper.
    scan_one(pid, slot);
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

    /// The group the child is in now.
    pub(crate) fn group_now(&self) -> Option<RawPid> {
        rustix::process::getpgid(Some(self.leader_group().label().as_pid())).ok()
    }

    /// Signal the watched child while its pid is pinned, with the group it leads
    /// if it leads one.
    pub(crate) fn signal(&self, sig: Signal) {
        let led = self.leader_group();
        if self.group_now() == Some(led.label().as_pid()) {
            led.signal(sig);
        } else {
            crate::process::signal::send(self.pid.cast_signed(), sig);
        }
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
    SUBS.lock_ignore_poison().remove(&pid);
    blocking_reap(pid)
}

/// Consume the exit status after removing the pid from the reaper's scan.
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

    /// The SIGCHLD handler is installed without `SA_RESTART`.
    #[test]
    fn sigchld_restarts_nothing() {
        ensure_installed().expect("start the reaper");
        // SAFETY: zeroed is a valid `sigaction`, and a null action only reads.
        let mut now: libc::sigaction = unsafe { std::mem::zeroed() };
        assert_eq!(
            unsafe { libc::sigaction(libc::SIGCHLD, std::ptr::null(), &raw mut now) },
            0
        );
        assert_eq!(now.sa_flags & libc::SA_RESTART, 0);
    }

    /// The helper's every thread starts with this thread's mask.
    #[test]
    fn an_exit_is_heard_though_the_parent_blocked_sigchld() {
        let sigchld = SigSet::from(NixSignal::SIGCHLD);
        sigchld.thread_block().expect("block SIGCHLD");
        crate::isolated!(an_exit_is_heard_though_the_parent_blocked_sigchld, || {
            // Ends once it is watched, so that only the signal can tell.
            let mut child = std::process::Command::new("cat")
                .stdin(std::process::Stdio::piped())
                .spawn()
                .expect("spawn cat");
            let (tx, rx) = channel();
            let watch = watch(child.id(), tx, std::convert::identity);
            drop(child.stdin.take());
            assert!(recv_timeout(&rx).is_success());
            watch.reap().expect("reap");
        });
        sigchld.thread_unblock().expect("unblock SIGCHLD");
    }

    /// A stop is resumed and only the exit reaches the subscriber.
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

    /// The pid still exists after exit notification and before reap.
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

    /// std's spawn waits for the `execve`, which a child stopped before it
    /// never reaches unresumed.
    #[test]
    fn a_child_stopped_before_its_execve_is_resumed() {
        use std::os::unix::process::CommandExt as _;

        let (done, ended) = channel();
        std::thread::spawn(move || {
            let mut cmd = std::process::Command::new("true");
            // SAFETY: `getpid` and `kill` are async-signal-safe.
            unsafe {
                cmd.pre_exec(|| {
                    libc::kill(libc::getpid(), libc::SIGSTOP);
                    Ok(())
                });
            }
            let _ = done.send(crate::process::status(&mut cmd));
        });
        let status = ended
            .recv_timeout(crate::test_helper::NEVER_RETURNS)
            .expect("the spawn returns");
        assert!(status.expect("status").success());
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
