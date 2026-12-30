//! Signal handling: what each signal asks, the handlers, dispositions and the
//! signals a teardown sends.
//!
//! Handlers raise ambient causes without touching a scope.  The third signal
//! that ends the process exits at once.

use std::io;
use std::sync::atomic::{AtomicU8, Ordering};

use super::cancel::{Ambient, CancelCause, ENDING, ScopeNode, until_a_signal};
use super::outcome::Signal;
use crate::fact::FailureCode as _;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::{Disposition, install};
#[cfg(unix)]
pub(crate) use unix::{KILL, reset_child_signals, signal_before_kill, terminal_cancel_cause};
#[cfg(unix)]
pub(crate) use unix::{catch, cut_system_call, ignored};
#[cfg(unix)]
use unix::{exit_now, take_over, terminal_cancel_signal};
#[cfg(unix)]
pub(in crate::process) use unix::{send, set};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{KILL, signal_before_kill, terminal_cancel_cause};
#[cfg(windows)]
use windows::{exit_now, take_over, terminal_cancel_signal};

/// What to do with a signal that this process was started ignoring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IfIgnored {
    Leave,
    Hear,
}

/// Take over this system's signals; the third of those that ask one of `ending`
/// exits at once.  The scope is older than the first handler, so any signal
/// since then stops it.
///
/// # Errors
/// A thread of ral's could not be started, or a handler was refused.
pub fn hear_signals(ending: &[Ambient], ignored: IfIgnored) -> io::Result<ScopeNode> {
    let scope = until_a_signal();
    crate::io::start_watcher()?;
    #[cfg(unix)]
    super::reaper::ensure_installed()?;
    ENDS.store(ends(ending), Ordering::Relaxed);
    take_over(ignored)?;
    Ok(scope)
}

/// The causes that end this process, one bit for each.
static ENDS: AtomicU8 = AtomicU8::new(0);

fn ends(ending: &[Ambient]) -> u8 {
    (ending.iter()).fold(0, |bits, asked| bits | 1 << asked.cause() as u8)
}

/// Deliveries of the signals in [`ENDS`].
pub(super) static ESCALATION: AtomicU8 = AtomicU8::new(0);

/// What every handler does.  Async-signal-safe.
fn heard(asked: Ambient) {
    let cause = asked.cause();
    if ENDS.load(Ordering::Relaxed) & (1 << cause as u8) != 0 {
        if ESCALATION.fetch_add(1, Ordering::Relaxed) >= 2 {
            exit_now(cause.failure_code().get());
        }
        // So a script's Ctrl-C ends the process.
        ENDING.fetch_max(cause as u8, Ordering::Release);
    }
    asked.raise();
}

/// Signals that attribute a child's death to `cause` when it is in force.
pub(crate) fn signals_of(cause: CancelCause) -> impl Iterator<Item = Signal> {
    signal_before_kill(cause)
        .into_iter()
        .chain(terminal_cancel_signal(cause))
        .chain([KILL])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::cancel::{REQUEST_SERIAL, RootCause, clear_root_request};

    /// One delivery each, since the third counted one exits the test process.
    #[test]
    fn only_the_ending_signals_count() {
        let _serial = REQUEST_SERIAL.lock();
        let before = ENDS.load(Ordering::Relaxed);
        let [int, quit, term] = [
            Ambient::Interrupt,
            Ambient::Root(RootCause::Aborted),
            Ambient::Root(RootCause::Terminated),
        ];
        // ral's script and REPL, exarch, exarch's place keeper.
        let hosts: [&[Ambient]; 4] = [&[int, quit, term], &[term], &[quit, term], &[]];
        for ending in hosts {
            ENDS.store(ends(ending), Ordering::Relaxed);
            for asked in [int, quit, term] {
                clear_root_request();
                let scope = until_a_signal();
                heard(asked);
                let counted = ending.contains(&asked);
                let count = ESCALATION.load(Ordering::Relaxed);
                assert_eq!(count, u8::from(counted), "{asked:?} in {ending:?}");
                assert_eq!(scope.cause(), Some(asked.cause()));
                // What ends the process stands for every later scope.
                let stands = counted || asked != int;
                let later = until_a_signal().cause();
                assert_eq!(later, stands.then(|| asked.cause()), "{ending:?}");
            }
        }
        clear_root_request();
        ENDS.store(before, Ordering::Relaxed);
    }
}
