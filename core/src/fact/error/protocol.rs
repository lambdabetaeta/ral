//! Portable protocol failure facts.

use super::decode::{DecodeFailure, JsonInputFailure};
use super::io::IoCause;
use super::shared::Count;
use crate::{label, record, variant};
use std::time::Duration;
use strum::{IntoStaticStr, VariantArray};

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum FramePart {
    Length,
    Body,
}
label!(FramePart);

/// A frame body exceeding the length fuse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameTooLarge {
    pub actual: Count,
    pub limit: Count,
}
record!(FrameTooLarge {
    actual: "actual",
    limit: "limit"
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameFailure {
    TooLarge(FrameTooLarge),
    Partial {
        part: FramePart,
        got: Count,
        expected: Count,
    },
    Json(JsonInputFailure),
    Io(IoCause),
}
variant!(FrameFailure {
    TooLarge(FrameTooLarge): "too-large",
    Partial { part: "part", got: "got", expected: "expected" }: "partial",
    Json(JsonInputFailure): "json",
    Io(IoCause): "io",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum ProtocolOperation {
    Attach,
    Detach,
    Dispatch,
    Enquiry,
    Answer,
}
label!(ProtocolOperation);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum ProtocolData {
    Request,
    Answer,
    #[strum(serialize = "recipe-config")]
    HostConfig,
    RecordedGrants,
    Parent,
}
label!(ProtocolData);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolFailure {
    VersionMismatch {
        front: u32,
        engine: u32,
    },
    UnknownDefinition(String),
    Decode {
        kind: ProtocolData,
        operation: String,
        cause: DecodeFailure,
    },
    Unencodable {
        operation: ProtocolOperation,
        cause: FrameTooLarge,
    },
    ConnectionLostDuringEnquiry,
    Busy,
}
variant!(ProtocolFailure {
    VersionMismatch { front: "front", engine: "engine" }: "version-mismatch",
    UnknownDefinition(String): "unknown-definition",
    Decode { kind: "kind", operation: "operation", cause: "cause" }: "decode",
    Unencodable { operation: "operation", cause: "cause" }: "unencodable",
    ConnectionLostDuringEnquiry: "connection-lost-during-enquiry",
    Busy: "busy",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum ProtocolPeer {
    Frontend,
    Engine,
}
label!(ProtocolPeer);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum ProtocolPhase {
    AwaitAttach,
    Attached,
}
label!(ProtocolPhase);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum FrameKind {
    Attach,
    Detach,
    Dispatch,
    Probe,
    Event,
    Session,
    Control,
    Answer,
    Ping,
    Pong,
}
label!(FrameKind);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum ConnectionOperation {
    Adopt,
    Read,
    Write,
    SetWriteDeadline,
}
label!(ConnectionOperation);

/// One read of session state: the payload of `Frame::Probe`, and the probe a
/// probe fault names.
///
/// A path is the engine's own spelling, read against its cwd with no sigil
/// expansion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    BindingCount,
    LeasedBindingCount,
    LargestBindingBytes,
    /// One variable of the engine's environment overlay.
    EnvVar(String),
    Cwd,
    Home,
    BuiltinNames,
    /// The recursive byte size of a path.
    PathBytes(String),
    Workers,
    SessionEnded,
    CompletionNames,
    /// The entries of a directory.
    PathEntries(String),
    /// The written form of each layer in the session's grant stack.
    Grants,
    /// The guest session's adopted commands still running: none outside a
    /// guest engine.
    RetainedCgroups,
    /// The restrictions pushed above the session's launch ceiling.
    RecordedGrants,
}
variant!(Probe {
    BindingCount: "binding-count",
    LeasedBindingCount: "leased-binding-count",
    LargestBindingBytes: "largest-binding-bytes",
    EnvVar(String): "env-var",
    Cwd: "cwd",
    Home: "home",
    BuiltinNames: "builtin-names",
    PathBytes(String): "path-bytes",
    Workers: "workers",
    SessionEnded: "session-ended",
    CompletionNames: "completion-names",
    PathEntries(String): "path-entries",
    Grants: "grants",
    RetainedCgroups: "remnants",
    RecordedGrants: "recorded-grants",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeFailure {
    Busy,
    WorkerPanicked,
    Unencodable(FrameTooLarge),
}
variant!(ProbeFailure {
    Busy: "busy",
    WorkerPanicked: "worker-panicked",
    Unencodable(FrameTooLarge): "unencodable",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionClosed {
    Eof(ProtocolPeer),
    ReaderThreadEnded,
    TransportDropped,
    Io {
        operation: ConnectionOperation,
        cause: IoCause,
    },
    Frame(FrameFailure),
}
variant!(ConnectionClosed {
    Eof(ProtocolPeer): "eof",
    ReaderThreadEnded: "reader-thread-ended",
    TransportDropped: "transport-dropped",
    Io { operation: "operation", cause: "cause" }: "io",
    Frame(FrameFailure): "frame",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionFault {
    UnexpectedFrame {
        receiver: ProtocolPeer,
        phase: ProtocolPhase,
        actual: FrameKind,
    },
    ReadingForDispatch,
    ProbeAnswer {
        probe: Probe,
        cause: DecodeFailure,
    },
    ProbeRejected {
        probe: Probe,
        cause: ProbeFailure,
    },
    Unencodable {
        operation: ProtocolOperation,
        cause: FrameTooLarge,
    },
}
variant!(ConnectionFault {
    UnexpectedFrame {
        receiver: "receiver",
        phase: "phase",
        actual: "actual",
    }: "unexpected-frame",
    ReadingForDispatch: "reading-for-dispatch",
    ProbeAnswer { probe: "probe", cause: "cause" }: "probe-answer",
    ProbeRejected { probe: "probe", cause: "cause" }: "probe-rejected",
    Unencodable { operation: "operation", cause: "cause" }: "unencodable",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionFailure {
    Closed(ConnectionClosed),
    Silent(Duration),
    Faulted(ConnectionFault),
}
variant!(ConnectionFailure {
    Closed(ConnectionClosed): "closed",
    Silent(Duration): "silent",
    Faulted(ConnectionFault): "faulted",
});

impl FramePart {
    fn describe(self) -> &'static str {
        <&str>::from(self)
    }
}

impl FrameTooLarge {
    pub(crate) fn describe(&self) -> String {
        format!(
            "frame has {}, exceeding limit {}",
            crate::text::plural(self.actual.to_u64(), "byte"),
            self.limit,
        )
    }
}

impl FrameFailure {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::TooLarge(value) => value.describe(),
            Self::Partial {
                part,
                got,
                expected,
            } => format!(
                "partial frame {}: got {}, expected {expected}",
                part.describe(),
                crate::text::plural(got.to_u64(), "byte"),
            ),
            Self::Json(value) => format!("invalid frame JSON: {}", value.describe()),
            Self::Io(value) => format!("could not read frame: {}", value.describe()),
        }
    }
}

impl ProtocolOperation {
    fn describe(self) -> &'static str {
        <&str>::from(self)
    }
}

impl ProtocolData {
    fn describe(self) -> &'static str {
        match self {
            Self::Request => "request",
            Self::Answer => "answer",
            Self::HostConfig => "host config",
            Self::RecordedGrants => "recorded grants",
            Self::Parent => "parent",
        }
    }
}

impl ProtocolFailure {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::VersionMismatch { front, engine } => {
                format!("protocol version mismatch: frontend {front}, engine {engine}")
            }
            Self::UnknownDefinition(value) => format!("unknown engine definition {value:?}"),
            Self::Decode {
                kind,
                operation,
                cause,
            } => match kind {
                ProtocolData::Answer => {
                    format!(
                        "{operation}: the host answered out of shape; {}",
                        cause.describe()
                    )
                }
                ProtocolData::Parent => format!(
                    "{operation}: cannot read the image of the parent shell that ral itself wrote for this child: {}. A refusal here means the two engines differ in version, or ral has a bug; it is not caused by your program",
                    cause.describe()
                ),
                ProtocolData::Request | ProtocolData::HostConfig | ProtocolData::RecordedGrants => {
                    format!(
                        "{operation}: malformed {}: {}",
                        kind.describe(),
                        cause.describe()
                    )
                }
            },
            Self::Unencodable { operation, cause } => {
                format!(
                    "cannot encode {}: {}",
                    operation.describe(),
                    cause.describe()
                )
            }
            Self::ConnectionLostDuringEnquiry => "connection lost during enquiry".to_owned(),
            Self::Busy => "busy: dispatch".to_owned(),
        }
    }
}

impl ProtocolPeer {
    fn describe(self) -> &'static str {
        <&str>::from(self)
    }
}

impl FrameKind {
    pub(crate) fn describe(self) -> &'static str {
        <&str>::from(self)
    }
}

impl Probe {
    fn describe(&self) -> String {
        match self {
            Self::BindingCount => "binding count".to_owned(),
            Self::LeasedBindingCount => "leased binding count".to_owned(),
            Self::LargestBindingBytes => "largest binding bytes".to_owned(),
            Self::EnvVar(value) => format!("environment-variable {value:?}"),
            Self::Cwd => "cwd".to_owned(),
            Self::Home => "home".to_owned(),
            Self::BuiltinNames => "builtin names".to_owned(),
            Self::PathBytes(value) => format!("path bytes: {value:?}"),
            Self::Workers => "workers".to_owned(),
            Self::SessionEnded => "session ended".to_owned(),
            Self::CompletionNames => "completion names".to_owned(),
            Self::PathEntries(value) => format!("path entries: {value:?}"),
            Self::Grants => "grants".to_owned(),
            Self::RetainedCgroups => "retained cgroups".to_owned(),
            Self::RecordedGrants => "recorded grants".to_owned(),
        }
    }
}

impl ProbeFailure {
    fn describe(&self) -> String {
        match self {
            Self::Busy => "the engine is busy".into(),
            Self::WorkerPanicked => "the probe worker panicked".into(),
            Self::Unencodable(value) => {
                format!(
                    "cannot encode the probe or its answer: {}",
                    value.describe()
                )
            }
        }
    }
}

impl ConnectionClosed {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Eof(value) => format!("end of stream from the {}", value.describe()),
            Self::ReaderThreadEnded => "the reader thread ended".into(),
            Self::TransportDropped => "the transport was dropped".into(),
            Self::Io { operation, cause } => format!(
                "could not {}: {}",
                match operation {
                    ConnectionOperation::Adopt => "adopt the connection",
                    ConnectionOperation::Read => "read from the connection",
                    ConnectionOperation::Write => "write to the connection",
                    ConnectionOperation::SetWriteDeadline => "set the connection's write deadline",
                },
                cause.describe()
            ),
            Self::Frame(value) => value.describe(),
        }
    }
}

impl ConnectionFault {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::UnexpectedFrame {
                receiver,
                phase,
                actual,
            } => format!(
                "the {} received an unexpected {} frame {}",
                receiver.describe(),
                actual.describe(),
                match phase {
                    ProtocolPhase::AwaitAttach => "while awaiting attachment",
                    ProtocolPhase::Attached => "after attachment",
                }
            ),
            Self::ReadingForDispatch => {
                "received a probe reading while awaiting a dispatch report".into()
            }
            Self::ProbeAnswer { probe, cause } => format!(
                "malformed answer to the {} probe: {}",
                probe.describe(),
                cause.describe()
            ),
            Self::ProbeRejected { probe, cause } => format!(
                "the {} probe was rejected: {}",
                probe.describe(),
                cause.describe()
            ),
            Self::Unencodable { operation, cause } => {
                format!(
                    "cannot encode {}: {}",
                    operation.describe(),
                    cause.describe()
                )
            }
        }
    }
}

