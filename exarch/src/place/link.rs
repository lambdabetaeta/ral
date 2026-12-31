//! The agent's end of a place: a link for each engine, and the judgement of its end.

use super::messages::{Greeting, LockState, Verdict, decode_line};
use super::{LIVENESS, Place};
use crate::agent::{Dialled, Engine, Factory, LaunchEngine, Reaper, undialled};
use crate::app::Scratch;
use crate::child_stderr::StderrCapture;
use crate::failure::{LocationError, PlaceFailure, one_line};
use crate::policy::Ceiling;
use crate::record::{MachineBoot, RemoteEngine, ShellLocation, Token};
use crate::site::{Silent, site};
use ral_core::carrier::Disconnect;
use ral_core::data::datum::Datum;
use ral_core::own::OwnDir;
use ral_core::path::RemotePath;
use ral_core::process::Scope;
use ral_core::protocol::Origin;
use ral_core::protocol::channel;
use ral_core::sync::LockExt;
use rustix::io::retry_on_intr;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a place may take over its first line: a connection, then a sweep.
const PATIENCE: Duration = LIVENESS.patience;
/// How long it may take for an agent that has been stopped, or an exarchate that has ended.
const PARTING: Duration = Duration::from_secs(5);
const TICK: Duration = Duration::from_millis(20);
/// How many engines one dial ends: fewer than a process may open files, or an argv hold words.
const AT_ONCE: usize = 256;
/// More than a first line holds, for each engine that it is of.
const ROOM: usize = 4096;

/// Reaches one place for one exarchate.
#[derive(Clone)]
struct Route {
    name: String,
    place: Place,
    exarchate: Token,
    dir: OwnDir,
}

/// Makes an exarchate's engines, all where the first one is: they share its scratch, and may be born
/// from its image.
struct Dialler {
    route: Route,
    machine: String,
    scratch: String,
    /// Dialled to learn the two, and made into the first engine.
    first: Mutex<Option<Dialled>>,
}

/// Cancellation scope and maximum wait from the start.
type Stop<'a> = (&'a Scope, Duration);

/// An exarchate's engines at `place`, under `ceiling`; the first is dialled already, unless `stop` ends
/// the wait.
pub(crate) fn launch(
    name: &str,
    place: Place,
    dir: OwnDir,
    ceiling: Ceiling,
    stop: &Scope,
) -> Result<LaunchEngine, LocationError> {
    let cwd = RemotePath::new(place.cwd.clone());
    let factory = dialler(name, place, dir, stop)?;
    let env = Scratch::remote_env(&RemotePath::new(factory.scratch.clone()));
    Ok(LaunchEngine::remote(Arc::new(factory), cwd, env, ceiling))
}

/// Reach `place`, and learn what every engine there must share.
fn dialler(name: &str, place: Place, dir: OwnDir, stop: &Scope) -> Result<Dialler, LocationError> {
    let route = Route {
        name: name.to_owned(),
        place,
        exarchate: mint(name)?,
        dir,
    };
    // Nobody has the engine yet, so nothing is lost with the link.
    let (first, machine, scratch) = route.dial((stop, Duration::ZERO))?;
    Ok(Dialler {
        route,
        machine,
        scratch,
        first: Mutex::new(Some(first)),
    })
}

/// Have the `engines` that the log still names ended, before the exarchate is resumed there. Where
/// the place cannot say that all of them are gone, what it says instead.
///
/// # Errors
/// The place could not be asked, or one of them lives.
pub(crate) fn retire(
    name: &str,
    place: Place,
    dir: OwnDir,
    engines: &[RemoteEngine],
    stop: &Scope,
) -> Result<Option<LocationError>, LocationError> {
    let Some(RemoteEngine { run, .. }) = engines.first() else {
        return Ok(None);
    };
    let route = Route {
        name: name.to_owned(),
        place,
        exarchate: run.clone(),
        dir,
    };
    let unsaid = match route.end(engines, Some((stop, PARTING)))? {
        Ok(()) => None,
        Err(PlaceFailure::Alive) => return Err(route.failed(PlaceFailure::Alive)),
        Err(why) => Some(route.failed(why)),
    };
    route.clear();
    Ok(unsaid)
}

/// The exarchate is over.
impl Drop for Dialler {
    fn drop(&mut self) {
        // An engine never asked for ends first: it runs in the scratch.
        drop(self.first.lock_ignore_poison().take());
        self.route.clear();
    }
}

impl Factory for Dialler {
    fn location(&self) -> ShellLocation {
        ShellLocation::At(self.route.name.clone())
    }

    fn make(&self, origin: Origin, within: &Scope) -> Result<Engine, Disconnect> {
        self.dial(within)
            .map_err(|cause| undialled(cause, &origin))?
            .attach(origin, within)
    }
}

