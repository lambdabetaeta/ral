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

pub use ending::{Done, Ending, ExitCase, ExitCode, FailureCode, PANIC_CODE, tag};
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
use crate::record;
use std::time::SystemTime;

/// Process-wide identifier for a registered worker.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WorkerId(pub u64);

impl Datum for WorkerId {
    fn encode(self) -> crate::data::FOValue {
        self.0.encode()
    }

    fn decode(v: &crate::data::FOValue) -> Result<Self, DecodeFailure> {
        u64::decode(v).map(Self)
    }
}

/// Seconds since the epoch, or zero before it.
pub(crate) fn unix_secs(t: SystemTime) -> i64 {
    t.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// A worker's captured streams.
pub type Io = Streams<Bytes>;

record!(typed Io {
    stdout: "stdout",
    stderr: "stderr",
});

/// What a detach hands back in place of a handle: the survivor's pid and the
/// description it was born under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receipt {
    pub pid: u32,
    pub desc: String,
}

record!(typed Receipt {
    pid: "pid",
    desc: "desc",
});
