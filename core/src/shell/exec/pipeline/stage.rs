//! Running stage handles and resources retained after a stage exits.

use super::super::record::CommandRecord;
use super::collect::{Slot, StageEnd, StageObservation};
use super::route::HeldEdge;
use super::sentinel;
use super::thread::ThreadStage;
use crate::authority::sandbox::Denials;
use crate::io::child::Drains;
#[cfg(test)]
use crate::process::Scope;
use crate::process::domain::Domain;
use crate::process::{CancelCause, GroupHandle, WaitOutcome, Watch};
use crate::shell::runtime::Provenance;
use std::sync::Arc;

pub(super) struct StageHandle {
    /// Drop the pipe hold before `kind` can join a writer blocked on the edge.
    held: Option<HeldEdge>,
    kind: StageKind,
    slot: Slot,
    /// The strongest cancellation the collector sent this stage.
    pub(super) sent: Option<CancelCause>,
}

/// A running external stage. Its watch reports the exit to the collector.
pub(super) struct LiveExternal {
    pub(super) watch: Arc<Watch>,
    /// A wrapped stage's payload group, outside the collector's group.
    pub(super) payload: Option<GroupHandle>,
    pub(super) end: ExternalEnd,
}

/// Resources retained after exit. Domain disposition precedes drain settlement.
pub(super) struct ExternalEnd {
    /// The guest command domain, `None` outside a real Linux guest.
    pub(super) domain: Option<Domain>,
    pub(super) drains: Drains,
    pub(super) name: String,
    /// A lone command settles within its original frame.
    pub(super) frame: Option<Box<StageFrame>>,
    pub(super) denials: Option<Denials>,
}

/// Failure provenance and audit record retained after the launch frame closes.
pub(super) struct StageFrame {
    pub(super) provenance: Provenance,
    pub(super) record: CommandRecord,
}

pub(super) enum StageKind {
    External(LiveExternal),
    Thread(ThreadStage),
}

impl StageHandle {
    pub(super) fn new(kind: StageKind, held: Option<HeldEdge>, slot: Slot) -> Self {
        Self {
            kind,
            held,
            slot,
            sent: None,
        }
    }

    /// Record the cause and cancel the thread's node. The caller signals externals.
    pub(super) fn cancel(&mut self, cause: CancelCause) {
        self.sent = self.sent.max(Some(cause));
        if let StageKind::Thread(t) = &self.kind {
            t.cancel(cause);
        }
    }

    /// Cancel this writer and kill its external process, payload group, and
    /// domain. Settlement finishes domain cleanup.
    pub(super) fn cut(&mut self) {
        self.cancel(CancelCause::ReaderGone);
        if let StageKind::External(e) = &self.kind {
            e.watch.kill();
            if let Some(group) = &e.payload {
                group.kill();
            }
            if let Some(domain) = &e.end.domain {
                let _ = domain.kill();
            }
        }
    }

    pub(super) fn thread(&self) -> Option<&ThreadStage> {
        match &self.kind {
            StageKind::Thread(t) => Some(t),
            StageKind::External(_) => None,
        }
    }

    pub(super) fn watch(&self) -> Option<&Watch> {
        match &self.kind {
            StageKind::External(e) => Some(e.watch.as_ref()),
            StageKind::Thread(_) => None,
        }
    }

    /// The payload group of a wrapped stage.
    pub(super) fn payload_group(&self) -> Option<&GroupHandle> {
        match &self.kind {
            StageKind::External(e) => e.payload.as_ref(),
            StageKind::Thread(_) => None,
        }
    }

    pub(super) fn domain(&self) -> Option<&Domain> {
        match &self.kind {
            StageKind::External(e) => e.end.domain.as_ref(),
            StageKind::Thread(_) => None,
        }
    }

    /// Start the sentinel once. With `cut`, mark the edge dead before it
    /// snapshots pending bytes so the sink's post-write check covers that race.
    pub(super) fn listen(&self, cut: bool) {
        if let Some(held) = &self.held {
            if cut {
                held.edge.mark_dead();
            }
            if !held.listening.replace(true) {
                sentinel::listen(Arc::downgrade(&held.reader), self.slot.clone());
            }
        }
    }

