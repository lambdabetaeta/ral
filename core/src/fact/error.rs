//! Runtime failures ([`ErrorFact`]) and their program-visible projections ([`ErrorRecord`]).

mod decode;
mod denial;
mod evaluation;
mod host;
mod invalid;
mod invariant;
mod io;
mod launch;
mod protocol;
mod shared;
mod state;

use crate::data::datum::Datum;
use crate::ty::Typed;
pub use decode::{DecodeCause, DecodeFailure, JsonInputFailure, JsonShape};
pub use denial::Denial;
pub use host::{HostCause, HostFailure};
pub use invalid::{
    AdmissionCause, AdmissionFailure, CodecFailure, GrantFailure, InvalidCause, InvalidFailure,
    PathFailure, Utf8Subject,
};
pub use invariant::InvariantFailure;
pub use io::{
    IoCause, IoContext, IoKind, IoLeaf, IoOperation, IoSubject, OsFailure, OwnAct, OwnJsonCause,
    PathIoLeaf,
};
pub use protocol::{
    ConnectionClosed, ConnectionFailure, ConnectionFault, ConnectionOperation, Probe, ProbeFailure,
    ProtocolData, ProtocolFailure, ProtocolPeer,
};
pub use shared::{
    Count, CountRule, Expected, Found, JsonSyntaxFailure, Located, Number, NumberFault, Projection,
    RegexCause, RegexFailure, Utf8Failure, ValueShape,
};
pub use state::{AmbientSetting, HookName, HookRegistrationFailure, HookSignature, StateFailure};

/// Failure types named inside `ral-core` only; kept apart from `error`'s
/// `pub` exports so `fact.rs` can re-export both globs without overlap.
pub(crate) mod internal {
    pub(crate) use super::decode::{
        Base64Failure, DecodeIntegerTarget, JsonNumberFault, JsonNumberTarget, LexicalPathFailure,
        NodeSort, OsStringPlatform, RowDefect, RowKind, VarSort,
    };
    pub(crate) use super::denial::{SingleOrNested, Withholding};
    pub(crate) use super::evaluation::{
        ArithmeticFailure, DivOrMod, EvalFailure, IntegerOverflow, KeyOrField,
    };
    #[cfg(test)]
    pub(crate) use super::host::TestCause;
    pub(crate) use super::invalid::{
        CodecJsonNumberFailure, CsvPosition, CsvReadFailure, GitPointerFailure, GlobFailure,
        HomeClassification, JsonPointerCause, JsonValueFailure, JsonValueNumberCause,
        LiteralOrRegex, MissingGrantBase, RuntimeSigilFailure, Vocabulary, WorldRelation,
    };
    #[allow(
        unused_imports,
        reason = "path I/O facts are cross-platform on the wire, while some constructors are OS-gated"
    )]
    pub(crate) use super::io::{
        IoFailure, KernelReply, OwnLeaf, PathIoContext, StandardStream, WindowsInformationClass,
        WindowsPathOperation,
    };
    #[allow(
        unused_imports,
        reason = "launch facts are cross-platform on the wire, while their constructors are OS-gated"
    )]
    pub(crate) use super::launch::{
        AccessCheckOperation, AnchorReadinessFailure, BudgetCountFailure, BudgetFailure,
        BudgetProbeOperation, BudgetSetFailure, BwrapProbeFailure, CarveStep, CgroupLimitFile,
        DaclFailure, DaclOperation, DaclWin32Cause, DescriptorSweepFailure, DetachedPidCause,
        DomainFailure, DomainStep, FilterFailure, GrantLimit, GroupHandshakeFailure, HandoffField,
        JailFailure, KernelFeatureFailure, LaunchFailure, LaunchImageSubject, LauncherFailure,
        LauncherRole, MembershipStep, NativeStatus, ParcelCause, ParcelFailure, ParcelRole,
        ParcelStep, PinFailure, PrepareCause, PrepareFailure, PrepareInvalid, PrepareStep,
        ProjectionFailure, ProjectionOpenFailure, RedirectedTargetKind, RulesetFailure,
        SeatbeltFailure, SessionLimit, SidFailure, UnavailableFailure, UnsupportedConfinement,
        WarrantFailure,
    };
    pub(crate) use super::protocol::{
        FrameFailure, FrameKind, FramePart, FrameTooLarge, ProtocolOperation, ProtocolPhase,
    };
    pub(crate) use super::shared::{
        EntryNameFailure, IntOrFloat, JsonCategory, PinnedBinary, TextPreview,
    };
    pub(crate) use super::state::DepthKind;
}

