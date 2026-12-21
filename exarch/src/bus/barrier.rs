//! The fleet's activity barrier: an agent takes up each item under a lease,
//! and a hold is granted only while no lease is out.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The count of leases out, or `HELD`.
const HELD: usize = usize::MAX;

#[derive(Debug, Default)]
pub(crate) struct Barrier(AtomicUsize);

/// One agent's taking up of one item; no hold is granted while it lives.
#[must_use]
pub(crate) struct Activity(Arc<Barrier>);

/// While it lives, no agent takes up an item: no exchange or command runs and no
/// engine is dialled. An open job stays open and may settle.
#[derive(Debug)]
#[must_use = "the hold ends when it is dropped"]
pub struct Hold(Arc<Barrier>);

impl Barrier {
    /// `None` while held.
    pub(crate) fn lease(self: &Arc<Self>) -> Option<Activity> {
        self.0
            .try_update(Ordering::AcqRel, Ordering::Acquire, |out| {
                out.checked_add(1).filter(|out| *out != HELD)
            })
            .ok()
            .map(|_| Activity(Arc::clone(self)))
    }

    /// `None` while any lease is out, or another hold lives.
    pub(crate) fn try_hold(self: &Arc<Self>) -> Option<Hold> {
        self.0
            .compare_exchange(0, HELD, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Hold(Arc::clone(self)))
    }

    #[cfg(test)]
    pub(crate) fn is_held(&self) -> bool {
        self.0.load(Ordering::Acquire) == HELD
    }
}

impl Drop for Activity {
    fn drop(&mut self) {
        let out = self.0.0.fetch_sub(1, Ordering::AcqRel);
        debug_assert!(out != 0 && out != HELD, "a lease outlived its count");
    }
}

impl Hold {
    pub(crate) fn belongs_to(&self, barrier: &Arc<Barrier>) -> bool {
        Arc::ptr_eq(&self.0, barrier)
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        // Seen at the next `PARK_POLL`: waking parked owners needs the registry above `bus`.
        let was = self.0.0.swap(0, Ordering::AcqRel);
        debug_assert_eq!(was, HELD, "a hold outlived its mark");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hold_is_granted_only_while_no_lease_is_out_and_shuts_out_leases() {
        let barrier = Arc::new(Barrier::default());
        let lease = barrier.lease().expect("an open barrier leases");
        assert!(barrier.try_hold().is_none());
        drop(lease);
        let hold = barrier.try_hold().expect("no lease is out");
        assert!(barrier.is_held());
        assert!(barrier.lease().is_none());
        assert!(barrier.try_hold().is_none());
        drop(hold);
        assert!(!barrier.is_held());
        assert!(barrier.lease().is_some());
    }
}