impl Dialler {
    /// Give the first engine, and then others.
    fn dial(&self, within: &Scope) -> Result<Dialled, LocationError> {
        let first = self.first.lock_ignore_poison().take();
        if let Some(first) = first {
            return Ok(first);
        }
        let (dialled, machine, scratch) = self.route.dial((within, PARTING))?;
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
    fn dial(&self, within: Stop<'_>) -> Result<(Dialled, String, String), LocationError> {
        let (id, secret) = (mint(&self.name)?, mint(&self.name)?);
        let (link, stream, Greeting { here, scratch }) =
            self.ask("run", &[&id], Some(&secret), PATIENCE, Some(within))?;
        // No path holds NUL, and no environment can.
        if scratch.contains('\0') {
            let said = "a scratch path that holds NUL".into();
            return Err(self.failed(PlaceFailure::Garbled(said)));
        }
        let machine = here.machine.clone();
        let reaper = Box::new(RemoteReaper {
            route: self.clone(),
            link: Mutex::new(Some(link)),
            engine: RemoteEngine {
                run: self.exarchate.clone(),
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

    /// Have `engines` ended, and judge whether all are gone: one that lives outweighs any that
    /// nobody can account for.
    fn end(
        &self,
        engines: &[RemoteEngine],
        within: Option<Stop<'_>>,
    ) -> Result<Result<(), PlaceFailure>, LocationError> {
        let mut judged = Ok(());
        for engines in engines.chunks(AT_ONCE) {
            let ids: Vec<&Token> = engines.iter().map(|engine| &engine.id).collect();
            let (_link, _stream, told): (_, _, Verdict) =
                self.ask("end", &ids, None, PATIENCE, within)?;
            let mut marks = told.engines.iter();
            for engine in engines {
                let one = (marks.next()).map_or(Err(PlaceFailure::Unsaid), |mark| {
                    judge(engine, &told.here, mark)
                });
                if judged.is_ok() || one == Err(PlaceFailure::Alive) {
                    judged = one;
                }
            }
        }
        Ok(judged)
    }

    /// The exarchate's scratch goes, if the place is to be had.
    fn clear(&self) {
        // Once it has answered, it is clearing.
        if let Ok((link, ..)) = self.ask::<()>("clear", &[], None, PARTING, None) {
            link.leave();
        }
    }

    /// Run `exarch place VERB` there for this exarchate and its engine `ids`, and read its first line,
    /// for which it has `patience`, or less if `within` stops the wait.
    fn ask<T: Datum>(
        &self,
        verb: &str,
        ids: &[&Token],
        secret: Option<&Token>,
        patience: Duration,
        within: Option<Stop<'_>>,
    ) -> Result<(Link, channel::Stream, T), LocationError> {
        let words: Vec<&str> = (["place", verb, self.exarchate.as_str()].into_iter())
            .chain(ids.iter().map(|id| id.as_str()))
            .collect();
        let (near, link) =
            Link::open(&self.place.run, &words).map_err(|e| self.failed(unstarted(&e)))?;
        let mut stream = channel::Stream::from(near);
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
            Some(line) => decode_line(line),
        };
        said.map(|said| (link, stream, said))
            .map_err(|cause| self.failed(cause))
    }

    /// Keep what a finished link said on stderr in the exarchate's `engine.log`, if anything.
    fn log(&self, link: &Link) {
        let words = link.last_words();
        if !words.is_empty()
            && let Ok(mut log) = self.dir.append(crate::app::ENGINE_LOG)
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

/// Read up to the first newline, EOF, or `room` bytes.
fn first_line(
    stream: &mut channel::Stream,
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

/// One process that reaches a place, which ends with this.
pub(crate) struct Link {
    child: Child,
    kept: StderrCapture,
}

impl Link {
    /// Start `run` with `words` added, its stdin and stdout on the far end of the stream.
    pub(crate) fn open(run: &[String], words: &[&str]) -> io::Result<(UnixStream, Self)> {
        let (program, args) = run.split_first().ok_or(io::ErrorKind::InvalidInput)?;
        let (near, far) = ral_core::process::cloexec_socketpair()?;
        let far = OwnedFd::from(far);
        let mut command = site!(Silent::PlaceLink, Command::new(program));
        command
            .args(args)
            .args(words)
            .stdin(Stdio::from(far.try_clone()?))
            .stdout(Stdio::from(far));
        let (child, kept) = StderrCapture::spawn(&mut command)?;
        Ok((near, Self { child, kept }))
    }

    pub(crate) fn last_words(&self) -> String {
        self.kept.last_words()
    }

    /// Let the child end by itself, on a thread that then drops the link.
    fn leave(self) {
        let _ = std::thread::Builder::new().spawn(move || {
            let child = WaitId::Pid(Pid::from_child(&self.child));
            // Left unreaped for the drop.
            let unreaped = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
            let _ = retry_on_intr(|| waitid(child.clone(), unreaped));
            drop(self);
        });
    }

    /// The child is reaped in the drop alone, so its group's number is still its own.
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
struct RemoteReaper {
    route: Route,
    link: Mutex<Option<Link>>,
    engine: RemoteEngine,
}

impl Reaper for RemoteReaper {
    fn remote(&self) -> Option<RemoteEngine> {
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
        ended.map_err(|cause| self.route.failed(cause))
    }
}

/// A link that nobody reaped is ended, and its last words are kept.
impl Drop for RemoteReaper {
    fn drop(&mut self) {
        let link = self.link.lock_ignore_poison().take();
        if let Some(link) = link {
            link.kill();
            self.route.log(&link);
        }
    }
}

fn proof(secret: &str) -> String {
    blake3::hash(secret.as_bytes()).to_hex().to_string()
}

/// An engine is gone if its keeper wrote the secret, which is its last act; or if its mark is
/// there, unheld, and the same machine has begun another life. Nothing else shows it, and silence
/// least.
fn judge(engine: &RemoteEngine, now: &MachineBoot, mark: &LockState) -> Result<(), PlaceFailure> {
    let then = &engine.here;
    match mark {
        LockState::Free(written) if proof(written) == engine.proof => Ok(()),
        // Whatever the machine is called now.
        LockState::Kept => Err(PlaceFailure::Alive),
        _ if now.machine != then.machine => Err(PlaceFailure::OtherMachine),
        LockState::Free(_) if now.is_reborn(then) => Ok(()),
        LockState::Free(_) | LockState::Nothing => Err(PlaceFailure::Unsaid),
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
