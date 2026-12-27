//! Worker handle state and completion.

use crate::data::Str;
use crate::error::Error;
use crate::fact::{EvalFailure, Io, Reason, WorkerId};
use crate::io::{ByteBuffer, Retained, Streams};
use crate::process::{CancelCause, ScopeNode, note_ending};
use crate::shell::runtime::{Done, End, UNREPORTED, Value, View};
use crate::sync::LockExt as _;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// Monotonic time for durations and wall time for display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub mono: Instant,
    pub wall: SystemTime,
}

impl Stamp {
    pub fn now() -> Self {
        Self {
            mono: Instant::now(),
            wall: SystemTime::now(),
        }
    }
}

/// Pins live work through data, never descending a block's capture.
pub(crate) fn pins_live_work(v: &Value) -> bool {
    let mut work = vec![v];
    while let Some(value) = work.pop() {
        match value.foot().view() {
            View::Handle(Handle::Live(h)) if h.sample().is_live() => return true,
            View::List(items) => work.extend(items.iter().rev()),
            View::Map(entries) => work.extend(entries.iter().rev().map(|(_, item)| item)),
            _ => {}
        }
    }
    false
}

/// Live in its spawning shell, withheld in a marshalled parent.
#[derive(Debug, Clone, PartialEq)]
pub enum Handle {
    Live(HandleInner),
    Withheld(Str),
}

impl Handle {
    pub fn title(&self) -> &str {
        match self {
            Self::Live(handle) => handle.title(),
            Self::Withheld(title) => title,
        }
    }

    /// # Errors
    /// A withheld handle cannot be observed in this shell.
    pub(crate) fn live(&self) -> Result<&HandleInner, Error> {
        match self {
            Self::Live(handle) => Ok(handle),
            Self::Withheld(title) => Err(Error::new(Reason::Evaluation(Box::new(
                EvalFailure::WithheldHandle(title.to_string()),
            )))),
        }
    }
}

/// A worker's lifecycle and result cell, under one mutex.  An ended worker's
/// result is `Some` while `ready` and taken (`None`) once `consumed`.
#[derive(Debug)]
enum HandleState {
    Running,
    /// Muted by the `race` that it lost: if watched, it says no more.
    Stopping {
        muted: bool,
    },
    Ended {
        ended: Stamp,
        result: Option<Box<CompletedHandle>>,
    },
}

impl HandleState {
    fn ended(&self) -> Option<Stamp> {
        match self {
            Self::Running | Self::Stopping { .. } => None,
            Self::Ended { ended, .. } => Some(*ended),
        }
    }
}

/// What an observer finds in a handle: a running worker's projection as `L`,
/// its ready result lent or moved as `R`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sample<R, L = ()> {
    Running(L),
    Stopping,
    Ready(R),
    Consumed,
}

impl<R, L> Sample<R, L> {
    pub fn is_live(&self) -> bool {
        matches!(self, Self::Running(_) | Self::Stopping)
    }

    pub fn has_ended(&self) -> bool {
        !self.is_live()
    }

    pub fn is_claimed(&self) -> bool {
        matches!(self, Self::Stopping | Self::Consumed)
    }
}

/// A finished block's outcome: what it wrote and its ending.
#[derive(Debug, Clone)]
pub struct CompletedHandle {
    pub written: Streams<Retained>,
    pub(crate) end: End,
    /// `end` as data, rendered against the worker's own sources: a lister's
    /// registry need not hold the files a failure names.
    pub(crate) done: Done,
}

/// Lifecycle and timing sampled under the same lock.
pub(crate) struct Snapshot<R, L = ()> {
    pub(crate) state: Sample<R, L>,
    pub(crate) elapsed: Duration,
    pub(crate) ended: Option<Stamp>,
}

/// Shared handle to a spawned computation.
#[derive(Debug, Clone)]
pub struct HandleInner(Arc<HandleData>);

#[derive(Debug)]
struct HandleData {
    /// Lock order: registry or worker group -> handle state -> stdout/stderr buffers.
    state: Mutex<HandleState>,
    /// Drained on publication; empty for watched workers.
    buffers: Streams<ByteBuffer>,
    id: WorkerId,
    title: String,
    started: Stamp,
    home: ScopeNode,
}

impl PartialEq for HandleInner {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl HandleInner {
    /// A running handle, born now over the buffers its worker writes, and the
    /// sole [`CompletionPermit`] that publishes its terminal state.
    pub(crate) fn new(
        id: WorkerId,
        title: String,
        home: ScopeNode,
        buffers: Streams<ByteBuffer>,
    ) -> (Self, CompletionPermit) {
        let handle = Self(Arc::new(HandleData {
            state: Mutex::new(HandleState::Running),
            buffers,
            id,
            title,
            started: Stamp::now(),
            home,
        }));
        let permit = CompletionPermit(Some(handle.clone()));
        (handle, permit)
    }

