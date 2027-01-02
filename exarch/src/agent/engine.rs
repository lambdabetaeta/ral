//! An agent's ral engine, in-process or over a socket.

use crate::agent::Reaper;
use crate::agent::enquiry::{Asker, answer, decode};
use crate::agent::fleet::Fleet;
use crate::exarchate::AgentAddress;
use crate::failure::{EngineCause, EngineFailure, EngineStep, ExarchFailure, LocationError};
use crate::record::{RemoteEngine, ShellLocation, Transient};
use crate::shell_eval::surface;
use ral_core::authority::policy::GrantStack;
use ral_core::carrier::{
    Disconnect, Hearing, IdentityTransport, ProbeError, SocketTransport, Stoppable, Transport,
    WaitError,
};
use ral_core::data::FOValue;
use ral_core::error::Error;
use ral_core::fact::{ConnectionClosed, ConnectionFailure, ConnectionFault, Reason, WorkerRow};
use ral_core::process::{CancelCause, Scope, SessionScope};
use ral_core::protocol::RecordedGrants;
use ral_core::protocol::probe::Grants;
use ral_core::shell::runtime::{SessionHost, Surfaced, no_enquiry_handler};
use std::sync::{Arc, Weak};

/// What of an agent outlives a run of its shell, for the workers of that shell.
struct ShellHost {
    address: AgentAddress,
    generation: u64,
    fleet: Weak<Fleet>,
}

impl SessionHost for ShellHost {
    fn deliver(&self, _scope: &Scope, value: Surfaced) -> std::io::Result<()> {
        let worker = self.address.worker(self.generation);
        if let Surfaced::Done(done) = value {
            worker.post_ending(done);
        } else if let Some(row) = surface::row(value, true) {
            // A shell that is gone records nothing; a failed write has cut the exarchate.
            let _ = worker.surfaced_row(row);
        }
        Ok(())
    }

    fn enquire(&self, req: FOValue, within: &Scope) -> Result<FOValue, Error> {
        let asked = decode(&req, self.address.who())?;
        let fleet = self.fleet.upgrade().ok_or_else(no_enquiry_handler)?;
        let by = Asker {
            fleet: &fleet,
            actor: &self.address.worker(self.generation),
            turn: None,
            within: &within.unshielded(),
        };
        answer(by, asked).0
    }
}

/// Workers retain their engine's generation across later dispatches.
pub(super) fn session_host(
    address: &AgentAddress,
    generation: u64,
    fleet: &Arc<Fleet>,
) -> Arc<dyn SessionHost> {
    Arc::new(ShellHost {
        address: address.clone(),
        generation,
        fleet: Arc::downgrade(fleet),
    })
}

/// An engine, known with the grants of its session.
pub(crate) struct Engine {
    link: Link,
    grants: Grants,
}

pub(crate) enum Link {
    Identity(Arc<IdentityTransport>),
    Socket {
        transport: Box<SocketTransport>,
        reaper: Box<dyn Reaper>,
    },
}

impl Link {
    fn transport(&self) -> &dyn Transport {
        match self {
            Self::Identity(transport) => &**transport,
            Self::Socket { transport, .. } => &**transport,
        }
    }
}

/// What `probe` reads over `transport`, unless the engine is silent and `within` is cancelled.
fn read<T>(
    transport: &dyn Transport,
    within: &Scope,
    probe: impl FnOnce(&dyn Transport) -> Result<T, ProbeError>,
) -> Result<T, WaitError> {
    probe(&Stoppable { transport, within }).map_err(|e| match e {
        ProbeError::Unanswered(why) => why,
        ProbeError::Rejected { probe, cause } => {
            let fault = ConnectionFault::ProbeRejected { probe, cause };
            let fault = Disconnect::Lost(ConnectionFailure::Faulted(fault));
            WaitError::Disconnected(transport.disconnect(fault))
        }
    })
}

impl Engine {
    /// Asks the session's grants once, before any run: only [`Self::lay`] changes them, and a
    /// `grant` block for its own extent.
    ///
    /// # Errors
    /// The engine did not answer, or `within` stopped the wait.
    pub(crate) fn new(link: Link, within: &Scope) -> Result<Self, WaitError> {
        let grants = read(link.transport(), within, |t| t.grants())?;
        Ok(Self { link, grants })
    }

    pub(crate) fn grants(&self) -> &Grants {
        &self.grants
    }

    /// Have a shell in this process lie on `ceiling`, and under `recorded` above it.
    ///
    /// # Errors
    /// Why it can run nothing now.
    pub(crate) fn lay(
        &mut self,
        ceiling: &GrantStack,
        recorded: &RecordedGrants,
    ) -> Result<(), String> {
        if let Link::Identity(shell) = &self.link
            && shell.lay(ceiling, recorded).map_err(|why| why.plain())?
        {
            let grants = self.read(&SessionScope::default(), |t| t.grants());
            self.grants = grants.map_err(|why| why.to_string())?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn identity(&self) -> &Arc<IdentityTransport> {
        match &self.link {
            Link::Identity(transport) => transport,
            Link::Socket { .. } => panic!("expected an identity engine"),
        }
    }

    pub(crate) fn transport(&self) -> &dyn Transport {
        self.link.transport()
    }

    pub(crate) fn install(&self, address: &AgentAddress, generation: u64, fleet: &Arc<Fleet>) {
        self.transport()
            .set_session_host(session_host(address, generation, fleet));
        if let Link::Socket { transport, .. } = &self.link {
            let worker = address.worker(generation);
            // Elsewhere a new shell may be out of reach, and an agent without one ends.
            let wakes = fleet.launch.factory.location() == ShellLocation::Machine;
            transport.watch(move |hearing| {
                let silent = Transient::ShellSilent(hearing != Hearing::Heard);
                worker.exarchate().live().hear(worker.id(), silent);
                if hearing == Hearing::Ended {
                    worker.lost_shell(wakes);
                }
            });
        }
    }

    pub(crate) fn remote(&self) -> Option<RemoteEngine> {
        match &self.link {
            Link::Identity(_) => None,
            Link::Socket { reaper, .. } => reaper.remote(),
        }
    }

    pub(crate) fn disconnect_cause(&self) -> Option<Disconnect> {
        self.transport().disconnect_cause()
    }

    /// Cut the link, so that the next exchange replaces this engine as any lost one.
    pub(crate) fn sever(&self) {
        let cut = ConnectionFailure::Closed(ConnectionClosed::TransportDropped);
        let _ = self.transport().disconnect(Disconnect::Lost(cut));
    }

    /// [`read`] over this engine.
    pub(crate) fn read<T>(
        &self,
        within: &Scope,
        probe: impl FnOnce(&dyn Transport) -> Result<T, ProbeError>,
    ) -> Result<T, WaitError> {
        read(self.transport(), within, probe)
    }

    /// The shell's workers, for what exarch asks unbidden: a silent shell is not waited for.
    pub(crate) fn workers_at_once(&self) -> Result<Vec<WorkerRow>, WaitError> {
        let over = SessionScope::default().child();
        over.cancel(CancelCause::Cancelled);
        self.read(&over, |transport| transport.workers())
    }

    /// End this engine and certify that its supervised work has stopped. Over an engine that is
    /// silent, or lost, `within` stops the wait.
    pub(crate) fn end(&self, within: &Scope) -> Result<(), LocationError> {
        match &self.link {
            Link::Identity(transport) => transport.end().map_err(LocationError::WorkersSurvived),
            // The reaper, not the session's goodbye, certifies the end.
            Link::Socket { transport, reaper } => {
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
