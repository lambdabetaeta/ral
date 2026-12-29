//! Engine boot, attach, and location failure facts.

use std::num::NonZeroUsize;
use std::time::Duration;

use ral_core::fact::{ConnectionFailure, IoCause};
use ral_core::text::precise_seconds;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(crate) enum EngineFailure {
    #[error("{step}: {cause}")]
    Helper {
        step: EngineStep,
        cause: EngineCause,
    },
    #[error(
        "the root attach names no $EXARCH_SCRATCH; the host owns the scratch and names it in every root attach"
    )]
    RootMissingScratch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub(crate) enum EngineStep {
    #[error("could not make a helper engine")]
    Factory,
    #[error("could not attach the helper engine")]
    Attach,
    #[error("could not start the agent's engine")]
    Starting,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(crate) enum EngineCause {
    #[error("{0}")]
    Location(LocationError),
    #[error("{0}")]
    Connection(ConnectionFailure),
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ReapRefusal {
    #[error("guest init has never minted engine serial {0}")]
    Unknown(u64),
    #[error(
        "guest init could not certify that the engine and its session stopped: they outlasted \
         its patience, or the machine began to stop first"
    )]
    TimedOut,
    #[error("guest init could not certify that the engine left no remnants: {0}")]
    Remnants(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LocationError {
    #[error("{0}")]
    Dial(EngineFactoryFailure),
    #[error("could not read the guest engine's serial prologue: {0}")]
    Prologue(IoCause),
    #[error("guest init connection failed: {0}")]
    InitIo(IoCause),
    #[error("guest init protocol error: {0}")]
    InitProtocol(String),
    #[error("{0}")]
    NotReaped(ReapRefusal),
    #[error(
        "{} remained after session shutdown",
        ral_core::text::plural(.0.get(), "worker thread")
    )]
    WorkersSurvived(NonZeroUsize),
    #[error("could not reap the engine process: {0}")]
    Wait(IoCause),
    /// What went wrong at, or on the way to, the place `name`.
    #[error("the place '{name}' {cause}")]
    Place { name: String, cause: PlaceFailure },
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PlaceFailure {
    /// The place's program could not be started here.
    #[error("could not be reached: the program that its `run` names did not start: {0}")]
    Unstarted(IoCause),
    /// The link ended before the far exarch spoke.
    #[error("{}", ended(said))]
    Ended { said: String },
    #[error("did not answer within {}", precise_seconds(*.0))]
    Silent(Duration),
    #[error("lost its connection: {0}")]
    Io(IoCause),
    #[error(
        "has another exarch: its engine protocol is {there} and this one's is {here}. \
         Install the same version of exarch at both ends"
    )]
    Version { here: u32, there: u32 },
    /// Something other than an exarch spoke first.
    #[error(
        "answered, but not as exarch: \"{0}\". Its `run` must start exarch, and a login shell \
         on the way must print nothing"
    )]
    Garbled(String),
    /// A later engine of a run is not where the first is.
    #[error(
        "leads to another machine, or another home there, than the run's first engine has, \
         and a run's engines share one. Its `run` must always reach the same one"
    )]
    Elsewhere,
    /// Whether an engine is gone cannot be told: another machine answers.
    #[error(
        "is another machine now, such as a new container under the old name, so nobody can \
         say whether the engine on the first one has ended"
    )]
    OtherMachine,
    /// The engine's keeper did not end in time.
    #[error("could not end the engine in time: some process there does not die")]
    Alive,
    /// The keeper is gone and did not say that it had swept, or was never here.
    #[error(
        "does not know whether the engine left a process behind: its keeper ended before it \
         could tell, or the engine ran elsewhere"
    )]
    Unsaid,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EngineFactoryFailure {
    #[error("the machine thread stopped before the guest connection could be obtained")]
    MachineThreadStopped,
    #[error("the machine has no virtio socket device")]
    MissingSocketDevice,
    #[error("the machine's socket device is not virtio")]
    NonVirtioSocketDevice,
    #[error("the guest connection completed with neither a connection nor an error")]
    CompletionWithoutResult,
    #[error(
        "no guest connection result arrived for port {port} within {}",
        precise_seconds(*.within)
    )]
    DialTimedOut { port: u32, within: Duration },
    #[error("the guest connection result channel disconnected while waiting for port {0}")]
    DialWaitDisconnected(u32),
    #[error("no listener in the guest accepted a connection on port {0}")]
    DialUnanswered(u32),
    #[error("{backend} refused the guest connection: {domain} error {code}: {detail}")]
    Platform {
        backend: FactoryBackend,
        domain: String,
        code: i64,
        detail: String,
    },
    #[error("{0}")]
    Io(IoCause),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum FactoryBackend {
    #[error("OpenVMM")]
    OpenVmm,
    #[error("Virtualization.framework")]
    Virtualization,
}

fn ended(said: &str) -> String {
    if said.is_empty() {
        "could not be reached: its `run` ended without a word".into()
    } else {
        format!("could not be reached; its `run` said: {said}")
    }
}
