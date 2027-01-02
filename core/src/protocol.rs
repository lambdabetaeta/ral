//! The engine protocol's algebra: the frames between a front-end and the ral
//! engine.
//!
//! Attach/Ping/Pong open and keep alive one connection; Detach/Ended certify
//! teardown, while EOF initiates it. Dispatch carries one whole run, Event flows
//! engine to front-end, and Strike flows front-end to engine. The carriers
//! that interpret the algebra are [`crate::carrier`]'s.
use crate::authority::policy::GrantStack;
use crate::data::datum::Datum;
use crate::data::{Bytes, FOValue};
use crate::environ::EnvVars;
use crate::error::{Error, under_context};
use crate::fact::{
    ErrorFact, ExitCode as _, FrameKind, HookName, OWN_FAILURE, Probe, ProbeFailure, ProtocolData,
    ProtocolFailure, Reason, Surfaced,
};
use crate::io::{Captured, RunIo, RunStdin};
use crate::path::EnginePath;
use crate::process::{CancelCause, TerminalAccess};

pub mod channel;
pub(crate) mod frame;
pub mod probe;

#[cfg(test)]
mod tests;

/// The engine's contract with the host: frames and command confinement.
/// Said by every frame, before its body; a mismatch refuses even development media.
///
/// Packaging compares the recorded version in `vm-image/build-tools` (`check-media`).
pub const PROTOCOL_VERSION: u32 = 115;

// ── Session policies & identity ──────────────────────────────────────────

/// Whether per-command bytes are teed into audit observations.  `Off` lets fd
/// 1 and fd 2 stream live, unbuffered; `Bytes` installs the tee that
/// `shell::exec::capture` wraps each command in.
///
/// Ordered by how much it keeps.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Datum)]
pub enum CapturePolicy {
    #[default]
    Off,
    Bytes,
}

/// Whether a `spawn` must name its work: a host's legibility policy, refused
/// at the spawn step before any birth.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Datum)]
pub enum TitlePolicy {
    Optional,
    Required,
}

/// A shell's image and a spawn's grant as one JSON document. The host relays
/// it unread.
#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub struct Marshalled(pub(crate) Bytes);

/// The narrowings alone, above a session's launch ceiling, to be laid on whatever
/// ceiling the session then has; opaque until opened on the enforcing engine.
///
/// An empty stack encodes as the default.
#[derive(Clone, Debug, PartialEq, Datum)]
pub struct RecordedGrants(pub(crate) FOValue);

impl Default for RecordedGrants {
    fn default() -> Self {
        Self::seal(GrantStack::default())
    }
}

impl RecordedGrants {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    #[must_use]
    pub fn seal(stack: GrantStack) -> Self {
        Self(stack.encode())
    }

    /// The narrowings, opened on the engine that enforces them.
    ///
    /// # Errors
    /// [`ProtocolFailure::Decode`] under [`ProtocolData::RecordedGrants`] when
    /// the recorded grants are malformed or name another host's paths.
    pub fn open(&self) -> Result<GrantStack, Error> {
        let mut stack = GrantStack::decode(&self.0).map_err(|cause| {
            Error::new(ProtocolFailure::Decode {
                kind: ProtocolData::RecordedGrants,
                operation: "attach".into(),
                cause,
            })
        })?;
        stack.rehold();
        Ok(stack)
    }
}

// ── Dispatch identity ─────────────────────────────────────────────────

/// Correlation token for one outstanding dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Datum)]
pub struct DispatchId(pub u64);

/// Correlation token for one outstanding enquiry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Datum)]
pub struct EnquiryId(pub u64);

// ── Frame algebra ─────────────────────────────────────────────────────

