//! Unix process-group placement: the `pre_exec` discipline every external
//! child is spawned under.

use rustix::process::Pid;

use super::Step;
use crate::process::reset_child_signals;

impl Step {
    /// Apply this step from inside a post-fork `pre_exec` closure: no
    /// allocation and no stdlib lock (`last_os_error` only reads `errno`).  The
    /// failure must not be swallowed — a child left in the wrong group is
    /// invisible to every teardown that addresses the group as a whole.
    ///
    /// # Errors
    /// Returns `Err` if `setpgid` / `setsid` fails; `Inherit` makes no syscall.
    fn apply(&self) -> std::io::Result<()> {
        // `setsid` returns the new sid and `setpgid` 0; both fail with `-1`.
        let rc = unsafe {
            match self {
                Self::Inherit => 0,
                Self::NewLeader => libc::setpgid(0, 0),
                Self::NewSession => libc::setsid(),
                Self::Join(group) => libc::setpgid(0, group.as_raw()),
            }
        };
        if rc == -1 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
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

/// Spawn `cmd` under the one canonical pre-exec discipline.
///
/// Apply `step` then [`reset_child_signals`] in the child, and mirror the
/// `setpgid` in the parent so the placement holds whichever side wins the
/// race.  `NewSession` has no mirror — only a process can `setsid` itself —
/// and rests on its `pre_exec`.
///
/// The incoming command's descriptor handoff, then the launch's one installed
/// setup (stderr merge, payload capture, limits, confinement), precede this
/// hook. Here placement and signal reset precede any detached fork; only then
/// is the child cleared for exec.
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
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    let (cleared, mark) = crate::process::cloexec_socketpair().map_err(|e| {
        SpawnError::Setup(crate::fact::LaunchFailure::Prepare(
            crate::fact::PrepareFailure {
                step: crate::fact::PrepareStep::ReadinessMark,
                subject: crate::fact::PrepareSubject::Child,
                cause: crate::fact::PrepareCause::Io(Box::new(crate::io::failure(&e))),
            },
        ))
    })?;
    use crate::fact::{PrepareStep, PrepareSubject};
    use crate::process::launch::setup::Context;
    let group = evidence.check(Context::Prepare(
        PrepareStep::Group,
        match step {
            Step::Join(group) => {
                PrepareSubject::Group(u64::from(group.as_raw().unsigned_abs()).into())
            }
            _ => PrepareSubject::Child,
        },
    ));
    let ready = evidence.check(Context::Prepare(
        PrepareStep::ReadinessMark,
        PrepareSubject::Child,
    ));
    let placed = step.clone();
    // SAFETY: async-signal-safe throughout; the closure owns `mark`, so the
    // fd it writes is open for as long as `cmd` lives.
    unsafe {
        cmd.pre_exec(move || {
            group.run(placed.apply())?;
            reset_child_signals();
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
        Step::NewLeader => {
            let pid = Pid::from_child(&child);
            let _ = rustix::process::setpgid(Some(pid), Some(pid));
        }
        Step::Join(group) => {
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

/// Spawn `cmd` so that the surviving process is this process's
/// *grandchild*, and return it.
///
/// The hook of [`spawn_with_pgid_after`] forks again; the intermediate writes
/// the grandchild's pid down a pipe and `_exit`s inside the hook, short of the
/// mark, which only the grandchild makes.  It is reaped below — already
/// dead, so that wait cannot block and no zombie exists — leaving the
/// grandchild it orphans to be reparented onto init.
///
/// Nothing here holds a pgid naming the survivor, so no teardown path can
/// reach it with `kill(-pgid, …)`, and its
/// own `setsid` leaves pid == pgid == sid so the dead intermediate's recyclable
/// pid cannot name the group either.
///
/// The survivor keeps no descriptor back to us, the handshake fd being re-armed
/// close-on-exec, so its standard streams are the caller's to point somewhere
/// that outlives this process.  `Ok` still proves the *grandchild* exec'd:
/// `std`'s close-on-exec errno pipe is read until every copy shuts, and the
/// grandchild's shuts only on a successful `execve`.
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
    use std::os::fd::AsRawFd;

    let (receipt, handshake) = crate::process::cloexec_pipe().map_err(|e| {
        SpawnError::Setup(crate::fact::LaunchFailure::Prepare(
            crate::fact::PrepareFailure {
                step: crate::fact::PrepareStep::DetachedHandshake,
                subject: crate::fact::PrepareSubject::Child,
                cause: crate::fact::PrepareCause::Io(Box::new(crate::io::failure(&e))),
            },
        ))
    })?;
    let fd = handshake.as_raw_fd();
    use crate::fact::{PrepareStep, PrepareSubject};
    use crate::process::launch::setup::Context;
    let fork = evidence.check(Context::Prepare(
        PrepareStep::DetachedFork,
        PrepareSubject::Child,
    ));
    let session = evidence.check(Context::Prepare(
        PrepareStep::DetachedSession,
        PrepareSubject::Child,
    ));
    let handshake_check = evidence.check(Context::Prepare(
        PrepareStep::DetachedHandshake,
        PrepareSubject::Child,
    ));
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
        // `std` dup2'd the stdio fds before this hook ran and dup2 clears
        // FD_CLOEXEC on its target, so re-arm rather than trust `os_pipe`.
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
    let mut pid = [0u8; size_of::<libc::pid_t>()];
    receipt
        .read_exact(&mut pid)
        .map_err(|e| DetachedPidCause::ReceiptRead(Box::new(crate::io::failure(&e))))?;
    let pid = libc::pid_t::from_ne_bytes(pid);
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
        assert_eq!(
            errno,
            Some(libc::ECHILD),
            "the survivor is a grandchild: no wait here can name it, and none can leak it as a zombie"
        );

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

    /// The intermediate is reaped inside the birth, leaving the caller no child
    /// to wait for and no zombie to accumulate.
    #[test]
    fn detached_birth_leaves_nothing_to_reap() {
        let mut cmd = detachable("sleep");
        cmd.arg("30");
        let Survivor::Named(pid) = spawn_detached(&mut cmd).expect("detached birth") else {
            panic!("pid lost")
        };
        let raw = i32::try_from(pid).expect("a live pid fits an i32");

        assert_eq!(
            unsafe { libc::kill(raw, 0) },
            0,
            "the pid handed back must be the surviving grandchild, not the exited intermediate"
        );
        let reaped = unsafe { libc::waitpid(raw, std::ptr::null_mut(), libc::WNOHANG) };
        let errno = std::io::Error::last_os_error().raw_os_error();
        assert_eq!(reaped, -1);
        assert_eq!(errno, Some(libc::ECHILD));

        unsafe { libc::kill(raw, libc::SIGKILL) };
    }

    /// Redirected stdio reaches the file.  There is nothing to wait on —
    /// that is the point of the verb — so the assertion polls.
    #[test]
    fn detached_stdout_lands_in_its_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let out = dir.path().join("out");
        let mut cmd = detachable("/bin/echo");
        cmd.arg("hello")
            .stdout(std::fs::File::create(&out).expect("create the stdout file"));
        spawn_detached(&mut cmd).expect("detached birth");

        for _ in 0..300 {
            if std::fs::read_to_string(&out).is_ok_and(|text| text == "hello\n") {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the survivor's stdout never reached {}", out.display());
    }

    /// A program that does not exist comes back `NotFound`, not as a pid —
    /// the proof that `std`'s close-on-exec errno pipe survives the second
    /// fork, so `Ok` really does mean the grandchild exec'd.  It is the
    /// program's failure: the grandchild made the mark, as the intermediate
    /// never does.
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
