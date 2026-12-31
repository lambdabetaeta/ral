//! What a session worker surfaces, told to the host that outlives its run.

use crate::process::Scope;
use crate::shell::runtime::{EventSink, SessionHost, Surfaced};
use std::sync::Arc;

/// The surface of a worker that can outlive the run: each event goes to the
/// [`SessionHost`] as it happens.
pub(crate) struct WorkerSurface(pub(crate) Arc<dyn SessionHost>);

impl EventSink for WorkerSurface {
    fn emit(&self, ev: Surfaced, scope: &Scope) {
        let _ = self.0.deliver(scope, vec![ev]);
    }
}
