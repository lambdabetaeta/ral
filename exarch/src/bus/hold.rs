//! A hold on the whole run: while one lives, no agent takes up an item.

use super::run::Run;
use std::sync::Arc;

/// While it lives, no agent takes up an item: no exchange or command runs and no
/// engine is dialled. An open job stays open and may settle.
#[derive(Debug)]
#[must_use = "the hold ends when it is dropped"]
pub struct Hold(Arc<Run>);

impl Run {
    /// `None` while any agent has an item in hand, or another hold lives.
    pub(crate) fn try_hold(self: &Arc<Self>) -> Option<Hold> {
        let mut guard = self.lock().ok()?;
        if guard.held || guard.desks.values().any(|desk| desk.active) {
            return None;
        }
        guard.held = true;
        drop(guard);
        Some(Hold(Arc::clone(self)))
    }
}

impl Hold {
    pub(crate) fn belongs_to(&self, run: &Arc<Run>) -> bool {
        Arc::ptr_eq(&self.0, run)
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.0.lock() {
            guard.held = false;
        }
    }
}
