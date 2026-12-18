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
pub(super) struct Fleet {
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

/// The fleet, and the condition admissions and reaps wait on.
pub(super) type Engines = Arc<(Mutex<Fleet>, Condvar)>;

pub(super) fn new_engines() -> Engines {
    let fleet = Fleet {
        next: 0,
        open: true,
        frozen: false,
        live: HashMap::new(),
        by_pid: HashMap::new(),
        dying: HashSet::new(),
        unwitnessed: HashMap::new(),
        failed: HashMap::new(),
    };
    Arc::new((Mutex::new(fleet), Condvar::new()))
}

impl Fleet {
    /// Runs `freeze` under the lock only while open, marking the fleet frozen on `Ok(())`.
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

    /// A reason equal to the recorded one adds nothing; another is appended, bounded as the wire
    /// bounds it.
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
    engines: &Engines,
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
    engines: &Engines,
    connection: &OwnedFd,
    make_session: impl FnOnce(u64) -> Result<Cgroup, String>,
    finish_session: impl FnOnce(Cgroup) -> Result<(), String>,
    spawn: impl FnOnce(&str) -> Result<Pid, String>,
    witness: impl FnOnce(Pid) -> Result<OwnedFd, String>,
) -> Option<Result<(Serial, Pid), String>> {
    let mut fleet = engines
        .1
        .wait_while(live(engines), |fleet| fleet.open && fleet.frozen)
        .unwrap_or_else(PoisonError::into_inner);
    if !fleet.open {
        return None;
    }
    let serial = Serial(fleet.next);
    fleet.next += 1;
    let session = match make_session(serial.0) {
        Ok(session) => session,
        Err(why) => return Some(Err(why)),
    };
    let pid = match send_prologue(connection.as_fd(), serial).and_then(|()| spawn(session.path())) {
        Ok(pid) => pid,
        Err(why) => {
            // The host may hold the serial already: its reap waits out the session's end.
            fleet.dying.insert(serial);
            drop(fleet);
            let finished = finish_session(session);
            let mut fleet = live(engines);
            fleet.dying.remove(&serial);
            let why = match finished {
                Ok(()) => why,
                Err(left) => {
                    fleet.record_failure(serial, &left);
                    format!("{why}; then {left}, so it stays until the machine halts")
                }
            };
            drop(fleet);
            engines.1.notify_all();
            return Some(Err(why));
        }
    };
    fleet.by_pid.insert(pid, serial);
    let admitted = match witness(pid) {
        Ok(pidfd) => {
            fleet.live.insert(serial, (pid, pidfd, session));
            Ok((serial, pid))
        }
        Err(why) => {
            let _ = session.kill();
            fleet.record_failure(serial, &why);
            fleet.dying.insert(serial);
            fleet.unwitnessed.insert(serial, session);
            Err(why)
        }
    };
    drop(fleet);
    Some(admitted)
}

/// Hands every live engine to shutdown, wakes waiters, and refuses all further admissions.
pub(super) fn close(engines: &Engines) -> Vec<Engine> {
    let all = live(engines).close();
    engines.1.notify_all();
    all
}

/// Resumes admission once the engines have thawed.
pub(super) fn thawed(engines: &Engines) {
    live(engines).frozen = false;
    engines.1.notify_all();
}

/// After its engine's reap, a session admits no one; init kills what it holds, remnants included.
pub(super) fn bury(engines: &Engines, serial: Serial, engine: Pid, session: Cgroup) {
    bury_with(engines, serial, engine, session, |session| {
        session.finish(SESSION_GRACE)
    });
}

fn bury_with(
    engines: &Engines,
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
    let mut fleet = live(engines);
    fleet.dying.remove(&serial);
    if let Err(why) = outcome {
        fleet.record_failure(serial, &why);
    }
    drop(fleet);
    engines.1.notify_all();
}

/// Kills `serial`'s engine and session, then waits up to `patience` for their burial.
#[allow(
    clippy::significant_drop_tightening,
    reason = "the guard moves into the wait that retakes it"
)]
pub(super) fn reap_serial(engines: &Engines, serial: Serial, patience: Duration) -> Answer {
    let mut fleet = live(engines);
    if serial.0 >= fleet.next {
        return Answer::NotReaped(NotReaped::Unknown(serial));
    }
    if let Some((pid, pidfd, session)) = fleet.live.get(&serial) {
        let swept = signal_engine_group(*pid, pidfd.as_fd(), Signal::KILL);
        let _ = session.kill();
        if let Err(why) = swept {
            fleet.record_failure(serial, &why);
        }
    } else if let Some(session) = fleet.unwitnessed.get(&serial) {
        let _ = session.kill();
    }
    let (fleet, _) = engines
        .1
        .wait_timeout_while(fleet, patience, |fleet| {
            fleet.open && fleet.is_active(serial)
        })
        .unwrap_or_else(PoisonError::into_inner);
    if !fleet.open || fleet.is_active(serial) {
        Answer::NotReaped(NotReaped::TimedOut)
    } else {
        fleet.failed.get(&serial).map_or(Answer::Reaped, |why| {
            Answer::NotReaped(NotReaped::Remnants(why.clone()))
        })
    }
}

