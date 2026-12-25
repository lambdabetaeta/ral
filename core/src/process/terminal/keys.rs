//! Terminal signals reported by a foreground group.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use crate::process::Signal;
use crate::process::cancel::{CancelCause, ScopeNode};
use crate::process::signal::terminal_cancel_cause;

/// Hears the keys of one loan. An anchor's reader shares it with the guard.
#[derive(Clone, Debug)]
pub(crate) struct Ear {
    home: ScopeNode,
    /// The strongest cause already delivered to the foreground group, encoded.
    reported: Arc<AtomicU8>,
}

impl Ear {
    pub(super) fn new(home: ScopeNode) -> Self {
        Self {
            home,
            reported: Arc::default(),
        }
    }

    /// Report the cause before striking: who sees the strike must know that the
    /// group has had its signal.
    pub(crate) fn hear(&self, signal: Signal) {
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
        let home = crate::process::SessionScope::new().child();
        let ear = Ear::new(home.clone());
        assert_eq!(ear.reported_cause(), None);
        ear.hear(Signal::new(libc::SIGTERM));
        assert_eq!(home.cause(), None);
        assert_eq!(ear.reported_cause(), None);
        ear.hear(Signal::new(libc::SIGINT));
        assert_eq!(home.cause(), Some(CancelCause::Interrupted));
        assert_eq!(ear.reported_cause(), Some(CancelCause::Interrupted));
        ear.hear(Signal::new(libc::SIGQUIT));
        ear.hear(Signal::new(libc::SIGINT));
        assert_eq!(home.cause(), Some(CancelCause::Aborted));
        assert_eq!(ear.reported_cause(), Some(CancelCause::Aborted));
    }

    #[cfg(windows)]
    #[test]
    fn a_console_death_reports_no_cancellation() {
        let home = crate::process::SessionScope::new().child();
        let ear = Ear::new(home.clone());
        ear.hear(Signal::new(
            windows_sys::Win32::Foundation::STATUS_CONTROL_C_EXIT,
        ));
        assert_eq!(home.cause(), None);
        assert_eq!(ear.reported_cause(), None);
    }
}
