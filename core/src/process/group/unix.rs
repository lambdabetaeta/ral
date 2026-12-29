//! Unix process-group placement and detached spawning.

use rustix::process::Pid;
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};

use super::Step;
use crate::process::reset_child_signals;
use crate::process::site::Silent;
use crate::site::site;

impl Step {
    /// Apply the step after fork without allocation or locks. Propagate
    /// failure: group teardown cannot reach a child in the wrong group.
    ///
    /// # Errors
    /// Returns `Err` if `setpgid` / `setsid` fails, or a terminal to be given
    /// up cannot be; `Inherit` makes no syscall.
    fn apply(&self) -> std::io::Result<()> {
        // `setsid` returns the new sid and `setpgid` 0; both fail with `-1`.
        let rc = unsafe {
            match self {
                Self::Inherit => 0,
                Self::NewLeader | Self::Foreground(_) => libc::setpgid(0, 0),
                Self::NewSession => libc::setsid(),
                Self::Join(group) | Self::JoinWithheld(group) => libc::setpgid(0, group.as_raw()),
            }
        };
        if rc == -1 {
            return Err(std::io::Error::last_os_error());
        }
        if matches!(self, Self::JoinWithheld(_)) {
            give_up_terminal()?;
        }
        Ok(())
    }
}

/// Take the controlling terminal, if there is one, from this process and what
/// it starts.  The caller leads no session, so no other process loses it.
/// Async-signal-safe.
fn give_up_terminal() -> std::io::Result<()> {
    let flags = libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC;
    // SAFETY: the path is a static C string.
    let fd = unsafe {
        site!(
            Silent::WithheldTerminal,
            libc::open(c"/dev/tty".as_ptr(), flags)
        )
    };
    if fd < 0 {
        let why = std::io::Error::last_os_error();
        return match why.raw_os_error() {
            Some(libc::EMFILE | libc::ENFILE) => Err(why),
            // There is none that the program could open either.
            _ => Ok(()),
        };
    }
    // SAFETY: `open` returned this fresh descriptor.
    let terminal = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: TIOCNOTTY takes no argument.
    if unsafe { libc::ioctl(terminal.as_raw_fd(), libc::TIOCNOTTY) } == -1 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Why a spawn made no process, told by the mark its child makes as the
/// last step before `execve`.
#[derive(Debug)]
pub(in crate::process) enum SpawnError {
    /// One of ral's steps failed: the fork, the placement, a `pre_exec` hook.
    Prepare(std::io::Error),
    Setup(crate::fact::LaunchFailure),
    /// The `execve` failed: the program's own.
    Exec(std::io::Error),
}

#[cfg(test)]
fn spawn_with_pgid(
    cmd: &mut std::process::Command,
    step: &Step,
) -> Result<std::process::Child, SpawnError> {
    let mut evidence =
        crate::process::launch::setup::Evidence::new().map_err(SpawnError::Prepare)?;
    spawn_with_evidence(cmd, step, &mut evidence)
}

/// Spawn `cmd` with the requested group placement. The parent mirrors
/// `setpgid` to cover the race with the child; `setsid` runs in the child.
///
/// Descriptor handoff and launch setup run before placement and
/// [`reset_child_signals`]. Any detached fork follows signal reset; the exec
/// marker comes last.
///
/// # Errors
/// [`SpawnError::Exec`] if the `execve` fails; [`SpawnError::Prepare`] if
/// anything before it does: the fork, the placement, or any hook.
pub(in crate::process) fn spawn_with_evidence(
    cmd: &mut std::process::Command,
    step: &Step,
    evidence: &mut crate::process::launch::setup::Evidence,
) -> Result<std::process::Child, SpawnError> {
    spawn_with_pgid_after(cmd, step, evidence, || Ok(()))
}

/// [`spawn_with_evidence`] plus one caller hook, run in the child after the
/// signal reset and before the mark.
///
/// The hook must therefore keep to async-signal-safe work such as `read`,
/// `close`, or `dup2` on already-open fds.
///
/// # Errors
/// As [`spawn_with_evidence`]; `after` failing is [`SpawnError::Prepare`].
fn spawn_with_pgid_after<F>(
    cmd: &mut std::process::Command,
    step: &Step,
    evidence: &mut crate::process::launch::setup::Evidence,
    after: F,
) -> Result<std::process::Child, SpawnError>
where
    F: Fn() -> std::io::Result<()> + Send + Sync + 'static,
{
    use std::os::unix::process::CommandExt;
    let (cleared, mark) = crate::process::cloexec_socketpair().map_err(|e| {
        SpawnError::Setup(crate::fact::LaunchFailure::Prepare(
            crate::fact::PrepareFailure {
                step: crate::fact::PrepareStep::ReadinessMark,
                cause: crate::fact::PrepareCause::Io(Box::new(crate::io::failure(&e))),
            },
        ))
    })?;
    use crate::fact::PrepareStep;
    use crate::process::launch::setup::Context;
    let group = evidence.check(Context::Prepare(match step {
        Step::Join(group) | Step::JoinWithheld(group) => {
            PrepareStep::JoinGroup(u64::from(group.as_raw().unsigned_abs()).into())
        }
        _ => PrepareStep::Group,
    }));
    let ready = evidence.check(Context::Prepare(PrepareStep::ReadinessMark));
    let handover = evidence.check(Context::Prepare(PrepareStep::TerminalToChild));
    let placed = step.clone();
    // SAFETY: async-signal-safe throughout; the closure owns `mark`, so the
    // fd it writes is open for as long as `cmd` lives.
    unsafe {
        cmd.pre_exec(move || {
            group.run(placed.apply())?;
            reset_child_signals();
            // After the reset: a key from here on is the program's, not a ral handler's.
            if let Step::Foreground(terminal) = &placed {
                handover.run(crate::process::terminal::claim(terminal))?;
            }
            after()?;
            let byte = 0u8;
            if libc::write(mark.as_raw_fd(), (&raw const byte).cast(), 1) == -1 {
                return ready.run(Err(std::io::Error::last_os_error()));
            }
            Ok(())
        });
    }
    let child = crate::process::spawn(cmd).map_err(|e| attributed(e, &cleared))?;
    // The mirror's result is ignored: either the child already applied the
    // policy, and a failure here is the benign post-`execve` `EACCES` race, or
    // its `pre_exec` failed and the spawn above already returned that error.
    match step {
        Step::NewLeader | Step::Foreground(_) => {
            let pid = Pid::from_child(&child);
            let _ = rustix::process::setpgid(Some(pid), Some(pid));
        }
        Step::Join(group) | Step::JoinWithheld(group) => {
            let _ = rustix::process::setpgid(Some(Pid::from_child(&child)), Some(group.as_pid()));
        }
        Step::Inherit | Step::NewSession => {}
    }
    Ok(child)
}

/// `e`, the `execve`'s if the child marked itself cleared before failing.
/// No wait: the mark precedes the errno `std` already read.
fn attributed(e: std::io::Error, cleared: &std::os::unix::net::UnixStream) -> SpawnError {
    match rustix::net::recv(cleared, &mut [0u8], rustix::net::RecvFlags::DONTWAIT) {
        Ok((1, _)) => SpawnError::Exec(e),
        _ => SpawnError::Prepare(e),
    }
}

/// A detached survivor, which has certainly exec'd: named by its pid, or not.
#[derive(Debug)]
pub enum Survivor {
    Named(u32),
    /// Running, but its pid never came back.
    Unnamed(crate::fact::DetachedPidCause),
}

#[cfg(test)]
fn spawn_detached(cmd: &mut std::process::Command) -> Result<Survivor, SpawnError> {
    let mut evidence =
        crate::process::launch::setup::Evidence::new().map_err(SpawnError::Prepare)?;
    spawn_detached_with_evidence(cmd, &mut evidence)
}

/// Double-fork `cmd` and reap the intermediate. The grandchild starts its own
/// session, so the intermediate's pid cannot name the survivor's group.
///
/// Point the standard streams at endpoints that outlive this process. The
/// handshake fd is close-on-exec. The grandchild inherits std's exec-error
/// pipe and alone writes the exec marker; success confirms its `execve`.
///
/// # Errors
/// Nothing was born: [`SpawnError::Exec`] if the grandchild's `execve`
/// fails, [`SpawnError::Prepare`] if either fork, the `setsid`, or any step
/// before them does.  Every later failure is [`Survivor::Unnamed`]: the
/// survivor runs.
pub(in crate::process) fn spawn_detached_with_evidence(
    cmd: &mut std::process::Command,
    evidence: &mut crate::process::launch::setup::Evidence,
) -> Result<Survivor, SpawnError> {
    let (receipt, handshake) = crate::process::cloexec_pipe().map_err(|e| {
        SpawnError::Setup(crate::fact::LaunchFailure::Prepare(
            crate::fact::PrepareFailure {
                step: crate::fact::PrepareStep::DetachedHandshake,
                cause: crate::fact::PrepareCause::Io(Box::new(crate::io::failure(&e))),
            },
        ))
    })?;
    let fd = handshake.as_raw_fd();
    use crate::fact::PrepareStep;
    use crate::process::launch::setup::Context;
    let fork = evidence.check(Context::Prepare(PrepareStep::DetachedFork));
    let session = evidence.check(Context::Prepare(PrepareStep::DetachedSession));
    let handshake_check = evidence.check(Context::Prepare(PrepareStep::DetachedHandshake));
    let intermediate = spawn_with_pgid_after(cmd, &Step::NewSession, evidence, move || {
        // SAFETY: a spawn's hook, async-signal-safe throughout: fork,
        // write, _exit, setsid, fcntl.
        if let crate::process::Forked::Parent(pid) = fork.run(unsafe { crate::process::fork() })? {
            let bytes = pid.as_raw_pid().to_ne_bytes();
            unsafe {
                let _ = libc::write(fd, bytes.as_ptr().cast(), bytes.len());
                libc::_exit(0);
            }
        }
        if unsafe { libc::setsid() } == -1 {
            return session.run(Err(std::io::Error::last_os_error()));
        }
        // Stdio setup uses dup2, which clears FD_CLOEXEC on the target.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        if flags < 0 {
            return handshake_check.run(Err(std::io::Error::last_os_error()));
        }
        if unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
            return handshake_check.run(Err(std::io::Error::last_os_error()));
        }
        Ok(())
    })?;
    drop(handshake);
    Ok(match survivor_pid(intermediate, receipt) {
        Ok(pid) => Survivor::Named(pid),
        Err(why) => Survivor::Unnamed(why),
    })
}