    /// Reap only after the live slot is cleared and can no longer signal this
    /// PID. A group handle keeps its leader unreaped.
    pub(super) fn file_external_end(self, outcome: WaitOutcome) -> StageEnd {
        let Self {
            held, kind, sent, ..
        } = self;
        let StageKind::External(LiveExternal { watch, end, .. }) = kind else {
            panic!("Event::Ended named a stage that was not spawned as an external");
        };
        if let Ok(watch) = Arc::try_unwrap(watch) {
            let _ = watch.reap();
        }
        drop(held);
        StageEnd::External { end, outcome, sent }
    }

    /// The thread reports after settling its streams, before returning.
    pub(super) fn file_thread_end(self, obs: StageObservation) -> StageEnd {
        let Self { held, kind, .. } = self;
        let StageKind::Thread(t) = kind else {
            panic!("Event::Returned named a stage that was not a thread stage");
        };
        let stage = t.id();
        t.join_after_settled();
        drop(held);
        StageEnd::Thread { obs, stage }
    }

    #[cfg(test)]
    fn test_external(
        slot: Slot,
        watch: Arc<Watch>,
        payload: Option<GroupHandle>,
        name: &str,
    ) -> Self {
        Self::new(
            StageKind::External(LiveExternal {
                watch,
                payload,
                end: ExternalEnd {
                    domain: None,
                    drains: Drains::default(),
                    name: name.to_string(),
                    frame: None,
                    denials: None,
                },
            }),
            None,
            slot,
        )
    }

    #[cfg(test)]
    pub(super) fn for_test(slot: Slot, child: crate::process::ChildHandle) -> Self {
        let watch = slot.watch(child);
        Self::test_external(slot, watch, None, "test")
    }

    /// Use a real PID for signalling and a synthetic exit event for the collector.
    #[cfg(test)]
    pub(super) fn fake_external_for_step_test(slot: Slot, child: std::process::Child) -> Self {
        let (tx, _rx) = std::sync::mpsc::channel();
        let watch = Arc::new(
            crate::process::ChildHandle::from_std(child).into_watch(tx, std::convert::identity),
        );
        Self::test_external(slot, watch, None, "fake")
    }

    /// Use a synthetic return event and a real scope for cancellation checks.
    #[cfg(test)]
    pub(super) fn fake_thread_for_step_test(slot: Slot) -> (Self, Scope) {
        let (stage, scope) = ThreadStage::fake();
        (Self::new(StageKind::Thread(stage), None, slot), scope)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn cut_kills_a_wrapped_stages_payload_group() {
        let scope = crate::process::SessionScope::default().child();
        let spawn_sleep = || {
            let mut launch = crate::process::Launch::new("/bin/sleep");
            launch.arg("30");
            launch
                .spawn(crate::process::Placement::NewSession, &scope)
                .expect("spawn sleep")
                .child
        };
        let (wrapper_tx, wrapper_rx) = std::sync::mpsc::channel();
        let (payload_tx, payload_rx) = std::sync::mpsc::channel();
        let wrapper = Arc::new(spawn_sleep().into_watch(wrapper_tx, std::convert::identity));
        let payload = Arc::new(spawn_sleep().into_watch(payload_tx, std::convert::identity));
        let mut handle = StageHandle::test_external(
            Slot {
                ix: 0,
                tx: std::sync::mpsc::channel().0,
            },
            Arc::clone(&wrapper),
            Some(GroupHandle::led_by(Arc::clone(&payload))),
            "test",
        );

        handle.cut();
        let wrapper_ended = wrapper_rx.recv_timeout(Duration::from_secs(5));
        let payload_ended = payload_rx.recv_timeout(Duration::from_secs(5));
        if wrapper_ended.is_err() {
            wrapper.kill();
        }
        if payload_ended.is_err() {
            payload.kill();
        }
        let sent = handle.sent;
        drop(handle);
        if let Ok(watch) = Arc::try_unwrap(wrapper) {
            watch.reap().expect("reap wrapper");
        }
        if let Ok(watch) = Arc::try_unwrap(payload) {
            watch.reap().expect("reap payload");
        }

        assert_eq!(sent, Some(CancelCause::ReaderGone));
        assert_eq!(
            wrapper_ended,
            Ok(WaitOutcome::Signaled(crate::process::Signal::new(
                libc::SIGKILL
            )))
        );
        assert_eq!(
            payload_ended,
            Ok(WaitOutcome::Signaled(crate::process::Signal::new(
                libc::SIGKILL
            )))
        );
    }
}
