//! Where an agent's ral engines are made and reaped.

use crate::agent::engine::{Engine, failure};
use crate::agent::{Dialled, EngineLost, Factory};
use crate::app::Scratch;
use crate::failure::{EngineCause, EngineFailure, EngineStep, ExarchFailure};
use crate::shell_eval::builtins;
use ral_core::carrier::{Disconnect, IdentityTransport, Unanswered, WireTransport};
use ral_core::engine::EngineDefinition;
use ral_core::error::Error;
use ral_core::fact::{
    ConnectionClosed, ConnectionFailure, ConnectionOperation, ProtocolFailure, Reason,
};
use ral_core::process::Scope;
use ral_core::protocol::{Attach, EngineSpec, Origin};
use std::sync::Arc;

pub(crate) enum Location {
    Identity {
        runtime: Arc<ral_core::Runtime>,
        definition: &'static EngineDefinition,
        _scratch: Arc<Scratch>,
    },
    Wire {
        spec: EngineSpec,
        factory: Arc<dyn Factory>,
    },
}

/// Why no engine came up.
#[derive(Debug)]
pub(crate) enum Unbooted {
    /// Startup or dialing failed before an engine was available.
    Unmade(Error),
    /// Its wire was lost at `step`, or it refused its attach.
    Disconnected { step: EngineStep, lost: Disconnect },
}

impl Unbooted {
    /// What a session that never started hears: a refusal unless the wire was lost.
    pub(crate) fn disconnect_cause(self) -> Disconnect {
        match self {
            Self::Unmade(error) => Disconnect::Refused(error.into()),
            Self::Disconnected { lost, .. } => lost,
        }
    }
}

impl From<Unbooted> for Error {
    fn from(unbooted: Unbooted) -> Self {
        match unbooted {
            Unbooted::Unmade(error) => error,
            Unbooted::Disconnected { step, lost } => failure(step, Unanswered::Disconnected(lost)),
        }
    }
}

/// Adopt and attach a dialled engine.
pub(crate) fn attach(
    Dialled {
        stream,
        liveness,
        reaper,
    }: Dialled,
    request: Attach,
    within: Option<&Scope>,
) -> Result<Engine, Unbooted> {
    let step = match request.origin {
        Origin::Fresh(_) => EngineStep::Starting,
        Origin::Child(_) => EngineStep::Attach,
    };
    let disconnected = |lost| Unbooted::Disconnected { step, lost };
    let transport = WireTransport::adopt(stream, liveness).map_err(|e| {
        disconnected(Disconnect::Lost(ConnectionFailure::Closed(
            ConnectionClosed::Io {
                operation: ConnectionOperation::Adopt,
                cause: ral_core::io::failure(&e),
            },
        )))
    })?;
    transport.attach(request);
    (transport.await_attached(within)).map_err(|why| disconnected(why.into_disconnect()))?;
    Ok(Engine::Wire {
        transport: Box::new(transport),
        reaper,
    })
}

impl Location {
    pub(crate) fn identity(
        definitions: &'static [EngineDefinition],
        terminal: ral_core::io::terminal::TerminalState,
        scratch: Arc<Scratch>,
    ) -> Result<Self, Error> {
        let definition = definitions
            .iter()
            .find(|i| i.tag == builtins::ENGINE_TAG)
            .ok_or_else(|| {
                Error::new(Reason::Protocol(Box::new(
                    ProtocolFailure::UnknownDefinition(builtins::ENGINE_TAG.into()),
                )))
            })?;
        let spec = EngineSpec {
            terminal,
            ..EngineSpec::new(builtins::ENGINE_TAG)
        };
        let runtime = Arc::new((definition.runtime)(&spec)?);
        Ok(Self::Identity {
            runtime,
            definition,
            _scratch: scratch,
        })
    }

    /// Make `origin`'s engine here, unless `within` stops a wait for it.
    pub(crate) fn make(&self, origin: Origin, within: Option<&Scope>) -> Result<Engine, Unbooted> {
        match self {
            Self::Identity {
                runtime,
                definition,
                ..
            } => IdentityTransport::make(Arc::clone(runtime), definition, origin)
                .map(|transport| Engine::Identity(Arc::new(transport)))
                .map_err(Unbooted::Unmade),
            Self::Wire { spec, factory } => {
                let step = match origin {
                    Origin::Fresh(_) => EngineStep::Starting,
                    Origin::Child(_) => EngineStep::Factory,
                };
                let dialled = factory.engine(within).map_err(|cause| {
                    Unbooted::Unmade(Error::new(Reason::host(&ExarchFailure::Engine(
                        EngineFailure::Helper {
                            step,
                            cause: EngineCause::Location(cause),
                        },
                    ))))
                })?;
                attach(
                    dialled,
                    Attach {
                        engine: spec.clone(),
                        origin,
                    },
                    within,
                )
            }
        }
    }

    /// The place where its engines are, if that outlasts the run.
    pub(crate) fn place(&self) -> Option<&str> {
        match self {
            Self::Identity { .. } => None,
            Self::Wire { factory, .. } => factory.place(),
        }
    }

    pub(crate) fn lost(&self, lost: &EngineLost) {
        match self {
            Self::Identity { .. } => {}
            Self::Wire { factory, .. } => factory.lost(lost),
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        let scratch = Arc::new(
            Scratch::for_test(crate::app::EXARCH, "location-test").expect("a test scratch"),
        );
        Self::identity(
            &crate::ENGINE_DEFINITIONS,
            ral_core::io::terminal::TerminalState::default(),
            scratch,
        )
        .expect("a test identity location")
    }
}
