//! The far end of a place's link: one process beside each engine. It starts the engine, carries
//! the link's bytes, unread, and leaves no descendant of the engine behind.

use super::messages::{Greeting, LockState, Verdict, encode_line};
use super::{LIVENESS, carry};
use crate::app::SharedScratch;
use crate::record::{MachineBoot, Token};
use crate::shell_eval::builtins::ENGINE_TAG;
use crate::site::{Silent, site};
use guest_abi::layout::ENGINE_FD;
use ral_core::authority::policy::GrantStack;
use ral_core::engine::EngineDefinition;
use ral_core::process::{IfIgnored, cloexec_socketpair, forward_ambient, hear_signals, seal};
use rustix::io::Errno;
use rustix::process::{
    Flock, FlockType, Pid, PidfdFlags, Signal, WaitOptions, fcntl_getlk, getpid, pidfd_open,
    pidfd_send_signal, set_child_subreaper, setsid, wait,
};
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// How long an agent may take over its first byte, an engine whose link has ended over its
/// unwinding before it is killed, and its last words over leaving.
const SETTLE: Duration = Duration::from_secs(10);
/// How long `end` and `clear` wait for a keeper: its settling, and then a sweep.
const SWEEP: Duration = Duration::from_secs(25);
const TICK: Duration = Duration::from_millis(20);

/// `exarch place run`: keep the engine `id` of `name`, under the ceiling in `restrict`.
pub(crate) fn run(name: &Token, id: &Token, restrict: &[PathBuf]) -> Result<(), String> {
    // Nobody else of this user may read the secret out of this process.
    seal();
    set_child_subreaper(Some(getpid()))
        .map_err(|e| format!("this kernel lets no process keep an engine: {e}"))?;
    let inherited = |fd: rustix::fd::BorrowedFd<'_>| {
        (fd.try_clone_to_owned().map(File::from)).map_err(|e| format!("the link: {e}"))
    };
    let (mut input, output) = (
        inherited(io::stdin().as_fd())?,
        inherited(io::stdout().as_fd())?,
    );
    let mut secret = [0; Token::LEN];
    input
        .read_exact(&mut secret)
        .map_err(|e| format!("the agent sent no secret: {e}"))?;

    let shared_scratch = SharedScratch::enter(name.as_str()).map_err(|e| unprepared(&e))?;
    let (scratch, made) = shared_scratch.scratch().map_err(|e| unprepared(&e))?;
    // The engine reads them again; here a mistake can still be told.
    if let Err(why) = house(restrict, &scratch) {
        // A scratch found may hold what a live exarchate left.
        if made {
            shared_scratch.clear(Duration::ZERO);
        }
        return Err(why);
    }
    let mut mark = shared_scratch
        .claim(id.as_str())
        .map_err(|e| unprepared(&e))?;
    let greeting = encode_line(Greeting {
        here: here()?,
        scratch: scratch.clone(),
    });

    let (events, event) = mpsc::channel();
    let heard = hear_signals(&[], IfIgnored::Hear)
        .map_err(|e| format!("this kernel lets no process hear its signals: {e}"))?;
    let asked = events.clone();
    let _signals = forward_ambient(move |_| {
        let _ = asked.send(Event::Ended);
    })
    .map_err(|e| e.to_string())?;
    // An interrupt from before the forwarder listened is not forwarded.
    if heard.is_cancelled() {
        let _ = events.send(Event::Ended);
    }
    let (near, childless) = engine_process(restrict, &scratch, events.clone())
        .map_err(|e| format!("could not start the engine: {e}"))?;
    let sent = relay(&near, &greeting, input, output, &events);
    // An engine that no frame has reached lives on no connection but this one.
    if sent.is_ok() && event.recv_timeout(SETTLE) == Ok(Event::Begun) {
        let _ = event.recv();
    }
    let _ = near.shutdown(Shutdown::Write);
    // The engine's own exit, or patience with it.
    let _ = childless.recv_timeout(SETTLE);
    sweep(&childless);
    if let Ok(sent) = sent {
        let _ = sent.recv_timeout(SETTLE);
    }
    shared_scratch.touch();
    // Whatever a command wrote there goes.
    mark.set_len(0)
        .and_then(|()| mark.write_all(&secret))
        .map_err(|e| format!("could not record that the engine is gone: {e}"))?;
    // Their locks go now.
    drop((mark, shared_scratch));
    linger();
    Ok(())
}

/// Stay a moment after the last word: podman may lose what a program says as it ends.
fn linger() {
    std::thread::sleep(Duration::from_secs(1));
}

/// `exarch place engine`: the engine that a keeper starts, beneath this machine's own ceiling.
pub(crate) fn engine(restrict: &[PathBuf], scratch: &str) -> Result<(), String> {
    ral_core::carrier::run_engine(&ENGINE, &house(restrict, scratch)?, LIVENESS.deadline)
}

