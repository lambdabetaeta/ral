//! The agent's end of a place: a link for each engine, and the judgement of its end.

use super::words::{Greeting, Mark, Verdict, heard};
use super::{LIVENESS, Place};
use crate::agent::{Dialled, Engine, Factory, Files, LaunchEngine, Reaper, undialled};
use crate::app::Scratch;
use crate::failure::{LocationError, PlaceFailure, one_line};
use crate::record::{FarEngine, Here, Token};
use crate::site::{Silent, site};
use ral_core::authority::grant::value::Grant;
use ral_core::carrier::Disconnect;
use ral_core::data::datum::Datum;
use ral_core::own::OwnDir;
use ral_core::path::FarPath;
use ral_core::process::Scope;
use ral_core::protocol::Origin;
use ral_core::protocol::channel::WireStream;
use ral_core::sync::LockExt;
use rustix::process::{Pid, Signal, kill_process_group};
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// How long a place may take over its first line: a connection, then a sweep.
const PATIENCE: Duration = LIVENESS.patience;
/// How long it may take for an agent that has been stopped, or a run that has ended.
const PARTING: Duration = Duration::from_secs(5);
const TICK: Duration = Duration::from_millis(20);
/// How many engines one dial ends: fewer than a process may open files, or an argv hold words.
const AT_ONCE: usize = 256;
/// More than a first line holds, for each engine that it is of; and what is kept of a link's
/// stderr.
const ROOM: usize = 4096;

/// Reaches one place for one run.
#[derive(Clone)]
struct Route {
    name: String,
    place: Place,
    run: Token,
    run_dir: OwnDir,
}

/// Makes a run's engines, all where the first one is: they share its scratch, and may be born
/// from its image.
struct Dialler {
    route: Route,
    machine: String,
    scratch: String,
    /// Dialled to learn the two, and made into the run's first engine.
    first: Mutex<Option<Dialled>>,
}

/// What stops a wait, and how long it may still take from its beginning.
type Stop<'a> = (&'a Scope, Duration);

/// A run's engines at `place`, under `ceiling`; the first is dialled already, unless `stop` ends
/// the wait.
pub(crate) fn launch(
    name: &str,
    place: Place,
    run_dir: OwnDir,
    ceiling: Grant,
    stop: &Scope,
) -> Result<LaunchEngine, LocationError> {
    let cwd = FarPath::new(place.cwd.clone());
    let factory = dialler(name, place, run_dir, stop)?;
    let env = Scratch::far_env(&FarPath::new(factory.scratch.clone()));
    Ok(LaunchEngine::far(Arc::new(factory), cwd, env, ceiling))
}

/// Reach `place`, and learn what every engine there must share.
fn dialler(
    name: &str,
    place: Place,
    run_dir: OwnDir,
    stop: &Scope,
) -> Result<Dialler, LocationError> {
    let route = Route {
        name: name.to_owned(),
        place,
        run: mint(name)?,
        run_dir,
    };
    // Nobody has the engine yet, so nothing is lost with the link.
    let (first, machine, scratch) = route.dial(Some((stop, Duration::ZERO)))?;
    Ok(Dialler {
        route,
        machine,
        scratch,
        first: Mutex::new(Some(first)),
    })
}

/// Have the `engines` that a run's log still names ended, before the run is resumed there. Where
/// the place cannot say that all of them are gone, what it says instead.
///
/// # Errors
/// The place could not be asked, or one of them lives.
pub(crate) fn retire(
    name: &str,
    place: Place,
    run_dir: OwnDir,
    engines: &[FarEngine],
    stop: &Scope,
) -> Result<Option<LocationError>, LocationError> {
    let Some(FarEngine { run, .. }) = engines.first() else {
        return Ok(None);
    };
    let route = Route {
        name: name.to_owned(),
        place,
        run: run.clone(),
        run_dir,
    };
    let mut unsaid = None;
    for ended in route.end(engines, Some((stop, PARTING)))? {
        match ended {
            Ok(()) => {}
            Err(PlaceFailure::Alive) => return Err(route.failed(PlaceFailure::Alive)),
            Err(why) => unsaid = Some(route.failed(why)),
        }
    }
    route.clear();
    Ok(unsaid)
}

/// The run is over.
impl Drop for Dialler {
    fn drop(&mut self) {
        // An engine never asked for ends first: it runs in the scratch.
        drop(self.first.lock_ignore_poison().take());
        self.route.clear();
    }
}

impl Factory for Dialler {
    fn files(&self) -> Files<'_> {
        Files::At(&self.route.name)
    }

    fn make(&self, origin: Origin, within: Option<&Scope>) -> Result<Engine, Disconnect> {
        self.dial(within)
            .map_err(|cause| undialled(cause, &origin))?
            .attach(origin, within)
    }
}

