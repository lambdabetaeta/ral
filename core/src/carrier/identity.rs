//! The in-process carrier runs an [`Engine`] on the caller's thread.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::mpsc;

use super::{
    ClientEndpoint, ControlRoute, ControlSender, Disconnect, DispatchLoss, EventReceiver, Host,
    ProbeError, Transport, forbid_reentry,
};
use crate::data::FOValue;
use crate::engine::{Engine, EngineDefinition, Scopes, surface};
use crate::error::Error;
use crate::fact::Probe;
use crate::process::Scope;
use crate::protocol::channel::WriteError;
use crate::protocol::{Attach, DispatchId, Event, Origin, Run, WireError};
use crate::shell::run::RunRequest;
use crate::shell::runtime::Runtime;
use crate::sync::LockExt as _;

/// An in-process [`Engine`] whose dispatches run under the session lock.
pub struct IdentityTransport {
    /// The session lock. A run that unwinds drops its guard mid-mutation;
    /// `lock_ignore_poison` means it never wedges the next run.
    engine: std::sync::Mutex<Engine>,
    /// The engine's scopes, outside the lock, so a `Control` lands on a
    /// dispatch still waiting to take it.
    scopes: Arc<Scopes>,
    event_tx: mpsc::Sender<(DispatchId, Event)>,
    endpoint: ClientEndpoint,
}

impl IdentityTransport {
    /// Boot an engine from `attach`, in this process.
    ///
    /// # Errors
    /// [`Disconnect::Refused`], in the refusing step's own words — the verdict
    /// `WireTransport::await_attached` gives.
    pub fn boot(
        definitions: &'static [EngineDefinition],
        attach: &Attach,
    ) -> Result<Self, Disconnect> {
        Engine::boot(definitions, attach)
            .map(Self::over)
            .map_err(|refused| Disconnect::Refused(WireError::of(&refused)))
    }

    /// Make `origin`'s engine on `runtime`, in this process.
    ///
    /// # Errors
    /// As [`Engine::make`].
    pub fn make(
        runtime: Arc<Runtime>,
        definition: &EngineDefinition,
        origin: &Origin,
    ) -> Result<Self, Error> {
        Engine::make(runtime, definition, origin).map(Self::over)
    }

    fn over(engine: Engine) -> Self {
        let (event_tx, event_rx) = mpsc::channel();
        let scopes = engine.scopes().clone();
        let control = ControlSender::new(ControlRoute::Identity(scopes.clone()));
        Self {
            scopes,
            engine: std::sync::Mutex::new(engine),
            event_tx,
            endpoint: ClientEndpoint::new(control, EventReceiver::new(event_rx), Arc::default()),
        }
    }

    /// Cancel the session scope and drain its worker registry.
    ///
    /// # Errors
    /// How many worker threads outlived the grace period.
    pub fn end(&self) -> Result<(), NonZeroUsize> {
        forbid_reentry(self);
        self.control().end(crate::process::RootCause::Cancelled);
        let workers = &self.engine.lock_ignore_poison().shell.session.workers;
        workers.cancel_all();
        NonZeroUsize::new(workers.live_workers()).map_or(Ok(()), Err)
    }

    /// Read the engine's shell under the session lock.
    #[cfg(feature = "test-util")]
    pub(crate) fn inspect<R>(&self, read: impl FnOnce(&crate::shell::runtime::Shell) -> R) -> R {
        forbid_reentry(self);
        read(&self.engine.lock_ignore_poison().shell)
    }
}

/// Drain earlier surface events before answering a host enquiry.
struct IdentityEnquiries {
    host: Arc<dyn Host>,
    events: Arc<EventReceiver>,
}

impl crate::shell::runtime::EnquiryHandler for IdentityEnquiries {
    /// `_scope` goes unpolled:
    /// [`EnquiryHandler::enquire`](crate::shell::runtime::EnquiryHandler::enquire)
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
    fn endpoint(&self) -> &ClientEndpoint {
        &self.endpoint
    }

    fn dispatch(
        &self,
        id: DispatchId,
        run: Run,
        host: &Arc<dyn Host>,
        within: Option<&Scope>,
    ) -> Result<(), DispatchLoss> {
        if let Some(cause) = self.disconnect_cause() {
            return Err(DispatchLoss::NotSent(cause));
        }
        let scope = self.scopes.open(id, within);
        let events = self.event_tx.clone();
        let request = RunRequest {
            run,
            surface: Some(surface(
                id,
                Arc::new(move |id, event| {
                    events
                        .send((id, event))
                        .map_err(|_| WriteError::Disconnected)
                }),
            )),
            deferred: self.endpoint.deferred_sink.lock_ignore_poison().clone(),
            enquiry: Some(Arc::new(IdentityEnquiries {
                host: host.clone(),
                events: self.endpoint.events.clone(),
            })),
        };
        let report = self.engine.lock_ignore_poison().run(request, &scope);
        let _ = self.event_tx.send((id, Event::Report(report)));
        Ok(())
    }

    fn probe(&self, probe: &Probe) -> Result<FOValue, ProbeError> {
        forbid_reentry(self);
        if let Some(cause) = self.disconnect_cause() {
            return Err(ProbeError::Disconnected(cause));
        }
        Ok(self.engine.lock_ignore_poison().probe(probe))
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
