//! Engine boot, attach, and location failure facts.

use std::fmt;
use std::num::NonZeroUsize;
use std::time::Duration;

use ral_core::fact::{ConnectionFailure, IoCause};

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
    Attach,
    Starting,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EngineCause {
    Location(LocationError),
    Connection(ConnectionFailure),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReapRefusal {
    Unknown(u64),
    TimedOut,
    Remnants(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocationError {
    Dial(EngineFactoryFailure),
    Prologue(IoCause),
    InitIo(IoCause),
    InitProtocol(String),
    NotReaped(ReapRefusal),
    WorkersSurvived(NonZeroUsize),
    Wait(IoCause),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineFactoryFailure {
    MachineThreadStopped,
    MissingSocketDevice,
    NonVirtioSocketDevice,
    CompletionWithoutResult,
    DialTimedOut {
        port: u32,
        within: Duration,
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
            Self::Location(value) => value.describe(),
            Self::Connection(value) => value.describe(),
        }
    }
}

impl ReapRefusal {
    pub fn describe(&self) -> String {
        match self {
            Self::Unknown(serial) => {
                format!("guest init has never minted engine serial {serial}")
            }
            Self::TimedOut => "guest init could not certify that the engine and its session \
                 stopped: they outlasted its patience, or the machine began to stop first"
                .into(),
            Self::Remnants(why) => {
                format!("guest init could not certify that the engine left no remnants: {why}")
            }
        }
    }
}

impl fmt::Display for ReapRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.describe())
    }
}

impl std::error::Error for ReapRefusal {}

impl LocationError {
    pub fn describe(&self) -> String {
        match self {
            Self::Dial(value) => value.describe(),
            Self::Prologue(cause) => format!(
                "could not read the guest engine's serial prologue: {}",
                cause.describe()
            ),
            Self::InitIo(cause) => format!("guest init connection failed: {}", cause.describe()),
            Self::InitProtocol(detail) => format!("guest init wire protocol error: {detail}"),
            Self::NotReaped(refusal) => refusal.describe(),
            Self::WorkersSurvived(count) => format!(
                "{} remained after session shutdown",
                ral_core::text::plural(count.get(), "worker thread")
            ),
            Self::Wait(cause) => {
                format!("could not reap the engine process: {}", cause.describe())
            }
        }
    }
}

impl fmt::Display for LocationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.describe())
    }
}

impl std::error::Error for LocationError {}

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
                "no guest connection result arrived for port {port} within {}",
                ral_core::text::precise_seconds(*within)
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
