//! Worker enrolment and group teardown.

use super::compacting::Compacting;
use super::handle::HandleInner;
use crate::fact::{Observation, WorkerId};
use crate::process::{Scope, wait_ended};
use crate::shell::runtime::Owner;
use crate::sync::LockExt as _;
use std::borrow::Borrow;
use std::collections::BTreeMap;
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum EnrolmentState {
    #[default]
    Open,
    Closed,
}

#[derive(Default)]
struct Enrolment {
    state: EnrolmentState,
    children: Compacting<HandleInner>,
    /// The ended workers' audit trails; ids are minted in birth order.
    trails: BTreeMap<WorkerId, Vec<Observation>>,
}

/// What a gather or worker body shares with its workers: their enrolment and
/// their trail.
#[derive(Clone)]
pub(crate) struct WorkerGroup {
    pub(crate) owner: WorkerGroupOwner,
    enrolment: Arc<Mutex<Enrolment>>,
}

impl WorkerGroup {
    pub(crate) fn leave_trail(&self, worker: WorkerId, trail: Vec<Observation>) {
        if !trail.is_empty() {
            let mut enrolment = self.enrolment.lock_ignore_poison();
            enrolment.trails.insert(worker, trail);
        }
    }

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

    /// What the workers have left so far, in birth order.
    pub(crate) fn take_trail(&self) -> Vec<Observation> {
        std::mem::take(&mut self.group.enrolment.lock_ignore_poison().trails)
            .into_values()
            .flatten()
            .collect()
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
        ready_permit.finish(End::Ok(Value::int(7)), crate::shell::runtime::Done::Ok(()));
        assert_eq!(ready.sample(), Sample::Ready(()));
        assert_eq!(group.enrol(ready.clone()), Err(EnrolClosed));
        assert_eq!(ready.sample(), Sample::Consumed);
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
            stopping_permit.finish(End::Ok(Value::UNIT), crate::shell::runtime::Done::Ok(()));
            running_permit.finish(End::Ok(Value::UNIT), crate::shell::runtime::Done::Ok(()));
        });

        stop_and_drain(
            &[already_stopping.clone(), running.clone()],
            Duration::from_secs(1),
        );
        assert_eq!(already_stopping.sample(), Sample::Consumed);
        assert_eq!(running.sample(), Sample::Consumed);
        finisher.join().unwrap();
    }
}
