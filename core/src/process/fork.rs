//! Bare fork and blocking reap by pid.

use super::Signal;
use super::signal::send;
use super::site::Silent;
use crate::site::site;
use rustix::process::Pid;
use std::io;
use std::process::ExitStatus;

/// What [`fork`] made, as each side sees it.
pub(crate) enum Forked {
    Child,
    Parent(Pid),
}

/// Fork this process, outside the spawn lock: a caller in a spawn's hook
/// already holds it, and a single-threaded one needs none.
///
/// # Safety
/// As `fork(2)`: where other threads exist, the child may make only
/// async-signal-safe calls until it execs or exits.
pub(crate) unsafe fn fork() -> io::Result<Forked> {
    // SAFETY: the caller upholds the child-side restrictions above.
    match unsafe { site!(Silent::Fork, libc::fork()) } {
        -1 => Err(io::Error::last_os_error()),
        0 => Ok(Forked::Child),
        pid => Ok(Forked::Parent(
            Pid::from_raw(pid).expect("fork returns a positive pid to its parent"),
        )),
    }
}

/// Resume `pid`, a stopped child not yet reaped, and, if it belongs to a
/// foreign process group, its whole group.
pub(in crate::process) fn resume_stopped(pid: Pid) {
    let raw = pid.as_raw_pid();
    let resume = |target| send(target, Signal::new(libc::SIGCONT));
    // `pid` is unreaped, so neither it nor its group's number is recycled: but
    // for one nobody watches, which a thread may reap now, and then a stranger
    // hears a harmless SIGCONT. Only a positive foreign pgid is negated.
    // SAFETY: both only ask.
    let (pgid, own) = unsafe { (libc::getpgid(raw), libc::getpgrp()) };
    if pgid > 0 && pgid != own {
        resume(-pgid);
    }
    resume(raw);
}

/// Block until `pid`, this process's child, ends, resuming any stop until it
/// exits and consuming its zombie.
pub(crate) fn reap(pid: Pid) -> io::Result<ExitStatus> {
    use rustix::process::{WaitOptions, waitpid};
    use std::os::unix::process::ExitStatusExt;
    loop {
        let (_, status) = rustix::io::retry_on_intr(|| waitpid(Some(pid), WaitOptions::UNTRACED))?
            .expect("a blocking wait returns its child");
        if status.stopped() {
            resume_stopped(pid);
            continue;
        }
        return Ok(ExitStatus::from_raw(status.as_raw()));
    }
}
