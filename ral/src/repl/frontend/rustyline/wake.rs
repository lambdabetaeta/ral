//! Ends rustyline's read, which nothing but a SIGINT cuts short.

use ral_core::process::{Ambient, AmbientForward, forward_ambient};
use ral_core::sync::LockExt as _;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A root cause strikes the reading thread every 20 ms until the editor is
/// dropped: a strike that falls before rustyline's handler, or between a redraw
/// and the wait for a key, is lost.
pub(super) struct Wake {
    /// The reading thread's `pthread_t`.  The callback holds it weakly and ends
    /// when it is gone, so it is declared before `_causes`, whose drop waits for
    /// the callback.
    reader: Arc<Mutex<Option<usize>>>,
    _causes: AmbientForward,
}

impl Wake {
    pub(super) fn new() -> std::io::Result<Self> {
        let reader = Arc::new(Mutex::new(None));
        let struck = Arc::downgrade(&reader);
        let causes = forward_ambient(move |ambient| {
            while let (Ambient::Root(_), Some(reader)) = (ambient, struck.upgrade()) {
                // Held across the kill: a registered thread is inside `reading`.
                let registered = reader.lock_ignore_poison();
                if let Some(thread) = *registered {
                    // SAFETY: a registered thread is alive.
                    unsafe { libc::pthread_kill(thread as libc::pthread_t, libc::SIGINT) };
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
