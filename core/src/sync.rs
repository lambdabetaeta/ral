//! Poison recovery for mutexes, read-write locks and condition variables.
//!
//! A mutex with a single possible holder uses `try_lock` to detect re-entry:
//! `WouldBlock` means the current thread already holds the guard.

use std::fmt;
use std::io;

mod site;

use self::site::Silent;
use crate::site::site;

/// Mutex acquisition with explicit poison handling.
///
/// Recover only when no unwind point can leave a guarded invariant broken.
/// Use [`Self::lock_strict`] if unwinding can leave a partial update.
pub trait LockExt<T> {
    fn lock_ignore_poison(&self) -> std::sync::MutexGuard<'_, T>;

    /// Consume the mutex and return its value even if it is poisoned.
    fn into_inner_ignore_poison(self) -> T;

    /// Acquire the lock only if it is unpoisoned. A panic may leave guarded
    /// state inconsistent with an external resource, such as the socket stream.
    ///
    /// # Errors
    /// [`PoisonedLock`] where a prior holder panicked.
    fn lock_strict(&self) -> Result<std::sync::MutexGuard<'_, T>, PoisonedLock>;
}

/// A poisoned lock whose invariant may be broken.
#[derive(Debug)]
pub struct PoisonedLock;

impl fmt::Display for PoisonedLock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a thread panicked while holding this lock, so the state it guards may be torn")
    }
}

impl std::error::Error for PoisonedLock {}

impl From<PoisonedLock> for io::Error {
    fn from(torn: PoisonedLock) -> Self {
        Self::other(torn)
    }
}

impl<T> LockExt<T> for std::sync::Mutex<T> {
    fn lock_ignore_poison(&self) -> std::sync::MutexGuard<'_, T> {
        site!(Silent::IgnorePoison, self => lock())
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn into_inner_ignore_poison(self) -> T {
        site!(Silent::IgnorePoison, self => into_inner())
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn lock_strict(&self) -> Result<std::sync::MutexGuard<'_, T>, PoisonedLock> {
        site!(Silent::KeepPoison, self => lock()).map_err(|_| PoisonedLock)
    }
}

/// Poison recovery for an `RwLock`. Guarded updates must preserve invariants
/// across unwinding, as with [`LockExt`].
pub trait RwLockExt<T> {
    fn read_ignore_poison(&self) -> std::sync::RwLockReadGuard<'_, T>;
    fn write_ignore_poison(&self) -> std::sync::RwLockWriteGuard<'_, T>;
}

impl<T> RwLockExt<T> for std::sync::RwLock<T> {
    fn read_ignore_poison(&self) -> std::sync::RwLockReadGuard<'_, T> {
        site!(Silent::IgnorePoison, self => read())
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write_ignore_poison(&self) -> std::sync::RwLockWriteGuard<'_, T> {
        site!(Silent::IgnorePoison, self => write())
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Apply [`LockExt`]'s recovery rule when a condition variable reacquires the
/// mutex. Timed waits still return their timeout status.
pub trait CondvarExt {
    fn wait_ignore_poison<'a, T>(
        &self,
        guard: std::sync::MutexGuard<'a, T>,
    ) -> std::sync::MutexGuard<'a, T>;

    fn wait_timeout_ignore_poison<'a, T>(
        &self,
        guard: std::sync::MutexGuard<'a, T>,
        dur: std::time::Duration,
    ) -> (std::sync::MutexGuard<'a, T>, std::sync::WaitTimeoutResult);

    fn wait_while_ignore_poison<'a, T>(
        &self,
        guard: std::sync::MutexGuard<'a, T>,
        condition: impl FnMut(&mut T) -> bool,
    ) -> std::sync::MutexGuard<'a, T>;
}

impl CondvarExt for std::sync::Condvar {
    fn wait_ignore_poison<'a, T>(
        &self,
        guard: std::sync::MutexGuard<'a, T>,
    ) -> std::sync::MutexGuard<'a, T> {
        site!(Silent::IgnorePoison, self => wait(guard))
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn wait_timeout_ignore_poison<'a, T>(
        &self,
        guard: std::sync::MutexGuard<'a, T>,
        dur: std::time::Duration,
    ) -> (std::sync::MutexGuard<'a, T>, std::sync::WaitTimeoutResult) {
        site!(Silent::IgnorePoison, self => wait_timeout(guard, dur))
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn wait_while_ignore_poison<'a, T>(
        &self,
        guard: std::sync::MutexGuard<'a, T>,
        condition: impl FnMut(&mut T) -> bool,
    ) -> std::sync::MutexGuard<'a, T> {
        site!(Silent::IgnorePoison, self => wait_while(guard, condition))
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// A mutex some thread panicked under, holding its guard.
    fn poisoned() -> Arc<Mutex<u8>> {
        let lock = Arc::new(Mutex::new(1));
        let holder = Arc::clone(&lock);
        let joined = std::thread::spawn(move || {
            let _guard = holder.lock_ignore_poison();
            panic!("a holder panics under the lock");
        })
        .join();
        assert!(joined.is_err());
        lock
    }

    #[test]
    fn strict_keeps_the_poison_that_the_other_policy_recovers() {
        let lock = poisoned();
        assert!(lock.lock_strict().is_err());
        assert_eq!(*lock.lock_ignore_poison(), 1);
    }
}
