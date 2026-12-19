//! Interior pipeline edge state shared by its writer and collector.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Marked dead when the reader stage ends outside teardown.
/// A writer checks for a dead edge after each write attempt.
pub struct Edge {
    dead: AtomicBool,
}

impl Edge {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            dead: AtomicBool::new(false),
        })
    }

    pub(crate) fn is_dead(&self) -> bool {
        self.dead.load(Ordering::SeqCst)
    }

    pub(crate) fn mark_dead(&self) {
        self.dead.store(true, Ordering::SeqCst);
    }
}
