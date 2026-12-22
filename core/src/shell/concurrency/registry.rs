//! Worker threads and pipeline stages share the session registry. Sub-agent
//! forks start with an empty registry. Reads prune claimed, ended workers;
//! uncapped admission compacts them at an amortized threshold. Retention can
//! also remove unclaimed, settled workers and records a [`ReapNotice`].

use super::compacting::Compacting;
use super::handle::{HandleInner, Sample};
use crate::data::FOValue;
use crate::data::datum::{Datum, tag, untag};
pub use crate::fact::Owner;
use crate::fact::{Done, StateFailure, WorkerId, WorkerRow};
use crate::process::{DEFAULT_CLEANUP_GRACE, TEARDOWN_GRACE, wait_ended};
use crate::sync::LockExt as _;
use crate::{label, record};
use std::collections::HashSet;
use std::ops::Deref;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use strum::{IntoStaticStr, VariantArray};

/// The default drain grace: the default cleanup grace plus the teardown
/// grace, so a shielded cleanup's child is not orphaned by the session's end.
/// A host granting more accepts that a wipe may cut it.
const WORKER_DRAIN_GRACE: Duration = DEFAULT_CLEANUP_GRACE.saturating_add(TEARDOWN_GRACE);

impl WorkerId {
    pub(crate) fn mint() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// Why policy removed a worker's entry.
#[derive(Copy, Clone, Debug, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum ReapCause {
    /// A settled entry whose unclaimed result outlived the retention bound.
    Retention,
}

label!(ReapCause);

/// The event a worker appends at completion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DoneEvent {
    pub id: WorkerId,
    pub title: String,
    pub elapsed_ms: u64,
    pub outcome: Done,
}

record!(DoneEvent {
    id: "id",
    title: "title",
    elapsed_ms: "elapsed-ms",
    outcome: "outcome",
});

impl DoneEvent {
    /// The tag a completion carries on the surface channel.
    pub const SURFACE_TAG: &str = "done";

    pub fn to_surface(self) -> FOValue {
        tag(Self::SURFACE_TAG, Some(self.encode()))
    }

    /// Whether a host may announce this `done`: its worker still has an
    /// unclaimed row.  A consumed worker has no row, so absence reads as
    /// claimed.
    pub fn unclaimed_in(&self, rows: &[WorkerRow]) -> bool {
        rows.iter()
            .any(|row| row.id == self.id.0 && row.state.unclaimed())
    }

    /// Inverse of [`Self::to_surface`]; `None` for any other surface event.
    pub fn from_surface(v: &FOValue) -> Option<Self> {
        match untag(v)? {
            (Self::SURFACE_TAG, Some(body)) => Self::decode(body).ok(),
            _ => None,
        }
    }
}

/// One line of a watched stream, as it crosses the surface channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchEvent {
    pub label: String,
    pub line: String,
}

record!(WatchEvent {
    label: "label",
    line: "line",
});

impl WatchEvent {
    /// The tag a watched line carries on the surface channel.
    pub const SURFACE_TAG: &str = "watch";

    pub fn to_surface(self) -> FOValue {
        tag(Self::SURFACE_TAG, Some(self.encode()))
    }

    /// Inverse of [`Self::to_surface`]; `None` for any other surface event.
    pub fn from_surface(v: &FOValue) -> Option<Self> {
        match untag(v)? {
            (Self::SURFACE_TAG, Some(body)) => Self::decode(body).ok(),
            _ => None,
        }
    }
}

/// Retention notices are emitted only for entries removed by reaping.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReapNotice {
    pub id: WorkerId,
    pub title: String,
    pub cause: ReapCause,
}

record!(ReapNotice {
    id: "id",
    title: "title",
    cause: "cause",
});

/// A registered worker and its handle.
#[derive(Clone, Debug)]
pub struct WorkerEntry {
    pub owner: Owner,
    /// The ral-call epoch at which [`WorkerRegistry::sweep_retention`] first
    /// observed this entry `ready`. Retention starts at that sweep.
    pub settled_epoch: Option<u64>,
    pub handle: HandleInner,
}

impl AsRef<HandleInner> for WorkerEntry {
    fn as_ref(&self) -> &HandleInner {
        &self.handle
    }
}

