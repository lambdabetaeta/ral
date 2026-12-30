//! What a run tells its host while it goes on.

use crate::data::FOValue;
use crate::data::datum::Datum;
use crate::fact::{Done, Observation, WorkerId, WorkerRow};
use strum::IntoStaticStr;

/// What reaches a host while a run goes on: facts of the engine's, typed, or a
/// value that a script handed over.
#[derive(Debug, Clone, PartialEq, Datum)]
pub enum Surfaced {
    Observed(Box<Observation>),
    Notice(Notice),
    Done(DoneEvent),
    Watch(WatchEvent),
    /// A worker surfaced more than is kept.
    Overflow,
    /// The host's own builtins', in the host's own terms.
    Host(FOValue),
    Script(FOValue),
}

/// Why policy removed a worker's entry.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Datum, IntoStaticStr)]
#[strum(serialize_all = "kebab-case")]
pub enum ReapCause {
    /// A settled entry whose unclaimed result outlived the retention bound.
    Retention,
}

/// The event a worker appends at completion.
#[derive(Clone, Debug, PartialEq, Eq, Datum)]
pub struct DoneEvent {
    pub id: WorkerId,
    pub title: String,
    pub elapsed_ms: u64,
    pub outcome: Done,
}

impl DoneEvent {
    /// Whether a host may announce this `done`: its worker still has an
    /// unclaimed row.  A consumed worker has no row, so absence reads as
    /// claimed.
    pub fn unclaimed_in(&self, rows: &[WorkerRow]) -> bool {
        rows.iter()
            .any(|row| row.id == self.id.0 && row.state.unclaimed())
    }
}

/// One line of a watched stream, as it crosses the surface channel.
#[derive(Clone, Debug, PartialEq, Eq, Datum)]
pub struct WatchEvent {
    pub label: String,
    pub line: String,
}

/// Retention notices are emitted only for entries removed by reaping.
#[derive(Clone, Debug, PartialEq, Eq, Datum)]
pub struct ReapNotice {
    pub id: WorkerId,
    pub title: String,
    pub cause: ReapCause,
}

/// The transcript facts of one pruned name.
#[derive(Clone, Debug, PartialEq, Eq, Datum)]
pub struct Pruned {
    pub name: String,
    /// Epochs elapsed since last use at prune time (`>= lease.idle_calls`).
    pub idle_calls: u64,
    /// The pruned value's `Value::type_name`.
    pub kind: String,
}

/// A notice: `` `reap [id, title, cause] `` or
/// `` `prune [[name, idle-calls, kind], ...] ``, one prune per boundary.
#[derive(Clone, Debug, PartialEq, Eq, Datum)]
pub enum Notice {
    Reap(ReapNotice),
    Prune(Vec<Pruned>),
}
