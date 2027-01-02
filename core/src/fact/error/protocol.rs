//! Portable protocol failure facts.

use super::decode::{DecodeFailure, JsonInputFailure};
use super::io::IoCause;
use super::shared::Count;
use crate::data::datum::Datum;
use crate::path::Base;
use crate::text::{plural, precise_seconds};
use std::time::Duration;
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, strum::Display)]
#[strum(serialize_all = "kebab-case")]
pub enum FramePart {
    Header,
    Body,
}

/// A frame body exceeding the length fuse.
#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
#[error("frame has {}, exceeding limit {limit}", plural(.actual.to_u64(), "byte"))]
pub struct FrameTooLarge {
    pub actual: Count,
    pub limit: Count,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum FrameFailure {
    #[error("{0}")]
    TooLarge(FrameTooLarge),
    #[error("the frame is of protocol version {0}")]
    Version(u32),
    #[error("partial frame {part}: got {}, expected {expected}", plural(.got.to_u64(), "byte"))]
    Partial {
        part: FramePart,
        got: Count,
        expected: Count,
    },
    #[error("invalid frame JSON: {0}")]
    Json(JsonInputFailure),
    #[error("could not read frame: {0}")]
    Io(IoCause),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, strum::Display)]
#[strum(serialize_all = "kebab-case")]
pub enum ProtocolOperation {
    Attach,
    Dispatch,
    Enquiry,
    Answer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, Error)]
pub enum ProtocolData {
    #[error("request")]
    Request,
    #[error("answer")]
    Answer,
    #[datum("recipe-config")]
    #[error("host config")]
    HostConfig,
    #[error("recorded grants")]
    RecordedGrants,
    #[error("parent")]
    Parent,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum ProtocolFailure {
    #[error("protocol version mismatch: frontend {front}, engine {engine}")]
    VersionMismatch { front: u32, engine: u32 },
    #[error("unknown engine definition {0:?}")]
    UnknownDefinition(String),
    #[error("{operation}: {}", misread(*.kind, .cause))]
    Decode {
        kind: ProtocolData,
        operation: String,
        cause: DecodeFailure,
    },
    #[error("cannot encode {operation}: {cause}")]
    Unencodable {
        operation: ProtocolOperation,
        cause: FrameTooLarge,
    },
    #[error("connection lost during enquiry")]
    ConnectionLostDuringEnquiry,
    #[error("the host panicked while answering")]
    HostPanicked,
    #[error("busy: dispatch")]
    Busy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, strum::Display)]
#[strum(serialize_all = "kebab-case")]
pub enum ProtocolPeer {
    Frontend,
    Engine,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, Error)]
pub enum ProtocolPhase {
    #[error("while awaiting attachment")]
    AwaitAttach,
    #[error("after attachment")]
    Attached,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, strum::Display)]
#[strum(serialize_all = "kebab-case")]
pub enum FrameKind {
    Attach,
    Detach,
    Dispatch,
    Probe,
    Event,
    Session,
    Strike,
    Answer,
    Ping,
    Pong,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, Error)]
pub enum ConnectionOperation {
    #[error("adopt the connection")]
    Adopt,
    #[error("write to the connection")]
    Write,
    #[error("set the connection's write deadline")]
    SetWriteDeadline,
}

/// A session-state query carried by `Frame::Probe` and named in probe faults.
///
/// A path is the engine's own spelling, read against its cwd with no sigil
/// expansion.
#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum Probe {
    #[error("binding count")]
    BindingCount,
    #[error("leased binding count")]
    LeasedBindingCount,
    #[error("largest binding bytes")]
    LargestBindingBytes,
    /// The memory of the engine's process and of the programs beneath it.
    #[error("footprint")]
    Footprint,
    /// One variable of the engine's environment overlay.
    #[error("environment-variable {0:?}")]
    EnvVar(String),
    #[error("cwd")]
    Cwd,
    /// The directory a `~` or `xdg:` stands for.
    #[error("directory of {0:?}")]
    BaseDir(Base),
    #[error("builtin names")]
    BuiltinNames,
    /// The recursive byte size of a path.
    #[error("path bytes: {0:?}")]
    PathBytes(String),
    #[error("workers")]
    Workers,
    #[error("session ended")]
    SessionEnded,
    #[error("completion names")]
    CompletionNames,
    /// The entries of a directory.
    #[error("path entries: {0:?}")]
    PathEntries(String),
    /// The written form of each layer in the session's grant stack.
    #[error("grants")]
    Grants,
    /// The guest session's adopted commands still running: none outside a
    /// guest engine.
    #[datum("remnants")]
    #[error("retained cgroups")]
    RetainedCgroups,
    /// The restrictions pushed above the session's launch ceiling.
    #[error("recorded grants")]
    RecordedGrants,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum ProbeFailure {
    #[error("the engine is busy")]
    Busy,
    #[error("the probe worker panicked")]
    WorkerPanicked,
    #[error("cannot encode the probe or its answer: {0}")]
    Unencodable(FrameTooLarge),
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum ConnectionClosed {
    #[error("end of stream from the {0}")]
    Eof(ProtocolPeer),
    #[error("the reader thread ended")]
    ReaderThreadEnded,
    #[error("the transport was dropped")]
    TransportDropped,
    #[error("could not {operation}: {cause}")]
    Io {
        operation: ConnectionOperation,
        cause: IoCause,
    },
    #[error("{0}")]
    Frame(FrameFailure),
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum ConnectionFault {
    #[error("the {receiver} received an unexpected {actual} frame {phase}")]
    UnexpectedFrame {
        receiver: ProtocolPeer,
        phase: ProtocolPhase,
        actual: FrameKind,
    },
    #[error("received a probe reading while awaiting a dispatch report")]
    ReadingForDispatch,
    #[error("malformed answer to the {probe} probe: {cause}")]
    ProbeAnswer { probe: Probe, cause: DecodeFailure },
    #[error("the {probe} probe was rejected: {cause}")]
    ProbeRejected { probe: Probe, cause: ProbeFailure },
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum ConnectionFailure {
    #[error("connection closed: {0}")]
    Closed(ConnectionClosed),
    #[error("no response from the engine for {}", precise_seconds(*.0))]
    Silent(Duration),
    #[error("{0}")]
    Faulted(ConnectionFault),
}

fn misread(kind: ProtocolData, cause: &DecodeFailure) -> String {
    match kind {
        ProtocolData::Answer => format!("the host answered out of shape; {cause}"),
        ProtocolData::Parent => format!(
            "cannot read the image of the parent shell that ral itself wrote for this child: {cause}. A refusal here means the two engines differ in version, or ral has a bug; it is not caused by your program"
        ),
        ProtocolData::Request | ProtocolData::HostConfig | ProtocolData::RecordedGrants => {
            format!("malformed {kind}: {cause}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::decode::DecodeCause;
    use super::*;

    #[test]
    fn a_malformed_parent_is_presented_as_no_fault_of_the_program() {
        let cause = DecodeFailure::new(DecodeCause::UnknownBuiltin("x".into()));
        let failure = ProtocolFailure::Decode {
            kind: ProtocolData::Parent,
            operation: "child".into(),
            cause: cause.index(0u64.into()).field("rows"),
        };
        assert_eq!(
            failure.to_string(),
            "child: cannot read the image of the parent shell that ral itself wrote for this child: field \"rows\": element 0: the receiving runtime has no builtin `x`; a builtin crosses by name. A refusal here means the two engines differ in version, or ral has a bug; it is not caused by your program"
        );
    }
}
