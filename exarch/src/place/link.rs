//! The agent's end of a place: a link for each engine, and the judgement of its end.

use super::words::{Greeting, Here, Left, Verdict, heard};
use super::{Place, Token};
use crate::agent::{Dialled, Factory, LaunchEngine, Reaper, WireLaunch};
use crate::failure::{LocationError, PlaceFailure, one_line};
use crate::site::{Silent, site};
use ral_core::authority::grant::value::Grant;
use ral_core::data::datum::Datum;
use ral_core::own::OwnDir;
use ral_core::path::FarPath;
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
const PATIENCE: Duration = Duration::from_secs(40);
/// How long the end of a run may wait on its place.
const PARTING: Duration = Duration::from_secs(5);
/// More than any first line holds, and what is kept of a link's stderr.
const ROOM: usize = 4096;

/// Reaches one place for one run.
#[derive(Clone)]
struct Route {
    name: String,
    place: Place,
    run: Token,
    run_dir: OwnDir,
}

/// Makes the successors and siblings of a run's first engine, where that one is: they share its
/// scratch, and may be born from its image.
struct Dialler {
    route: Route,
    machine: String,
    scratch: String,
}

/// The first engine of a run at `place`, under `ceiling`, and what makes its others.
pub(crate) fn launch(
    name: &str,
    place: Place,
    run_dir: OwnDir,
    ceiling: Grant,
) -> Result<LaunchEngine, LocationError> {
    let cwd = FarPath::new(place.cwd.clone());
    let route = Route {
        name: name.to_owned(),
        place,
        run: mint(name)?,
        run_dir,
    };
    let (first, machine, scratch) = route.dial()?;
    let (spec, session) = LaunchEngine::far_session(cwd, &FarPath::new(scratch.clone()), ceiling);
    let factory = Arc::new(Dialler {
        route,
        machine,
        scratch,
    });
    Ok(LaunchEngine::Wire(Box::new(WireLaunch {
        first,
        factory,
        spec,
        session,
        furnish: true,
    })))
}

/// The run is over: its scratch goes with it, if the place is to be had.
impl Drop for Dialler {
    fn drop(&mut self) {
        let _ = self.route.ask::<()>("clear", &[], None, PARTING);
    }
}

impl Factory for Dialler {
    fn engine(&self) -> Result<Dialled, LocationError> {
        let (dialled, machine, scratch) = self.route.dial()?;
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
    fn dial(&self) -> Result<(Dialled, String, String), LocationError> {
        let (id, secret) = (mint(&self.name)?, mint(&self.name)?);
        let (link, stream, Greeting { here, scratch }) =
            self.ask("run", &[&id], Some(&secret), PATIENCE)?;
        let machine = here.machine.clone();
        let reaper = Box::new(FarReaper {
            route: self.clone(),
            link: Mutex::new(Some(link)),
            id,
            secret,
            here,
        });
        Ok((Dialled { stream, reaper }, machine, scratch))
    }

    /// Run `exarch place VERB` there for this run and its engine `ids`, and read its first line.
    fn ask<T: Datum>(
        &self,
        verb: &str,
        ids: &[&Token],
        secret: Option<&Token>,
        patience: Duration,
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
        let line = first_line(&mut stream, patience).map_err(|e| self.failed(broken(&e)))?;
        let said = match line
            .as_deref()
            .map(|line| line.strip_suffix('\n').ok_or(line))
        {
            None => Err(PlaceFailure::Silent(patience)),
            Some(Err(rest)) => Err(PlaceFailure::Ended {
                said: one_line(&format!("{rest}\n{}", link.last_words())),
            }),
            Some(Ok(line)) => heard(line),
        };
        said.map(|said| (link, stream, said))
            .map_err(|cause| self.failed(cause))
    }

    /// Keep what a finished link said on stderr in the run's `engine.log`, if anything.
    fn log(&self, link: &Link) {
        let words = link.last_words();
        if !words.is_empty()
            && let Ok(mut log) = self.run_dir.append("engine.log")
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

/// What comes up to the first newline, or to the end; `None` once out of patience.
fn first_line(stream: &mut WireStream, patience: Duration) -> io::Result<Option<String>> {
    let deadline = Instant::now() + patience;
    let mut line = Vec::new();
    let mut byte = [0];
    while line.len() < ROOM && line.last() != Some(&b'\n') {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(None);
        }
        stream.set_read_timeout(Some(left))?;
        match stream.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => line.push(byte[0]),
            Err(e) => match e.kind() {
                io::ErrorKind::WouldBlock => return Ok(None),
                io::ErrorKind::Interrupted => {}
                // The link ended with the secret unread.
                io::ErrorKind::ConnectionReset => break,
                _ => return Err(e),
            },
        }
    }
    stream.set_read_timeout(None)?;
    Ok(Some(String::from_utf8_lossy(&line).into_owned()))
}

/// One process that reaches a place. It leads a session without a terminal, so that nothing in
/// it can ask a question over the window.
struct Link {
    child: Child,
    said: Arc<Mutex<Vec<u8>>>,
    /// Closed once nobody can say more.
    done: mpsc::Receiver<()>,
}

impl Link {
    /// Start `run` with `words` added, its stdin and stdout on `far`.
    fn open(run: &[String], words: &[&str], far: UnixStream) -> io::Result<Self> {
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
        Ok(Self { child, said, done })
    }

    /// The end of what it said on stderr. A helper that it left behind may hold stderr open, so
    /// this waits for no more than a moment.
    fn last_words(&self) -> String {
        let _ = self.done.recv_timeout(Duration::from_secs(1));
        String::from_utf8_lossy(&self.said.lock_ignore_poison()).into_owned()
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        let _ = kill_process_group(Pid::from_child(&self.child), Signal::KILL);
        let child = &mut self.child;
        let _ = site!(Silent::PlaceLink, child => wait());
    }
}

/// Ends one engine at a place, and judges what the place then says of it.
struct FarReaper {
    route: Route,
    link: Mutex<Option<Link>>,
    id: Token,
    secret: Token,
    here: Here,
}

impl Reaper for FarReaper {
    fn reap(&self) -> Result<(), LocationError> {
        let (_link, _stream, verdict) = self.route.ask("end", &[&self.id], None, PATIENCE)?;
        // The keeper has ended, or is past asking.
        let link = self.link.lock_ignore_poison().take();
        if let Some(link) = link {
            self.route.log(&link);
        }
        judge(&self.here, &self.secret, &verdict).map_err(|cause| self.route.failed(cause))
    }
}

/// An engine is gone if its keeper wrote the secret, which is its last act; or if its mark is
/// there, unheld, and the same machine has begun another life. Nothing else shows it, and silence
/// least.
fn judge(then: &Here, secret: &Token, verdict: &Verdict) -> Result<(), PlaceFailure> {
    let Verdict { here: now, engine } = verdict;
    match engine {
        Left::Free(written) if written == secret.as_str() => Ok(()),
        _ if now.machine != then.machine => Err(PlaceFailure::OtherMachine),
        Left::Kept => Err(PlaceFailure::Alive),
        Left::Free(_) if now.is_reborn(then) => Ok(()),
        Left::Free(_) | Left::Nothing => Err(PlaceFailure::Unsaid),
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