static ENGINE: [EngineDefinition; 1] = [EngineDefinition {
    tag: ENGINE_TAG,
    runtime: crate::boot::place_runtime,
    boot: crate::boot::boot_at_place,
    named_profile: crate::policy::named_profile,
}];

fn house(restrict: &[PathBuf], scratch: &str) -> Result<GrantStack, String> {
    let cwd = ral_core::host::cwd().ok_or("this place has no working directory")?;
    crate::policy::house(&cwd, restrict, scratch).map_err(|e| e.plain())
}

fn unprepared(error: &io::Error) -> String {
    format!(
        "this place has no room for an engine: {error}. exarch keeps an engine's scratch in its \
         cache folder: does HOME, or XDG_CACHE_HOME, name a folder that this user may write?"
    )
}

/// Start an engine that leads a session of its own, hold the other end of its socket, and reap
/// every child as it ends, for orphans under the engine are this process's. The engine's exit is
/// an event, and is said on what is returned, which closes once there is no child: an orphan's
/// next parent is this process, a subreaper, so no child left means no descendant left.
fn engine_process(
    restrict: &[PathBuf],
    scratch: &str,
    events: mpsc::Sender<Event>,
) -> io::Result<(UnixStream, mpsc::Receiver<()>)> {
    let (near, far) = cloexec_socketpair()?;
    let exe = std::env::current_exe()?;
    let mut command = site!(Silent::PlaceEngine, Command::new(exe));
    command.arg("place");
    for file in restrict {
        command.arg("--restrict").arg(file);
    }
    command
        .args(["engine", scratch])
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    let socket = far.as_raw_fd();
    // SAFETY: async-signal-safe calls alone run between fork and exec.
    unsafe {
        command.pre_exec(move || {
            setsid()?;
            // `dup2` onto itself would leave CLOEXEC set.
            let handed = if socket == ENGINE_FD {
                libc::fcntl(socket, libc::F_SETFD, 0)
            } else {
                libc::dup2(socket, ENGINE_FD)
            };
            if handed < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    // Before the engine: one that nothing reaps must not exist.
    let (started, engine) = mpsc::channel();
    let (exited, childless) = mpsc::channel();
    std::thread::Builder::new().spawn(move || {
        let Ok(engine) = engine.recv() else {
            return;
        };
        loop {
            match wait(WaitOptions::empty()) {
                Ok(Some((pid, _))) if pid == engine => {
                    let _ = (exited.send(()), events.send(Event::Ended));
                }
                Err(Errno::CHILD) => return,
                _ => {}
            }
        }
    })?;
    let child = ral_core::process::spawn(&mut command)?;
    let _ = started.send(Pid::from_child(&child));
    Ok((near, childless))
}

/// Events the keeper waits for.
#[derive(PartialEq, Eq)]
enum Event {
    /// The agent's first byte has reached the engine.
    Begun,
    /// The link, the engine or a signal has ended it.
    Ended,
}

/// Greet the agent, then carry bytes both ways. What is returned closes once the agent has all
/// that the engine wrote, or the link breaks.
fn relay(
    near: &UnixStream,
    greeting: &[u8],
    mut input: File,
    mut output: File,
    events: &mpsc::Sender<Event>,
) -> io::Result<mpsc::Receiver<()>> {
    let (from, mut to) = (near.try_clone()?, near.try_clone()?);
    output.write_all(greeting)?;
    let (inward, outward) = (events.clone(), events.clone());
    let (sending, sent) = mpsc::channel();
    std::thread::Builder::new().spawn(move || {
        let mut first = [0];
        if input.read_exact(&mut first).is_ok() && to.write_all(&first).is_ok() {
            let _ = inward.send(Event::Begun);
            carry(input, to);
        }
        let _ = inward.send(Event::Ended);
    })?;
    std::thread::Builder::new().spawn(move || {
        let _sending: mpsc::Sender<()> = sending;
        carry(from, output);
        let _ = outward.send(Event::Ended);
    })?;
    Ok(sent)
}

/// Kill children until there are none. It does not give up: only an end is an answer.
fn sweep(childless: &mpsc::Receiver<()>) {
    loop {
        for child in children() {
            // The reaper runs beside this, so a number may have passed to another process.
            if let Ok(handle) = pidfd_open(child, PidfdFlags::empty())
                && is_child(child)
            {
                let _ = pidfd_send_signal(handle, Signal::KILL);
            }
        }
        if childless.recv_timeout(TICK) == Err(mpsc::RecvTimeoutError::Disconnected) {
            return;
        }
    }
}

fn children() -> Vec<Pid> {
    let Ok(entries) = site!(Silent::PlaceProc, std::fs::read_dir("/proc")) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok()?.parse().ok())
        .filter_map(Pid::from_raw)
        .filter(|&pid| is_child(pid))
        .collect()
}

fn is_child(pid: Pid) -> bool {
    let me = getpid().as_raw_nonzero().to_string();
    proc_stat(pid, 1).is_some_and(|parent| parent == me)
}

/// Field `n` after the name in `/proc/PID/stat`, the state being 0.
fn proc_stat(pid: Pid, n: usize) -> Option<String> {
    let stat = site!(
        Silent::PlaceProc,
        std::fs::read(format!("/proc/{}/stat", pid.as_raw_nonzero()))
    )
    .ok()?;
    // The name may hold any bytes, a `)` too.
    let stat = String::from_utf8_lossy(&stat);
    let (_, fields) = stat.rsplit_once(')')?;
    fields.split_whitespace().nth(n).map(str::to_owned)
}

fn here() -> Result<MachineBoot, String> {
    let read = |path: &str| {
        site!(Silent::PlaceProc, std::fs::read_to_string(path)).map(|text| text.trim().to_owned())
    };
    let boot = read("/proc/sys/kernel/random/boot_id")
        .map_err(|e| format!("this machine does not say when it began: {e}"))?;
    // Many containers have no id.
    let id = read("/etc/machine-id").unwrap_or_default();
    let name = rustix::system::uname()
        .nodename()
        .to_string_lossy()
        .into_owned();
    Ok(MachineBoot {
        machine: format!("{name} {id}"),
        boot,
        // A `hidepid` mount hides process 1.
        init: proc_stat(Pid::INIT, 19),
    })
}

/// `exarch place end`: have the engines `ids` of `name` ended, and say what is left of each.
pub(crate) fn end(name: &Token, ids: &[Token]) -> Result<(), String> {
    let shared_scratch = SharedScratch::enter(name.as_str()).map_err(|e| unprepared(&e))?;
    let marks = ids
        .iter()
        .map(|id| match shared_scratch.mark(id.as_str()) {
            Ok(mark) => Ok(Some(mark)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(unprepared(&e)),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let unread = |e| format!("could not read an engine's mark: {e}");
    // All are asked before any is waited for.
    for mark in marks.iter().flatten() {
        ask(mark).map_err(unread)?;
    }
    let deadline = Instant::now() + SWEEP;
    let engines = marks
        .into_iter()
        .map(|mark| mark.map_or(Ok(LockState::Nothing), |mark| left(mark, deadline)))
        .collect::<Result<_, _>>()
        .map_err(unread)?;
    let verdict = encode_line(Verdict {
        here: here()?,
        engines,
    });
    answer(&verdict)?;
    linger();
    Ok(())
}

/// `exarch place clear`: the exarchate has ended, so its scratch goes, once its last keepers have.
/// The agent is answered first, and waits for none of it.
pub(crate) fn clear(name: &Token) -> Result<(), String> {
    let shared_scratch = SharedScratch::enter(name.as_str()).map_err(|e| unprepared(&e))?;
    answer(&encode_line(()))?;
    shared_scratch.clear(SWEEP);
    linger();
    Ok(())
}

fn answer(line: &[u8]) -> Result<(), String> {
    let mut out = io::stdout().lock();
    out.write_all(line)
        .and_then(|()| out.flush())
        .map_err(|e| format!("could not answer the agent: {e}"))
}

/// The keeper that holds `mark`, if one does.
fn keeper(mark: &File) -> io::Result<Option<Flock>> {
    Ok(fcntl_getlk(mark, &Flock::from(FlockType::WriteLock))?)
}

/// Ask the keeper that holds `mark` to end.
fn ask(mark: &File) -> io::Result<()> {
    let pid = || io::Result::Ok(keeper(mark)?.and_then(|held| held.pid));
    if let Some(asked) = pid()?
        && let Ok(handle) = pidfd_open(asked, PidfdFlags::empty())
        // The lock still being its, the handle is too.
        && pid()? == Some(asked)
    {
        let _ = pidfd_send_signal(handle, Signal::TERM);
    }
    Ok(())
}

/// Read the mark after its keeper exits or the deadline passes.
fn left(mark: File, deadline: Instant) -> io::Result<LockState> {
    while keeper(&mark)?.is_some() {
        if Instant::now() >= deadline {
            return Ok(LockState::Kept);
        }
        std::thread::sleep(TICK);
    }
    // One byte more than a secret has, so that nothing longer passes for one.
    let mut written = Vec::new();
    mark.take(Token::LEN as u64 + 1).read_to_end(&mut written)?;
    Ok(LockState::Free(
        String::from_utf8_lossy(&written).into_owned(),
    ))
}
