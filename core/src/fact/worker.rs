//! Worker listing records: a worker's owner, lifecycle state, and table row.

use crate::data::datum::{Datum, UnsignedInt, record_map, tag};
use crate::data::{FOValue, Finite};
use crate::fact::{Done, WorkerId};
use crate::memoized_ty;
use crate::ty::{Ty, Typed, closed_record, closed_variant};

/// Who settles a worker: the session, the worker it was born inside, or the
/// `gather` it was born inside.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Datum)]
pub enum Owner {
    Session,
    Worker(WorkerId),
    Gather,
}

/// Lifecycle states retained in the worker registry.
#[derive(Debug, Clone, PartialEq, Eq, Datum, Typed)]
pub enum WorkerState {
    Running,
    Stopping,
    Ready(Done),
}

impl WorkerState {
    /// Whether the command has yet to finish.
    pub fn live(&self) -> bool {
        matches!(self, Self::Running | Self::Stopping)
    }

    /// Whether the result is still to be claimed.
    pub fn unclaimed(&self) -> bool {
        !matches!(self, Self::Stopping)
    }
}

/// One row of the worker table: data, never a handle.
#[derive(Debug, Clone, PartialEq, Eq, Datum)]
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
    /// Probe-only: RAL calls until expiry, if settled with retention armed.
    pub retention_left: Option<u64>,
}

impl WorkerRow {
    /// The type of [`Self::ral_record`], not the probe's encoding.
    pub(crate) fn ral_ty() -> Ty {
        memoized_ty!(closed_record(&[
            ("id", UnsignedInt::<u64>::ty()),
            ("title", String::ty()),
            (
                "owner",
                closed_variant(&[
                    ("session", Ty::unit()),
                    ("worker", UnsignedInt::<u64>::ty()),
                    ("gather", Ty::unit()),
                ]),
            ),
            ("state", WorkerState::ty()),
            ("started", i64::ty()),
            ("elapsed", Finite::ty()),
            ("settled", Option::<i64>::ty()),
        ]))
    }

    /// The written `workers` row, with `Int` IDs and no retention field.
    pub fn ral_record(self) -> FOValue {
        let owner = match self.owner {
            Owner::Session => tag("session", None),
            Owner::Worker(id) => tag("worker", Some(UnsignedInt(id.0).encode())),
            Owner::Gather => tag("gather", None),
        };
        record_map(vec![
            ("id".into(), UnsignedInt(self.id).encode()),
            ("title".into(), self.title.encode()),
            ("owner".into(), owner),
            ("state".into(), self.state.encode()),
            ("started".into(), self.started.encode()),
            ("elapsed".into(), self.elapsed.encode()),
            ("settled".into(), self.settled.encode()),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ral_record_uses_int_ids_and_omits_retention() {
        let row = WorkerRow {
            id: u64::MAX,
            title: "job".into(),
            owner: Owner::Worker(WorkerId(2)),
            state: WorkerState::Ready(Done::Ok(())),
            started: 100,
            elapsed: Finite::new(0.5).expect("finite elapsed"),
            settled: Some(101),
            retention_left: Some(2),
        };
        let record = row.ral_record();
        assert_eq!(record.field("id"), Some(&i64::MAX.encode()));
        assert_eq!(
            record.field("owner"),
            Some(&tag("worker", Some(2_i64.encode())))
        );
        assert!(record.field("retention-left").is_none());
    }
}