/// One frame that crosses the engine protocol in either direction.
#[derive(Debug, Clone, PartialEq, Datum)]
pub enum Frame {
    /// The first frame must name an engine definition.
    Attach(Attach),
    /// Front-end → engine: close the session after teardown; answered by `Ended`.
    Detach,
    /// One whole run.  Boxed so no other variant is sized to `Run`.
    Dispatch { id: DispatchId, run: Box<Run> },
    /// A read at a run boundary. Replies use [`Event::Reading`] with the same
    /// `DispatchId`; a mid-run probe is refused as busy.
    Probe { id: DispatchId, probe: Probe },
    /// Engine → front-end, inside a dispatch's claim-to-Report window. May
    /// arrive while that Dispatch is outstanding.
    Event { id: DispatchId, event: Event },
    /// Engine → front-end lifecycle verdicts and what session workers say,
    /// outside any dispatch's window.
    Session(SessionEvent),
    /// Front-end → engine, deliverable while a Dispatch is outstanding: strike
    /// only this dispatch with its cause, even one not yet arrived; a stale id
    /// strikes nothing.
    Strike {
        dispatch: DispatchId,
        cause: CancelCause,
    },
    /// Front-end → engine: the answer to an `Event::Enquiry` or a `SessionEvent::Enquiry`,
    /// keyed by its session-wide id.
    Answer {
        id: EnquiryId,
        answer: Result<FOValue, Fault>,
    },
    /// The first post-attach heartbeat arms the engine's read deadline.
    /// Every received frame renews it.
    Ping(u64),
    /// Engine → front-end: echoes the heartbeat sequence.
    Pong(u64),
}

impl Frame {
    /// Portable identity for a frame out of place.
    pub(crate) fn kind(&self) -> FrameKind {
        match self {
            Self::Attach(_) => FrameKind::Attach,
            Self::Detach => FrameKind::Detach,
            Self::Dispatch { .. } => FrameKind::Dispatch,
            Self::Probe { .. } => FrameKind::Probe,
            Self::Event { .. } => FrameKind::Event,
            Self::Session(..) => FrameKind::Session,
            Self::Strike { .. } => FrameKind::Strike,
            Self::Answer { .. } => FrameKind::Answer,
            Self::Ping(_) => FrameKind::Ping,
            Self::Pong(_) => FrameKind::Pong,
        }
    }
}

/// What every engine is born from, under either carrier: `Frame::Attach`'s
/// payload, and `IdentityTransport::boot`'s argument.
#[derive(Debug, Clone, PartialEq, Datum)]
pub struct Attach {
    pub engine: EngineSpec,
    pub origin: Origin,
}

/// What names the engine itself, root or child: the binary half of its origin.
/// Its `HOME` is its process's own, which no front end names.
#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub struct EngineSpec {
    /// Tag of an `EngineDefinition` compiled into the engine binary,
    /// e.g. `"repl"` or `"exarch-agent"`.
    pub definition: String,
    pub terminal: crate::io::terminal::TerminalState,
}

/// Start a fresh session or derive a child from its marshalled parent.
#[derive(Debug, Clone, PartialEq, Datum)]
pub enum Origin {
    Fresh(FreshSession),
    Child(Marshalled),
}

/// What a fresh session starts from.
#[derive(Debug, Clone, PartialEq, Datum)]
pub struct FreshSession {
    /// The session's logical cwd, on the machine the engine runs on.
    pub cwd: EnginePath,
    /// Launch ceiling layers, resolved on the engine's host, installed oldest
    /// first after host boot.
    pub ceiling: GrantStack,
    /// Narrowings from a prior engine of this session, pushed on the launch
    /// ceiling once that is installed.
    pub recorded: RecordedGrants,
    /// Per-session variables the host seeds into the engine's environment.
    pub env: EnvVars,
    /// Settings decoded by the engine definition's boot function.
    pub host_config: FOValue,
    /// Whether this session owns the console (inherited stdin, hooks, and any
    /// startup foreground terminal lease).
    pub console: bool,
}

impl EngineSpec {
    /// A spec on the default terminal.
    pub fn new(definition: impl Into<String>) -> Self {
        Self {
            definition: definition.into(),
            terminal: crate::io::terminal::TerminalState::default(),
        }
    }
}

impl FreshSession {
    /// A console-owning session at `cwd` with default settings.
    pub fn new(cwd: EnginePath) -> Self {
        Self {
            cwd,
            ceiling: GrantStack::default(),
            recorded: RecordedGrants::default(),
            env: EnvVars::new(),
            host_config: FOValue::Unit,
            console: true,
        }
    }
}

impl Attach {
    /// Attach a fresh session with default settings.
    pub fn new(definition: impl Into<String>, cwd: EnginePath) -> Self {
        Self {
            engine: EngineSpec::new(definition),
            origin: Origin::Fresh(FreshSession::new(cwd)),
        }
    }

    pub fn fresh(engine: EngineSpec, session: FreshSession) -> Self {
        Self {
            engine,
            origin: Origin::Fresh(session),
        }
    }
}

