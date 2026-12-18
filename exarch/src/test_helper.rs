//! A real engine on a local socket, shared by wire tests.

use crate::failure::{EngineFactoryFailure, LocationError, ReapRefusal};
use crate::host::{Dialled, Factory, Reaper};
use ral_core::carrier::WireTransport;
use ral_core::protocol::channel::Liveness;
use ral_core::sync::LockExt;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::process::Child;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

type Hook = Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>;

/// What answers a [`FakeFactory`]'s dial.
pub enum Guest {
    /// A re-exec'd `--engine` child, as the guest daemon spawns one.
    Spawns,
    /// Nobody: an engine that died at birth.
    Closes,
    /// No engine could be made.
    Refuses(LocationError),
}

/// A [`Factory`] standing in for the guest daemon. It counts dials and
/// reaps; its reaps kill the child and certify, unless it is
/// [`FakeFactory::uncertified`].
pub struct FakeFactory {
    guest: Guest,
    certifies: bool,
    dials: AtomicUsize,
    reaps: Arc<AtomicUsize>,
    before_reap: Hook,
}

impl FakeFactory {
    #[must_use]
    pub fn new(guest: Guest) -> Arc<Self> {
        Self::with(guest, true)
    }

    /// A factory whose reaps never certify.
    #[must_use]
    pub fn uncertified(guest: Guest) -> Arc<Self> {
        Self::with(guest, false)
    }

    fn with(guest: Guest, certifies: bool) -> Arc<Self> {
        Arc::new(Self {
            guest,
            certifies,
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
}

impl Factory for FakeFactory {
    fn engine(&self) -> Result<Dialled, LocationError> {
        self.dials.fetch_add(1, Ordering::SeqCst);
        if let Guest::Refuses(why) = &self.guest {
            return Err(why.clone());
        }
        let (stream, guest) = UnixStream::pair().map_err(|e| {
            LocationError::Dial(EngineFactoryFailure::Io(ral_core::io::failure(&e)))
        })?;
        let child = matches!(self.guest, Guest::Spawns).then(|| spawn_engine_on(&guest));
        Ok(Dialled {
            stream,
            reaper: Box::new(FakeReaper {
                child: Mutex::new(child),
                certifies: self.certifies,
                reaps: Arc::clone(&self.reaps),
                before_reap: Arc::clone(&self.before_reap),
            }),
        })
    }
}

/// Kills its child at a certifying reap, or else when dropped.
struct FakeReaper {
    child: Mutex<Option<Child>>,
    certifies: bool,
    reaps: Arc<AtomicUsize>,
    before_reap: Hook,
}

impl FakeReaper {
    fn kill(&self) -> std::io::Result<()> {
        let Some(mut child) = self.child.lock_ignore_poison().take() else {
            return Ok(());
        };
        let _ = child.kill();
        child.wait().map(drop)
    }
}

impl Reaper for FakeReaper {
    fn reap(&self) -> Result<(), LocationError> {
        let hook = self.before_reap.lock_ignore_poison().take();
        if let Some(hook) = hook {
            hook();
        }
        self.reaps.fetch_add(1, Ordering::SeqCst);
        if !self.certifies {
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
    // `dup2`/`close`, with no allocation and no locking.
    unsafe {
        use std::os::unix::process::CommandExt;
        cmd.pre_exec(move || {
            if libc::dup2(guest_fd, 3) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if guest_fd != 3 {
                libc::close(guest_fd);
            }
            Ok(())
        });
    }
    cmd.spawn().expect("spawn engine child")
}

pub fn engine_over_socketpair(liveness: Liveness) -> (WireTransport, std::process::Child) {
    let (host, guest) = UnixStream::pair().expect("socketpair");
    let child = spawn_engine_on(&guest);
    drop(guest);
    (
        WireTransport::adopt(host, liveness).expect("adopt host stream"),
        child,
    )
}