impl Dialler {
    /// Give the first engine, and then others.
    fn dial(&self, within: Option<&Scope>) -> Result<Dialled, LocationError> {
        let first = self.first.lock_ignore_poison().take();
        if let Some(first) = first {
            return Ok(first);
        }
        let (dialled, machine, scratch) =
            self.route.dial(within.map(|within| (within, PARTING)))?;
        if machine == self.machine && scratch == self.scratch {
            Ok(dialled)
        } else {
            Err(self.route.failed(PlaceFailure::Elsewhere))
        }
    }
}

fn mint(place: &str) -> Result<Token, LocationError> {
    Token::mint().map_err(|e| LocationError::Place {
        name: place.to_owned(),
        cause: broken(&e),
    })
}

impl Route {
    /// A new engine there, with its machine and its scratch.
    fn dial(&self, within: Option<Stop<'_>>) -> Result<(Dialled, String, String), LocationError> {
        let (id, secret) = (mint(&self.name)?, mint(&self.name)?);
        let (link, stream, Greeting { here, scratch }) =
            self.ask("run", &[&id], Some(&secret), PATIENCE, within)?;
        let machine = here.machine.clone();
        let reaper = Box::new(FarReaper {
            route: self.clone(),
            link: Mutex::new(Some(link)),
            engine: FarEngine {
                run: self.run.clone(),
                id,
                proof: proof(secret.as_str()),
                here,
            },
        });
        let dialled = Dialled {
            stream,
            liveness: LIVENESS,
            reaper,
        };
        Ok((dialled, machine, scratch))
    }

    /// Have `engines` ended, and judge of each whether it is gone.
    fn end(
        &self,
        engines: &[FarEngine],
        within: Option<Stop<'_>>,
    ) -> Result<Vec<Result<(), PlaceFailure>>, LocationError> {
        let mut judged = Vec::new();
        for engines in engines.chunks(AT_ONCE) {
            let ids: Vec<&Token> = engines.iter().map(|engine| &engine.id).collect();
            let (_link, _stream, told): (_, _, Verdict) =
                self.ask("end", &ids, None, PATIENCE, within)?;
            let mut marks = told.engines.iter();
            judged.extend(engines.iter().map(|engine| {
                (marks.next()).map_or(Err(PlaceFailure::Unsaid), |mark| {
                    judge(engine, &told.here, mark)
                })
            }));
        }
        Ok(judged)
    }

    /// The run's scratch goes, if the place is to be had.
    fn clear(&self) {
        let _ = self.ask::<()>("clear", &[], None, PARTING, None);
    }

    /// Run `exarch place VERB` there for this run and its engine `ids`, and read its first line,
    /// for which it has `patience`, or less if `within` stops the wait.
    fn ask<T: Datum>(
        &self,
        verb: &str,
        ids: &[&Token],
        secret: Option<&Token>,
        patience: Duration,
        within: Option<Stop<'_>>,
    ) -> Result<(Link, WireStream, T), LocationError> {
        let words: Vec<&str> = (["place", verb, self.run.as_str()].into_iter())
            .chain(ids.iter().map(|id| id.as_str()))
            .collect();
        let open = || {
            let (near, far) = ral_core::process::cloexec_socketpair()?;
            Ok((
                Link::open(&self.place.run, &words, far)?,
                WireStream::from(near),
            ))
        };
        let (link, mut stream) = open().map_err(|e| self.failed(unstarted(&e)))?;
        if let Some(secret) = secret {
            // A link that is already gone shows in the read.
            let _ = stream.write_all(secret.as_str().as_bytes());
        }
        let line = first_line(&mut stream, ROOM * (1 + ids.len()), patience, within)
            .map_err(|cause| self.failed(cause))?;
        let said = match line.strip_suffix('\n') {
            None => Err(PlaceFailure::Ended {
                said: one_line(&format!("{line}\n{}", link.last_words())),
            }),
            Some(line) => heard(line),
        };
        said.map(|said| (link, stream, said))
            .map_err(|cause| self.failed(cause))
    }

    /// Keep what a finished link said on stderr in the run's `engine.log`, if anything.
    fn log(&self, link: &Link) {
        let words = link.last_words();
        if !words.is_empty()
            && let Ok(mut log) = self.run_dir.append(crate::app::ENGINE_LOG)
        {
            let _ = writeln!(log, "{}: {}", self.name, one_line(&words));
        }
    }

    fn failed(&self, cause: PlaceFailure) -> LocationError {
        LocationError::Place {
            name: self.name.clone(),
            cause,
        }
    }
}

fn broken(error: &io::Error) -> PlaceFailure {
    PlaceFailure::Io(ral_core::io::failure(error))
}

fn unstarted(error: &io::Error) -> PlaceFailure {
    PlaceFailure::Unstarted(ral_core::io::failure(error))
}

