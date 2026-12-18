//! The in-process carrier: an [`Engine`] behind the session lock, run on the
//! calling thread, its rails calling the `Host` directly.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::mpsc;

use super::{
    ControlRoute, ControlSender, DispatchLoss, Ends, EventReceiver, Host, ProbeError, Severed,
    Transport, forbid_reentry,
};
use crate::data::FOValue;
use crate::engine::{Engine, EngineInstaller, Rails, Scopes};
use crate::error::Error;
use crate::fact::Probe;
use crate::process::Scope;
use crate::protocol::channel::WriteError;
use crate::protocol::{Attach, DispatchId, Event, Origin, Run, WireError};
use crate::shell::runtime::Runtime;
use crate::sync::LockExt as _;

/// A session lock that cannot poison-panic, named for the one state it
/// guards: a run that unwinds drops its guard mid-mutation, and recovering
/// the poison (via [`LockExt`](crate::sync::LockExt)) rather than unwrapping
/// it means such a run can never wedge the session for whatever runs next.
struct SessionLock(std::sync::Mutex<Engine>);

impl SessionLock {
    fn lock(&self) -> std::sync::MutexGuard<'_, Engine> {
        self.0.lock_ignore_poison()
    }
}

/// The in-process carrier: an [`Engine`] behind the session lock, run on the
/// calling thread, its rails calling the `Host` directly.
pub struct IdentityTransport {
    engine: SessionLock,
    /// The engine's scopes, outside the lock, so a `Control` lands on a
    /// dispatch still waiting to take it.
    scopes: Arc<Scopes>,
    event_tx: mpsc::Sender<(DispatchId, Event)>,
    ends: Ends,
}

impl IdentityTransport {
    /// Boot an engine from `attach`, in this process.
    ///
    /// # Errors
    /// [`Severed::Refused`], in the refusing step's own words — the verdict
    /// `WireTransport::await_attached` gives.
    pub fn boot(installers: &'static [EngineInstaller], attach: &Attach) -> Result<Self, Severed> {
        Engine::boot(installers, attach)
            .map(Self::over)
            .map_err(|refused| Severed::Refused(WireError::of(&refused)))
    }

    /// Make `origin`'s engine on `runtime`, in this process.
    ///
    /// # Errors
    /// As [`Engine::make`].
    pub fn make(
        runtime: Arc<Runtime>,
        installer: &EngineInstaller,
        origin: &Origin,
    ) -> Result<Self, Error> {
        Engine::make(runtime, installer, origin).map(Self::over)
    }

    fn over(engine: Engine) -> Self {
        let (event_tx, event_rx) = mpsc::channel();
        let scopes = engine.scopes().clone();
        let control = ControlSender::new(ControlRoute::Identity(scopes.clone()));
        Self {
            scopes,
            engine: SessionLock(std::sync::Mutex::new(engine)),
            event_tx,
            ends: Ends::new(control, EventReceiver::new(event_rx), Arc::default()),
        }
    }

    /// End the root with `Cancelled`, its host's own teardown, wipe the roster
    /// under the session lock, and count surviving worker threads; idempotent.
    ///
    /// # Errors
    /// How many worker threads outlived the grace period.
    pub fn end(&self) -> Result<(), NonZeroUsize> {
        forbid_reentry(self);
        self.control().end(crate::process::RootCause::Cancelled);
        let workers = &self.engine.lock().shell.session.workers;
        workers.cancel_all();
        NonZeroUsize::new(workers.live_workers()).map_or(Ok(()), Err)
    }

    /// Read the engine's shell under the session lock.
    #[cfg(feature = "test-util")]
    pub(crate) fn inspect<R>(&self, read: impl FnOnce(&crate::shell::runtime::Shell) -> R) -> R {
        forbid_reentry(self);
        read(&self.engine.lock().shell)
    }
}

/// The identity transport's enquiry desk: a direct, same-thread wrapper
/// around the host's `Host`, installed onto each dispatch's `RunRequest`.
///
/// Draining `events` before `host.enquire` is what keeps a handler from
/// running ahead of the run's own surface output.
struct IdentityDesk {
    host: Arc<dyn Host>,
    events: Arc<EventReceiver>,
}

impl crate::shell::runtime::EnquiryDesk for IdentityDesk {
    /// `_scope` goes unpolled:
    /// [`EnquiryDesk::enquire`](crate::shell::runtime::EnquiryDesk::enquire)
    /// is contractually blocking and short, so a `Host` answers at once and
    /// leaves nothing here to park on.
    fn enquire(
        &self,
        req: FOValue,
        _scope: &crate::process::Scope,
    ) -> crate::shell::runtime::Settled<FOValue> {
        let mut carried = std::collections::VecDeque::new();
        while let Some((did, event)) = self.events.try_recv() {
            match event {
                Event::Surface(val) => self.host.surface(&val),
                other => carried.push_back((did, other)),
            }
        }
        for item in carried {
            self.events.stash.lock_ignore_poison().push_back(item);
        }
        self.host
            .enquire(req)
            .map_err(|e| WireError::of(&e).to_error().into())
    }
}

impl Transport for IdentityTransport {
    fn ends(&self) -> &Ends {
        &self.ends
    }

    fn dispatch(
        &self,
        id: DispatchId,
        run: Run,
        host: &Arc<dyn Host>,
        within: Option<&Scope>,
    ) -> Result<(), DispatchLoss> {
        if let Some(cause) = self.severed() {
            return Err(DispatchLoss::NotSent(cause));
        }
        let scope = self.scopes.open(id, within);
        let events = self.event_tx.clone();
        let rails = Rails {
            outlet: Arc::new(move |id, event| {
                events.send((id, event)).map_err(|_| WriteError::Severed)
            }),
            deferred: self.ends.deferred_sink.lock_ignore_poison().clone(),
            desk: Arc::new(IdentityDesk {
                host: host.clone(),
                events: self.ends.events.clone(),
            }),
        };
        let report = self.engine.lock().run(id, run, rails, &scope);
        let _ = self.event_tx.send((id, Event::Report(report)));
        Ok(())
    }

    fn probe(&self, probe: &Probe) -> Result<FOValue, ProbeError> {
        forbid_reentry(self);
        if let Some(cause) = self.severed() {
            return Err(ProbeError::Severed(cause));
        }
        Ok(self.engine.lock().probe(probe))
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