/// Bounded, since admission holds the fleet's lock; the engine inherits the wire unbounded.
fn send_prologue(connection: BorrowedFd<'_>, serial: Serial) -> Result<(), String> {
    let send = || -> io::Result<()> {
        let mut wire = File::from(connection.try_clone_to_owned()?);
        set_socket_timeout(&wire, Timeout::Send, Some(PROLOGUE_TIMEOUT))?;
        let wrote = serial.write_prologue(&mut wire);
        set_socket_timeout(&wire, Timeout::Send, None)?;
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
pub(super) fn make_engines(listener: &OwnedFd, boot: &Boot, engines: &Engines) {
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

/// A panicked worker leaves the fleet consistent; poison recovery is safe.
pub(super) fn live(engines: &Engines) -> MutexGuard<'_, Fleet> {
    engines.0.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixStream;
    use std::process::{Child, Command};
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;
    use crate::cgroup::tests::Delegated;
    use crate::init::halt::pidfd_send_signal;

    /// Bounds every read of a helper's control socket.
    const WAIT: Duration = Duration::from_secs(10);

    /// A plain directory stands in for the session in unprivileged tests.
    fn stand_in() -> Cgroup {
        Cgroup::open(&std::env::temp_dir().to_string_lossy()).unwrap()
    }

    fn socket_pair() -> (UnixStream, OwnedFd) {
        let (host, guest) = UnixStream::pair().unwrap();
        host.set_read_timeout(Some(WAIT)).unwrap();
        (host, OwnedFd::from(guest))
    }

    /// Admits what `spawn` starts in `session`, checking the dial's prologue names its serial.
    fn admit_one<T>(
        engines: &Engines,
        session: Cgroup,
        spawn: impl FnOnce() -> (Pid, T),
        witness: impl FnOnce(Pid) -> Result<OwnedFd, String>,
    ) -> (Result<(Serial, Pid), String>, T) {
        let (mut host, guest) = socket_pair();
        let mut kept = None;
        let admitted = admit_with(
            engines,
            &guest,
            |_| Ok(session),
            |_| unreachable!("the spawn succeeds"),
            |_| {
                let (pid, held) = spawn();
                kept = Some(held);
                Ok(pid)
            },
            witness,
        )
        .expect("the fleet is open");
        if let Ok((serial, _)) = &admitted {
            assert_eq!(Serial::read_prologue(&mut host).unwrap(), *serial);
        }
        (admitted, kept.unwrap())
    }

    fn sleeper() -> (Pid, Child) {
        let child = Command::new("sleep").arg("60").spawn().unwrap();
        (Pid::from_child(&child), child)
    }

    fn admit_sleeper(engines: &Engines) -> (Serial, Pid, Child) {
        let (admitted, child) = admit_one(engines, stand_in(), sleeper, witness);
        let (serial, pid) = admitted.expect("a witnessed spawn");
        (serial, pid, child)
    }

    /// Whether admission refuses a dial without running anything.
    fn shut(engines: &Engines) -> bool {
        let (_host, guest) = socket_pair();
        admit_with(
            engines,
            &guest,
            |_| unreachable!(),
            |_| unreachable!(),
            |_| unreachable!(),
            witness,
        )
        .is_none()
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
        assert!(shut(&engines));
        assert_eq!(live(&engines).next, 2, "a closed fleet mints no new serial");
        stop(root);
        stop(other);
    }

    #[test]
    fn retired_engine_zero_leaves_o1_state_without_closing_the_fleet() {
        if !supports_pidfd_process_group() {
            return;
        }
        let engines = new_engines();
        let (s0, pid0, root) = admit_sleeper(&engines);
        let (s1, _, other) = admit_sleeper(&engines);
        stop(root);
        let (reaped, session) = live(&engines).reaped(pid0).expect("engine 0 was live");
        assert_eq!(reaped, s0);
        bury_with(&engines, s0, pid0, session, |_| Ok(()));
        let fleet = live(&engines);
        assert!(fleet.open, "burying engine 0 never closes PID 1's fleet");
        assert!(!fleet.by_pid.contains_key(&pid0) && fleet.live.contains_key(&s1));
        drop(fleet);
        assert_eq!(reap_serial(&engines, s0, WAIT), Answer::Reaped);
        assert_eq!(
            reap_serial(&engines, Serial(99), WAIT),
            Answer::NotReaped(NotReaped::Unknown(Serial(99)))
        );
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
    fn nothing_freezes_after_the_close() {
        let engines = new_engines();
        assert!(matches!(
            live(&engines).freeze_while_open(|| Err(io::Error::other("refused"))),
            Some(Err(_))
        ));
        assert!(!live(&engines).frozen);
        assert!(matches!(
            live(&engines).freeze_while_open(|| Ok(())),
            Some(Ok(()))
        ));
        assert!(live(&engines).frozen);
        close(&engines);
        assert!(!live(&engines).frozen);
        assert!(
            live(&engines)
                .freeze_while_open(|| unreachable!())
                .is_none()
        );
    }

    #[test]
    fn admit_waits_out_maintenance_freezes_without_holding_the_lock() {
        let engines = new_engines();
        let freeze = || assert!(live(&engines).freeze_while_open(|| Ok(())).is_some());
        freeze();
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

        freeze();
        let closed = std::thread::spawn({
            let engines = engines.clone();
            move || shut(&engines)
        });
        std::thread::sleep(Duration::from_millis(20));
        close(&engines);
        assert!(closed.join().unwrap());
    }

    #[test]
    fn pre_spawn_failure_finishes_its_session_outside_the_lock() {
        let engines = new_engines();
        let (_host, guest) = socket_pair();
        let observed_dying = AtomicBool::new(false);
        let outcome = admit_with(
            &engines,
            &guest,
            |_| Ok(stand_in()),
            |_| {
                observed_dying.store(live(&engines).dying.contains(&Serial(0)), Ordering::SeqCst);
                Ok(())
            },
            |_| Err("exec failed".to_owned()),
            witness,
        );
        assert_eq!(outcome, Some(Err("exec failed".to_owned())));
        assert!(
            observed_dying.load(Ordering::SeqCst),
            "the session finishes unlocked, its serial dying meanwhile"
        );
        assert_eq!(reap_serial(&engines, Serial(0), WAIT), Answer::Reaped);
    }

    fn supports_pidfd_process_group() -> bool {
        let self_fd = pidfd_open(rustix::process::getpid(), PidfdFlags::empty()).unwrap();
        match pidfd_send_signal(self_fd.as_fd(), 0, libc::PIDFD_SIGNAL_PROCESS_GROUP) {
            Err(err) if err.raw_os_error() == Some(libc::EINVAL) => {
                eprintln!("skipping PIDFD_SIGNAL_PROCESS_GROUP test on pre-6.9 host kernel");
                false
            }
            _ => true,
        }
    }

    #[test]
    fn an_unwitnessed_spawn_is_never_certified_reaped() {
        let engines = new_engines();
        let (admitted, child) = admit_one(&engines, stand_in(), sleeper, |_| {
            Err("pidfd_open refused".to_owned())
        });
        assert_eq!(admitted, Err("pidfd_open refused".to_owned()));
        let pid = Pid::from_child(&child);
        stop(child);
        let (serial, session) = live(&engines).reaped(pid).expect("unwitnessed tracked");
        bury_with(&engines, serial, pid, session, |_| Ok(()));
        assert_eq!(
            reap_serial(&engines, serial, WAIT),
            Answer::NotReaped(NotReaped::Remnants("pidfd_open refused".to_owned()))
        );
    }

    /// A `setsid()` leader whose background `sleep 30` says `ok` on the returned socket and
    /// holds it; the leader then exits at once, or sleeps if `stay_alive`.
    fn group_with_descendant(stay_alive: bool) -> (Pid, (Child, UnixStream)) {
        use std::os::unix::process::CommandExt;

        let (mut ours, theirs) = UnixStream::pair().unwrap();
        ours.set_read_timeout(Some(WAIT)).unwrap();
        let leader = if stay_alive {
            "exec sleep 30"
        } else {
            "exit 0"
        };
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", &format!("(printf 'ok\\n'; exec sleep 30) & {leader}")])
            .stdin(std::process::Stdio::null())
            .stdout(OwnedFd::from(theirs))
            .stderr(std::process::Stdio::null());
        // SAFETY: `setsid` is async-signal-safe between fork and exec.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
        let child = cmd.spawn().unwrap();
        let mut ack = [0u8; 3];
        ours.read_exact(&mut ack).expect("the descendant says ok");
        assert_eq!(&ack, b"ok\n");
        (Pid::from_child(&child), (child, ours))
    }

    #[test]
    fn pidfd_group_sweep_kills_descendants_on_spontaneous_and_reap_deaths() {
        if !supports_pidfd_process_group() {
            return;
        }
        let engines = new_engines();
        let group = |stay_alive| {
            admit_one(
                &engines,
                stand_in(),
                || group_with_descendant(stay_alive),
                witness,
            )
        };

        // Spontaneous: the leader exits, and `reaped` sweeps its group.
        let (admitted, (mut leader, mut descendant)) = group(false);
        let (s0, pid0) = admitted.unwrap();
        assert!(leader.wait().unwrap().success());
        descendant.set_nonblocking(true).unwrap();
        assert_eq!(
            descendant.read(&mut [0u8; 1]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock,
            "the descendant outlives its leader until the sweep"
        );
        descendant.set_nonblocking(false).unwrap();
        let (_, session0) = live(&engines).reaped(pid0).unwrap();
        bury_with(&engines, s0, pid0, session0, |_| Ok(()));
        ended(&mut descendant);

        // Reaped: `reap_serial` kills the live group.
        let (admitted, (mut leader, mut descendant)) = group(true);
        let (s1, pid1) = admitted.unwrap();
        let reaper = std::thread::spawn({
            let engines = engines.clone();
            move || reap_serial(&engines, s1, WAIT)
        });
        let _ = leader.wait().unwrap();
        let (_, session1) = live(&engines).reaped(pid1).unwrap();
        bury_with(&engines, s1, pid1, session1, |_| Ok(()));
        assert_eq!(reaper.join().unwrap(), Answer::Reaped);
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
        let (a, child_a) = admit_one(&engines, session_a, sleeper, witness);
        let (b, child_b) = admit_one(&engines, session_b, sleeper, witness);
        let ((sa, a), (sb, b)) = (a.unwrap(), b.unwrap());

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