/// What comes up to the first newline, or to the end, or until it fills `room`.
fn first_line(
    stream: &mut WireStream,
    room: usize,
    patience: Duration,
    within: Option<Stop<'_>>,
) -> Result<String, PlaceFailure> {
    let began = Instant::now();
    let mut line = Vec::new();
    let mut byte = [0];
    while line.len() < room && line.last() != Some(&b'\n') {
        let stopped = within.filter(|(stop, _)| stop.is_cancelled());
        let patience = stopped.map_or(patience, |(_, parting)| parting);
        if began.elapsed() >= patience {
            return Err(PlaceFailure::Silent(patience));
        }
        if !stream.poll_readable(Some(TICK)).map_err(|e| broken(&e))? {
            continue;
        }
        match stream.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => line.push(byte[0]),
            Err(e) => match e.kind() {
                io::ErrorKind::Interrupted => {}
                // The link ended with the secret unread.
                io::ErrorKind::ConnectionReset => break,
                _ => return Err(broken(&e)),
            },
        }
    }
    Ok(String::from_utf8_lossy(&line).into_owned())
}

/// One process that reaches a place. It leads a session without a terminal, so that nothing in
/// it can ask a question over the window.
pub(crate) struct Link {
    child: Child,
    said: Arc<Mutex<Vec<u8>>>,
    /// Closed once nobody can say more.
    done: Mutex<mpsc::Receiver<()>>,
}

impl Link {
    /// Start `run` with `words` added, its stdin and stdout on `far`.
    pub(crate) fn open(run: &[String], words: &[&str], far: UnixStream) -> io::Result<Self> {
        let (program, args) = run.split_first().ok_or(io::ErrorKind::InvalidInput)?;
        let far = OwnedFd::from(far);
        let mut command = site!(Silent::PlaceLink, Command::new(program));
        command
            .args(args)
            .args(words)
            .stdin(Stdio::from(far.try_clone()?))
            .stdout(Stdio::from(far))
            .stderr(Stdio::piped());
        // SAFETY: `setsid` alone runs between fork and exec, and is async-signal-safe.
        unsafe {
            command.pre_exec(|| Ok(rustix::process::setsid().map(drop)?));
        }
        let mut child = ral_core::process::spawn(&mut command)?;
        let mut stderr = child.stderr.take().expect("stderr was piped");
        let said = Arc::new(Mutex::new(Vec::new()));
        let (open, done) = mpsc::channel();
        let kept = Arc::clone(&said);
        std::thread::spawn(move || {
            let _open: mpsc::Sender<()> = open;
            let mut buffer = [0; ROOM];
            while let Ok(n @ 1..) = stderr.read(&mut buffer) {
                let mut kept = kept.lock_ignore_poison();
                kept.extend_from_slice(&buffer[..n]);
                let excess = kept.len().saturating_sub(ROOM);
                kept.drain(..excess);
            }
        });
        Ok(Self {
            child,
            said,
            done: Mutex::new(done),
        })
    }

    /// The end of what it said on stderr. A helper that it left behind may hold stderr open, so
    /// this waits for no more than a moment.
    pub(crate) fn last_words(&self) -> String {
        let _ = (self.done.lock_ignore_poison()).recv_timeout(Duration::from_secs(1));
        String::from_utf8_lossy(&self.said.lock_ignore_poison()).into_owned()
    }

    /// The child is waited for in the drop alone, so its group's number is still its own.
    pub(crate) fn kill(&self) {
        let _ = kill_process_group(Pid::from_child(&self.child), Signal::KILL);
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.kill();
        let child = &mut self.child;
        let _ = site!(Silent::PlaceLink, child => wait());
    }
}

/// Ends one engine at a place, and judges what the place then says of it.
struct FarReaper {
    route: Route,
    link: Mutex<Option<Link>>,
    engine: FarEngine,
}

impl Reaper for FarReaper {
    fn far(&self) -> Option<FarEngine> {
        Some(self.engine.clone())
    }

    fn reap(&self, within: Option<&Scope>) -> Result<(), LocationError> {
        let ended = (self.route).end(
            std::slice::from_ref(&self.engine),
            within.map(|within| (within, PARTING)),
        )?;
        // The keeper has ended, or is past asking.
        let link = self.link.lock_ignore_poison().take();
        if let Some(link) = link {
            self.route.log(&link);
        }
        (ended.into_iter().collect::<Result<(), _>>()).map_err(|cause| self.route.failed(cause))
    }
}

fn proof(secret: &str) -> String {
    blake3::hash(secret.as_bytes()).to_hex().to_string()
}

/// An engine is gone if its keeper wrote the secret, which is its last act; or if its mark is
/// there, unheld, and the same machine has begun another life. Nothing else shows it, and silence
/// least.
fn judge(engine: &FarEngine, now: &Here, mark: &Mark) -> Result<(), PlaceFailure> {
    let then = &engine.here;
    match mark {
        Mark::Free(written) if proof(written) == engine.proof => Ok(()),
        // Whatever the machine is called now.
        Mark::Kept => Err(PlaceFailure::Alive),
        _ if now.machine != then.machine => Err(PlaceFailure::OtherMachine),
        Mark::Free(_) if now.is_reborn(then) => Ok(()),
        Mark::Free(_) | Mark::Nothing => Err(PlaceFailure::Unsaid),
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