/// The lock makes registration and reaping atomic with reservation and notice updates.
struct RegistryInner {
    entries: Compacting<WorkerEntry>,
    reap_notices: Vec<ReapNotice>,
    /// Unreleased reservations count against the live-worker cap.
    reserved: usize,
    /// One tick per source dispatch, the cadence the binding-lease ledger
    /// keeps.
    epoch: u64,
    /// The armed ready-entry retention, in ral calls. `None` — no host armed
    /// it, as in the REPL — retains ready entries indefinitely.
    retention: Option<u64>,
    /// Each live worker thread holds a strong reference for its lifetime.
    live: Arc<()>,
    /// How long wipes wait, in all, for live worker threads to end.
    grace: Duration,
    /// All wipes share the first wipe's deadline.
    deadline: Option<Instant>,
}

impl Default for RegistryInner {
    fn default() -> Self {
        Self {
            entries: Compacting::default(),
            reap_notices: Vec::new(),
            reserved: 0,
            epoch: 0,
            retention: None,
            live: Arc::new(()),
            grace: WORKER_DRAIN_GRACE,
            deadline: None,
        }
    }
}

/// Session registry shared by its thread children.
#[derive(Clone, Default)]
pub(crate) struct WorkerRegistry(Arc<Mutex<RegistryInner>>);

/// Dropping `Owned` cancels and drains the registry. Dropping `Shared` leaves
/// the registry running.
pub(crate) enum WorkerRegistryHandle {
    Owned(WorkerRegistry),
    Shared(WorkerRegistry),
}

impl WorkerRegistryHandle {
    pub(crate) fn share(&self) -> Self {
        Self::Shared(WorkerRegistry::clone(self))
    }

    /// A registry of its own, carrying this one's retention.
    pub(crate) fn fresh(&self) -> Self {
        let registry = WorkerRegistry::default();
        if let Some(retention) = self.retention() {
            registry.arm_retention(retention);
        }
        Self::Owned(registry)
    }
}

impl Default for WorkerRegistryHandle {
    fn default() -> Self {
        Self::Owned(WorkerRegistry::default())
    }
}

impl Deref for WorkerRegistryHandle {
    type Target = WorkerRegistry;

    fn deref(&self) -> &WorkerRegistry {
        let (Self::Owned(registry) | Self::Shared(registry)) = self;
        registry
    }
}

impl Drop for WorkerRegistryHandle {
    fn drop(&mut self) {
        if let Self::Owned(registry) = self {
            registry.cancel_all();
        }
    }
}

/// A reservation occupies capacity until consumed by registration or dropped.
pub(crate) struct Reservation(Option<WorkerRegistry>);

impl Drop for Reservation {
    fn drop(&mut self) {
        if let Some(registry) = self.0.take() {
            let mut inner = registry.0.lock_ignore_poison();
            inner.reserved = inner.reserved.saturating_sub(1);
        }
    }
}

impl WorkerRegistry {
    /// Admission atomically counts live entries and outstanding reservations.
    pub(crate) fn reserve(&self, cap: Option<usize>) -> Result<Reservation, StateFailure> {
        let mut inner = self.0.lock_ignore_poison();
        if let Some(cap) = cap {
            let mut live = 0;
            inner
                .entries
                .prune_observing(|sample| live += usize::from(sample.is_live()));
            if live + inner.reserved >= cap {
                return Err(StateFailure::WorkerCap(cap.into()));
            }
        }
        inner.reserved += 1;
        drop(inner);
        Ok(Reservation(Some(self.clone())))
    }

    /// Publish the entry and release its reservation under the same lock.
    pub(crate) fn register(&self, mut reservation: Reservation, entry: WorkerEntry) {
        reservation.0.take();
        let mut inner = self.0.lock_ignore_poison();
        inner.reserved = inner.reserved.saturating_sub(1);
        if !matches!(entry.handle.sample(), Sample::Consumed) {
            inner.entries.push(entry);
        }
    }