/// Reap the intermediate and read the grandchild's pid off the handshake.
fn survivor_pid(
    intermediate: std::process::Child,
    mut receipt: impl std::io::Read,
) -> Result<u32, crate::fact::DetachedPidCause> {
    use crate::fact::{DetachedPidCause, NativeStatus};
    let (tx, rx) = std::sync::mpsc::channel();
    let watch =
        crate::process::ChildHandle::from_std(intermediate).into_watch(tx, std::convert::identity);
    let born = rx.recv().map_err(|_| DetachedPidCause::ReaperSilent)?;
    watch
        .reap()
        .map_err(|e| DetachedPidCause::Reap(Box::new(crate::io::failure(&e))))?;
    if born != crate::process::WaitOutcome::Exited(0) {
        return Err(DetachedPidCause::IntermediateEnded(match born {
            crate::process::WaitOutcome::Exited(code) => NativeStatus::Exited(code),
            crate::process::WaitOutcome::Signaled(signal) => {
                NativeStatus::Signaled(signal.number())
            }
        }));
    }
    let mut pids = Vec::new();
    receipt
        .read_to_end(&mut pids)
        .map_err(|e| DetachedPidCause::ReceiptRead(Box::new(crate::io::failure(&e))))?;
    // Each try of a busy program wrote one, and the last runs.
    let pid = libc::pid_t::from_ne_bytes(*pids.last_chunk().ok_or_else(|| {
        let missing = std::io::ErrorKind::UnexpectedEof.into();
        DetachedPidCause::ReceiptRead(Box::new(crate::io::failure(&missing)))
    })?);
    if pid <= 0 {
        return Err(DetachedPidCause::InvalidPid(pid));
    }
    Ok(pid.unsigned_abs())
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::{SpawnError, Step, Survivor, spawn_detached, spawn_with_pgid};
    use crate::process::Pgid;

    // ── Whose failure ──────────────────────────────────────────────────────

    #[test]
    fn detached_receipts_preserve_invalid_pids_and_intermediate_status() {
        use crate::fact::{DetachedPidCause, NativeStatus};
        let intermediate = |code| {
            let mut cmd = std::process::Command::new("/bin/sh");
            cmd.args(["-c", &format!("exit {code}")]);
            crate::process::spawn(&mut cmd).unwrap()
        };
        assert_eq!(
            super::survivor_pid(intermediate(3), &[][..]),
            Err(DetachedPidCause::IntermediateEnded(NativeStatus::Exited(3)))
        );
        for pid in [0i32, -1] {
            assert_eq!(
                super::survivor_pid(intermediate(0), pid.to_ne_bytes().as_slice()),
                Err(DetachedPidCause::InvalidPid(pid))
            );
        }
        assert!(matches!(
            super::survivor_pid(intermediate(0), &[][..]),
            Err(DetachedPidCause::ReceiptRead(_))
        ));
    }

    /// A step of ral's failing before the mark is ral's: no pid reaches
    /// `i32::MAX`, so no group answers to it.
    #[test]
    fn a_join_into_a_group_nobody_leads_is_ral_s_failure() {
        let nobody = Pgid::from_raw(i32::MAX).expect("positive");
        let err = spawn_with_pgid(
            &mut std::process::Command::new("/bin/sh"),
            &Step::Join(nobody),
        )
        .expect_err("a group nobody leads cannot be joined");
        assert!(
            matches!(&err, SpawnError::Prepare(e) if e.raw_os_error() == Some(libc::EPERM)),
            "{err:?}"
        );
    }

    /// Past the mark, only the `execve` is left to fail: the program's own.
    #[test]
    fn a_missing_program_is_the_program_s_failure() {
        let err = spawn_with_pgid(
            &mut std::process::Command::new("ral-no-such-program-exists"),
            &Step::NewLeader,
        )
        .expect_err("a program that does not exist cannot be born");
        assert!(
            matches!(&err, SpawnError::Exec(e) if e.kind() == std::io::ErrorKind::NotFound),
            "{err:?}"
        );
    }

    /// The child holds the terminal once it is spawned, by no act of ral's.
    #[test]
    fn a_foreground_leader_takes_the_terminal_itself() {
        use crate::test_helper::terminal::{self, Mode};
        terminal::isolated(
            "process::group::unix::tests::a_foreground_leader_takes_the_terminal_itself",
            Mode::Controlling,
            |pty| {
                let step = Step::Foreground(std::sync::Arc::new(
                    crate::io::terminal::ControllingTerminal {
                        input: pty.slave().try_clone().unwrap(),
                        output: pty.slave().try_clone().unwrap(),
                    },
                ));
                let mut sleep = std::process::Command::new("sleep");
                let mut child = spawn_with_pgid(sleep.arg("30"), &step).expect("leader");
                let foreground = rustix::termios::tcgetpgrp(pty.slave());
                let _ = child.kill();
                let _ = child.wait();
                assert_eq!(foreground, Ok(rustix::process::Pid::from_child(&child)));
            },
        );
    }

    /// Ctrl-Z between the claim and `execve` neither stops the spawn nor
    /// reaches the program's disposition.
    #[test]
    fn a_child_is_not_stopped_before_its_program_runs() {
        crate::isolated!(a_child_is_not_stopped_before_its_program_runs, || {
            let mut sh = std::process::Command::new("/bin/sh");
            sh.args(["-c", "kill -TSTP $$; exit 7"]);
            let mut evidence = crate::process::launch::setup::Evidence::new().unwrap();
            let mut child =
                super::spawn_with_pgid_after(&mut sh, &Step::NewLeader, &mut evidence, || {
                    // SAFETY: async-signal-safe.
                    unsafe { libc::raise(libc::SIGTSTP) };
                    Ok(())
                })
                .expect("the spawn is not held up");
            let mut status = 0;
            let pid = child.id().cast_signed();
            // SAFETY: our own unreaped child.
            unsafe { libc::waitpid(pid, &raw mut status, libc::WUNTRACED) };
            let stopped = libc::WIFSTOPPED(status);
            let _ = child.kill();
            let _ = child.wait();
            assert!(
                stopped,
                "the program's own SIGTSTP is at its default: {status}"
            );
        });
    }

    /// The platform applies the requested step before returning the child.
    #[test]
    fn a_spawn_applies_its_group_step() {
        let sleeper = || {
            let mut cmd = std::process::Command::new("sleep");
            cmd.arg("30");
            cmd
        };
        let mut lead = spawn_with_pgid(&mut sleeper(), &Step::NewLeader).expect("leader");
        let group = Pgid::from_raw(lead.id().cast_signed()).expect("a pid is positive");
        let mut member = spawn_with_pgid(&mut sleeper(), &Step::Join(group)).expect("member");
        let mut inheriting = spawn_with_pgid(&mut sleeper(), &Step::Inherit).expect("inherit");
        assert_eq!(unsafe { libc::getpgid(group.as_raw()) }, group.as_raw());
        assert_eq!(
            unsafe { libc::getpgid(member.id().cast_signed()) },
            group.as_raw()
        );
        assert_eq!(
            unsafe { libc::getpgid(inheriting.id().cast_signed()) },
            unsafe { libc::getpgrp() }
        );
        for child in [&mut lead, &mut member, &mut inheriting] {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    // ── Detached birth ─────────────────────────────────────────────────────

    /// A `Command` with all three standard streams pointed away from the
    /// harness — the precondition [`spawn_detached`] states.
    fn detachable(program: &str) -> std::process::Command {
        let mut cmd = std::process::Command::new(program);
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        cmd
    }

    /// The survivor belongs to nobody here: it leads its own group, no wait
    /// from this process can name it, and — where `/proc` can say so — its
    /// parent is no longer us.
    #[test]
    fn detached_survivor_is_orphaned_and_leads_its_own_group() {
        let mut cmd = detachable("sleep");
        cmd.arg("30");
        let Survivor::Named(pid) = spawn_detached(&mut cmd).expect("detached birth") else {
            panic!("pid lost")
        };
        let raw = i32::try_from(pid).expect("a live pid fits an i32");

        assert_eq!(
            unsafe { libc::getpgid(raw) },
            raw,
            "the survivor's own setsid must leave pid == pgid == sid"
        );

        let reaped = unsafe { libc::waitpid(raw, std::ptr::null_mut(), libc::WNOHANG) };
        let errno = std::io::Error::last_os_error().raw_os_error();
        assert_eq!(reaped, -1, "the survivor must not be waitable from here");
        assert_eq!(errno, Some(libc::ECHILD));

        #[cfg(target_os = "linux")]
        {
            // /proc/<pid>/stat is `pid (comm) state ppid …` and `comm` may
            // itself hold spaces and parens, so read fields past the last ')'.
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).expect("survivor stat");
            let tail = &stat[stat.rfind(')').expect("stat has a comm field") + 1..];
            let ppid: i32 = tail
                .split_whitespace()
                .nth(1)
                .expect("stat has a ppid field")
                .parse()
                .expect("ppid is a number");
            assert_ne!(
                ppid,
                i32::try_from(std::process::id()).expect("our own pid fits an i32"),
                "the intermediate's exit must have reparented the survivor away from us"
            );
        }

        unsafe { libc::kill(raw, libc::SIGKILL) };
    }

    #[test]
    fn detached_stdout_lands_where_it_was_sent() {
        use std::io::Read;
        let (mut reader, writer) = crate::process::cloexec_pipe().unwrap();
        let mut cmd = detachable("/bin/echo");
        cmd.arg("hello").stdout(writer);
        spawn_detached(&mut cmd).expect("detached birth");
        drop(cmd);
        let mut said = String::new();
        reader.read_to_string(&mut said).unwrap();
        assert_eq!(said, "hello\n");
    }

    /// A script held open for writing is refused as busy; the holder here stands
    /// for a child forked while it was written. The detached one is still named.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_busy_program_is_tried_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("script");
        std::fs::write(&path, "#!/bin/sh\nexec sleep 30\n").unwrap();
        let runs = std::os::unix::fs::PermissionsExt::from_mode(0o755);
        std::fs::set_permissions(&path, runs).unwrap();
        for detached in [false, true] {
            let writer = std::fs::File::options().append(true).open(&path).unwrap();
            let holder = std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(20));
                drop(writer);
            });
            let pid = if detached {
                match spawn_detached(&mut detachable(path.to_str().unwrap())) {
                    Ok(Survivor::Named(pid)) => pid,
                    other => panic!("{other:?}"),
                }
            } else {
                let mut cmd = std::process::Command::new(&path);
                spawn_with_pgid(&mut cmd, &Step::NewLeader).unwrap().id()
            };
            holder.join().unwrap();
            // SAFETY: the child is not reaped, or is init's and sleeps.
            assert_eq!(unsafe { libc::kill(pid.cast_signed(), libc::SIGKILL) }, 0);
        }
    }

    /// The grandchild's exec error reaches the caller across the second fork.
    #[test]
    fn detached_missing_program_reports_not_found() {
        let err = spawn_detached(&mut detachable("ral-no-such-program-exists"))
            .expect_err("a program that does not exist cannot be born");
        assert!(
            matches!(&err, SpawnError::Exec(e) if e.kind() == std::io::ErrorKind::NotFound),
            "{err:?}"
        );
    }
}
