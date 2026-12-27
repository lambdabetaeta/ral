//! First-failure publication and cancellation.

use std::sync::Mutex;

use super::{RootCause, SessionScope};
use crate::sync::LockExt as _;

/// Failure publication cancels any previously bound session under the same lock.
pub struct FirstFailure<T>(Mutex<Latched<T>>);

struct Latched<T> {
    cause: Option<T>,
    root: Option<SessionScope>,
}

impl<T> Default for FirstFailure<T> {
    fn default() -> Self {
        Self(Mutex::new(Latched {
            cause: None,
            root: None,
        }))
    }
}

impl<T> FirstFailure<T> {
    /// End the session at its root when this latches, at once if it has.
    pub fn bind_root(&self, root: &SessionScope) {
        let mut latched = self.0.lock_ignore_poison();
        debug_assert!(latched.root.is_none(), "one failure, one session");
        if latched.cause.is_some() {
            root.cancel(RootCause::Cancelled);
        } else {
            latched.root = Some(root.clone());
        }
    }
}

impl<T: Clone> FirstFailure<T> {
    /// The first failure, if recorded.
    pub fn cause(&self) -> Option<T> {
        self.0.lock_ignore_poison().cause.clone()
    }

    /// Cancel the bound session and return the first recorded failure.
    pub fn latch(&self, cause: T) -> T {
        let mut latched = self.0.lock_ignore_poison();
        if let Some(root) = latched.root.take() {
            root.cancel(RootCause::Cancelled);
        }
        latched.cause.get_or_insert(cause).clone()
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::process::CancelCause;

    #[test]
    fn the_first_cause_stands() {
        let failure = FirstFailure::<&str>::default();
        assert_eq!(failure.cause(), None);
        assert_eq!(failure.latch("first"), "first");
        assert_eq!(failure.latch("second"), "first");
        assert_eq!(failure.cause(), Some("first"));
    }

    /// Bound before the latch or after it.
    #[test]
    fn latching_ends_the_bound_session() {
        for bound_first in [true, false] {
            let (root, failure) = (SessionScope::default(), FirstFailure::default());
            if bound_first {
                failure.bind_root(&root);
                assert!(!root.is_cancelled());
            }
            failure.latch(());
            if !bound_first {
                failure.bind_root(&root);
            }
            assert_eq!(root.child().cause(), Some(CancelCause::Cancelled));
        }
    }
}
