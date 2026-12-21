//! First-failure publication and cancellation.

use std::sync::Mutex;

use super::{CancelCause, RootCause, ScopeNode, SessionScope};
use crate::sync::LockExt as _;

/// Failure publication cancels any previously bound scope under the same lock.
pub struct FirstFailure<T>(Mutex<Latched<T>>);

struct Latched<T> {
    cause: Option<T>,
    life: Option<BoundLife>,
}

enum BoundLife {
    Node(ScopeNode),
    Root(SessionScope),
}

impl BoundLife {
    fn cancel(self) {
        match self {
            Self::Node(life) => life.cancel(CancelCause::Cancelled),
            Self::Root(root) => root.cancel(RootCause::Cancelled),
        }
    }
}

impl<T> Default for FirstFailure<T> {
    fn default() -> Self {
        Self(Mutex::new(Latched {
            cause: None,
            life: None,
        }))
    }
}

impl<T> FirstFailure<T> {
    /// End `life` when this latches, at once if it has.
    pub fn bind(&self, life: ScopeNode) {
        self.bind_life(BoundLife::Node(life));
    }

    /// End the session at its root when this latches, at once if it has.
    pub fn bind_root(&self, root: &SessionScope) {
        self.bind_life(BoundLife::Root(root.clone()));
    }

    fn bind_life(&self, life: BoundLife) {
        let mut latched = self.0.lock_ignore_poison();
        debug_assert!(latched.life.is_none(), "one failure, one life");
        if latched.cause.is_some() {
            life.cancel();
        } else {
            latched.life = Some(life);
        }
    }
}

impl<T: Clone> FirstFailure<T> {
    /// The first failure, if recorded.
    pub fn cause(&self) -> Option<T> {
        self.0.lock_ignore_poison().cause.clone()
    }

    /// Cancel the bound scope and return the first recorded failure.
    pub fn latch(&self, cause: T) -> T {
        let mut latched = self.0.lock_ignore_poison();
        if let Some(life) = latched.life.take() {
            life.cancel();
        }
        latched.cause.get_or_insert(cause).clone()
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;

    #[test]
    fn the_first_cause_stands() {
        let failure = FirstFailure::<&str>::default();
        assert_eq!(failure.cause(), None);
        assert_eq!(failure.latch("first"), "first");
        assert_eq!(failure.latch("second"), "first");
        assert_eq!(failure.cause(), Some("first"));
    }

    #[test]
    fn latching_ends_the_bound_life() {
        let failure = FirstFailure::default();
        let life = SessionScope::default().child();
        failure.bind(life.clone());
        assert!(!life.is_cancelled());
        failure.latch(());
        assert_eq!(life.cause(), Some(CancelCause::Cancelled));
    }

    #[test]
    fn a_life_bound_after_the_latch_ends_at_once() {
        let failure = FirstFailure::default();
        failure.latch(());
        let life = SessionScope::default().child();
        failure.bind(life.clone());
        assert_eq!(life.cause(), Some(CancelCause::Cancelled));
    }

    #[test]
    fn latching_ends_the_bound_root_and_its_descendants() {
        let failure = FirstFailure::default();
        let root = SessionScope::default();
        let child = root.child();
        failure.bind_root(&root);
        assert!(!root.is_cancelled());

        failure.latch(());
        assert_eq!(root.cause(), Some(CancelCause::Cancelled));
        assert_eq!(child.cause(), Some(CancelCause::Cancelled));
        assert_eq!(root.child().cause(), Some(CancelCause::Cancelled));
    }

    #[test]
    fn a_root_bound_after_the_latch_ends_at_once() {
        let failure = FirstFailure::default();
        failure.latch(());
        let root = SessionScope::default();
        failure.bind_root(&root);
        assert_eq!(root.cause(), Some(CancelCause::Cancelled));
    }
}
