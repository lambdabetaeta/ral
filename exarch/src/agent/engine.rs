//! An agent's ral engine, in-process or over a wire.

use crate::agent::{Body, Reaper};
use crate::bus::AgentAddress;
use crate::failure::{EngineCause, EngineFailure, EngineStep, ExarchFailure, LocationError};
use crate::record::Forensic;
use crate::shell_eval::deferred_sink;
use ral_core::carrier::{IdentityTransport, ProbeError, Severed, Transport, WireTransport};
use ral_core::error::Error;
use ral_core::fact::{ConnectionFault, Reason};
use ral_core::protocol::Attach;
use std::ops::Deref;
use std::sync::Arc;

pub(crate) enum Engine {
    Identity(Arc<IdentityTransport>),
    Wire {
        transport: Box<WireTransport>,
        reaper: Box<dyn Reaper>,
    },
}

impl Engine {
    #[cfg(test)]
    pub(crate) fn identity(&self) -> &Arc<IdentityTransport> {
        match self {
            Self::Identity(transport) => transport,
            Self::Wire { .. } => panic!("expected an identity engine"),
        }
    }

    pub(crate) fn transport(&self) -> &dyn Transport {
        match self {
            Self::Identity(transport) => &**transport,
            Self::Wire { transport, .. } => &**transport,
        }
    }

    pub(crate) fn install(&self, address: &AgentAddress, generation: u64) {
        self.transport()
            .set_deferred_sink(deferred_sink(address, generation));
    }

    pub(crate) fn severed(&self) -> Option<Severed> {
        self.transport().severed()
    }

    pub(crate) fn read<T>(
        &self,
        probe: impl FnOnce(&dyn Transport) -> Result<T, ProbeError>,
    ) -> Result<T, Severed> {
        let transport = self.transport();
        probe(transport).map_err(|e| match e {
            ProbeError::Severed(cause) => cause,
            ProbeError::Rejected { probe, cause } => {
                transport.sever(Severed::Faulted(ConnectionFault::ProbeRejected {
                    probe,
                    cause,
                }))
            }
        })
    }

    /// End this engine and certify that its supervised work has stopped.
    pub(crate) fn end(&self) -> Result<(), LocationError> {
        match self {
            Self::Identity(transport) => transport.end().map_err(LocationError::WorkersSurvived),
            // The reaper, not the session's goodbye, certifies the end.
            Self::Wire { transport, reaper } => {
                let _ = transport.end();
                reaper.reap()
            }
        }
    }
}

/// An engine made but not yet installed in an agent, ended if dropped.
#[must_use = "an acquired engine must be installed into an agent or explicitly retired"]
pub(crate) struct UninstalledEngine(Option<Engine>);

impl UninstalledEngine {
    pub(crate) fn new(engine: Engine) -> Self {
        Self(Some(engine))
    }

    /// Attach `transport` under `attach`; a refused or lost attach hands the
    /// engine back for retirement.
    pub(crate) fn wire(
        transport: WireTransport,
        reaper: Box<dyn Reaper>,
        attach: Attach,
    ) -> Result<Self, (Severed, Self)> {
        transport.attach(attach);
        let attached = transport.await_attached();
        let engine = Self::new(Engine::Wire {
            transport: Box::new(transport),
            reaper,
        });
        match attached {
            Ok(()) => Ok(engine),
            Err(lost) => Err((lost, engine)),
        }
    }

    pub(crate) fn into_installed(mut self) -> Engine {
        self.0
            .take()
            .expect("UninstalledEngine must be consumed once")
    }

    pub(crate) fn retire(mut self) -> Result<(), LocationError> {
        self.0
            .take()
            .expect("UninstalledEngine must be consumed once")
            .end()
    }

    /// Retire this engine unused: the line for an end that could not be certified.
    pub(crate) fn discard(self) -> Option<String> {
        self.retire().err().map(|why| uncertified_unused(&why))
    }
}

impl From<IdentityTransport> for UninstalledEngine {
    fn from(transport: IdentityTransport) -> Self {
        Self::new(Engine::Identity(Arc::new(transport)))
    }
}

impl Deref for UninstalledEngine {
    type Target = Engine;

    fn deref(&self) -> &Self::Target {
        self.0
            .as_ref()
            .expect("UninstalledEngine holds an engine until consumed")
    }
}

impl Drop for UninstalledEngine {
    fn drop(&mut self) {
        if let Some(engine) = self.0.take() {
            let _ = engine.end();
        }
    }
}

/// The line for an engine never installed whose end could not be certified.
pub(crate) fn uncertified_unused(cause: &LocationError) -> String {
    format!("an unused engine could not be certified stopped: {cause}")
}

impl Body {
    pub(crate) fn record_teardown_failure(&mut self, failure: String) {
        self.log
            .record_emitter()
            .emit_or_end(Forensic::TeardownFailed {
                failure: failure.clone(),
            });
        self.failures.push(failure);
    }

    /// Record the uncertified end of an engine never installed: its line.
    pub(crate) fn record_unused(&mut self, cause: &LocationError) -> String {
        let failure = uncertified_unused(cause);
        self.record_teardown_failure(failure.clone());
        failure
    }
}

pub(crate) fn failure(step: EngineStep, lost: &Severed) -> Error {
    match lost.connection_failure() {
        Ok(cause) => Error::new(Reason::host(&ExarchFailure::Engine(
            EngineFailure::Helper {
                step,
                cause: EngineCause::Connection(cause),
            },
        ))),
        Err(refused) => refused.to_error(),
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
