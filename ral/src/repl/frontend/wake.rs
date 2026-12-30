//! Ends a prompt's read: strikes the reading thread until the read is over.

use ral_core::process::{Ambient, AmbientForward, forward_ambient};
use ral_core::sync::LockExt as _;
use std::ffi::c_int;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A cause it heeds strikes the reading thread every 20 ms until this is
/// dropped: one strike may fall before the wait that it should end, and be lost.
pub(super) struct Wake {
    /// The reading thread's `pthread_t`.  The callback holds it weakly and ends
    /// when it is gone, so it is declared before `_causes`, whose drop waits for
    /// the callback.
    reader: Arc<Mutex<Option<usize>>>,
    _causes: AmbientForward,
}

impl Wake {
    pub(super) fn new(heeds: fn(Ambient) -> bool, strike: c_int) -> std::io::Result<Self> {
        let reader = Arc::new(Mutex::new(None));
        let struck = Arc::downgrade(&reader);
        let causes = forward_ambient(move |ambient| {
            while heeds(ambient)
                && let Some(reader) = struck.upgrade()
            {
                // Held across the kill: a registered thread is inside `reading`.
                let registered = reader.lock_ignore_poison();
                if let Some(thread) = *registered {
                    // SAFETY: a registered thread is alive.
                    unsafe { libc::pthread_kill(thread as libc::pthread_t, strike) };
                }
                drop(registered);
                drop(reader);
                std::thread::sleep(Duration::from_millis(20));
            }
        })?;
        Ok(Self {
            reader,
            _causes: causes,
        })
    }

    /// Run `read` on this thread, open to a strike.
    pub(super) fn reading<T>(&self, read: impl FnOnce() -> T) -> T {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "pthread_t is pointer-sized on the supported Unix targets"
        )]
        let thread = unsafe { libc::pthread_self() } as usize;
        *self.reader.lock_ignore_poison() = Some(thread);
        let read = read();
        *self.reader.lock_ignore_poison() = None;
        read
    }
}