    pub(crate) fn id(&self) -> WorkerId {
        self.0.id
    }

    pub(crate) fn title(&self) -> &str {
        &self.0.title
    }

    pub(crate) fn started(&self) -> Stamp {
        self.0.started
    }

    pub(crate) fn is_muted(&self) -> bool {
        let state = self.0.state.lock_ignore_poison();
        matches!(*state, HandleState::Stopping { muted: true })
    }

    /// The worker's own cancellation node, below its parent's scope.
    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn home(&self) -> &ScopeNode {
        &self.0.home
    }

    /// Sample lifecycle, elapsed duration and optional end stamp under one
    /// state lock, projecting a `Running` worker through `running` and a
    /// `Ready` result through `ready`.  Both run under the handle's state lock
    /// and must not re-lock the handle or registry; `running` may lock the
    /// stdout/stderr buffers, which follow the state in the lock order.
    fn project<R, L>(
        &self,
        running: impl FnOnce() -> L,
        ready: impl FnOnce(&CompletedHandle) -> R,
    ) -> Snapshot<R, L> {
        let state = self.0.state.lock_ignore_poison();
        let ended = state.ended();
        let elapsed = ended
            .unwrap_or_else(Stamp::now)
            .mono
            .saturating_duration_since(self.started().mono);
        let sample = match &*state {
            HandleState::Running => Sample::Running(running()),
            HandleState::Stopping { .. } => Sample::Stopping,
            HandleState::Ended {
                result: Some(completed),
                ..
            } => Sample::Ready(ready(completed)),
            HandleState::Ended { result: None, .. } => Sample::Consumed,
        };
        drop(state);
        Snapshot {
            state: sample,
            elapsed,
            ended,
        }
    }

    /// [`Self::project`], lending a `Ready` result to `f`.
    pub(crate) fn snapshot<R>(&self, f: impl FnOnce(&CompletedHandle) -> R) -> Snapshot<R> {
        self.project(|| (), f)
    }

    pub fn sample(&self) -> Sample<()> {
        self.snapshot(|_| ()).state
    }

    /// Coherent snapshot for `poll`: locks state first, peeks stdout/stderr
    /// buffers only while `Running` (respecting `state -> buffers`), clones
    /// `Ready` once, and copies no bytes for `Stopping` or `Consumed`.
    pub(crate) fn snapshot_io(&self) -> Snapshot<CompletedHandle, Io> {
        self.project(
            || self.0.buffers.as_ref().map(|buf| buf.peek().into()),
            CompletedHandle::clone,
        )
    }

    /// Claim a ready result, moving it out into `Consumed` without cloning.
    pub(crate) fn claim_ready(&self) -> Sample<CompletedHandle> {
        let mut state = self.0.state.lock_ignore_poison();
        match &mut *state {
            HandleState::Running => Sample::Running(()),
            HandleState::Stopping { .. } => Sample::Stopping,
            HandleState::Ended { result, .. } => result
                .take()
                .map_or(Sample::Consumed, |c| Sample::Ready(*c)),
        }
    }

    /// Claim whatever the handle holds: if `Running`, signals `Cancelled`
    /// before unlocking and transitions to `Stopping`; if `Ready`, moves the
    /// completion out to `Consumed` and drops it outside the lock; otherwise
    /// nothing.
    pub(crate) fn claim_and_stop(&self) {
        self.claim_and_leave(HandleState::Stopping { muted: false });
    }

    /// [`Self::claim_and_stop`], for a `race`'s loser.
    pub(crate) fn claim_and_mute(&self) {
        self.claim_and_leave(HandleState::Stopping { muted: true });
    }

    fn claim_and_leave(&self, stopping: HandleState) {
        let mut state = self.0.state.lock_ignore_poison();
        let discarded = match &mut *state {
            HandleState::Running => {
                self.0.home.cancel(CancelCause::Cancelled);
                *state = stopping;
                return;
            }
            HandleState::Stopping { .. } => return,
            HandleState::Ended { result, .. } => result.take(),
        };
        drop(state);
        drop(discarded);
    }

