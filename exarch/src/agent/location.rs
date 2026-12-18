//! Where an agent's ral engines are made and reaped.

use crate::agent::engine::{UninstalledEngine, failure};
use crate::agent::{Dialled, EngineLost, Factory};
use crate::app::Scratch;
use crate::failure::{EngineCause, EngineFailure, EngineStep, ExarchFailure, LocationError};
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

/// Why no engine came up, and the end of a half-made one where it could not
/// be certified.
#[derive(Debug)]
pub(crate) struct BootFailure {
    pub(crate) cause: Unbooted,
    pub(crate) uncertified: Option<Box<LocationError>>,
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

impl From<Error> for BootFailure {
    fn from(cause: Error) -> Self {
        Self {
            cause: Unbooted::Unmade(cause),
            uncertified: None,
        }
    }
}

/// Adopt and attach a dialled engine, reaping it if either fails.
pub(crate) fn attach(
    Dialled { stream, reaper }: Dialled,
    request: Attach,
) -> Result<UninstalledEngine, BootFailure> {
    let step = match request.origin {
        Origin::Recipe(_) => EngineStep::Starting,
        Origin::Child(_) => EngineStep::Attach,
    };
    let transport = match WireTransport::adopt(stream, Liveness::default()) {
        Ok(transport) => transport,
        Err(e) => {
            let lost = Severed::Closed(ConnectionClosed::Io {
                operation: ConnectionOperation::Adopt,
                cause: ral_core::io::failure(&e),
            });
            return Err(BootFailure {
                cause: Unbooted::Severed { step, lost },
                uncertified: reaper.reap().err().map(Box::new),
            });
        }
    };
    UninstalledEngine::wire(transport, reaper, request).map_err(|(lost, engine)| BootFailure {
        cause: Unbooted::Severed { step, lost },
        uncertified: engine.retire().err().map(Box::new),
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
    pub(crate) fn make(&self, origin: Origin) -> Result<UninstalledEngine, BootFailure> {
        match self {
            Self::Identity {
                runtime, installer, ..
            } => Ok(IdentityTransport::make(Arc::clone(runtime), installer, &origin)?.into()),
            Self::Wire { spec, factory } => {
                let step = match origin {
                    Origin::Recipe(_) => EngineStep::Starting,
                    Origin::Child(_) => EngineStep::Factory,
                };
                let dialled = factory.engine().map_err(|cause| {
                    Error::new(Reason::host(&ExarchFailure::Engine(
                        EngineFailure::Helper {
                            step,
                            cause: EngineCause::Location(cause),
                        },
                    )))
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
