//! Where an agent's engines are made and reaped. The agent layer knows no more of the place:
//! engines in this process are [`Home`]'s, a guest's are `crate::vm`'s, and a place's are
//! `crate::place`'s.

use std::sync::Arc;

use crate::agent::EngineLost;
use crate::agent::engine::Engine;
use crate::app::Scratch;
use crate::failure::{EngineCause, EngineFailure, EngineStep, ExarchFailure, LocationError};
use crate::record::FarEngine;
use crate::shell_eval::builtins::ENGINE_TAG;
use ral_core::Runtime;
use ral_core::carrier::{Disconnect, IdentityTransport, Unanswered, WireTransport};
use ral_core::engine::EngineDefinition;
use ral_core::error::Error;
use ral_core::fact::{ConnectionClosed, ConnectionFailure, ConnectionOperation, Reason};
use ral_core::io::terminal::TerminalState;
use ral_core::process::Scope;
use ral_core::protocol::channel::{Liveness, WireStream};
use ral_core::protocol::{Attach, EngineSpec, Origin};

/// Makes a run's engines, all in one place.
pub(crate) trait Factory: Send + Sync {
    /// Make `origin`'s engine, unless `within` stops a wait for it.
    ///
    /// # Errors
    /// Why no engine came up.
    fn make(&self, origin: Origin, within: Option<&Scope>) -> Result<Engine, Disconnect>;

    /// Where a resume finds the run's files again.
    fn files(&self) -> Files<'_>;

    /// Hears an agent's engine loss, whether replaced or terminal.
    fn lost(&self, _lost: &EngineLost) {}
}

/// Where the files of a run are when it is resumed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Files<'a> {
    Here,
    At(&'a str),
    /// They go with the run.
    Gone,
}

impl<'a> Files<'a> {
    pub(crate) fn place(self) -> Option<&'a str> {
        match self {
            Self::At(place) => Some(place),
            Self::Here | Self::Gone => None,
        }
    }
}

/// Certifies that one wire engine and every process in its session have ended.
pub(crate) trait Reaper: Send + Sync {
    /// Asked again after an error, it tries again. `within` stops a wait that may be long.
    ///
    /// # Errors
    /// Returns why retirement of the engine and its session could not be certified.
    fn reap(&self, within: Option<&Scope>) -> Result<(), LocationError>;

    /// What a resume needs to end the engine, where one outlives its agent's process.
    fn far(&self) -> Option<FarEngine> {
        None
    }
}

/// A fresh, unattached engine wire paired with the [`Reaper`] that retires its session.
pub(crate) struct Dialled {
    pub stream: WireStream,
    /// What its connection is held to.
    pub liveness: Liveness,
    pub reaper: Box<dyn Reaper>,
}

impl Dialled {
    /// Attach `origin`'s session to what was dialled.
    ///
    /// # Errors
    /// A lost wire or a refused attach.
    pub(crate) fn attach(
        self,
        origin: Origin,
        within: Option<&Scope>,
    ) -> Result<Engine, Disconnect> {
        let Self {
            stream,
            liveness,
            reaper,
        } = self;
        let transport = WireTransport::adopt(stream, liveness).map_err(|e| {
            Disconnect::Lost(ConnectionFailure::Closed(ConnectionClosed::Io {
                operation: ConnectionOperation::Adopt,
                cause: ral_core::io::failure(&e),
            }))
        })?;
        transport.attach(Attach {
            engine: EngineSpec::new(ENGINE_TAG),
            origin,
        });
        (transport.await_attached(within)).map_err(Unanswered::into_disconnect)?;
        Ok(Engine::Wire {
            transport: Box::new(transport),
            reaper,
        })
    }
}

/// The dial's error as a refusal, at the step that `origin` gives.
pub(crate) fn undialled(cause: LocationError, origin: &Origin) -> Disconnect {
    let step = match origin {
        Origin::Fresh(_) => EngineStep::Starting,
        Origin::Child(_) => EngineStep::Factory,
    };
    let failure = ExarchFailure::Engine(EngineFailure::Helper {
        step,
        cause: EngineCause::Location(cause),
    });
    Disconnect::Refused(Error::new(Reason::host(&failure)).into())
}

/// Makes engines in this process, which share one runtime.
pub(crate) struct Home {
    runtime: Arc<Runtime>,
    definition: &'static EngineDefinition,
    _scratch: Arc<Scratch>,
}

impl Home {
    pub(crate) fn new(
        definition: &'static EngineDefinition,
        terminal: TerminalState,
        scratch: Arc<Scratch>,
    ) -> Result<Self, Error> {
        let spec = EngineSpec {
            terminal,
            ..EngineSpec::new(definition.tag)
        };
        Ok(Self {
            runtime: Arc::new((definition.runtime)(&spec)?),
            definition,
            _scratch: scratch,
        })
    }
}

impl Factory for Home {
    fn make(&self, origin: Origin, _within: Option<&Scope>) -> Result<Engine, Disconnect> {
        IdentityTransport::make(Arc::clone(&self.runtime), self.definition, origin)
            .map(|transport| Engine::Identity(Arc::new(transport)))
            .map_err(|refused| Disconnect::Refused(refused.into()))
    }

    fn files(&self) -> Files<'_> {
        Files::Here
    }
}
