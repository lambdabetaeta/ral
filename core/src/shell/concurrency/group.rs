//! Worker enrolment and group teardown.

use super::compacting::Compacting;
use super::handle::HandleInner;
use crate::fact::WorkerId;
use crate::process::{Scope, wait_ended};
use crate::shell::runtime::Owner;
use crate::sync::LockExt as _;
use std::borrow::Borrow;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Workers descend from `scope` and are enrolled in `group` when present.
#[derive(Clone)]
pub(crate) struct WorkerParent {
    pub(crate) scope: Scope,
    pub(crate) group: Option<WorkerGroup>,
}

impl WorkerParent {
    pub(crate) fn loose(scope: Scope) -> Self {
        Self { scope, group: None }
    }

    pub(crate) fn owning(scope: Scope, group: WorkerGroup) -> Self {
        Self {
            scope,
            group: Some(group),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WorkerGroupOwner {
    Worker(WorkerId),
    Gather,
}

impl From<WorkerGroupOwner> for Owner {
    fn from(owner: WorkerGroupOwner) -> Self {
        match owner {
            WorkerGroupOwner::Worker(id) => Self::Worker(id),
            WorkerGroupOwner::Gather => Self::Gather,
        }
    }
}

/// Enrolment is closed and the rejected handle has been claimed and stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EnrolClosed;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EnrolmentState {
    Open,
    Closed,
}

struct Enrolment {
    state: EnrolmentState,
    children: Compacting<HandleInner>,
}

impl Default for Enrolment {
    fn default() -> Self {
        Self {
            state: EnrolmentState::Open,
            children: Compacting::default(),
        }
    }
}

/// Shared enrolment for a gather or worker body.
#[derive(Clone)]
pub(crate) struct WorkerGroup {
    pub(crate) owner: WorkerGroupOwner,
    enrolment: Arc<Mutex<Enrolment>>,
}

impl WorkerGroup {
    /// Enrol `handle` in birth order while the owner is open, compacting
    /// consumed entries on an amortized schedule.  If the owner has already
    /// closed enrolment, releases the enrolment lock, claims/stops `handle`,
    /// and returns [`Err(EnrolClosed)`](EnrolClosed).
    pub(crate) fn enrol(&self, handle: HandleInner) -> Result<(), EnrolClosed> {
        let mut guard = self.enrolment.lock_ignore_poison();
        let m = &mut *guard;
        match m.state {
            EnrolmentState::Open => {
                m.children.push(handle);
                Ok(())
            }
            EnrolmentState::Closed => {
                drop(guard);
                handle.claim_and_stop();
                Err(EnrolClosed)
            }
        }
    }
}

/// Drop closes enrolment and stops unclaimed children without waiting.
pub(crate) struct WorkerGroupGuard {
    group: WorkerGroup,
}

impl WorkerGroupGuard {
    pub(crate) fn new(owner: WorkerGroupOwner) -> Self {
        Self {
            group: WorkerGroup {
                owner,
                enrolment: Arc::default(),
            },
        }
    }

    pub(crate) fn group(&self) -> WorkerGroup {
        self.group.clone()
    }

    /// Monotonically close enrolment and prune consumed entries once,
    /// retaining the remaining handles for join or stop.
    pub(crate) fn close(&self) {
        let mut m = self.group.enrolment.lock_ignore_poison();
        if m.state == EnrolmentState::Open {
            m.state = EnrolmentState::Closed;
            m.children.prune();
        }
    }

    /// Every retained child, in birth order.
    pub(crate) fn children(&self) -> Vec<HandleInner> {
        self.group.enrolment.lock_ignore_poison().children.to_vec()
    }

    /// Close enrolment, snapshot retained handles out of the lock, and claim
    /// and stop each one without waiting.
    pub(crate) fn stop(&self) {
        self.close();
        for child in self.children() {
            child.claim_and_stop();
        }
    }

    /// Wait up to a single `grace` deadline for every retained child to reach
    /// a terminal state (`Ready` or `Consumed`), including children already
    /// `Stopping`.
    pub(crate) fn drain(&self, grace: Duration) {
        let children = self.children();
        wait_ended(Instant::now() + grace, || all_ended(&children));
    }

    /// Close enrolment, stop every child, and wait up to `grace` for teardown.
    pub(crate) fn end(&self, grace: Duration) {
        self.close();
        let children = self.children();
        stop_and_drain(&children, grace);
    }

    #[cfg(test)]
    pub(crate) fn retained_len(&self) -> usize {
        self.group.enrolment.lock_ignore_poison().children.len()
    }

    #[cfg(test)]
    pub(crate) fn compaction_visits(&self) -> usize {
        self.group.enrolment.lock_ignore_poison().children.visits()
    }
}

impl Drop for WorkerGroupGuard {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Claim and stop every unclaimed handle in `handles`, then wait up to a
/// single `grace` deadline for all of `handles` (including ones already
/// `Stopping`) to reach a terminal state.
pub(crate) fn stop_and_drain(handles: &[impl Borrow<HandleInner>], grace: Duration) {
    for handle in handles {
        handle.borrow().claim_and_stop();
    }
    wait_ended(Instant::now() + grace, || all_ended(handles));
}

/// A worker can publish its ending before its thread exits.
fn all_ended(handles: &[impl Borrow<HandleInner>]) -> bool {
    handles.iter().all(|h| h.borrow().sample().has_ended())
}

#[cfg(test)]
mod tests {
    use super::super::compacting::MIN_SWEEP_AT;
    use super::super::handle::{CompletionPermit, Sample};
    use super::*;
    use crate::io::Streams;
    use crate::process::SessionScope;
    use crate::shell::runtime::{End, Value};

    fn fresh_handle() -> (HandleInner, CompletionPermit) {
        HandleInner::new(
            WorkerId::mint(),
            "<worker-group-test>".into(),
            SessionScope::default().child(),
            Streams::default(),
        )
    }

    #[test]
    fn enrol_on_closed_enrolment_cancels_running_and_consumes_ready() {
        let owner = WorkerGroupGuard::new(WorkerGroupOwner::Gather);
        let group = owner.group();
        owner.close();

        // A running handle rejected by closed enrolment is immediately Stopping
        // with cancellation signalled, without caller cleanup.
        let (running, _running_permit) = fresh_handle();
        assert_eq!(group.enrol(running.clone()), Err(EnrolClosed));
        assert_eq!(running.sample(), Sample::Stopping);
        assert!(running.home().is_cancelled());

        // An already-ready handle rejected by closed enrolment is immediately Consumed.
        let (ready, ready_permit) = fresh_handle();
        ready_permit.finish(End::Ok(Value::int(7)));
        assert_eq!(ready.sample(), Sample::Ready(()));
        assert_eq!(group.enrol(ready.clone()), Err(EnrolClosed));
        assert_eq!(ready.sample(), Sample::Consumed);
        assert_eq!(owner.retained_len(), 0);
    }

    #[test]
    fn dropping_the_group_preserves_children_until_the_guard_drops() {
        let owner = WorkerGroupGuard::new(WorkerGroupOwner::Gather);
        let group = owner.group();
        let (child, _permit) = fresh_handle();
        group.enrol(child.clone()).expect("open");

        drop(group);
        assert_eq!(child.sample(), Sample::Running(()));
        assert!(!child.home().is_cancelled());

        drop(owner);
        assert_eq!(child.sample(), Sample::Stopping);
        assert!(child.home().is_cancelled());
    }

    #[test]
    fn stop_and_drain_waits_for_already_stopping_handles_too() {
        let (already_stopping, stopping_permit) = fresh_handle();
        already_stopping.claim_and_stop();
        assert_eq!(already_stopping.sample(), Sample::Stopping);

        let (running, running_permit) = fresh_handle();
        let finisher = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            stopping_permit.finish(End::Ok(Value::UNIT));
            running_permit.finish(End::Ok(Value::UNIT));
        });

        stop_and_drain(
            &[already_stopping.clone(), running.clone()],
            Duration::from_secs(1),
        );
        assert_eq!(already_stopping.sample(), Sample::Consumed);
        assert_eq!(running.sample(), Sample::Consumed);
        finisher.join().unwrap();
    }

    #[test]
    fn compaction_is_amortized_on_all_live_and_mostly_consumed_workloads() {
        // 1. Mostly-consumed workload: 1 long-lived child + 200 consumed children.
        let owner = WorkerGroupGuard::new(WorkerGroupOwner::Gather);
        let group = owner.group();
        let (live, _live_permit) = fresh_handle();
        group.enrol(live).expect("enrol live");

        for _ in 0..200 {
            let (h, permit) = fresh_handle();
            permit.finish(End::Ok(Value::UNIT));
            let _ = h.claim_ready();
            assert_eq!(h.sample(), Sample::Consumed);
            group.enrol(h).expect("enrol consumed");
        }
        assert!(
            owner.retained_len() <= MIN_SWEEP_AT,
            "consumed entries must remain bounded by the sweep threshold, got {}",
            owner.retained_len()
        );
        assert!(
            owner.compaction_visits() <= 250,
            "mostly-consumed compaction visits must be linear, got {}",
            owner.compaction_visits()
        );
        owner.close();
        assert_eq!(
            owner.retained_len(),
            1,
            "close prunes remaining consumed entries once"
        );

        // 2. All-live workload: 200 live children double sweep_at at 32, 64, 128.
        let live_owner = WorkerGroupGuard::new(WorkerGroupOwner::Gather);
        let live_group = live_owner.group();
        let mut permits = Vec::new();
        for _ in 0..200 {
            let (h, permit) = fresh_handle();
            permits.push(permit);
            live_group.enrol(h).expect("enrol live");
        }
        assert_eq!(live_owner.retained_len(), 200);
        // Sweeps happen at lengths 32, 64, 128 -> 32 + 64 + 128 = 224 visits (<< 200*199/2).
        assert_eq!(live_owner.compaction_visits(), 32 + 64 + 128);
        assert_eq!(permits.len(), 200);
    }
}
