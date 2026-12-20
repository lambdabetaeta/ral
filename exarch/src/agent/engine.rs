//! An agent's ral engine, in-process or over a wire.

use crate::agent::Reaper;
use crate::bus::AgentAddress;
use crate::failure::{EngineCause, EngineFailure, EngineStep, ExarchFailure, LocationError};
use crate::shell_eval::surface;
use ral_core::carrier::{Disconnect, IdentityTransport, ProbeError, Transport, WireTransport};
use ral_core::data::FOValue;
use ral_core::error::Error;
use ral_core::fact::{ConnectionFailure, ConnectionFault, Reason};
use ral_core::shell::runtime::DeferredSink;
use std::sync::Arc;

struct SurfacePoster {
    address: AgentAddress,
    generation: u64,
}

impl DeferredSink for SurfacePoster {
    fn deliver(&self, values: Vec<FOValue>) {
        let (tail, done) = surface::deferred(&values);
        self.address.post_surface(self.generation, done, tail);
    }
}

/// Workers retain their engine's generation across later dispatches.
pub(super) fn deferred_sink(address: &AgentAddress, generation: u64) -> Arc<dyn DeferredSink> {
    Arc::new(SurfacePoster {
        address: address.clone(),
        generation,
    })
}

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

    pub(crate) fn disconnect_cause(&self) -> Option<Disconnect> {
        self.transport().disconnect_cause()
    }

    pub(crate) fn read<T>(
        &self,
        probe: impl FnOnce(&dyn Transport) -> Result<T, ProbeError>,
    ) -> Result<T, Disconnect> {
        let transport = self.transport();
        probe(transport).map_err(|e| match e {
            ProbeError::Disconnected(cause) => cause,
            ProbeError::Rejected { probe, cause } => transport.disconnect(Disconnect::Lost(
                ConnectionFailure::Faulted(ConnectionFault::ProbeRejected { probe, cause }),
            )),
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

pub(crate) fn failure(step: EngineStep, lost: &Disconnect) -> Error {
    match lost.connection_failure() {
        Ok(cause) => Error::new(Reason::host(&ExarchFailure::Engine(
            EngineFailure::Helper {
                step,
                cause: EngineCause::Connection(cause.clone()),
            },
        ))),
        Err(refused) => refused.clone().into_error(),
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
