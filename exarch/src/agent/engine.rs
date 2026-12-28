//! An agent's ral engine, in-process or over a socket.

use crate::agent::Reaper;
use crate::bus::AgentAddress;
use crate::failure::{EngineCause, EngineFailure, EngineStep, ExarchFailure, LocationError};
use crate::record::{RemoteEngine, Transient};
use crate::shell_eval::surface;
use ral_core::carrier::{
    Disconnect, IdentityTransport, ProbeError, SocketTransport, Stoppable, Transport, WaitError,
};
use ral_core::data::FOValue;
use ral_core::error::Error;
use ral_core::fact::{ConnectionFailure, ConnectionFault, Reason, WorkerRow};
use ral_core::process::{CancelCause, Scope, SessionScope};
use ral_core::shell::runtime::DeferredSink;
use std::sync::Arc;

struct SurfacePoster {
    address: AgentAddress,
    generation: u64,
}

impl DeferredSink for SurfacePoster {
    fn deliver(&self, values: Vec<FOValue>) -> std::io::Result<()> {
        let (tail, done) = surface::deferred(&values);
        self.address.post_surface(self.generation, done, tail);
        Ok(())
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
    Socket {
        transport: Box<SocketTransport>,
        reaper: Box<dyn Reaper>,
    },
}

impl Engine {
    #[cfg(test)]
    pub(crate) fn identity(&self) -> &Arc<IdentityTransport> {
        match self {
            Self::Identity(transport) => transport,
            Self::Socket { .. } => panic!("expected an identity engine"),
        }
    }

    pub(crate) fn transport(&self) -> &dyn Transport {
        match self {
            Self::Identity(transport) => &**transport,
            Self::Socket { transport, .. } => &**transport,
        }
    }

    pub(crate) fn install(&self, address: &AgentAddress, generation: u64) {
        self.transport()
            .set_deferred_sink(deferred_sink(address, generation));
        if let Self::Socket { transport, .. } = self {
            let (id, publisher) = (address.id(), Arc::clone(address.run().publisher()));
            transport.watch_silence(move |silent| {
                publisher.transient(id, Transient::ShellSilent(silent));
            });
        }
    }

    pub(crate) fn remote(&self) -> Option<RemoteEngine> {
        match self {
            Self::Identity(_) => None,
            Self::Socket { reaper, .. } => reaper.remote(),
        }
    }

    pub(crate) fn disconnect_cause(&self) -> Option<Disconnect> {
        self.transport().disconnect_cause()
    }

    /// What `probe` reads, unless the engine is silent and `within` is cancelled.
    pub(crate) fn read<T>(
        &self,
        within: Option<&Scope>,
        probe: impl FnOnce(&dyn Transport) -> Result<T, ProbeError>,
    ) -> Result<T, WaitError> {
        let transport = self.transport();
        let read = match within {
            Some(within) => probe(&Stoppable { transport, within }),
            None => probe(transport),
        };
        read.map_err(|e| match e {
            ProbeError::Unanswered(why) => why,
            ProbeError::Rejected { probe, cause } => {
                let fault = ConnectionFault::ProbeRejected { probe, cause };
                let fault = Disconnect::Lost(ConnectionFailure::Faulted(fault));
                WaitError::Disconnected(transport.disconnect(fault))
            }
        })
    }

    /// The shell's workers, for what exarch asks unbidden: a silent shell is not waited for.
    pub(crate) fn workers_at_once(&self) -> Result<Vec<WorkerRow>, WaitError> {
        let over = SessionScope::default().child();
        over.cancel(CancelCause::Cancelled);
        self.read(Some(&over), |transport| transport.workers())
    }

    /// End this engine and certify that its supervised work has stopped. Over an engine that is
    /// silent, or lost, `within` stops the wait.
    pub(crate) fn end(&self, within: &Scope) -> Result<(), LocationError> {
        match self {
            Self::Identity(transport) => transport.end().map_err(LocationError::WorkersSurvived),
            // The reaper, not the session's goodbye, certifies the end.
            Self::Socket { transport, reaper } => {
                let parted = transport.end(Some(within)).is_ok();
                reaper.reap((!parted).then_some(within))
            }
        }
    }
}

pub(crate) fn failure(step: EngineStep, why: Disconnect) -> Error {
    match why {
        Disconnect::Lost(cause) => Error::new(Reason::host(&ExarchFailure::Engine(
            EngineFailure::Helper {
                step,
                cause: EngineCause::Connection(cause),
            },
        ))),
        Disconnect::Refused(refused) => refused.into_error(),
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
