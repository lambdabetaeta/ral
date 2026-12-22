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

    /// Bound before the latch or after it.
    #[test]
    fn latching_ends_the_bound_life() {
        for bound_first in [true, false] {
            let (node, root) = (SessionScope::default().child(), SessionScope::default());
            let (of_node, of_root) = (FirstFailure::default(), FirstFailure::default());
            let bind = || {
                of_node.bind(node.clone());
                of_root.bind_root(&root);
            };
            if bound_first {
                bind();
                assert!(!node.is_cancelled() && !root.is_cancelled());
            }
            of_node.latch(());
            of_root.latch(());
            if !bound_first {
                bind();
            }
            assert_eq!(node.cause(), Some(CancelCause::Cancelled));
            assert_eq!(root.child().cause(), Some(CancelCause::Cancelled));
        }
    }
}
