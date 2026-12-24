//! Child exit status and cancellation attribution.

use super::cancel::CancelCause;
use crate::fact::{ExitCode, Failure, FailureCode as _};
use std::num::NonZeroU8;

/// Windows termination status (ASCII "RALK"). A matching ordinary exit code
/// is also attributed to cancellation when the corresponding cause is active.
#[cfg(windows)]
pub(crate) const KILL_EXIT_CODE: i32 = 0x5241_4c4b;

/// An OS signal number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Signal {
    number: i32,
}

impl Signal {
    pub const fn new(number: i32) -> Self {
        Self { number }
    }

    pub(crate) const fn number(self) -> i32 {
        self.number
    }

    /// The signal a shell status reports, if it names one this platform has.
    #[cfg(target_os = "linux")]
    pub(crate) fn of_status(code: i32) -> Option<Self> {
        code.checked_sub(128)
            .filter(|number| (1..=libc::SIGRTMAX()).contains(number))
            .map(Self::new)
    }
}

impl std::fmt::Display for Signal {
    /// `N (SIGNAME)` where the platform names it, else `N`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        #[cfg(unix)]
        if let Ok(named) = nix::sys::signal::Signal::try_from(self.number) {
            return write!(f, "{} ({named})", self.number);
        }
        write!(f, "{}", self.number)
    }
}

/// A process exit or signal death reported by the OS or the Linux supervisor.
/// The reaper resumes stopped children without posting an outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WaitOutcome {
    Exited(i32),
    #[cfg_attr(not(unix), allow(dead_code))]
    Signaled(Signal),
}

impl WaitOutcome {
    /// Classify an ended process's `ExitStatus`.
    #[cfg(any(windows, target_os = "linux"))]
    pub(crate) fn from_exit_status(status: std::process::ExitStatus) -> Self {
        #[cfg(unix)]
        if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
            return Self::Signaled(Signal::new(signal));
        }
        // Only a stop, which no ended process leaves, has neither.
        Self::Exited(status.code().unwrap_or(255))
    }

    #[cfg(all(test, unix))]
    pub(crate) fn is_success(self) -> bool {
        matches!(self, Self::Exited(0))
    }

    /// The signal this death was by.
    #[cfg(unix)]
    pub(crate) fn death(self) -> Option<Signal> {
        match self {
            Self::Signaled(signal) => Some(signal),
            Self::Exited(_) => None,
        }
    }

    /// Match the status of a console event or ral termination.
    #[cfg(windows)]
    pub(crate) fn death(self) -> Option<Signal> {
        use windows_sys::Win32::Foundation::STATUS_CONTROL_C_EXIT;
        match self {
            Self::Exited(code @ (KILL_EXIT_CODE | STATUS_CONTROL_C_EXIT)) => {
                Some(Signal::new(code))
            }
            _ => None,
        }
    }

    /// Attribute the death to `cause` only if its signal matches
    /// [`signals_of`](crate::process::signals_of).
    pub(crate) fn cancelled_by(self, cause: Option<CancelCause>) -> Option<CancelCause> {
        cause.filter(|&cause| {
            self.death()
                .is_some_and(|signal| crate::process::signals_of(cause).any(|of| of == signal))
        })
    }

    /// The failure this end is, read as reported: `None` for success.
    pub(crate) fn failure(self) -> Option<Failure> {
        match self {
            Self::Exited(0) => None,
            Self::Exited(code) => Some(Failure::Exited(code)),
            Self::Signaled(signal) => Some(Failure::Signaled(signal.number())),
        }
    }
}

impl ExitCode for WaitOutcome {
    fn code(&self) -> u8 {
        self.failure()
            .map_or(0, |failure| failure.failure_code().get())
    }
}

