//! Windows console events raise what they ask; only an owning scope's teardown
//! sends Ctrl-Break to its group.

use std::io;

use windows_sys::Win32::Foundation::{FALSE, TRUE};
use windows_sys::Win32::System::Console::{
    CTRL_BREAK_EVENT, CTRL_C_EVENT, CTRL_CLOSE_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT,
    SetConsoleCtrlHandler,
};

use super::{IfIgnored, heard};
use crate::process::cancel::{Ambient, CancelCause, RootCause, TEARDOWN_GRACE};
use crate::process::outcome::Signal;

const SIGNALS: [(u32, Ambient); 5] = [
    (CTRL_C_EVENT, Ambient::Interrupt),
    (CTRL_BREAK_EVENT, Ambient::Interrupt),
    (CTRL_CLOSE_EVENT, Ambient::Root(RootCause::Terminated)),
    (CTRL_LOGOFF_EVENT, Ambient::Root(RootCause::Terminated)),
    (CTRL_SHUTDOWN_EVENT, Ambient::Root(RootCause::Terminated)),
];

/// Added twice, [`routine`] still runs once for an event: it answers `TRUE`.
pub(super) fn take_over(_: IfIgnored) -> io::Result<()> {
    // SAFETY: `routine` has `PHANDLER_ROUTINE`'s signature; `TRUE` adds it.
    match unsafe { SetConsoleCtrlHandler(Some(routine), TRUE) } {
        FALSE => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

extern "system" fn routine(event: u32) -> windows_sys::core::BOOL {
    let Some((_, asked)) = SIGNALS.into_iter().find(|&(number, _)| number == event) else {
        return FALSE;
    };
    heard(asked);
    // Windows ends the process as this returns from a close, logoff or shutdown.
    if matches!(asked, Ambient::Root(_)) {
        std::thread::sleep(2 * TEARDOWN_GRACE);
    }
    TRUE
}

pub(super) fn exit_now(code: u8) -> ! {
    // Skips CRT atexit hooks, which can deadlock on locks the main thread holds.
    // SAFETY: an integer argument.
    unsafe { windows_sys::Win32::System::Threading::ExitProcess(u32::from(code)) }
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
