//! A real engine on a local socket, shared by socket tests.

use crate::agent::{Dialled, Engine, Factory, Reaper, undialled};
use crate::failure::{EngineFactoryFailure, LocationError, ReapRefusal};
use crate::record::RemoteEngine;
use crate::record::ShellLocation;
use guest_abi::layout::ENGINE_FD;
use ral_core::carrier::{Disconnect, SocketTransport};
use ral_core::process::Scope;
use ral_core::protocol::Origin;
use ral_core::protocol::channel::Liveness;
use ral_core::sync::LockExt;
use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

type Hook = Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>;

/// Scripted response to a [`FakeFactory`] dial.
pub enum Guest {
    /// A re-exec'd `--engine` child, as the guest daemon spawns one.
    Spawns,
    /// As `Spawns`, but no reap of it certifies.
    Lingers,
    /// As `Spawns`, but over a link that carries nothing while this holds, and is never lost.
    /// The run's log names its engines.
    Freezes(Arc<AtomicBool>),
    /// Nobody: an engine that died at birth.
    Closes,
    /// No engine could be made.
    Refuses(LocationError),
}

/// A [`Factory`] standing in for the guest daemon. It counts dials and
/// reaps; its reaps kill the child and certify, unless it [`Guest::Lingers`] or its link is frozen.
pub struct FakeFactory {
    /// Who answers each dial, the last from then on.
    guests: Vec<Guest>,
    location: ShellLocation,
    dials: AtomicUsize,
    reaps: Arc<AtomicUsize>,
    before_reap: Hook,
}

impl FakeFactory {
    #[must_use]
    pub fn new(guests: impl IntoIterator<Item = Guest>) -> Arc<Self> {
        Self::answering(ShellLocation::Machine, guests)
    }

    /// As `new`, but the run's files are here to be resumed.
    #[must_use]
    pub fn here(guests: impl IntoIterator<Item = Guest>) -> Arc<Self> {
        Self::answering(ShellLocation::Here, guests)
    }

    fn answering(location: ShellLocation, guests: impl IntoIterator<Item = Guest>) -> Arc<Self> {
        Arc::new(Self {
            guests: guests.into_iter().collect(),
            location,
            dials: AtomicUsize::new(0),
            reaps: Arc::default(),
            before_reap: Arc::default(),
        })
    }

    pub fn dialled(&self) -> usize {
        self.dials.load(Ordering::SeqCst)
    }

    pub fn reaped(&self) -> usize {
        self.reaps.load(Ordering::SeqCst)
    }

    /// Run `hook` at the start of the next reap.
    pub fn before_reap(&self, hook: impl FnOnce() + Send + 'static) {
        *self.before_reap.lock_ignore_poison() = Some(Box::new(hook));
    }

    pub(crate) fn dial(&self) -> Result<Dialled, LocationError> {
        let n = self.dials.fetch_add(1, Ordering::SeqCst);
        let answers = self.guests.get(n).or_else(|| self.guests.last());
        let answers = answers.expect("a fake factory has a guest");
        if let Guest::Refuses(why) = answers {
            return Err(why.clone());
        }
        let (stream, guest) = UnixStream::pair().map_err(|e| {
            LocationError::Dial(EngineFactoryFailure::Io(ral_core::io::failure(&e)))
        })?;
        let spawns = !matches!(answers, Guest::Closes);
        let child = spawns.then(|| spawn_engine_on(&guest));
        let (stream, liveness) = match answers {
            Guest::Freezes(frozen) => {
                let liveness = Liveness {
                    interval: Duration::from_millis(50),
                    deadline: Duration::from_hours(1),
                    patience: Duration::from_secs(20),
                };
                (freezing(&stream, frozen), liveness)
            }
            _ => (stream, Liveness::default()),
        };
        Ok(Dialled {
            stream: stream.into(),
            liveness,
            reaper: Box::new(FakeReaper {
                child: Mutex::new(child),
                frozen: match answers {
                    Guest::Freezes(frozen) => Some(Arc::clone(frozen)),
                    _ => None,
                },
                certifies: !matches!(answers, Guest::Lingers),
                reaps: Arc::clone(&self.reaps),
                before_reap: Arc::clone(&self.before_reap),
            }),
        })
    }
}

