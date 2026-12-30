//! One-shot bootstrap for an interactive [`Session`](super::Session): the
//! process-level setup that precedes the engine — signal handlers, terminal
//! claim, panic hook — and the frontend the rc settles on after it.

use ral_core::carrier::Transport;
use ral_core::errln;
use ral_core::io::terminal::{self, InteractiveMode, TerminalState};
use ral_core::own::{OwnDir, OwnError};
use ral_core::path::{Visibility, XdgKind};
use rustyline::config::BellStyle;
#[cfg(unix)]
use std::io::IsTerminal as _;
use std::sync::Arc;
#[cfg(unix)]
use std::sync::OnceLock;

use super::super::frontend::{Frontend, MinimalFrontend, RustylineFrontend};
use super::super::history::History;
use super::super::host::ReplHost;
use crate::protocol::rc::{Editor, RcSettings};

/// Install signal handlers and job-control signal masks for interactive use,
/// and claim the terminal for the session to hold until it ends.  The
/// handlers raise ambient causes, which [`Session`](super::Session) forwards
/// to its engine as `Control`.
///
/// Unix disposition table:
/// - SIGINT  → `Interrupt` (no-op when idle; raises the foreground interrupt)
/// - SIGQUIT → `Abort` (Ctrl+\ ends the session scope with `Aborted` — reaping
///   the foreground run and every worker — instead of core-dumping)
/// - SIGTERM/SIGHUP → `Shutdown` (ends the session scope with `Terminated`;
///   the third delivery force-exits via the escalation ladder)
/// - SIGTSTP → `Ignore`  (the shell never suspends; a stop is answered with
///   `SIGCONT` by the reaper)
/// - SIGTTOU → `Ignore`  (shell writes terminal settings without being stopped)
/// - SIGTTIN → `Ignore`  (shell reads stdin without being stopped if not fg)
/// - SIGPIPE → `Ignore`  (as Rust leaves it: a write to a closed pipe is an error, and on
///   the host's stdout the run's stop)
///
/// Every disposition goes through core's `install`, which snapshots the
/// inherited ignores first so children get them back (the nohup rule).
///
/// Windows: `install_interrupt_handler`, likewise non-escalating.
#[cfg_attr(windows, allow(clippy::unnecessary_wraps))]
pub(super) fn setup_signals() -> std::io::Result<TerminalClaim> {
    #[cfg(unix)]
    {
        use ral_core::process::{Disposition, install};
        // Ignore SIGTTOU before the claim, whose `tcsetpgrp` runs from a
        // group not yet in the foreground.
        install(libc::SIGTTOU, Disposition::Ignore)?;
        if std::io::stdin().is_terminal()
            && let Err(msg) = claim_terminal()
        {
            // A REPL that can't claim its tty is awkward (job control
            // won't work, ^C delivery may misroute) but not fatal — many
            // unusual terminal setups (nested shell-in-pipe, container
            // PID namespaces, mosh sessions) trip these calls.  Warn,
            // keep going.
            terminal::shell_warning(&format!(
                "ral: could not claim terminal: {msg}; job control may misbehave"
            ));
        }
        // The non-escalating interrupt rather than SIG_IGN: a no-op between
        // commands, and a cancel of the foreground scope — whence the
        // pipeline's own teardown — during a run.
        install(libc::SIGINT, Disposition::Interrupt)?;
        unblock_interrupt()?;
        // Ctrl-\ ends the session scope — the reap-everything gesture.
        install(libc::SIGQUIT, Disposition::Abort)?;
        install(libc::SIGTERM, Disposition::Shutdown)?;
        install(libc::SIGHUP, Disposition::Shutdown)?;
        // The shell never suspends, and reads stdin without being stopped
        // when backgrounded.
        install(libc::SIGTSTP, Disposition::Ignore)?;
        install(libc::SIGTTIN, Disposition::Ignore)?;
        install(libc::SIGPIPE, Disposition::Ignore)?;
    }
    #[cfg(windows)]
    {
        ral_core::process::install_interrupt_handler();
    }
    Ok(TerminalClaim)
}