    fn publish(&self, end: End, done: Done) -> Stamp {
        let mut state = self.0.state.lock_ignore_poison();
        let written = self.0.buffers.as_ref().map(|buf| buf.take());
        let ended = Stamp::now();
        let completed = Box::new(CompletedHandle { written, end, done });
        let (result, discarded) = match &*state {
            HandleState::Running => (Some(completed), None),
            HandleState::Stopping { .. } => (None, Some(completed)),
            HandleState::Ended { .. } => {
                unreachable!("only the sole permit publishes")
            }
        };
        *state = HandleState::Ended { ended, result };
        drop(state);
        drop(discarded);
        note_ending();
        ended
    }
}

/// The worker's completion permit, minted by [`HandleInner::new`].
///
/// Consuming it with [`Self::finish`] publishes the worker's [`End`] and
/// returns the terminal [`Stamp`].  Dropping it unfinished publishes
/// [`End::unreported`] without invoking any host sink.
pub(crate) struct CompletionPermit(Option<HandleInner>);

impl CompletionPermit {
    pub(crate) fn finish(mut self, end: End, done: Done) -> Stamp {
        let handle = self
            .0
            .take()
            .expect("a permit holds its handle until finished");
        handle.publish(end, done)
    }
}

impl Drop for CompletionPermit {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            handle.publish(End::unreported(), Done::Panic(UNREPORTED.into()));
        }
    }
}

