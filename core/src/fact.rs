//! The records ral reads back: a failure, an observation, what a worker
//! wrote, what a detach hands over.
//!
//! Each owns its encoding and its ral type, and knows no `Value` or `Shell`: the
//! checker reads its types off these declarations, and the code that mints
//! them lives above (`shell::runtime::error`, `shell::runtime::audit`, the builtins).

mod ending;
mod error;
mod fs;
mod hook;
mod observation;
mod worker;

pub use ending::{Done, Ending, ExitCode, FailureCode, OWN_FAILURE, PANIC_CODE, tag};
pub(crate) use error::internal::*;
pub use error::*;
pub(crate) use fs::{DirEntry, FileInfo};
pub(crate) use hook::hook_events;
pub use hook::{
    BufferChange, Candidate, Chpwd, CommandAt, Completion, EventPayload, Guard, HookEvent,
    HookPayload, InputMode, KeyPress, Keymap, Line, Mark, Next, Paint, PostExec, PreExec, Style,
};
pub use observation::{
    Act, AuditIo, Check, Command, CommandOrigin, Decision, Grep, Observation, Observed, Read,
    Resource, Worker, Write, WriteOutcome,
};
pub use worker::{Owner, WorkerRow, WorkerState};

use crate::data::Bytes;
use crate::data::datum::Datum;
use crate::io::Streams;
use crate::ty::Typed;
use std::time::SystemTime;

/// Process-wide identifier for a registered worker.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Datum)]
pub struct WorkerId(pub u64);

/// Seconds since the epoch, or zero before it.
pub(crate) fn unix_secs(t: SystemTime) -> i64 {
    t.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// A worker's captured streams.
pub type Io = Streams<Bytes>;

/// What a detach hands back in place of a handle: the survivor's pid and the
/// description it was born under.
#[derive(Debug, Clone, PartialEq, Eq, Datum, Typed)]
pub struct Receipt {
    pub pid: u32,
    pub desc: String,
}
