//! Running stage handles and resources retained after a stage exits.

use super::super::record::CommandRecord;
use super::collect::{StageEnd, StageObservation, StageSender};
use super::route::HeldEdge;
use super::sentinel;
use super::thread::ThreadStage;
use crate::authority::sandbox::Denials;
use crate::io::child::Drains;
#[cfg(test)]
use crate::process::Scope;
use crate::process::domain::Domain;
use crate::process::{CancelCause, GroupHandle, TerminalGuard, WaitOutcome, Watch};
use crate::shell::runtime::Provenance;
use std::sync::Arc;

pub(super) struct StageHandle {
    /// Drop the pipe hold before `kind` can join a writer blocked on the edge.
    held: Option<HeldEdge>,
    kind: StageKind,
    sender: StageSender,
    /// The strongest cancellation the collector sent this stage.
    pub(super) sent: Option<CancelCause>,
}

/// A running external stage. Its watch reports the exit to the collector.
pub(super) struct LiveExternal {
    pub(super) watch: Arc<Watch>,
    /// A confined stage's own group, outside the collector's.
    pub(super) payload: Option<GroupHandle>,
    /// Its own loan, which ends with it: a pipeline's belongs to the collector.
    pub(super) terminal: TerminalGuard,
    /// It writes the run's own stdout, itself or through a drain.
    pub(super) run_output: bool,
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

#[cfg(test)]
impl ExternalEnd {
    /// The end of `test`, with nothing to settle.
    pub(super) fn bare() -> Self {
        Self {
            domain: None,
            drains: Drains::default(),
            name: "test".into(),
            frame: None,
            denials: None,
        }
    }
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
    pub(super) fn new(kind: StageKind, held: Option<HeldEdge>, sender: StageSender) -> Self {
        Self {
            kind,
            held,
            sender,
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

    pub(super) fn external(&self) -> Option<&LiveExternal> {
        match &self.kind {
            StageKind::External(e) => Some(e),
            StageKind::Thread(_) => None,
        }
    }

    /// Start the sentinel once. With `cut`, mark the edge dead before it
    /// snapshots pending bytes so the sink's post-write check covers that race.
    ///
    /// # Errors
    /// The system refused the sentinel its thread.
    pub(super) fn listen(&self, cut: bool) -> std::io::Result<()> {
        if let Some(held) = &self.held {
            if cut {
                held.edge.mark_dead();
            }
            if !held.listening.get() {
                sentinel::listen(&held.reader, self.sender.clone())?;
                held.listening.set(true);
            }
        }
        Ok(())
    }

    /// Reap only after the live slot is cleared and can no longer signal this
    /// PID. A group handle keeps its leader unreaped. What a confined stage
    /// left in its group ends here, as a private pid namespace would have ended
    /// it; what a guest's domain holds is the session's to adopt.
    pub(super) fn file_external_end(self, outcome: WaitOutcome) -> StageEnd {
        let Self {
            held, kind, sent, ..
        } = self;
        let StageKind::External(LiveExternal {
            watch,
            payload,
            terminal,
            run_output,
            end,
        }) = kind
        else {
            panic!("Event::Ended named a stage that was not spawned as an external");
        };
        // A torn-down child may die before the group it made, or have left it.
        #[cfg(unix)]
        if sent.is_some() {
            watch.leader_group().kill();
        }
        if let Ok(watch) = Arc::try_unwrap(watch) {
            let _ = watch.reap();
        }
        if let (Some(group), None) = (payload, &end.domain) {
            group.kill();
        }
        terminal.reclaim(outcome.death());
        drop(held);
        let abandoned = run_output
            && sent.is_none()
            && outcome.failure().is_some()
            && crate::io::stdout_abandoned();
        StageEnd::External {
            end,
            outcome,
            sent,
            abandoned,
        }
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
    fn test_external(sender: StageSender, watch: Arc<Watch>, payload: Option<GroupHandle>) -> Self {
        Self::new(
            StageKind::External(LiveExternal {
                watch,
                payload,
                terminal: TerminalGuard::default(),
                run_output: false,
                end: ExternalEnd::bare(),
            }),
            None,
            sender,
        )
    }

    #[cfg(test)]
    pub(super) fn for_test(sender: StageSender, child: crate::process::ChildHandle) -> Self {
        let watch = sender.watch(child);
        Self::test_external(sender, watch, None)
    }

    /// Use a synthetic return event and a real scope for cancellation checks.
    #[cfg(test)]
    pub(super) fn fake_thread_for_step_test(sender: StageSender) -> (Self, Scope) {
        let (stage, scope) = ThreadStage::fake();
        (Self::new(StageKind::Thread(stage), None, sender), scope)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn cut_kills_a_wrapped_stages_payload_group() {
        let scope = crate::process::SessionScope::default().child();
        let (tx, ended) = std::sync::mpsc::channel();
        let sleeper = |name: &'static str| {
            let mut launch = crate::process::Launch::new("/bin/sleep");
            launch.arg("30");
            let placement = crate::process::Placement::NewSession;
            let child = launch.spawn(placement, &scope).expect("spawn sleep").child;
            Arc::new(child.into_watch(tx.clone(), move |outcome| (name, outcome)))
        };
        let (wrapper, payload) = (sleeper("wrapper"), sleeper("payload"));
        let sender = StageSender {
            ix: 0,
            tx: std::sync::mpsc::channel().0,
        };
        let payload = GroupHandle::led_by(payload);
        let mut handle = StageHandle::test_external(sender, wrapper, Some(payload));

        handle.cut();
        assert_eq!(handle.sent, Some(CancelCause::ReaderGone));
        let mut killed = [(); 2].map(|()| {
            let (name, outcome) = ended
                .recv_timeout(Duration::from_secs(5))
                .expect("the cut kills both groups");
            let kill = crate::process::Signal::new(libc::SIGKILL);
            assert_eq!(outcome, WaitOutcome::Signaled(kill), "{name}");
            name
        });
        killed.sort_unstable();
        assert_eq!(killed, ["payload", "wrapper"]);
    }
}