/// Hear SIGINT though the parent blocked it: every thread and child takes this
/// thread's mask.
#[cfg(unix)]
fn unblock_interrupt() -> std::io::Result<()> {
    // SAFETY: `set` is initialised by `sigemptyset` before it is read.
    let error = unsafe {
        let mut set = std::mem::zeroed();
        libc::sigemptyset(&raw mut set);
        libc::sigaddset(&raw mut set, libc::SIGINT);
        libc::pthread_sigmask(libc::SIG_UNBLOCK, &raw const set, std::ptr::null_mut())
    };
    match error {
        0 => Ok(()),
        error => Err(std::io::Error::from_raw_os_error(error)),
    }
}

/// The terminal's foreground, taken from the process group the shell started
/// in and handed back to it on drop.  Without the handback a parent that does
/// no job control — `vim`'s `:sh`, `su` — is left in the background, and
/// stops on its next terminal read.
pub(super) struct TerminalClaim;

/// The group that ral left for one of its own.
#[cfg(unix)]
static LEFT: OnceLock<rustix::process::Pid> = OnceLock::new();

#[cfg(unix)]
impl Drop for TerminalClaim {
    fn drop(&mut self) {
        if let Some(&group) = LEFT.get() {
            let _ = rustix::termios::tcsetpgrp(rustix::stdio::stdin(), group);
        }
    }
}

