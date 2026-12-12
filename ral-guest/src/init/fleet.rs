use std::io;
use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use guest_abi::boot::Boot;
use guest_abi::layout;
use rustix::process::{Pid, PidfdFlags, Signal, kill_process, pidfd_open};

use crate::cgroup::Cgroup;
use crate::{engine, reap, vsock};

const RESOURCE_BACKOFF: Duration = Duration::from_millis(100);
/// How long an ended session's processes get to die before init reports them.
const SESSION_GRACE: Duration = Duration::from_secs(2);

/// An engine, its pidfd, and its session: the cgroup its commands live in.
pub(super) type Engine = (Pid, OwnedFd, Cgroup);

/// Admission closes atomically with the shutdown snapshot.
/// Each engine's pidfd is opened before anything can reap it.
pub(super) struct Fleet {
    engines: Vec<Engine>,
    /// Never reused, so a session left behind for halt keeps its name to itself.
    next: u64,
    open: bool,
}

impl Fleet {
    /// `spawn` starts the root engine in the session it is given.
    pub(super) fn new(
        spawn: impl FnOnce(&str) -> Result<Pid, String>,
    ) -> Result<(Self, Pid), String> {
        let mut fleet = Self {
            engines: Vec::new(),
            next: 0,
            open: true,
        };
        let root = fleet.enlist(spawn)?;
        Ok((fleet, root))
    }

    pub(super) fn admit(
        &mut self,
        spawn: impl FnOnce(&str) -> Result<Pid, String>,
    ) -> Option<Result<Pid, String>> {
        self.open.then(|| self.enlist(spawn))
    }

    /// The session is made before the spawn and ended on every failure after it.
    fn enlist(&mut self, spawn: impl FnOnce(&str) -> Result<Pid, String>) -> Result<Pid, String> {
        let n = self.next;
        self.next += 1;
        let session = Cgroup::make(&layout::session_cgroup(n))?;
        match spawn(session.path()).and_then(|pid| Ok((pid, witness(pid)?))) {
            Ok((pid, pidfd)) => {
                self.engines.push((pid, pidfd, session));
                Ok(pid)
            }
            Err(why) => Err(match session.finish(SESSION_GRACE) {
                Ok(()) => why,
                Err(left) => format!("{why}; then {left}, so it stays until the machine halts"),
            }),
        }
    }

    /// Under the lock, `act` cannot follow [`Fleet::close`].
    pub(super) fn while_open<T>(&self, act: impl FnOnce() -> T) -> Option<T> {
        self.open.then(act)
    }

    /// Hands every engine to the shutdown; nothing is admitted after.
    pub(super) fn close(&mut self) -> Vec<Engine> {
        self.open = false;
        std::mem::take(&mut self.engines)
    }

    /// The session of a reaped engine, for [`end`] once the lock is released.
    /// `pid` was not reaped while recorded, so it cannot name a later process.
    pub(super) fn forget(&mut self, pid: Pid) -> Option<Cgroup> {
        let at = self
            .engines
            .iter()
            .position(|(engine, ..)| *engine == pid)?;
        let (_, _, session) = self.engines.remove(at);
        Some(session)
    }
}