use super::FailureCode as _;
use crate::process::CancelCause;
use crate::source::CallSite;
use internal::{EvalFailure, IoFailure, LaunchFailure};
use std::num::NonZeroU8;
use thiserror::Error;

/// Why a failure happened.  Rust-side only: a program reads its projection,
/// [`ErrorRecord`]'s `message`, `status` and `asserted`.
#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum Reason {
    #[error("{0}")]
    Process(Box<Process>),
    #[error("{}", CancelCause::TimedOut.message())]
    TimedOut,
    #[error("{}", CancelCause::Cancelled.message())]
    Cancelled,
    /// The program answers for the status.
    #[error("{}", .0.message)]
    Raised(Box<Claim>),
    /// A record of a status that ral computed, raised again.
    #[error("{}", .0.message)]
    Relayed(Box<Claim>),
    #[error("{0}")]
    Denied(Box<Denial>),
    #[error("{0}")]
    Io(Box<IoFailure>),
    #[error("{0}")]
    Invalid(Box<InvalidFailure>),
    #[error("{0}")]
    Evaluation(Box<EvalFailure>),
    #[error("{0}")]
    State(Box<StateFailure>),
    #[error("{0}")]
    Launch(Box<LaunchFailure>),
    #[error("{0}")]
    Protocol(Box<ProtocolFailure>),
    #[error("{0}")]
    Host(Box<HostFailure>),
    #[error("{0}")]
    Invariant(Box<InvariantFailure>),
}

/// A program that did not succeed: its head as dispatched, and how.
#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
#[error("{program}{}", ended(.program, .failure))]
pub struct Process {
    pub program: String,
    pub failure: Failure,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub enum Failure {
    Exited(i32),
    Signaled(i32),
    NotFound,
    NotRunnable(NotRunnable),
}

#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub struct NotRunnable {
    pub found: String,
    pub why: Unrunnable,
}

/// Why a file that was found does not run; its words follow the file's name.
#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum Unrunnable {
    #[error(": permission denied")]
    PermissionDenied,
    #[error(" is a directory, not a command")]
    Directory,
    #[error(" is a file, not an executable")]
    NotExecutable,
    /// The `#!` interpreter the file names, when it names one.
    #[error(
        ": its interpreter {} was not found",
        .0.as_ref().map_or_else(|| "or loader".into(), |named| format!("{named} or its loader"))
    )]
    MissingInterpreter(Option<String>),
    #[error(": {0}")]
    Io(Box<IoCause>),
}

impl Failure {
    /// `found`, where the program was sought, cannot run for `why`.
    pub(crate) fn not_runnable(found: impl Into<String>, why: Unrunnable) -> Self {
        Self::NotRunnable(NotRunnable {
            found: found.into(),
            why,
        })
    }
}

/// A failure as a program states it, to `fail` or in a record it raises.
#[derive(Debug, Clone, PartialEq, Eq, Datum, Typed)]
pub struct Claim {
    pub message: String,
    pub status: NonZeroU8,
}

/// Where a boundary's use of a value stands, relative to the failure's site.
#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum WitnessSite {
    #[error("line {0}")]
    Line(Count),
    #[error("use at {:?}:{}:{}", .0.script, .0.line, .0.col)]
    At(CallSite),
}

