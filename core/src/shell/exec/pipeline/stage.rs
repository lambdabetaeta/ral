//! The collector's handle onto one running stage: its process or thread, the
//! parent's hold on its outbound edge, and the cancel this collector sent it.

use super::super::record::CommandRecord;
use super::collect::{Settlement, Slot, StageEnd, StageObservation};
use super::route::HeldEdge;
use super::sentinel;
use super::thread::ThreadStage;
use crate::io::child::Drains;
#[cfg(test)]
use crate::process::Scope;
use crate::process::domain::Domain;
use crate::process::{CancelCause, GroupHandle, WaitOutcome, Watch};
use crate::shell::runtime::Prov;
use std::sync::Arc;

pub(super) struct StageHandle {
    /// Before `kind`: a forced end drops the hold before it joins the writer,
    /// which may be blocked on the edge.
    held: Option<HeldEdge>,
    kind: StageKind,
    slot: Slot,
    /// What the collector sent this stage, joined by `max`.
    pub(super) sent: Option<CancelCause>,
}

/// A direct external stage: no dedicated waiter thread — the reaper's
/// [`Watch`] holds the wait and posts the outcome.  Filing its end reaps the
/// watch and hands the rest on as an [`ExternalEnd`].
pub(super) struct LiveExternal {
    pub(super) watch: Arc<Watch>,
    /// Apart from its collector's group, behind a confining envelope: its
    /// payload's own.
    pub(super) payload: Option<GroupHandle>,
    pub(super) end: ExternalEnd,
}

/// A filed external's remains: what `drained` consumes, then what its
/// settlement reads.
pub(super) struct ExternalEnd {
    pub(super) drain: Drain,
    pub(super) settlement: Settlement,
}

/// What a filed external still holds: its domain, disposed of first, then
/// its drains, joined or, at adoption, handed off.
pub(super) struct Drain {
    /// The guest command domain, `None` outside a real Linux guest.
    pub(super) domain: Option<Domain>,
    pub(super) drains: Drains,
}

/// A stage's launch frame, outlived: the site that claims the stage's
/// failure, and the record its settlement ends.
pub(super) struct StageFrame {
    pub(super) prov: Prov,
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

    /// Records the cause; a thread is told, by the collector's write on its
    /// node, an external hears it only as the signal the collector sends next.
    pub(super) fn cancel(&mut self, cause: CancelCause) {
        self.sent = self.sent.max(Some(cause));
        if let StageKind::Thread(t) = &self.kind {
            t.cancel(cause);
        }
    }

    /// A reader-gone cancel, which an external can only hear as the kill:
    /// its process's, its payload group's, and its domain's, which settlement
    /// then finishes.
    pub(super) fn cut(&mut self) {
        self.cancel(CancelCause::ReaderGone);
        if let StageKind::External(e) = &self.kind {
            e.watch.kill();
            if let Some(group) = &e.payload {
                group.kill();
            }
            if let Some(domain) = &e.end.drain.domain {
                let _ = domain.kill();
            }
        }
    }

    /// `Some` for a thread stage alone.
    pub(super) fn thread(&self) -> Option<&ThreadStage> {
        match &self.kind {
            StageKind::Thread(t) => Some(t),
            StageKind::External(_) => None,
        }
    }

    /// `None` for a thread stage, which has no pid of its own to address.
    pub(super) fn watch(&self) -> Option<&Watch> {
        match &self.kind {
            StageKind::External(e) => Some(e.watch.as_ref()),
            StageKind::Thread(_) => None,
        }
    }

    /// The group this stage leads apart from its collector's: an envelope's
    /// payload's, which no signal to the collector's group reaches.
    pub(super) fn own_group(&self) -> Option<&GroupHandle> {
        match &self.kind {
            StageKind::External(e) => e.payload.as_ref(),
            StageKind::Thread(_) => None,
        }
    }

    pub(super) fn domain(&self) -> Option<&Domain> {
        match &self.kind {
            StageKind::External(e) => e.end.drain.domain.as_ref(),
            StageKind::Thread(_) => None,
        }
    }

