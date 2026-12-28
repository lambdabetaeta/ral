use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use guest_abi::boot::Boot;
use guest_abi::codec::bounded;
use guest_abi::init::{Answer, NotReaped, SESSION_GRACE, Serial};
use guest_abi::layout;
use rustix::net::sockopt::{Timeout, set_socket_timeout};
use rustix::process::{Pid, PidfdFlags, Signal, kill_process, pidfd_open};

use super::halt::signal_engine_group;
use crate::cgroup::Cgroup;
use crate::{engine, reap, vsock};

const RESOURCE_BACKOFF: Duration = Duration::from_millis(100);
const PROLOGUE_TIMEOUT: Duration = Duration::from_secs(2);

/// An engine, its pidfd, and its session: the cgroup its commands live in.
pub(super) type Engine = (Pid, OwnedFd, Cgroup);

/// Admission closes atomically with the shutdown snapshot and pauses while `ENGINE_CGROUP` is frozen.
/// Any `serial.0 < next` absent from `live`, `dying`, and `failed` retired cleanly in `O(1)` memory.
pub(super) struct EngineTable {
    next: u64,
    open: bool,
    frozen: bool,
    live: HashMap<Serial, Engine>,
    by_pid: HashMap<Pid, Serial>,
    dying: HashSet<Serial>,
    /// Sessions of spawns whose `pidfd_open` failed, held until `attend` reaps `pid`.
    unwitnessed: HashMap<Serial, Cgroup>,
    failed: HashMap<Serial, String>,
}

/// The table, and the condition admissions and reaps wait on.
pub(super) type SharedEngineTable = Arc<(Mutex<EngineTable>, Condvar)>;

pub(super) fn new_engines() -> SharedEngineTable {
    let table = EngineTable {
        next: 0,
        open: true,
        frozen: false,
        live: HashMap::new(),
        by_pid: HashMap::new(),
        dying: HashSet::new(),
        unwitnessed: HashMap::new(),
        failed: HashMap::new(),
    };
    Arc::new((Mutex::new(table), Condvar::new()))
}

impl EngineTable {
    /// Runs `freeze` under the lock only while open, marking the table frozen on `Ok(())`.
    pub(super) fn freeze_while_open(
        &mut self,
        freeze: impl FnOnce() -> io::Result<()>,
    ) -> Option<io::Result<()>> {
        self.open.then(|| {
            let outcome = freeze();
            self.frozen |= outcome.is_ok();
            outcome
        })
    }

    fn close(&mut self) -> Vec<Engine> {
        self.open = false;
        self.frozen = false;
        std::mem::take(&mut self.live).into_values().collect()
    }

    fn is_active(&self, serial: Serial) -> bool {
        self.live.contains_key(&serial) || self.dying.contains(&serial)
    }

    /// A reason equal to the recorded one adds nothing; another is appended,
    /// up to the frame's text limit.
    fn record_failure(&mut self, serial: Serial, why: &str) {
        let why = bounded(why);
        self.failed
            .entry(serial)
            .and_modify(|known| {
                if *known != why {
                    *known = bounded(&format!("{known}; {why}")).into_owned();
                }
            })
            .or_insert_with(|| why.into_owned());
    }

    /// Sweeps the engine's process group via its pidfd, moves `serial` to `dying`, and hands its
    /// session to `attend` to bury outside the lock.
    pub(super) fn reaped(&mut self, pid: Pid) -> Option<(Serial, Cgroup)> {
        let serial = self.by_pid.remove(&pid)?;
        let session = match self.live.remove(&serial) {
            Some((pid, pidfd, session)) => {
                if let Err(why) = signal_engine_group(pid, pidfd.as_fd(), Signal::KILL) {
                    self.record_failure(serial, &why);
                }
                self.dying.insert(serial);
                session
            }
            None => self.unwitnessed.remove(&serial)?,
        };
        Some((serial, session))
    }
}

