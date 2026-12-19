//! Terminal signals reported by a foreground child.

use crate::process::Signal;
use crate::process::cancel::{CancelCause, ScopeNode};
use crate::process::signal::terminal_cancel_cause;

pub(super) struct TerminalCancellation {
    home: ScopeNode,
    reported_cause: Option<CancelCause>,
}

impl TerminalCancellation {
    pub(super) fn new(home: ScopeNode) -> Self {
        Self {
            home,
            reported_cause: None,
        }
    }

    /// Remember the strongest cause already delivered to the foreground group.
    pub(super) fn hear(&mut self, signal: Signal) {
        if let Some(cause) = terminal_cancel_cause(signal) {
            self.reported_cause = self.reported_cause.max(Some(cause));
            self.home.cancel(cause);
        }
    }

    pub(super) fn reported_cause(&self) -> Option<CancelCause> {
        self.reported_cause
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_terminal_signal_cancels_the_run_and_keeps_the_strongest_cause() {
        let home = crate::process::SessionScope::new().child();
        let mut cancellation = TerminalCancellation::new(home.clone());
        assert_eq!(cancellation.reported_cause(), None);
        cancellation.hear(Signal::new(libc::SIGTERM));
        assert_eq!(home.cause(), None);
        assert_eq!(cancellation.reported_cause(), None);
        cancellation.hear(Signal::new(libc::SIGINT));
        assert_eq!(home.cause(), Some(CancelCause::Interrupted));
        assert_eq!(
            cancellation.reported_cause(),
            Some(CancelCause::Interrupted)
        );
        cancellation.hear(Signal::new(libc::SIGQUIT));
        cancellation.hear(Signal::new(libc::SIGINT));
        assert_eq!(home.cause(), Some(CancelCause::Aborted));
        assert_eq!(cancellation.reported_cause(), Some(CancelCause::Aborted));
    }

    #[cfg(windows)]
    #[test]
    fn a_console_death_reports_no_cancellation() {
        let home = crate::process::SessionScope::new().child();
        let mut cancellation = TerminalCancellation::new(home.clone());
        cancellation.hear(Signal::new(
            windows_sys::Win32::Foundation::STATUS_CONTROL_C_EXIT,
        ));
        assert_eq!(home.cause(), None);
        assert_eq!(cancellation.reported_cause(), None);
    }
}