    /// Set the sentinel on the outbound edge, once.  With `cut`, mark the
    /// edge dead first, so a write completing before the sentinel snapshots
    /// what is pending is caught by the sink's own post-check.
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

    /// Letting go of the watch here reaps the zombie, unless a handle on the
    /// group it leads still holds it: safe only because this stage has
    /// already left the collector's `stages`, so no kill can name its pid.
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

    /// The thread is already returning, so this reclaims the join rather than
    /// waiting for it.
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
                    drain: Drain {
                        domain: None,
                        drains: Drains::default(),
                    },
                    settlement: Settlement {
                        name: name.to_string(),
                        frame: None,
                        denial_pids: None,
                    },
                },
            }),
            None,
            slot,
        )
    }

    /// An already-running external, for `collect.rs`'s own tests.
    #[cfg(test)]
    pub(super) fn for_test(slot: Slot, child: crate::process::ChildHandle) -> Self {
        let watch = slot.watch(child);
        Self::test_external(slot, watch, None, "test")
    }

    /// A stage over `child`, which nobody watches for, for `step`'s
    /// transition-table tests: they synthesize the events, so all this owes
    /// them is `cut`'s dispatch and an already-dead pid to reap.
    #[cfg(test)]
    pub(super) fn fake_external_for_step_test(slot: Slot, child: std::process::Child) -> Self {
        // A throwaway channel: this pid's real exit must not reach the
        // collector, whose own `Ended` the test synthesizes by hand.
        let (tx, _rx) = std::sync::mpsc::channel();
        let watch = Arc::new(
            crate::process::ChildHandle::from_std(child).into_watch(tx, std::convert::identity),
        );
        Self::test_external(slot, watch, None, "fake")
    }

    /// No real thread, so an `Event::Returned` for it files as a real thread
    /// stage's own end would; the stage's scope comes back, so a test can name
    /// its reader-gone stop and read what the collector wrote.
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
    fn cut_kills_an_envelopes_payload_group() {
        let scope = crate::process::DurableRoot::default().child();
        let spawn_sleep = || {
            let mut launch = crate::process::Launch::new("/bin/sleep");
            launch.arg("30");
            launch
                .spawn(crate::process::Placement::NewSession, &scope)
                .expect("spawn sleep")
                .child
        };
        let (env_tx, env_rx) = std::sync::mpsc::channel();
        let (pay_tx, pay_rx) = std::sync::mpsc::channel();
        let env_watch = Arc::new(spawn_sleep().into_watch(env_tx, std::convert::identity));
        let pay_watch = Arc::new(spawn_sleep().into_watch(pay_tx, std::convert::identity));
        let mut handle = StageHandle::test_external(
            Slot {
                ix: 0,
                tx: std::sync::mpsc::channel().0,
            },
            Arc::clone(&env_watch),
            Some(GroupHandle::led_by(Arc::clone(&pay_watch))),
            "test",
        );

        handle.cut();
        let env_ended = env_rx.recv_timeout(Duration::from_secs(5));
        let pay_ended = pay_rx.recv_timeout(Duration::from_secs(5));
        if env_ended.is_err() {
            env_watch.kill();
        }
        if pay_ended.is_err() {
            pay_watch.kill();
        }
        let sent = handle.sent;
        drop(handle);
        if let Ok(watch) = Arc::try_unwrap(env_watch) {
            watch.reap().expect("reap envelope");
        }
        if let Ok(watch) = Arc::try_unwrap(pay_watch) {
            watch.reap().expect("reap payload");
        }

        assert_eq!(sent, Some(CancelCause::ReaderGone));
        assert_eq!(
            env_ended,
            Ok(WaitOutcome::Signaled(crate::process::Signal::new(
                libc::SIGKILL
            )))
        );
        assert_eq!(
            pay_ended,
            Ok(WaitOutcome::Signaled(crate::process::Signal::new(
                libc::SIGKILL
            )))
        );
    }
}