/// One whole run: the program to evaluate and the conditions it runs under.
#[derive(Debug, Clone, PartialEq, Datum)]
pub struct Run {
    pub program: Program,
    /// Where the program's text came from: the script file batch runs, or a
    /// virtual `<stdin>` for the REPL, `<tool>` for exarch.
    pub origin: crate::source::SourceOrigin,
    /// `Some(d)` arms a deadline cancel on the run's foreground scope `d`
    /// after it starts; `None` leaves the run uncapped.
    pub wall: Option<std::time::Duration>,
    /// What a `guard` cleanup gets, from the strike, before the stop ends
    /// it: the host's policy, as `wall` is.
    pub cleanup_grace: std::time::Duration,
    /// Enforced at `spawn`: `Some(cap)` refuses a spawn while `cap` workers
    /// are live (`running` or `stopping`). Settled entries lingering under
    /// retention never block admission.
    pub worker_cap: Option<usize>,
    /// Whether a `spawn` must name its work, checked at the spawn step.
    pub worker_title: TitlePolicy,
    pub io: RunIo,
    /// `Some(n)` also keeps a captured stream longer than `n` bytes as a file
    /// in the session's scratch, for a host that shows no more of it.
    pub keep_over: Option<u64>,
    pub terminal: TerminalAccess,
    pub stdin: RunStdin,
    /// `Some` delimits this dispatch's own trail, at the given capture
    /// policy, and carries it home on the report; `None` neither opens a
    /// scope nor collects one. exarch's tool calls ask with
    /// [`CapturePolicy::Off`]; the REPL never asks.
    pub trail: Option<CapturePolicy>,
    /// The session's last run, whose program is a gather's body: nothing comes
    /// after it to await a worker. Batch sets this on its script.
    pub last: bool,
    /// Run beside the session, without its names, any authority or a worker.
    /// The session takes nothing back but the report.
    pub aside: bool,
}

impl Run {
    /// `program`, its streams captured, the terminal denied and stdin empty:
    /// exarch's tool runs, and most tests.
    pub fn captured(program: impl Into<Program>, origin: crate::source::SourceOrigin) -> Self {
        Self {
            io: RunIo::Capture,
            terminal: TerminalAccess::Denied,
            stdin: RunStdin::Empty,
            ..Self::foreground(program, origin)
        }
    }

    /// `program`, on the inherited streams and the leased terminal: the REPL
    /// and batch.
    pub fn foreground(program: impl Into<Program>, origin: crate::source::SourceOrigin) -> Self {
        Self {
            program: program.into(),
            origin,
            wall: None,
            cleanup_grace: crate::process::DEFAULT_CLEANUP_GRACE,
            worker_cap: None,
            worker_title: TitlePolicy::Optional,
            io: RunIo::Inherit,
            keep_over: None,
            terminal: TerminalAccess::Leased,
            stdin: RunStdin::Inherit,
            trail: None,
            last: false,
            aside: false,
        }
    }
}

/// Source text to run or check against the live session, or a registered
/// hook applied to first-order arguments.
#[derive(Debug, Clone, PartialEq, Datum)]
pub enum Program {
    Source(String),
    /// Compile as a source run, but do not evaluate or renew binding leases.
    Check(String),
    Hook {
        name: HookName,
        args: Vec<FOValue>,
    },
}

impl From<&str> for Program {
    fn from(source: &str) -> Self {
        Self::Source(source.to_owned())
    }
}

impl From<String> for Program {
    fn from(source: String) -> Self {
        Self::Source(source)
    }
}

/// Engine → front-end event frame, emitted between a dispatch's claim and
/// that dispatch's Report. Anything produced outside that window is a
/// [`SessionEvent`], carried by `Frame::Session` instead.
#[derive(Debug, Clone, PartialEq, Datum)]
pub enum Event {
    /// A live surface value from the foreground run, ordered before this
    /// dispatch's Report.
    Surface(Surfaced),
    /// A host enquiry, ordered before this dispatch's report and answered
    /// by `Frame::Answer` with the same `EnquiryId`.
    Enquiry { id: EnquiryId, request: FOValue },
    /// The answer to a [`Frame::Probe`]: the reading, or its typed refusal.
    /// Its own event, not a run that ended: a probe has no ending, status
    /// or trail to forge.
    Reading(Result<FOValue, ProbeFailure>),
    /// The dispatch's sole terminal frame.
    Report(Report),
}