impl Factory for FakeFactory {
    fn make(&self, origin: Origin, within: &Scope) -> Result<Engine, Disconnect> {
        self.dial()
            .map_err(|cause| undialled(cause, &origin))?
            .attach(origin, within)
    }

    fn location(&self) -> ShellLocation {
        self.location.clone()
    }
}

/// The end of a link to `far` that carries nothing while `frozen`.
fn freezing(far: &UnixStream, frozen: &Arc<AtomicBool>) -> UnixStream {
    let (near, link) = UnixStream::pair().expect("socketpair");
    for (from, to) in [(&link, far), (far, &link)] {
        let clone = |stream: &UnixStream| stream.try_clone().expect("clone");
        let (mut from, mut to, frozen) = (clone(from), clone(to), Arc::clone(frozen));
        std::thread::spawn(move || {
            let mut buffer = [0; 4096];
            while let Ok(n @ 1..) = from.read(&mut buffer) {
                while frozen.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                if to.write_all(&buffer[..n]).is_err() {
                    break;
                }
            }
            let _ = to.shutdown(Shutdown::Both);
        });
    }
    near
}

/// Kills its child at a certifying reap, or else when dropped. It certifies the end of the
/// engine's process alone, not of its session.
struct FakeReaper {
    /// Until its wait has succeeded.
    child: Mutex<Option<Child>>,
    /// Of a [`Guest::Freezes`], which is remote and whose reap certifies nothing while this holds.
    frozen: Option<Arc<AtomicBool>>,
    certifies: bool,
    reaps: Arc<AtomicUsize>,
    before_reap: Hook,
}

impl FakeReaper {
    fn kill(&self) -> std::io::Result<()> {
        let mut slot = self.child.lock_ignore_poison();
        let Some(child) = slot.as_mut() else {
            return Ok(());
        };
        let _ = child.kill();
        child.wait()?;
        *slot = None;
        drop(slot);
        Ok(())
    }
}

impl Reaper for FakeReaper {
    fn remote(&self) -> Option<RemoteEngine> {
        self.frozen.as_ref().map(|_| RemoteEngine::for_test())
    }

    fn reap(&self, _within: Option<&Scope>) -> Result<(), LocationError> {
        let hook = self.before_reap.lock_ignore_poison().take();
        if let Some(hook) = hook {
            hook();
        }
        self.reaps.fetch_add(1, Ordering::SeqCst);
        let frozen = self
            .frozen
            .as_ref()
            .is_some_and(|f| f.load(Ordering::SeqCst));
        if !self.certifies || frozen {
            return Err(LocationError::NotReaped(ReapRefusal::TimedOut));
        }
        self.kill()
            .map_err(|e| LocationError::Wait(ral_core::io::failure(&e)))
    }
}

impl Drop for FakeReaper {
    fn drop(&mut self) {
        let _ = self.kill();
    }
}

pub fn spawn_engine_on(guest: &UnixStream) -> std::process::Child {
    let guest_fd = guest.as_raw_fd();
    let mut cmd = std::process::Command::new(std::env::current_exe().expect("current exe"));
    cmd.arg(ral_core::Role::Engine.flag());
    cmd.stdin(std::process::Stdio::null());
    cmd.stdout(std::process::Stdio::null());
    cmd.stderr(std::process::Stdio::null());
    // SAFETY: runs between fork and exec, calling only async-signal-safe
    // `dup2`/`fcntl`, with no allocation and no locking.
    unsafe {
        use std::os::unix::process::CommandExt;
        cmd.pre_exec(move || {
            // `dup2` onto itself would leave CLOEXEC set.
            let handed = if guest_fd == ENGINE_FD {
                libc::fcntl(guest_fd, libc::F_SETFD, 0)
            } else {
                libc::dup2(guest_fd, ENGINE_FD)
            };
            if handed < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd.spawn().expect("spawn engine child")
}

pub fn engine_over_socketpair(liveness: Liveness) -> (SocketTransport, std::process::Child) {
    let (host, guest) = UnixStream::pair().expect("socketpair");
    let child = spawn_engine_on(&guest);
    drop(guest);
    (
        SocketTransport::adopt(host, liveness).expect("adopt host stream"),
        child,
    )
}
