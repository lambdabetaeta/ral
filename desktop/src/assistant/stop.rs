//! A conversation's stop switch.

use ral_core::process::{RootCause, SessionScope};

#[derive(Clone, Default)]
pub(crate) struct Stop(SessionScope);

impl Stop {
    /// Stop is irreversible.
    pub(crate) fn stop(&self) {
        self.0.cancel(RootCause::Cancelled);
    }

    pub(crate) fn is_stopped(&self) -> bool {
        self.0.is_cancelled()
    }
}
