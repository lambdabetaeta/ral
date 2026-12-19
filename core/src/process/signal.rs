//! Signal handling: the platform handlers, dispositions, the escalation ladder
//! and the signals a teardown sends.
//!
//! Handlers raise ambient causes without touching a scope. A separate count
//! of shutdown deliveries forces exit on the third.

use std::sync::atomic::{AtomicU8, Ordering};

use super::cancel::CancelCause;
use super::outcome::Signal;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::catch;
#[cfg(target_os = "linux")]
pub(crate) use unix::ignored;
#[cfg(unix)]
use unix::terminal_cancel_signal;
#[cfg(unix)]
pub use unix::{Disposition, install, install_handlers};
#[cfg(unix)]
pub(crate) use unix::{KILL, reset_child_signals, signal_before_kill, terminal_cancel_cause};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::terminal_cancel_signal;
#[cfg(windows)]
pub(crate) use windows::{KILL, signal_before_kill, terminal_cancel_cause};
#[cfg(windows)]
pub use windows::{install_handlers, install_interrupt_handler};

/// Signals that attribute a child's death to `cause` when it is in force.
pub(crate) fn signals_of(cause: CancelCause) -> impl Iterator<Item = Signal> {
    signal_before_kill(cause)
        .into_iter()
        .chain(terminal_cancel_signal(cause))
        .chain([KILL])
}

// ── Escalation ladder ──────────────────────────────────────────────────────

/// Shutdown signals delivered since the last [`clear`]; the third forces
/// exit in the platform handler independently of cause delivery.
pub(crate) static ESCALATION: AtomicU8 = AtomicU8::new(0);

/// Reset the escalation ladder at an acknowledgment boundary — the REPL
/// prompt, a Ctrl-C the line editor absorbed.
///
/// A signal already handled cooperatively thus does not creep the next one
/// toward the force-exit.
pub fn clear() {
    ESCALATION.store(0, Ordering::Relaxed);
}

/// True once a termination signal has landed since the last [`clear`].
///
/// Observability only — nothing gates delivery on it; the tests assert that a
/// cancel path did, or deliberately did not, engage the ladder.
pub fn escalation_pending() -> bool {
    ESCALATION.load(Ordering::Relaxed) >= 1
}