/// A failure's words, then where the value was used if a witness says.
pub(crate) fn witnessed(words: impl std::fmt::Display, witness: Option<&WitnessSite>) -> String {
    match witness {
        Some(witness) => format!("{words}, {witness}"),
        None => words.to_string(),
    }
}

/// A failure as the runtime knows it: why, the frame it is reported at, its
/// location, and an optional boundary-use witness.  What the wire, logs and
/// exarch carry.
#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
#[error("{}", witnessed(.reason, .witness.as_ref()))]
pub struct ErrorFact {
    pub(crate) frame: String,
    pub(crate) reason: Reason,
    pub(crate) site: CallSite,
    pub(crate) witness: Option<WitnessSite>,
}

/// The record a program reads. All but `frame` and `site` is derived from the reason.
#[derive(Debug, Clone, PartialEq, Eq, Datum, Typed)]
pub struct ErrorRecord {
    pub frame: String,
    pub message: String,
    pub status: NonZeroU8,
    /// Whether a program chose `status`; any other is ral's own.
    pub asserted: bool,
    pub site: CallSite,
}

impl Reason {
    /// The reason a worker's own switch records for `cause`: a cancel or a
    /// timeout, the two a worker converts; any other stop is the host's.
    pub fn stopped(cause: CancelCause) -> Option<Self> {
        match cause {
            CancelCause::Cancelled => Some(Self::Cancelled),
            CancelCause::TimedOut => Some(Self::TimedOut),
            _ => None,
        }
    }

    /// `fail [status: status, message: message]`.
    pub fn raised(status: NonZeroU8, message: impl Into<String>) -> Self {
        Self::Raised(Box::new(Claim {
            message: message.into(),
            status,
        }))
    }

    pub fn process(program: impl Into<String>, failure: Failure) -> Self {
        Self::Process(Box::new(Process {
            program: program.into(),
            failure,
        }))
    }

    pub fn host<C: HostCause>(cause: &C) -> Self {
        Self::Host(Box::new(HostFailure::of(cause)))
    }

    pub fn failure(&self) -> Option<&Failure> {
        match self {
            Self::Process(process) => Some(&process.failure),
            _ => None,
        }
    }

    /// Whether this machine lacks what a grant needs to confine a program.
    pub fn cannot_confine(&self) -> bool {
        matches!(self, Self::Launch(cause) if matches!(**cause, LaunchFailure::Unavailable(_)))
    }

    /// Ordered advice determined only by this recorded reason.
    pub fn advice(&self) -> Vec<String> {
        match self {
            Self::Process(process) => process.advice(),
            Self::Denied(cause) => cause.advice(),
            Self::Invalid(cause) => cause.advice(),
            Self::Evaluation(cause) => cause.advice(),
            Self::State(cause) => cause.advice(),
            Self::Io(cause) => cause.advice(),
            Self::Launch(cause) => cause.advice(),
            Self::Host(cause) => cause.advice().to_vec(),
            Self::Invariant(cause) => cause.advice(),
            Self::TimedOut
            | Self::Cancelled
            | Self::Raised(_)
            | Self::Relayed(_)
            | Self::Protocol(_) => Vec::new(),
        }
    }
}

impl Process {
    fn advice(&self) -> Vec<String> {
        let hint = match self.failure {
            #[cfg(unix)]
            Failure::Signaled(libc::SIGKILL) => "the process was killed with SIGKILL; the kernel or another process may have terminated it".into(),
            #[cfg(unix)]
            Failure::Signaled(libc::SIGSEGV) => "the process crashed with a segmentation fault".into(),
            Failure::Signaled(n) => format!("the process terminated from {}", crate::process::Signal::new(n)),
            Failure::Exited(_) | Failure::NotFound | Failure::NotRunnable(_) => return Vec::new(),
        };
        vec![hint]
    }
}

