use std::io;
use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use guest_abi::boot::Boot;
use rustix::process::{Pid, PidfdFlags, Signal, kill_process, pidfd_open};

use crate::{engine, reap, vsock};

const RESOURCE_BACKOFF: Duration = Duration::from_millis(100);

/// Admission closes atomically with the shutdown snapshot.
/// Each engine's pidfd is opened before anything can reap it.
pub(super) struct Fleet {
    engines: Vec<(Pid, OwnedFd)>,
    open: bool,
}

impl Fleet {
    /// `root` must be unreaped.
    pub(super) fn new(root: Pid) -> Result<Self, String> {
        Ok(Self {
            engines: vec![(root, witness(root)?)],
            open: true,
        })
    }

    pub(super) fn admit(
        &mut self,
        spawn: impl FnOnce() -> Result<Pid, String>,
    ) -> Option<Result<Pid, String>> {
        self.open.then(|| {
            let pid = spawn()?;
            self.engines.push((pid, witness(pid)?));
            Ok(pid)
        })
    }

    /// Under the lock, `act` cannot follow [`Fleet::close`].
    pub(super) fn while_open<T>(&self, act: impl FnOnce() -> T) -> Option<T> {
        self.open.then(act)
    }

    /// Hands every engine to the shutdown; nothing is admitted after.
    pub(super) fn close(&mut self) -> Vec<(Pid, OwnedFd)> {
        self.open = false;
        std::mem::take(&mut self.engines)
    }

    pub(super) fn forget(&mut self, pid: Pid) -> bool {
        let before = self.engines.len();
        self.engines.retain(|&(p, _)| p != pid);
        self.engines.len() != before
    }
}

/// `engine` is unreaped, so both its pidfd and its kill name this engine.
fn witness(engine: Pid) -> Result<OwnedFd, String> {
    pidfd_open(engine, PidfdFlags::empty()).map_err(|err| {
        let fate = match kill_process(engine, Signal::KILL) {
            Ok(()) => "it was killed".to_string(),
            Err(kill) => format!("killing it failed too ({kill}), so it may still be running"),
        };
        format!(
            "refused engine pid {}: could not open a pidfd on it ({err}), and without one the \
             shutdown cannot signal its process group by identity; {fate}",
            engine.as_raw_nonzero()
        )
    })
}

pub(super) type Engines = Arc<Mutex<Fleet>>;

pub(super) fn accept_backoff(err: &io::Error) -> Option<Duration> {
    match err.raw_os_error()? {
        libc::ECONNABORTED | libc::EPROTO | libc::EAGAIN => Some(Duration::ZERO),
        libc::EMFILE | libc::ENFILE | libc::ENOMEM | libc::ENOBUFS => Some(RESOURCE_BACKOFF),
        _ => None,
    }
}

/// Non-host peers are dropped; fatal accept errors end the session.
pub(super) fn make_engines(listener: &OwnedFd, boot: &Boot, engines: &Engines) {
    loop {
        match vsock::accept_from_host(listener) {
            Ok(None) => eprintln!("ral-guest: refused a dial that was not the host's"),
            Ok(Some(conn)) => {
                // Spawn under the lock so reaping and shutdown cannot miss an unrecorded child.
                let spawned = live(engines).admit(|| engine::spawn(boot, &conn));
                match spawned {
                    None => return eprintln!("ral-guest: the machine is stopping; dial dropped"),
                    Some(Ok(pid)) => eprintln!(
                        "ral-guest: engine running as pid {} for the host's dial",
                        pid.as_raw_nonzero()
                    ),
                    Some(Err(err)) => eprintln!("ral-guest: {err}"),
                }
            }
            Err(err) => match accept_backoff(&err) {
                Some(pause) => {
                    eprintln!("ral-guest: the engine factory will retry an accept: {err}");
                    std::thread::sleep(pause);
                }
                None => {
                    return reap::fail(format!(
                        "the engine factory stopped accepting the host's dials: {err}"
                    ));
                }
            },
        }
    }
}

/// A panicked pusher leaves the fleet consistent; poison recovery is safe.
pub(super) fn live(engines: &Engines) -> MutexGuard<'_, Fleet> {
    engines.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::process::{Child, Command};

    use super::*;

    fn child() -> (Child, Pid) {
        let child = Command::new("sleep").arg("60").spawn().unwrap();
        let pid = Pid::from_child(&child);
        (child, pid)
    }

    fn end(mut child: Child) {
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn admission_closes_with_the_snapshot() {
        let (root, root_pid) = child();
        let (other, other_pid) = child();
        let mut fleet = Fleet::new(root_pid).unwrap();
        assert_eq!(fleet.admit(|| Ok(other_pid)), Some(Ok(other_pid)));
        let closed: Vec<Pid> = fleet.close().into_iter().map(|(pid, _)| pid).collect();
        assert_eq!(closed, [root_pid, other_pid]);
        assert_eq!(fleet.admit(|| unreachable!()), None);
        assert!(fleet.engines.is_empty());
        end(root);
        end(other);
    }

    #[test]
    fn nothing_runs_while_open_after_the_close() {
        let (root, root_pid) = child();
        let mut fleet = Fleet::new(root_pid).unwrap();
        assert_eq!(fleet.while_open(|| 1), Some(1));
        fleet.close();
        assert_eq!(fleet.while_open(|| -> i32 { unreachable!() }), None);
        end(root);
    }
}
