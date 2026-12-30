//! One handler for [`SIGNALS`], without `SA_RESTART`: interrupted calls handle
//! `EINTR`.  Every change of a disposition is noted, for children to undo.

use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, Once};

use super::{IfIgnored, heard};
use crate::process::Signal;
use crate::process::cancel::{Ambient, CancelCause, RootCause};
use crate::sync::LockExt as _;

/// What each signal asks.  The terminal sends the first three.
const SIGNALS: [(libc::c_int, Ambient); 4] = [
    (libc::SIGINT, Ambient::Interrupt),
    (libc::SIGQUIT, Ambient::Root(RootCause::Aborted)),
    (libc::SIGHUP, Ambient::Root(RootCause::Terminated)),
    (libc::SIGTERM, Ambient::Root(RootCause::Terminated)),
];

/// `kill(2)`, ignoring errors, as root where a guest's engine shed it: an
/// install's processes are root's. Async-signal-safe.
///
/// `target` is a child that is not yet reaped, or the negated group of one.
pub(in crate::process) fn send(target: libc::pid_t, signal: Signal) {
    // Without root it still reaches the engine's own user.
    #[cfg(target_os = "linux")]
    let _root = crate::process::root::regain();
    // SAFETY: integer arguments; the caller's child pins the number.
    unsafe { libc::kill(target, signal.number()) };
}

// ── Dispositions ───────────────────────────────────────────────────────────

/// What a delivered signal does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposition {
    /// `SIG_IGN`.
    Ignore,
    /// `SIG_DFL`.
    Default,
    /// `SIG_IGN` or `SIG_DFL`, as it was before ral's first change.
    Inherited,
    /// A handler that does nothing, so a blocked call answers `EINTR`.
    Absorb,
}

/// Give `sig` `disposition`.  Leave SIGWINCH to crossterm's
/// `signal-hook-registry`.
///
/// # Errors
/// `sig` is no signal, or one that cannot be caught.
pub fn install(sig: libc::c_int, disposition: Disposition) -> io::Result<()> {
    let action = match disposition {
        Disposition::Ignore => Some(libc::SIG_IGN),
        Disposition::Default => Some(libc::SIG_DFL),
        Disposition::Inherited => None,
        Disposition::Absorb => Some(handled_by(absorb)),
    };
    act(sig, action)
}

/// Point `sig` at a handler of the caller's own, as [`install`] would.
///
/// # Errors
/// `sig` is no signal, or one that cannot be caught.
pub(crate) fn catch(sig: libc::c_int, handler: extern "C" fn(libc::c_int)) -> io::Result<()> {
    act(sig, Some(handled_by(handler)))
}

fn handled_by(handler: extern "C" fn(libc::c_int)) -> libc::sighandler_t {
    handler as *const () as libc::sighandler_t
}

/// The signals ral has changed, and those of them that it found ignored: bit
/// `sig - 1`.
static CHANGED: AtomicU64 = AtomicU64::new(0);
static IGNORED: AtomicU64 = AtomicU64::new(0);

/// No bit for a number that is no signal's.
fn bit(sig: libc::c_int) -> u64 {
    let index = sig.checked_sub(1).and_then(|n| u32::try_from(n).ok());
    index.and_then(|n| 1u64.checked_shl(n)).unwrap_or(0)
}

/// `None` is [`Disposition::Inherited`].
fn act(sig: libc::c_int, action: Option<libc::sighandler_t>) -> io::Result<()> {
    static CHANGING: Mutex<()> = Mutex::new(());
    let _one = CHANGING.lock_ignore_poison();
    let bit = bit(sig);
    if CHANGED.load(Ordering::Relaxed) & bit == 0 {
        if ignored(sig) {
            IGNORED.fetch_or(bit, Ordering::Release);
        }
        CHANGED.fetch_or(bit, Ordering::Release);
    }
    set(sig, action.unwrap_or_else(|| inherited(sig)))
}

fn inherited(sig: libc::c_int) -> libc::sighandler_t {
    if IGNORED.load(Ordering::Acquire) & bit(sig) == 0 {
        libc::SIG_DFL
    } else {
        libc::SIG_IGN
    }
}

