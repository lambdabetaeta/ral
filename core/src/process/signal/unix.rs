//! Unix handlers raise ambient causes without `SA_RESTART`; interrupted calls
//! handle `EINTR`. [`Disposition::Shutdown`] forces `_exit` on the third delivery.

use crate::fact::FailureCode as _;
use std::io;
use std::sync::Once;
use std::sync::atomic::{AtomicU64, Ordering};

use super::ESCALATION;
use crate::process::Signal;
use crate::process::cancel::{Ambient, CancelCause, RootCause, request_interrupt};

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
    /// Interrupt the run in flight, whatever the signal; never escalates.
    Interrupt,
    /// Raise what the signal asks, and tick the escalation ladder.
    Shutdown,
    /// Raise what the signal asks (Ctrl-`\`: the root's abort); never
    /// escalates.
    Abort,
    /// `SIG_IGN`.
    Ignore,
    /// `SIG_DFL`.
    Default,
}

/// Give `sig` `disposition`.
///
/// Snapshot the inherited dispositions before changing them. Leave SIGWINCH
/// to crossterm's `signal-hook-registry`.
///
/// # Errors
/// `sig` is no signal, or one that cannot be caught.
pub fn install(sig: libc::c_int, disposition: Disposition) -> io::Result<()> {
    let handler: extern "C" fn(libc::c_int) = match disposition {
        Disposition::Interrupt => interrupt,
        Disposition::Shutdown => shutdown,
        Disposition::Abort => abort,
        Disposition::Ignore => return act(sig, libc::SIG_IGN),
        Disposition::Default => return act(sig, libc::SIG_DFL),
    };
    catch(sig, handler)
}

/// Point `sig` at a handler of the caller's own, as [`install`] would.
///
/// # Errors
/// `sig` is no signal, or one that cannot be caught.
pub(crate) fn catch(sig: libc::c_int, handler: extern "C" fn(libc::c_int)) -> io::Result<()> {
    act(sig, handler as *const () as libc::sighandler_t)
}

fn act(sig: libc::c_int, action: libc::sighandler_t) -> io::Result<()> {
    snapshot_once();
    set(sig, action)
}

