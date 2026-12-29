//! Windows console events interrupt the run. The batch handler exits on the
//! third delivery; only an owning scope's teardown sends Ctrl-Break to its group.

use crate::fact::FailureCode as _;
use std::sync::atomic::Ordering;

use super::ESCALATION;
use crate::process::cancel::{CancelCause, request_interrupt};
use crate::process::outcome::Signal;

// ── Signal handler installation ────────────────────────────────────────────

/// # Errors
/// None: the console handler's refusal is left to the default disposition.
#[allow(clippy::unnecessary_wraps, reason = "Unix's can fail")]
pub fn install_handlers() -> std::io::Result<()> {
    // Windows invokes handlers newest first; exarch's later handler claims Ctrl-C.
    let _ = ctrlc::set_handler(|| {
        if ESCALATION.fetch_add(1, Ordering::Relaxed) >= 2 {
            // Skip CRT atexit hooks, which can deadlock on locks held by the main thread.
            unsafe {
                windows_sys::Win32::System::Threading::ExitProcess(u32::from(
                    CancelCause::Interrupted.failure_code().get(),
                ));
            }
        }
        request_interrupt();
    });
    Ok(())
}

/// Install the interactive handler without escalation. The editor handles idle
/// Ctrl-C; the host forwards interrupts to a running command.
pub fn install_interrupt_handler() {
    let _ = ctrlc::set_handler(request_interrupt);
}

/// The death status a console event leaves, Ctrl-C's and Ctrl-Break's alike.
const CONSOLE_EVENT: Signal = Signal::new(windows_sys::Win32::Foundation::STATUS_CONTROL_C_EXIT);

/// The status ral's kill leaves.
pub(crate) const KILL: Signal = Signal::new(crate::process::outcome::KILL_EXIT_CODE);

/// The console exit status attributed to graceful group teardown.
pub(crate) fn signal_before_kill(cause: CancelCause) -> Option<Signal> {
    match cause {
        CancelCause::Interrupted
        | CancelCause::Cancelled
        | CancelCause::TimedOut
        | CancelCause::Terminated => Some(CONSOLE_EVENT),
        CancelCause::ReaderGone | CancelCause::Aborted => None,
    }
}

/// The console delivers Ctrl-C to ral directly.
pub(crate) fn terminal_cancel_cause(_signal: Signal) -> Option<CancelCause> {
    None
}

/// The death status a console's Ctrl-C leaves, standing for the interrupt.
pub(crate) fn terminal_cancel_signal(cause: CancelCause) -> Option<Signal> {
    (cause == CancelCause::Interrupted).then_some(CONSOLE_EVENT)
}
