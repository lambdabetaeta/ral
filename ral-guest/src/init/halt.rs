use std::convert::Infallible;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::time::{Duration, Instant};

use guest_abi::layout::EXEC_CGROUP;
use rustix::process::{Pid, Signal};
use rustix::system::{RebootCommand, reboot};

use super::engine_table::{Engine, SharedEngineTable, bury, close, live, spawn_or_inline};
use crate::cgroup::Cgroup;
use crate::engine::ENGINE_CGROUP;
use crate::maintenance::{self, PULSE};
use crate::reap::{self, Waking};

const GRACE: Duration = Duration::from_secs(5);

/// Reap engines and orphans until a stop signal arrives; [`reap::failure`] names fatal stops.
pub(super) fn attend(engines: &SharedEngineTable) -> Result<String, String> {
    loop {
        let signal = reap::next_signal()
            .map_err(|err| format!("waiting for the guest's signals failed: {err}"))?;
        if signal != libc::SIGCHLD {
            return Ok(reap::failure()
                .unwrap_or_else(|| "the host asked for this machine to stop".to_string()));
        }
        // Drain under the spawn lock; bury sessions concurrently only after releasing it.
        let mut dead = Vec::new();
        let mut table = live(engines);
        loop {
            let waking = reap::poll_any()
                .map_err(|err| format!("reaping the guest's processes failed: {err}"))?;
            let (pid, death) = match waking {
                Waking::Reaped { pid, death } => (pid, death),
                Waking::Idle | Waking::Childless => break,
            };
            if let Some((serial, session)) = table.reaped(pid) {
                eprintln!(
                    "ral-guest: engine {serial} (pid {}) {death}",
                    pid.as_raw_nonzero()
                );
                dead.push((serial, pid, session));
            } else {
                eprintln!(
                    "ral-guest: reaped orphan pid {}, which {death}",
                    pid.as_raw_nonzero()
                );
            }
        }
        drop(table);
        for (serial, pid, session) in dead {
            let engines = engines.clone();
            spawn_or_inline(&format!("ral-bury-{serial}"), move || {
                bury(&engines, serial, pid, session);
            });
        }
    }
}

/// An unreadable or unkillable cgroup is reported; the power-off follows regardless.
fn kill(cgroup: &str) {
    if let Err(why) = Cgroup::open(cgroup).and_then(|cgroup| cgroup.kill()) {
        eprintln!("ral-guest: {why}");
    }
}

pub(super) fn halt(engines: &SharedEngineTable, why: &str) -> Result<Infallible, String> {
    eprintln!("ral-guest: {why}");
    let all = close(engines);
    // After the close, no freeze can follow this thaw.
    if let Err(why) = maintenance::thaw() {
        eprintln!("ral-guest: {why}");
    }
    signal_engine_groups(&all, Signal::TERM);
    // Reaped leaders cannot exit again; their process groups still need the sweep.
    let mut pending: Vec<Pid> = all
        .iter()
        .filter(|(_, pidfd, _)| pidfd_send_signal(pidfd.as_fd(), 0, 0).is_ok())
        .map(|&(engine, ..)| engine)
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
    kill(EXEC_CGROUP);
    kill(ENGINE_CGROUP);
    // Flush the shared folders before their shares disappear with the machine.
    rustix::fs::sync();
    reboot(RebootCommand::PowerOff)
        .map_err(|err| format!("could not power the machine off: {err}"))?;
    Err("the kernel accepted the power-off and the machine is still running".to_string())
}

fn signal_engine_groups(engines: &[Engine], signal: Signal) {
    for (engine, pidfd, _) in engines {
        let _ = signal_engine_group(*engine, pidfd.as_fd(), signal);
    }
}

/// Each group is named by its original leader's pidfd, so a reused number reaches no stranger.
/// `ESRCH` means the group is already empty.
pub(super) fn signal_engine_group(
    engine: Pid,
    pidfd: BorrowedFd<'_>,
    signal: Signal,
) -> Result<(), String> {
    match pidfd_send_signal(pidfd, signal.as_raw(), libc::PIDFD_SIGNAL_PROCESS_GROUP) {
        Err(err) if err.raw_os_error() != Some(libc::ESRCH) => {
            let why = format!(
                "could not send {signal:?} to the process group of engine pid {}, so \
                 its commands may outlive it until the cgroup kill: {err}",
                engine.as_raw_nonzero()
            );
            eprintln!("ral-guest: {why}");
            Err(why)
        }
        _ => Ok(()),
    }
}

/// rustix's `pidfd_send_signal` takes no flags.
pub(super) fn pidfd_send_signal(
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