    /// The registry locked, every consumed entry gone: a completed claim made
    /// anywhere removes the worker here, under this lock.
    fn retained(&self) -> MutexGuard<'_, RegistryInner> {
        let mut inner = self.0.lock_ignore_poison();
        inner.entries.prune();
        inner
    }

    pub(crate) fn retention(&self) -> Option<u64> {
        self.0.lock_ignore_poison().retention
    }

    /// Ral calls until a `ready` entry stamped `settled_epoch` (see
    /// [`WorkerEntry::settled_epoch`]) expires: the whole bound for one not
    /// yet stamped, `None` with no retention armed.
    pub(crate) fn retention_left(&self, settled_epoch: Option<u64>) -> Option<u64> {
        let (epoch, retention) = {
            let inner = self.0.lock_ignore_poison();
            (inner.epoch, inner.retention?)
        };
        Some(settled_epoch.map_or(retention, |stamped| {
            retention.saturating_sub(epoch.saturating_sub(stamped))
        }))
    }

    /// Arm the ready-entry retention bound, in ral calls. Idempotent by
    /// replacement: already-stamped entries are measured against the new one.
    pub(crate) fn arm_retention(&self, retention: u64) {
        self.0.lock_ignore_poison().retention = Some(retention);
    }

    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn set_drain_grace(&self, grace: Duration) {
        self.0.lock_ignore_poison().grace = grace;
    }

    /// Ticked by `Shell::run_under` at a source run's entry, beside the binding
    /// ledger's tick, so the two ledgers read one logical clock.
    pub(crate) fn tick_epoch(&self) {
        self.0.lock_ignore_poison().epoch += 1;
    }

    /// Expire `ready` entries against the armed retention; a no-op unarmed. An
    /// entry is stamped the first sweep that finds it `ready` and removed with
    /// a [`ReapCause::Retention`] notice `retention` calls later, so retention
    /// never runs retroactively over a quiet period. A consumed entry is gone
    /// under the same lock, so it is never reaped; live (`running` or
    /// `stopping`) entries are never retention candidates.
    /// A ready child of a live (`running` or `stopping`) worker, or of a
    /// gather, is left alone: its owner joins or drains it.
    pub(crate) fn sweep_retention(&self) {
        let mut inner = self.retained();
        let Some(retention) = inner.retention else {
            return;
        };
        let epoch = inner.epoch;
        // Each handle sampled once, so every entry's verdict reads one moment.
        let (mut live, mut ready) = (HashSet::new(), HashSet::new());
        for entry in inner.entries.iter() {
            match entry.handle.sample() {
                Sample::Ready(()) => ready.insert(entry.handle.id()),
                sample if sample.is_live() => live.insert(entry.handle.id()),
                _ => false,
            };
        }
        let reaped: Vec<WorkerEntry> = inner
            .entries
            .extract_if(|entry| {
                let held = !ready.contains(&entry.handle.id())
                    || entry.owner == Owner::Gather
                    || matches!(entry.owner, Owner::Worker(parent) if live.contains(&parent));
                match entry.settled_epoch {
                    _ if held => false,
                    None => {
                        entry.settled_epoch = Some(epoch);
                        false
                    }
                    Some(stamped) => epoch.saturating_sub(stamped) >= retention,
                }
            })
            .collect();
        inner
            .reap_notices
            .extend(reaped.iter().map(|entry| ReapNotice {
                id: entry.handle.id(),
                title: entry.handle.title().to_owned(),
                cause: ReapCause::Retention,
            }));
        drop(inner);
        drop(reaped);
    }

    pub(crate) fn take_reap_notices(&self) -> Vec<ReapNotice> {
        std::mem::take(&mut self.0.lock_ignore_poison().reap_notices)
    }

    /// Clone out every retained entry for listing, sorted by [`WorkerId`]; a
    /// pure read.
    pub(crate) fn snapshot(&self) -> Vec<WorkerEntry> {
        let mut entries = self.retained().entries.to_vec();
        entries.sort_by_key(|entry| entry.handle.id().0);
        entries
    }

    pub(crate) fn count(&self) -> usize {
        self.retained().entries.len()
    }

    #[cfg(test)]
    pub(crate) fn raw_entry_count(&self) -> usize {
        self.0.lock_ignore_poison().entries.len()
    }

    #[cfg(test)]
    pub(crate) fn compaction_visits(&self) -> usize {
        self.0.lock_ignore_poison().entries.visits()
    }

    /// A strong reference held for the lifetime of a worker thread.
    pub(crate) fn live_ticket(&self) -> Arc<()> {
        self.0.lock_ignore_poison().live.clone()
    }

    /// Worker threads still holding a ticket; the registry keeps the one
    /// baseline strong reference.
    pub(crate) fn live_workers(&self) -> usize {
        Arc::strong_count(&self.0.lock_ignore_poison().live) - 1
    }

    pub(crate) fn is_drained(&self) -> bool {
        self.live_workers() == 0
    }

    /// Wait for worker tickets, which outlive each worker's `done` flush and shell.
    fn drain(&self, deadline: Instant) {
        wait_ended(deadline, || self.is_drained());
    }

    /// Destruction — `/clear`'s arm and the session teardown's: claim and stop
    /// every entry, clear the registry and its pending notices, then wait for
    /// live worker threads to end. The cancels fire only after the guard drops.
    pub(crate) fn cancel_all(&self) -> usize {
        let (entries, deadline) = {
            let mut inner = self.0.lock_ignore_poison();
            // The epoch, retention and drain deadline survive the wipe.
            inner.entries.prune();
            inner.reap_notices.clear();
            let grace = inner.grace;
            let deadline = *inner.deadline.get_or_insert_with(|| Instant::now() + grace);
            (std::mem::take(&mut inner.entries).into_vec(), deadline)
        };
        for entry in &entries {
            entry.handle.claim_and_stop();
        }
        self.drain(deadline);
        entries.len()
    }
}

