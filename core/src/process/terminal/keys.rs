//! Terminal signals that reached a child's group.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use crate::process::Signal;
use crate::process::cancel::{CancelCause, ScopeNode};
use crate::process::signal::terminal_cancel_cause;

/// Tracks interrupt keys for a terminal loan.
/// The anchor reader shares it with the terminal guard.
#[derive(Clone, Debug)]
pub(crate) struct KeyWatcher {
    pub(super) home: ScopeNode,
    /// The strongest cause already delivered to the foreground group, encoded.
    reported: Arc<AtomicU8>,
}

impl KeyWatcher {
    pub(super) fn new(home: ScopeNode) -> Self {
        Self {
            home,
            reported: Arc::default(),
        }
    }

    /// Report the cause before striking: who sees the strike must know that the
    /// group has had its signal.
    pub(crate) fn hear(&self, signal: Signal) {
        // A pipeline's anchor catches a key that ral was started to ignore.
        #[cfg(unix)]
        if crate::process::signal::ignored(signal.number()) {
            return;
        }
        if let Some(cause) = terminal_cancel_cause(signal) {
            self.reported.fetch_max(cause as u8, Ordering::Release);
            self.home.cancel(cause);
        }
    }

    pub(super) fn reported_cause(&self) -> Option<CancelCause> {
        CancelCause::from_repr(self.reported.load(Ordering::Acquire))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_terminal_signal_cancels_the_run_and_keeps_the_strongest_cause() {
        crate::isolated!(
            a_terminal_signal_cancels_the_run_and_keeps_the_strongest_cause,
            keys_are_heard
        );
    }

    #[cfg(unix)]
    fn keys_are_heard() {
        let home = crate::process::SessionScope::new().child();
        let key_watcher = KeyWatcher::new(home.clone());
        assert_eq!(key_watcher.reported_cause(), None);
        key_watcher.hear(Signal::new(libc::SIGTERM));
        assert_eq!(home.cause(), None);
        assert_eq!(key_watcher.reported_cause(), None);
        key_watcher.hear(Signal::new(libc::SIGINT));
        assert_eq!(home.cause(), Some(CancelCause::Interrupted));
        assert_eq!(key_watcher.reported_cause(), Some(CancelCause::Interrupted));
        key_watcher.hear(Signal::new(libc::SIGQUIT));
        key_watcher.hear(Signal::new(libc::SIGINT));
        assert_eq!(home.cause(), Some(CancelCause::Aborted));
        assert_eq!(key_watcher.reported_cause(), Some(CancelCause::Aborted));
    }

    #[cfg(windows)]
    #[test]
    fn a_console_death_reports_no_cancellation() {
        let home = crate::process::SessionScope::new().child();
        let key_watcher = KeyWatcher::new(home.clone());
        key_watcher.hear(Signal::new(
            windows_sys::Win32::Foundation::STATUS_CONTROL_C_EXIT,
        ));
        assert_eq!(home.cause(), None);
        assert_eq!(key_watcher.reported_cause(), None);
    }
}
