//! Deferred delivery of a worker's structured events.

use crate::process::Scope;
use crate::shell::runtime::{DoneEvent, EventSink, SessionHost, Surfaced};
use crate::sync::LockExt as _;
use std::sync::{Arc, Mutex};

/// Cap on a worker's deferred surface: past it one [`Surfaced::Overflow`]
/// marker is recorded and further events drop.
const DEFERRED_SURFACE_CAP: usize = 4096;

/// A bounded buffer for workers that can outlive the run. Flush to the session's
/// [`SessionHost`] after publishing the worker's terminal state.
pub(crate) struct DeferredSurface {
    buf: Mutex<Vec<Surfaced>>,
    session: Arc<dyn SessionHost>,
}

impl DeferredSurface {
    pub(crate) fn new(session: Arc<dyn SessionHost>) -> Self {
        Self {
            buf: Mutex::default(),
            session,
        }
    }

    /// Deliver the buffer plus a final [`DoneEvent`] as one batch.
    pub(crate) fn flush(&self, scope: &Scope, done: DoneEvent) {
        let mut batch = std::mem::take(&mut *self.buf.lock_ignore_poison());
        batch.push(Surfaced::Done(done));
        let _ = self.session.deliver(scope, batch);
    }
}

impl EventSink for DeferredSurface {
    fn emit(&self, ev: Surfaced, _: &Scope) {
        let mut buf = self.buf.lock_ignore_poison();
        if buf.len() < DEFERRED_SURFACE_CAP {
            buf.push(ev);
        } else if buf.len() == DEFERRED_SURFACE_CAP {
            buf.push(Surfaced::Overflow);
        }
    }
}