/// Mints a serial, sends it down `connection`, and spawns its engine in a fresh session; `None`
/// once the machine is stopping.
pub(super) fn admit(
    engines: &SharedEngineTable,
    connection: &OwnedFd,
    spawn: impl FnOnce(&str) -> Result<Pid, String>,
) -> Option<Result<(Serial, Pid), String>> {
    admit_with(
        engines,
        connection,
        |n| Cgroup::make(&layout::session_cgroup(n)),
        |session| session.finish(SESSION_GRACE),
        spawn,
        witness,
    )
}

/// [`admit`], with its sessions and pidfds made and ended by the functions given.
fn admit_with(
    engines: &SharedEngineTable,
    connection: &OwnedFd,
    make_session: impl FnOnce(u64) -> Result<Cgroup, String>,
    finish_session: impl FnOnce(Cgroup) -> Result<(), String>,
    spawn: impl FnOnce(&str) -> Result<Pid, String>,
    witness: impl FnOnce(Pid) -> Result<OwnedFd, String>,
) -> Option<Result<(Serial, Pid), String>> {
    let mut table = engines
        .1
        .wait_while(live(engines), |table| table.open && table.frozen)
        .unwrap_or_else(PoisonError::into_inner);
    if !table.open {
        return None;
    }
    let serial = Serial(table.next);
    table.next += 1;
    let session = match make_session(serial.0) {
        Ok(session) => session,
        Err(why) => return Some(Err(why)),
    };
    let pid = match send_prologue(connection.as_fd(), serial).and_then(|()| spawn(session.path())) {
        Ok(pid) => pid,
        Err(why) => {
            // The host may hold the serial already: its reap waits out the session's end.
            table.dying.insert(serial);
            drop(table);
            let finished = finish_session(session);
            let mut table = live(engines);
            table.dying.remove(&serial);
            let why = match finished {
                Ok(()) => why,
                Err(left) => {
                    table.record_failure(serial, &left);
                    format!("{why}; then {left}, so it stays until the machine halts")
                }
            };
            drop(table);
            engines.1.notify_all();
            return Some(Err(why));
        }
    };
    table.by_pid.insert(pid, serial);
    let admitted = match witness(pid) {
        Ok(pidfd) => {
            table.live.insert(serial, (pid, pidfd, session));
            Ok((serial, pid))
        }
        Err(why) => {
            let _ = session.kill();
            table.record_failure(serial, &why);
            table.dying.insert(serial);
            table.unwitnessed.insert(serial, session);
            Err(why)
        }
    };
    drop(table);
    Some(admitted)
}

/// Hands every live engine to shutdown, wakes waiters, and refuses all further admissions.
pub(super) fn close(engines: &SharedEngineTable) -> Vec<Engine> {
    let all = live(engines).close();
    engines.1.notify_all();
    all
}

/// Resumes admission once the engines have thawed.
pub(super) fn thawed(engines: &SharedEngineTable) {
    live(engines).frozen = false;
    engines.1.notify_all();
}

/// After its engine's reap, a session admits no one; init kills what it holds, remnants included.
pub(super) fn bury(engines: &SharedEngineTable, serial: Serial, engine: Pid, session: Cgroup) {
    bury_with(engines, serial, engine, session, |session| {
        session.finish(SESSION_GRACE)
    });
}

fn bury_with(
    engines: &SharedEngineTable,
    serial: Serial,
    engine: Pid,
    session: Cgroup,
    finish: impl FnOnce(Cgroup) -> Result<(), String>,
) {
    let engine = engine.as_raw_nonzero();
    let path = session.path().to_owned();
    let outcome = finish(session);
    match &outcome {
        Ok(()) => eprintln!(
            "ral-guest: ended session {serial} of engine pid {engine}: its commands were killed \
             and `{path}` removed"
        ),
        Err(why) => eprintln!(
            "ral-guest: could not end session {serial} of engine pid {engine}: {why}; `{path}` \
             stays until the machine halts"
        ),
    }
    let mut table = live(engines);
    table.dying.remove(&serial);
    if let Err(why) = outcome {
        table.record_failure(serial, &why);
    }
    drop(table);
    engines.1.notify_all();
}

