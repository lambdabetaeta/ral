//! Where an agent's ral engines are made and reaped.

use crate::agent::engine::{Engine, failure};
use crate::agent::{Dialled, EngineLost, Factory};
use crate::app::Scratch;
use crate::failure::{EngineCause, EngineFailure, EngineStep, ExarchFailure};
use crate::shell_eval::builtins;
use crate::site::{Silent, site};
use ral_core::carrier::{IdentityTransport, Severed, WireTransport};
use ral_core::engine::EngineInstaller;
use ral_core::error::Error;
use ral_core::fact::{ConnectionClosed, ConnectionOperation, ProtocolFailure, Reason};
use ral_core::path::EnginePath;
use ral_core::protocol::channel::Liveness;
use ral_core::protocol::{Attach, EngineSpec, Origin, WireError};
use std::sync::Arc;

pub(crate) enum Location {
    Identity {
        runtime: Arc<ral_core::Runtime>,
        installer: &'static EngineInstaller,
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
    /// None was made: its recipe was refused, or none could be dialled.
    Unmade(Error),
    /// Its wire was lost at `step`, or it refused its attach.
    Severed { step: EngineStep, lost: Severed },
}

impl Unbooted {
    /// What a session that never started hears: a refusal unless the wire was lost.
    pub(crate) fn severance(self) -> Severed {
        match self {
            Self::Unmade(error) => Severed::Refused(WireError::of(&error)),
            Self::Severed { lost, .. } => lost,
        }
    }
}

impl From<Unbooted> for Error {
    fn from(unbooted: Unbooted) -> Self {
        match unbooted {
            Unbooted::Unmade(error) => error,
            Unbooted::Severed { step, lost } => failure(step, &lost),
        }
    }
}

/// Adopt and attach a dialled engine.
pub(crate) fn attach(
    Dialled { stream, reaper }: Dialled,
    request: Attach,
) -> Result<Engine, Unbooted> {
    let step = match request.origin {
        Origin::Recipe(_) => EngineStep::Starting,
        Origin::Child(_) => EngineStep::Attach,
    };
    let severed = |lost| Unbooted::Severed { step, lost };
    let transport = WireTransport::adopt(stream, Liveness::default()).map_err(|e| {
        severed(Severed::Closed(ConnectionClosed::Io {
            operation: ConnectionOperation::Adopt,
            cause: ral_core::io::failure(&e),
        }))
    })?;
    transport.attach(request);
    transport.await_attached().map_err(severed)?;
    Ok(Engine::Wire {
        transport: Box::new(transport),
        reaper,
    })
}

impl Location {
    pub(crate) fn identity(
        installers: &'static [EngineInstaller],
        terminal: ral_core::io::terminal::TerminalState,
        scratch: Arc<Scratch>,
    ) -> Result<Self, Error> {
        let installer = installers
            .iter()
            .find(|i| i.tag == builtins::INSTALLER_TAG)
            .ok_or_else(|| {
                Error::new(Reason::Protocol(Box::new(
                    ProtocolFailure::UnknownInstaller(builtins::INSTALLER_TAG.into()),
                )))
            })?;
        let home = site!(Silent::EngineHome, ral_core::host::home()).unwrap_or_default();
        let spec = EngineSpec {
            terminal,
            ..EngineSpec::new(builtins::INSTALLER_TAG, EnginePath::Host(home.into()))
        };
        let runtime = Arc::new((installer.runtime)(&spec)?);
        Ok(Self::Identity {
            runtime,
            installer,
            _scratch: scratch,
        })
    }

    /// Make `origin`'s engine here.
    pub(crate) fn make(&self, origin: Origin) -> Result<Engine, Unbooted> {
        match self {
            Self::Identity {
                runtime, installer, ..
            } => IdentityTransport::make(Arc::clone(runtime), installer, &origin)
                .map(|transport| Engine::Identity(Arc::new(transport)))
                .map_err(Unbooted::Unmade),
            Self::Wire { spec, factory } => {
                let step = match origin {
                    Origin::Recipe(_) => EngineStep::Starting,
                    Origin::Child(_) => EngineStep::Factory,
                };
                let dialled = factory.engine().map_err(|cause| {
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
                )
            }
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
            &crate::INSTALLERS,
            ral_core::io::terminal::TerminalState::default(),
            scratch,
        )
        .expect("a test identity location")
    }
}
