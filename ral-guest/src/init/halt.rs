use std::convert::Infallible;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::path::Path;
use std::time::{Duration, Instant};

use guest_abi::layout;
use rustix::process::{Pid, Signal};
use rustix::system::{RebootCommand, reboot};

use super::fleet::{Engines, live};
use crate::engine::{self, ENGINE_CGROUP};
use crate::maintenance;
use crate::reap::{self, Waking};

const GRACE: Duration = Duration::from_secs(5);
const PULSE: Duration = Duration::from_millis(50);
const SETTLE: Duration = Duration::from_millis(500);

/// Reap until the root exits or a stop signal arrives; [`reap::failure`] names fatal stops.
pub(super) fn attend(root: Pid, engines: &Engines) -> Result<String, String> {
    loop {
        let signal = reap::next_signal()
            .map_err(|err| format!("waiting for the guest's signals failed: {err}"))?;
        if signal != libc::SIGCHLD {
            return Ok(reap::failure()
                .unwrap_or_else(|| "the host asked for this machine to stop".to_string()));
        }
        // Drain under the spawn lock; tear cgroups down only after releasing it.
        let mut dead = Vec::new();
        let mut fleet = live(engines);
        loop {
            let waking = reap::poll_any()
                .map_err(|err| format!("reaping the guest's processes failed: {err}"))?;
            let (pid, death) = match waking {
                Waking::Reaped { pid, death } => (pid, death),
                Waking::Idle => break,
                Waking::Childless => {
                    return Ok(
                        "nothing is left running in the guest, not even the engine".to_string()
                    );
                }
            };
            if pid == root {
                return Ok(engine::epitaph(death));
            }
            if fleet.forget(pid) {
                eprintln!("ral-guest: engine pid {} {death}", pid.as_raw_nonzero());
                dead.push(pid);
            } else {
                eprintln!(
                    "ral-guest: reaped orphan pid {}, which {death}",
                    pid.as_raw_nonzero()
                );
            }
        }
        drop(fleet);
        for pid in dead {
            let tree =
                Path::new(layout::EXEC_CGROUP).join(format!("engine-{}", pid.as_raw_nonzero()));
            kill_cgroup(&tree);
            remove_cgroup(&tree, Instant::now() + SETTLE);
        }
    }
}

/// An absent cgroup means the engine never ran a command.
fn kill_cgroup(path: &Path) {
    match std::fs::write(path.join("cgroup.kill"), "1") {
        Err(err) if err.kind() != io::ErrorKind::NotFound => eprintln!(
            "ral-guest: could not kill the commands under {}: {err}",
            path.display()
        ),
        _ => {}
    }
}

/// Remove deepest first, retrying busy cgroups until `deadline`.
fn remove_cgroup(path: &Path, deadline: Instant) {
    for child in std::fs::read_dir(path).into_iter().flatten().flatten() {
        if child.file_type().is_ok_and(|kind| kind.is_dir()) {
            remove_cgroup(&child.path(), deadline);
        }
    }
    loop {
        match std::fs::remove_dir(path) {
            Err(err) if err.raw_os_error() == Some(libc::EBUSY) && Instant::now() < deadline => {
                std::thread::sleep(PULSE);
            }
            Err(err) if err.kind() != io::ErrorKind::NotFound => {
                return eprintln!("ral-guest: could not remove {}: {err}", path.display());
            }
            _ => return,
        }
    }
}

pub(super) fn halt(engines: &Engines, why: &str) -> Result<Infallible, String> {
    eprintln!("ral-guest: {why}");
    let all = live(engines).close();
    // After the close, no freeze can follow this thaw.
    if let Err(why) = maintenance::thaw() {
        eprintln!("ral-guest: {why}");
    }
    signal_engine_groups(&all, Signal::TERM);
    // Reaped leaders cannot exit again; their process groups still need the sweep.
    let mut pending: Vec<Pid> = all
        .iter()
        .filter(|(_, pidfd)| pidfd_send_signal(pidfd.as_fd(), 0, 0).is_ok())
        .map(|&(engine, _)| engine)
        .collect();
    let deadline = Instant::now() + GRACE;
    while !pending.is_empty() && Instant::now() < deadline {
        match reap::poll_any() {
            Ok(Waking::Reaped { pid, .. }) => pending.retain(|&p| p != pid),
            Ok(Waking::Idle) => std::thread::sleep(PULSE),
            // The KILL sweep is unconditional even when waiting fails.
            Ok(Waking::Childless) | Err(_) => break,
        }
    }
    signal_engine_groups(&all, Signal::KILL);
    kill_cgroup(Path::new(layout::EXEC_CGROUP));
    kill_cgroup(Path::new(ENGINE_CGROUP));
    // Flush the shared folders before their shares disappear with the machine.
    rustix::fs::sync();
    reboot(RebootCommand::PowerOff)
        .map_err(|err| format!("could not power the machine off: {err}"))?;
    Err("the kernel accepted the power-off and the machine is still running".to_string())
}

/// Each group is named by its original leader's pidfd, so a reused number reaches no stranger.
/// `ESRCH` means the group is already empty.
fn signal_engine_groups(engines: &[(Pid, OwnedFd)], signal: Signal) {
    for (engine, pidfd) in engines {
        match pidfd_send_signal(
            pidfd.as_fd(),
            signal.as_raw(),
            libc::PIDFD_SIGNAL_PROCESS_GROUP,
        ) {
            Err(err) if err.raw_os_error() != Some(libc::ESRCH) => eprintln!(
                "ral-guest: could not send {signal:?} to the process group of engine pid {}, so \
                 its commands may outlive the shutdown until the cgroup kill: {err}",
                engine.as_raw_nonzero()
            ),
            _ => {}
        }
    }
}

/// rustix's `pidfd_send_signal` takes no flags.
fn pidfd_send_signal(
    pidfd: BorrowedFd<'_>,
    signal: libc::c_int,
    flags: libc::c_uint,
) -> io::Result<()> {
    // SAFETY: `pidfd` is open for the call; a null `siginfo_t` asks for the kernel's default.
    let sent = unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            pidfd.as_raw_fd(),
            signal,
            std::ptr::null::<libc::siginfo_t>(),
            flags,
        )
    };
    if sent == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