/// Kills `serial`'s engine and session, then waits up to `patience` for their burial.
#[allow(
    clippy::significant_drop_tightening,
    reason = "the guard moves into the wait that retakes it"
)]
pub(super) fn reap_serial(
    engines: &SharedEngineTable,
    serial: Serial,
    patience: Duration,
) -> Answer {
    let mut table = live(engines);
    if serial.0 >= table.next {
        return Answer::NotReaped(NotReaped::Unknown(serial));
    }
    if let Some((pid, pidfd, session)) = table.live.get(&serial) {
        let swept = signal_engine_group(*pid, pidfd.as_fd(), Signal::KILL);
        let _ = session.kill();
        if let Err(why) = swept {
            table.record_failure(serial, &why);
        }
    } else if let Some(session) = table.unwitnessed.get(&serial) {
        let _ = session.kill();
    }
    let (table, _) = engines
        .1
        .wait_timeout_while(table, patience, |table| {
            table.open && table.is_active(serial)
        })
        .unwrap_or_else(PoisonError::into_inner);
    if !table.open || table.is_active(serial) {
        Answer::NotReaped(NotReaped::TimedOut)
    } else {
        table.failed.get(&serial).map_or(Answer::Reaped, |why| {
            Answer::NotReaped(NotReaped::Remnants(why.clone()))
        })
    }
}