/// What follows the program's name.
fn ended(program: &str, failure: &Failure) -> String {
    match failure {
        #[cfg(windows)]
        Failure::Exited(windows_sys::Win32::Foundation::STATUS_CONTROL_C_EXIT) => {
            ": ended by Ctrl-C".into()
        }
        Failure::Exited(n) => format!(": exited with status {n}"),
        Failure::Signaled(n) => {
            format!(": killed by signal {}", crate::process::Signal::new(*n))
        }
        Failure::NotFound => ": command not found".into(),
        Failure::NotRunnable(NotRunnable { found, why }) if found == program => why.to_string(),
        Failure::NotRunnable(NotRunnable { found, why }) => format!(": {found}{why}"),
    }
}

impl serde::Serialize for ErrorFact {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        crate::data::datum::as_datum::serialize(self, s)
    }
}

impl<'de> serde::Deserialize<'de> for ErrorFact {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        crate::data::datum::as_datum::deserialize(d)
    }
}

impl serde::Serialize for ErrorRecord {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        crate::data::datum::as_datum::serialize(self, s)
    }
}

impl<'de> serde::Deserialize<'de> for ErrorRecord {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        crate::data::datum::as_datum::deserialize(d)
    }
}

impl ErrorFact {
    pub fn new(reason: Reason, frame: String, site: CallSite) -> Self {
        Self {
            frame,
            reason,
            site,
            witness: None,
        }
    }

    pub(crate) fn with_witness(mut self, witness: Option<WitnessSite>) -> Self {
        self.witness = witness;
        self
    }

    pub fn frame(&self) -> &str {
        &self.frame
    }

    pub fn reason(&self) -> &Reason {
        &self.reason
    }

    pub fn site(&self) -> &CallSite {
        &self.site
    }

    pub fn witness(&self) -> Option<&WitnessSite> {
        self.witness.as_ref()
    }

    /// What a program reads of this failure.
    pub fn record(&self) -> ErrorRecord {
        ErrorRecord {
            frame: self.frame.clone(),
            message: self.to_string(),
            status: self.reason.failure_code(),
            asserted: self.reason.asserted().is_some(),
            site: self.site.clone(),
        }
    }
}

impl ErrorRecord {
    /// The record raised: its status is the program's own if it says so.
    pub fn claim(self) -> ErrorFact {
        let Self {
            frame,
            message,
            status,
            asserted,
            site,
        } = self;
        let claim = Box::new(Claim { message, status });
        let reason = if asserted {
            Reason::Raised(claim)
        } else {
            Reason::Relayed(claim)
        };
        ErrorFact::new(reason, frame, site)
    }
}

#[cfg(test)]
mod tests {
    use super::internal::{SingleOrNested, TestCause, Withholding};
    use super::*;
    use crate::data::datum::{Datum, tag};
    use crate::data::json;
    use crate::fact::FailureCode;
    use crate::source::CallSite;

    /// One `Reason` of every family, with extreme counts and non-ASCII text.
    fn families() -> Vec<Reason> {
        let denial = Withholding::MissingAllowance(SingleOrNested::Nested);
        let boxed = |cause| Reason::Invalid(Box::new(InvalidFailure::new("test".into(), cause)));
        vec![
            Reason::process("sh", Failure::Exited(3)),
            Reason::process("missing", Failure::NotFound),
            Reason::TimedOut,
            Reason::Cancelled,
            Reason::raised(NonZeroU8::MIN, "authored ß"),
            Reason::Relayed(Box::new(Claim {
                message: "passed on".into(),
                status: NonZeroU8::new(3).unwrap(),
            })),
            Reason::Denied(Box::new(Denial::exec_run("git".into(), false, denial))),
            Reason::Io(Box::new(IoFailure {
                operation: IoOperation::Read,
                subject: IoSubject::Path("\"f\"".into()),
                cause: IoCause::new(IoLeaf::Torn),
            })),
            boxed(InvalidCause::Empty),
            boxed(InvalidCause::Decode(DecodeCause::FiniteBits(
                u64::MAX.into(),
            ))),
            Reason::Evaluation(Box::new(EvalFailure::WithheldHandle("worker".into()))),
            Reason::State(Box::new(StateFailure::CaptureLimit(u64::MAX.into()))),
            Reason::Launch(Box::new(LaunchFailure::BatchImage("build.cmd".into()))),
            Reason::Protocol(Box::new(ProtocolFailure::VersionMismatch {
                front: 1,
                engine: 2,
            })),
            Reason::Invariant(Box::new(InvariantFailure::AppliedUnforcedValue(
                ValueShape::Int,
            ))),
            Reason::host(&TestCause {
                message: "host failure".into(),
                advice: vec!["do better".into()],
            }),
        ]
    }

