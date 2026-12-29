//! The in-process carrier runs an [`Engine`] on the caller's thread.

use std::cell::RefCell;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::mpsc;

use super::{
    ClientEndpoint, ControlRoute, ControlSender, Disconnect, DispatchLoss, Host, ProbeError,
    Transport, WaitError, forbid_reentry,
};
use crate::authority::policy::GrantStack;
use crate::data::FOValue;
use crate::engine::{Engine, EngineDefinition, Scopes, surface};
use crate::error::Error;
use crate::fact::Probe;
use crate::process::Scope;
use crate::protocol::channel::WriteError;
use crate::protocol::{Attach, DispatchId, Event, Fault, Origin, RecordedGrants, Report, Run};
use crate::shell::run::RunRequest;
use crate::shell::runtime::Runtime;
use crate::sync::LockExt as _;

/// An in-process [`Engine`] whose dispatches run under the session lock.
pub struct IdentityTransport {
    /// Ignore poisoning so a panicking dispatch can still be followed by another run.
    engine: std::sync::Mutex<Engine>,
    /// Control can cancel a dispatch waiting for the session lock.
    scopes: Arc<Scopes>,
    endpoint: ClientEndpoint,
}

impl IdentityTransport {
    /// Boot an engine from `attach`, in this process.
    ///
    /// # Errors
    /// [`Disconnect::Refused`] with the engine's diagnostic, as on socket attach.
    pub fn boot(
        definitions: &'static [EngineDefinition],
        attach: Attach,
    ) -> Result<Self, Disconnect> {
        Engine::boot(definitions, &GrantStack::default(), attach)
            .map(Self::new)
            .map_err(|refused| Disconnect::Refused(refused.into()))
    }

    /// Make `origin`'s engine on `runtime`, in this process.
    ///
    /// # Errors
    /// As [`Engine::make`].
    pub fn make(
        runtime: Arc<Runtime>,
        definition: &EngineDefinition,
        origin: Origin,
    ) -> Result<Self, Error> {
        Engine::make(runtime, definition, &GrantStack::default(), origin).map(Self::new)
    }

    fn new(engine: Engine) -> Self {
        let scopes = engine.scopes().clone();
        let control = ControlSender::new(ControlRoute::Identity(scopes.clone()));
        Self {
            scopes,
            engine: std::sync::Mutex::new(engine),
            endpoint: ClientEndpoint::new(control, Arc::default()),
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

    /// Have the shell lie on `ceiling`, and under `recorded` above it, as a fresh one would, whether
    /// or not it was made so. Whether it lay on another.
    ///
    /// # Errors
    /// Malformed `recorded`; the shell stays as it was.
    pub fn lay(&self, ceiling: &GrantStack, recorded: &RecordedGrants) -> Result<bool, Error> {
        forbid_reentry(self);
        self.engine.lock_ignore_poison().lay(ceiling, recorded)
    }

    /// Read the engine's shell under the session lock.
    #[cfg(feature = "test-util")]
    pub(crate) fn inspect<R>(&self, read: impl FnOnce(&crate::shell::runtime::Shell) -> R) -> R {
        forbid_reentry(self);
        read(&self.engine.lock_ignore_poison().shell)
    }
}

/// The host of one dispatch, and what the run has surfaced that the host has yet to hear.
struct IdentityHost<'a> {
    host: RefCell<&'a mut dyn Host>,
    events: mpsc::Receiver<Event>,
}

impl IdentityHost<'_> {
    fn surface(&self) {
        let mut host = self.host.borrow_mut();
        for event in self.events.try_iter() {
            if let Event::Surface(value) = event {
                host.surface(&value);
            }
        }
    }
}

impl crate::shell::runtime::EnquiryHandler for IdentityHost<'_> {
    /// The handler answers synchronously and does not poll `_scope`. See
    /// [`EnquiryHandler::enquire`](crate::shell::runtime::EnquiryHandler::enquire).
    fn enquire(
        &self,
        req: FOValue,
        _scope: &crate::process::Scope,
    ) -> crate::shell::runtime::Settled<FOValue> {
        self.surface();
        (self.host.borrow_mut().enquire(req)).map_err(|e| Fault::from(e).into_error().into())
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
        host: &mut dyn Host,
        within: Option<&Scope>,
    ) -> Result<Report, DispatchLoss> {
        if let Some(cause) = self.disconnect_cause() {
            return Err(DispatchLoss::NotSent(WaitError::Disconnected(cause)));
        }
        let scope = self.scopes.open(id, within);
        let (sender, events) = mpsc::channel();
        let host = IdentityHost {
            host: RefCell::new(host),
            events,
        };
        let request = RunRequest {
            run,
            surface: Some(surface(
                id,
                Arc::new(move |_, event| {
                    (sender.send(event)).map_err(|_| WriteError::Disconnected)
                }),
            )),
            deferred: self.endpoint.deferred_sink.lock_ignore_poison().clone(),
            enquiry: Some(&host),
        };
        let report = self.engine.lock_ignore_poison().run(request, &scope);
        host.surface();
        Ok(report)
    }

    /// The reading comes at once, so there is no wait to stop.
    fn probe(&self, probe: &Probe, _within: Option<&Scope>) -> Result<FOValue, ProbeError> {
        forbid_reentry(self);
        if let Some(cause) = self.disconnect_cause() {
            return Err(ProbeError::Unanswered(WaitError::Disconnected(cause)));
        }
        Ok(self.engine.lock_ignore_poison().probe(probe))
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
