//! Runtime types for the ral evaluator.

mod env;
pub use env::{Binding, Env};

mod value;
pub use value::{ListRef, MapRef, Value, View};
#[cfg(test)]
pub(crate) use value::{block_over, captured};

pub(crate) mod signature;
pub(crate) use signature::{PreludeMap, Signature, lookup, visible};

mod close;
mod compare;

mod handler;
pub use handler::{FrameHandle, HandlerEntry};
pub(crate) use handler::{FrameKind, HandlerArity, HandlerFrame, HandlerLookup};

// A boundary's checked type, and what a boundary admits against it.
mod admit;
pub use admit::Mismatch;
pub(crate) use admit::pointer_token;

pub use crate::typecheck::builtins::Convention;

// Shared byte strings.
pub use crate::data::Bytes;

mod error;
pub use crate::error::{Error, FrameName, Place, Provenance, Unwound};
pub use error::{exit_case, outcome_value};

mod exit_hints;
pub use exit_hints::ExitHints;

mod flow;
pub use flow::{Break, End, Escape, Settled, Stop};
pub(crate) use flow::{UNREPORTED, panic_text};

mod walk;
pub use walk::AdmittedWalk;

mod coerce;
pub(crate) use coerce::decode_utf8_strict;

pub mod audit;
pub(crate) use audit::DisplacedSite;
pub use audit::{Audit, TrailScope, epoch_us, report_envelope, report_value};

pub use crate::fact::{
    BufferChange, Candidate, Check, Chpwd, CommandAt, CommandOrigin, Completion, Decision, Done,
    ErrorFact, EventPayload, Guard, HookEvent, HookName, HookPayload, InputMode, KeyPress, Keymap,
    Line, Mark, Next, Observation, Observed, Paint, PostExec, PreExec, Reason, Resource, Style,
    WorkerId, WriteOutcome,
};
pub use crate::protocol::{CapturePolicy, TitlePolicy};

pub use crate::source::CallSite;

mod mooring;
pub(crate) use mooring::ThreadMooring;
pub use mooring::{
    DeferredSink, EnquiryHandler, EventSink, Mooring, SurfaceSink, no_enquiry_handler,
};

mod state;
pub use crate::fact::{HookRegistrationFailure, HookSignature};
pub(crate) use state::DynamicEnv;
pub use state::hooks::{DefaultPolicy, Hook};
pub use state::{DEFAULT_STACK_LIMIT, LocalState, Runtime, SessionState, Shell};
pub(crate) use state::{Image, Terms};

pub use crate::shell::concurrency::{
    DoneEvent, Owner, ReapCause, ReapNotice, WatchEvent, WorkerEntry,
};

pub use state::bindings::{BindingLease, Pruned};
pub use state::notice::Notice;