    #[test]
    fn every_reason_family_crosses_whole_and_projects_into_a_record() {
        for reason in families() {
            let fact = ErrorFact::new(reason, "test".into(), crate::test_helper::site());
            let bytes = json::to_datum_vec(fact.clone());
            assert_eq!(json::from_datum_slice(&bytes).as_ref(), Ok(&fact));
            let record = fact.record();
            assert_eq!(record.message, fact.to_string());
            assert_eq!(record.status, fact.failure_code());
            assert_eq!(record.asserted, fact.reason.asserted().is_some());
            assert_eq!(record.clone().claim().record(), record);
            assert_eq!(ErrorRecord::decode(&record.clone().encode()), Ok(record));
        }
        let unknown = Reason::decode(&tag("teleported", None)).unwrap_err();
        assert!(matches!(*unknown.cause, DecodeCause::UnknownTag { .. }));
    }

    /// Asserted is what a program chose, whatever number ral gives the rest.
    #[test]
    fn only_a_chosen_status_is_asserted() {
        for reason in families() {
            let chosen = match &reason {
                Reason::Process(process) => process.failure == Failure::Exited(3),
                Reason::Raised(_) => true,
                _ => false,
            };
            let status = chosen.then(|| reason.failure_code());
            assert_eq!(reason.asserted(), status, "{reason:?}");
        }
        for (failure, asserted) in [
            (Failure::Exited(1), Some(1)),
            (Failure::Exited(255), Some(255)),
            (Failure::Exited(0), None),
            (Failure::Exited(256), None),
            (Failure::Exited(-1), None),
            (Failure::Signaled(9), None),
            (Failure::not_runnable("sh", Unrunnable::Directory), None),
        ] {
            let status = Reason::process("sh", failure)
                .asserted()
                .map(NonZeroU8::get);
            assert_eq!(status, asserted);
        }
    }

    #[test]
    fn a_witness_site_ends_the_message_and_is_no_part_of_a_claim() {
        let site = CallSite {
            script: "a.ral".into(),
            line: 1,
            col: 2,
        };
        let other = CallSite {
            script: "b.ral".into(),
            line: 7,
            col: 3,
        };
        for (witness, expected) in [
            (None, "boom"),
            (Some(WitnessSite::Line(4u64.into())), "boom, line 4"),
            (Some(WitnessSite::At(other)), "boom, use at \"b.ral\":7:3"),
        ] {
            let fact = ErrorFact::new(
                Reason::raised(NonZeroU8::MIN, "boom"),
                "ask".into(),
                site.clone(),
            )
            .with_witness(witness);
            assert_eq!(
                ErrorFact::decode(&fact.clone().encode()).as_ref(),
                Ok(&fact)
            );
            assert_eq!(fact.to_string(), expected);
            let record = fact.record();
            assert_eq!(record.message, expected);
            let claimed = record.clone().claim();
            assert_eq!(claimed.witness(), None);
            assert_eq!(claimed.record(), record);
        }
    }
}