/// After its engine's reap, a session admits no one; init kills what it holds, remnants included.
pub(super) fn end(engine: Pid, session: Cgroup) {
    let engine = engine.as_raw_nonzero();
    let path = session.path().to_owned();
    match session.finish(SESSION_GRACE) {
        Ok(()) => eprintln!(
            "ral-guest: ended the session of engine pid {engine}: its commands were killed and \
             `{path}` removed"
        ),
        Err(why) => eprintln!(
            "ral-guest: could not end the session of engine pid {engine}: {why}; `{path}` stays \
             until the machine halts"
        ),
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
                let spawned = live(engines).admit(|session| engine::spawn(boot, &conn, session));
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
    use std::io::Read;
    use std::os::unix::net::UnixStream;
    use std::process::{Child, Command};

    use super::*;
    use crate::cgroup::tests::Delegated;

    /// Bounds every read of a helper's control socket.
    const WAIT: Duration = Duration::from_secs(10);

    /// A plain directory stands in for the session; these tests never end one.
    fn stand_in() -> Cgroup {
        Cgroup::open(&std::env::temp_dir().to_string_lossy()).unwrap()
    }

    fn engine(session: Cgroup) -> (Child, Engine) {
        let child = Command::new("sleep").arg("60").spawn().unwrap();
        let pid = Pid::from_child(&child);
        (child, (pid, witness(pid).unwrap(), session))
    }

    fn fleet(engines: Vec<Engine>) -> Fleet {
        Fleet {
            engines,
            next: 0,
            open: true,
        }
    }

    fn stop(mut child: Child) {
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn admission_closes_with_the_snapshot() {
        let (root, root_engine) = engine(stand_in());
        let (other, other_engine) = engine(stand_in());
        let pids = [root_engine.0, other_engine.0];
        let mut fleet = fleet(vec![root_engine, other_engine]);
        let closed: Vec<Pid> = fleet.close().into_iter().map(|(pid, ..)| pid).collect();
        assert_eq!(closed, pids);
        assert_eq!(fleet.admit(|_| unreachable!()), None);
        assert!(fleet.engines.is_empty());
        assert_eq!(fleet.next, 0, "a closed fleet makes no session");
        stop(root);
        stop(other);
    }

    #[test]
    fn a_forgotten_engine_hands_over_its_session_once() {
        let (root, root_engine) = engine(stand_in());
        let (other, other_engine) = engine(stand_in());
        let pids = [root_engine.0, other_engine.0];
        let mut fleet = fleet(vec![root_engine, other_engine]);
        assert!(fleet.forget(pids[1]).is_some());
        assert!(fleet.forget(pids[1]).is_none());
        let left: Vec<Pid> = fleet.close().into_iter().map(|(pid, ..)| pid).collect();
        assert_eq!(left, [pids[0]]);
        stop(root);
        stop(other);
    }

    #[test]
    fn nothing_runs_while_open_after_the_close() {
        let mut fleet = fleet(Vec::new());
        assert_eq!(fleet.while_open(|| 1), Some(1));
        fleet.close();
        assert_eq!(fleet.while_open(|| -> i32 { unreachable!() }), None);
    }

    /// `session-<n>` under `tree`, its leaf `exec-0` holding a `setsid -f`
    /// daemon, as an adopted remnant: it says its pid, `timeout`'s, on the
    /// returned socket, then waits, under that hard timeout, for the socket
    /// to close.
    fn session_with_daemon(tree: &str, n: u64) -> (Cgroup, UnixStream) {
        use std::os::fd::{AsRawFd, OwnedFd};
        use std::os::unix::process::CommandExt;

        let path = format!("{tree}/session-{n}");
        let session = Cgroup::make(&path).unwrap_or_else(|why| panic!("{why}"));
        let leaf = format!("{path}/exec-0");
        std::fs::create_dir(&leaf).unwrap();
        let procs = std::fs::File::options()
            .write(true)
            .open(format!("{leaf}/cgroup.procs"))
            .unwrap();
        let (mut ours, theirs) = UnixStream::pair().unwrap();
        ours.set_read_timeout(Some(WAIT)).unwrap();
        let mut daemon = Command::new("/usr/bin/setsid");
        daemon
            .args(["-f", "/usr/bin/timeout", "60", "/bin/sh", "-c"])
            .arg("echo $PPID; exec cat >/dev/null")
            .stdin(OwnedFd::from(theirs.try_clone().unwrap()))
            .stdout(OwnedFd::from(theirs));
        let procs = procs.as_raw_fd();
        // SAFETY: one write of a static byte on an inherited descriptor.
        unsafe {
            daemon.pre_exec(move || {
                if libc::write(procs, b"0".as_ptr().cast(), 1) == 1 {
                    Ok(())
                } else {
                    Err(io::Error::last_os_error())
                }
            });
        }
        assert!(
            daemon.status().unwrap().success(),
            "setsid -f returns at once"
        );
        let mut line = Vec::new();
        let mut byte = [0];
        while ours.read(&mut byte).expect("the daemon says its pid") == 1 && byte[0] != b'\n' {
            line.push(byte[0]);
        }
        assert!(
            String::from_utf8(line).unwrap().parse::<u32>().is_ok(),
            "the daemon says its pid"
        );
        (session, ours)
    }

    /// Evidence of death: every holder of the daemon's end is gone.
    fn ended(ours: &mut UnixStream) {
        let mut rest = Vec::new();
        ours.read_to_end(&mut rest)
            .expect("the daemon still held its socket");
    }

    fn populated(path: &str) -> bool {
        std::fs::read_to_string(format!("{path}/cgroup.events"))
            .unwrap()
            .lines()
            .any(|line| line == "populated 1")
    }

    /// Acceptance 9, as far as a test reaches without a guest boot: an
    /// engine killed outright and reaped is forgotten, and its session's end
    /// kills the daemon it held and removes the session with its leaves; a
    /// sibling session's leaves survive. A guest boot must still show init's
    /// own `attend` reaping a real engine, its console line, and a daemon
    /// that ral itself adopted.
    #[test]
    fn an_engines_end_kills_its_session_and_spares_its_siblings() {
        let Some(tree) = Delegated::open("fleet") else {
            return;
        };
        let (session_a, mut daemon_a) = session_with_daemon(tree.path(), 0);
        let (session_b, mut daemon_b) = session_with_daemon(tree.path(), 1);
        let (engine_a, record_a) = engine(session_a);
        let (engine_b, record_b) = engine(session_b);
        let (a, b) = (record_a.0, record_b.0);
        let mut fleet = fleet(vec![record_a, record_b]);

        stop(engine_a);
        end(a, fleet.forget(a).expect("the reaped engine's session"));
        ended(&mut daemon_a);
        assert!(!std::path::Path::new(&format!("{}/session-0", tree.path())).exists());
        assert!(populated(&format!("{}/session-1/exec-0", tree.path())));

        stop(engine_b);
        end(b, fleet.forget(b).expect("the reaped engine's session"));
        ended(&mut daemon_b);
        assert!(!std::path::Path::new(&format!("{}/session-1", tree.path())).exists());
    }
}