/// The status of a failure with the code `n`: 255 if no byte holds it, as a
/// Windows `NTSTATUS`, so that 1 is always a program's own.
pub(crate) fn failure_byte(n: i32) -> NonZeroU8 {
    u8::try_from(n)
        .ok()
        .and_then(NonZeroU8::new)
        .unwrap_or(NonZeroU8::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fact::Reason;
    use strum::VariantArray as _;

    #[cfg(unix)]
    fn signaled(n: i32) -> WaitOutcome {
        WaitOutcome::Signaled(Signal::new(n))
    }

    /// How the run's ending reads an outcome: a stop by the cause it
    /// answers, else the failure, else (`None`) success.
    #[derive(Debug, PartialEq, Eq)]
    enum Read {
        Stopped(CancelCause),
        Failed(Failure),
    }

    fn read(outcome: WaitOutcome, cause: Option<CancelCause>) -> Option<Read> {
        match outcome.cancelled_by(cause) {
            Some(cause) => Some(Read::Stopped(cause)),
            None => outcome.failure().map(Read::Failed),
        }
    }

    #[cfg(unix)]
    fn died_of(n: i32) -> Read {
        Read::Failed(Failure::Signaled(n))
    }

    /// `128 + n` names a signal only for an `n` the platform has: ssh's
    /// and git's 255 is an exit.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_status_names_only_a_real_signal() {
        let max = libc::SIGRTMAX();
        for (code, expected) in [
            (128 + libc::SIGINT, Some(libc::SIGINT)),
            (129, Some(1)),
            (128 + max, Some(max)),
            (129 + max, None),
            (255, None),
            (128, None),
            (127, None),
            (0, None),
            (i32::MIN, None),
        ] {
            assert_eq!(
                Signal::of_status(code).map(Signal::number),
                expected,
                "status {code}"
            );
        }
    }

    /// An ended status is its signal death, or its exit code.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_exit_status_is_its_signal_or_its_code() {
        use std::os::unix::process::ExitStatusExt;
        use std::process::ExitStatus;
        assert_eq!(
            WaitOutcome::from_exit_status(ExitStatus::from_raw(139 << 8)),
            WaitOutcome::Exited(139)
        );
        assert_eq!(
            WaitOutcome::from_exit_status(ExitStatus::from_raw(libc::SIGSEGV)),
            signaled(libc::SIGSEGV)
        );
    }

    fn code(failure: Failure) -> u8 {
        Reason::process("cmd", failure).failure_code().get()
    }

    #[test]
    fn an_externals_failure_is_never_a_clean_exit() {
        for (raw, expected) in [
            (300, 255),
            (-1, 255),
            (0xC000_013A_u32.cast_signed(), 255),
            (3, 3),
        ] {
            assert_eq!(code(Failure::Exited(raw)), expected, "raw status {raw}");
        }
        assert_eq!(code(Failure::Signaled(9)), 137);
    }

    #[cfg(unix)]
    #[test]
    fn a_death_by_a_causes_signal_is_the_causes() {
        use libc::{SIGHUP, SIGINT, SIGKILL, SIGQUIT, SIGTERM};
        for (cause, expected) in [
            (CancelCause::Interrupted, vec![SIGINT, SIGKILL]),
            (CancelCause::Cancelled, vec![SIGTERM, SIGKILL]),
            (CancelCause::TimedOut, vec![SIGTERM, SIGKILL]),
            (CancelCause::Terminated, vec![SIGTERM, SIGHUP, SIGKILL]),
            (CancelCause::Aborted, vec![SIGKILL, SIGQUIT]),
            (CancelCause::ReaderGone, vec![SIGKILL]),
        ] {
            let actual: std::collections::BTreeSet<i32> = crate::process::signals_of(cause)
                .map(Signal::number)
                .collect();
            assert_eq!(
                actual,
                expected.iter().copied().collect(),
                "{cause:?}'s signals"
            );
            for n in expected {
                assert_eq!(
                    read(signaled(n), Some(cause)),
                    Some(Read::Stopped(cause)),
                    "{cause:?}, signal {n}"
                );
            }
        }
    }

    /// An unrelated signal and an exit, `128 + n` included, retain their status
    /// though ral ended the stage.
    #[cfg(unix)]
    #[test]
    fn a_death_off_the_causes_teardown_stays_a_signal() {
        for &cause in CancelCause::VARIANTS {
            for n in [libc::SIGSEGV, libc::SIGPIPE] {
                assert_eq!(
                    read(signaled(n), Some(cause)),
                    Some(died_of(n)),
                    "{cause:?}"
                );
            }
            for code in [3, 128 + libc::SIGKILL] {
                assert_eq!(
                    read(WaitOutcome::Exited(code), Some(cause)),
                    Some(Read::Failed(Failure::Exited(code))),
                    "{cause:?}"
                );
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_death_is_a_cancellation_only_by_a_cause_in_force() {
        for (n, cause) in [
            (libc::SIGINT, None),
            (libc::SIGKILL, None),
            (libc::SIGINT, Some(CancelCause::TimedOut)),
            (libc::SIGTERM, Some(CancelCause::ReaderGone)),
        ] {
            assert_eq!(read(signaled(n), cause), Some(died_of(n)), "{n} {cause:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_kill_exit_code_is_attributed_to_the_cause_sent() {
        for &cause in CancelCause::VARIANTS {
            assert_eq!(
                read(WaitOutcome::Exited(KILL_EXIT_CODE), Some(cause)),
                Some(Read::Stopped(cause)),
                "{cause:?}"
            );
        }
        assert_eq!(
            read(WaitOutcome::Exited(KILL_EXIT_CODE), None),
            Some(Read::Failed(Failure::Exited(KILL_EXIT_CODE)))
        );
    }

    #[cfg(windows)]
    #[test]
    fn the_ctrl_c_exit_status_is_an_interrupt_only_in_force() {
        use windows_sys::Win32::Foundation::STATUS_CONTROL_C_EXIT;
        let ctrl_c = WaitOutcome::Exited(STATUS_CONTROL_C_EXIT);
        assert_eq!(
            read(ctrl_c, Some(CancelCause::Interrupted)),
            Some(Read::Stopped(CancelCause::Interrupted))
        );
        assert_eq!(
            read(ctrl_c, None),
            Some(Read::Failed(Failure::Exited(STATUS_CONTROL_C_EXIT)))
        );
        assert_eq!(
            Reason::process("ping", Failure::Exited(STATUS_CONTROL_C_EXIT)).to_string(),
            "ping: ended by Ctrl-C"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_ctrl_break_death_is_every_graceful_causes() {
        use windows_sys::Win32::Foundation::STATUS_CONTROL_C_EXIT;
        let ctrl_break = WaitOutcome::Exited(STATUS_CONTROL_C_EXIT);
        assert_eq!(
            read(ctrl_break, Some(CancelCause::TimedOut)),
            Some(Read::Stopped(CancelCause::TimedOut))
        );
        for cause in [
            CancelCause::Interrupted,
            CancelCause::Cancelled,
            CancelCause::Terminated,
        ] {
            assert_eq!(
                read(ctrl_break, Some(cause)),
                Some(Read::Stopped(cause)),
                "{cause:?}"
            );
        }
        for cause in [CancelCause::ReaderGone, CancelCause::Aborted] {
            assert_eq!(
                read(ctrl_break, Some(cause)),
                Some(Read::Failed(Failure::Exited(STATUS_CONTROL_C_EXIT))),
                "{cause:?}"
            );
        }
    }
}