#[cfg(test)]
mod tests {
    use super::super::compacting::MIN_SWEEP_AT;
    use super::*;
    use crate::io::Streams;
    use crate::process::SessionScope;
    use crate::shell::runtime::{End, Value};

    fn test_handle(id: u64, title: &str) -> (HandleInner, impl FnOnce()) {
        let (handle, permit) = HandleInner::new(
            WorkerId(id),
            title.to_owned(),
            SessionScope::default().child(),
            Streams::default(),
        );
        (handle, move || {
            let _ = permit.finish(End::Ok(Value::UNIT));
        })
    }

    fn ready_handle(id: u64, title: &str) -> HandleInner {
        let (handle, finish) = test_handle(id, title);
        finish();
        handle
    }

    fn entry_of(owner: Owner, handle: HandleInner) -> WorkerEntry {
        WorkerEntry {
            owner,
            settled_epoch: None,
            handle,
        }
    }

    #[test]
    fn worker_events_round_trip_full_width_ids() {
        let done = DoneEvent {
            id: WorkerId(u64::MAX),
            title: "job".into(),
            elapsed_ms: u64::MAX,
            outcome: Done::Ok(()),
        };
        assert_eq!(
            DoneEvent::from_surface(&done.clone().to_surface()),
            Some(done)
        );

        let reap = ReapNotice {
            id: WorkerId(u64::MAX),
            title: "job".into(),
            cause: ReapCause::Retention,
        };
        assert_eq!(ReapNotice::decode(&reap.clone().encode()), Ok(reap));
    }

