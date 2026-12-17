//! Worker listing records: a worker's owner, lifecycle state, and table row.

use crate::data::datum::Datum as _;
use crate::data::{FOValue, Finite};
use crate::fact::{Done, WorkerId};
use crate::ty::{Ty, Typed, closed_record};
use crate::{memoized_ty, record, variant};

/// Who settles a worker: the session, the worker it was born inside, or the
/// `gather` it was born inside.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    Session,
    Worker(WorkerId),
    Gather,
}

variant!(typed Owner {
    Session: "session",
    Worker(WorkerId): "worker",
    Gather: "gather",
});

/// Where a listed worker is in its lifecycle: a consumed worker has left the
/// registry, so no row names one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerState {
    Running,
    Stopping,
    Ready(Done),
}

impl WorkerState {
    /// Whether the result is still to be claimed.
    pub fn unclaimed(&self) -> bool {
        !matches!(self, Self::Stopping)
    }
}

variant!(typed WorkerState {
    Running: "running",
    Stopping: "stopping",
    Ready(Done): "ready",
});

/// One row of the worker table: data, never a handle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerRow {
    pub id: u64,
    pub title: String,
    pub owner: Owner,
    pub state: WorkerState,
    /// Unix seconds.
    pub started: i64,
    /// Seconds, so far or in total.
    pub elapsed: Finite,
    /// Unix seconds.
    pub settled: Option<i64>,
    /// Ral calls until a settled row's retention expires; `None` while it
    /// runs, or with no retention armed.  A host figure: the probe's only.
    pub retention_left: Option<u64>,
}

record!(WorkerRow {
    id: "id",
    title: "title",
    owner: "owner",
    state: "state",
    started: "started",
    elapsed: "elapsed",
    settled: "settled",
    retention_left: "retention-left",
});

/// The ral record [`WorkerRow::ral_record`] builds, not the probe's encoding.
impl Typed for WorkerRow {
    fn ty() -> Ty {
        memoized_ty!(closed_record(&[
            ("id", u64::ty()),
            ("title", String::ty()),
            ("owner", Owner::ty()),
            ("state", WorkerState::ty()),
            ("started", i64::ty()),
            ("elapsed", Finite::ty()),
            ("settled", Option::<i64>::ty()),
        ]))
    }
}

impl WorkerRow {
    /// The row as ral reads it: every field but the host's `retention_left`.
    pub fn ral_record(&self) -> FOValue {
        let FOValue::Map { mut entries } = self.clone().encode() else {
            unreachable!("a record encodes as a map");
        };
        entries.retain(|(k, _)| k != "retention-left");
        FOValue::Map { entries }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ral_record_drops_retention_left() {
        let row = WorkerRow {
            id: 1,
            title: "job".into(),
            owner: Owner::Session,
            state: WorkerState::Ready(Done::Ok(())),
            started: 100,
            elapsed: Finite::new(0.5).expect("finite elapsed"),
            settled: Some(101),
            retention_left: Some(2),
        };
        let FOValue::Map { entries } = row.ral_record() else {
            panic!("worker row encodes as a map");
        };
        assert_eq!(entries.len(), 7);
        assert!(entries.iter().all(|(k, _)| k != "retention-left"));
    }
}