impl ConnectionFailure {
    pub fn describe(&self) -> String {
        match self {
            Self::Closed(value) => format!("connection closed: {}", value.describe()),
            Self::Silent(value) => format!(
                "no response from the engine for {}",
                crate::text::precise_seconds(*value)
            ),
            Self::Faulted(value) => value.describe(),
        }
    }
}

#[cfg(test)]
mod payload_presentation_tests {
    use super::super::decode::DecodeCause;
    use super::super::shared::Projection;
    use super::*;
    use crate::data::datum::Datum;
    use crate::error::Error;
    use crate::fact::Reason;
    use std::fmt::Write as _;

    fn check(value: &ProtocolFailure, description: &str, advice: &[&str]) {
        let back = ProtocolFailure::decode(&value.clone().encode()).unwrap();
        assert_eq!(&back, value);
        for value in [value, &back] {
            assert_eq!(value.describe(), description);
            let reason = Reason::Protocol(Box::new(value.clone()));
            assert_eq!(reason.advice(), advice);
            let error = Error::new(reason);
            assert_eq!(error.hints(), []);
            let mut expected = description.to_owned();
            for hint in advice {
                let _ = write!(expected, "\nhint: {hint}");
            }
            assert_eq!(error.plain(), expected);
        }
    }

    fn decode(
        kind: ProtocolData,
        operation: &str,
        path: &[Projection],
        cause: &DecodeCause,
    ) -> ProtocolFailure {
        ProtocolFailure::Decode {
            kind,
            operation: operation.into(),
            cause: DecodeFailure {
                path: path.to_vec(),
                cause: Box::new(cause.clone()),
            },
        }
    }

    #[test]
    fn parent_projects_as_a_bare_label() {
        let parent = crate::data::datum::tag("parent", None);
        assert_eq!(ProtocolData::Parent.encode(), parent);
        assert_eq!(ProtocolData::decode(&parent), Ok(ProtocolData::Parent));
    }

    #[test]
    fn parent_decode_is_presented_as_malformed_parent_at_its_path() {
        let value = decode(
            ProtocolData::Parent,
            "child",
            &[
                Projection::Field("rows".into()),
                Projection::Index(Count::from_u64(0)),
            ],
            &DecodeCause::UnknownBuiltin("x".into()),
        );
        check(
            &value,
            "child: cannot read the image of the parent shell that ral itself wrote for this child: field \"rows\": element 0: the receiving runtime has no builtin `x`; a builtin crosses by name. A refusal here means the two engines differ in version, or ral has a bug; it is not caused by your program",
            &[],
        );
    }
}