/// Bounded, since admission holds the table's lock; the engine inherits the socket without a timeout.
fn send_prologue(connection: BorrowedFd<'_>, serial: Serial) -> Result<(), String> {
    let send = || -> io::Result<()> {
        let mut socket = File::from(connection.try_clone_to_owned()?);
        set_socket_timeout(&socket, Timeout::Send, Some(PROLOGUE_TIMEOUT))?;
        let wrote = serial.write_prologue(&mut socket);
        set_socket_timeout(&socket, Timeout::Send, None)?;
        wrote
    };
    send().map_err(|err| {
        format!(
            "could not send engine serial {serial} down the host's dial within {} s: {err}",
            PROLOGUE_TIMEOUT.as_secs()
        )
    })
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

pub(super) fn accept_backoff(err: &io::Error) -> Option<Duration> {
    match err.raw_os_error()? {
        libc::ECONNABORTED | libc::EPROTO | libc::EAGAIN => Some(Duration::ZERO),
        libc::EMFILE | libc::ENFILE | libc::ENOMEM | libc::ENOBUFS => Some(RESOURCE_BACKOFF),
        _ => None,
    }
}

/// Non-host peers are dropped; fatal accept errors end the session.
pub(super) fn make_engines(listener: &OwnedFd, boot: &Boot, engines: &SharedEngineTable) {
    loop {
        match vsock::accept_from_host(listener) {
            Ok(None) => eprintln!("ral-guest: refused a dial that was not the host's"),
            Ok(Some(conn)) => {
                let spawned = admit(engines, &conn, |session| {
                    engine::spawn(boot, &conn, session)
                });
                match spawned {
                    None => return eprintln!("ral-guest: the machine is stopping; dial dropped"),
                    Some(Ok((serial, pid))) => eprintln!(
                        "ral-guest: engine {serial} running as pid {} for the host's dial",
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

/// Runs `work` on a thread named `name`, or inline if none can start: `work` may carry an
/// obligation, such as a session to bury, that must not be dropped.
pub(super) fn spawn_or_inline(name: &str, work: impl FnOnce() + Send + 'static) {
    let slot = Arc::new(Mutex::new(Some(work)));
    let take = |slot: &Mutex<Option<_>>| slot.lock().unwrap_or_else(PoisonError::into_inner).take();
    let spawned = std::thread::Builder::new().name(name.to_owned()).spawn({
        let slot = Arc::clone(&slot);
        move || {
            if let Some(work) = take(&slot) {
                work();
            }
        }
    });
    if let Err(err) = spawned {
        eprintln!("ral-guest: could not start thread `{name}`: {err}; running inline");
        if let Some(work) = take(&slot) {
            work();
        }
    }
}

/// A panicked worker leaves the table consistent; poison recovery is safe.
pub(super) fn live(engines: &SharedEngineTable) -> MutexGuard<'_, EngineTable> {
    engines.0.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixStream;
    use std::process::{Child, Command};

    use super::*;
    use crate::cgroup::tests::Delegated;
    use crate::init::halt::pidfd_send_signal;

    /// Bounds every read of a helper's control socket.
    const WAIT: Duration = Duration::from_secs(10);

    /// A plain directory stands in for the session in unprivileged tests.
    fn stand_in() -> Cgroup {
        Cgroup::open(&std::env::temp_dir().to_string_lossy()).unwrap()
    }

    /// Admits `pid` in `session`.
    fn admit_one(
        engines: &SharedEngineTable,
        session: Cgroup,
        pid: Pid,
        witness: impl FnOnce(Pid) -> Result<OwnedFd, String>,
    ) -> Result<(Serial, Pid), String> {
        let (_host, guest) = UnixStream::pair().unwrap();
        admit_with(
            engines,
            &OwnedFd::from(guest),
            |_| Ok(session),
            |_| unreachable!("the spawn succeeds"),
            |_| Ok(pid),
            witness,
        )
        .expect("the fleet is open")
    }

    fn sleeper() -> Child {
        Command::new("sleep").arg("60").spawn().unwrap()
    }

    fn admit_sleeper(engines: &SharedEngineTable) -> (Serial, Pid, Child) {
        let child = sleeper();
        let admitted = admit_one(engines, stand_in(), Pid::from_child(&child), witness);
        let (serial, pid) = admitted.expect("a witnessed spawn");
        (serial, pid, child)
    }

    fn stop(mut child: Child) {
        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn admission_closes_with_the_snapshot() {
        let engines = new_engines();
        let (s0, pid0, root) = admit_sleeper(&engines);
        let (s1, pid1, other) = admit_sleeper(&engines);
        assert_eq!((s0, s1), (Serial(0), Serial(1)));
        let closed: HashSet<Pid> = close(&engines).into_iter().map(|(pid, ..)| pid).collect();
        assert_eq!(closed, HashSet::from([pid0, pid1]));
        let (_host, guest) = UnixStream::pair().unwrap();
        assert!(admit(&engines, &OwnedFd::from(guest), |_| unreachable!()).is_none());
        assert_eq!(live(&engines).next, 2, "a closed fleet mints no new serial");
        stop(root);
        stop(other);
    }

    #[test]
    fn reap_reports_remnants_and_timeouts() {
        let engines = new_engines();
        let (s0, pid0, first) = admit_sleeper(&engines);
        let (s1, _, second) = admit_sleeper(&engines);
        assert_eq!(
            reap_serial(&engines, s1, Duration::ZERO),
            Answer::NotReaped(NotReaped::TimedOut)
        );
        stop(first);
        let (_, session0) = live(&engines).reaped(pid0).unwrap();
        let waiter = std::thread::spawn({
            let engines = engines.clone();
            move || reap_serial(&engines, s0, WAIT)
        });
        bury_with(&engines, s0, pid0, session0, |_| {
            Err("pids 42 remain".to_owned())
        });
        assert_eq!(
            waiter.join().unwrap(),
            Answer::NotReaped(NotReaped::Remnants("pids 42 remain".to_owned()))
        );
        stop(second);
    }

    #[test]
    fn admit_waits_out_maintenance_freezes_without_holding_the_lock() {
        let engines = new_engines();
        assert!(live(&engines).freeze_while_open(|| Ok(())).is_some());
        let worker = std::thread::spawn({
            let engines = engines.clone();
            move || admit_sleeper(&engines)
        });
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(live(&engines).next, 0, "a frozen fleet admits no one");
        thawed(&engines);
        let (serial, _, child) = worker.join().unwrap();
        assert_eq!(serial, Serial(0));
        stop(child);
        close(&engines);
        let refused = live(&engines).freeze_while_open(|| unreachable!());
        assert!(refused.is_none(), "nothing freezes after the close");
    }

    #[test]
    fn an_unwitnessed_spawn_is_never_certified_reaped() {
        let engines = new_engines();
        let child = sleeper();
        let pid = Pid::from_child(&child);
        let refuse = |_| Err("pidfd_open refused".to_owned());
        assert!(admit_one(&engines, stand_in(), pid, refuse).is_err());
        stop(child);
        let (serial, session) = live(&engines).reaped(pid).expect("unwitnessed tracked");
        bury_with(&engines, serial, pid, session, |_| Ok(()));
        assert_eq!(
            reap_serial(&engines, serial, WAIT),
            Answer::NotReaped(NotReaped::Remnants("pidfd_open refused".to_owned()))
        );
    }

    #[test]
    fn pidfd_group_sweep_kills_descendants() {
        use std::os::unix::process::CommandExt;

        let own = pidfd_open(rustix::process::getpid(), PidfdFlags::empty()).unwrap();
        if let Err(err) = pidfd_send_signal(own.as_fd(), 0, libc::PIDFD_SIGNAL_PROCESS_GROUP)
            && err.raw_os_error() == Some(libc::EINVAL)
        {
            return eprintln!("skipping: PIDFD_SIGNAL_PROCESS_GROUP needs Linux 6.9");
        }
        let (mut descendant, theirs) = UnixStream::pair().unwrap();
        descendant.set_read_timeout(Some(WAIT)).unwrap();
        // The leader exits at once; its `sleep` holds `theirs` until killed.
        let mut leader = Command::new("/bin/sh")
            .args(["-c", "sleep 30 & exit 0"])
            .stdout(OwnedFd::from(theirs))
            .process_group(0)
            .spawn()
            .unwrap();
        let engines = new_engines();
        let (_, pid) = admit_one(&engines, stand_in(), Pid::from_child(&leader), witness).unwrap();
        assert!(leader.wait().unwrap().success());
        live(&engines).reaped(pid).expect("the admitted engine");
        ended(&mut descendant);
    }

    /// `session-<n>` under `tree`, its leaf `exec-0` holding a `setsid -f`
    /// daemon, as an adopted remnant: it says its pid, `timeout`'s, on the
    /// returned socket, then waits, under that hard timeout, for the socket
    /// to close.
    fn session_with_daemon(tree: &str, n: u64) -> (Cgroup, UnixStream) {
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

    #[test]
    fn an_engines_end_kills_its_session_and_spares_its_siblings() {
        let Some(tree) = Delegated::open("fleet") else {
            return;
        };
        let engines = new_engines();
        let (session_a, mut daemon_a) = session_with_daemon(tree.path(), 0);
        let (session_b, mut daemon_b) = session_with_daemon(tree.path(), 1);
        let (child_a, child_b) = (sleeper(), sleeper());
        let (sa, a) = admit_one(&engines, session_a, Pid::from_child(&child_a), witness).unwrap();
        let (sb, b) = admit_one(&engines, session_b, Pid::from_child(&child_b), witness).unwrap();

        stop(child_a);
        let (_, reaped_a) = live(&engines).reaped(a).expect("the reaped engine");
        bury(&engines, sa, a, reaped_a);
        ended(&mut daemon_a);
        assert!(!std::path::Path::new(&format!("{}/session-0", tree.path())).exists());
        assert!(populated(&format!("{}/session-1/exec-0", tree.path())));

        stop(child_b);
        let (_, reaped_b) = live(&engines).reaped(b).expect("the reaped engine");
        bury(&engines, sb, b, reaped_b);
        ended(&mut daemon_b);
        assert!(!std::path::Path::new(&format!("{}/session-1", tree.path())).exists());
    }
}