/// Point `sig` at `action` without `SA_RESTART`, noting nothing.
/// Async-signal-safe.
pub(in crate::process) fn set(sig: libc::c_int, action: libc::sighandler_t) -> io::Result<()> {
    // SAFETY: zeroed is a valid `sigaction`: no flags, and its mask emptied.
    let mut new: libc::sigaction = unsafe { std::mem::zeroed() };
    new.sa_sigaction = action;
    unsafe { libc::sigemptyset(&raw mut new.sa_mask) };
    if unsafe { libc::sigaction(sig, &raw const new, std::ptr::null_mut()) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Whether `sig` is ignored now.
pub(crate) fn ignored(sig: libc::c_int) -> bool {
    // SAFETY: zeroed is a valid `sigaction`, and a null action only reads.
    let mut now: libc::sigaction = unsafe { std::mem::zeroed() };
    (unsafe { libc::sigaction(sig, std::ptr::null(), &raw mut now) } == 0)
        && now.sa_sigaction == libc::SIG_IGN
}

/// Undo ral's changes in a forked child, before `execve`: atomics and
/// `sigaction` only.  SIGPIPE, which Rust ignores, goes to its default.  A
/// child stopped before `execve` would leave ral waiting for the spawn, so
/// until then a handler absorbs SIGTSTP.
pub(crate) fn reset_child_signals() {
    let changed = CHANGED.load(Ordering::Acquire);
    for sig in (1..=64).filter(|&sig| changed & bit(sig) != 0) {
        let _ = set(sig, inherited(sig));
    }
    let _ = set(libc::SIGPIPE, libc::SIG_DFL);
    if !ignored(libc::SIGTSTP) {
        let _ = set(libc::SIGTSTP, handled_by(absorb));
    }
}

// ── Handlers ───────────────────────────────────────────────────────────────

pub(super) fn take_over(if_ignored: IfIgnored) -> io::Result<()> {
    SIGNALS
        .into_iter()
        .filter(|&(sig, _)| if_ignored == IfIgnored::Hear || !ignored(sig))
        .try_for_each(|(sig, _)| catch(sig, handler))
}

extern "C" fn handler(sig: libc::c_int) {
    if let Some((_, asked)) = SIGNALS.into_iter().find(|&(number, _)| number == sig) {
        heard(asked);
    }
}

pub(super) fn exit_now(code: u8) -> ! {
    // SAFETY: `_exit` runs no atexit hook, so a handler may call it.
    unsafe { libc::_exit(i32::from(code)) }
}

extern "C" fn absorb(_: libc::c_int) {}

/// Cut the system call that `thread`, not yet joined, waits in: it answers
/// `EINTR`. By SIGURG, which does nothing by default and here either.
pub(crate) fn cut_system_call(thread: std::os::unix::thread::RawPthread) {
    static CAUGHT: Once = Once::new();
    CAUGHT.call_once(|| catch(libc::SIGURG, absorb).expect("SIGURG is catchable"));
    // SAFETY: the thread is not joined, so its id is its own.
    unsafe { libc::pthread_kill(thread as libc::pthread_t, libc::SIGURG) };
}

/// `None` skips the grace period and sends SIGKILL immediately.
pub(crate) fn signal_before_kill(cause: CancelCause) -> Option<Signal> {
    match cause {
        CancelCause::Interrupted => Some(Signal::new(libc::SIGINT)),
        CancelCause::Cancelled | CancelCause::TimedOut | CancelCause::Terminated => {
            Some(Signal::new(libc::SIGTERM))
        }
        CancelCause::ReaderGone | CancelCause::Aborted => None,
    }
}

pub(crate) fn terminal_cancel_cause(signal: Signal) -> Option<CancelCause> {
    let mut sent = SIGNALS[..3].iter();
    sent.find_map(|&(number, asks)| (number == signal.number()).then(|| asks.cause()))
}

pub(crate) fn terminal_cancel_signal(cause: CancelCause) -> Option<Signal> {
    let mut sent = SIGNALS[..3].iter();
    sent.find_map(|&(number, asks)| (asks.cause() == cause).then_some(Signal::new(number)))
}

/// The signal that ends every teardown.
pub(crate) const KILL: Signal = Signal::new(libc::SIGKILL);

#[cfg(test)]
mod tests {
    use super::*;

    /// No disposition has `SA_RESTART`, so a blocked call that a handler cuts
    /// returns `EINTR`.  SIGUSR2 is nobody's in the test binary.
    #[test]
    fn no_disposition_restarts_a_syscall() {
        for disposition in [
            Disposition::Ignore,
            Disposition::Absorb,
            Disposition::Default,
            Disposition::Inherited,
        ] {
            install(libc::SIGUSR2, disposition).expect("SIGUSR2 is catchable");
            // SAFETY: zeroed is a valid `sigaction`, and a null action only reads.
            let mut now: libc::sigaction = unsafe { std::mem::zeroed() };
            let read = unsafe { libc::sigaction(libc::SIGUSR2, std::ptr::null(), &raw mut now) };
            assert_eq!(read, 0);
            assert_eq!(now.sa_flags & libc::SA_RESTART, 0, "{disposition:?}");
        }
    }

    /// An uncatchable signal is refused, not silently left as it was.
    #[test]
    fn an_uncatchable_signal_is_refused() {
        assert!(install(libc::SIGKILL, Disposition::Ignore).is_err());
    }
}