/// Make ral the leader of the terminal's foreground group, at the start and after a read from
/// the background; stdin is a terminal.
///
/// SIGTTOU is ignored by the time we arrive, so a bare `tcsetpgrp` would
/// succeed from a *background* group too — which is the bug: `ral &` launched
/// from an interactive shell would steal the foreground from that shell's
/// current job, and the two would then fight for keystrokes.  Instead we
/// follow the standard job-control init protocol: while another group owns the
/// terminal, stop ourselves with SIGTTIN and only proceed once the user (or the
/// parent shell) has foregrounded us.  SIGTTIN is at its default disposition
/// for that, and ignored once this succeeds.
///
/// We stop in the group that we were started in: the shell above knows no
/// other, and brings no other to the front.
///
/// `setpgid` is skipped when pgid already equals pid — that covers both the
/// trivial no-op case and a session leader, on which `setpgid` returns EPERM.
///
/// Failure is reported as the underlying `errno` message; callers decide
/// whether to end or carry on degraded.
#[cfg(unix)]
pub(in crate::repl) fn claim_terminal() -> Result<(), String> {
    use ral_core::process::{Disposition, install};
    let sigttin = |to| install(libc::SIGTTIN, to).map_err(|e| format!("SIGTTIN: {e}"));
    let setpgid =
        |group| rustix::process::setpgid(None, group).map_err(|e| format!("setpgid: {e}"));
    let stdin = rustix::stdio::stdin();
    sigttin(Disposition::Default)?;
    if let Some(&left) = LEFT.get() {
        setpgid(Some(left))?;
    }
    // Park ourselves out of the parent's way until foregrounded.  Each
    // SIGTTIN stops the whole group; when resumed we re-check, since the
    // foreground may have changed again.  A bounded number of parks: an
    // orphaned group is not stopped, and would spin.
    let group = rustix::process::getpgrp();
    let mut parks = 0..64;
    while rustix::termios::tcgetpgrp(stdin).map_err(|e| format!("tcgetpgrp: {e}"))? != group {
        parks.next().ok_or(
            "the terminal's foreground belongs to another process group; \
             was ral started in the background of a shell that has since exited?",
        )?;
        rustix::process::kill_current_process_group(rustix::process::Signal::TTIN)
            .map_err(|e| format!("kill(SIGTTIN): {e}"))?;
        // It may be another thread that takes the signal, and stops this one.
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let pid = rustix::process::getpid();
    if group != pid {
        setpgid(None)?;
        let _ = LEFT.set(group);
    }
    rustix::termios::tcsetpgrp(stdin, pid).map_err(|e| format!("tcsetpgrp: {e}"))?;
    sigttin(Disposition::Ignore)
}

/// Whether the shell above knows ral's own group, and so sees it stop.
#[cfg(unix)]
pub(in crate::repl) fn in_its_first_group() -> bool {
    LEFT.get().is_none()
}

/// Save terminal state and install a panic hook that restores it and writes a crash log.
///
/// Unix snapshots termios and restores it with `tcsetattr`; Windows
/// snapshots the console mode and restores it with `SetConsoleMode`
/// (`ral_core::io::terminal::console_mode_snapshot`/`restore_console_mode`) — the
/// two platforms' analogues of "undo whatever raw mode left dirty" before
/// [`write_crash_log`] runs.  Either arm is a no-op when stdin isn't a
/// real terminal (no termios / console mode to snapshot).
pub(super) fn setup_panic_hook() {
    #[cfg(unix)]
    {
        let saved = rustix::termios::tcgetattr(rustix::stdio::stdin()).ok();
        if let Some(t) = saved {
            let crash_dir = crash_log_dir();
            std::panic::set_hook(Box::new(move |info| {
                let _ = rustix::termios::tcsetattr(
                    rustix::stdio::stdin(),
                    rustix::termios::OptionalActions::Now,
                    &t,
                );
                write_crash_log(crash_dir.as_ref(), info);
            }));
        }
    }
    #[cfg(windows)]
    {
        let saved = ral_core::io::terminal::console_mode_snapshot();
        if let Some(mode) = saved {
            let crash_dir = crash_log_dir();
            std::panic::set_hook(Box::new(move |info| {
                ral_core::io::terminal::restore_console_mode(mode);
                write_crash_log(crash_dir.as_ref(), info);
            }));
        }
    }
}

/// Crash-log directory (`$XDG_STATE_HOME/ral`), held from hook-install time
/// so an unset or changed `HOME` mid-session cannot redirect the crash log.
/// `None` where the host has no state base: a crash then leaves no log.
fn crash_log_dir() -> Option<OwnDir> {
    OwnDir::xdg("ral", XdgKind::State).ok()
}

/// Write the panic report both platform hooks share: a new file in `dir`,
/// `crash-<unix-ts>.log`, holding the panic message and a captured
/// backtrace, after the terminal/console has already been restored by the
/// caller.  Where no log could be kept, the panic message goes to stderr in its
/// place.  Every write (including the stderr notice) ignores errors — a panic
/// hook must not panic.
fn write_crash_log(dir: Option<&OwnDir>, info: &std::panic::PanicHookInfo<'_>) {
    use std::io::Write as _;
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let bt = std::backtrace::Backtrace::force_capture();
    let kept = dir.and_then(|dir| {
        let (name, _) = dir
            .write_beside(
                &format!("crash-{ts}.log"),
                format!("{info}\n\n{bt}").as_bytes(),
                Visibility::Private,
            )
            .ok()?;
        Some(dir.path().join(name))
    });
    let _ = match kept {
        Some(path) => writeln!(
            std::io::stderr(),
            "ral: panic; crash log: {}",
            ral_core::path::shown(&path)
        ),
        None => writeln!(std::io::stderr(), "ral: panic: {info}"),
    };
}

/// The history in ral's state directory; empty, and kept nowhere, where the host
/// has no state base or the file cannot be read, which is told.
pub(super) fn open_history() -> History {
    let opened = match OwnDir::xdg("ral", XdgKind::State) {
        Err(OwnError::NoXdgBaseDir(_)) => return History::default(),
        dir => dir.map_err(Into::into).and_then(History::open),
    };
    opened.unwrap_or_else(|e| {
        errln!("ral: this session's history is not kept: {e}");
        History::default()
    })
}

/// Build the line-editing frontend from the resolved [`RcSettings`] —
/// whose `editor` the caller has already overridden with the `--editor`
/// flag, if given.
///
/// The capability gate comes first: unless stdin and stdout are terminals, and
/// the mode is not [`InteractiveMode::Minimal`] — a dumb terminal or
/// `RAL_INTERACTIVE_MODE=minimal` — only the canonical-stdin reader will do,
/// whatever editor was asked for.  Otherwise the editor preference decides.
pub(super) fn create_frontend(
    interactive_mode: InteractiveMode,
    settings: &RcSettings,
    engine: Arc<dyn Transport>,
    host: Arc<ReplHost>,
    terminal: TerminalState,
) -> Box<dyn Frontend> {
    use std::io::IsTerminal as _;
    if std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
        && !matches!(interactive_mode, InteractiveMode::Minimal)
        && matches!(settings.editor, Editor::Readline)
    {
        let bell = if settings.bell {
            BellStyle::Audible
        } else {
            BellStyle::None
        };
        let editor = RustylineFrontend::new(engine, host, terminal, settings.edit_mode, bell);
        match editor {
            Ok(editor) => return Box::new(editor),
            Err(e) => terminal::shell_warning(&format!(
                "ral: could not start the line editor ({e}); using the minimal one"
            )),
        }
    }
    Box::new(MinimalFrontend)
}