/// A handle whose worker never ran, settled as a panic: for tests that only
/// carry one.
#[cfg(test)]
pub(crate) fn idle_handle() -> Value {
    let (handle, _) = HandleInner::new(
        WorkerId::mint(),
        "<test>".into(),
        crate::process::SessionScope::default().child(),
        Streams::default(),
    );
    Value::handle(handle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::SessionScope;
    use std::sync::Barrier;

    fn make_handle() -> (HandleInner, CompletionPermit, ByteBuffer, ByteBuffer) {
        let buffers = Streams::<ByteBuffer>::default();
        let (handle, permit) = HandleInner::new(
            WorkerId::mint(),
            "<handle-test>".into(),
            SessionScope::default().child(),
            buffers.clone(),
        );
        (handle, permit, buffers.stdout, buffers.stderr)
    }

    #[test]
    fn live_work_is_pinned_through_data_until_it_settles() {
        let (handle, permit, _, _) = make_handle();
        let value = Value::map(vec![(
            "work".into(),
            Value::variant("worker", Some(Value::list(vec![Value::handle(handle)]))),
        )]);
        assert!(pins_live_work(&value));
        permit.finish(End::Ok(Value::UNIT), Done::Ok(()));
        assert!(!pins_live_work(&value));
        let withheld = Value::list(vec![Value::withheld("parent worker")]);
        assert!(!pins_live_work(&withheld));
    }

    #[test]
    fn running_to_ready_to_consumed_moves_buffers_without_cloning_and_freezes_stamp() {
        let (handle, permit, out, err) = make_handle();
        out.append(b"stdout-bytes");
        err.append(b"stderr-bytes");
        assert_eq!(handle.sample(), Sample::Running(()));
        assert_eq!(handle.snapshot(|_| ()).ended, None);
        assert!(matches!(handle.claim_ready(), Sample::Running(())));
        let Sample::Running(io) = handle.snapshot_io().state else {
            panic!("a running handle lends its buffers");
        };
        assert_eq!(io.stdout.as_slice(), b"stdout-bytes");
        assert_eq!(io.stderr.as_slice(), b"stderr-bytes");

        let stamp = permit.finish(End::Ok(Value::int(99)), Done::Ok(()));
        assert!(out.take().bytes.is_empty() && err.take().bytes.is_empty());
        let at = |done: &CompletedHandle| done.written.as_ref().map(|kept| kept.bytes.as_ptr());
        let ready = handle.snapshot(at);
        assert_eq!(ready.ended, Some(stamp));
        let Sample::Ready(pointers) = ready.state else {
            panic!("a finished handle is ready");
        };
        std::thread::sleep(Duration::from_millis(2));
        let Sample::Ready(claimed) = handle.claim_ready() else {
            panic!("the first claim takes the result");
        };
        assert_eq!(at(&claimed), pointers);

        assert!(matches!(handle.claim_ready(), Sample::Consumed));
        handle.claim_and_stop();
        let after = handle.snapshot_io();
        assert!(matches!(after.state, Sample::Consumed));
        assert_eq!((after.ended, after.elapsed), (Some(stamp), ready.elapsed));
    }

    #[test]
    fn running_to_stopping_to_consumed_signals_and_drains_buffers() {
        let (handle, permit, out, err) = make_handle();
        out.append(b"before-cancel");
        for _ in 0..2 {
            handle.claim_and_stop();
            assert_eq!(handle.sample(), Sample::Stopping);
        }
        assert!(handle.home().is_cancelled());
        assert!(matches!(handle.claim_ready(), Sample::Stopping));
        err.append(b"cleanup-stderr");
        assert!(matches!(handle.snapshot_io().state, Sample::Stopping));

        let stamp = permit.finish(End::Ok(Value::UNIT), Done::Ok(()));
        assert!(matches!(handle.claim_ready(), Sample::Consumed));
        assert_eq!(handle.snapshot(|_| ()).ended, Some(stamp));
        assert!(out.take().bytes.is_empty() && err.take().bytes.is_empty());
    }

    #[test]
    fn a_sample_is_live_until_it_ends_and_claimed_once_taken_or_stopped() {
        type S = Sample<()>;
        for (sample, live, claimed) in [
            (S::Running(()), true, false),
            (S::Stopping, true, true),
            (S::Ready(()), false, false),
            (S::Consumed, false, true),
        ] {
            assert_eq!(sample.is_live(), live, "{sample:?}");
            assert_eq!(sample.has_ended(), !live, "{sample:?}");
            assert_eq!(sample.is_claimed(), claimed, "{sample:?}");
        }
    }

    #[test]
    fn only_a_worker_that_the_race_itself_stops_is_muted() {
        for (cancelled, muted) in [(false, true), (true, false)] {
            let (handle, _permit, _, _) = make_handle();
            if cancelled {
                handle.claim_and_stop();
            }
            handle.claim_and_mute();
            assert_eq!(handle.sample(), Sample::Stopping);
            assert_eq!(handle.is_muted(), muted);
        }
    }

    #[test]
    fn claim_and_stop_on_ready_discards_the_result() {
        let (handle, permit, _, _) = make_handle();
        let stamp = permit.finish(End::Ok(Value::int(1)), Done::Ok(()));
        handle.claim_and_stop();
        assert!(matches!(handle.claim_ready(), Sample::Consumed));
        assert_eq!(handle.snapshot(|_| ()).ended, Some(stamp));
    }

    #[test]
    fn competing_claimers_yield_exactly_one_winner() {
        let (handle, permit, out, _err) = make_handle();
        out.append(b"once");
        permit.finish(End::Ok(Value::int(7)), Done::Ok(()));

        let barrier = Arc::new(Barrier::new(2));
        let threads = std::array::from_fn::<_, 2, _>(|_| {
            let h = handle.clone();
            let b = barrier.clone();
            std::thread::spawn(move || {
                b.wait();
                matches!(h.claim_ready(), Sample::Ready(_))
            })
        });

        let winners = threads
            .into_iter()
            .filter_map(|t| t.join().expect("claimer thread").then_some(()))
            .count();
        assert_eq!(winners, 1, "exactly one claimer must win Ready");
        assert_eq!(handle.sample(), Sample::Consumed);
    }

    #[test]
    fn an_abandoned_permit_publishes_a_panic_unless_the_handle_was_stopped() {
        for stopped in [false, true] {
            let (handle, permit, out, _) = make_handle();
            out.append(b"partial");
            if stopped {
                handle.claim_and_stop();
            }
            drop(permit);
            assert_eq!(out.take().bytes, b"");
            match handle.claim_ready() {
                Sample::Ready(done) => {
                    assert!(!stopped);
                    assert_eq!(done.written.stdout.bytes, b"partial");
                    assert!(
                        matches!(&done.end, End::Panic(text) if text.contains("without reporting"))
                    );
                }
                other => assert!(stopped && matches!(other, Sample::Consumed), "{other:?}"),
            }
        }
    }

    #[test]
    fn a_finished_and_an_abandoned_permit_both_ring() {
        // Alone: another test's worker would ring too.
        crate::isolated!(a_finished_and_an_abandoned_permit_both_ring, || {
            for finished in [true, false] {
                let (_handle, permit, _, _) = make_handle();
                let before = crate::process::endings();
                if finished {
                    permit.finish(End::Ok(Value::UNIT), Done::Ok(()));
                } else {
                    drop(permit);
                }
                assert!(crate::process::endings() > before, "finished: {finished}");
            }
        });
    }

    #[test]
    fn ancestor_cancellation_leaves_handle_running_until_published() {
        let root = SessionScope::default();
        let parent = root.child();
        let child_node = parent.child();
        let (handle, permit) = HandleInner::new(
            WorkerId::mint(),
            "<child>".into(),
            child_node,
            Streams::default(),
        );
        parent.cancel(CancelCause::Cancelled);
        assert!(handle.home().is_cancelled());
        // Not directly claimed: still Running, not Stopping.
        assert_eq!(handle.sample(), Sample::Running(()));
        permit.finish(End::Ok(Value::UNIT), Done::Ok(()));
        assert_eq!(handle.sample(), Sample::Ready(()));
    }
}
