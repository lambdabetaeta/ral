//! Engine boot, attach, and factory failure facts.

use ral_core::fact::{ConnectionFailure, DurationFact, IoCause};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EngineFailure {
    Helper {
        step: EngineStep,
        cause: EngineCause,
    },
    RootMissingScratch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EngineStep {
    Factory,
    Adopt,
    Attach,
    Starting,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EngineCause {
    Factory(EngineFactoryFailure),
    Io(IoCause),
    Connection(ConnectionFailure),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineFactoryFailure {
    MachineThreadStopped,
    MissingSocketDevice,
    NonVirtioSocketDevice,
    CompletionWithoutResult,
    DialTimedOut {
        port: u32,
        within: DurationFact,
    },
    DialWaitDisconnected(u32),
    DialUnanswered(u32),
    Platform {
        backend: FactoryBackend,
        domain: String,
        code: i64,
        detail: String,
    },
    Io(IoCause),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FactoryBackend {
    OpenVmm,
    Virtualization,
}

impl EngineFailure {
    pub(super) fn describe(&self) -> String {
        match self {
            Self::Helper { step, cause } => {
                let headline = match step {
                    EngineStep::Factory => "could not make a helper engine",
                    EngineStep::Adopt => "could not adopt the helper engine's wire",
                    EngineStep::Attach => "could not attach the helper engine",
                    EngineStep::Starting => "could not start the agent's engine",
                };
                format!("{headline}: {}", cause.describe())
            }
            Self::RootMissingScratch => {
                "the root attach names no $EXARCH_SCRATCH; the host owns the scratch and names it in every root attach".into()
            }
        }
    }
}

impl EngineCause {
    fn describe(&self) -> String {
        match self {
            Self::Factory(value) => value.describe(),
            Self::Io(value) => value.describe(),
            Self::Connection(value) => value.describe(),
        }
    }
}

impl EngineFactoryFailure {
    fn describe(&self) -> String {
        match self {
            Self::MachineThreadStopped => {
                "the machine thread stopped before the guest connection could be obtained".into()
            }
            Self::MissingSocketDevice => "the machine has no virtio socket device".into(),
            Self::NonVirtioSocketDevice => "the machine's socket device is not virtio".into(),
            Self::CompletionWithoutResult => {
                "the guest connection completed with neither a connection nor an error".into()
            }
            Self::DialTimedOut { port, within } => format!(
                "no guest connection result arrived for port {port} within {}.{:09} seconds",
                within.seconds, within.nanos
            ),
            Self::DialWaitDisconnected(port) => format!(
                "the guest connection result channel disconnected while waiting for port {port}"
            ),
            Self::DialUnanswered(port) => {
                format!("no listener in the guest accepted a connection on port {port}")
            }
            Self::Platform {
                backend,
                domain,
                code,
                detail,
            } => format!(
                "{} refused the guest connection: {domain} error {code}: {detail}",
                backend.describe()
            ),
            Self::Io(value) => value.describe(),
        }
    }
}

impl FactoryBackend {
    fn describe(self) -> &'static str {
        match self {
            Self::OpenVmm => "OpenVMM",
            Self::Virtualization => "Virtualization.framework",
        }
    }
}