    /// Hold every successful reservation until all eight threads have tried.
    #[test]
    fn reserve_admits_at_most_cap_under_concurrent_racing() {
        let registry = WorkerRegistry::default();
        let barrier = Arc::new(std::sync::Barrier::new(8));

        #[allow(
            clippy::needless_collect,
            reason = "all 8 threads must be spawned before any is joined, to race"
        )]
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let registry = registry.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    let reservation = registry.reserve(Some(2));
                    // No reservation drops before every thread has tried.
                    barrier.wait();
                    reservation.is_ok()
                })
            })
            .collect();

        let admitted = threads
            .into_iter()
            .map(|t| t.join().unwrap())
            .filter(|&ok| ok)
            .count();
        assert_eq!(
            admitted, 2,
            "cap 2 must admit exactly 2 of the 8 racing reservations"
        );
    }

    /// Dropping a reservation before registration frees capacity immediately.
    #[test]
    fn dropping_an_unconsumed_reservation_frees_the_slot() {
        let registry = WorkerRegistry::default();
        let first = registry
            .reserve(Some(1))
            .unwrap_or_else(|_| panic!("the first reservation must be admitted"));
        assert!(
            registry.reserve(Some(1)).is_err(),
            "the outstanding reservation fills the available capacity"
        );
        drop(first);
        assert!(
            registry.reserve(Some(1)).is_ok(),
            "dropping the unconsumed reservation must free the slot"
        );
    }

    /// Births into an uncapped registry that nothing reads cost amortized O(1)
    /// visits each, and leave at most a batch of claimed entries behind.
    #[test]
    fn uncapped_births_compact_on_an_amortized_schedule() {
        let born = |claimed: bool| {
            let registry = WorkerRegistry::default();
            for id in 0..200 {
                let reservation = registry.reserve(None).expect("uncapped reserve");
                let (handle, finish) = test_handle(id, "worker");
                registry.register(reservation, entry_of(Owner::Session, handle.clone()));
                finish();
                if claimed {
                    let _ = handle.claim_ready();
                }
            }
            registry
        };
        let kept = born(false);
        assert_eq!(kept.raw_entry_count(), 200);
        assert_eq!(kept.compaction_visits(), 32 + 64 + 128);
        let claimed = born(true);
        assert!(claimed.raw_entry_count() <= MIN_SWEEP_AT);
        assert_eq!(claimed.count(), 0);
    }

    /// A capped reservation prunes claimed entries and counts `running` and
    /// `stopping` ones in a single pass.
    #[test]
    fn capped_reserve_prunes_and_counts_in_one_pass_including_stopping() {
        let registry = WorkerRegistry::default();
        let (running, _finish_running) = test_handle(1, "running");
        let (stopping, finish_stopping) = test_handle(2, "stopping");
        stopping.claim_and_stop();
        let claimed = ready_handle(4, "claimed");
        for handle in [running, stopping, ready_handle(3, "ready"), claimed.clone()] {
            let reservation = registry.reserve(None).expect("uncapped seed");
            registry.register(reservation, entry_of(Owner::Session, handle));
        }
        let _ = claimed.claim_ready();
        assert_eq!(registry.compaction_visits(), 0);

        assert_eq!(
            registry.reserve(Some(2)).err(),
            Some(StateFailure::WorkerCap(2usize.into()))
        );
        assert_eq!(registry.compaction_visits(), 4);
        assert_eq!(registry.raw_entry_count(), 3);

        finish_stopping();
        assert!(registry.reserve(Some(2)).is_ok());
        assert_eq!(registry.raw_entry_count(), 2);
    }

    /// Retention stamps and reaps only `ready` entries, sparing a gather's and a
    /// live worker's children, and a claimed entry goes without a notice.
    #[test]
    fn retention_only_stamps_and_expires_ready_and_exempts_stopping_parent_children() {
        let registry = WorkerRegistry::default();
        registry.arm_retention(2);
        let (running, _finish_running) = test_handle(1, "running");
        let (parent, finish_parent) = test_handle(2, "stopping-parent");
        parent.claim_and_stop();
        let claimed = ready_handle(6, "claimed");
        for (owner, handle) in [
            (Owner::Session, running),
            (Owner::Session, parent),
            (Owner::Worker(WorkerId(2)), ready_handle(3, "child")),
            (Owner::Gather, ready_handle(4, "gathered")),
            (Owner::Session, ready_handle(5, "ready")),
            (Owner::Session, claimed.clone()),
        ] {
            let reservation = registry.reserve(None).unwrap();
            registry.register(reservation, entry_of(owner, handle));
        }
        let _ = claimed.claim_ready();
        let stamped = || {
            let entries = registry.snapshot().into_iter();
            entries
                .map(|entry| (entry.handle.id().0, entry.settled_epoch))
                .collect::<Vec<_>>()
        };
        let reaped_after_two_calls = || {
            registry.tick_epoch();
            registry.tick_epoch();
            registry.sweep_retention();
            let notices = registry.take_reap_notices().into_iter();
            notices
                .map(|reap| (reap.id.0, reap.title, reap.cause))
                .collect::<Vec<_>>()
        };

        registry.sweep_retention();
        assert_eq!(registry.take_reap_notices(), []);
        let unstamped = [(1, None), (2, None), (3, None), (4, None)];
        assert_eq!(stamped(), [&unstamped[..], &[(5, Some(0))]].concat());
        assert_eq!(
            reaped_after_two_calls(),
            [(5, "ready".into(), ReapCause::Retention)]
        );

        finish_parent();
        registry.sweep_retention();
        assert_eq!(stamped(), [(1, None), (3, Some(2)), (4, None)]);
        assert_eq!(
            reaped_after_two_calls(),
            [(3, "child".into(), ReapCause::Retention)]
        );
    }
}