/// Point `sig` at `action` without `SA_RESTART`.  Async-signal-safe.
fn set(sig: libc::c_int, action: libc::sighandler_t) -> io::Result<()> {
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

/// [`Disposition::Shutdown`] on SIGINT, SIGQUIT, SIGTERM and SIGHUP, with the
/// reaper armed: a batch host's whole disposition table.
///
/// # Errors
/// The reaper could not be started.
///
/// # Panics
/// If one of the four cannot be caught, which no Unix allows.
pub fn install_handlers() -> io::Result<()> {
    for sig in [libc::SIGINT, libc::SIGQUIT, libc::SIGTERM, libc::SIGHUP] {
        install(sig, Disposition::Shutdown).expect("the four signals are catchable");
    }
    crate::process::reaper::ensure_installed()
}

// ── Handlers ───────────────────────────────────────────────────────────────
//
// Async-signal-safe throughout: atomic read-modify-writes on `static`s and a
// reaper kick.

extern "C" fn interrupt(_: libc::c_int) {
    request_interrupt();
}

extern "C" fn abort(sig: libc::c_int) {
    asked(sig).raise();
}

extern "C" fn shutdown(sig: libc::c_int) {
    let asked = asked(sig);
    if ESCALATION.fetch_add(1, Ordering::Relaxed) >= 2 {
        // `_exit` avoids running atexit hooks in signal context.
        unsafe { libc::_exit(i32::from(asked.cause().failure_code().get())) };
    }
    asked.raise();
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

fn asked(sig: libc::c_int) -> Ambient {
    terminal_request(sig).unwrap_or(Ambient::Root(RootCause::Terminated))
}

// ── Inherited dispositions and child-signal reset ──────────────────────────

/// Signals whose inherited dispositions are restored in children. Rust sets
/// SIGPIPE to `SIG_IGN` before the snapshot, so children reset it separately.
const MANAGED_SIGNALS: &[libc::c_int] = &[
    libc::SIGINT,
    libc::SIGQUIT,
    libc::SIGTSTP,
    libc::SIGTTIN,
    libc::SIGTTOU,
    libc::SIGHUP,
    libc::SIGCONT,
];

/// Bitmask of the signals that were `SIG_IGN` when ral started, indexed by
/// signal number — every managed number is under 64, so one `u64` suffices.
static INHERITED_IGNORED: AtomicU64 = AtomicU64::new(0);

static SNAPSHOT: Once = Once::new();

/// Snapshot before ral's first disposition change.
fn snapshot_once() {
    SNAPSHOT.call_once(snapshot_inherited_ignored);
}

fn snapshot_inherited_ignored() {
    let mask = (MANAGED_SIGNALS.iter())
        .filter(|&&sig| ignored(sig))
        .fold(0u64, |mask, &sig| mask | (1u64 << sig));
    INHERITED_IGNORED.store(mask, Ordering::Release);
}

/// Whether `sig` is ignored now.
pub(crate) fn ignored(sig: libc::c_int) -> bool {
    // SAFETY: zeroed is a valid `sigaction`, and a null action only reads.
    let mut now: libc::sigaction = unsafe { std::mem::zeroed() };
    (unsafe { libc::sigaction(sig, std::ptr::null(), &raw mut now) } == 0)
        && now.sa_sigaction == libc::SIG_IGN
}

fn was_inherited_ignored(sig: libc::c_int) -> bool {
    let mask = INHERITED_IGNORED.load(Ordering::Acquire);
    (mask & (1u64 << sig)) != 0
}

/// Restore dispositions overridden by ral in the post-fork `pre_exec` hook.
/// Preserve inherited `SIG_IGN` for managed signals; reset the others and
/// SIGPIPE to `SIG_DFL`. A child stopped before `execve` would leave ral
/// waiting for the spawn, so until then a handler absorbs SIGTSTP; `execve`
/// resets it.
pub(crate) fn reset_child_signals() {
    for &sig in MANAGED_SIGNALS {
        let target = match sig {
            _ if was_inherited_ignored(sig) => libc::SIG_IGN,
            libc::SIGTSTP => absorb as *const () as libc::sighandler_t,
            _ => libc::SIG_DFL,
        };
        let _ = set(sig, target);
    }
    let _ = set(libc::SIGPIPE, libc::SIG_DFL);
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

/// Signals sent by the terminal and the cancellations they request.
const TERMINAL_CANCEL_SIGNALS: [(i32, Ambient); 3] = [
    (libc::SIGINT, Ambient::Interrupt),
    (libc::SIGQUIT, Ambient::Root(RootCause::Aborted)),
    (libc::SIGHUP, Ambient::Root(RootCause::Terminated)),
];

fn terminal_request(sig: libc::c_int) -> Option<Ambient> {
    TERMINAL_CANCEL_SIGNALS
        .into_iter()
        .find_map(|(number, asks)| (number == sig).then_some(asks))
}

pub(crate) fn terminal_cancel_cause(signal: Signal) -> Option<CancelCause> {
    terminal_request(signal.number()).map(Ambient::cause)
}

pub(crate) fn terminal_cancel_signal(cause: CancelCause) -> Option<Signal> {
    TERMINAL_CANCEL_SIGNALS
        .into_iter()
        .find_map(|(number, asks)| (asks.cause() == cause).then_some(Signal::new(number)))
}

/// The signal that ends every teardown.
pub(crate) const KILL: Signal = Signal::new(libc::SIGKILL);

#[cfg(test)]
mod tests {
    use super::super::{clear, escalation_pending};
    use super::*;
    use crate::process::cancel::{REQUEST_SERIAL, clear_root_request};

    // ── Dispositions ───────────────────────────────────────────────────────

    /// Every disposition is installed as asked and without `SA_RESTART`, so a
    /// blocked call its handler cuts returns `EINTR`.  SIGUSR2 is nobody's in
    /// the test binary, and is left at its default.
    #[test]
    fn no_disposition_restarts_a_syscall() {
        let sig = libc::SIGUSR2;
        let current = || {
            // SAFETY: zeroed is a valid `sigaction`, and a null action only reads.
            let mut now: libc::sigaction = unsafe { std::mem::zeroed() };
            assert_eq!(
                unsafe { libc::sigaction(sig, std::ptr::null(), &raw mut now) },
                0
            );
            now
        };
        let handler = |f: extern "C" fn(libc::c_int)| f as *const () as libc::sighandler_t;
        for (disposition, expected) in [
            (Disposition::Interrupt, handler(interrupt)),
            (Disposition::Shutdown, handler(shutdown)),
            (Disposition::Abort, handler(abort)),
            (Disposition::Ignore, libc::SIG_IGN),
            (Disposition::Default, libc::SIG_DFL),
        ] {
            install(sig, disposition).expect("SIGUSR2 is catchable");
            let now = current();
            assert_eq!(now.sa_sigaction, expected, "{disposition:?}");
            assert_eq!(
                now.sa_flags & libc::SA_RESTART,
                0,
                "{disposition:?} restarts"
            );
        }
    }

    /// An uncatchable signal is refused, not silently left as it was.
    #[test]
    fn an_uncatchable_signal_is_refused() {
        assert!(install(libc::SIGKILL, Disposition::Shutdown).is_err());
    }

    // ── Signal translation ─────────────────────────────────────────────────

    /// What a listener hears of `raise`, and whether it ticked the ladder, read
    /// at once: a concurrent run's `compile_run` clears it.
    fn heard_of(raise: impl FnOnce()) -> (bool, Vec<Ambient>) {
        let (tx, rx) = std::sync::mpsc::channel();
        clear();
        clear_root_request();
        let guard = crate::process::forward_ambient(move |ambient| {
            let _ = tx.send(ambient);
        })
        .unwrap();
        raise();
        let escalates = escalation_pending();
        crate::process::cancel::scan_ambient();
        drop(guard);
        clear();
        clear_root_request();
        (escalates, rx.iter().collect())
    }

    #[test]
    fn shutdown_translates_its_signals_and_ticks_the_ladder() {
        let _serial = REQUEST_SERIAL.lock();
        let terminated = Ambient::Root(RootCause::Terminated);
        for (signals, heard) in [
            (&[libc::SIGINT][..], Ambient::Interrupt),
            (&[libc::SIGTERM], terminated),
            // SIGHUP is the same request as SIGTERM, already heard.
            (&[libc::SIGTERM, libc::SIGHUP], terminated),
        ] {
            let raised = heard_of(|| signals.iter().for_each(|&signal| shutdown(signal)));
            assert_eq!(raised, (true, vec![heard]), "{signals:?}");
        }
    }

    #[test]
    fn interrupt_and_abort_never_escalate() {
        let _serial = REQUEST_SERIAL.lock();
        let interrupted = heard_of(|| interrupt(libc::SIGINT));
        assert_eq!(interrupted, (false, vec![Ambient::Interrupt]));
        let aborted = heard_of(|| abort(libc::SIGQUIT));
        assert_eq!(aborted, (false, vec![Ambient::Root(RootCause::Aborted)]));
    }
}
