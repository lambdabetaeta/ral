//! What a session worker surfaces, told to the host that outlives its run.

use crate::process::Scope;
use crate::shell::runtime::{DoneEvent, EventSink, SessionHost, Surfaced};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Cap on what one worker surfaces: past it one [`Surfaced::Overflow`]
/// marker is told and further events drop.
const WORKER_SURFACE_CAP: usize = 4096;

/// The surface of a worker that can outlive the run: each event goes to the
/// [`SessionHost`] as it happens.
pub(crate) struct WorkerSurface {
    told: AtomicUsize,
    session: Arc<dyn SessionHost>,
}

impl WorkerSurface {
    pub(crate) fn new(session: Arc<dyn SessionHost>) -> Self {
        Self {
            told: AtomicUsize::new(0),
            session,
        }
    }

    /// Tell the worker's end, once its terminal state is published.
    pub(crate) fn done(&self, scope: &Scope, done: DoneEvent) {
        self.tell(scope, Surfaced::Done(done));
    }

    fn tell(&self, scope: &Scope, ev: Surfaced) {
        let _ = self.session.deliver(scope, vec![ev]);
    }
}

impl EventSink for WorkerSurface {
    fn emit(&self, ev: Surfaced, scope: &Scope) {
        match self.told.fetch_add(1, Ordering::Relaxed) {
            n if n < WORKER_SURFACE_CAP => self.tell(scope, ev),
            WORKER_SURFACE_CAP => self.tell(scope, Surfaced::Overflow),
            _ => {}
        }
    }
}