/// Engine → front-end traffic with no dispatch to ride: the attach verdict,
/// teardown acknowledgment, and what a worker says.
#[derive(Debug, Clone, PartialEq, Datum)]
pub enum SessionEvent {
    /// The engine accepted `Attach` and can take dispatches.
    Attached,
    /// The engine refuses to attach, in its own words, and exits.
    Refused(Fault),
    /// The engine and every session worker have torn down.
    Ended,
    /// One thing a session worker surfaces, sent as it happens. Its `done` follows
    /// its published ending; a gather's child that outlived the grace may still follow.
    Surface(Surfaced),
    /// A worker's question, answered by `Frame::Answer`. `run` is the dispatch
    /// that it lies in; a loose worker lies in none.
    Enquiry {
        id: EnquiryId,
        run: Option<DispatchId>,
        request: FOValue,
    },
    /// The worker that asked waits no more.
    Withdrawn(EnquiryId),
}

/// A refusal's portable reason and ordered report facts. An enquiring
/// operation adds its own engine-side provenance.
#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub struct Fault {
    pub reason: Reason,
    pub context: Option<String>,
    pub hints: Vec<String>,
}

impl From<Error> for Fault {
    fn from(error: Error) -> Self {
        Self {
            context: error.context().map(str::to_owned),
            hints: error.hints().iter().map(ToString::to_string).collect(),
            reason: error.reason,
        }
    }
}

impl Fault {
    #[must_use]
    pub fn into_error(self) -> Error {
        let error = Error::new(self.reason).with_hints(self.hints);
        match self.context {
            Some(context) => error.with_context(context),
            None => error,
        }
    }

    /// The message line for presentation, never failure identity.
    #[must_use]
    pub fn message(&self) -> String {
        under_context(self.context.as_deref(), &self.reason.to_string()).into_owned()
    }
}

// ── The terminal frame ────────────────────────────────────────────────

/// The run's terminal frame: the protocol projection of the engine's
/// [`RunReport`](crate::shell::run::RunReport), produced by
/// [`RunReport::into_report`](crate::shell::run::RunReport::into_report).
#[derive(Debug, Clone, PartialEq, Datum)]
pub enum Report {
    /// Parse/type/host refusal: the run never reached evaluation, so no
    /// command ran and nothing was bound. `rendered` is the whole report —
    /// prefix, code, caret, hint — so the host prints it and exits on
    /// [`OWN_FAILURE`].
    Static {
        rendered: String,
        trail: Vec<FOValue>,
    },
    /// The source checked successfully, without evaluation.
    Checked { trail: Vec<FOValue> },
    /// The run ran to a settled result.
    Ran(RunResult),
    /// The engine could not report the run: a panic in the
    /// report plumbing, or a report the frame fuse would not pass. What the run
    /// did is unknown (it may have run in part or whole), so a host must read it
    /// as neither a refusal nor an ending. `rendered` is the whole one-liner;
    /// the host prints it and exits on [`OWN_FAILURE`].
    Faulted { rendered: String },
}

/// A run that ran to a settled result.
#[derive(Debug, Clone, PartialEq, Datum)]
pub struct RunResult {
    pub ending: Ending,
    /// The ending's whole diagnostic, or the note on a value that crossed with a
    /// placeholder; empty for other values, exits and reader-gone stops.
    pub rendered: String,
    /// Whether the program was one command: compact drawing and exit-tip wording.
    pub single_command: bool,
    /// `None` under [`RunIo::Inherit`].
    pub captured: Option<Box<Captured>>,
    /// The dispatch's own trail, projected; empty unless [`Run::trail`]
    /// asked. Unbounded by declaration — the frame fuse is the
    /// shared backstop, exactly as it is for `captured`.
    pub trail: Vec<FOValue>,
}

/// How a run ended, projected into the protocol.
pub type Ending = crate::fact::Ending<FOValue, ErrorFact, CancelCause>;

impl Report {
    /// The process status a host exits on.
    pub fn code(&self) -> u8 {
        match self {
            Self::Static { .. } | Self::Faulted { .. } => OWN_FAILURE.get(),
            Self::Checked { .. } => 0,
            Self::Ran(ran) => ran.ending.code(),
        }
    }

    /// The text a host prints for the run, empty where there is nothing to say.
    pub fn into_rendered(self) -> String {
        match self {
            Self::Static { rendered, .. }
            | Self::Faulted { rendered }
            | Self::Ran(RunResult { rendered, .. }) => rendered,
            Self::Checked { .. } => String::new(),
        }
    }
}
